use std::sync::Arc;

use engine_core::Aabb;
use glam::{Vec2, Vec3, Vec4};

use crate::{AssetError, Handle};

/// Triangle geometry with shared indices and glTF UV origin (top left).
/// Built-in charts are unmirrored from outside: U grows right, V down.
/// Tangent space follows U for tangent.xyz and uses
/// bitangent = tangent.w * (normal × tangent.xyz). On the built-ins w is +1,
/// so the bitangent points toward decreasing V (normal map +Y points up).
#[derive(Debug)]
pub struct MeshData {
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    uvs: Vec<Vec2>,
    tangents: Vec<Vec4>,
    indices: Vec<u32>,
    bounds: Aabb,
}

impl MeshData {
    pub fn new(
        positions: Vec<Vec3>,
        normals: Vec<Vec3>,
        uvs: Vec<Vec2>,
        tangents: Vec<Vec4>,
        indices: Vec<u32>,
    ) -> Result<Self, AssetError> {
        let vertex_count = positions.len();
        if vertex_count == 0 {
            return Err(AssetError::EmptyMesh);
        }
        if [normals.len(), uvs.len(), tangents.len()]
            .into_iter()
            .any(|len| len != vertex_count)
        {
            return Err(AssetError::MeshAttributeLengths);
        }
        if !indices.len().is_multiple_of(3) {
            return Err(AssetError::MeshIndexCount);
        }
        if let Some(&index) = indices.iter().find(|&&i| i as usize >= vertex_count) {
            return Err(AssetError::MeshIndexOutOfBounds {
                index,
                vertex_count,
            });
        }
        if tangents.iter().any(|t| !matches!(t.w, -1.0 | 1.0)) {
            return Err(AssetError::InvalidTangentHandedness);
        }
        let bounds = Aabb::from_points(&positions).ok_or(AssetError::NonFinitePosition)?;
        Ok(Self {
            positions,
            normals,
            uvs,
            tangents,
            indices,
            bounds,
        })
    }

    pub fn positions(&self) -> &[Vec3] {
        &self.positions
    }
    pub fn normals(&self) -> &[Vec3] {
        &self.normals
    }
    pub fn uvs(&self) -> &[Vec2] {
        &self.uvs
    }
    pub fn tangents(&self) -> &[Vec4] {
        &self.tangents
    }
    pub fn indices(&self) -> &[u32] {
        &self.indices
    }
    pub fn bounds(&self) -> Aabb {
        self.bounds
    }
}

#[derive(Clone, Debug)]
pub struct TextureData {
    size: [u32; 2],
    pixels: Arc<[u8]>,
}

