use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::{
    AssetError, AssetPath, AssetStorage, ClipMarker, EnvironmentMapData, GltfModel, GltfPrimitive,
    GltfSceneBlueprint, Handle, MaterialData, MeshData, SkinVertex, TextureData, builtins,
    gltf_loader, hdr, markers::ModelMarkers, path::Builtin,
};
use glam::{Vec3, Vec4};

mod terrain;
use self::terrain::TerrainEntry;

struct Cache<T> {
    storage: AssetStorage<T>,
    by_path: HashMap<AssetPath, Handle<T>>,
    by_handle: HashMap<Handle<T>, AssetPath>,
}

impl<T> Cache<T> {
    fn new() -> Self {
        Self {
            storage: AssetStorage::new(),
            by_path: HashMap::new(),
            by_handle: HashMap::new(),
        }
    }

    fn insert(&mut self, path: AssetPath, data: T) -> Result<Handle<T>, AssetError> {
        let entry = match self.by_path.entry(path) {
            Entry::Occupied(entry) => return Err(AssetError::DuplicatePath(entry.key().clone())),
            Entry::Vacant(entry) => entry,
        };
        let handle = self.storage.insert(data)?;
        self.by_handle.insert(handle, entry.key().clone());
        entry.insert(handle);
        Ok(handle)
    }

    fn add(&mut self, path: AssetPath, data: T) -> Result<Handle<T>, AssetError> {
        if path.is_builtin() {
            return Err(AssetError::ReservedPath(path));
        }
        self.insert(path, data)
    }

    fn handle(&self, path: &AssetPath) -> Result<Handle<T>, AssetError> {
        self.by_path
            .get(path)
            .copied()
            .ok_or_else(|| AssetError::NotLoaded(path.clone()))
    }

    fn rollback(&mut self, handles: Vec<Handle<T>>) {
        for handle in handles {
            if let Some(path) = self.by_handle.remove(&handle) {
                self.by_path.remove(&path);
                self.storage.remove(handle);
            }
        }
    }

    fn clear_non_builtin(&mut self) {
        self.by_path.retain(|path, &mut handle| {
            if path.is_builtin() {
                return true;
            }
            self.by_handle.remove(&handle);
            self.storage.remove(handle);
            false
        });
    }
}

/// Owns one storage and a bidirectional path cache per asset type. A second
/// insertion of the same path in the same cache returns `DuplicatePath` and
/// leaves the existing asset intact. Built-in paths cannot be added or replaced.
pub struct AssetServer {
    root: PathBuf,
    meshes: Cache<MeshData>,
    textures: Cache<TextureData>,
    materials: Cache<MaterialData>,
    incomplete_materials: HashSet<Handle<MaterialData>>,
    terrains: HashMap<AssetPath, TerrainEntry>,
    terrain_poll_after: Option<Instant>,
    environments: Cache<EnvironmentMapData>,
    gltf_scenes: Cache<GltfSceneBlueprint>,
    gltf_models: Cache<GltfModel>,
    markers: HashMap<Handle<GltfModel>, ModelMarkers>,
    marker_poll_after: Option<Instant>,
    gltf_documents: HashMap<String, GltfDocument>,
    mesh_skin_vertices: HashMap<Handle<MeshData>, Box<[SkinVertex]>>,
    missing_mesh: Handle<MeshData>,
    missing_material: Handle<MaterialData>,
    procedural_sky: Handle<EnvironmentMapData>,
}

impl AssetServer {
    pub fn new() -> Result<Self, AssetError> {
        Self::with_root("assets")
    }

