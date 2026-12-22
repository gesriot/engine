use std::{fs, time::Duration};

use anyhow::{Context, Result};
use engine_assets::{AssetServer, TerrainRect};
use engine_physics::PhysicsWorld;
use engine_scene::{
    ComponentRegistry, DeserializeContext, Scene, SceneFile, ScriptComponent, SerializeContext,
    Terrain, Transform, Uuid,
};
use glam::{Quat, Vec3};

use crate::Simulation;

#[path = "../../shared/terrain_fixtures/mod.rs"]
mod fixture;

#[test]
fn sphere_overlap_reports_the_ground_only_within_reach() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fixture::write_to(dir.path())?;
    let mut assets = AssetServer::with_root(dir.path())?;
    let path = fixture::PATH.parse()?;
    assets.load_terrain(&path)?;
    let mut scene = Scene::new();
    let terrain = scene.spawn()?;
    scene.set_terrain(terrain, Terrain { path })?;
    let mut world = PhysicsWorld::new();
    world.sync_in(&mut scene, &assets)?;
    for (x, z) in [(-1.6, -1.6), (0.25, 1.62), (1.51, -0.42)] {
        let ground = scene
            .terrain_at(&assets, x, z)
            .context("height inside terrain")?;
        // The nearest point lies along the normal, unless a rise is closer.
        let center = Vec3::new(x, ground.height, z) + ground.normal * 0.3;
        let found = world.overlap_sphere(center, 0.31, None);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].entity, terrain);
        assert!(found[0].distance <= 0.3 + 1e-4, "{found:?}");
        let above = center + Vec3::Y * 20.0;
        assert!(world.overlap_sphere(above, 0.31, None).is_empty());
    }
    Ok(())
}

#[test]
fn terrain_cpu_picking_height_and_rapier_agree_on_both_triangles() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fixture::write_to(dir.path())?;
    let mut assets = AssetServer::with_root(dir.path())?;
    let path = fixture::PATH.parse()?;
    assets.load_terrain(&path)?;
    let mut scene = Scene::new();
    let parent = scene.spawn()?;
    let terrain = scene.spawn()?;
    for (entity, position) in [(parent, Vec3::new(9., 7., -4.)), (terrain, Vec3::ONE)] {
        scene.set_transform(
            entity,
            Transform {
                position,
                ..Default::default()
            },
        )?;
    }
    scene.set_parent(terrain, Some(parent))?;
    scene.set_terrain(terrain, Terrain { path })?;
    let origin = scene
        .terrain_translation(terrain)
        .context("valid terrain pose")?;
    let mut world = PhysicsWorld::new();
    world.sync_in(&mut scene, &assets)?;
    for (x, z) in [
        (-1.6, -1.6),
        (-0.2, -0.3),
        (-0.4, -1.6),
        (0.25, 1.62),
        (1.51, -0.42),
        (1.95, 1.99),
        (-1.99, 0.08),
        (0.36, -0.35),
    ] {
        let start = Vec3::new(origin.x + x, 50.0, origin.z + z);
        let sample = scene
            .terrain_at(&assets, start.x, start.z)
            .context("height inside terrain")?;
        let pick = scene
            .raycast_terrain(&assets, start, -Vec3::Y, 100.0, |_| true)
            .context("editor ray hit")?;
        let hit = world
            .raycast(start, -Vec3::Y, 100.0)
            .context("Rapier ray hit")?;
        assert_eq!(hit.entity, terrain);
        assert_eq!(pick.entity, terrain);
        assert!(
            (sample.height - hit.position.y).abs() <= 1e-3,
            "{start:?}: {sample:?} vs {hit:?}"
        );
        assert!(
            (sample.height - pick.position.y).abs() <= 1e-3,
            "{start:?}: {sample:?} vs {pick:?}"
        );
        assert!(sample.normal.dot(hit.normal) > 0.999);
        assert_eq!(sample.layer, 1);
    }
    // A diagonal ray that enters from outside the terrain exercises cell traversal.
    let start = origin + Vec3::new(-8., 7., -0.7);
    let direction = Vec3::new(1.0, -0.75, 0.03);
    let a = world
        .raycast(start, direction, 100.)
        .context("angled Rapier hit")?;
    let b = scene
        .raycast_terrain(&assets, start, direction, 100., |_| true)
        .context("angled picker hit")?;
    assert!((a.distance - b.distance).abs() <= 1e-3, "{a:?} vs {b:?}");
    assert!(
        scene
            .raycast_terrain(&assets, start, direction, 100., |_| false)
            .is_none()
    );
    scene.despawn_recursive(parent)?;
    world.sync_in(&mut scene, &assets)?;
    assert_eq!(world.collider_count(), 0);
    assert!(world.raycast(start, direction, 100.).is_none());
    Ok(())
}

