#[path = "support/skinned_arm.rs"]
mod skinned_arm;

use anyhow::{Context, Result};
use engine_assets::{
    AssetError, AssetPath, AssetServer, GltfModel, JointTransform, MAX_SKIN_JOINTS,
};
use glam::{Mat4, Quat, Vec3};
use serde_json::{Value, json};

use skinned_arm::skinned_arm_glb;

#[test]
fn arm_import_resolves_shared_skin_and_pose_through_an_intermediary() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("arm.glb"), skinned_arm_glb())?;
    let mut assets = AssetServer::with_root(dir.path())?;
    let path: AssetPath = "arm.glb".parse()?;
    let scene = assets.load_gltf_scene(&path)?;
    let handle = assets.load_gltf_model(&"arm.glb#scene0".parse()?)?;
    assert_eq!(assets.gltf_model_path(handle), Some(&path));
    let blueprint = assets.gltf_scene(scene).context("arm scene")?;
    let arm = &blueprint.roots[0];
    let binding = arm.skin.context("skin binding")?;
    assert_eq!(binding.model, handle);
    assert_eq!((binding.skin, binding.node), (0, 0));
    let mesh = arm.primitives[0].mesh;
    let geometry = assets.mesh(mesh).context("arm geometry")?;
    let vertices = assets
        .mesh_skin_vertices(mesh)
        .context("arm skin attributes")?;
    assert_eq!(geometry.positions().len(), 72, "flat normal expansion");
    assert_eq!(geometry.positions().len(), vertices.len());
    for (p, vertex) in geometry.positions().iter().zip(vertices) {
        assert_eq!(vertex.weights, [1.0, 0.0, 0.0, 0.0]);
        if p.x < 1.0 {
            assert_eq!(vertex.joints, [0; 4]);
        } else if p.x > 1.0 {
            assert_eq!(vertex.joints, [1, 0, 0, 0]);
        }
    }

    let model = assets.gltf_model(handle).context("arm model")?;
    let skin = &model.skins()[binding.skin];
    let elbow = &skin.joints()[skin.joint_index("Elbow").context("elbow joint")?];
    assert!(elbow.has_influences);
    assert!((elbow.radius - Vec3::new(1.0, 0.16, 0.12).length()).abs() < 1e-6);
    let bind = model
        .inverse_mesh_bind(binding.node)
        .context("mesh bind matrix")?;
    assert_eq!(bind, Mat4::IDENTITY);
    let (mut locals, mut globals) = scratch(model);
    for (clip, time, tip) in [
        ("idle", 0.0, Vec3::X * 2.0),
        ("bend", 0.0, Vec3::X * 2.0),
        (
            "bend",
            0.5,
            Vec3::new(
                1.0 + std::f32::consts::FRAC_1_SQRT_2,
                std::f32::consts::FRAC_1_SQRT_2,
                0.0,
            ),
        ),
        ("bend", 1.0, Vec3::new(1.0, 1.0, 0.0)),
    ] {
        model.sample_locals(
            Some(model.clip(clip).context("arm clip")?),
            time,
            &mut locals,
        );
        model.global_transforms(&locals, &mut globals);
        assert!(
            globals[elbow.node]
                .transform_point3(Vec3::ZERO)
                .abs_diff_eq(Vec3::X, 1e-6)
        );
        let palette_entry = bind * globals[elbow.node] * elbow.inverse_bind;
        assert!(
            palette_entry
                .transform_point3(Vec3::X * 2.0)
                .abs_diff_eq(tip, 1e-6)
        );
    }
    assert!(model.clip("missing").is_none());
    assets.clear_non_builtin();
    assert!(assets.gltf_model(handle).is_none());
    assert!(assets.mesh_skin_vertices(mesh).is_none());
    Ok(())
}

