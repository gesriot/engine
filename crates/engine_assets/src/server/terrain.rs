use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use crate::{
    AlphaMode, AssetError, AssetPath, TerrainData, TerrainError, TerrainPaths, TerrainRect,
};

use super::AssetServer;

impl AssetServer {
    pub fn terrain(&self, path: &AssetPath) -> Option<&TerrainData> {
        self.terrain_arc(path).map(Arc::as_ref)
    }

    /// Keep a snapshot alive while executing a Lua hook or crossing a scene
    /// boundary. Editor writes use copy-on-write if someone still holds it.
    pub fn terrain_arc(&self, path: &AssetPath) -> Option<&Arc<TerrainData>> {
        self.terrains.get(path).map(|entry| &entry.data)
    }

    /// Mutable pixel data for an editor stroke. Notify the dirty rectangle
    /// with `invalidate_terrain` before the next render.
    pub fn terrain_mut(&mut self, path: &AssetPath) -> Option<&mut TerrainData> {
        self.terrains
            .get_mut(path)
            .map(|entry| Arc::make_mut(&mut entry.data))
    }

    pub fn terrain_layout_revision(&self, path: &AssetPath) -> Option<u64> {
        self.terrains.get(path).map(|entry| entry.layout_revision)
    }

    pub fn terrain_collision_revision(&self, path: &AssetPath) -> Option<u64> {
        self.terrains
            .get(path)
            .map(|entry| entry.collision_revision)
    }

    pub fn terrain_splat_revision(&self, path: &AssetPath) -> Option<u64> {
        self.terrains.get(path).map(|entry| entry.splat_revision)
    }

    /// The latest paint region and the revision it was applied to, when
    /// incremental upload is possible. A consumer that skipped that revision
    /// must upload the entire map.
    pub fn terrain_splat_dirty(&self, path: &AssetPath) -> Option<(u64, TerrainRect)> {
        self.terrains.get(path)?.splat_dirty
    }

    pub fn terrain_chunk_revisions(&self, path: &AssetPath) -> Option<&[u64]> {
        self.terrains
            .get(path)
            .map(|entry| entry.chunk_revisions.as_slice())
    }

    pub fn load_terrain(&mut self, path: &AssetPath) -> Result<(), TerrainError> {
        if self.terrains.contains_key(path) {
            return Ok(());
        }
        self.reload_terrain(path)
    }

    /// Check all three files and resolve every layer before replacing the
    /// live copy. An invalid edit never makes the current terrain disappear.
    pub fn reload_terrain(&mut self, path: &AssetPath) -> Result<(), TerrainError> {
        let paths = TerrainPaths::new(path)?;
        let data = TerrainData::load(&self.root, &paths)?;
        self.validate_terrain_layers(&data)?;
        let files = TerrainFiles::new(&self.root, paths);
        if let Some(old) = self.terrains.get_mut(path)
            && !old.unsaved
            && old.data.as_ref() == &data
        {
            old.files = files;
            return Ok(());
        }
        let mut entry = TerrainEntry::new(data, files, false);
        if let Some(old) = self.terrains.get(path)
            && old.data.heights == entry.data.heights
            && old.data.info.size == entry.data.info.size
            && old.data.info.step == entry.data.info.step
            && old.data.info.min_height == entry.data.info.min_height
            && old.data.info.max_height == entry.data.info.max_height
        {
            entry.collision_revision = old.collision_revision;
        }
        self.terrains.insert(path.clone(), entry);
        Ok(())
    }

    pub fn insert_terrain(
        &mut self,
        path: AssetPath,
        data: TerrainData,
    ) -> Result<(), TerrainError> {
        if self.terrains.contains_key(&path) {
            return Err(TerrainError::Duplicate(path));
        }
        let paths = TerrainPaths::new(&path)?;
        data.validate()?;
        self.validate_terrain_layers(&data)?;
        let files = TerrainFiles::new(&self.root, paths);
        self.terrains
            .insert(path, TerrainEntry::new(data, files, true));
        Ok(())
    }

    fn validate_terrain_layers(&mut self, terrain: &TerrainData) -> Result<(), TerrainError> {
        for (index, layer) in terrain.info.layers.iter().enumerate() {
            let number = index + 1;
            let load_error = |source| TerrainError::LayerMaterial {
                layer: number,
                material: layer.material.clone(),
                source: Box::new(source),
            };
            let handle = self.load_material(&layer.material).map_err(load_error)?;
            let material = self
                .material(handle)
                .ok_or_else(|| load_error(AssetError::NotLoaded(layer.material.clone())))?;
            if material.alpha_mode != AlphaMode::Opaque {
                return Err(TerrainError::LayerAlpha {
                    layer: number,
                    material: layer.material.clone(),
                });
            }
            let textures = [
                material.base_color_texture,
                material.normal_texture,
                material.metallic_roughness_texture,
                material.occlusion_texture,
                material.emissive_texture,
            ];
            if self.incomplete_materials.contains(&handle)
                || textures
                    .into_iter()
                    .flatten()
                    .any(|slot| self.texture(slot.texture).is_none())
            {
                return Err(TerrainError::LayerTexture {
                    layer: number,
                    material: layer.material.clone(),
                });
            }
        }
        Ok(())
    }