#[test]
fn overlapping_terrain_is_deterministic_and_snapshot_keeps_only_references() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fixture::write_to(dir.path())?;
    let mut assets = AssetServer::with_root(dir.path())?;
    let path = fixture::PATH.parse()?;
    assets.load_terrain(&path)?;
    let mut scene = Scene::new();
    for (id, y) in [(2, 20.), (1, 0.)] {
        let entity = scene.spawn_with_uuid(Uuid::from_u128(id))?;
        scene.set_transform(
            entity,
            Transform {
                position: Vec3::Y * y,
                ..Default::default()
            },
        )?;
        scene.set_terrain(entity, Terrain { path: path.clone() })?;
    }
    let registry = ComponentRegistry::new();
    let text = SceneFile::from_scene(&scene, &SerializeContext { assets: &assets }, &registry)?
        .to_ron()?;
    assert_eq!(text.matches(fixture::PATH).count(), 2);
    assert!(!text.contains("height.png"));
    assert!(!text.contains("splat.png"));
    let loaded = SceneFile::from_ron(&text)?
        .into_scene(&mut DeserializeContext::new(&mut assets), &registry)?;
    let sample = loaded
        .terrain_at(&assets, 0.0, 0.0)
        .context("terrain under point")?;
    assert!((sample.height - 8000. / 65535. * 10.).abs() < 1e-6);
    Ok(())
}

#[test]
fn invalid_terrain_transform_is_rejected_without_changing_scene() -> Result<()> {
    let mut scene = Scene::new();
    let parent = scene.spawn()?;
    let terrain = scene.spawn()?;
    let invalid = Transform {
        rotation: Quat::from_rotation_y(0.5),
        ..Default::default()
    };
    scene.set_transform(parent, invalid)?;
    scene.set_terrain(
        terrain,
        Terrain {
            path: fixture::PATH.parse()?,
        },
    )?;
    assert!(scene.set_parent(terrain, Some(parent)).is_err());
    assert!(scene.parent(terrain).is_none());
    scene.set_transform(parent, Transform::default())?;
    scene.set_parent(terrain, Some(parent))?;
    assert!(scene.set_transform(parent, invalid).is_err());
    assert!(
        scene
            .set_transform(
                terrain,
                Transform {
                    scale: Vec3::splat(2.0),
                    ..Default::default()
                }
            )
            .is_err()
    );
    assert_eq!(scene.terrain_translation(terrain), Some(Vec3::ZERO));
    Ok(())
}

#[test]
fn terrain_luau_queries_work_before_the_first_physics_step() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fixture::write_to(dir.path())?;
    fs::write(
        dir.path().join("probe.luau"),
        r#"
return {
    on_start = function(self)
        local y = Terrain.height_at(2, 4)
        local x, ny, z = Terrain.normal_at(2, 4)
        assert(math.abs(y - (3 + 8000 * 10 / 65535)) < 0.00001)
        assert(ny > 0 and math.abs(x*x + ny*ny + z*z - 1) < 0.00001)
        assert(Terrain.layer_at(2, 4) == 2)
        assert(Terrain.normal_at(15, 15) == nil)
        assert(Terrain.height_at(15, 15) == nil)
        assert(Terrain.layer_at(15, 15) == nil)
        self.entity:set_position(2, y, 4)
    end,
}
"#,
    )?;
    let mut assets = AssetServer::with_root(dir.path())?;
    let path = fixture::PATH.parse()?;
    assets.load_terrain(&path)?;
    let mut scene = Scene::new();
    let terrain = scene.spawn()?;
    scene.set_transform(
        terrain,
        Transform {
            position: Vec3::new(2., 3., 4.),
            ..Default::default()
        },
    )?;
    scene.set_terrain(terrain, Terrain { path })?;
    let script = scene.spawn()?;
    scene.set_script(script, ScriptComponent::new("probe.luau"))?;
    let id = scene.uuid(script).context("script UUID")?;
    let mut sim = Simulation::new(scene);
    sim.tick(Duration::ZERO, &assets)?;
    assert!(!sim.is_script_faulted(id));
    let position = sim
        .scene()
        .world_position_now(script)
        .context("updated script transform")?;
    assert!(
        position.abs_diff_eq(Vec3::new(2., 3. + 8000. / 65535. * 10., 4.), 1e-5),
        "{position:?}"
    );
    Ok(())
}

#[test]
fn collision_updates_only_on_height_commit_not_on_brush_dabs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fixture::write_to(dir.path())?;
    let mut assets = AssetServer::with_root(dir.path())?;
    let path = fixture::PATH.parse()?;
    assets.load_terrain(&path)?;
    let mut scene = Scene::new();
    let terrain = scene.spawn()?;
    scene.set_terrain(terrain, Terrain { path: path.clone() })?;
    let mut world = PhysicsWorld::new();
    let ray_origin = Vec3::new(0.1, 15.0, 0.1);
    let sample_height = |world: &PhysicsWorld| {
        world
            .raycast(ray_origin, -Vec3::Y, 20.0)
            .map(|hit| hit.position.y)
    };
    world.sync_in(&mut scene, &assets)?;
    let original = sample_height(&world).context("terrain is in the physics world")?;
    assets
        .terrain_mut(&path)
        .context("terrain is cached")?
        .heights[4] = 45_000;
    assets.invalidate_terrain(
        &path,
        TerrainRect {
            x: 1,
            z: 1,
            width: 1,
            depth: 1,
        },
        true,
        false,
    );
    world.sync_in(&mut scene, &assets)?;
    assert_eq!(sample_height(&world), Some(original));
    assets.invalidate_terrain_physics(&path);
    world.sync_in(&mut scene, &assets)?;
    let edited = sample_height(&world).context("terrain remains in the physics world")?;
    let expected = scene
        .terrain_at(&assets, ray_origin.x, ray_origin.z)
        .context("edited height")?
        .height;
    assert!((edited - expected).abs() <= 1e-3);
    assert!(edited > original + 4.0);
    assert_eq!(world.collider_count(), 1);
    Ok(())
}
