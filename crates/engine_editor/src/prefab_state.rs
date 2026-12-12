//! Authoring transactions for prefab instances and their source files.

use std::{collections::BTreeMap, fs};

use anyhow::{Context, Result, ensure};
use engine_scene::{PrefabAsset, PrefabInstance, PrefabOverride};

use super::*;
use crate::{
    prefab_editor::{self, DocumentUndo, OverrideField, PrefabFileChange},
    undo::Placement,
};

impl EditorState {
    pub(crate) fn queue_prefab_document(&mut self, action: toolbar::Action) {
        self.prefab_document_action = Some(action);
    }

    pub(crate) fn take_prefab_document(&mut self) -> Option<toolbar::Action> {
        self.prefab_document_action.take()
    }

    pub(super) fn refresh_editor_prefabs(&mut self) {
        let scene = match &mut self.runtime {
            Some(session) if session.paused => session.simulation.scene_mut(),
            Some(_) => return, // Simulation watches the active Play scene.
            None => &mut self.editor_scene,
        };
        if self.prefab_watcher.refresh(scene, &mut self.assets) != 0 {
            self.advance_scene_revision();
            self.reset_inspector();
            self.reconcile_selection();
        }
    }

    pub(crate) fn scene_document(&self) -> Result<SceneFile> {
        Ok(SceneFile::from_scene(
            self.scene(),
            &SerializeContext {
                assets: &self.assets,
            },
            &self.components,
        )?)
    }

    pub(crate) fn replace_document(&mut self, before: SceneFile, after: SceneFile) -> Result<()> {
        self.require_edit()?;
        let change = DocumentUndo {
            before,
            after,
            file: None,
        };
        change.apply(
            true,
            &mut self.editor_scene,
            &mut self.assets,
            &self.components,
        )?;
        self.finish_document(change);
        Ok(())
    }

    fn staged_document(&mut self) -> Result<(SceneFile, Scene)> {
        self.require_edit()?;
        self.finish_edit()?;
        let before = self.scene_document()?;
        // Preserve the currently installed template revision, even if a file
        // on disk has just gone missing or failed live validation.
        let staged = self.editor_scene.clone_scene(&self.components)?;
        Ok((before, staged))
    }

    fn commit_staged(
        &mut self,
        before: SceneFile,
        staged: Scene,
        file: Option<PrefabFileChange>,
    ) -> Result<()> {
        let after = SceneFile::from_scene(
            &staged,
            &SerializeContext {
                assets: &self.assets,
            },
            &self.components,
        )?;
        if let Some(file) = &file {
            file.apply(self.assets.root(), true)?;
        }
        self.editor_scene = staged;
        self.finish_document(DocumentUndo {
            before,
            after,
            file,
        });
        Ok(())
    }

    fn finish_document(&mut self, change: DocumentUndo) {
        if change.file.is_some() {
            self.asset_browser.refresh();
        }
        self.push(EditorCommand::Document {
            change: Box::new(change),
        });
        self.advance_scene_revision();
        self.reset_inspector();
        self.reconcile_selection();
    }

    pub(crate) fn require_structure_unlocked(&self, uuid: Uuid) -> Result<()> {
        let entity = self.resolve(uuid)?;
        ensure!(
            !self
                .scene()
                .prefab_node(entity)
                .is_some_and(|node| node.root_uuid != uuid),
            "cannot move or delete a prefab node; Unpack the instance first"
        );
        Ok(())
    }

    pub(crate) fn default_prefab_path(&self, uuid: Uuid) -> Result<String> {
        let entity = self.resolve(uuid)?;
        let tag = self.scene().component::<Tag>(entity);
        Ok(prefab_editor::default_path(
            tag.as_ref().map_or("Prefab", |tag| tag.0.as_str()),
        ))
    }