    pub fn invalidate_terrain(
        &mut self,
        path: &AssetPath,
        rect: TerrainRect,
        heights: bool,
        splat: bool,
    ) {
        let Some(entry) = self.terrains.get_mut(path) else {
            return;
        };
        let Some(rect) = rect.clamped(entry.data.info.size) else {
            return;
        };
        if heights {
            // Normals use adjacent height samples, so a dab next to a
            // chunk's border can change its duplicated boundary vertices.
            let affected = rect.expanded(entry.data.info.size);
            let revision = next_terrain_revision();
            for (chunk, stamp) in entry.data.chunks().zip(&mut entry.chunk_revisions) {
                if chunk.samples().intersects(affected) {
                    *stamp = revision;
                }
            }
        }
        if splat {
            entry.splat_dirty = Some((entry.splat_revision, rect));
            entry.splat_revision = next_terrain_revision();
        }
        entry.unsaved |= heights || splat;
    }

    /// Update the collider at the end of a height stroke (not during dabs or
    /// paint-only strokes).
    pub fn invalidate_terrain_physics(&mut self, path: &AssetPath) {
        if let Some(entry) = self.terrains.get_mut(path) {
            entry.collision_revision = next_terrain_revision();
        }
    }

    /// Acknowledge an editor publication without immediately reloading it
    /// and invalidating otherwise clean GPU chunks.
    pub fn mark_terrain_saved(&mut self, path: &AssetPath) {
        if let Some(entry) = self.terrains.get_mut(path) {
            entry.files.observed = entry.files.stamps();
            entry.unsaved = false;
        }
    }

    /// Poll the manifests and height/splat files of terrains already loaded.
    /// No path allocation or file decoding on unchanged frames. Do not
    /// overwrite pending editor strokes with a simultaneous disk replacement.
    pub fn poll_terrain_changes(&mut self) -> usize {
        let now = Instant::now();
        if self.terrain_poll_after.is_some_and(|after| now < after) {
            return 0;
        }
        self.terrain_poll_after = Some(now + Duration::from_millis(250));
        self.refresh_changed_terrain_files()
    }

    fn refresh_changed_terrain_files(&mut self) -> usize {
        let mut changed = Vec::new();
        for (path, entry) in &mut self.terrains {
            if entry.unsaved {
                continue;
            }
            let stamps = entry.files.stamps();
            if stamps != entry.files.observed {
                entry.files.observed = stamps;
                changed.push(path.clone());
            }
        }
        let mut reloaded = 0;
        for path in changed {
            match self.reload_terrain(&path) {
                Ok(()) => reloaded += 1,
                Err(error) => {
                    tracing::warn!(%path, %error, "Terrain reload rejected; keeping the live asset")
                }
            }
        }
        reloaded
    }
}

pub(super) struct TerrainEntry {
    data: Arc<TerrainData>,
    files: TerrainFiles,
    unsaved: bool,
    layout_revision: u64,
    collision_revision: u64,
    splat_revision: u64,
    splat_dirty: Option<(u64, TerrainRect)>,
    chunk_revisions: Vec<u64>,
}

impl TerrainEntry {
    fn new(data: TerrainData, files: TerrainFiles, unsaved: bool) -> Self {
        let revision = next_terrain_revision();
        Self {
            chunk_revisions: vec![revision; data.chunks().len()],
            data: Arc::new(data),
            files,
            unsaved,
            layout_revision: revision,
            collision_revision: revision,
            splat_revision: revision,
            splat_dirty: None,
        }
    }
}

fn next_terrain_revision() -> u64 {
    // GPU caches can outlive an AssetServer (e.g. opening a project).
    static REVISION: AtomicU64 = AtomicU64::new(1);
    REVISION.fetch_add(1, Ordering::Relaxed)
}

type TerrainStamps = [Option<(SystemTime, u64)>; 3];

struct TerrainFiles {
    paths: [PathBuf; 3],
    observed: TerrainStamps,
}

impl TerrainFiles {
    fn new(root: &Path, paths: TerrainPaths) -> Self {
        let mut files = Self {
            paths: [paths.manifest, paths.height, paths.splat].map(|path| root.join(path)),
            observed: [None; 3],
        };
        files.observed = files.stamps();
        files
    }

    fn stamps(&self) -> TerrainStamps {
        std::array::from_fn(|i| {
            let metadata = fs::metadata(&self.paths[i]).ok()?;
            Some((metadata.modified().ok()?, metadata.len()))
        })
    }
}
