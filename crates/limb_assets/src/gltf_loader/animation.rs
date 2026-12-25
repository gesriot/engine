use std::collections::{BTreeSet, HashSet};

use glam::{Mat4, Vec3, Vec4};
use gltf::accessor::{DataType, Dimensions};

use crate::{
    AnimationClip, AnimationNode, AssetError, GltfModel, MAX_SKIN_JOINTS, SkinData, SkinJoint,
    animation::{AnimationChannel, ChannelTarget, Interpolation},
};

use super::{PendingPrimitive, invalid, node_transform, note};

pub(super) fn model(
    document: &gltf::Document,
    buffers: &[Vec<u8>],
    meshes: &[Vec<Option<PendingPrimitive>>],
    warnings: &mut BTreeSet<String>,
) -> Result<Option<GltfModel>, AssetError> {
    if document.skins().len() == 0 && document.animations().len() == 0 {
        return Ok(None);
    }
    let gltf_nodes: Vec<_> = document.nodes().collect();
    let count = gltf_nodes.len();
    let mut parents = vec![None; count];
    for node in &gltf_nodes {
        for child in node.children() {
            if parents[child.index()].replace(node.index()).is_some() {
                return Err(invalid("glTF animated node has multiple parents"));
            }
        }
    }
    let mut nodes = gltf_nodes
        .iter()
        .map(|node| {
            Ok(AnimationNode {
                parent: parents[node.index()],
                local: node_transform(node, warnings)?,
                inverse_mesh_bind: None,
                skin: node.skin().map(|skin| skin.index()),
            })
        })
        .collect::<Result<Box<[_]>, AssetError>>()?;

    let mut order = Vec::with_capacity(count);
    order.extend(
        parents
            .iter()
            .enumerate()
            .filter_map(|(idx, parent)| parent.is_none().then_some(idx)),
    );
    let mut bind = vec![Mat4::IDENTITY; count];
    let mut cursor = 0;
    while let Some(&idx) = order.get(cursor) {
        cursor += 1;
        let gltf_node = &gltf_nodes[idx];
        let node = &mut nodes[idx];
        let local = node.local.matrix();
        bind[idx] = node.parent.map_or(local, |parent| bind[parent] * local);
        if !bind[idx].is_finite() {
            return Err(invalid(format!(
                "non-finite bind transform for glTF node {idx}"
            )));
        }
        if node.skin.is_some() {
            let inverse = bind[idx].inverse();
            if !inverse.is_finite() {
                return Err(invalid(format!(
                    "skinned mesh node {idx} has a singular bind transform"
                )));
            }
            node.inverse_mesh_bind = Some(inverse);
        }
        order.extend(gltf_node.children().map(|child| child.index()));
    }
    if order.len() != count {
        return Err(invalid("cycle in the glTF animated node hierarchy"));
    }

    let mut skins = document
        .skins()
        .map(|skin| import_skin(&skin, buffers))
        .collect::<Result<Box<[_]>, _>>()?;
    let mut seen = BTreeSet::new();
    for node in &gltf_nodes {
        if let Some(skin) = node.skin() {
            let mesh = node.mesh().ok_or_else(|| {
                invalid(format!(
                    "node {} references a skin without a mesh",
                    node.index()
                ))
            })?;
            let mesh = mesh.index();
            let skin = skin.index();
            if seen.insert((mesh, skin)) {
                let joints = &mut skins[skin].joints;
                for primitive in meshes[mesh].iter().flatten() {
                    accumulate_radii(primitive, joints, mesh, skin)?;
                }
            }
        }
    }

    let mut used_names = HashSet::new();
    let reserved_names: HashSet<_> = document
        .animations()
        .filter_map(|clip| clip.name())
        .collect();
    let mut clips = Vec::new();
    for animation in document.animations() {
        let clip = import_clip(&animation, buffers, warnings)?;
        if let Some(mut clip) = clip {
            let mut name = animation
                .name()
                .filter(|name| !name.is_empty())
                .unwrap_or("Animation")
                .to_owned();
            // The first clip keeps its authored name. Unnamed clips and later
            // duplicates have stable index-based names, without taking names
            // explicitly used by another clip in the file.
            if animation.name().is_none_or(str::is_empty) || used_names.contains(&name) {
                name = format!("{name} {}", animation.index());
                while reserved_names.contains(name.as_str()) || used_names.contains(&name) {
                    name.push('#');
                }
            }
            used_names.insert(name.clone());
            clip.name = name;
            clips.push(clip);
        }
    }
    Ok(Some(GltfModel {
        nodes,
        evaluation_order: order.into_boxed_slice(),
        skins,
        clips: clips.into_boxed_slice(),
    }))
}

