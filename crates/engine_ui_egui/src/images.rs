use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use egui::{ColorImage, Context, TextureHandle, TextureId, TextureOptions};
use engine_assets::{AssetPath, read_ui_image};

const IMAGE_REFRESH: Duration = Duration::from_millis(250);

#[derive(PartialEq, Eq)]
struct ImageStamp {
    file: PathBuf,
    modified: Option<SystemTime>,
    bytes: u64,
}

struct CachedImage {
    stamp: Option<ImageStamp>,
    check_after: Instant,
    texture: Option<TextureHandle>,
}

pub(crate) struct Images {
    root: PathBuf,
    entries: HashMap<AssetPath, CachedImage>,
}

impl Images {
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            root: root.canonicalize().unwrap_or_else(|_| root.to_owned()),
            entries: HashMap::new(),
        }
    }

    pub(crate) fn texture(&mut self, ctx: &Context, path: &AssetPath) -> Option<TextureId> {
        self.texture_at(ctx, path, Instant::now())
    }

    fn texture_at(&mut self, ctx: &Context, path: &AssetPath, now: Instant) -> Option<TextureId> {
        if let Some(entry) = self.entries.get_mut(path) {
            if now >= entry.check_after {
                entry.check_after = now + IMAGE_REFRESH;
                let stamp = file_stamp(&self.root, path);
                if stamp != entry.stamp {
                    entry.stamp = stamp;
                    update_texture(ctx, &self.root, path, &mut entry.texture);
                }
            }
            return entry.texture.as_ref().map(TextureHandle::id);
        }
        let stamp = file_stamp(&self.root, path);
        let mut texture = None;
        update_texture(ctx, &self.root, path, &mut texture);
        let result = texture.as_ref().map(TextureHandle::id);
        self.entries.insert(
            path.clone(),
            CachedImage {
                stamp,
                check_after: now + IMAGE_REFRESH,
                texture,
            },
        );
        result
    }
}

fn update_texture(
    ctx: &Context,
    root: &Path,
    path: &AssetPath,
    previous: &mut Option<TextureHandle>,
) {
    match read_ui_image(root, path) {
        Ok(image) => {
            let size = image.size().map(|dimension| dimension as usize);
            let rgba = ColorImage::from_rgba_unmultiplied(size, image.pixels());
            if let Some(texture) = previous {
                texture.set(rgba, TextureOptions::LINEAR);
            } else {
                *previous = Some(ctx.load_texture(path.to_string(), rgba, TextureOptions::LINEAR));
            }
        }
        Err(error) => {
            // Keep the last-good texture if a replacement is being written or
            // removed. The failed content is retried only on the next change.
            tracing::warn!(%path, %error, "cannot load game UI image");
        }
    }
}

fn file_stamp(root: &Path, path: &AssetPath) -> Option<ImageStamp> {
    let relative = path.to_string();
    if path.is_builtin() || relative.contains(['#', ':']) {
        return None;
    }
    let file = root.join(relative).canonicalize().ok()?;
    if !file.starts_with(root) {
        return None;
    }
    let metadata = file.metadata().ok()?;
    metadata.is_file().then(|| ImageStamp {
        file,
        modified: metadata.modified().ok(),
        bytes: metadata.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_changes_update_the_same_texture_and_keep_last_good_on_bad_write() -> anyhow::Result<()>
    {
        let root = tempfile::tempdir()?;
        let file = root.path().join("sample.png");
        image::RgbaImage::from_pixel(4, 2, image::Rgba([1, 2, 3, 255])).save(&file)?;
        let ctx = Context::default();
        let mut images = Images::new(root.path());
        let path = "sample.png".parse()?;
        let now = Instant::now();
        let original = images.texture_at(&ctx, &path, now);
        assert!(original.is_some());
        assert_eq!(
            images.entries[&path]
                .texture
                .as_ref()
                .map(TextureHandle::size),
            Some([4, 2])
        );

        std::fs::write(&file, b"incomplete PNG")?;
        assert_eq!(
            images.texture_at(&ctx, &path, now + IMAGE_REFRESH),
            original
        );
        assert_eq!(
            images.entries[&path]
                .texture
                .as_ref()
                .map(TextureHandle::size),
            Some([4, 2])
        );
        image::RgbaImage::from_pixel(7, 5, image::Rgba([21, 22, 23, 127])).save(&file)?;
        assert_eq!(
            images.texture_at(&ctx, &path, now + 2 * IMAGE_REFRESH),
            original
        );
        assert_eq!(
            images.entries[&path]
                .texture
                .as_ref()
                .map(TextureHandle::size),
            Some([7, 5])
        );
        Ok(())
    }
}