#[test]
fn mesh_reuse_keeps_per_node_skin_and_its_bind_anchor() -> Result<()> {
    let (mut json, bin) = source()?;
    json["nodes"][0]["translation"] = json!([6, -2, 3]);
    json["nodes"][0]["scale"] = json!([0.5, 2, 3]);
    json["nodes"].as_array_mut().context("nodes")?.extend([
        json!({"mesh": 0, "skin": 1, "name": "Second skin"}),
        json!({"mesh": 0, "name": "Rigid mesh"}),
    ]);
    json["scenes"][0]["nodes"] = json!([0, 2, 4, 5]);
    json["skins"]
        .as_array_mut()
        .context("skins")?
        .push(json!({"joints":[2,1]})); // Optional inverse-bind matrices default to identities.
    let dir = tempfile::tempdir()?;
    write_glb(dir.path(), json, bin)?;
    let mut assets = AssetServer::with_root(dir.path())?;
    let path: AssetPath = "arm.glb".parse()?;
    let scene = assets.load_gltf_scene(&path)?;
    let model = assets.load_gltf_model(&path)?;
    let model = assets.gltf_model(model).context("arm model")?;
    let blueprint = assets.gltf_scene(scene).context("arm scene")?;
    let first = &blueprint.roots[0];
    let second = &blueprint.roots[2];
    let rigid = &blueprint.roots[3];
    assert_eq!(first.primitives, second.primitives);
    assert_eq!(second.primitives, rigid.primitives);
    assert!(rigid.skin.is_none());
    assert_eq!(first.skin.context("first skin")?.skin, 0);
    assert_eq!(second.skin.context("second skin")?.skin, 1);
    let mesh_bind =
        Mat4::from_scale_rotation_translation(first.scale, first.rotation, first.translation);
    assert!(
        (mesh_bind * model.inverse_mesh_bind(0).context("bind")?).abs_diff_eq(Mat4::IDENTITY, 1e-6)
    );
    assert_eq!(model.skins()[1].joints()[1].inverse_bind, Mat4::IDENTITY);
    Ok(())
}

#[test]
fn step_linear_and_cubic_channels_resolve_accessor_interpolation() -> Result<()> {
    let (mut document, mut bin) = source()?;
    let times = floats(&mut document, &mut bin, "SCALAR", 1, &[0.0, 2.0])?;
    let positions = floats(
        &mut document,
        &mut bin,
        "VEC3",
        3,
        &[0.75, 0.0, 0.0, 2.75, 1.0, 0.0],
    )?;
    let scales = floats(
        &mut document,
        &mut bin,
        "VEC3",
        3,
        &[1.0, 1.0, 1.0, 3.0, 0.5, 2.0],
    )?;
    let cubic_positions = floats(
        &mut document,
        &mut bin,
        "VEC3",
        3,
        &[
            0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0,
            0.0,
        ],
    )?;
    let h = std::f32::consts::FRAC_1_SQRT_2;
    let cubic_rotations = floats(
        &mut document,
        &mut bin,
        "VEC4",
        4,
        &[
            0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
            0.0, h, h, 0.0, 0.0, 0.0, 0.0,
        ],
    )?;
    document["animations"].as_array_mut().context("animations")?.extend([
        json!({
            "name":"step", "samplers":[{"input":times,"output":positions,"interpolation":"STEP"}],
            "channels":[{"sampler":0,"target":{"node":1,"path":"translation"}}]
        }),
        json!({
            "name":"scale", "samplers":[{"input":times,"output":scales,"interpolation":"LINEAR"}],
            "channels":[{"sampler":0,"target":{"node":1,"path":"scale"}}]
        }),
        json!({
            "name":"cubic", "samplers":[
                {"input":times,"output":cubic_positions,"interpolation":"CUBICSPLINE"},
                {"input":times,"output":cubic_rotations,"interpolation":"CUBICSPLINE"}
            ],
            "channels":[
                {"sampler":0,"target":{"node":1,"path":"translation"}},
                {"sampler":1,"target":{"node":1,"path":"rotation"}}
            ]
        }),
    ]);
    let dir = tempfile::tempdir()?;
    write_glb(dir.path(), document, bin)?;
    let mut assets = AssetServer::with_root(dir.path())?;
    let handle = assets.load_gltf_model(&"arm.glb".parse()?)?;
    let model = assets.gltf_model(handle).context("interpolation model")?;
    let (mut locals, _) = scratch(model);

    let step = Some(model.clip("step").context("step clip")?);
    model.sample_locals(step, 1.999, &mut locals);
    assert_eq!(locals[1].translation, Vec3::X * 0.75);
    model.sample_locals(step, 2.0, &mut locals);
    assert_eq!(locals[1].translation, Vec3::new(2.75, 1.0, 0.0));

    model.sample_locals(
        Some(model.clip("scale").context("scale clip")?),
        1.0,
        &mut locals,
    );
    assert_eq!(locals[1].scale, Vec3::new(2.0, 0.75, 1.5));

    let cubic = model.clip("cubic").context("cubic clip")?;
    assert_eq!(cubic.duration(), 2.0);
    model.sample_locals(Some(cubic), 1.0, &mut locals);
    // 2 seconds * outgoing derivative 2 * h10(0.5) adds 0.5 to
    // the linear midpoint; quaternion spline preserves unit rotation.
    assert!(locals[1].translation.abs_diff_eq(Vec3::X * 1.5, 1e-6));
    assert!(
        locals[1]
            .rotation
            .abs_diff_eq(Quat::from_rotation_z(std::f32::consts::FRAC_PI_4), 1e-6)
    );
    assert!((locals[1].rotation.length_squared() - 1.0).abs() < 1e-6);
    Ok(())
}

