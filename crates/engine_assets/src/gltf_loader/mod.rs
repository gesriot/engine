mod animation;
mod geometry;
mod io;

use std::{collections::BTreeSet, path::Path};

use glam::{Mat3, Mat4, Quat, Vec3, Vec4};

use crate::{
    AlphaMode, AssetError, GltfModel, GltfSkinBinding, Handle, JointTransform, MaterialData,
    MeshData, SkinVertex, TextureData, TextureFilter, TextureSampler, TextureSlot, TextureWrap,
};

#[derive(Debug)]
pub struct GltfSceneBlueprint {
    pub name: String,
    pub roots: Vec<GltfNode>,
}

#[derive(Debug)]
pub struct GltfNode {
    pub name: String,
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
    pub children: Vec<GltfNode>,
    pub primitives: Vec<GltfPrimitive>,
    pub skin: Option<GltfSkinBinding>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GltfPrimitive {
    pub mesh: Handle<MeshData>,
    pub material: Handle<MaterialData>,
}

pub(crate) struct PreparedDocument {
    pub(crate) name: String,
    pub(crate) textures: Vec<Option<TextureData>>,
    pub(crate) materials: Vec<PendingMaterial>,
    pub(crate) meshes: Vec<Vec<Option<PendingPrimitive>>>,
    pub(crate) scenes: Vec<Vec<PendingNode>>,
    pub(crate) model: Option<GltfModel>,
    pub(crate) default_scene: Option<usize>,
    pub(crate) warnings: BTreeSet<String>,
}

pub(crate) struct PendingPrimitive {
    pub(crate) mesh: MeshData,
    pub(crate) skin_vertices: Option<Box<[SkinVertex]>>,
    pub(crate) material: Option<usize>,
}

pub(crate) struct PendingNode {
    name: String,
    translation: Vec3,
    rotation: Quat,
    scale: Vec3,
    children: Vec<PendingNode>,
    mesh: Option<usize>,
    skin: Option<usize>,
    index: usize,
}

impl PendingNode {
    pub(crate) fn with_handles(
        self,
        meshes: &[Vec<GltfPrimitive>],
        model: Option<Handle<GltfModel>>,
    ) -> GltfNode {
        GltfNode {
            name: self.name,
            translation: self.translation,
            rotation: self.rotation,
            scale: self.scale,
            skin: self.skin.zip(model).map(|(skin, model)| GltfSkinBinding {
                model,
                skin,
                node: self.index,
            }),
            primitives: self
                .mesh
                .map_or_else(Vec::new, |index| meshes[index].clone()),
            children: self
                .children
                .into_iter()
                .map(|child| child.with_handles(meshes, model))
                .collect(),
        }
    }
}

pub(crate) struct PendingMaterial {
    data: MaterialData,
    slots: [Option<IndexedSlot>; 5],
}

#[derive(Clone, Copy)]
struct IndexedSlot {
    index: usize,
    sampler: TextureSampler,
}

impl PendingMaterial {
    pub(crate) fn has_missing_texture(&self, textures: &[Option<Handle<TextureData>>]) -> bool {
        self.slots
            .iter()
            .flatten()
            .any(|slot| textures.get(slot.index).copied().flatten().is_none())
    }

