use std::{fs, path::Path};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_scene::{ComponentRegistry, DeserializeContext, Entity, SceneFile, Transform};
use engine_scripting::{ScriptContext, ScriptPhase, ScriptRuntime};
use glam::Quat;

#[test]
fn shipped_module_demo_changes_both_spin_speeds_without_resetting_angles() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let module_path = dir.path().join("data/spin.luau");
    fs::create_dir(dir.path().join("data"))?;
    fs::create_dir(dir.path().join("scripts"))?;
    fs::write(&module_path, include_str!("../../../assets/data/spin.luau"))?;
    fs::write(
        dir.path().join("scripts/spin_a.luau"),
        include_str!("../../../assets/scripts/spin_a.luau"),
    )?;
    fs::write(
        dir.path().join("scripts/spin_b.luau"),
        include_str!("../../../assets/scripts/spin_b.luau"),
    )?;
    let mut assets = AssetServer::with_root(dir.path())?;
    let scene_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/scenes/modules_demo.ron");
    let scene = SceneFile::read(&scene_path)?.into_scene(
        &mut DeserializeContext::new(&mut assets),
        &ComponentRegistry::new(),
    )?;
    assert!(scene.first_render_camera().is_some());
    let uuid_a = scene.find_by_name("Spin A").context("missing first cube")?;
    let uuid_b = scene
        .find_by_name("Spin B")
        .context("missing second cube")?;
    let a = scene.entity_by_uuid(uuid_a).context("missing first cube")?;
    let b = scene
        .entity_by_uuid(uuid_b)
        .context("missing second cube")?;
    let rotation = |context: &ScriptContext, entity: Entity| -> Result<Quat> {
        Ok(context
            .scene
            .component::<Transform>(entity)
            .context("cube is missing Transform")?
            .rotation)
    };
    let mut runtime = ScriptRuntime::new(dir.path())?;
    let mut context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
    let dt = 0.1;
    for _ in 0..6 {
        context = runtime.run_phase(context, ScriptPhase::Update(dt));
        context.flush_commands()?;
    }
    let initial_angle = 6.0 * dt;
    let offset = std::f32::consts::FRAC_PI_4;
    assert!(rotation(&context, a)?.abs_diff_eq(Quat::from_rotation_y(initial_angle), 1e-6));
    assert!(
        rotation(&context, b)?.abs_diff_eq(Quat::from_rotation_x(offset + initial_angle), 1e-6)
    );

    fs::write(&module_path, "return { speed = 0.25 }")?;
    // Request the same content check as the file watcher without waiting on
    // platform-dependent notification timing.
    runtime.request_reload(&"data/spin.luau".parse()?);
    context = runtime.run_phase(context, ScriptPhase::Begin);
    context = runtime.run_phase(context, ScriptPhase::Update(dt));
    context.flush_commands()?;
    let continued_angle = initial_angle + dt * 0.25;
    assert!(rotation(&context, a)?.abs_diff_eq(Quat::from_rotation_y(continued_angle), 1e-6));
    assert!(
        rotation(&context, b)?.abs_diff_eq(Quat::from_rotation_x(offset + continued_angle), 1e-6)
    );
    assert!(!runtime.is_faulted(uuid_a));
    assert!(!runtime.is_faulted(uuid_b));
    Ok(())
}
