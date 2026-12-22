use std::fs;

use anyhow::{Context, Result};
use engine_assets::{AssetPath, AssetServer};
use engine_scene::{
    AnimationPreview, Animator, BoneAttachment, ComponentRegistry, DeserializeContext, Entity,
    GlobalTransform, MeshComponent, RenderGlobalTransform, Scene, SceneError, SceneFile,
    SerializeContext, Transform,
};
use glam::{Mat4, Quat, Vec3};

#[path = "../../engine_assets/tests/support/skinned_arm.rs"]
mod skinned_arm;

fn fixture() -> Result<(tempfile::TempDir, AssetServer, Scene, Entity)> {
    let root = tempfile::tempdir()?;
    let address: AssetPath = "arm.glb".parse()?;
    fs::write(
        root.path().join(address.to_string()),
        skinned_arm::skinned_arm_glb(),
    )?;
    let mut assets = AssetServer::with_root(root.path())?;
    let asset = assets.load_gltf_scene(&address)?;
    let mut scene = Scene::new();
    scene.instantiate_blueprint(assets.gltf_scene(asset).context("loaded GLB scene")?)?;
    let arm = scene
        .entity_by_uuid(scene.find_by_name("Arm").context("arm tag")?)
        .context("arm entity")?;
    Ok((root, assets, scene, arm))
}

fn palette(scene: &Scene, entity: Entity) -> Result<[Mat4; 2]> {
    scene
        .render_skin_pose(entity)
        .context("skinning pose")?
        .palette()
        .try_into()
        .context("two-joint palette")
}

#[test]
fn arm_palette_blends_and_conservatively_bounds_the_deformed_vertices() -> Result<()> {
    let (_root, assets, mut scene, arm) = fixture()?;
    scene.update_animation_poses(&assets, 0.0, true);
    assert_eq!(palette(&scene, arm)?, [Mat4::IDENTITY; 2]);
    scene.play_animation(arm, "bend", 0.0, None, Some(false))?;
    scene.update_animation_poses(&assets, 1.0, true);
    let bent = palette(&scene, arm)?;
    assert!(
        bent[1]
            .transform_point3(Vec3::X * 2.0)
            .abs_diff_eq(Vec3::new(1.0, 1.0, 0.0), 1e-5)
    );

    let pose = scene.render_skin_pose(arm).context("animated pose")?;
    let bounds = pose.local_bounds().context("animated bounds")?;
    let mesh = scene
        .component::<MeshComponent>(arm)
        .context("weighted mesh")?
        .mesh;
    let geometry = assets.mesh(mesh).context("mesh geometry")?;
    assert!(bounds.max().y > geometry.bounds().max().y + 0.8);
    for (&position, skin) in geometry.positions().iter().zip(
        assets
            .mesh_skin_vertices(mesh)
            .context("weighted vertices")?,
    ) {
        let mut deformed = Vec3::ZERO;
        for (&joint, &weight) in skin.joints.iter().zip(&skin.weights) {
            deformed += weight * bent[usize::from(joint)].transform_point3(position);
        }
        assert!(deformed.cmpge(bounds.min() - Vec3::splat(1e-5)).all());
        assert!(deformed.cmple(bounds.max() + Vec3::splat(1e-5)).all());
    }
    drop(pose);

    scene.play_animation(arm, "idle", 0.5, None, None)?;
    scene.update_animation_poses(&assets, 0.0, true);
    assert!(palette(&scene, arm)?[1].abs_diff_eq(bent[1], 1e-6));
    scene.update_animation_poses(&assets, 0.25, true);
    let halfway = palette(&scene, arm)?[1];
    let expected = Mat4::from_translation(Vec3::X)
        * Mat4::from_quat(Quat::from_rotation_z(std::f32::consts::FRAC_PI_4))
        * Mat4::from_translation(-Vec3::X);
    assert!(halfway.abs_diff_eq(expected, 1e-5));
    scene.play_animation(arm, "bend", 0.5, None, Some(false))?;
    scene.update_animation_poses(&assets, 0.0, true);
    assert!(palette(&scene, arm)?[1].abs_diff_eq(halfway, 1e-5));
    assert!(matches!(
        scene.play_animation(arm, "not-a-clip", 0.0, None, None),
        Err(SceneError::UnknownAnimationClip { name, available }) if name == "not-a-clip" && available == "idle, bend"
    ));
    Ok(())
}

