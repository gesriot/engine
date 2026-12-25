use std::{
    fs::File,
    io::BufReader,
    path::{Component, Path},
};

use image::{ImageFormat, ImageReader};

use crate::{AssetError, AssetPath, TextureData};

/// Read a standalone PNG/JPEG from the asset root for a UI image or item icon.
/// Check paths before opening and bound the decode by size and memory.
pub fn read_ui_image(root: &Path, address: &AssetPath) -> Result<TextureData, AssetError> {
    let relative = address
        .relative_file()
        .filter(|file| !file.contains(':'))
        .map(Path::new)
        .filter(|file| {
            file.components()
                .all(|part| matches!(part, Component::Normal(_)))
        })
        .ok_or_else(|| AssetError::InvalidUiImagePath(address.clone()))?;
    let format = relative
        .extension()
        .and_then(|extension| extension.to_str())
        .and_then(|extension| {
            if extension.eq_ignore_ascii_case("png") {
                Some(ImageFormat::Png)
            } else if extension.eq_ignore_ascii_case("jpg")
                || extension.eq_ignore_ascii_case("jpeg")
            {
                Some(ImageFormat::Jpeg)
            } else {
                None
            }
        })
        .ok_or_else(|| AssetError::InvalidUiImagePath(address.clone()))?;
    let io_error = |path: &Path, source| AssetError::UiImageIo {
        path: path.to_owned(),
        source,
    };
    let root = root.canonicalize().map_err(|error| io_error(root, error))?;
    let candidate = root.join(relative);
    let file = candidate
        .canonicalize()
        .map_err(|error| io_error(&candidate, error))?;
    if !file.starts_with(root) {
        return Err(AssetError::UiImageOutsideRoot(address.clone()));
    }
    if !file.is_file() {
        return Err(AssetError::UiImageNotFile(file));
    }
    let stream = File::open(&file).map_err(|error| io_error(&file, error))?;
    let mut reader = ImageReader::with_format(BufReader::new(stream), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let rgba = reader
        .decode()
        .map_err(|source| AssetError::UiImageDecode { path: file, source })?
        .into_rgba8();
    TextureData::new(rgba.width(), rgba.height(), rgba.into_raw())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_image_keeps_rgba_and_rejects_non_image_assets() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        image::RgbaImage::from_pixel(4, 2, image::Rgba([200, 100, 5, 127]))
            .save(root.path().join("a.png"))?;
        let data = read_ui_image(root.path(), &"a.png".parse()?)?;
        assert_eq!(data.size(), [4, 2]);
        assert_eq!(data.pixels(), [200, 100, 5, 127].repeat(8));
        for path in ["a.png#unknown", "builtin://cube", "name:stream.png"] {
            assert!(matches!(
                read_ui_image(root.path(), &path.parse()?),
                Err(AssetError::InvalidUiImagePath(_))
            ));
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn standalone_image_cannot_escape_asset_root_by_symlink() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let external = outside.path().join("external.png");
        std::fs::File::create(&external)?;
        std::os::unix::fs::symlink(external, root.path().join("linked.png"))?;
        assert!(matches!(
            read_ui_image(root.path(), &"linked.png".parse()?),
            Err(AssetError::UiImageOutsideRoot(_))
        ));
        Ok(())
    }
}