    pub(crate) fn create_prefab(&mut self, root_uuid: Uuid, address: AssetPath) -> Result<()> {
        self.require_edit()?;
        self.require_structure_unlocked(root_uuid)?;
        ensure!(
            prefab_editor::is_prefab(&address),
            "use a relative .prefab.ron path"
        );
        ensure!(
            !self.scene_path().is_some_and(prefab_editor::is_prefab),
            "nested prefabs are not supported"
        );
        let root = self.resolve(root_uuid)?;
        ensure!(
            !prefab_editor::is_inside_instance(self.scene(), root)
                && !prefab_editor::contains_instance(self.scene(), root),
            "nested prefabs are not supported; Unpack first"
        );
        let (before, mut staged) = self.staged_document()?;
        let root = staged
            .entity_by_uuid(root_uuid)
            .context("prefab source root")?;
        let placement = Placement::capture(&staged, root_uuid)?;
        let parent = staged.parent(root);
        let prefab = PrefabAsset::from_subtree(
            &staged,
            root,
            &SerializeContext {
                assets: &self.assets,
            },
            &self.components,
        )?;
        let instance =
            PrefabInstance::new(Uuid::new_v4(), address.clone(), prefab.root_transform()?);
        let mut remap = BTreeMap::new();
        let mut todo = vec![root];
        while let Some(entity) = todo.pop() {
            let uuid = staged.uuid(entity).context("prefab source node")?;
            remap.insert(uuid, Uuid::new_v5(&instance.instance_uuid, uuid.as_bytes()));
            if let Some(children) = staged.children(entity) {
                todo.extend_from_slice(&children.0);
            }
        }
        staged.despawn_recursive(root)?;
        let entity = staged.instantiate_prefab(
            &prefab,
            instance,
            parent,
            &mut DeserializeContext::new(&mut self.assets),
            &self.components,
        )?;
        let uuid = staged.uuid(entity).context("new prefab root")?;
        undo::place_entity(&mut staged, uuid, placement)?;
        staged.remap_prefab_entity_references(&remap)?;

        let root_dir = self.assets.root();
        let prefab_dir = root_dir.join("prefabs");
        let default_directory = address
            .to_string()
            .rsplit_once('/')
            .is_some_and(|(dir, _)| dir == "prefabs");
        // New projects need not ship an empty assets/prefabs/ directory.
        // create_dir only creates the direct child of the known asset root.
        if default_directory && !prefab_dir.exists() {
            fs::create_dir(&prefab_dir)?;
        }
        let file = PrefabFileChange {
            address,
            before: None,
            after: prefab.to_ron()?.into_bytes(),
        };
        self.commit_staged(before, staged, Some(file))?;
        self.select_from_viewport(Some(uuid))?;
        Ok(())
    }

    pub(crate) fn instantiate_prefab(
        &mut self,
        path: &AssetPath,
        parent_uuid: Option<Uuid>,
        position: Vec3,
    ) -> Result<()> {
        ensure!(
            !self.scene_path().is_some_and(prefab_editor::is_prefab),
            "nested prefabs are not supported"
        );
        let (before, mut staged) = self.staged_document()?;
        let parent = parent_uuid
            .map(|uuid| staged.entity_by_uuid(uuid).context("prefab drop target"))
            .transpose()?;
        ensure!(
            parent.is_none_or(|parent| !prefab_editor::is_inside_instance(&staged, parent)),
            "nested prefabs are not supported; Unpack first"
        );
        let prefab = PrefabAsset::load(path, self.assets.root())?;
        let transform = Transform {
            position,
            ..prefab.root_transform()?
        };
        let entity = staged.instantiate_prefab(
            &prefab,
            PrefabInstance::new(Uuid::new_v4(), path.clone(), transform),
            parent,
            &mut DeserializeContext::new(&mut self.assets),
            &self.components,
        )?;
        let uuid = staged.uuid(entity).context("new prefab root")?;
        self.commit_staged(before, staged, None)?;
        self.select_from_viewport(Some(uuid))?;
        Ok(())
    }

    pub(crate) fn prefab_data(&self, root: Uuid) -> Result<PrefabInstance> {
        Ok(self.scene().capture_prefab_instance(
            root,
            &SerializeContext {
                assets: &self.assets,
            },
            &self.components,
        )?)
    }

