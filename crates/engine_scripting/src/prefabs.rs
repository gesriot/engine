use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use engine_assets::{AssetPath, AssetServer};
use engine_scene::{ComponentRegistry, DeserializeContext, PrefabAsset, SceneError};

/// Prefabs spawned by scripts. Each is read from disk once: a game shoots
/// arrows in the middle of a fight.
#[derive(Default)]
pub struct SpawnPrefabs {
    pub(crate) root: Option<PathBuf>,
    loaded: HashMap<AssetPath, Loaded>,
    next_check: Option<Instant>,
}

struct Loaded {
    asset: Arc<PrefabAsset>,
    stamp: Stamp,
}

type Stamp = Option<(SystemTime, u64)>;

fn stamp(root: &Path, path: &AssetPath) -> Stamp {
    let data = fs::metadata(root.join(path.to_string())).ok()?;
    Some((data.modified().ok()?, data.len()))
}

impl SpawnPrefabs {
    pub(crate) fn load(&mut self, path: &AssetPath) -> mlua::Result<Arc<PrefabAsset>> {
        if let Some(loaded) = self.loaded.get(path) {
            return Ok(loaded.asset.clone());
        }
        let root = self
            .root
            .as_deref()
            .ok_or_else(|| mlua::Error::runtime("prefabs require a project simulation"))?;
        // Taken first: a file changed while it is read is read once more.
        let stamp = stamp(root, path);
        let asset = PrefabAsset::load(path, root)
            .map(Arc::new)
            .map_err(mlua::Error::external)?;
        let loaded = Loaded {
            asset: asset.clone(),
            stamp,
        };
        self.loaded.insert(path.clone(), loaded);
        Ok(asset)
    }

    /// Pick up edited files, a few times a second. An invalid version is
    /// reported once and leaves the previous one in use.
    pub fn refresh(&mut self, assets: &mut AssetServer) {
        let now = Instant::now();
        let Some(root) = &self.root else { return };
        if self.next_check.is_some_and(|next| next > now) {
            return;
        }
        self.next_check = Some(now + Duration::from_millis(250));
        for (path, loaded) in &mut self.loaded {
            let found = stamp(root, path);
            if found == loaded.stamp {
                continue;
            }
            loaded.stamp = found;
            match load_complete(path, root, assets) {
                Ok(asset) => loaded.asset = Arc::new(asset),
                Err(error) => {
                    tracing::warn!(%path, %error, "Prefab reload rejected; new copies use the previous version");
                }
            }
        }
    }
}

/// A prefab whose components can be read as well, not only its outline.
fn load_complete(
    path: &AssetPath,
    root: &Path,
    assets: &mut AssetServer,
) -> Result<PrefabAsset, SceneError> {
    let asset = PrefabAsset::load(path, root)?;
    asset.clone().into_scene_file().into_scene(
        &mut DeserializeContext::new(assets),
        &ComponentRegistry::new(),
    )?;
    Ok(asset)
}
