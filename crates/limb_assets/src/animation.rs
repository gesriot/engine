use glam::{Mat4, Quat, Vec3, Vec4};

use crate::Handle;

/// Maximum palette size accepted by the glTF importer.
pub const MAX_SKIN_JOINTS: usize = 128;

/// Vertex attributes for the first glTF skin influence set. They are kept
/// separate from the ordinary mesh stream (a mesh can also be used unskinned).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkinVertex {
    pub joints: [u16; 4],
    pub weights: [f32; 4],
}

/// glTF skin and mesh node, addressed within one model. Multiple scene
/// instances and mesh primitives can share this binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GltfSkinBinding {
    pub model: Handle<GltfModel>,
    pub skin: usize,
    pub node: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointTransform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Default for JointTransform {
    fn default() -> Self {
        Self {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
    }
}

impl JointTransform {
    pub fn matrix(self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.translation)
    }

    pub fn blend(self, next: Self, alpha: f32) -> Self {
        Self {
            translation: self.translation.lerp(next.translation, alpha),
            rotation: self.rotation.slerp(next.rotation, alpha).normalize(),
            scale: self.scale.lerp(next.scale, alpha),
        }
    }
}

#[derive(Debug)]
pub struct AnimationNode {
    pub(crate) parent: Option<usize>,
    pub(crate) local: JointTransform,
    pub(crate) inverse_mesh_bind: Option<Mat4>,
    pub(crate) skin: Option<usize>,
}

#[derive(Debug)]
pub struct SkinJoint {
    pub name: String,
    /// Index into the sampled node array, not the index of the joint in this skin.
    pub node: usize,
    pub inverse_bind: Mat4,
    /// Local-space radius enclosing all source vertices with positive influence
    /// from this joint, after applying the inverse bind matrix.
    pub radius: f32,
    pub has_influences: bool,
}

#[derive(Debug)]
pub struct SkinData {
    pub(crate) joints: Box<[SkinJoint]>,
}

impl SkinData {
    pub fn joints(&self) -> &[SkinJoint] {
        &self.joints
    }

    pub fn joint_index(&self, name: &str) -> Option<usize> {
        self.joints.iter().position(|joint| joint.name == name)
    }
}

/// One document's animation data, cached alongside its mesh primitives.
/// Indices in node arrays use glTF node indices; evaluation itself is parent first.
#[derive(Debug)]
pub struct GltfModel {
    pub(crate) nodes: Box<[AnimationNode]>,
    pub(crate) skins: Box<[SkinData]>,
    pub(crate) evaluation_order: Box<[usize]>,
    pub(crate) clips: Box<[AnimationClip]>,
}

impl GltfModel {
    pub fn nodes(&self) -> &[AnimationNode] {
        &self.nodes
    }

    pub fn skins(&self) -> &[SkinData] {
        &self.skins
    }

    pub fn skin_for_node(&self, node: usize) -> Option<usize> {
        self.nodes.get(node)?.skin
    }

    /// Is the node `root` itself or below it?
    pub fn in_branch(&self, mut node: usize, root: usize) -> bool {
        // The loader accepted the hierarchy as a tree, so the walk ends.
        while node != root {
            match self.nodes[node].parent {
                Some(parent) => node = parent,
                None => return false,
            }
        }
        true
    }

    /// Converts the glTF document pose to the mesh entity's local frame.
    /// This cancels the scene-imported bind transform of the glTF mesh node,
    /// whose own transform does not otherwise participate in glTF skinning.
    pub fn inverse_mesh_bind(&self, node: usize) -> Option<Mat4> {
        self.nodes.get(node)?.inverse_mesh_bind
    }

    pub fn clips(&self) -> &[AnimationClip] {
        &self.clips
    }

    pub fn clip(&self, name: &str) -> Option<&AnimationClip> {
        self.clips.iter().find(|clip| clip.name == name)
    }

    /// Update caller-owned scratch (one element per node) without allocating.
    /// Unanimated channels preserve their node's rest pose.
    pub fn sample_locals(
        &self,
        clip: Option<&AnimationClip>,
        time: f32,
        locals: &mut [JointTransform],
    ) {
        for (transform, node) in locals[..self.nodes.len()].iter_mut().zip(&self.nodes) {
            *transform = node.local;
        }
        if let Some(clip) = clip {
            for channel in &clip.channels {
                channel.sample(time, &mut locals[channel.node]);
            }
        }
    }

    /// Evaluate into caller-owned scratch (one element per node).
    pub fn global_transforms(&self, locals: &[JointTransform], globals: &mut [Mat4]) {
        for &idx in &self.evaluation_order {
            let local = locals[idx].matrix();
            globals[idx] = self.nodes[idx]
                .parent
                .map_or(local, |parent| globals[parent] * local);
        }
    }
}

#[derive(Debug)]
pub struct AnimationClip {
    pub(crate) name: String,
    pub(crate) duration: f32,
    pub(crate) channels: Box<[AnimationChannel]>,
}

impl AnimationClip {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn duration(&self) -> f32 {
        self.duration
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Interpolation {
    Step,
    Linear,
    CubicSpline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ChannelTarget {
    Translation,
    Rotation,
    Scale,
}

#[derive(Debug)]
pub(crate) struct AnimationChannel {
    pub(crate) node: usize,
    pub(crate) target: ChannelTarget,
    pub(crate) interpolation: Interpolation,
    pub(crate) times: Box<[f32]>,
    pub(crate) values: Box<[Vec4]>,
}

impl AnimationChannel {
    fn sample(&self, time: f32, pose: &mut JointTransform) {
        let upper = self.times.partition_point(|key| *key <= time);
        let last = self.times.len() - 1;
        let sample = |key| match self.interpolation {
            Interpolation::CubicSpline => self.values[key * 3 + 1],
            Interpolation::Step | Interpolation::Linear => self.values[key],
        };
        let value = match upper {
            0 => sample(0),
            upper if upper > last => sample(last),
            upper => {
                let left = upper - 1;
                let start = sample(left);
                let end = sample(upper);
                let span = self.times[upper] - self.times[left];
                let t = (time - self.times[left]) / span;
                match self.interpolation {
                    Interpolation::Step => start,
                    Interpolation::Linear if self.target == ChannelTarget::Rotation => {
                        Vec4::from_array(
                            Quat::from_array(start.to_array())
                                .slerp(Quat::from_array(end.to_array()), t)
                                .to_array(),
                        )
                    }
                    Interpolation::Linear => start.lerp(end, t),
                    Interpolation::CubicSpline => {
                        let out_tangent = self.values[left * 3 + 2] * span;
                        let in_tangent = self.values[upper * 3] * span;
                        let t2 = t * t;
                        let t3 = t2 * t;
                        start * (2.0 * t3 - 3.0 * t2 + 1.0)
                            + out_tangent * (t3 - 2.0 * t2 + t)
                            + end * (-2.0 * t3 + 3.0 * t2)
                            + in_tangent * (t3 - t2)
                    }
                }
            }
        };
        match self.target {
            ChannelTarget::Translation => pose.translation = value.truncate(),
            ChannelTarget::Rotation => {
                let rotation = Quat::from_array(value.to_array());
                // CUBICSPLINE interpolates the quaternion components, then
                // normalizes; a degenerate spline point keeps the rest rotation.
                let length = rotation.length_squared();
                if length.is_finite() && length > f32::MIN_POSITIVE {
                    pose.rotation = rotation.normalize();
                }
            }
            ChannelTarget::Scale => pose.scale = value.truncate(),
        }
    }
}