fn import_skin(skin: &gltf::Skin<'_>, buffers: &[Vec<u8>]) -> Result<SkinData, AssetError> {
    let count = skin.joints().len();
    if !(1..=MAX_SKIN_JOINTS).contains(&count) {
        return Err(AssetError::GltfSkinJointCount {
            skin: skin.index(),
            count,
            limit: MAX_SKIN_JOINTS,
        });
    }
    let matrices = if let Some(accessor) = skin.inverse_bind_matrices() {
        if accessor.data_type() != DataType::F32
            || accessor.dimensions() != Dimensions::Mat4
            || accessor.normalized()
            || accessor.count() < count
        {
            return Err(invalid(format!(
                "invalid inverse-bind matrix accessor for skin {}",
                skin.index()
            )));
        }
        skin.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice))
            .read_inverse_bind_matrices()
            .ok_or_else(|| invalid("unreadable inverse-bind matrices"))?
            .take(count)
            .map(|matrix| {
                let matrix = Mat4::from_cols_array_2d(&matrix);
                let last_row = Vec4::new(
                    matrix.x_axis.w,
                    matrix.y_axis.w,
                    matrix.z_axis.w,
                    matrix.w_axis.w,
                );
                // The affine last row is required by glTF; the sphere bound
                // also relies on points being transformed without a divide.
                if !matrix.is_finite() || last_row != Vec4::W {
                    return Err(invalid("inverse-bind matrix must be finite and affine"));
                }
                Ok(matrix)
            })
            .collect::<Result<Vec<_>, _>>()?
    } else {
        vec![Mat4::IDENTITY; count]
    };
    let mut seen = HashSet::with_capacity(count);
    let joints = skin
        .joints()
        .zip(matrices)
        .map(|(node, inverse_bind)| {
            if !seen.insert(node.index()) {
                return Err(invalid(format!(
                    "duplicate joint node {} in skin {}",
                    node.index(),
                    skin.index()
                )));
            }
            Ok(SkinJoint {
                name: node
                    .name()
                    .filter(|name| !name.is_empty())
                    .map_or_else(|| format!("Node {}", node.index()), str::to_owned),
                node: node.index(),
                inverse_bind,
                radius: 0.0,
                has_influences: false,
            })
        })
        .collect::<Result<Box<[_]>, _>>()?;
    Ok(SkinData { joints })
}

fn accumulate_radii(
    primitive: &PendingPrimitive,
    joints: &mut [SkinJoint],
    mesh: usize,
    skin: usize,
) -> Result<(), AssetError> {
    let vertices = primitive.skin_vertices.as_ref().ok_or_else(|| {
        invalid(format!(
            "mesh {mesh} assigned skin {skin} lacks JOINTS_0 / WEIGHTS_0"
        ))
    })?;
    for (vertex, &position) in vertices.iter().zip(primitive.mesh.positions()) {
        for (&idx, &weight) in vertex.joints.iter().zip(&vertex.weights) {
            let joint = joints.get_mut(usize::from(idx)).ok_or_else(|| {
                invalid(format!("mesh {mesh} uses joint {idx} outside skin {skin}"))
            })?;
            if weight == 0.0 {
                continue;
            }
            let radius = joint.inverse_bind.transform_point3(position).length();
            if !radius.is_finite() {
                return Err(invalid(format!(
                    "mesh {mesh} has a non-finite bind-space radius"
                )));
            }
            joint.radius = joint.radius.max(radius);
            joint.has_influences = true;
        }
    }
    Ok(())
}

