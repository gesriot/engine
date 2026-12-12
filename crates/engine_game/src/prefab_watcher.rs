use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use engine_assets::{AssetPath, AssetServer};
use engine_scene::{ComponentRegistry, DeserializeContext, PrefabAsset, Scene};

/// Monitor only templates used by this document. Polling at the tick boundary
/// makes editor saves, atomic replacements and externally edited files use
/// the same path on headless, Windows and macOS hosts.
#[derive(Default)]
pub struct PrefabWatcher {
    next_check: Option<Instant>,
    rejected: BTreeMap<AssetPath, String>,
}

impl PrefabWatcher {
    pub fn reset(&mut self) {
        self.next_check = None;
        self.rejected.clear();
    }

    pub fn refresh(&mut self, scene: &mut Scene, assets: &mut AssetServer) -> usize {
        let now = Instant::now();
        if self.next_check.is_some_and(|next| next > now) {
            return 0;
        }
        self.next_check = Some(now + Duration::from_millis(250));
        let paths: BTreeSet<_> = scene.prefab_paths().cloned().collect();
        self.rejected.retain(|path, _| paths.contains(path));
        if paths.is_empty() {
            return 0;
        }
        let registry = ComponentRegistry::new();
        let mut updates = 0;
        for path in paths {
            let changed = PrefabAsset::load(&path, assets.root()).and_then(|prefab| {
                scene.reload_prefab(
                    &path,
                    &prefab,
                    &mut DeserializeContext::new(assets),
                    &registry,
                )
            });
            match changed {
                Ok(count) => {
                    self.rejected.remove(&path);
                    updates += count;
                }
                Err(error) => {
                    let message = error.to_string();
                    if self.rejected.get(&path) != Some(&message) {
                        tracing::warn!(%path, %error, "Prefab reload rejected; keeping live instances");
                        self.rejected.insert(path, message);
                    }
                }
            }
        }
        updates
    }
}
