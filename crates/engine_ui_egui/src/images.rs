use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
};

use egui::{ColorImage, Context, TextureHandle, TextureId, TextureOptions};
use engine_assets::AssetPath;

#[derive(Debug, thiserror::Error)]
enum ImageError {
    #[error("UI image must be a relative .png or .jpeg/.jpg asset")]
    NotImage,
    #[error("UI image resolves outside the asset root")]
    OutsideRoot,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Decode(#[from] image::ImageError),
}

pub(crate) struct Images {
    root: PathBuf,
    entries: HashMap<AssetPath, Option<TextureHandle>>,
}

impl Images {
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            root: root.canonicalize().unwrap_or_else(|_| root.to_owned()),
            entries: HashMap::new(),
        }
    }

    pub(crate) fn texture(&mut self, ctx: &Context, path: &AssetPath) -> Option<TextureId> {
        self.entries
            .entry(path.clone())
            .or_insert_with(|| match load_image(&self.root, path) {
                Ok(image) => {
                    Some(ctx.load_texture(path.to_string(), image, TextureOptions::LINEAR))
                }
                Err(error) => {
                    tracing::warn!(%path, %error, "cannot load game UI image");
                    None
                }
            })
            .as_ref()
            .map(TextureHandle::id)
    }
}

fn load_image(root: &Path, path: &AssetPath) -> Result<ColorImage, ImageError> {
    let file = path.to_string();
    if path.is_builtin() || file.contains('#') {
        return Err(ImageError::NotImage);
    }
    let relative = Path::new(&file);
    if !relative
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["png", "jpeg", "jpg"]
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
    {
        return Err(ImageError::NotImage);
    }
    let candidate = root.join(relative).canonicalize()?;
    if !candidate.starts_with(root) {
        return Err(ImageError::OutsideRoot);
    }
    let mut reader = image::ImageReader::open(candidate)?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode()?.into_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied(
        [decoded.width() as usize, decoded.height() as usize],
        decoded.as_raw(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_png_is_uploaded_once_and_shared_across_widgets() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        image::RgbaImage::from_pixel(4, 2, image::Rgba([1, 2, 3, 255]))
            .save(root.path().join("sample.png"))?;
        let ctx = Context::default();
        let mut images = Images::new(root.path());
        let path = "sample.png".parse()?;
        let id = images.texture(&ctx, &path);
        assert!(id.is_some());
        std::fs::remove_file(root.path().join("sample.png"))?;
        assert_eq!(images.texture(&ctx, &path), id);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn image_cannot_escape_asset_root_by_symlink() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let external = outside.path().join("external.png");
        std::fs::File::create(&external)?;
        std::os::unix::fs::symlink(external, root.path().join("linked.png"))?;
        assert!(matches!(
            load_image(&root.path().canonicalize()?, &"linked.png".parse()?),
            Err(ImageError::OutsideRoot)
        ));
        Ok(())
    }
}
