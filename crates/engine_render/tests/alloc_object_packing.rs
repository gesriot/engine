//! Isolated allocator coverage for the renderer's CPU frame packing.

use std::{hint::black_box, num::NonZeroU32};

use engine_assets::{AlphaMode, AssetServer, MaterialData};
use engine_render::{PackingCandidate, PackingFixture, PackingSample, PackingSortFixture};
use glam::{Mat4, Quat, Vec3};

#[path = "support/allocation_scope.rs"]
mod allocation_scope;
use allocation_scope::measure;

#[cfg(target_os = "macos")]
#[path = "support/rayon_wait.rs"]
mod rayon_wait;

fn slot_for(fixture: &PackingFixture, indices: &[u32], model: Mat4) -> Option<u32> {
    indices
        .iter()
        .copied()
        .find(|&slot| fixture.model_at(slot) == Some(model))
}

fn assert_frame(fixture: &PackingFixture, sample: &PackingSample, models: &[Mat4; 9]) {
    // Two candidates are shared by camera and shadow. Two distinct camera
    // objects share the same raw mesh/material pair but not a geometry slot.
    assert_eq!(sample.objects, 6);
    assert_eq!(sample.camera_instances, 5);
    assert_eq!(sample.shadow_instances, 3);
    assert_eq!(sample.prepare_calls, 3); // invisible, singular and shadow-only Blend add no preparations
    assert_eq!(sample.object_bytes, 6 * 96);
    assert_eq!(sample.instance_bytes, size_of::<[u32; 8]>());
    let camera = fixture.camera_ids();
    let shadow = fixture.shadow_ids();
    assert_eq!(camera.len(), 5);
    assert_eq!(shadow.len(), 3);
    for shared in [0, 4] {
        let camera_slot =
            slot_for(fixture, camera, models[shared]).expect("shared model has a camera index");
        let shadow_slot =
            slot_for(fixture, shadow, models[shared]).expect("shared model has a shadow index");
        assert_eq!(camera_slot, shadow_slot);
    }
    let camera_only = slot_for(fixture, camera, models[1]).expect("camera-only model is packed");
    assert_ne!(Some(camera_only), slot_for(fixture, camera, models[0]));
    assert_eq!(slot_for(fixture, shadow, models[1]), None);

    assert!(slot_for(fixture, shadow, models[2]).is_some());
    assert_eq!(slot_for(fixture, camera, models[2]), None);
    // Transparent entries retain far-to-near order and must not cast shadows.
    assert_eq!(fixture.model_at(camera[camera.len() - 2]), Some(models[5]));
    assert_eq!(fixture.model_at(camera[camera.len() - 1]), Some(models[6]));
    assert_eq!(slot_for(fixture, shadow, models[5]), None);
    assert_eq!(slot_for(fixture, shadow, models[6]), None);
    for unrendered in [3, 7, 8] {
        assert_eq!(slot_for(fixture, camera, models[unrendered]), None);
        assert_eq!(slot_for(fixture, shadow, models[unrendered]), None);
    }
}

#[test]
fn warmed_packing_shares_camera_and_shadow_objects_without_allocations() -> anyhow::Result<()> {
    let (_, (calls, bytes)) = measure(|| drop(black_box(Box::new(black_box(19_u64)))));
    assert!(calls >= 1 && bytes >= 8, "positive allocation control");

    let mut assets = AssetServer::new()?;
    let cube = assets.mesh_handle(&"builtin://cube".parse()?)?;
    let plane = assets.mesh_handle(&"builtin://plane".parse()?)?;
    let sphere = assets.mesh_handle(&"builtin://sphere".parse()?)?;
    let opaque = assets.material_handle(&"builtin://default_material".parse()?)?;
    let mask = assets.add_material(
        "metrics/mask.ron".parse()?,
        MaterialData {
            alpha_mode: AlphaMode::Mask { cutoff: 0.5 },
            ..MaterialData::default()
        },
    )?;
    let blend = assets.add_material(
        "metrics/blend.ron".parse()?,
        MaterialData {
            alpha_mode: AlphaMode::Blend,
            ..MaterialData::default()
        },
    )?;
    let mut models = std::array::from_fn(|index| {
        Mat4::from_translation(Vec3::new(1.0, 2.0, -(index as f32 + 1.0)))
    });
    models[1] = Mat4::from_scale_rotation_translation(
        Vec3::new(-1.0, 1.0, 1.0),
        Quat::IDENTITY,
        Vec3::new(1.0, 2.0, -2.0),
    );
    models.swap(5, 6); // index 5 is farther from the eye than index 6.
    models[8] = Mat4::from_scale(Vec3::new(0.0, 1.0, 1.0));
    let forward = [
        (cube, opaque, true, true),
        (cube, opaque, true, false),
        (cube, opaque, false, true),
        (sphere, opaque, false, false),
        (plane, mask, true, true),
        (cube, blend, true, true),
        (cube, blend, true, false),
        (sphere, blend, false, true),
        (sphere, mask, true, true),
    ]
    .into_iter()
    .zip(models)
    .map(
        |((mesh, material, camera_visible, shadow_visible), model)| PackingCandidate {
            mesh,
            material,
            model,
            camera_visible,
            shadow_visible,
        },
    )
    .collect::<Vec<_>>();
    let mut backward = forward.clone();
    backward.reverse();
    let mut fixture = PackingFixture::default();
    let inputs = [&forward, &backward];
    for candidates in inputs {
        let sample = fixture.frame(&assets, candidates, Vec3::ZERO)?;
        assert_frame(&fixture, &sample, &models);
    }
    const FRAMES: usize = 24;
    for frame in 0..FRAMES {
        let candidates = inputs[frame % inputs.len()];
        let (sample, allocations) =
            measure(|| black_box(fixture.frame(&assets, candidates, Vec3::ZERO)));
        assert_eq!(
            allocations,
            (0, 0),
            "packing allocated in warm frame {frame}"
        );
        assert_frame(&fixture, &sample?, &models);
    }
    eprintln!("{FRAMES} warmed packing frames: 0 allocations/reallocations, 0 bytes");
    Ok(())
}

