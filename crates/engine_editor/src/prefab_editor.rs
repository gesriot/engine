//! Prefab commands that edit both the authoring document and an asset file.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use engine_assets::{AssetPath, AssetServer};
use engine_render::PickingRay;
use engine_scene::{
    ComponentRegistry, DeserializeContext, Entity, PrefabOverride, Scene, SceneFile, Tag, Uuid,
    prefab_node_uuid,
};
use glam::Vec3;
use tempfile::NamedTempFile;

use crate::{
    state::{EditorMode, EditorState},
    toolbar,
};

pub(crate) fn is_prefab(path: &AssetPath) -> bool {
    let path_text = path.to_string();
    !path.is_builtin()
        && !path_text.contains(['#', ':'])
        && path_text.to_ascii_lowercase().ends_with(".prefab.ron")
}

pub(crate) fn drop_position(ray: PickingRay, hit: Option<f32>) -> Option<Vec3> {
    if let Some(distance) = hit {
        return Some(ray.point_at(distance));
    }
    let dy = ray.direction().y;
    if dy.abs() < 1.0e-6 {
        return None;
    }
    let distance = -ray.point_at(0.0).y / dy;
    (distance.is_finite() && distance >= 0.0).then(|| ray.point_at(distance))
}

pub(crate) fn default_path(tag: &str) -> String {
    let safe = tag
        .chars()
        .map(|ch| {
            if ch.is_control()
                || matches!(
                    ch,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '#'
                )
            {
                '-'
            } else {
                ch
            }
        })
        .collect::<String>();
    let safe = match safe.trim_matches(['-', ' ', '.']) {
        "" => "Prefab",
        safe => safe,
    };
    let uppercase = safe.split('.').next().unwrap_or(safe).to_ascii_uppercase();
    let reserved = matches!(uppercase.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            uppercase
                .strip_prefix(prefix)
                .is_some_and(|number| number.len() == 1 && number.as_bytes()[0].is_ascii_digit())
        });
    format!(
        "prefabs/{}{safe}.prefab.ron",
        if reserved { "_" } else { "" }
    )
}

pub(crate) fn contains_instance(scene: &Scene, root: Entity) -> bool {
    let mut todo = vec![root];
    while let Some(entity) = todo.pop() {
        if scene
            .uuid(entity)
            .is_some_and(|uuid| scene.prefab_instance(uuid).is_some())
        {
            return true;
        }
        if let Some(children) = scene.children(entity) {
            todo.extend_from_slice(&children.0);
        }
    }
    false
}

pub(crate) fn is_inside_instance(scene: &Scene, mut entity: Entity) -> bool {
    loop {
        if scene.prefab_node(entity).is_some() {
            return true;
        }
        let Some(parent) = scene.parent(entity) else {
            return false;
        };
        entity = parent;
    }
}

#[derive(Debug)]
pub(crate) struct DocumentUndo {
    pub(crate) before: SceneFile,
    pub(crate) after: SceneFile,
    pub(crate) file: Option<PrefabFileChange>,
}

