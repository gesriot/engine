use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_core::Frustum;
use engine_scene::{ComponentRegistry, DeserializeContext, LightKind, SceneFile};
use glam::{Mat4, Vec3};

#[path = "../examples/support/csm_fixture.rs"]
mod fixture;

const CHECKED_IN: &[u8] = include_bytes!("../../../assets/scenes/csm_test.ron");

fn assets_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets")
}

#[test]
fn shipped_csm_scene_matches_the_generated_ron_byte_for_byte() -> Result<()> {
    let generated = fixture::build(&assets_root())?.to_ron()?;
    assert!(
        generated.as_bytes() == CHECKED_IN,
        "regenerate using cargo run --locked -p engine_game --example write_csm_test"
    );
    Ok(())
}

#[test]
fn saved_scene_has_a_200_meter_plane_and_lit_props_in_every_cascade() -> Result<()> {
    let mut assets = AssetServer::with_root(assets_root())?;
    let scene = SceneFile::from_ron(std::str::from_utf8(CHECKED_IN)?)?.into_scene(
        &mut DeserializeContext::new(&mut assets),
        &ComponentRegistry::new(),
    )?;
    let mut scratch = Vec::new();
    let (camera, lens) = scene
        .first_render_camera(&mut scratch)
        .context("fixture camera is visible to the standalone runtime")?;
    let eye = camera.0.w_axis.truncate();
    let forward = camera.0.transform_vector3(Vec3::NEG_Z).normalize();
    assert_eq!(eye, fixture::CAMERA_POSITION);
    assert!(eye.z >= 97.0 && eye.z <= fixture::FIELD_METERS * 0.5 && eye.y > 0.0);
    assert!(forward.z < -0.99 && forward.y < 0.0 && lens.far > 320.0);
    let frustum = Frustum::from_view_projection(
        Mat4::perspective_rh(lens.vertical_fov, 16.0 / 9.0, lens.near, lens.far)
            * Mat4::look_to_rh(eye, forward, Vec3::Y),
    )
    .context("fixture camera has a finite perspective frustum")?;

    let mut directional_lights = 0;
    scene.visit_render_lights(&mut scratch, |pose, source| {
        if source.kind == LightKind::Directional {
            directional_lights += 1;
            let sun = pose.0.transform_vector3(Vec3::NEG_Z).normalize();
            assert!(
                (sun.y + 0.5).abs() < 1e-5,
                "sun must travel 30 degrees down"
            );
            assert!(
                sun.z > 0.0,
                "shadows should stretch in the direction of the camera"
            );
        }
    });
    assert_eq!(directional_lights, 1);
    assert!(!scene.has_scripts());

    let plane = assets.mesh_handle(&"builtin://plane".parse()?)?;
    let cube = assets.mesh_handle(&"builtin://cube".parse()?)?;
    let ground_material = assets.material_handle(&"models/demo_level.glb#mat3".parse()?)?;
    let mut floor = 0;
    let mut cascades = [0; 4];
    // Approximate default PSSM boundaries (near .1, shadow far 320, λ=.75).
    // This is a scene-composition check, not a duplicate of the CSM tests.
    let ends = [20.6, 44.3, 91.8];
    scene.visit_render_meshes(|pose, part| {
        let geometry = assets
            .mesh(part.mesh)
            .expect("fixture references a loaded mesh");
        let bounds = geometry
            .bounds()
            .transformed(pose.0)
            .expect("fixture meshes use finite affine transforms");
        assert!(
            frustum.intersects_aabb(bounds),
            "test mesh outside the camera view: {bounds:?}"
        );
        assert_ne!(part.material, assets.missing_material());
        assert!(
            !assets
                .material(part.material)
                .expect("fixture material exists")
                .unlit
        );
        if part.mesh == plane {
            floor += 1;
            let edge = fixture::FIELD_METERS * 0.5;
            assert_eq!(bounds.min(), Vec3::new(-edge, 0.0, -edge));
            assert_eq!(bounds.max(), Vec3::new(edge, 0.0, edge));
            assert_eq!(part.material, ground_material);
        } else {
            assert_eq!(part.mesh, cube);
            let depth = (bounds.center() - eye).dot(forward);
            let cascade = ends.partition_point(|&end| end < depth);
            cascades[cascade] += 1;
        }
    });
    assert_eq!(floor, 1);
    assert_eq!(
        cascades.iter().sum::<usize>(),
        fixture::ROW_DEPTHS.len() * fixture::PROPS_PER_ROW
    );
    assert!(
        cascades
            .iter()
            .all(|&props| props >= fixture::PROPS_PER_ROW)
    );
    Ok(())
}