#[test]
fn warmed_counting_groups_for_fifty_thousand_draws_do_not_allocate() -> anyhow::Result<()> {
    let assets = AssetServer::new()?;
    let material = assets.material_handle(&"builtin://default_material".parse()?)?;
    let mut fixture = PackingSortFixture::new(
        assets.missing_mesh(),
        [assets.missing_material(), material],
        50_000,
        NonZeroU32::MIN,
    );
    assert!(fixture.check_same_groups());
    for frame in 0..16 {
        let (_, allocations) = measure(|| {
            fixture.sort_counting();
            black_box(&fixture);
        });
        assert_eq!(
            allocations,
            (0, 0),
            "counting sort allocated in frame {frame}"
        );
    }
    Ok(())
}

#[test]
fn staged_rows_and_indices_match_legacy_bytes_for_mixed_and_empty_frames() -> anyhow::Result<()> {
    engine_render::initialize_culling_workers()?;
    let mut assets = AssetServer::new()?;
    let cube = assets.mesh_handle(&"builtin://cube".parse()?)?;
    let plane = assets.mesh_handle(&"builtin://plane".parse()?)?;
    let sphere = assets.mesh_handle(&"builtin://sphere".parse()?)?;
    let opaque = assets.material_handle(&"builtin://default_material".parse()?)?;
    let mask = assets.add_material(
        "metrics/stage_mask.ron".parse()?,
        MaterialData {
            alpha_mode: AlphaMode::Mask { cutoff: 0.5 },
            ..Default::default()
        },
    )?;
    let blend = assets.add_material(
        "metrics/stage_blend.ron".parse()?,
        MaterialData {
            alpha_mode: AlphaMode::Blend,
            ..Default::default()
        },
    )?;
    const COUNT: usize = 1800;
    let mut input: Vec<_> = (0..COUNT)
        .map(|i| {
            let scale = match i % 41 {
                0 => Vec3::new(0.0, 1.0, 1.0), // singular; must not claim a row
                1 => Vec3::new(-1.0, 1.0, 1.0),
                2 => Vec3::new(1.0e-21, 1.0, 1.0), // finite inverse on the slow path
                3 => Vec3::new(f32::from_bits(1), 1.0, 1.0), // overflowing inverse
                _ => Vec3::new(1.0, 1.2, 1.3),
            };
            PackingCandidate {
                mesh: [cube, plane, sphere][(i / 3) % 3],
                material: [opaque, mask, blend][i % 3],
                model: Mat4::from_scale_rotation_translation(
                    scale,
                    Quat::from_rotation_y(i as f32 * 0.01),
                    Vec3::new(1.0, 2.0, -(i as f32 + 1.0)),
                ),
                camera_visible: i % 7 != 0,
                shadow_visible: i % 11 != 0,
            }
        })
        .collect();
    let mut unpacked = [
        vec![0xCD; COUNT * 96],
        vec![0xCD; COUNT * 4],
        vec![0xCD; COUNT * 4],
    ];
    let mut legacy = PackingFixture::default();
    let mut direct = PackingFixture::staged();

    for _ in 0..2 {
        let before = legacy.frame(&assets, &input, Vec3::ZERO)?;
        assert!(before.objects > 512, "the fixture crosses the Rayon cutoff");
        let after = direct.stage_frame_into(
            &assets,
            &input,
            unpacked.each_mut().map(Vec::as_mut_slice),
            true,
        )?;
        assert_eq!(before, after);
        for (fresh, old) in unpacked.iter().zip([
            legacy.object_bytes(),
            bytemuck::cast_slice(legacy.camera_ids()),
            bytemuck::cast_slice(legacy.shadow_ids()),
        ]) {
            assert_eq!(&fresh[..old.len()], old);
            assert!(fresh[old.len()..].iter().all(|&value| value == 0xCD));
        }
        input.reverse();
        for output in &mut unpacked {
            output.fill(0xCD);
        }
    }

    let empty = direct.stage_frame_into(&assets, &[], [&mut [], &mut [], &mut []], true)?;
    assert_eq!(empty, PackingSample::default());
    Ok(())
}

