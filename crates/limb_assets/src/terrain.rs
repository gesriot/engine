use std::{
    fs::File,
    io::{self, BufReader},
    path::{Path, PathBuf},
};

use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::{AssetError, AssetPath, MeshData};

pub const TERRAIN_CHUNK_QUADS: usize = 64;
pub const TERRAIN_MAX_SIZE: usize = 4097;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainFile {
    pub version: u32,
    pub size: usize,
    pub step: f32,
    pub min_height: f32,
    pub max_height: f32,
    pub layers: Vec<TerrainLayer>,
}

impl TerrainFile {
    pub fn validate(&self) -> Result<(), TerrainError> {
        if self.version != 1 {
            return Err(TerrainError::Version(self.version));
        }
        if !(2..=TERRAIN_MAX_SIZE).contains(&self.size) || !(self.size - 1).is_power_of_two() {
            return Err(TerrainError::Size(self.size));
        }
        if !self.step.is_finite()
            || self.step <= 0.0
            || !((self.size - 1) as f32 * self.step).is_finite()
        {
            return Err(TerrainError::Step(self.step));
        }
        if !self.min_height.is_finite()
            || !self.max_height.is_finite()
            || self.min_height >= self.max_height
            || !(self.max_height - self.min_height).is_finite()
        {
            return Err(TerrainError::HeightRange {
                min: self.min_height,
                max: self.max_height,
            });
        }
        if !(1..=4).contains(&self.layers.len()) {
            return Err(TerrainError::LayerCount(self.layers.len()));
        }
        for (index, layer) in self.layers.iter().enumerate() {
            if !layer.tiling.is_finite()
                || layer.tiling <= 0.0
                || !((self.size - 1) as f32 * self.step * layer.tiling).is_finite()
            {
                return Err(TerrainError::Tiling {
                    layer: index + 1,
                    value: layer.tiling,
                });
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainLayer {
    #[serde(with = "material_path")]
    pub material: AssetPath,
    /// Repeats per meter.
    pub tiling: f32,
}

mod material_path {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    use crate::AssetPath;

    pub(super) fn serialize<S: Serializer>(value: &AssetPath, ser: S) -> Result<S::Ok, S::Error> {
        ser.collect_str(value)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<AssetPath, D::Error> {
        String::deserialize(de)?.parse().map_err(D::Error::custom)
    }
}

/// A half-open rectangle of samples, in row-major X (column) and Z (row).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerrainRect {
    pub x: usize,
    pub z: usize,
    pub width: usize,
    pub depth: usize,
}

impl TerrainRect {
    pub(crate) fn clamped(self, size: usize) -> Option<Self> {
        let x1 = self.x.saturating_add(self.width).min(size);
        let z1 = self.z.saturating_add(self.depth).min(size);
        (self.x < x1 && self.z < z1).then(|| Self {
            x: self.x,
            z: self.z,
            width: x1 - self.x,
            depth: z1 - self.z,
        })
    }

    pub(crate) fn expanded(self, size: usize) -> Self {
        let x = self.x.saturating_sub(1);
        let z = self.z.saturating_sub(1);
        Self {
            x,
            z,
            width: (self.x + self.width + 1).min(size) - x,
            depth: (self.z + self.depth + 1).min(size) - z,
        }
    }

    pub(crate) fn intersects(self, other: Self) -> bool {
        self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.z < other.z + other.depth
            && other.z < self.z + self.depth
    }
}

/// Rectangular mesh tile, measured in quads. Adjacent chunks share edge vertices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerrainChunk {
    pub x: usize,
    pub z: usize,
    pub width: usize,
    pub depth: usize,
}

impl TerrainChunk {
    pub fn samples(self) -> TerrainRect {
        TerrainRect {
            x: self.x,
            z: self.z,
            width: self.width + 1,
            depth: self.depth + 1,
        }
    }
}

/// Local X/Z are centered on the sample grid. For both PNGs the first sample
/// is at (-extent/2, -extent/2), +X increases column and +Z increases row.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainData {
    pub info: TerrainFile,
    pub heights: Vec<u16>,
    pub splat: Vec<[u8; 4]>,
}

impl TerrainData {
    pub fn blank(info: TerrainFile, height: f32) -> Result<Self, TerrainError> {
        info.validate()?;
        if !height.is_finite() {
            return Err(TerrainError::BlankHeight(height));
        }
        let count = info.size * info.size;
        let sample = quantize(&info, height);
        Ok(Self {
            info,
            heights: vec![sample; count],
            splat: vec![[255, 0, 0, 0]; count],
        })
    }

    pub fn validate(&self) -> Result<(), TerrainError> {
        self.info.validate()?;
        let expected = self.info.size * self.info.size;
        for (name, count) in [("height", self.heights.len()), ("splat", self.splat.len())] {
            if expected != count {
                return Err(TerrainError::SampleCount {
                    name,
                    expected,
                    count,
                });
            }
        }
        Ok(())
    }

    pub fn width(&self) -> f32 {
        (self.info.size - 1) as f32 * self.info.step
    }

    pub fn height_sample(&self, height: f32) -> u16 {
        quantize(&self.info, height)
    }

    pub fn elevation(&self, x: usize, z: usize) -> f32 {
        let sample = self.heights[z * self.info.size + x];
        // Evaluate as a convex combination for exact endpoints and avoid
        // scaling a very small range down before calculating a sample.
        let min = self.info.min_height as f64;
        let max = self.info.max_height as f64;
        let t = f64::from(sample) / f64::from(u16::MAX);
        (min + (max - min) * t) as f32
    }

    pub fn vertex(&self, x: usize, z: usize) -> Vec3 {
        let cells = (self.info.size - 1) as f32;
        let extent = self.width();
        let position = |sample| (sample as f32 / cells - 0.5) * extent;
        Vec3::new(position(x), self.elevation(x, z), position(z))
    }

    pub fn height_at(&self, x: f32, z: f32) -> Option<f32> {
        let (col, row, u, v) = self.cell_location(x, z)?;
        let b = f64::from(self.elevation(col + 1, row));
        let c = f64::from(self.elevation(col, row + 1));
        let u = f64::from(u);
        let v = f64::from(v);
        let y = if u + v <= 1.0 {
            let a = f64::from(self.elevation(col, row));
            a * (1.0 - u - v) + b * u + c * v
        } else {
            let d = f64::from(self.elevation(col + 1, row + 1));
            b * (1.0 - v) + c * (1.0 - u) + d * (u + v - 1.0)
        };
        Some(y as f32)
    }

    /// The geometric normal of the same triangle used by the heightfield,
    /// not the smoothed shading normal at its vertices.
    pub fn normal_at(&self, x: f32, z: f32) -> Option<Vec3> {
        let (col, row, u, v) = self.cell_location(x, z)?;
        let b = self.vertex(col + 1, row).as_dvec3();
        let c = self.vertex(col, row + 1).as_dvec3();
        let normal = if u + v <= 1.0 {
            let a = self.vertex(col, row).as_dvec3();
            (c - a).cross(b - a)
        } else {
            let d = self.vertex(col + 1, row + 1).as_dvec3();
            (d - c).cross(b - c)
        };
        Some(normal.normalize_or_zero().as_vec3())
    }

    /// Dominant declared layer, zero-based. Uses bilinear weights on the
    /// sample grid, with the first layer winning ties and zero-weight pixels.
    pub fn layer_at(&self, x: f32, z: f32) -> Option<usize> {
        let (col, row, u, v) = self.cell_location(x, z)?;
        let n = self.info.size;
        let a = self.splat[row * n + col];
        let b = self.splat[row * n + col + 1];
        let c = self.splat[(row + 1) * n + col];
        let d = self.splat[(row + 1) * n + col + 1];
        let mut maximum = 0.0;
        let mut dominant = 0;
        for index in 0..self.info.layers.len() {
            let top = f32::from(a[index]) * (1.0 - u) + f32::from(b[index]) * u;
            let bottom = f32::from(c[index]) * (1.0 - u) + f32::from(d[index]) * u;
            let weight = top * (1.0 - v) + bottom * v;
            if weight > maximum {
                maximum = weight;
                dominant = index;
            }
        }
        Some(dominant)
    }

    pub fn chunks(&self) -> impl ExactSizeIterator<Item = TerrainChunk> + use<> {
        let quads = self.info.size - 1;
        let columns = quads.div_ceil(TERRAIN_CHUNK_QUADS);
        (0..columns * columns).map(move |index| {
            let x = index % columns * TERRAIN_CHUNK_QUADS;
            let z = index / columns * TERRAIN_CHUNK_QUADS;
            TerrainChunk {
                x,
                z,
                width: (quads - x).min(TERRAIN_CHUNK_QUADS),
                depth: (quads - z).min(TERRAIN_CHUNK_QUADS),
            }
        })
    }

    /// Generate local-space geometry. Half-texel splat addressing happens
    /// in the shader; the mesh UV runs continuously from 0 to 1.
    pub fn chunk_mesh(&self, chunk: TerrainChunk) -> Result<MeshData, AssetError> {
        let vertices = (chunk.width + 1) * (chunk.depth + 1);
        let mut positions = Vec::with_capacity(vertices);
        let mut normals = Vec::with_capacity(vertices);
        let mut uvs = Vec::with_capacity(vertices);
        let mut tangents = Vec::with_capacity(vertices);
        let quads = (self.info.size - 1) as f32;
        for z in chunk.z..=chunk.z + chunk.depth {
            for x in chunk.x..=chunk.x + chunk.width {
                let left = self.vertex(x.saturating_sub(1), z).as_dvec3();
                let right = self.vertex((x + 1).min(self.info.size - 1), z).as_dvec3();
                let near = self.vertex(x, z.saturating_sub(1)).as_dvec3();
                let far = self.vertex(x, (z + 1).min(self.info.size - 1)).as_dvec3();
                let along_u = right - left;
                let along_v = far - near;
                positions.push(self.vertex(x, z));
                normals.push(along_v.cross(along_u).normalize_or_zero().as_vec3());
                tangents.push(along_u.normalize_or_zero().as_vec3().extend(1.0));
                uvs.push(Vec2::new(x as f32 / quads, z as f32 / quads));
            }
        }
        let mut indices = Vec::with_capacity(chunk.width * chunk.depth * 6);
        let stride = (chunk.width + 1) as u32;
        for z in 0..chunk.depth as u32 {
            for x in 0..chunk.width as u32 {
                let a = z * stride + x;
                let b = a + 1;
                let c = a + stride;
                let d = c + 1;
                // Parry/Rapier's default heightfield subdivision (no zigzag):
                // c---d
                // | / |
                // a---b
                indices.extend_from_slice(&[a, c, b, c, d, b]);
            }
        }
        MeshData::new(positions, normals, uvs, tangents, indices)
    }

    pub fn encode(&self) -> Result<TerrainBytes, TerrainError> {
        self.validate()?;
        let manifest = ron::ser::to_string_pretty(&self.info, ron::ser::PrettyConfig::default())
            .map_err(TerrainError::ManifestEncode)?
            + "\n";
        let heights: Vec<_> = self
            .heights
            .iter()
            .flat_map(|sample| sample.to_be_bytes())
            .collect();
        let splat: Vec<_> = self.splat.iter().flatten().copied().collect();
        Ok(TerrainBytes {
            manifest: manifest.into_bytes(),
            height: encode_png(
                self.info.size as u32,
                png::ColorType::Grayscale,
                png::BitDepth::Sixteen,
                &heights,
            )?,
            splat: encode_png(
                self.info.size as u32,
                png::ColorType::Rgba,
                png::BitDepth::Eight,
                &splat,
            )?,
        })
    }

    pub(crate) fn load(root: &Path, paths: &TerrainPaths) -> Result<Self, TerrainError> {
        let root = root.canonicalize().map_err(|source| TerrainError::Io {
            path: root.to_owned(),
            source,
        })?;
        let manifest = resolve_file(&root, &paths.manifest)?;
        let info: TerrainFile = ron::de::from_reader(BufReader::new(open_file(&manifest)?))
            .map_err(|source| TerrainError::ManifestDecode {
                path: manifest,
                source: Box::new(source),
            })?;
        info.validate()?;
        let heights = load_png(
            &resolve_file(&root, &paths.height)?,
            info.size as u32,
            png::ColorType::Grayscale,
            png::BitDepth::Sixteen,
            2,
        )?;
        let splat = load_png(
            &resolve_file(&root, &paths.splat)?,
            info.size as u32,
            png::ColorType::Rgba,
            png::BitDepth::Eight,
            4,
        )?;
        Ok(Self {
            info,
            heights: heights
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_be_bytes)
                .collect(),
            splat: splat.as_chunks::<4>().0.to_vec(),
        })
    }

    fn cell_location(&self, x: f32, z: f32) -> Option<(usize, usize, f32, f32)> {
        let extent = f64::from(self.width());
        let index = |coordinate: f32| {
            let unit = f64::from(coordinate) / extent + 0.5;
            if !(0.0..=1.0).contains(&unit) {
                return None;
            }
            let cells = self.info.size - 1;
            let grid = unit * cells as f64;
            let whole = (grid as usize).min(cells - 1);
            Some((whole, (grid - whole as f64) as f32))
        };
        let (col, u) = index(x)?;
        let (row, v) = index(z)?;
        Some((col, row, u, v))
    }
}

fn quantize(info: &TerrainFile, height: f32) -> u16 {
    let min = f64::from(info.min_height);
    let extent = f64::from(info.max_height) - min;
    (((f64::from(height) - min) / extent).clamp(0.0, 1.0) * f64::from(u16::MAX)).round() as u16
}

/// The three sibling files to stage and publish together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerrainBytes {
    pub manifest: Vec<u8>,
    pub height: Vec<u8>,
    pub splat: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerrainPaths {
    pub manifest: String,
    pub height: String,
    pub splat: String,
}

impl TerrainPaths {
    pub fn new(path: &AssetPath) -> Result<Self, TerrainError> {
        let Some(relative) = path
            .relative_file()
            .filter(|file| !file.contains([':', '\0']))
        else {
            return Err(TerrainError::Path(path.clone()));
        };
        let Some(stem) = relative
            .strip_suffix(".terrain.ron")
            .filter(|stem| !stem.is_empty() && !stem.ends_with('/'))
        else {
            return Err(TerrainError::Path(path.clone()));
        };
        Ok(Self {
            manifest: relative.to_owned(),
            height: format!("{stem}.height.png"),
            splat: format!("{stem}.splat.png"),
        })
    }
}

fn resolve_file(root: &Path, relative: &str) -> Result<PathBuf, TerrainError> {
    let candidate = root.join(relative);
    let resolved = candidate
        .canonicalize()
        .map_err(|source| TerrainError::Io {
            path: candidate,
            source,
        })?;
    if !resolved.starts_with(root) {
        return Err(TerrainError::OutsideRoot(resolved));
    }
    if !resolved.is_file() {
        return Err(TerrainError::NotFile(resolved));
    }
    Ok(resolved)
}

fn open_file(path: &Path) -> Result<File, TerrainError> {
    File::open(path).map_err(|source| TerrainError::Io {
        path: path.to_owned(),
        source,
    })
}

fn load_png(
    path: &Path,
    size: u32,
    color: png::ColorType,
    depth: png::BitDepth,
    bytes_per_sample: usize,
) -> Result<Vec<u8>, TerrainError> {
    let mut decoder = png::Decoder::new(BufReader::new(open_file(path)?));
    decoder.set_limits(png::Limits { bytes: 128 << 20 });
    let png_err = |source| TerrainError::PngDecode {
        path: path.to_owned(),
        source,
    };
    let mut reader = decoder.read_info().map_err(png_err)?;
    let header = reader.info();
    if header.color_type != color || header.bit_depth != depth || header.animation_control.is_some()
    {
        return Err(TerrainError::PngType {
            path: path.to_owned(),
            color,
            depth,
        });
    }
    if (header.width, header.height) != (size, size) {
        return Err(TerrainError::PngSize {
            path: path.to_owned(),
            width: header.width,
            height: header.height,
            size,
        });
    }
    // With Identity transforms (decoder default), rows contain native PNG
    // channel bytes, including network-order 16-bit integers.
    let mut bytes = vec![0; size as usize * size as usize * bytes_per_sample];
    reader.next_frame(&mut bytes).map_err(png_err)?;
    reader.finish().map_err(png_err)?;
    Ok(bytes)
}

fn encode_png(
    size: u32,
    color: png::ColorType,
    depth: png::BitDepth,
    data: &[u8],
) -> Result<Vec<u8>, TerrainError> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, size, size);
    encoder.set_color(color);
    encoder.set_depth(depth);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(data)?;
    writer.finish()?;
    Ok(out)
}