fn import_clip(
    animation: &gltf::Animation<'_>,
    buffers: &[Vec<u8>],
    warnings: &mut BTreeSet<String>,
) -> Result<Option<AnimationClip>, AssetError> {
    use gltf::animation::{Interpolation as GltfInterpolation, Property, util::ReadOutputs};
    let mut seen = HashSet::new();
    let mut duration = 0.0_f32;
    let mut channels = Vec::new();
    for channel in animation.channels() {
        let target = match channel.target().property() {
            Property::Translation => ChannelTarget::Translation,
            Property::Rotation => ChannelTarget::Rotation,
            Property::Scale => ChannelTarget::Scale,
            Property::MorphTargetWeights => {
                note(warnings, "morph targets");
                continue;
            }
        };
        let node = channel.target().node().index();
        if !seen.insert((node, target)) {
            return Err(invalid(format!(
                "duplicate {target:?} channel for node {node} in animation {}",
                animation.index()
            )));
        }
        let sampler = channel.sampler();
        let interpolation = match sampler.interpolation() {
            GltfInterpolation::Step => Interpolation::Step,
            GltfInterpolation::Linear => Interpolation::Linear,
            GltfInterpolation::CubicSpline => Interpolation::CubicSpline,
        };
        let input = sampler.input();
        let output = sampler.output();
        let valid_output = match target {
            ChannelTarget::Rotation => {
                output.dimensions() == Dimensions::Vec4
                    && match output.data_type() {
                        DataType::F32 => !output.normalized(),
                        DataType::I8 | DataType::U8 | DataType::I16 | DataType::U16 => {
                            output.normalized()
                        }
                        DataType::U32 => false,
                    }
            }
            ChannelTarget::Translation | ChannelTarget::Scale => {
                output.dimensions() == Dimensions::Vec3
                    && output.data_type() == DataType::F32
                    && !output.normalized()
            }
        };
        if input.data_type() != DataType::F32
            || input.dimensions() != Dimensions::Scalar
            || input.normalized()
            || !valid_output
        {
            return Err(invalid(format!(
                "invalid {target:?} animation sampler accessor type"
            )));
        }
        let reader = channel.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice));
        let times: Box<[f32]> = reader
            .read_inputs()
            .ok_or_else(|| invalid("unreadable animation input"))?
            .collect();
        if times.iter().any(|time| !time.is_finite() || *time < 0.0)
            || times.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(invalid(
                "animation input times must be finite, non-negative and strictly increasing",
            ));
        }
        let (stride, offset) = if matches!(interpolation, Interpolation::CubicSpline) {
            if times.len() < 2 {
                return Err(invalid("CUBICSPLINE requires at least two animation keys"));
            }
            (3, 1)
        } else {
            (1, 0)
        };
        if times.len().checked_mul(stride) != Some(output.count()) {
            return Err(invalid(
                "animation input and output accessor counts disagree",
            ));
        }
        let mut values: Box<[Vec4]> = match reader.read_outputs() {
            Some(ReadOutputs::Translations(values) | ReadOutputs::Scales(values)) => {
                values.map(|v| Vec3::from_array(v).extend(0.0)).collect()
            }
            Some(ReadOutputs::Rotations(values)) => {
                values.into_f32().map(Vec4::from_array).collect()
            }
            _ => return Err(invalid("unreadable TRS animation output")),
        };
        if values.iter().any(|value| !value.is_finite()) {
            return Err(invalid("non-finite animation output"));
        }
        if target == ChannelTarget::Rotation {
            for value in values.iter_mut().skip(offset).step_by(stride) {
                *value = value
                    .try_normalize()
                    .ok_or_else(|| invalid("animation rotation key must be nonzero"))?;
            }
        }
        duration = duration.max(
            *times
                .last()
                .ok_or_else(|| invalid("missing animation inputs"))?,
        );
        channels.push(AnimationChannel {
            node,
            target,
            interpolation,
            times,
            values,
        });
    }
    Ok((!channels.is_empty()).then(|| AnimationClip {
        name: String::new(),
        duration,
        channels: channels.into_boxed_slice(),
    }))
}