#[test]
fn bone_attachment_uses_frame_pose_and_detach_restores_normal_pose() -> Result<()> {
    let (_root, assets, mut scene, arm) = fixture()?;
    let held = scene.spawn()?;
    let child = scene.spawn()?;
    let normal_parent = scene.spawn()?;
    scene.set_parent(held, Some(normal_parent))?;
    scene.set_parent(child, Some(held))?;
    scene.set_transform(
        held,
        Transform {
            position: Vec3::Z,
            ..Transform::default()
        },
    )?;
    scene.set_transform(
        child,
        Transform {
            position: Vec3::X,
            ..Transform::default()
        },
    )?;
    scene.set_transform(
        arm,
        Transform {
            position: 3.0 * Vec3::X,
            ..Transform::default()
        },
    )?;
    let arm_id = scene.uuid(arm).context("arm UUID")?;
    scene.set_bone_attachment(
        held,
        BoneAttachment {
            owner: arm_id,
            bone: "Elbow".into(),
            offset: Transform {
                position: Vec3::X,
                ..Transform::default()
            },
        },
    )?;
    scene.propagate_transforms();
    scene.update_animation_poses(&assets, 0.0, true);
    scene.play_animation(arm, "bend", 0.0, None, Some(false))?;
    scene.update_animation_poses(&assets, 1.0, true);
    scene.apply_bone_attachments();
    let render_position = |scene: &Scene, entity| -> Result<_> {
        Ok(scene
            .component::<RenderGlobalTransform>(entity)
            .context("render pose")?
            .0
            .w_axis
            .truncate())
    };
    assert!(render_position(&scene, held)?.abs_diff_eq(Vec3::new(4.0, 1.0, 0.0), 1e-5));
    assert!(render_position(&scene, child)?.abs_diff_eq(Vec3::new(4.0, 2.0, 0.0), 1e-5));
    assert_eq!(
        scene
            .component::<GlobalTransform>(held)
            .context("unchanged authoritative pose")?
            .0
            .w_axis
            .truncate(),
        Vec3::Z
    );
    scene.apply_bone_attachments(); // Late-update reapplication is idempotent.
    assert!(render_position(&scene, child)?.abs_diff_eq(Vec3::new(4.0, 2.0, 0.0), 1e-5));
    // A changed normal ancestor pose in LateUpdate still applies when the
    // item is later detached, rather than resurrecting the old render pose.
    let moved = 20.0 * Vec3::X;
    scene.set_transform(
        normal_parent,
        Transform {
            position: moved,
            ..Transform::default()
        },
    )?;
    scene.propagate_edits_after_interpolation(&[normal_parent]);
    scene.apply_bone_attachments();
    assert!(render_position(&scene, held)?.abs_diff_eq(Vec3::new(4.0, 1.0, 0.0), 1e-5));
    scene.detach_from_bone(held)?;
    scene.apply_bone_attachments();
    assert_eq!(render_position(&scene, held)?, moved + Vec3::Z);
    assert_eq!(render_position(&scene, child)?, moved + Vec3::X + Vec3::Z);
    Ok(())
}

#[test]
fn animator_round_trip_does_not_store_playback_and_edit_preview_has_its_own_clock() -> Result<()> {
    let (root, assets, mut scene, arm) = fixture()?;
    let mut animator = {
        let component = scene
            .component::<Animator>(arm)
            .context("imported skinned node has animator")?;
        (*component).clone()
    };
    animator.clip = "bend".into();
    animator.start_time = 0.375;
    animator.looping = false;
    scene.set_animator(arm, animator)?;
    scene.update_animation_poses(&assets, 0.2, false);
    assert_eq!(
        scene
            .animation(arm)
            .context("Edit displays first frame")?
            .time,
        0.0
    );
    scene.set_animation_preview(arm, AnimationPreview::Playing)?;
    scene.update_animation_poses(&assets, 0.25, false);
    assert_eq!(
        scene.animation(arm).context("Edit preview advances")?.time,
        0.25
    );
    scene.update_animation_poses(&assets, 0.0, true);
    assert_eq!(
        scene
            .animation(arm)
            .context("Play uses authored phase")?
            .time,
        0.375
    );
    let authored_palette = palette(&scene, arm)?;
    scene.update_animation_poses(&assets, 0.5, true);
    assert_eq!(scene.animation(arm).context("Play advances")?.time, 0.875);
    let registry = ComponentRegistry::new();
    let stored = SceneFile::from_scene(&scene, &SerializeContext { assets: &assets }, &registry)?
        .to_ron()?;
    let mut fresh_assets = AssetServer::with_root(root.path())?;
    let mut restored = SceneFile::from_ron(&stored)?
        .into_scene(&mut DeserializeContext::new(&mut fresh_assets), &registry)?;
    let arm = restored
        .entity_by_uuid(scene.uuid(arm).context("original UUID")?)
        .context("restored UUID")?;
    assert!(restored.animation(arm).is_none());
    let authored = restored
        .component::<Animator>(arm)
        .context("restored animator")?;
    assert_eq!(authored.clip, "bend");
    assert_eq!(authored.start_time, 0.375);
    drop(authored);
    restored.update_animation_poses(&fresh_assets, 0.0, true);
    assert_eq!(
        restored
            .animation(arm)
            .context("slot restore starts at the authored phase")?
            .time,
        0.375
    );
    assert_eq!(palette(&restored, arm)?, authored_palette);
    Ok(())
}