impl TextureData {
    /// Tightly packed RGBA8. The material slot determines whether the GPU
    /// interprets RGB as sRGB or linear. Alpha is always linear.
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, AssetError> {
        validate_size("RGBA8 texture", width, height, 4, pixels.len())?;
        Ok(Self {
            size: [width, height],
            pixels: pixels.into(),
        })
    }

    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextureWrap {
    ClampToEdge,
    MirrorRepeat,
    #[default]
    Repeat,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextureFilter {
    Nearest,
    #[default]
    Linear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureSampler {
    pub wrap_u: TextureWrap,
    pub wrap_v: TextureWrap,
    pub mag_filter: TextureFilter,
    pub min_filter: TextureFilter,
    pub mipmap_filter: TextureFilter,
    pub mipmaps: bool,
}

impl Default for TextureSampler {
    fn default() -> Self {
        Self {
            wrap_u: TextureWrap::default(),
            wrap_v: TextureWrap::default(),
            mag_filter: TextureFilter::default(),
            min_filter: TextureFilter::default(),
            mipmap_filter: TextureFilter::default(),
            mipmaps: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureSlot {
    pub texture: Handle<TextureData>,
    pub sampler: TextureSampler,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AlphaMode {
    Opaque,
    Mask { cutoff: f32 },
    Blend,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialData {
    pub alpha_mode: AlphaMode,
    /// Linear RGBA.
    pub base_color: Vec4,
    pub metallic: f32,
    pub roughness: f32,
    /// Linear RGB luminance, in cd/m².
    pub emissive: Vec3,
    /// Bypass lighting and exposure; display base color directly.
    pub unlit: bool,
    pub base_color_texture: Option<TextureSlot>,
    pub metallic_roughness_texture: Option<TextureSlot>,
    pub normal_texture: Option<TextureSlot>,
    pub occlusion_texture: Option<TextureSlot>,
    pub emissive_texture: Option<TextureSlot>,
    pub normal_scale: f32,
    pub occlusion_strength: f32,
    pub double_sided: bool,
}

impl Default for MaterialData {
    fn default() -> Self {
        Self {
            alpha_mode: AlphaMode::Opaque,
            base_color: Vec4::ONE,
            metallic: 0.0,
            roughness: 0.5,
            emissive: Vec3::ZERO,
            unlit: false,
            base_color_texture: None,
            metallic_roughness_texture: None,
            normal_texture: None,
            occlusion_texture: None,
            emissive_texture: None,
            normal_scale: 1.0,
            occlusion_strength: 1.0,
            double_sided: false,
        }
    }
}

/// Linear RGBA32F pixels in an equirectangular projection.
///
/// The center of the image faces -Z (forward); the top edge faces +Y and
/// the bottom edge -Y. Along the equator, increasing U from the center
/// turns toward +X.
#[derive(Debug)]
pub struct EnvironmentMapData {
    size: [u32; 2],
    pixels: Vec<[f32; 4]>,
}

impl EnvironmentMapData {
    pub fn new(width: u32, height: u32, pixels: Vec<[f32; 4]>) -> Result<Self, AssetError> {
        validate_size("RGBA32F environment map", width, height, 1, pixels.len())?;
        Ok(Self {
            size: [width, height],
            pixels,
        })
    }

    pub fn size(&self) -> [u32; 2] {
        self.size
    }
    pub fn pixels(&self) -> &[[f32; 4]] {
        &self.pixels
    }
}

fn validate_size(
    kind: &'static str,
    width: u32,
    height: u32,
    elements_per_pixel: usize,
    len: usize,
) -> Result<(), AssetError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|count| count.checked_mul(elements_per_pixel));
    if width == 0 || height == 0 || expected != Some(len) {
        return Err(AssetError::ImageSize {
            kind,
            width,
            height,
            len,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesh_constructor_checks_attributes_indices_and_finite_positions() -> Result<(), AssetError> {
        let make = |positions, normals, tangents, indices| {
            MeshData::new(positions, normals, vec![Vec2::ZERO; 3], tangents, indices)
        };
        let points = vec![Vec3::ZERO, Vec3::Z, Vec3::X];
        let normals = vec![Vec3::Y; 3];
        let tangents = vec![Vec3::X.extend(1.0); 3];
        let indices = vec![0, 1, 2];
        let mesh = make(
            points.clone(),
            normals.clone(),
            tangents.clone(),
            indices.clone(),
        )?;
        assert_eq!(
            mesh.bounds(),
            Aabb::from_points(&points).expect("finite fixture vertices")
        );
        assert!(matches!(
            make(vec![], normals.clone(), tangents.clone(), indices.clone()),
            Err(AssetError::EmptyMesh)
        ));
        assert!(matches!(
            make(points.clone(), vec![], tangents.clone(), indices.clone()),
            Err(AssetError::MeshAttributeLengths)
        ));
        assert!(matches!(
            make(points.clone(), normals.clone(), tangents.clone(), vec![0]),
            Err(AssetError::MeshIndexCount)
        ));
        assert!(matches!(
            make(
                points.clone(),
                normals.clone(),
                tangents.clone(),
                vec![0, 1, 3]
            ),
            Err(AssetError::MeshIndexOutOfBounds {
                index: 3,
                vertex_count: 3
            })
        ));
        assert!(matches!(
            make(
                points,
                normals.clone(),
                vec![Vec4::ZERO; 3],
                indices.clone()
            ),
            Err(AssetError::InvalidTangentHandedness)
        ));
        assert!(matches!(
            make(vec![Vec3::NAN; 3], normals, tangents, indices),
            Err(AssetError::NonFinitePosition)
        ));
        Ok(())
    }

    #[test]
    fn rgba8_requires_positive_dimensions_and_exact_checked_byte_count() -> Result<(), AssetError> {
        let valid = TextureData::new(2, 1, vec![0; 8])?;
        assert_eq!(valid.size(), [2, 1]);
        assert_eq!(valid.pixels().len(), 8);
        for (w, h, len) in [
            (0, 1, 0),
            (1, 0, 0),
            (1, 1, 3),
            (1, 1, 5),
            (u32::MAX, u32::MAX, 4),
        ] {
            assert!(matches!(
                TextureData::new(w, h, vec![0; len]),
                Err(AssetError::ImageSize { .. })
            ));
        }
        Ok(())
    }

    #[test]
    fn rgba32f_requires_positive_dimensions_and_exact_pixel_count() -> Result<(), AssetError> {
        let valid = EnvironmentMapData::new(2, 1, vec![[3.5, 0.5, 0.5, 1.0]; 2])?;
        assert_eq!(valid.size(), [2, 1]);
        assert_eq!(valid.pixels()[1][0], 3.5);
        for (w, h, len) in [
            (0, 1, 0),
            (1, 0, 0),
            (2, 1, 1),
            (2, 1, 3),
            (u32::MAX, u32::MAX, 1),
        ] {
            assert!(matches!(
                EnvironmentMapData::new(w, h, vec![[0.0; 4]; len]),
                Err(AssetError::ImageSize { .. })
            ));
        }
        Ok(())
    }
}