    /// The root is consulted only when an asset loader needs to read a file.
    pub fn with_root(root: impl Into<PathBuf>) -> Result<Self, AssetError> {
        let mut meshes = Cache::new();
        for (builtin, geometry) in [
            (Builtin::Cube, builtins::cube(false)?),
            (Builtin::Plane, builtins::plane()?),
            (Builtin::Sphere, builtins::sphere()?),
        ] {
            meshes.insert(AssetPath::builtin(builtin), geometry)?;
        }
        let missing_mesh = meshes.insert(
            AssetPath::builtin(Builtin::MissingMesh),
            builtins::cube(true)?,
        )?;
        let mut materials = Cache::new();
        materials.insert(
            AssetPath::builtin(Builtin::DefaultMaterial),
            MaterialData::default(),
        )?;
        let missing_material = materials.insert(
            AssetPath::builtin(Builtin::MissingMaterial),
            MaterialData {
                base_color: Vec4::new(1.0, 0.0, 1.0, 1.0),
                emissive: Vec3::new(4.0, 0.0, 4.0),
                unlit: true,
                ..MaterialData::default()
            },
        )?;
        let mut environments = Cache::new();
        let procedural_sky = environments.insert(
            AssetPath::builtin(Builtin::ProceduralSky),
            hdr::procedural_sky()?,
        )?;
        Ok(Self {
            root: root.into(),
            meshes,
            textures: Cache::new(),
            materials,
            incomplete_materials: HashSet::new(),
            terrains: HashMap::new(),
            terrain_poll_after: None,
            environments,
            gltf_scenes: Cache::new(),
            gltf_models: Cache::new(),
            markers: HashMap::new(),
            marker_poll_after: None,
            gltf_documents: HashMap::new(),
            mesh_skin_vertices: HashMap::new(),
            missing_mesh,
            missing_material,
            procedural_sky,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn add_mesh(
        &mut self,
        path: AssetPath,
        data: MeshData,
    ) -> Result<Handle<MeshData>, AssetError> {
        self.meshes.add(path, data)
    }
    pub fn add_texture(
        &mut self,
        path: AssetPath,
        data: TextureData,
    ) -> Result<Handle<TextureData>, AssetError> {
        self.textures.add(path, data)
    }
    pub fn add_material(
        &mut self,
        path: AssetPath,
        data: MaterialData,
    ) -> Result<Handle<MaterialData>, AssetError> {
        self.materials.add(path, data)
    }
    pub fn add_environment_map(
        &mut self,
        path: AssetPath,
        data: EnvironmentMapData,
    ) -> Result<Handle<EnvironmentMapData>, AssetError> {
        self.environments.add(path, data)
    }

    pub fn mesh_handle(&self, path: &AssetPath) -> Result<Handle<MeshData>, AssetError> {
        self.meshes.handle(path)
    }
    pub fn texture_handle(&self, path: &AssetPath) -> Result<Handle<TextureData>, AssetError> {
        self.textures.handle(path)
    }
    pub fn material_handle(&self, path: &AssetPath) -> Result<Handle<MaterialData>, AssetError> {
        self.materials.handle(path)
    }
    pub fn environment_map_handle(
        &self,
        path: &AssetPath,
    ) -> Result<Handle<EnvironmentMapData>, AssetError> {
        self.environments.handle(path)
    }

    /// Return the cached environment or load a relative Radiance .hdr on demand.
    /// The caller decides how to handle an unreadable environment; the built-in
    /// procedural sky is available via `procedural_sky()`.
    pub fn load_environment_map(
        &mut self,
        path: &AssetPath,
    ) -> Result<Handle<EnvironmentMapData>, AssetError> {
        if let Some(&handle) = self.environments.by_path.get(path) {
            return Ok(handle);
        }
        if path.is_builtin() {
            return Err(AssetError::NotLoaded(path.clone()));
        }
        let map = hdr::load(&self.root, path)?;
        self.environments.insert(path.clone(), map)
    }

    /// A PNG or JPEG file that is not a part of a glTF document.
    pub fn load_picture(&mut self, path: &AssetPath) -> Result<Handle<TextureData>, AssetError> {
        if let Some(&handle) = self.textures.by_path.get(path) {
            return Ok(handle);
        }
        let data = crate::read_ui_image(&self.root, path)?;
        self.textures.insert(path.clone(), data)
    }

    /// Resolve a glTF mesh label, loading all of the document's assets if needed.
    pub fn load_mesh(&mut self, path: &AssetPath) -> Result<Handle<MeshData>, AssetError> {
        if let Some(&handle) = self.meshes.by_path.get(path) {
            return Ok(handle);
        }
        self.load_gltf_document(gltf_file(path)?.0)?;
        self.meshes
            .by_path
            .get(path)
            .copied()
            .ok_or_else(|| AssetError::MissingGltfSubAsset(path.clone()))
    }

    pub fn load_material(&mut self, path: &AssetPath) -> Result<Handle<MaterialData>, AssetError> {
        if let Some(&handle) = self.materials.by_path.get(path) {
            return Ok(handle);
        }
        self.load_gltf_document(gltf_file(path)?.0)?;
        self.materials
            .by_path
            .get(path)
            .copied()
            .ok_or_else(|| AssetError::MissingGltfSubAsset(path.clone()))
    }

    pub fn load_texture(&mut self, path: &AssetPath) -> Result<Handle<TextureData>, AssetError> {
        if let Some(&handle) = self.textures.by_path.get(path) {
            return Ok(handle);
        }
        self.load_gltf_document(gltf_file(path)?.0)?;
        self.textures
            .by_path
            .get(path)
            .copied()
            .ok_or_else(|| AssetError::MissingGltfSubAsset(path.clone()))
    }

    /// A bare document path aliases its default scene (or scene zero).
    /// Explicit `#sceneN` paths can select any scene in that document.
    pub fn load_gltf_scene(
        &mut self,
        path: &AssetPath,
    ) -> Result<Handle<GltfSceneBlueprint>, AssetError> {
        if let Some(&handle) = self.gltf_scenes.by_path.get(path) {
            return Ok(handle);
        }
        let (file, label) = gltf_file(path)?;
        self.load_gltf_document(file)?;
        let handle = if label.is_some() {
            self.gltf_scenes.by_path.get(path).copied()
        } else {
            self.gltf_documents
                .get(file)
                .and_then(|document| document.default_scene)
        };
        handle.ok_or_else(|| AssetError::MissingGltfSubAsset(path.clone()))
    }

    pub fn gltf_scene(&self, handle: Handle<GltfSceneBlueprint>) -> Option<&GltfSceneBlueprint> {
        self.gltf_scenes.storage.get(handle)
    }

    /// Upload-independent animation data. Any subasset label can address
    /// the document's single model; a static document has no model.
    pub fn load_gltf_model(&mut self, path: &AssetPath) -> Result<Handle<GltfModel>, AssetError> {
        let (file, _) = gltf_file(path)?;
        self.load_gltf_document(file)?;
        self.gltf_documents
            .get(file)
            .and_then(|document| document.model)
            .ok_or_else(|| AssetError::MissingGltfSubAsset(path.clone()))
    }

    pub fn gltf_model(&self, handle: Handle<GltfModel>) -> Option<&GltfModel> {
        self.gltf_models.storage.get(handle)
    }

    pub fn gltf_model_path(&self, handle: Handle<GltfModel>) -> Option<&AssetPath> {
        self.gltf_models.by_handle.get(&handle)
    }

    /// Named moments of a clip in time order, by its index in the model.
    pub fn clip_markers(&self, model: Handle<GltfModel>, clip: usize) -> &[ClipMarker] {
        self.markers
            .get(&model)
            .map_or(&[], |markers| markers.clip(clip))
    }

    /// Pick up edited marker files of the loaded models, a few times a second.
    pub fn poll_marker_changes(&mut self) {
        let now = Instant::now();
        if self.marker_poll_after.is_some_and(|after| now < after) {
            return;
        }
        self.marker_poll_after = Some(now + Duration::from_millis(250));
        for (&handle, markers) in &mut self.markers {
            if let Some(model) = self.gltf_models.storage.get(handle) {
                markers.refresh(model);
            }
        }
    }

    pub fn mesh_skin_vertices(&self, mesh: Handle<MeshData>) -> Option<&[SkinVertex]> {
        self.mesh_skin_vertices.get(&mesh).map(Box::as_ref)
    }

    fn load_gltf_document(&mut self, file: &str) -> Result<(), AssetError> {
        if self.gltf_documents.contains_key(file) {
            return Ok(());
        }
        let started = Instant::now();
        let data = gltf_loader::prepare(&self.root, file)?;
        let mut inserted = GltfRegistration::default();
        match self.register_gltf(file, data, &mut inserted) {
            Ok(document) => {
                if let Some(handle) = document.model
                    && let Some(model) = self.gltf_models.storage.get(handle)
                {
                    let mut markers = ModelMarkers::new(&self.root.join(file));
                    markers.refresh(model);
                    self.markers.insert(handle, markers);
                }
                self.gltf_documents.insert(file.to_owned(), document);
                tracing::info!(
                    path = file,
                    elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
                    "Loaded glTF"
                );
                Ok(())
            }
            Err(error) => {
                self.gltf_scenes.rollback(inserted.scenes);
                if let Some(model) = inserted.model {
                    self.gltf_models.rollback(vec![model]);
                }
                for mesh in &inserted.meshes {
                    self.mesh_skin_vertices.remove(mesh);
                }
                self.meshes.rollback(inserted.meshes);
                for handle in &inserted.materials {
                    self.incomplete_materials.remove(handle);
                }
                self.materials.rollback(inserted.materials);
                self.textures.rollback(inserted.textures);
                Err(error)
            }
        }
    }

    fn register_gltf(
        &mut self,
        file: &str,
        data: gltf_loader::PreparedDocument,
        inserted: &mut GltfRegistration,
    ) -> Result<GltfDocument, AssetError> {
        let default_material =
            self.material_handle(&AssetPath::builtin(Builtin::DefaultMaterial))?;
        let textures = data
            .textures
            .into_iter()
            .enumerate()
            .map(|(idx, texture)| {
                let Some(texture) = texture else {
                    return Ok(None);
                };
                let handle = self
                    .textures
                    .insert(format!("{file}#tex{idx}").parse()?, texture)?;
                inserted.textures.push(handle);
                Ok(Some(handle))
            })
            .collect::<Result<Vec<_>, AssetError>>()?;
        for (idx, material) in data.materials.into_iter().enumerate() {
            let incomplete = material.has_missing_texture(&textures);
            let handle = self.materials.insert(
                format!("{file}#mat{idx}").parse()?,
                material.with_handles(&textures),
            )?;
            if incomplete {
                self.incomplete_materials.insert(handle);
            }
            inserted.materials.push(handle);
        }
        let meshes = data
            .meshes
            .into_iter()
            .enumerate()
            .map(|(mesh_idx, primitives)| {
                let mut loaded = Vec::new();
                for (prim_idx, primitive) in primitives.into_iter().enumerate() {
                    let Some(primitive) = primitive else {
                        continue;
                    };
                    let material = primitive
                        .material
                        .map_or(default_material, |idx| inserted.materials[idx]);
                    let mesh = self.meshes.insert(
                        format!("{file}#mesh{mesh_idx}.{prim_idx}").parse()?,
                        primitive.mesh,
                    )?;
                    inserted.meshes.push(mesh);
                    if let Some(vertices) = primitive.skin_vertices {
                        self.mesh_skin_vertices.insert(mesh, vertices);
                    }
                    loaded.push(GltfPrimitive { mesh, material });
                }
                Ok(loaded)
            })
            .collect::<Result<Vec<_>, AssetError>>()?;

        if let Some(model) = data.model {
            inserted.model = Some(self.gltf_models.insert(file.parse()?, model)?);
        }
        for (idx, roots) in data.scenes.into_iter().enumerate() {
            let blueprint = GltfSceneBlueprint {
                name: data.name.clone(),
                roots: roots
                    .into_iter()
                    .map(|node| node.with_handles(&meshes, inserted.model))
                    .collect(),
            };
            let handle = self
                .gltf_scenes
                .insert(format!("{file}#scene{idx}").parse()?, blueprint)?;
            inserted.scenes.push(handle);
        }
        if !data.warnings.is_empty() {
            tracing::warn!(path = file, ignored = ?data.warnings, "glTF loaded with unsupported or approximated features");
        }
        Ok(GltfDocument {
            default_scene: data.default_scene.map(|idx| inserted.scenes[idx]),
            model: inserted.model,
        })
    }

    pub fn mesh_path(&self, handle: Handle<MeshData>) -> Option<&AssetPath> {
        self.meshes.by_handle.get(&handle)
    }
    pub fn texture_path(&self, handle: Handle<TextureData>) -> Option<&AssetPath> {
        self.textures.by_handle.get(&handle)
    }
    pub fn material_path(&self, handle: Handle<MaterialData>) -> Option<&AssetPath> {
        self.materials.by_handle.get(&handle)
    }
    pub fn environment_map_path(&self, handle: Handle<EnvironmentMapData>) -> Option<&AssetPath> {
        self.environments.by_handle.get(&handle)
    }

    pub fn mesh(&self, handle: Handle<MeshData>) -> Option<&MeshData> {
        self.meshes.storage.get(handle)
    }
    pub fn texture(&self, handle: Handle<TextureData>) -> Option<&TextureData> {
        self.textures.storage.get(handle)
    }
    pub fn material(&self, handle: Handle<MaterialData>) -> Option<&MaterialData> {
        self.materials.storage.get(handle)
    }
    pub fn environment_map(
        &self,
        handle: Handle<EnvironmentMapData>,
    ) -> Option<&EnvironmentMapData> {
        self.environments.storage.get(handle)
    }

    pub fn missing_mesh(&self) -> Handle<MeshData> {
        self.missing_mesh
    }
    pub fn missing_material(&self) -> Handle<MaterialData> {
        self.missing_material
    }

    pub fn procedural_sky(&self) -> Handle<EnvironmentMapData> {
        self.procedural_sky
    }

    /// Invalidate all user asset handles. Intended for New Scene / Load Scene,
    /// not for stopping play; built-ins and their handles survive the reset.
    pub fn clear_non_builtin(&mut self) {
        self.meshes.clear_non_builtin();
        self.textures.clear_non_builtin();
        self.materials.clear_non_builtin();
        self.incomplete_materials.clear();
        self.terrains.clear();
        self.terrain_poll_after = None;
        self.environments.clear_non_builtin();
        self.gltf_scenes.clear_non_builtin();
        self.gltf_models.clear_non_builtin();
        self.markers.clear();
        self.marker_poll_after = None;
        self.mesh_skin_vertices.clear();
        self.gltf_documents.clear();
    }
}

struct GltfDocument {
    default_scene: Option<Handle<GltfSceneBlueprint>>,
    model: Option<Handle<GltfModel>>,
}

#[derive(Default)]
struct GltfRegistration {
    model: Option<Handle<GltfModel>>,
    meshes: Vec<Handle<MeshData>>,
    materials: Vec<Handle<MaterialData>>,
    textures: Vec<Handle<TextureData>>,
    scenes: Vec<Handle<GltfSceneBlueprint>>,
}

/// The addresses of the meshes and materials in a glTF file, each with the
/// name it has there.
#[derive(Debug, Default)]
pub struct GltfParts {
    pub meshes: Vec<(String, Option<String>)>,
    pub materials: Vec<(String, Option<String>)>,
}

/// List the parts of a glTF file without decoding its buffers and images.
pub fn gltf_parts(root: &Path, path: &AssetPath) -> Result<GltfParts, AssetError> {
    let (file, _) = gltf_file(path)?;
    let document = gltf_loader::read_document(root, file)?;
    let mut parts = GltfParts::default();
    for mesh in document.meshes() {
        for primitive in mesh.primitives() {
            parts.meshes.push((
                format!("{file}#mesh{}.{}", mesh.index(), primitive.index()),
                mesh.name().map(str::to_owned),
            ));
        }
    }
    for material in document.materials() {
        // The default material of the file has no index.
        if let Some(index) = material.index() {
            parts.materials.push((
                format!("{file}#mat{index}"),
                material.name().map(str::to_owned),
            ));
        }
    }
    Ok(parts)
}

fn gltf_file(path: &AssetPath) -> Result<(&str, Option<&str>), AssetError> {
    path.relative()
        .filter(|(file, _)| {
            !file.contains([':', '\0'])
                && Path::new(file).extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("glb") || ext.eq_ignore_ascii_case("gltf")
                })
        })
        .ok_or_else(|| AssetError::InvalidGltfPath(path.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AlphaMode;

    #[test]
    fn the_listed_parts_of_a_model_are_the_ones_that_load() -> Result<(), AssetError> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let file: AssetPath = "models/test_assembly.glb".parse()?;
        let parts = gltf_parts(&root, &file)?;
        assert!(!parts.meshes.is_empty() && !parts.materials.is_empty());
        let mut server = AssetServer::with_root(&root)?;
        for (path, _) in &parts.meshes {
            server.load_mesh(&path.parse()?)?;
        }
        for (path, _) in &parts.materials {
            server.load_material(&path.parse()?)?;
        }
        assert!(gltf_parts(&root, &"models/none.glb".parse()?).is_err());
        assert!(gltf_parts(&root, &"scenes/main.ron".parse()?).is_err());
        Ok(())
    }

    #[test]
    fn builtin_handles_are_identical_across_servers() -> Result<(), AssetError> {
        let left = AssetServer::new()?;
        let right = AssetServer::with_root("a different root")?;
        assert_eq!(left.root(), Path::new("assets"));
        assert_eq!(right.root(), Path::new("a different root"));

        for kind in [
            Builtin::Cube,
            Builtin::Plane,
            Builtin::Sphere,
            Builtin::MissingMesh,
        ] {
            let path = AssetPath::builtin(kind);
            assert_eq!(left.mesh_handle(&path)?, right.mesh_handle(&path)?);
        }
        for kind in [Builtin::DefaultMaterial, Builtin::MissingMaterial] {
            let path = AssetPath::builtin(kind);
            assert_eq!(left.material_handle(&path)?, right.material_handle(&path)?);
        }
        let procedural_sky = AssetPath::builtin(Builtin::ProceduralSky);
        assert_eq!(left.procedural_sky(), right.procedural_sky());
        assert_eq!(
            left.environment_map_handle(&procedural_sky)?,
            right.procedural_sky()
        );
        assert_eq!(left.missing_mesh(), right.missing_mesh());
        assert_eq!(left.missing_material(), right.missing_material());
        Ok(())
    }

    #[test]
    fn hdr_loading_preserves_linear_radiance_and_caches_the_handle()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let hdr_path = root.path().join("tiny.HDR");
        let mut rgbe = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 2\n".to_vec();
        rgbe.extend([128, 32, 8, 131, 2, 32, 128, 130]);
        std::fs::write(&hdr_path, rgbe)?;
        let mut server = AssetServer::with_root(root.path())?;
        let path: AssetPath = "tiny.HDR".parse()?;
        assert!(matches!(
            server.environment_map_handle(&path),
            Err(AssetError::NotLoaded(_))
        ));
        let handle = server.load_environment_map(&path)?;
        let image = server
            .environment_map(handle)
            .expect("a newly loaded environment handle must be live");
        assert_eq!(image.size(), [2, 1]);
        assert_eq!(
            image.pixels(),
            [[4.0, 1.0, 0.25, 1.0], [0.03125, 0.5, 2.0, 1.0]]
        );

        std::fs::remove_file(&hdr_path)?;
        assert_eq!(
            server.load_environment_map(&path)?,
            handle,
            "the second lookup must not reopen the file"
        );
        let placeholder = server.procedural_sky();
        server.clear_non_builtin();
        assert!(server.environment_map(handle).is_none());
        assert!(server.environment_map(placeholder).is_some());
        assert_eq!(
            server.load_environment_map(&"builtin://procedural_sky".parse()?)?,
            placeholder
        );
        Ok(())
    }

    #[test]
    fn invalid_hdr_path_file_and_content_return_typed_errors()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        std::fs::write(root.path().join("broken.hdr"), b"not an HDR file")?;
        std::fs::create_dir(root.path().join("folder.hdr"))?;
        let mut server = AssetServer::with_root(root.path())?;
        for path in ["wrong.png", "broken.hdr#label", "name:stream.hdr"] {
            assert!(matches!(
                server.load_environment_map(&path.parse()?),
                Err(AssetError::InvalidEnvironmentPath(_))
            ));
        }
        assert!(matches!(
            server.load_environment_map(&"missing.hdr".parse()?),
            Err(AssetError::EnvironmentIo { source, .. }) if source.kind() == std::io::ErrorKind::NotFound
        ));
        assert!(matches!(
            server.load_environment_map(&"folder.hdr".parse()?),
            Err(AssetError::EnvironmentNotFile(_))
        ));
        let broken: AssetPath = "broken.hdr".parse()?;
        assert!(matches!(
            server.load_environment_map(&broken),
            Err(AssetError::HdrDecode { .. })
        ));
        assert!(matches!(
            server.environment_map_handle(&broken),
            Err(AssetError::NotLoaded(_))
        ));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn hdr_loading_rejects_symlinks_that_escape_the_assets_root()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let file = outside.path().join("outside.hdr");
        std::fs::write(&file, b"outside the assets root")?;
        std::os::unix::fs::symlink(&file, root.path().join("escape.hdr"))?;
        let mut server = AssetServer::with_root(root.path())?;
        assert!(matches!(
            server.load_environment_map(&"escape.hdr".parse()?),
            Err(AssetError::EnvironmentOutsideRoot(_))
        ));
        Ok(())
    }