    pub(crate) fn revert_prefab(
        &mut self,
        root: Uuid,
        field: Option<(Uuid, OverrideField)>,
    ) -> Result<()> {
        let (before, mut staged) = self.staged_document()?;
        let mut instance = staged.capture_prefab_instance(
            root,
            &SerializeContext {
                assets: &self.assets,
            },
            &self.components,
        )?;
        let asset = PrefabAsset::load(&instance.path, self.assets.root())?;
        if let Some((source, field)) = field {
            if let Some(components) = instance.overrides.get_mut(&source) {
                match field.path {
                    Some(path) => {
                        if let Some(PrefabOverride::Fields(fields)) =
                            components.get_mut(&field.component)
                        {
                            fields.remove(&path);
                            if fields.is_empty() {
                                components.remove(&field.component);
                            }
                        }
                    }
                    None => {
                        components.remove(&field.component);
                    }
                }
                if components.is_empty() {
                    instance.overrides.remove(&source);
                }
            }
        } else {
            instance.overrides.clear();
        }
        staged.replace_prefab_instance(
            root,
            &asset,
            instance,
            &mut DeserializeContext::new(&mut self.assets),
            &self.components,
        )?;
        self.commit_staged(before, staged, None)?;
        Ok(())
    }

    pub(crate) fn apply_prefab(&mut self, root: Uuid) -> Result<()> {
        let (before, mut staged) = self.staged_document()?;
        let mut instance = staged.capture_prefab_instance(
            root,
            &SerializeContext {
                assets: &self.assets,
            },
            &self.components,
        )?;
        let path = instance.path.clone();
        let disk = prefab_editor::file_path(self.assets.root(), &path)?;
        let old_bytes = fs::read(&disk)?;
        let old_scene = SceneFile::from_ron(std::str::from_utf8(&old_bytes)?)?;
        let old = PrefabAsset::try_from_scene_file(old_scene)?;
        let replacement = staged.apply_instance_to_prefab(
            root,
            &old,
            &SerializeContext {
                assets: &self.assets,
            },
            &self.components,
        )?;
        let bytes = replacement.to_ron()?.into_bytes();
        instance.overrides.clear();
        staged.replace_prefab_instance(
            root,
            &replacement,
            instance,
            &mut DeserializeContext::new(&mut self.assets),
            &self.components,
        )?;
        staged.reload_prefab(
            &path,
            &replacement,
            &mut DeserializeContext::new(&mut self.assets),
            &self.components,
        )?;
        let file = PrefabFileChange {
            address: path,
            before: Some(old_bytes),
            after: bytes,
        };
        self.commit_staged(before, staged, Some(file))
    }

    pub(crate) fn unpack_prefab(&mut self, root: Uuid) -> Result<()> {
        let (before, mut staged) = self.staged_document()?;
        let mut scratch = Vec::new();
        let mut resolution = Vec::new();
        staged.visit_scripts(&mut scratch, |owner, script| {
            let Some(entity) = staged.entity_by_uuid(owner) else {
                return;
            };
            if staged.prefab_node(entity).is_some_and(|node| node.root_uuid == root) {
                match engine_scripting::materialize_prefab_entity_defaults(
                    &staged, owner, script, self.assets.root(),
                ) {
                    Ok(Some(script)) => resolution.push((entity, script)),
                    Ok(None) => {}
                    Err(error) => tracing::warn!(%owner, %error, "Could not read script property defaults while unpacking prefab"),
                }
            }
        });
        for (entity, script) in resolution {
            staged.set_script(entity, script)?;
        }
        ensure!(
            staged.unpack_prefab(root),
            "prefab instance no longer exists"
        );
        self.commit_staged(before, staged, None)
    }

