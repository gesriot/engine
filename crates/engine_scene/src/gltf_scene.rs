use engine_assets::{GltfNode, GltfPrimitive, GltfSceneBlueprint, GltfSkinBinding};

use crate::{Animator, Entity, MeshComponent, Scene, SceneError, Tag, Transform};

enum BlueprintItem<'a> {
    Node(&'a GltfNode),
    Primitive(usize, &'a GltfPrimitive, Option<GltfSkinBinding>),
}

impl Scene {
    /// Instantiate a glTF scene under a new file-named root. Node and
    /// primitive entities receive fresh UUIDs, while their assets keep the
    /// original shared handles. The caller can reparent the returned root.
    pub fn instantiate_blueprint(
        &mut self,
        blueprint: &GltfSceneBlueprint,
    ) -> Result<Entity, SceneError> {
        let root = self.spawn()?;
        if let Err(error) = self.populate_blueprint(root, blueprint) {
            self.despawn_recursive(root)?;
            return Err(error);
        }
        Ok(root)
    }

    fn populate_blueprint(
        &mut self,
        root: Entity,
        blueprint: &GltfSceneBlueprint,
    ) -> Result<(), SceneError> {
        self.set_tag(root, Tag(blueprint.name.clone()))?;
        let mut todo = Vec::new();
        todo.extend(
            blueprint
                .roots
                .iter()
                .rev()
                .map(|node| (root, BlueprintItem::Node(node))),
        );

        while let Some((parent, item)) = todo.pop() {
            let entity = self.spawn()?;
            if let Err(error) = self.set_parent(entity, Some(parent)) {
                self.despawn_recursive(entity)?;
                return Err(error);
            }
            match item {
                BlueprintItem::Node(node) => {
                    self.set_tag(entity, Tag(node.name.clone()))?;
                    self.set_transform(
                        entity,
                        Transform {
                            position: node.translation,
                            rotation: node.rotation,
                            scale: node.scale,
                        },
                    )?;
                    if let Some(binding) = node.skin {
                        self.set_animator(
                            entity,
                            Animator::new(binding.model, binding.skin, binding.node),
                        )?;
                    }
                    match node.primitives.as_slice() {
                        [] => {}
                        [primitive] => self.set_mesh(
                            entity,
                            MeshComponent::new(primitive.mesh, primitive.material),
                        )?,
                        primitives => {
                            todo.extend(primitives.iter().enumerate().rev().map(
                                |(index, primitive)| {
                                    (
                                        entity,
                                        BlueprintItem::Primitive(index, primitive, node.skin),
                                    )
                                },
                            ));
                        }
                    }
                    // Keep authored child nodes first and in their original
                    // order. Synthetic primitive entities follow them.
                    todo.extend(
                        node.children
                            .iter()
                            .rev()
                            .map(|child| (entity, BlueprintItem::Node(child))),
                    );
                }
                BlueprintItem::Primitive(index, primitive, binding) => {
                    if let Some(binding) = binding {
                        let mut animator = Animator::new(binding.model, binding.skin, binding.node);
                        animator.follow_parent = true;
                        self.set_animator(entity, animator)?;
                    }
                    self.set_tag(entity, Tag(format!("Primitive {}", index + 1)))?;
                    self.set_mesh(
                        entity,
                        MeshComponent::new(primitive.mesh, primitive.material),
                    )?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use engine_assets::AssetServer;
    use glam::{Mat4, Quat, Vec3};

    use crate::GlobalTransform;

    use super::*;

    fn node(name: &str) -> GltfNode {
        GltfNode {
            name: name.into(),
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
            children: Vec::new(),
            primitives: Vec::new(),
            skin: None,
        }
    }

    fn tag(scene: &Scene, entity: Entity) -> String {
        scene
            .component::<Tag>(entity)
            .expect("every instantiated entity has a tag")
            .0
            .clone()
    }

    fn transform(scene: &Scene, entity: Entity) -> Transform {
        *scene
            .component::<Transform>(entity)
            .expect("every scene entity has a local transform")
    }

    fn world(scene: &Scene, entity: Entity) -> Mat4 {
        scene
            .component::<GlobalTransform>(entity)
            .expect("every scene entity has a global transform")
            .0
    }

    #[test]
    fn instantiation_preserves_trs_and_gives_additional_primitives_identity_children()
    -> Result<(), SceneError> {
        let assets = AssetServer::new()?;
        let mesh = assets.mesh_handle(&"builtin://cube".parse()?)?;
        let other_mesh = assets.mesh_handle(&"builtin://plane".parse()?)?;
        let material = assets.material_handle(&"builtin://default_material".parse()?)?;
        let blueprint = GltfSceneBlueprint {
            name: "Assembly".into(),
            roots: vec![
                GltfNode {
                    translation: Vec3::new(2.0, 3.0, 4.0),
                    rotation: Quat::from_rotation_y(1.0),
                    scale: Vec3::new(1.0, 2.0, 3.0),
                    children: vec![
                        GltfNode {
                            translation: Vec3::new(0.0, 1.0, 0.0),
                            primitives: vec![GltfPrimitive { mesh, material }],
                            ..node("Shared child")
                        },
                        node("Empty child"),
                    ],
                    primitives: vec![
                        GltfPrimitive { mesh, material },
                        GltfPrimitive {
                            mesh: other_mesh,
                            material,
                        },
                    ],
                    ..node("Assembly node")
                },
                node("Second root"),
            ],
        };
        let mut scene = Scene::new();
        let existing = scene.spawn()?;
        let root = scene.instantiate_blueprint(&blueprint)?;
        scene.propagate_transforms();

        assert_eq!(scene.roots(), &[existing, root]);
        assert_eq!(tag(&scene, root), "Assembly");
        assert_eq!(transform(&scene, root), Transform::default());
        let roots = &scene
            .children(root)
            .expect("the imported root has the glTF scene nodes as children")
            .0;
        assert_eq!(
            roots.iter().map(|&e| tag(&scene, e)).collect::<Vec<_>>(),
            ["Assembly node", "Second root"]
        );
        let assembly = roots[0];
        assert_eq!(
            transform(&scene, assembly),
            Transform {
                position: Vec3::new(2.0, 3.0, 4.0),
                rotation: Quat::from_rotation_y(1.0),
                scale: Vec3::new(1.0, 2.0, 3.0),
            }
        );
        assert!(scene.component::<MeshComponent>(assembly).is_none());
        let children = &scene
            .children(assembly)
            .expect("the assembly node has authored and primitive children")
            .0;
        assert_eq!(
            children.iter().map(|&e| tag(&scene, e)).collect::<Vec<_>>(),
            ["Shared child", "Empty child", "Primitive 1", "Primitive 2"]
        );
        assert!(children.iter().all(|&e| scene.parent(e) == Some(assembly)));
        assert!(scene.component::<MeshComponent>(children[1]).is_none());
        let assembly_world = transform(&scene, assembly).matrix();
        let child_world = assembly_world * transform(&scene, children[0]).matrix();
        assert_eq!(world(&scene, children[0]), child_world);
        for (child, expected_mesh) in [
            (children[0], mesh),
            (children[2], mesh),
            (children[3], other_mesh),
        ] {
            let component = scene
                .component::<MeshComponent>(child)
                .expect("one primitive produces one MeshComponent");
            assert_eq!(component.mesh, expected_mesh);
            assert_eq!(component.material, material);
            assert!(component.source_mesh_path.is_none());
            assert!(component.source_material_path.is_none());
        }
        for &primitive in &children[2..] {
            assert_eq!(transform(&scene, primitive), Transform::default());
            assert_eq!(world(&scene, primitive), assembly_world);
        }
        Ok(())
    }

    fn verify_imported_assembly(scene: &Scene, assets: &AssetServer) -> Vec<MeshComponent> {
        use engine_assets::AlphaMode;

        let [root] = scene.roots() else {
            panic!("an isolated import has exactly one file root");
        };
        assert_eq!(tag(scene, *root), "test_assembly");
        let branch = scene
            .children(*root)
            .expect("the file root has one glTF scene node");
        let [assembly] = branch.0.as_slice() else {
            panic!("the assembly is the only glTF scene root");
        };
        assert_eq!(tag(scene, *assembly), "Assembly");
        assert_eq!(scene.parent(*assembly), Some(*root));
        let instances = scene
            .children(*assembly)
            .expect("the assembly has three instances of the same mesh");
        let [left, right, mirror] = instances.0.as_slice() else {
            panic!("the assembly fixture has exactly three instances");
        };
        let instance_primitives = |entity, name, expected: Transform| {
            assert_eq!(tag(scene, entity), name);
            assert_eq!(scene.parent(entity), Some(*assembly));
            assert!(scene.component::<MeshComponent>(entity).is_none());
            let actual = transform(scene, entity);
            assert!(actual.position.abs_diff_eq(expected.position, 1e-6));
            assert!(actual.rotation.abs_diff_eq(expected.rotation, 1e-6));
            assert!(actual.scale.abs_diff_eq(expected.scale, 1e-6));
            let instance_world = world(scene, entity);
            assert!(instance_world.abs_diff_eq(expected.matrix(), 1e-6));
            assert!((instance_world.determinant() - expected.scale.element_product()).abs() < 1e-6);
            let children = scene
                .children(entity)
                .expect("each assembly instance has three primitives");
            assert_eq!(children.0.len(), 3);
            children
                .0
                .iter()
                .enumerate()
                .map(|(index, &primitive)| {
                    assert_eq!(tag(scene, primitive), format!("Primitive {}", index + 1));
                    assert_eq!(scene.parent(primitive), Some(entity));
                    assert_eq!(transform(scene, primitive), Transform::default());
                    assert_eq!(world(scene, primitive), world(scene, entity));
                    let mesh = scene
                        .component::<MeshComponent>(primitive)
                        .expect("each primitive entity has its own renderable MeshComponent");
                    assert!(mesh.source_mesh_path.is_none());
                    assert!(mesh.source_material_path.is_none());
                    assert_eq!(
                        assets.mesh_path(mesh.mesh).map(ToString::to_string),
                        Some(format!("models/test_assembly.glb#mesh0.{index}"))
                    );
                    assert_eq!(
                        assets.material_path(mesh.material).map(ToString::to_string),
                        Some(format!("models/test_assembly.glb#mat{index}"))
                    );
                    let data = assets.mesh(mesh.mesh).expect("the GLB mesh is loaded");
                    assert_eq!(data.positions().len(), 4);
                    assert_eq!(data.indices().len(), 6);
                    if index == 0 {
                        assert_eq!(data.bounds().min(), Vec3::new(-0.5, 0.0, 0.0));
                        assert_eq!(data.bounds().max(), Vec3::new(0.5, 1.0, 0.0));
                    }
                    let material = assets
                        .material(mesh.material)
                        .expect("the GLB material is loaded");
                    match index {
                        0 => assert_eq!(material.alpha_mode, AlphaMode::Opaque),
                        1 => assert!(matches!(material.alpha_mode, AlphaMode::Mask { .. })),
                        _ => assert_eq!(material.alpha_mode, AlphaMode::Blend),
                    }
                    (*mesh).clone()
                })
                .collect::<Vec<_>>()
        };
        let left_meshes = instance_primitives(
            *left,
            "Left",
            Transform {
                position: Vec3::new(-1.5, 0.0, 0.0),
                ..Transform::default()
            },
        );
        let right_meshes = instance_primitives(
            *right,
            "Right",
            Transform {
                position: Vec3::new(1.5, 0.0, 0.0),
                rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
                ..Transform::default()
            },
        );
        let mirror_meshes = instance_primitives(
            *mirror,
            "Mirror",
            Transform {
                position: Vec3::new(0.0, 0.0, -1.5),
                scale: Vec3::new(-1.0, 1.0, 1.0),
                ..Transform::default()
            },
        );
        assert!(world(scene, *mirror).determinant() < 0.0);
        assert_eq!(left_meshes, right_meshes);
        assert_eq!(left_meshes, mirror_meshes);
        left_meshes
    }

    #[test]
    fn imported_glb_round_trips_using_asset_paths_in_a_fresh_server()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::{fs, path::Path};

        use engine_assets::{AssetPath, MaterialData};

        use crate::{ComponentRegistry, DeserializeContext, SceneFile, SerializeContext};

        let staged = tempfile::tempdir()?;
        let address: AssetPath = "models/test_assembly.glb".parse()?;
        let relative = address.to_string();
        fs::create_dir(staged.path().join("models"))?;
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets")
                .join(&relative),
            staged.path().join(&relative),
        )?;

        let mut assets = AssetServer::with_root(staged.path())?;
        // Vary the original indices: neither a serialized handle nor a
        // coincidentally matching handle in the fresh server will suffice.
        assets.add_material(
            "materials/only-in-original.ron".parse()?,
            MaterialData::default(),
        )?;
        let blueprint = assets.load_gltf_scene(&address)?;
        let mut scene = Scene::new();
        scene.instantiate_blueprint(
            assets
                .gltf_scene(blueprint)
                .expect("loading the assembly registers its blueprint"),
        )?;
        scene.propagate_transforms();
        let before = verify_imported_assembly(&scene, &assets);

        let registry = ComponentRegistry::new();
        let ron = SceneFile::from_scene(&scene, &SerializeContext { assets: &assets }, &registry)?
            .to_ron()?;
        assert!(ron.contains("models/test_assembly.glb#mesh0.0"));
        assert!(ron.contains("models/test_assembly.glb#mat0"));

        let mut fresh = AssetServer::with_root(staged.path())?;
        assert!(
            fresh
                .mesh_handle(&"models/test_assembly.glb#mesh0.0".parse()?)
                .is_err()
        );
        let restored = SceneFile::from_ron(&ron)?
            .into_scene(&mut DeserializeContext::new(&mut fresh), &registry)?;
        let after = verify_imported_assembly(&restored, &fresh);
        assert_ne!(before[0].material, after[0].material);
        let saved_again =
            SceneFile::from_scene(&restored, &SerializeContext { assets: &fresh }, &registry)?
                .to_ron()?;
        assert_eq!(saved_again, ron);
        Ok(())
    }
}