#[derive(Debug, thiserror::Error)]
pub enum TerrainError {
    #[error("terrain path {0} must be a relative .terrain.ron file without a label")]
    Path(AssetPath),
    #[error("terrain file points outside the assets root: {0:?}")]
    OutsideRoot(PathBuf),
    #[error("terrain path is not a regular file: {0:?}")]
    NotFile(PathBuf),
    #[error("could not access terrain file {path:?}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not parse terrain manifest {path:?}: {source}")]
    ManifestDecode {
        path: PathBuf,
        #[source]
        source: Box<ron::error::SpannedError>,
    },
    #[error("could not serialize terrain manifest")]
    ManifestEncode(#[source] ron::Error),
    #[error("unsupported terrain format version {0}; expected 1")]
    Version(u32),
    #[error("terrain size {0} must be 2^k+1 (between 2 and {TERRAIN_MAX_SIZE})")]
    Size(usize),
    #[error("terrain step must be positive with finite extent; got {0}")]
    Step(f32),
    #[error("terrain height range {min}..{max} must be finite and increasing")]
    HeightRange { min: f32, max: f32 },
    #[error("initial terrain height must be finite; got {0}")]
    BlankHeight(f32),
    #[error("terrain must declare 1 to 4 material layers; got {0}")]
    LayerCount(usize),
    #[error("terrain layer {layer} tiling must be positive and finite; got {value}")]
    Tiling { layer: usize, value: f32 },
    #[error("terrain {name} has {count} samples; expected {expected}")]
    SampleCount {
        name: &'static str,
        count: usize,
        expected: usize,
    },
    #[error("terrain PNG {path:?} has {width}×{height} pixels; expected {size}×{size}")]
    PngSize {
        path: PathBuf,
        width: u32,
        height: u32,
        size: u32,
    },
    #[error("terrain PNG {path:?} must be a non-animated {color:?} {depth:?} image")]
    PngType {
        path: PathBuf,
        color: png::ColorType,
        depth: png::BitDepth,
    },
    #[error("could not decode terrain PNG {path:?}: {source}")]
    PngDecode {
        path: PathBuf,
        #[source]
        source: png::DecodingError,
    },
    #[error("could not encode terrain PNG: {0}")]
    PngEncode(#[from] png::EncodingError),
    #[error("could not load terrain layer {layer} material {material}: {source}")]
    LayerMaterial {
        layer: usize,
        material: AssetPath,
        #[source]
        source: Box<AssetError>,
    },
    #[error("terrain layer {layer} material {material} references an unavailable texture")]
    LayerTexture { layer: usize, material: AssetPath },
    #[error("terrain layer {layer} material {material} is not opaque")]
    LayerAlpha { layer: usize, material: AssetPath },
    #[error("terrain {0} is already loaded")]
    Duplicate(AssetPath),
}
