use std::sync::Arc;

use engine_assets::{CLIP_END, ClipMarker, GltfModel, Handle};
use engine_core::Aabb;
use glam::Mat4;
use serde::{Deserialize, Serialize};

use crate::{Transform, Uuid};

/// Authored playback defaults and the model node that binds a skin. Current
/// clip time, crossfades and editor preview are derived, not serialized.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Animator {
    #[serde(rename = "model", skip_serializing_if = "Option::is_none")]
    pub(crate) model_path: Option<String>,
    #[serde(skip)]
    pub(crate) model: Option<Handle<GltfModel>>,
    pub(crate) skin: usize,
    pub(crate) node: usize,
    // Multi-primitive glTF nodes have one Animator and share its pose with
    // their identity-transform primitive children. Being relative to the
    // actual parent keeps this binding valid in copies and prefab instances.
    #[serde(skip_serializing_if = "is_false")]
    pub(crate) follow_parent: bool,
    pub clip: String,
    pub speed: f32,
    pub looping: bool,
    pub autoplay: bool,
    #[serde(skip_serializing_if = "is_zero")]
    pub start_time: f32,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

impl Default for Animator {
    fn default() -> Self {
        Self {
            model_path: None,
            model: None,
            skin: 0,
            node: 0,
            follow_parent: false,
            clip: String::new(),
            speed: 1.0,
            looping: true,
            autoplay: true,
            start_time: 0.0,
        }
    }
}

impl Animator {
    pub fn new(model: Handle<GltfModel>, skin: usize, node: usize) -> Self {
        Self {
            model: Some(model),
            skin,
            node,
            ..Self::default()
        }
    }

    pub fn model(&self) -> Option<Handle<GltfModel>> {
        self.model
    }

    /// Asset address preserved on an Animator decoded from a scene file.
    pub fn model_asset_path(&self) -> Option<&str> {
        self.model_path.as_deref()
    }

    pub fn skin_index(&self) -> usize {
        self.skin
    }

    pub fn is_skin_follower(&self) -> bool {
        self.follow_parent
    }
}

/// Overrides only the rendered transform; the authored hierarchy and
/// authoritative physics poses remain untouched.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BoneAttachment {
    pub owner: Uuid,
    pub bone: String,
    pub offset: Transform,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnimationPlayback {
    pub name: String,
    pub time: f32,
    pub speed: f32,
    pub looping: bool,
}

/// What the previewed clip does in Edit, without changing the scene.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum AnimationPreview {
    /// The first pose of the default clip is shown.
    #[default]
    Off,
    Playing,
    /// Stopped at this clip time, in seconds.
    Held(f32),
}

/// How a second clip plays over the current one.
#[derive(Clone, Copy, Debug)]
pub struct AnimationOverlay<'a> {
    /// Covers this bone and everything below it, or the whole skeleton.
    pub bone: Option<&'a str>,
    pub fade_in: f32,
    pub fade_out: f32,
    pub speed: f32,
    pub looping: bool,
}

impl Default for AnimationOverlay<'_> {
    fn default() -> Self {
        Self {
            bone: None,
            fade_in: 0.1,
            fade_out: 0.1,
            speed: 1.0,
            looping: false,
        }
    }
}

/// A marker, or the end of a clip that does not loop, passed in one update.
#[derive(Clone, Debug)]
pub struct AnimationEvent {
    /// The entity with the Animator.
    pub entity: Uuid,
    pub clip: Arc<str>,
    marker: Option<Arc<str>>,
    pub(crate) order: usize,
}

impl AnimationEvent {
    pub(crate) fn new(clip: &Arc<str>, marker: Option<&ClipMarker>) -> Self {
        Self {
            entity: Uuid::nil(),
            clip: Arc::clone(clip),
            marker: marker.map(|marker| Arc::clone(&marker.name)),
            order: 0,
        }
    }

    pub fn marker(&self) -> &str {
        self.marker.as_deref().unwrap_or(CLIP_END)
    }
}

/// A mesh-local palette in the glTF skin's joint order and its conservative
/// mesh-local bounds. Both consume the same CPU joint pose as attachments.
#[derive(Default)]
pub struct RenderSkinPose {
    pub(crate) palette: Vec<Mat4>,
    pub(crate) local_bounds: Option<Aabb>,
}

impl RenderSkinPose {
    pub fn palette(&self) -> &[Mat4] {
        &self.palette
    }

    pub fn local_bounds(&self) -> Option<Aabb> {
        self.local_bounds
    }
}