impl DocumentUndo {
    pub(crate) fn apply(
        &self,
        redo: bool,
        scene: &mut Scene,
        assets: &mut AssetServer,
        registry: &ComponentRegistry,
    ) -> Result<()> {
        if let Some(file) = &self.file {
            file.apply(assets.root(), redo)?;
        }

        // Authoring scenes resolve prefab records from the asset file. Change
        // that file first so we can resolve the correct revision on Undo/Redo.
        let wanted = if redo { &self.after } else { &self.before };
        match wanted
            .clone()
            .into_scene(&mut DeserializeContext::new(assets), registry)
        {
            Ok(incoming) => {
                *scene = incoming;
                Ok(())
            }
            Err(error) => {
                if let Some(file) = &self.file {
                    file.apply(assets.root(), !redo).with_context(|| {
                        format!("failed to roll back prefab file after scene error: {error}")
                    })?;
                }
                Err(error.into())
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct PrefabFileChange {
    pub(crate) address: AssetPath,
    pub(crate) before: Option<Vec<u8>>,
    pub(crate) after: Vec<u8>,
}

impl PrefabFileChange {
    pub(crate) fn apply(&self, root: &Path, forward: bool) -> Result<()> {
        let path = file_path(root, &self.address)?;
        let (expected, wanted) = if forward {
            (self.before.as_deref(), Some(self.after.as_slice()))
        } else {
            (Some(self.after.as_slice()), self.before.as_deref())
        };
        check_file(&path, expected)?;
        match wanted {
            Some(bytes) => {
                let mut file = NamedTempFile::new_in(path.parent().context("prefab parent")?)?;
                file.write_all(bytes)?;
                File::sync_all(file.as_file())?;
                check_file(&path, expected)?;
                if expected.is_none() {
                    file.persist_noclobber(&path)?;
                } else {
                    file.persist(&path)?;
                }
            }
            None => fs::remove_file(&path)?,
        }
        Ok(())
    }
}

pub(crate) fn file_path(root: &Path, address: &AssetPath) -> Result<PathBuf> {
    ensure!(is_prefab(address), "use a relative .prefab.ron path");
    let path = toolbar::disk_path(root, address, false)?;
    if path.exists() {
        let root = root.canonicalize()?;
        ensure!(
            path.canonicalize()?.starts_with(root),
            "prefab path escapes the asset root: {}",
            path.display()
        );
    }
    Ok(path)
}

fn check_file(path: &Path, expected: Option<&[u8]>) -> Result<()> {
    let actual = match fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    ensure!(
        actual.as_deref() == expected,
        "prefab file changed on disk: {}; operation cancelled",
        path.display()
    );
    Ok(())
}

#[derive(Clone, Debug)]
pub(crate) struct OverrideField {
    pub(crate) component: String,
    pub(crate) path: Option<Vec<String>>,
}

impl OverrideField {
    fn label(&self) -> String {
        self.path.as_ref().map_or_else(
            || format!("{} (component)", self.component),
            |segments| format!("{}.{}", self.component, segments.join(".")),
        )
    }
}

/// Returns true when a command replaced the current scene, invalidating any
/// component borrows acquired before drawing the prefab header.
pub(crate) fn show_inspector(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    uuid: Uuid,
) -> Result<bool> {
    let entity = state.resolve(uuid)?;
    let Some(node) = state.scene().prefab_node(entity) else {
        return Ok(false);
    };
    let instance = state.prefab_data(node.root_uuid)?;
    let is_root = uuid == node.root_uuid;
    ui.group(|ui| -> Result<bool> {
        ui.strong(if is_root {
            "Prefab instance"
        } else {
            "Prefab node"
        });
        ui.label(instance.path.to_string());
        if !is_root {
            ui.weak("Unpack the instance before moving or deleting this node.");
        }
        if state.mode() != EditorMode::Edit {
            return Ok(false);
        }
        if is_root {
            let mut operation = None;
            ui.horizontal_wrapped(|ui| {
                if ui.button("Open Prefab").clicked() {
                    operation = Some(0);
                }
                if ui
                    .add_enabled(
                        !instance.overrides.is_empty(),
                        egui::Button::new("Apply All"),
                    )
                    .clicked()
                {
                    operation = Some(1);
                }
                if ui
                    .add_enabled(
                        !instance.overrides.is_empty(),
                        egui::Button::new("Revert All"),
                    )
                    .clicked()
                {
                    operation = Some(2);
                }
                if ui.button("Unpack").clicked() {
                    operation = Some(3);
                }
            });
            match operation {
                Some(0) => {
                    state.queue_prefab_document(toolbar::Action::Load(instance.path.clone()));
                    return Ok(false);
                }
                Some(1) => state.apply_prefab(node.root_uuid)?,
                Some(2) => state.revert_prefab(node.root_uuid, None)?,
                Some(3) => state.unpack_prefab(node.root_uuid)?,
                _ => {}
            }
            if operation.is_some() {
                return Ok(true);
            }
        }
        let mut selection = None;
        for (&source, components) in &instance.overrides {
            if !is_root && source != node.source_uuid {
                continue;
            }
            ui.push_id(source, |ui| {
                if source == node.source_uuid {
                    ui.strong("Overrides");
                } else {
                    let projected = prefab_node_uuid(instance.instance_uuid, source);
                    if let Some(entity) = state.scene().entity_by_uuid(projected) {
                        let tag = state.scene().component::<Tag>(entity);
                        ui.strong(tag.as_ref().map_or("Node overrides", |tag| tag.0.as_str()));
                    } else {
                        ui.weak(format!("Missing source node: {source}"));
                    }
                }
                let mut clicked = None;
                for (component, overwritten) in components {
                    match overwritten {
                        PrefabOverride::Fields(fields) => {
                            for field in fields.keys() {
                                draw_override(
                                    ui,
                                    OverrideField {
                                        component: component.clone(),
                                        path: Some(field.clone()),
                                    },
                                    &mut clicked,
                                );
                            }
                        }
                        PrefabOverride::Replace(_) | PrefabOverride::Remove => {
                            draw_override(
                                ui,
                                OverrideField {
                                    component: component.clone(),
                                    path: None,
                                },
                                &mut clicked,
                            );
                        }
                    }
                }
                if let Some(field) = clicked {
                    selection = Some((source, field));
                }
            });
        }
        if let Some(field) = selection {
            state.revert_prefab(node.root_uuid, Some(field))?;
            return Ok(true);
        }
        Ok(false)
    })
    .inner
}

fn draw_override(ui: &mut egui::Ui, field: OverrideField, clicked: &mut Option<OverrideField>) {
    let label = field.label();
    let revert = ui
        .push_id(&label, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(label.as_str());
                ui.small_button("Revert").clicked()
            })
            .inner
        })
        .inner;
    if revert {
        *clicked = Some(field);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat4, Vec2};

    #[test]
    fn defaults_keep_portable_tags_and_sanitize_separators_or_devices() {
        assert_eq!(default_path("Lamp"), "prefabs/Lamp.prefab.ron");
        assert_eq!(default_path("../My prop"), "prefabs/My prop.prefab.ron");
        assert_eq!(default_path("Con"), "prefabs/_Con.prefab.ron");
    }

    #[test]
    fn viewport_drop_prefers_the_mesh_then_hits_the_ground() -> Result<()> {
        let view = Mat4::look_at_rh(Vec3::new(1.0, 4.0, 5.0), Vec3::X, Vec3::Y);
        let projection = Mat4::perspective_rh(0.8, 1.0, 0.1, 10.0);
        let ray = PickingRay::from_viewport(projection * view, Vec2::splat(0.5))
            .context("valid camera ray")?;
        assert_eq!(drop_position(ray, Some(2.0)), Some(ray.point_at(2.0)));
        let ground = drop_position(ray, None).context("downward ray hits ground")?;
        assert!(ground.abs_diff_eq(Vec3::X, 1.0e-4), "ground hit: {ground}");
        Ok(())
    }
}
