use anyhow::{Result, ensure};
use engine_scene::{SceneFile, SerializedEntity, Uuid};

use crate::state::{EditorMode, EditorState};

use super::{PlacementShortcut, geometry::subtree_entities};

impl EditorState {
    pub(crate) fn apply_placement_shortcut(&mut self, action: PlacementShortcut) -> Result<()> {
        use PlacementShortcut::{Copy, Delete, Duplicate, None, Paste};
        if self.mode() != EditorMode::Edit {
            return Ok(());
        }
        match action {
            None => Ok(()),
            Copy => self.copy_selection(),
            Delete => self.delete_selection(),
            Duplicate => self.duplicate_selection(),
            Paste => self.paste_selection(),
        }
    }

    fn check_placement_roots(&self, roots: &[Uuid]) -> Result<()> {
        for &uuid in roots {
            self.require_structure_unlocked(uuid)?;
        }
        Ok(())
    }

    fn copy_selection(&mut self) -> Result<()> {
        let roots = self.selected_roots();
        if roots.is_empty() {
            return Ok(());
        }
        self.check_placement_roots(&roots)?;
        self.finish_edit()?;
        let source = self.scene_document()?;
        self.placement.clipboard = self.placement_records(&source, &roots)?;
        self.placement.clipboard_roots = roots;
        self.placement.clipboard_selection = self.selection_ids().collect();
        Ok(())
    }

    fn duplicate_selection(&mut self) -> Result<()> {
        let roots = self.selected_roots();
        if roots.is_empty() {
            return Ok(());
        }
        self.check_placement_roots(&roots)?;
        self.finish_edit()?;
        let document = self.scene_document()?;
        let records = self.placement_records(&document, &roots)?;
        let selected: Vec<_> = self.selection_ids().collect();
        self.insert_placement_records(document, &records, &roots, &selected)
    }

    fn paste_selection(&mut self) -> Result<()> {
        if self.placement.clipboard.is_empty() {
            return Ok(());
        }
        self.finish_edit()?;
        let live = self.scene_document()?;
        let records = self.placement.clipboard.clone();
        let roots = self.placement.clipboard_roots.clone();
        let selected = self.placement.clipboard_selection.clone();
        self.insert_placement_records(live, &records, &roots, &selected)
    }

    fn delete_selection(&mut self) -> Result<()> {
        let roots = self.selected_roots();
        if roots.is_empty() {
            return Ok(());
        }
        self.check_placement_roots(&roots)?;
        self.finish_edit()?;
        if self.delete_linked_or_prefab_subtrees(&roots)? {
            return self.set_selection(Vec::new());
        }
        let before = self.scene_document()?;
        let removed = subtree_entities(self.scene(), &roots)?;
        let mut after = before.clone();
        after.entities.retain(|record| {
            self.scene()
                .entity_by_uuid(record.uuid)
                .is_none_or(|entity| !removed.contains(&entity))
        });
        self.replace_document(before, after)?;
        self.set_selection(Vec::new())
    }

    fn placement_records(
        &self,
        document: &SceneFile,
        roots: &[Uuid],
    ) -> Result<Vec<SerializedEntity>> {
        let entities = subtree_entities(self.scene(), roots)?;
        Ok(document
            .entities
            .iter()
            .filter(|record| {
                self.scene()
                    .entity_by_uuid(record.uuid)
                    .is_some_and(|entity| entities.contains(&entity))
            })
            .cloned()
            .collect())
    }

    fn insert_placement_records(
        &mut self,
        before: SceneFile,
        records: &[SerializedEntity],
        roots: &[Uuid],
        selected: &[Uuid],
    ) -> Result<()> {
        let (mut records, map) = SceneFile::duplicate_records(records, self.assets.root())?;
        crate::waypoints::normalize_copied_points(self.scene(), &mut records, &map)?;
        let copied_roots: Vec<_> = roots.iter().filter_map(|id| map.get(id).copied()).collect();
        let selected: Vec<_> = selected
            .iter()
            .filter_map(|id| map.get(id).copied())
            .collect();
        ensure!(
            copied_roots.len() == roots.len(),
            "cannot duplicate prefab children; Unpack first"
        );
        for record in &mut records {
            if copied_roots.contains(&record.uuid)
                && record
                    .parent
                    .is_some_and(|parent| self.scene().entity_by_uuid(parent).is_none())
            {
                // Clipboard contents remain useful after the parent/scene is gone.
                record.parent = None;
            }
        }
        let mut after = before.clone();
        after.entities.extend(records);
        self.replace_document(before, after)?;
        self.set_selection(selected)
    }
}