#[test]
fn limit_and_out_of_range_joint_are_rejected_before_registration() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut document, bin) = source()?;
    let nodes = document["nodes"].as_array_mut().context("nodes")?;
    let base = nodes.len();
    nodes.extend(std::iter::repeat_n(json!({}), MAX_SKIN_JOINTS + 1));
    document["skins"][0]["joints"] = json!((base..base + MAX_SKIN_JOINTS + 1).collect::<Vec<_>>());
    write_glb(dir.path(), document, bin)?;
    let mut assets = AssetServer::with_root(dir.path())?;
    let path: AssetPath = "arm.glb".parse()?;
    assert!(matches!(
        assets.load_gltf_model(&path),
        Err(AssetError::GltfSkinJointCount { skin: 0, count, limit })
            if count == MAX_SKIN_JOINTS + 1 && limit == MAX_SKIN_JOINTS
    ));

    let (document, mut bin) = source()?;
    let offset = view_offset(&document, 2)?;
    bin[offset] = 2; // The first vertex has nonzero weight and skin has 2 joints.
    write_glb(dir.path(), document, bin)?;
    assert!(matches!(
        assets.load_gltf_model(&path),
        Err(AssetError::GltfData(message)) if message.contains("outside skin")
    ));
    assert!(assets.mesh_handle(&"arm.glb#mesh0.0".parse()?).is_err());
    Ok(())
}

#[test]
fn primary_weights_are_normalized_and_secondary_influences_ignored() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut document, mut bin) = source()?;
    let offset = view_offset(&document, 3)?;
    bin[offset..offset + 4].copy_from_slice(&[50, 150, 0, 0]);
    let offset = view_offset(&document, 2)?;
    bin[offset..offset + 4].copy_from_slice(&[0, 1, 0, 0]);
    document["meshes"][0]["primitives"][0]["attributes"]["JOINTS_1"] = json!(2);
    document["meshes"][0]["primitives"][0]["attributes"]["WEIGHTS_1"] = json!(3);
    write_glb(dir.path(), document, bin)?;

    let mut assets = AssetServer::with_root(dir.path())?;
    let mesh = assets.load_mesh(&"arm.glb#mesh0.0".parse()?)?;
    let vertices = assets.mesh_skin_vertices(mesh).context("skin vertices")?;
    assert!(vertices.iter().any(|vertex| {
        vertex.joints == [0, 1, 0, 0]
            && (vertex.weights[0] - 0.25).abs() < 1e-6
            && (vertex.weights[1] - 0.75).abs() < 1e-6
    }));
    Ok(())
}

fn scratch(model: &GltfModel) -> (Vec<JointTransform>, Vec<Mat4>) {
    (
        vec![JointTransform::default(); model.nodes().len()],
        vec![Mat4::IDENTITY; model.nodes().len()],
    )
}

fn source() -> Result<(Value, Vec<u8>)> {
    let bytes = skinned_arm_glb();
    let glb = gltf::binary::Glb::from_slice(&bytes)?;
    Ok((
        serde_json::from_slice(&glb.json)?,
        glb.bin.context("fixture BIN chunk")?.into_owned(),
    ))
}

fn write_glb(dir: &std::path::Path, mut document: Value, bin: Vec<u8>) -> Result<()> {
    document["buffers"][0]["byteLength"] = json!(bin.len());
    gltf::binary::Glb {
        header: gltf::binary::Header {
            magic: *b"glTF",
            version: 2,
            length: 0,
        },
        json: serde_json::to_vec(&document)?.into(),
        bin: Some(bin.into()),
    }
    .to_writer(std::fs::File::create(dir.join("arm.glb"))?)?;
    Ok(())
}

fn view_offset(document: &Value, idx: usize) -> Result<usize> {
    Ok(usize::try_from(
        document["bufferViews"][idx]["byteOffset"]
            .as_u64()
            .context("view offset")?,
    )?)
}

fn floats(
    document: &mut Value,
    bin: &mut Vec<u8>,
    ty: &str,
    width: usize,
    values: &[f32],
) -> Result<usize> {
    let views = document["bufferViews"]
        .as_array_mut()
        .context("buffer views")?;
    let view = views.len();
    views.push(json!({"buffer":0, "byteOffset":bin.len(), "byteLength":values.len()*4}));
    bin.extend(values.iter().flat_map(|f| f.to_le_bytes()));
    let accessors = document["accessors"].as_array_mut().context("accessors")?;
    let accessor = accessors.len();
    accessors.push(
        json!({"bufferView":view, "componentType":5126, "count":values.len()/width, "type":ty}),
    );
    Ok(accessor)
}