    pub(crate) fn with_handles(mut self, textures: &[Option<Handle<TextureData>>]) -> MaterialData {
        let [base, metal_rough, normal, occlusion, emissive] = self.slots.map(|entry| {
            let entry = entry?;
            Some(TextureSlot {
                texture: textures[entry.index]?,
                sampler: entry.sampler,
            })
        });
        self.data.base_color_texture = base;
        self.data.metallic_roughness_texture = metal_rough;
        self.data.normal_texture = normal;
        self.data.occlusion_texture = occlusion;
        self.data.emissive_texture = emissive;
        self.data
    }
}

/// Only the description in the file, for a list of what it has.
pub(crate) fn read_document(root: &Path, relative: &str) -> Result<gltf::Document, AssetError> {
    let (_, bytes) = io::DocumentFiles::open(root, relative)?;
    Ok(gltf::Gltf::from_slice_without_validation(&bytes)?.document)
}

pub(crate) fn prepare(root: &Path, relative: &str) -> Result<PreparedDocument, AssetError> {
    const SUPPORTED: &[&str] = &["KHR_materials_unlit", "KHR_materials_emissive_strength"];
    let (files, bytes) = io::DocumentFiles::open(root, relative)?;
    let gltf::Gltf { document, blob } = gltf::Gltf::from_slice_without_validation(&bytes)?;
    drop(bytes);
    for extension in document.extensions_required() {
        if !SUPPORTED.contains(&extension) {
            return Err(AssetError::GltfRequiredExtension(extension.to_owned()));
        }
    }
    let mut warnings: BTreeSet<_> = document
        .extensions_used()
        .filter(|ext| !SUPPORTED.contains(ext))
        .map(str::to_owned)
        .collect();

    // Validate the indices used by upstream's POSITION min/max validator before
    // calling it: gltf-json 1.4 indexes the array without a bounds check.
    let json = document.into_json();
    if json
        .meshes
        .iter()
        .flat_map(|mesh| &mesh.primitives)
        .flat_map(|primitive| primitive.attributes.values())
        .any(|index| index.value() >= json.accessors.len())
    {
        return Err(invalid("mesh attribute points to a missing accessor"));
    }
    if json.asset.version != "2.0" {
        return Err(invalid(format!(
            "unsupported glTF version {}",
            json.asset.version
        )));
    }
    let document = gltf::Document::from_json(json)?;
    let buffers = files.buffers(&document, blob)?;
    io::validate_buffer_ranges(&document, &buffers)?;

    if document.cameras().len() > 0 {
        note(&mut warnings, "cameras");
    }
    if document.lights().is_some_and(|lights| lights.len() > 0) {
        note(&mut warnings, "lights");
    }

    let images: Vec<_> = document.images().map(|image| {
        match files.image(&document, image.index(), &buffers) {
            Ok(data) => Some(data),
            Err(error) => {
                tracing::error!(path = relative, image = image.index(), %error, "glTF image unavailable; affected texture slots are empty");
                None
            }
        }
    }).collect();
    // glTF texture indices can reuse one source image with a different sampler.
    // Cloning TextureData shares its pixels until GPU upload.
    let textures = document
        .textures()
        .map(|texture| {
            texture
                .source()
                .and_then(|source| images[source.index()].clone())
        })
        .collect();

    let materials = document
        .materials()
        .map(|mat| material(&mat, &mut warnings))
        .collect();
    let meshes = document
        .meshes()
        .map(|mesh| {
            mesh.primitives()
                .map(|primitive| {
                    if primitive.mode() != gltf::mesh::Mode::Triangles {
                        note(&mut warnings, "non-TRIANGLES primitives");
                        return Ok(None);
                    }
                    if primitive.morph_targets().len() > 0 {
                        note(&mut warnings, "morph targets");
                    }
                    for (semantic, _) in primitive.attributes() {
                        match semantic {
                            gltf::Semantic::Joints(n) | gltf::Semantic::Weights(n) if n != 0 => {
                                note(
                                    &mut warnings,
                                    "secondary skin influence sets (JOINTS_n / WEIGHTS_n)",
                                )
                            }
                            gltf::Semantic::Colors(_) => {
                                note(&mut warnings, "vertex colors (COLOR_n)")
                            }
                            gltf::Semantic::TexCoords(n) if n != 0 => {
                                note(&mut warnings, "texture coordinates other than TEXCOORD_0")
                            }
                            _ => {}
                        }
                    }
                    let (mesh, skin_vertices) = geometry::mesh_data(&primitive, &buffers)?;
                    Ok(Some(PendingPrimitive {
                        material: primitive.material().index(),
                        mesh,
                        skin_vertices,
                    }))
                })
                .collect::<Result<Vec<_>, AssetError>>()
        })
        .collect::<Result<Vec<_>, _>>()?;

    let model = animation::model(&document, &buffers, &meshes, &mut warnings)?;
    let scenes = document
        .scenes()
        .map(|scene| {
            let mut seen = vec![false; document.nodes().len()];
            scene
                .nodes()
                .map(|node| pending_node(&node, &mut seen, &mut warnings, 0))
                .collect::<Result<Vec<_>, _>>()
        })
        .collect::<Result<Vec<_>, _>>()?;
    let default_scene = document
        .default_scene()
        .map(|scene| scene.index())
        .or_else(|| (!scenes.is_empty()).then_some(0));
    let name = Path::new(relative)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(relative)
        .to_owned();
    Ok(PreparedDocument {
        name,
        textures,
        materials,
        meshes,
        scenes,
        model,
        default_scene,
        warnings,
    })
}

fn note(warnings: &mut BTreeSet<String>, text: &str) {
    if !warnings.contains(text) {
        warnings.insert(text.to_owned());
    }
}

/// glTF emissive factors are unitless. This scale places a factor of one
/// near diffuse white at the editor's default EV100 of 9.7.
const GLTF_EMISSIVE_NITS_PER_UNIT: f32 = 1000.0;

fn material(mat: &gltf::Material<'_>, warnings: &mut BTreeSet<String>) -> PendingMaterial {
    let pbr = mat.pbr_metallic_roughness();
    let normal = mat.normal_texture();
    let occlusion = mat.occlusion_texture();

    let alpha_mode = match mat.alpha_mode() {
        gltf::material::AlphaMode::Opaque => AlphaMode::Opaque,
        gltf::material::AlphaMode::Mask => AlphaMode::Mask {
            cutoff: mat.alpha_cutoff().unwrap_or(0.5),
        },
        gltf::material::AlphaMode::Blend => AlphaMode::Blend,
    };
    let data = MaterialData {
        alpha_mode,
        base_color: Vec4::from_array(pbr.base_color_factor()),
        metallic: pbr.metallic_factor(),
        roughness: pbr.roughness_factor(),
        emissive: Vec3::from_array(mat.emissive_factor())
            * (GLTF_EMISSIVE_NITS_PER_UNIT * mat.emissive_strength().unwrap_or(1.0)),
        unlit: mat.unlit(),
        normal_scale: normal
            .as_ref()
            .map_or(1.0, gltf::material::NormalTexture::scale),
        occlusion_strength: occlusion
            .as_ref()
            .map_or(1.0, gltf::material::OcclusionTexture::strength),
        double_sided: mat.double_sided(),
        ..MaterialData::default()
    };
    let base = info_slot(pbr.base_color_texture(), warnings);
    let metal_rough = info_slot(pbr.metallic_roughness_texture(), warnings);
    let emissive = info_slot(mat.emissive_texture(), warnings);
    let normal = normal.and_then(|info| {
        if info.extension_value("KHR_texture_transform").is_some() {
            note(warnings, "KHR_texture_transform");
        }
        slot(&info.texture(), info.tex_coord(), warnings)
    });
    let occlusion = occlusion.and_then(|info| {
        if info.extension_value("KHR_texture_transform").is_some() {
            note(warnings, "KHR_texture_transform");
        }
        slot(&info.texture(), info.tex_coord(), warnings)
    });
    PendingMaterial {
        data,
        slots: [base, metal_rough, normal, occlusion, emissive],
    }
}

fn info_slot(
    info: Option<gltf::texture::Info<'_>>,
    warnings: &mut BTreeSet<String>,
) -> Option<IndexedSlot> {
    let info = info?;
    if info.texture_transform().is_some() {
        note(warnings, "KHR_texture_transform");
    }
    slot(&info.texture(), info.tex_coord(), warnings)
}

fn slot(
    texture: &gltf::Texture<'_>,
    coord: u32,
    warnings: &mut BTreeSet<String>,
) -> Option<IndexedSlot> {
    if coord != 0 {
        note(warnings, "texture slots using sets other than TEXCOORD_0");
        return None;
    }
    Some(IndexedSlot {
        index: texture.index(),
        sampler: sampler(&texture.sampler()),
    })
}

fn sampler(source: &gltf::texture::Sampler<'_>) -> TextureSampler {
    use TextureFilter::{Linear, Nearest};
    use gltf::texture::{MagFilter, MinFilter, WrappingMode};
    let wrap = |mode| match mode {
        WrappingMode::ClampToEdge => TextureWrap::ClampToEdge,
        WrappingMode::MirroredRepeat => TextureWrap::MirrorRepeat,
        WrappingMode::Repeat => TextureWrap::Repeat,
    };
    let mag_filter = match source.mag_filter() {
        Some(MagFilter::Nearest) => Nearest,
        _ => Linear,
    };
    let (min_filter, mipmap_filter, mipmaps) = match source.min_filter() {
        Some(MinFilter::Nearest) => (Nearest, Nearest, false),
        Some(MinFilter::Linear) => (Linear, Nearest, false),
        Some(MinFilter::NearestMipmapNearest) => (Nearest, Nearest, true),
        Some(MinFilter::LinearMipmapNearest) => (Linear, Nearest, true),
        Some(MinFilter::NearestMipmapLinear) => (Nearest, Linear, true),
        Some(MinFilter::LinearMipmapLinear) | None => (Linear, Linear, true),
    };
    TextureSampler {
        wrap_u: wrap(source.wrap_s()),
        wrap_v: wrap(source.wrap_t()),
        mag_filter,
        min_filter,
        mipmap_filter,
        mipmaps,
    }
}

fn pending_node(
    node: &gltf::Node<'_>,
    seen: &mut [bool],
    warnings: &mut BTreeSet<String>,
    depth: usize,
) -> Result<PendingNode, AssetError> {
    if depth >= 256 {
        return Err(invalid("glTF node hierarchy is too deep"));
    }
    if std::mem::replace(&mut seen[node.index()], true) {
        return Err(invalid(
            "glTF node is repeated in one scene (cycle or multiple parents)",
        ));
    }
    let JointTransform {
        translation,
        rotation,
        scale,
    } = node_transform(node, warnings)?;

    Ok(PendingNode {
        name: node
            .name()
            .map_or_else(|| format!("Node {}", node.index()), str::to_owned),
        translation,
        rotation,
        scale,
        mesh: node.mesh().map(|mesh| mesh.index()),
        skin: node.skin().map(|skin| skin.index()),
        index: node.index(),
        children: node
            .children()
            .map(|child| pending_node(&child, seen, warnings, depth + 1))
            .collect::<Result<_, _>>()?,
    })
}

fn node_transform(
    node: &gltf::Node<'_>,
    warnings: &mut BTreeSet<String>,
) -> Result<JointTransform, AssetError> {
    let (translation, rotation, scale) = match node.transform() {
        gltf::scene::Transform::Matrix { matrix } => {
            let matrix = Mat4::from_cols_array_2d(&matrix);
            if !matrix.is_finite() {
                return Err(invalid("non-finite glTF node matrix"));
            }
            let (translation, rotation, scale) = approximate_matrix(matrix);
            let reconstructed = Mat4::from_scale_rotation_translation(scale, rotation, translation);
            if matrix
                .to_cols_array()
                .into_iter()
                .zip(reconstructed.to_cols_array())
                .any(|(a, b)| (a - b).abs() > 1e-4 * a.abs().max(1.0))
            {
                note(
                    warnings,
                    "node matrices with no exact TRS decomposition (approximated)",
                );
            }
            (translation, rotation, scale)
        }
        gltf::scene::Transform::Decomposed {
            translation,
            rotation,
            scale,
        } => {
            let (translation, scale) = (Vec3::from_array(translation), Vec3::from_array(scale));
            let rotation = Quat::from_array(rotation);
            let length_squared = rotation.length_squared();
            if !length_squared.is_finite() || length_squared <= 0.0 {
                return Err(invalid("invalid glTF node rotation"));
            }
            (translation, rotation.normalize(), scale)
        }
    };
    if !translation.is_finite() || !scale.is_finite() || !rotation.is_finite() {
        return Err(invalid("non-finite glTF node transform"));
    }

    Ok(JointTransform {
        translation,
        rotation,
        scale,
    })
}

fn approximate_matrix(matrix: Mat4) -> (Vec3, Quat, Vec3) {
    let (a, b, c) = (
        matrix.x_axis.truncate(),
        matrix.y_axis.truncate(),
        matrix.z_axis.truncate(),
    );
    let x = a
        .try_normalize()
        .or_else(|| b.cross(c).try_normalize())
        .or_else(|| {
            b.try_normalize()
                .or_else(|| c.try_normalize())
                .map(Vec3::any_orthonormal_vector)
        })
        .unwrap_or(Vec3::X);
    let y = (b - x * x.dot(b))
        .try_normalize()
        .or_else(|| c.cross(x).try_normalize())
        .unwrap_or_else(|| x.any_orthonormal_vector());
    let z = x.cross(y);
    let rotation = Quat::from_mat3(&Mat3::from_cols(x, y, z)).normalize();
    let scale = Vec3::new(a.dot(x), b.dot(y), c.dot(z));
    (matrix.w_axis.truncate(), rotation, scale)
}

fn invalid(reason: impl Into<String>) -> AssetError {
    AssetError::GltfData(reason.into())
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use serde_json::{Value, json};
    use std::{fs, io::Cursor, path::Path};
    use tempfile::tempdir;

    use crate::{AssetPath, AssetServer, MeshData};

    use super::*;

    fn write_gltf(root: &Path, name: &str, document: &Value) -> std::io::Result<()> {
        fs::write(root.join(name), document.to_string())
    }

    fn triangle_document(uri: &str) -> Value {
        json!({
            "asset": { "version": "2.0" },
            "buffers": [{ "uri": uri, "byteLength": 36 }],
            "bufferViews": [{ "buffer": 0, "byteLength": 36 }],
            "accessors": [{
                "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                "min": [0,0,0], "max": [1,1,0]
            }],
            "materials": [{ "name": "paint" }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "material": 0 }] }],
            "nodes": [{ "mesh": 0, "name": "first" }],
            "scenes": [{ "nodes": [0] }]
        })
    }

    fn triangle_binary() -> Vec<u8> {
        [0.0_f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect()
    }

    fn png_uri() -> Result<String, image::ImageError> {
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([64, 128, 255, 255]),
        ))
        .write_to(&mut png, image::ImageFormat::Png)?;
        Ok(format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(png.into_inner())
        ))
    }

    #[test]
    fn external_gltf_loads_jpeg_and_data_png_ignores_unsupported_image_and_aliases_default_scene()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let sub = dir.path().join("models");
        fs::create_dir(&sub)?;
        // Dependencies are resolved relative to the document but may share a
        // sibling location inside the canonical assets root.
        fs::write(dir.path().join("triangle data.bin"), triangle_binary())?;
        let jpg = image::RgbImage::from_pixel(1, 1, image::Rgb([30, 40, 50]));
        jpg.save(sub.join("paint.jpg"))?;
        let mut json = triangle_document("../triangle%20data.bin");
        json["extensionsUsed"] =
            json!(["KHR_texture_transform", "KHR_materials_emissive_strength"]);
        json["images"] = json!([
            { "uri": png_uri()? },
            { "uri": "paint.jpg" },
            { "uri": "data:image/webp;base64,AAAA" }
        ]);
        json["textures"] = json!([
            { "source": 0, "sampler": 0 }, { "source": 1 }, { "source": 2 }
        ]);
        json["samplers"] =
            json!([{ "minFilter": 9728, "magFilter": 9729, "wrapS": 33071, "wrapT": 33648 }]);
        json["materials"] = json!([{
            "pbrMetallicRoughness": {
                "baseColorTexture": { "index": 0 }, "metallicRoughnessTexture": { "index": 1 }
            },
            "normalTexture": { "index": 2, "scale": 0.5 },
            "emissiveFactor": [0.5, 0.0, 0.5],
            "extensions": { "KHR_materials_emissive_strength": { "emissiveStrength": 2.0 } }
        }]);
        write_gltf(&sub, "triangle.gltf", &json)?;
        let mut server = AssetServer::with_root(dir.path())?;
        let document: AssetPath = "models/triangle.gltf".parse()?;
        let scene = server.load_gltf_scene(&document)?;
        let explicit: AssetPath = "models/triangle.gltf#scene0".parse()?;
        assert_eq!(server.load_gltf_scene(&explicit)?, scene);
        let blueprint = server
            .gltf_scene(scene)
            .expect("registered scene handle is live");
        assert_eq!(blueprint.name, "triangle");
        let primitive = blueprint.roots[0].primitives[0];
        let material = server
            .material(primitive.material)
            .expect("registered material handle is live");
        let base = material.base_color_texture.expect("data URI PNG decoded");
        assert_eq!(
            server
                .texture(base.texture)
                .expect("PNG handle is live")
                .pixels(),
            [64, 128, 255, 255]
        );
        assert_eq!(base.sampler.wrap_u, TextureWrap::ClampToEdge);
        assert_eq!(base.sampler.wrap_v, TextureWrap::MirrorRepeat);
        assert_eq!(base.sampler.min_filter, TextureFilter::Nearest);
        assert!(!base.sampler.mipmaps);
        let roughness = material
            .metallic_roughness_texture
            .expect("external JPEG decoded");
        assert_eq!(
            server
                .texture(roughness.texture)
                .expect("JPEG handle is live")
                .size(),
            [1, 1]
        );
        assert_eq!(material.normal_texture, None);
        assert_eq!(material.emissive, Vec3::new(1000.0, 0.0, 1000.0));
        // Successful documents are read exactly once, irrespective of the entry point.
        fs::remove_file(sub.join("triangle.gltf"))?;
        assert_eq!(
            server.load_mesh(&"models/triangle.gltf#mesh0.0".parse()?)?,
            primitive.mesh
        );
        assert_eq!(
            server.load_texture(&"models/triangle.gltf#tex0".parse()?)?,
            base.texture
        );
        Ok(())
    }

    #[test]
    fn failed_registration_rolls_back_subassets_without_overwriting_existing_handles()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        fs::write(dir.path().join("mesh.bin"), triangle_binary())?;
        let mut json = triangle_document("mesh.bin");
        json["images"] = json!([{ "uri": png_uri()? }]);
        json["textures"] = json!([{ "source": 0 }]);
        write_gltf(dir.path(), "duplicate.gltf", &json)?;
        let mut server = AssetServer::with_root(dir.path())?;
        let colliding: AssetPath = "duplicate.gltf#mesh0.0".parse()?;
        let existing = server.add_mesh(
            colliding.clone(),
            MeshData::new(
                vec![Vec3::ONE],
                vec![Vec3::Y],
                vec![glam::Vec2::ZERO],
                vec![Vec3::X.extend(1.0)],
                Vec::new(),
            )?,
        )?;
        assert!(
            matches!(server.load_material(&"duplicate.gltf#mat0".parse()?), Err(AssetError::DuplicatePath(p)) if p == colliding)
        );
        assert!(
            server
                .material_handle(&"duplicate.gltf#mat0".parse()?)
                .is_err()
        );
        assert!(
            server
                .texture_handle(&"duplicate.gltf#tex0".parse()?)
                .is_err()
        );
        assert_eq!(server.mesh_handle(&colliding)?, existing);
        assert_eq!(
            server
                .mesh(existing)
                .expect("existing mesh was not overwritten")
                .positions(),
            [Vec3::ONE]
        );
        Ok(())
    }

    #[test]
    fn unsupported_requirements_malformed_accessors_and_root_escapes_return_errors()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let root = dir.path().join("assets");
        fs::create_dir(&root)?;
        fs::write(dir.path().join("outside.bin"), triangle_binary())?;
        let doc: AssetPath = "bad.gltf".parse()?;
        let mut server = AssetServer::with_root(&root)?;

        let mut json = triangle_document("../outside.bin");
        json["extensionsUsed"] = json!(["KHR_draco_mesh_compression"]);
        json["extensionsRequired"] = json!(["KHR_draco_mesh_compression"]);
        write_gltf(&root, "bad.gltf", &json)?;
        assert!(
            matches!(server.load_gltf_scene(&doc), Err(AssetError::GltfRequiredExtension(name)) if name == "KHR_draco_mesh_compression")
        );
        write_gltf(&root, "bad.gltf", &triangle_document("../outside.bin"))?;
        assert!(matches!(
            server.load_gltf_scene(&doc),
            Err(AssetError::GltfOutsideRoot(_))
        ));

        fs::write(root.join("mesh.bin"), triangle_binary())?;
        let mut json = triangle_document("mesh.bin");
        json["accessors"][0]["count"] = json!(0);
        write_gltf(&root, "bad.gltf", &json)?;
        assert!(matches!(
            server.load_gltf_scene(&doc),
            Err(AssetError::GltfData(_))
        ));
        json["accessors"][0]["count"] = json!(3);
        json["meshes"][0]["primitives"][0]["attributes"]["POSITION"] = json!(100);
        write_gltf(&root, "bad.gltf", &json)?;
        assert!(matches!(
            server.load_gltf_scene(&doc),
            Err(AssetError::GltfData(_))
        ));
        Ok(())
    }
}