#[test]
fn warmed_skin_palettes_share_color_and_shadow_storage_without_allocations() -> anyhow::Result<()> {
    // Reuse the production topology: caller registered as worker zero.
    // Count allocations made by the workers too, not unrelated libtest threads.
    // The test below uses a scoped pool so it cannot collide with the global
    // Rayon pool initialized by the direct/Vec byte-parity test.
    const THREADS: usize = 4;
    #[cfg(target_os = "macos")]
    let waiting = rayon_wait::WorkerWaits::new(THREADS);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(THREADS)
        .use_current_thread()
        .start_handler({
            #[cfg(target_os = "macos")]
            let waiting = waiting.clone();
            move |index| {
                allocation_scope::register_rayon_worker(index);
                #[cfg(target_os = "macos")]
                waiting.started(index);
            }
        })
        .build()?;
    // The pinned Rust version lazily boxes pthread Condvars on macOS, but its
    // Linux and Windows Condvars do not allocate. The empty-pool rendezvous
    // warms Rayon's actual waits; exercising frames alone can miss a worker.
    #[cfg(target_os = "macos")]
    waiting.warm(&pool)?;

    // A broadcast reaches every lane including worker 0. Rendering warm-up
    // alone may let the caller do all the work without ever attempting a steal.
    pool.broadcast(|_| allocation_scope::warm_worker_epoch());

    pool.install(|| -> anyhow::Result<()> {
        const COUNT: usize = 1_024;
        const JOINTS: usize = 48;
        let assets = AssetServer::new()?;
        let mesh = assets.mesh_handle(&"builtin://cube".parse()?)?;
        let material = assets.material_handle(&"builtin://default_material".parse()?)?;
        let candidates: Vec<_> = (0..COUNT)
            .map(|index| PackingCandidate {
                mesh,
                material,
                model: Mat4::from_translation(Vec3::X * index as f32),
                camera_visible: index % 4 != 0,
                shadow_visible: index % 4 != 1,
            })
            .collect();
        let palettes: Vec<[Mat4; JOINTS]> = (0..COUNT)
            .map(|index| {
                std::array::from_fn(|joint| {
                    Mat4::from_rotation_z((index * JOINTS + joint) as f32 * 0.001)
                })
            })
            .collect();
        let poses: Vec<&[Mat4]> = palettes
            .iter()
            .enumerate()
            .map(|(index, matrices)| if index % 5 == 0 { &[][..] } else { matrices })
            .collect();
        let mut staged = PackingFixture::staged();
        let mut buffered = PackingFixture::default();
        let mut staging = [vec![0; COUNT * 96], vec![0; COUNT * 4], vec![0; COUNT * 4]];
        let expected = buffered.frame_with_palettes(&assets, &candidates, Vec3::ZERO, &poses)?;
        // Blend is absent: every instance is visible in at least one pass.
        assert_eq!(
            buffered.joints().len(),
            (COUNT - COUNT.div_ceil(5)) * JOINTS
        );
        assert_eq!((expected.camera_batches, expected.shadow_batches), (1, 1));
        for _ in 0..8 {
            staged.stage_frame_with_palettes_into(
                &assets,
                &candidates,
                &poses,
                staging.each_mut().map(Vec::as_mut_slice),
                true,
            )?;
        }
        // Scope measures this caller and the other pool workers while the real
        // planner copies joints and fills the object and index staging bytes.
        for frame in 0..64 {
            let scope = allocation_scope::Scope::new(true);
            let actual = staged.stage_frame_with_palettes_into(
                &assets,
                &candidates,
                &poses,
                staging.each_mut().map(Vec::as_mut_slice),
                true,
            );
            let counts = scope.counts();
            let (caller, worker) = scope.first_allocations();
            drop(scope);
            assert_eq!(
                counts,
                (0, 0),
                "warm skinned frame {frame}: first allocation bytes on caller (Rayon worker 0) \
                 {caller:?}; first allocation (Rayon worker index, bytes) {worker:?}"
            );
            assert_eq!(actual?, expected);
            assert_eq!(staged.joints(), buffered.joints());
            for (fresh, normal) in staging.iter().zip([
                buffered.object_bytes(),
                bytemuck::cast_slice(buffered.camera_ids()),
                bytemuck::cast_slice(buffered.shadow_ids()),
            ]) {
                assert_eq!(&fresh[..normal.len()], normal);
            }
        }
        Ok(())
    })?;
    Ok(())
}
