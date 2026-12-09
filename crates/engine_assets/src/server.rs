use std::collections::{HashMap, hash_map::Entry};

use crate::{
    AssetError, AssetPath, AssetStorage, EnvironmentMapData, Handle, MaterialData, MeshData,
    TextureData, builtins, path::Builtin,
};
use glam::{Vec3, Vec4};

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
        // TODO(Phase 6): resolve unloaded paths using glTF loaders.
        self.by_path
            .get(path)
            .copied()
            .ok_or_else(|| AssetError::NotLoaded(path.clone()))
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
    meshes: Cache<MeshData>,
    textures: Cache<TextureData>,
    materials: Cache<MaterialData>,
    environments: Cache<EnvironmentMapData>,
    missing_mesh: Handle<MeshData>,
    missing_material: Handle<MaterialData>,
}

impl AssetServer {
    pub fn new() -> Result<Self, AssetError> {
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
        Ok(Self {
            meshes,
            textures: Cache::new(),
            materials,
            environments: Cache::new(),
            missing_mesh,
            missing_material,
        })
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

    /// Invalidate all user asset handles. Intended for New Scene / Load Scene,
    /// not for stopping play; built-ins and their handles survive the reset.
    pub fn clear_non_builtin(&mut self) {
        self.meshes.clear_non_builtin();
        self.textures.clear_non_builtin();
        self.materials.clear_non_builtin();
        self.environments.clear_non_builtin();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AlphaMode, ColorSpace};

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
        let texture = server.add_texture(
            path.clone(),
            TextureData::new(1, 1, vec![255; 4], ColorSpace::Srgb)?,
        )?;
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