    #[test]
    fn clearing_keeps_all_builtin_handles_and_removes_user_assets_from_both_maps()
    -> Result<(), AssetError> {
        let mut server = AssetServer::new()?;
        let mesh_paths: Vec<AssetPath> = [
            "builtin://cube",
            "builtin://plane",
            "builtin://sphere",
            "builtin://missing_mesh",
        ]
        .into_iter()
        .map(str::parse)
        .collect::<Result<_, _>>()?;
        let mesh_handles = mesh_paths
            .iter()
            .map(|p| server.mesh_handle(p))
            .collect::<Result<Vec<_>, _>>()?;
        let mat_paths: Vec<AssetPath> =
            ["builtin://default_material", "builtin://missing_material"]
                .into_iter()
                .map(str::parse)
                .collect::<Result<_, _>>()?;
        let mat_handles = mat_paths
            .iter()
            .map(|p| server.material_handle(p))
            .collect::<Result<Vec<_>, _>>()?;
        let path: AssetPath = "file.glb#primitive".parse()?;
        let mesh = server.add_mesh(path.clone(), builtins::plane()?)?;
        let material = server.add_material(path.clone(), MaterialData::default())?;
        let texture = server.add_texture(path.clone(), TextureData::new(1, 1, vec![255; 4])?)?;
        let environment = server
            .add_environment_map(path.clone(), EnvironmentMapData::new(1, 1, vec![[1.0; 4]])?)?;
        assert_eq!(server.mesh_handle(&path)?, mesh);
        assert_eq!(server.material_handle(&path)?, material);
        assert_eq!(server.texture_handle(&path)?, texture);
        assert_eq!(server.environment_map_handle(&path)?, environment);
        assert_eq!(server.mesh_path(mesh), Some(&path));
        assert_eq!(server.material_path(material), Some(&path));
        assert_eq!(server.texture_path(texture), Some(&path));
        assert_eq!(server.environment_map_path(environment), Some(&path));
        server.clear_non_builtin();
        assert!(server.mesh(mesh).is_none() && server.mesh_path(mesh).is_none());
        assert!(server.material(material).is_none() && server.material_path(material).is_none());
        assert!(server.texture(texture).is_none() && server.texture_path(texture).is_none());
        assert!(
            server.environment_map(environment).is_none()
                && server.environment_map_path(environment).is_none()
        );
        assert!(matches!(server.mesh_handle(&path), Err(AssetError::NotLoaded(p)) if p == path));
        assert!(
            matches!(server.material_handle(&path), Err(AssetError::NotLoaded(p)) if p == path)
        );
        assert!(matches!(server.texture_handle(&path), Err(AssetError::NotLoaded(p)) if p == path));
        assert!(
            matches!(server.environment_map_handle(&path), Err(AssetError::NotLoaded(p)) if p == path)
        );
        let new = server.add_mesh(path, builtins::cube(false)?)?;
        assert_ne!(new, mesh);
        assert!(server.mesh(mesh).is_none());
        for (p, h) in mesh_paths.iter().zip(mesh_handles.iter().copied()) {
            assert_eq!(server.mesh_handle(p)?, h);
            assert_eq!(server.mesh_path(h), Some(p));
            assert!(server.mesh(h).is_some());
        }
        for (p, h) in mat_paths.iter().zip(mat_handles.iter().copied()) {
            assert_eq!(server.material_handle(p)?, h);
            assert_eq!(server.material_path(h), Some(p));
            assert!(server.material(h).is_some());
        }
        assert_eq!(server.missing_mesh(), mesh_handles[3]);
        assert_eq!(server.missing_material(), mat_handles[1]);
        let default = server
            .material(mat_handles[0])
            .expect("default built-in material remains loaded");
        assert_eq!(default.base_color, Vec4::ONE);
        assert_eq!(default.metallic, 0.0);
        assert_eq!(default.roughness, 0.5);
        assert_eq!(default.alpha_mode, AlphaMode::Opaque);
        let placeholder = server
            .material(server.missing_material())
            .expect("placeholder material remains loaded");
        assert!(placeholder.emissive.x > 1.0 && placeholder.emissive.x == placeholder.emissive.z);
        assert_eq!(placeholder.emissive.y, 0.0);
        assert_eq!(placeholder.base_color, Vec4::new(1.0, 0.0, 1.0, 1.0));
        assert!(placeholder.unlit);
        assert!(!default.unlit);
        Ok(())
    }

    #[test]
    fn refuses_duplicate_and_reserved_path_without_replacing_the_asset() -> Result<(), AssetError> {
        let mut server = AssetServer::new()?;
        let path: AssetPath = "mesh.glb".parse()?;
        let live = server.add_mesh(path.clone(), builtins::plane()?)?;
        assert!(
            matches!(server.add_mesh(path.clone(), builtins::cube(false)?),
            Err(AssetError::DuplicatePath(p)) if p == path)
        );
        let reserved = "builtin://cube".parse()?;
        assert!(matches!(
            server.add_mesh(reserved, builtins::plane()?),
            Err(AssetError::ReservedPath(_))
        ));
        assert_eq!(server.mesh_handle(&path)?, live);
        assert_eq!(
            server.mesh(live).map(|mesh| mesh.positions().len()),
            Some(4)
        );
        Ok(())
    }
}
