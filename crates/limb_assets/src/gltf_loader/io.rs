use std::{
    fs,
    io::Cursor,
    path::{Component, Path, PathBuf},
};

use base64::Engine;
use image::{ImageFormat, ImageReader};

use crate::{AssetError, TextureData};

pub(super) struct DocumentFiles {
    root: PathBuf,
    document: PathBuf,
}

impl DocumentFiles {
    pub(super) fn open(root: &Path, relative: &str) -> Result<(Self, Vec<u8>), AssetError> {
        let root = root
            .canonicalize()
            .map_err(|source| io_error(root, source))?;
        let document = resolve_within(&root, &root.join(relative))?;
        let bytes = read_file(&document)?;
        Ok((Self { root, document }, bytes))
    }

    pub(super) fn buffers(
        &self,
        document: &gltf::Document,
        mut blob: Option<Vec<u8>>,
    ) -> Result<Vec<Vec<u8>>, AssetError> {
        document
            .buffers()
            .map(|buffer| {
                let mut bytes = match buffer.source() {
                    gltf::buffer::Source::Bin => blob
                        .take()
                        .ok_or_else(|| invalid("missing GLB binary buffer"))?,
                    gltf::buffer::Source::Uri(uri) => self.uri(uri)?.1,
                };
                if bytes.len() < buffer.length() {
                    return Err(invalid(format!(
                        "buffer {} is shorter than its declared byteLength",
                        buffer.index()
                    )));
                }
                bytes.truncate(buffer.length());
                Ok(bytes)
            })
            .collect()
    }

    pub(super) fn image(
        &self,
        document: &gltf::Document,
        index: usize,
        buffers: &[Vec<u8>],
    ) -> Result<TextureData, AssetError> {
        let info = &document.as_json().images[index];
        let mime = info.mime_type.as_ref().map(|mime| mime.0.as_str());
        let bytes;
        let (mime, data) = match (info.buffer_view, info.uri.as_deref()) {
            (Some(view), None) => {
                let view = document
                    .views()
                    .nth(view.value())
                    .ok_or_else(|| invalid("image points to a missing bufferView"))?;
                (mime, view_data(&view, buffers)?)
            }
            (None, Some(uri)) => {
                let (data_mime, contents) = self.uri(uri)?;
                bytes = contents;
                (mime.or(data_mime), bytes.as_slice())
            }
            _ => {
                return Err(invalid(
                    "image must declare exactly one of bufferView and uri",
                ));
            }
        };

        let format = match mime {
            Some("image/png") => ImageFormat::Png,
            Some("image/jpeg") => ImageFormat::Jpeg,
            Some(other) => return Err(invalid(format!("unsupported image MIME type {other}"))),
            None => image::guess_format(data)?,
        };
        if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
            return Err(invalid(format!("unsupported glTF image format {format:?}")));
        }
        let decoded = ImageReader::with_format(Cursor::new(data), format)
            .decode()?
            .into_rgba8();
        TextureData::new(decoded.width(), decoded.height(), decoded.into_raw())
    }

    fn uri<'a>(&self, uri: &'a str) -> Result<(Option<&'a str>, Vec<u8>), AssetError> {
        if let Some(data) = uri.strip_prefix("data:") {
            let (metadata, payload) = data
                .split_once(',')
                .ok_or_else(|| invalid("malformed data URI"))?;
            let base64 = metadata.ends_with(";base64");
            let mime = metadata.split(';').next().filter(|s| !s.is_empty());
            let bytes = percent_decode(payload)?;
            let bytes = if base64 {
                base64::engine::general_purpose::STANDARD.decode(bytes)?
            } else {
                bytes
            };
            return Ok((mime, bytes));
        }
        let path = String::from_utf8(percent_decode(uri)?)
            .map_err(|_| invalid("invalid UTF-8 in glTF relative URI"))?;
        // Never follow remote URIs or accept absolute names / Windows ADS.
        // A sibling folder may be referenced, but its resolved file must stay
        // inside assets, not merely inside the glTF file's parent directory.
        let relative = Path::new(&path);
        if path.is_empty()
            || path.contains([':', '\\', '?', '#', '\0'])
            || relative
                .components()
                .any(|part| matches!(part, Component::Prefix(_) | Component::RootDir))
        {
            return Err(invalid(format!("unsupported glTF file URI {uri:?}")));
        }
        let parent = self
            .document
            .parent()
            .ok_or_else(|| invalid("canonical glTF document has no parent directory"))?;
        let resolved = resolve_within(&self.root, &parent.join(relative))?;
        Ok((None, read_file(&resolved)?))
    }
}