    pub(crate) fn delete_linked_or_prefab_subtrees(&mut self, roots: &[Uuid]) -> Result<bool> {
        let scene = self.scene();
        let entities = roots
            .iter()
            .map(|&uuid| self.resolve(uuid))
            .collect::<Result<Vec<_>>>()?;
        let removed = |mut entity, _: Uuid| loop {
            if entities.contains(&entity) {
                return true;
            }
            if let Some(parent) = scene.parent(entity) {
                entity = parent;
            } else {
                return false;
            }
        };
        let changes = crate::waypoints::removed_links(scene, removed);
        if changes.is_empty()
            && !entities
                .iter()
                .any(|&entity| prefab_editor::contains_instance(scene, entity))
        {
            return Ok(false);
        }
        let (before, mut staged) = self.staged_document()?;
        crate::waypoints::apply_links(&mut staged, &changes, true)?;
        for uuid in roots {
            let entity = staged
                .entity_by_uuid(*uuid)
                .context("entity no longer exists")?;
            staged.despawn_recursive(entity)?;
        }
        self.commit_staged(before, staged, None)?;
        Ok(true)
    }

    pub(super) fn remove_linked_waypoint(&mut self, uuid: Uuid) -> Result<bool> {
        let scene = self.scene();
        let point = self.resolve(uuid)?;
        if scene.component::<engine_scene::Waypoint>(point).is_none() {
            return Ok(false);
        }
        let changes = crate::waypoints::removed_links(scene, |_, removed| removed == uuid);
        if changes.is_empty() {
            return Ok(false);
        }
        let (before, mut staged) = self.staged_document()?;
        crate::waypoints::apply_links(&mut staged, &changes, true)?;
        let point = staged
            .entity_by_uuid(uuid)
            .context("waypoint no longer exists")?;
        self.components
            .get("Waypoint")
            .context("registered waypoint component")?
            .remove(&mut staged, point)?;
        self.commit_staged(before, staged, None)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use engine_scene::{ScriptComponent, ScriptPropValue, prefab_node_uuid};

    use super::*;

    fn editor(root: &Path) -> Result<EditorState> {
        EditorState::with_root(root, LogBuffer::new(32))
    }

    fn tree(state: &mut EditorState) -> Result<(Uuid, Uuid)> {
        let root = state.scene_mut().spawn()?;
        state.scene_mut().set_tag(root, Tag("Lamp".into()))?;
        state.scene_mut().set_transform(
            root,
            Transform {
                position: Vec3::new(2.0, 3.0, 4.0),
                ..Transform::default()
            },
        )?;
        let child = state.scene_mut().spawn()?;
        state.scene_mut().set_tag(child, Tag("Shade".into()))?;
        state.scene_mut().set_parent(child, Some(root))?;
        Ok((
            state.scene().uuid(root).context("source root")?,
            state.scene().uuid(child).context("source child")?,
        ))
    }

    fn transform(state: &EditorState, id: Uuid) -> Result<Transform> {
        Ok(*state
            .scene()
            .component::<Transform>(state.resolve(id)?)
            .context("entity transform")?)
    }

    #[test]
    fn create_prefab_swaps_the_hierarchy_and_file_in_one_step() -> Result<()> {
        let files = tempfile::tempdir()?;
        let mut state = editor(files.path())?;
        let (source_root, source_child) = tree(&mut state)?;
        let other = state.scene_mut().spawn()?;
        let other_id = state.scene().uuid(other).context("other")?;
        let mut script = ScriptComponent::new("scripts/fixture.luau");
        script
            .props
            .insert("target".into(), ScriptPropValue::Entity(Some(source_child)));
        state.scene_mut().set_script(other, script)?;

        let path: AssetPath = state.default_prefab_path(source_root)?.parse()?;
        let file = files.path().join(path.to_string());
        assert_eq!(path.to_string(), "prefabs/Lamp.prefab.ron");
        state.create_prefab(source_root, path)?;
        let root = state.selected.context("new instance selection")?;
        let instance = state.prefab_data(root)?;
        let child = prefab_node_uuid(instance.instance_uuid, source_child);
        assert_eq!(instance.root_transform.position, Vec3::new(2.0, 3.0, 4.0));
        assert!(state.resolve(source_root).is_err());
        assert!(file.is_file());
        assert_eq!(
            state
                .scene()
                .component::<ScriptComponent>(state.resolve(other_id)?)
                .context("fixture script")?
                .props["target"],
            ScriptPropValue::Entity(Some(child))
        );
        let made = fs::read(&file)?;
        state.undo_or_redo(false)?;
        assert!(!file.exists());
        assert!(state.resolve(source_root).is_ok());
        assert!(state.resolve(root).is_err());
        assert_eq!(
            state
                .scene()
                .component::<ScriptComponent>(state.resolve(other_id)?)
                .context("restored script")?
                .props["target"],
            ScriptPropValue::Entity(Some(source_child))
        );
        state.undo_or_redo(true)?;
        assert_eq!(fs::read(&file)?, made);
        assert_eq!(
            state.prefab_data(root)?.instance_uuid,
            instance.instance_uuid
        );
        assert!(state.resolve(child).is_ok());
        Ok(())
    }

    #[test]
    fn members_require_unpack_but_allow_ordinary_scene_children() -> Result<()> {
        let files = tempfile::tempdir()?;
        let mut state = editor(files.path())?;
        let (source_root, source_child) = tree(&mut state)?;
        state.create_prefab(source_root, "prefabs/Lamp.prefab.ron".parse()?)?;
        let root = state.selected.context("instance selection")?;
        let instance = state.prefab_data(root)?;
        let child = prefab_node_uuid(instance.instance_uuid, source_child);
        assert!(
            state
                .delete_entity(child)
                .unwrap_err()
                .to_string()
                .contains("Unpack")
        );
        assert!(
            state
                .reparent(child, None)
                .unwrap_err()
                .to_string()
                .contains("Unpack")
        );
        state.create_entity(Some(child), None)?;
        let ordinary = state.selected.context("ordinary child selection")?;
        let ordinary_entity = state.resolve(ordinary)?;
        assert!(state.scene().prefab_node(ordinary_entity).is_none());

        state.unpack_prefab(root)?;
        assert!(state.scene().prefab_node(state.resolve(child)?).is_none());
        assert_eq!(
            state.scene().parent(state.resolve(ordinary)?),
            Some(state.resolve(child)?)
        );
        state.undo_or_redo(false)?;
        assert!(state.scene().prefab_node(state.resolve(child)?).is_some());
        assert_eq!(
            state.scene().parent(state.resolve(ordinary)?),
            Some(state.resolve(child)?)
        );
        state.undo_or_redo(true)?;
        assert!(state.scene().prefab_node(state.resolve(child)?).is_none());
        Ok(())
    }

    #[test]
    fn per_field_revert_apply_and_disk_conflict_preserve_other_overrides() -> Result<()> {
        let files = tempfile::tempdir()?;
        let mut state = editor(files.path())?;
        let (source_root, source_child) = tree(&mut state)?;
        let path: AssetPath = "prefabs/Lamp.prefab.ron".parse()?;
        state.create_prefab(source_root, path.clone())?;
        let first = state.selected.context("first instance")?;
        let first_child = prefab_node_uuid(state.prefab_data(first)?.instance_uuid, source_child);
        state.instantiate_prefab(&path, None, Vec3::new(4.0, 5.0, 6.0))?;
        let second = state.selected.context("second instance")?;
        let second_child = prefab_node_uuid(state.prefab_data(second)?.instance_uuid, source_child);
        let first_entity = state.resolve(first_child)?;
        state.scene_mut().set_transform(
            first_entity,
            Transform {
                position: Vec3::X,
                scale: Vec3::splat(3.0),
                ..Transform::default()
            },
        )?;
        let second_entity = state.resolve(second_child)?;
        state
            .scene_mut()
            .set_tag(second_entity, Tag("My Shade".into()))?;

        let first_before = state.prefab_data(first)?;
        let PrefabOverride::Fields(fields) = &first_before.overrides[&source_child]["Transform"]
        else {
            anyhow::bail!("Transform changes should remain field-level");
        };
        let key = fields
            .keys()
            .find(|key| key.first().is_some_and(|part| part == "position"))
            .cloned()
            .context("position override")?;
        state.revert_prefab(
            first,
            Some((
                source_child,
                OverrideField {
                    component: "Transform".into(),
                    path: Some(key),
                },
            )),
        )?;
        assert_eq!(transform(&state, first_child)?.position, Vec3::ZERO);
        assert_eq!(transform(&state, first_child)?.scale, Vec3::splat(3.0));

        let disk = files.path().join(path.to_string());
        let before = fs::read(&disk)?;
        state.apply_prefab(first)?;
        let applied = fs::read(&disk)?;
        assert_ne!(before, applied);
        assert_eq!(transform(&state, second_child)?.scale, Vec3::splat(3.0));
        assert_eq!(
            transform(&state, second)?.position,
            Vec3::new(4.0, 5.0, 6.0)
        );
        assert_eq!(
            state
                .scene()
                .component::<Tag>(state.resolve(second_child)?)
                .context("overridden tag")?
                .0,
            "My Shade"
        );
        let mut external = applied.clone();
        external.extend_from_slice(b"\n");
        fs::write(&disk, &external)?;
        assert!(
            state
                .undo_or_redo(false)
                .unwrap_err()
                .to_string()
                .contains("changed on disk")
        );
        assert_eq!(fs::read(&disk)?, external);
        assert_eq!(transform(&state, second_child)?.scale, Vec3::splat(3.0));

        fs::write(&disk, &applied)?;
        state.undo_or_redo(false)?;
        assert_eq!(fs::read(&disk)?, before);
        assert_eq!(transform(&state, first_child)?.scale, Vec3::splat(3.0));
        assert_eq!(transform(&state, second_child)?.scale, Vec3::ONE);
        state.undo_or_redo(true)?;
        assert_eq!(fs::read(&disk)?, applied);
        assert_eq!(transform(&state, second_child)?.scale, Vec3::splat(3.0));
        Ok(())
    }

    #[test]
    fn editor_prefab_watch_keeps_local_overrides_and_rejects_a_bad_revision() -> Result<()> {
        let files = tempfile::tempdir()?;
        let mut state = editor(files.path())?;
        let (source_root, source_child) = tree(&mut state)?;
        let path: AssetPath = "prefabs/Lamp.prefab.ron".parse()?;
        state.create_prefab(source_root, path.clone())?;
        let root = state.selected.context("instance selection")?;
        let child = prefab_node_uuid(state.prefab_data(root)?.instance_uuid, source_child);
        let child_entity = state.resolve(child)?;
        state
            .scene_mut()
            .set_tag(child_entity, Tag("Custom shade".into()))?;
        let before = state.scene_revision();

        let disk = files.path().join(path.to_string());
        let mut source = SceneFile::read(&disk)?;
        let changed = source
            .entities
            .iter_mut()
            .find(|entity| entity.uuid == source_root)
            .context("prefab's authored root")?;
        changed
            .components
            .insert("Tag".into(), ron::Value::String("Revised lamp".into()));
        PrefabAsset::try_from_scene_file(source)?.write_atomic(&disk)?;
        state.update_scene(Duration::ZERO, &mut InputState::default())?;
        assert_ne!(state.scene_revision(), before);
        let root_tag = |state: &EditorState| -> Result<String> {
            Ok(state
                .scene()
                .component::<Tag>(state.resolve(root)?)
                .context("prefab root tag")?
                .0
                .clone())
        };
        assert_eq!(root_tag(&state)?, "Revised lamp");
        assert_eq!(
            state
                .scene()
                .component::<Tag>(state.resolve(child)?)
                .context("instance override")?
                .0,
            "Custom shade"
        );

        fs::write(&disk, b"invalid prefab")?;
        state.prefab_watcher.reset();
        let before_bad_revision = state.scene_revision();
        state.update_scene(Duration::ZERO, &mut InputState::default())?;
        assert_eq!(state.scene_revision(), before_bad_revision);
        assert_eq!(root_tag(&state)?, "Revised lamp");
        Ok(())
    }
}