fn percent_decode(value: &str) -> Result<Vec<u8>, AssetError> {
    let mut result = Vec::with_capacity(value.len());
    let mut input = value.as_bytes().iter().copied();
    while let Some(byte) = input.next() {
        if byte == b'%' {
            let digit = |digit: Option<u8>| {
                digit
                    .and_then(|d| (d as char).to_digit(16))
                    .map(|d| d as u8)
                    .ok_or_else(|| invalid("invalid percent escape in glTF URI"))
            };
            result.push(digit(input.next())? << 4 | digit(input.next())?);
        } else {
            result.push(byte);
        }
    }
    Ok(result)
}

fn resolve_within(root: &Path, candidate: &Path) -> Result<PathBuf, AssetError> {
    let resolved = candidate
        .canonicalize()
        .map_err(|source| io_error(candidate, source))?;
    if !resolved.starts_with(root) {
        return Err(AssetError::GltfOutsideRoot(candidate.to_owned()));
    }
    if !resolved.is_file() {
        return Err(invalid(format!(
            "glTF source {:?} is not a regular file",
            candidate
        )));
    }
    Ok(resolved)
}

fn read_file(path: &Path) -> Result<Vec<u8>, AssetError> {
    fs::read(path).map_err(|source| io_error(path, source))
}

fn io_error(path: &Path, source: std::io::Error) -> AssetError {
    AssetError::GltfIo {
        path: path.to_owned(),
        source,
    }
}

fn invalid(reason: impl Into<String>) -> AssetError {
    AssetError::GltfData(reason.into())
}

fn view_data<'a>(
    view: &gltf::buffer::View<'_>,
    buffers: &'a [Vec<u8>],
) -> Result<&'a [u8], AssetError> {
    let end = view.offset().checked_add(view.length());
    end.and_then(|end| buffers.get(view.buffer().index())?.get(view.offset()..end))
        .ok_or_else(|| {
            invalid(format!(
                "bufferView {} extends beyond its buffer",
                view.index()
            ))
        })
}

/// gltf-json validates types and cross-references, but its reader assumes
/// nonempty accessor counts and valid byte ranges.
pub(super) fn validate_buffer_ranges(
    document: &gltf::Document,
    buffers: &[Vec<u8>],
) -> Result<(), AssetError> {
    for view in document.views() {
        view_data(&view, buffers)?;
    }
    for accessor in document.accessors() {
        let count = accessor.count();
        if count == 0
            || count
                .checked_mul(accessor.size())
                .is_none_or(|bytes| bytes > 512 * 1024 * 1024)
        {
            return Err(invalid(format!(
                "invalid or excessive accessor {} count",
                accessor.index()
            )));
        }
        if let Some(view) = accessor.view() {
            validate_extent(&view, accessor.offset(), count, accessor.size())?;
        }
        if let Some(sparse) = accessor.sparse() {
            if sparse.count() == 0 || sparse.count() > count {
                return Err(invalid(format!(
                    "invalid sparse accessor {} count",
                    accessor.index()
                )));
            }
            let indices = sparse.indices();
            let indices_view = indices.view();
            let size = indices.index_type().size();
            validate_extent(&indices_view, indices.offset(), sparse.count(), size)?;
            let data = view_data(&indices_view, buffers)?;
            let stride = indices_view.stride().unwrap_or(size);
            let mut last = None;
            for index in 0..sparse.count() {
                let start = indices.offset() + index * stride;
                let mut bytes = [0; 4];
                bytes[..size].copy_from_slice(&data[start..start + size]);
                let current = u32::from_le_bytes(bytes) as usize;
                if current >= count || last.is_some_and(|last| last >= current) {
                    return Err(invalid(format!(
                        "invalid sparse accessor {} indices",
                        accessor.index()
                    )));
                }
                last = Some(current);
            }
            let values = sparse.values();
            validate_extent(
                &values.view(),
                values.offset(),
                sparse.count(),
                accessor.size(),
            )?;
        }
    }
    Ok(())
}

fn validate_extent(
    view: &gltf::buffer::View<'_>,
    offset: usize,
    count: usize,
    stride_min: usize,
) -> Result<(), AssetError> {
    let stride = view.stride().unwrap_or(stride_min);
    let size = (count - 1)
        .checked_mul(stride)
        .and_then(|last| offset.checked_add(last))
        .and_then(|last| last.checked_add(stride_min));
    if stride < stride_min || size.is_none_or(|size| size > view.length()) {
        return Err(invalid(format!(
            "accessor extends beyond bufferView {}",
            view.index()
        )));
    }
    Ok(())
}
