use std::{fs, path::Path};

use anyhow::Result;
use engine_assets::{
    AssetPath, AssetServer, TerrainData, TerrainError, TerrainFile, TerrainLayer, TerrainPaths,
    TerrainRect,
};
use glam::Vec3;

fn fixture(size: usize) -> Result<TerrainData> {
    Ok(TerrainData::blank(
        TerrainFile {
            version: 1,
            size,
            step: 0.5,
            min_height: -3.0,
            max_height: 9.0,
            layers: vec![
                TerrainLayer {
                    material: "builtin://default_material".parse()?,
                    tiling: 0.25,
                },
                TerrainLayer {
                    material: "builtin://default_material".parse()?,
                    tiling: 0.5,
                },
            ],
        },
        0.0,
    )?)
}

fn save(root: &Path, path: &AssetPath, data: &TerrainData) -> Result<()> {
    let paths = TerrainPaths::new(path)?;
    let bytes = data.encode()?;
    fs::create_dir_all(root.join("terrains"))?;
    fs::write(root.join(paths.manifest), bytes.manifest)?;
    fs::write(root.join(paths.height), bytes.height)?;
    fs::write(root.join(paths.splat), bytes.splat)?;
    Ok(())
}

#[test]
fn raw_16_bit_and_rgba8_round_trip_bit_for_bit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = "terrains/test.terrain.ron".parse()?;
    let mut terrain = fixture(3)?;
    for (i, sample) in terrain.heights.iter_mut().enumerate() {
        *sample = [
            0x100, 0x001, 0x101, 0xffff, 0, 0x321f, 0x8000, 0x1000, 0x00ff,
        ][i];
    }
    for (i, weight) in terrain.splat.iter_mut().enumerate() {
        *weight = [i as u8, 24 - i as u8, 10 + i as u8, 230 + i as u8];
    }
    save(dir.path(), &path, &terrain)?;
    let mut server = AssetServer::with_root(dir.path())?;
    server.load_terrain(&path)?;
    assert_eq!(server.terrain(&path), Some(&terrain));
    assert_eq!(terrain.encode()?, server.terrain(&path).unwrap().encode()?);
    Ok(())
}

#[test]
fn png_dimensions_and_encodings_are_not_converted_silently() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = "terrains/test.terrain.ron".parse()?;
    let mut server = AssetServer::with_root(dir.path())?;
    let paths = TerrainPaths::new(&path)?;
    let correct = fixture(3)?;
    let small = fixture(2)?;
    save(dir.path(), &path, &correct)?;
    fs::write(dir.path().join(&paths.height), small.encode()?.height)?;
    assert!(matches!(
        server.load_terrain(&path),
        Err(TerrainError::PngSize { size: 3, .. })
    ));
    save(dir.path(), &path, &correct)?;
    fs::write(dir.path().join(&paths.splat), small.encode()?.splat)?;
    assert!(matches!(
        server.load_terrain(&path),
        Err(TerrainError::PngSize { size: 3, .. })
    ));
    save(dir.path(), &path, &correct)?;
    fs::write(dir.path().join(&paths.height), correct.encode()?.splat)?;
    assert!(matches!(
        server.load_terrain(&path),
        Err(TerrainError::PngType { .. })
    ));
    fs::remove_file(dir.path().join(&paths.height))?;
    assert!(matches!(
        server.load_terrain(&path),
        Err(TerrainError::Io { .. })
    ));
    Ok(())
}

#[test]
fn manifest_rejects_bad_grid_layer_and_path() -> Result<()> {
    let mut data = fixture(3)?;
    for size in [0, 1, 4, 514, 8193] {
        data.info.size = size;
        assert!(matches!(data.validate(), Err(TerrainError::Size(n)) if n == size));
    }
    data.info.size = 3;
    data.info.step = f32::NAN;
    assert!(matches!(data.validate(), Err(TerrainError::Step(_))));
    data.info.step = 1.0;
    data.info.layers[0].tiling = -1.0;
    assert!(matches!(
        data.validate(),
        Err(TerrainError::Tiling { layer: 1, .. })
    ));
    assert!(TerrainPaths::new(&"foo.terrain.ron#mat0".parse()?).is_err());
    assert!(TerrainPaths::new(&"builtin://plane".parse()?).is_err());
    assert!(TerrainPaths::new(&"foo:alternate_data_stream.terrain.ron".parse()?).is_err());
    Ok(())
}

#[test]
fn missing_material_and_missing_declared_texture_fail_validation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = "terrains/test.terrain.ron".parse()?;
    let mut data = fixture(3)?;
    let mut server = AssetServer::with_root(dir.path())?;
    data.info.layers[1].material = "missing.gltf#mat0".parse()?;
    save(dir.path(), &path, &data)?;
    assert!(matches!(
        server.load_terrain(&path),
        Err(TerrainError::LayerMaterial { layer: 2, .. })
    ));
    fs::write(
        dir.path().join("broken.gltf"),
        r#"{
            "asset": { "version": "2.0" },
            "images": [{ "uri": "missing.png" }],
            "textures": [{ "source": 0 }],
            "materials": [{ "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } }]
        }"#,
    )?;
    data.info.layers[1].material = "broken.gltf#mat0".parse()?;
    save(dir.path(), &path, &data)?;
    assert!(matches!(
        server.load_terrain(&path),
        Err(TerrainError::LayerTexture { layer: 2, .. })
    ));
    Ok(())
}

#[cfg(unix)]
#[test]
fn terrain_sidecar_symlink_cannot_escape_assets() -> Result<()> {
    let root = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let path = "terrains/test.terrain.ron".parse()?;
    let data = fixture(3)?;
    save(root.path(), &path, &data)?;
    let height = root.path().join(TerrainPaths::new(&path)?.height);
    let external = outside.path().join("height.png");
    fs::rename(&height, &external)?;
    std::os::unix::fs::symlink(&external, &height)?;
    let mut server = AssetServer::with_root(root.path())?;
    assert!(matches!(
        server.load_terrain(&path),
        Err(TerrainError::OutsideRoot(_))
    ));
    Ok(())
}

#[test]
fn height_and_normal_follow_the_same_cell_diagonal_as_the_mesh() -> Result<()> {
    let mut data = fixture(3)?;
    data.heights.fill(0);
    data.heights[0] = 55000;
    data.heights[1] = 10000;
    data.heights[3] = 23000;
    data.heights[4] = 41000;
    let [a, b, c, d] = [
        data.vertex(0, 0),
        data.vertex(1, 0),
        data.vertex(0, 1),
        data.vertex(1, 1),
    ];
    for (u, v, expected, normal) in [
        (
            0.25,
            0.25,
            a.y * 0.5 + b.y * 0.25 + c.y * 0.25,
            (c - a).cross(b - a),
        ),
        (
            0.75,
            0.75,
            b.y * 0.25 + c.y * 0.25 + d.y * 0.5,
            (d - c).cross(b - c),
        ),
        (0.25, 0.75, b.y * 0.25 + c.y * 0.75, (c - a).cross(b - a)),
    ] {
        let x = a.x + data.info.step * u;
        let z = a.z + data.info.step * v;
        assert!((data.height_at(x, z).unwrap() - expected).abs() < 1e-6);
        assert!(
            data.normal_at(x, z)
                .unwrap()
                .abs_diff_eq(normal.normalize(), 1e-6)
        );
    }
    assert!(data.height_at(0.50001, 0.0).is_none());
    assert!(data.normal_at(f32::NAN, 0.0).is_none());
    assert_eq!(data.height_at(0.5, 0.5), Some(data.elevation(2, 2)));
    let mesh = data.chunk_mesh(data.chunks().next().unwrap())?;
    assert_eq!(&mesh.indices()[0..6], &[0, 3, 1, 3, 4, 1]);
    Ok(())
}

#[test]
fn chunks_contain_geometry_and_share_identical_normals_on_seams() -> Result<()> {
    let mut data = fixture(129)?;
    for (index, sample) in data.heights.iter_mut().enumerate() {
        *sample = ((index * 1237) & 0xffff) as u16;
    }
    let meshes = data
        .chunks()
        .map(|chunk| data.chunk_mesh(chunk))
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(meshes.len(), 4);
    for mesh in &meshes {
        let bounds = mesh.bounds();
        for (&point, (&normal, &tangent)) in mesh
            .positions()
            .iter()
            .zip(mesh.normals().iter().zip(mesh.tangents()))
        {
            assert!(bounds.min().cmple(point).all() && bounds.max().cmpge(point).all());
            assert!((normal.length() - 1.).abs() < 1e-6);
            assert!(normal.dot(tangent.truncate()).abs() < 1e-6);
        }
    }
    for row in 0..65 {
        let left = row * 65 + 64;
        let right = row * 65;
        assert_eq!(meshes[0].positions()[left], meshes[1].positions()[right]);
        assert_eq!(meshes[0].normals()[left], meshes[1].normals()[right]);
        assert_eq!(meshes[0].tangents()[left], meshes[1].tangents()[right]);
    }
    Ok(())
}

#[test]
fn layer_at_ignores_undeclared_layers_and_interpolates_weights() -> Result<()> {
    let mut data = fixture(2)?;
    data.splat = vec![
        [255, 0, 255, 0],
        [1, 254, 0, 0],
        [0, 0, 0, 255],
        [0, 255, 0, 0],
    ];
    assert_eq!(data.layer_at(-0.2, -0.2), Some(0));
    assert_eq!(data.layer_at(0.2, -0.2), Some(1));
    assert_eq!(data.layer_at(-0.25, 0.25), Some(0));
    assert_eq!(data.layer_at(-10.0, 0.0), None);
    Ok(())
}

#[test]
fn dirty_chunks_include_normal_neighbors_but_colliders_wait_for_commit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path: AssetPath = "terrains/live.terrain.ron".parse()?;
    let mut server = AssetServer::with_root(dir.path())?;
    server.insert_terrain(path.clone(), fixture(129)?)?;
    let original = server.terrain_chunk_revisions(&path).unwrap().to_vec();
    let collision = server.terrain_collision_revision(&path);
    let splat = server.terrain_splat_revision(&path).unwrap();
    let held_arc = server.terrain_arc(&path).unwrap().clone();
    let height = held_arc.elevation(11, 12);
    server.terrain_mut(&path).unwrap().heights[12 * 129 + 11] = 65535;
    let interior = TerrainRect {
        x: 11,
        z: 12,
        width: 1,
        depth: 1,
    };
    server.invalidate_terrain(&path, interior, true, false);
    let changed = server.terrain_chunk_revisions(&path).unwrap().to_vec();
    assert_ne!(changed[0], original[0]);
    assert_eq!(&changed[1..], &original[1..]);
    assert_eq!(collision, server.terrain_collision_revision(&path));
    assert_eq!(held_arc.elevation(11, 12), height);
    assert_ne!(server.terrain(&path).unwrap().elevation(11, 12), height);

    server.invalidate_terrain(&path, TerrainRect { x: 63, ..interior }, true, false);
    let seam = server.terrain_chunk_revisions(&path).unwrap().to_vec();
    assert_ne!(seam[0], changed[0]);
    assert_ne!(seam[1], changed[1]);
    assert_eq!(&seam[2..], &changed[2..]);

    server.invalidate_terrain(&path, interior, false, true);
    assert_eq!(server.terrain_splat_dirty(&path), Some((splat, interior)));
    assert_eq!(server.terrain_chunk_revisions(&path).unwrap(), &seam);
    assert_eq!(collision, server.terrain_collision_revision(&path));
    server.invalidate_terrain_physics(&path);
    assert_ne!(collision, server.terrain_collision_revision(&path));
    Ok(())
}

#[test]
fn disk_watcher_reloads_assets_and_keeps_good_data_after_invalid_edits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path: AssetPath = "terrains/live.terrain.ron".parse()?;
    let mut data = fixture(3)?;
    save(dir.path(), &path, &data)?;
    let mut server = AssetServer::with_root(dir.path())?;
    server.load_terrain(&path)?;
    let layout = server.terrain_layout_revision(&path);
    let collision = server.terrain_collision_revision(&path);
    let height = server.terrain(&path).unwrap().height_at(0.0, 0.0).unwrap();
    data.heights[4] = 65535;
    // The added comment changes the length independently of the OS timestamp resolution.
    save(dir.path(), &path, &data)?;
    let paths = TerrainPaths::new(&path)?;
    let manifest = dir.path().join(&paths.manifest);
    let mut text = fs::read_to_string(&manifest)?;
    text.push_str("// updated in another process\n");
    fs::write(&manifest, text)?;
    assert_eq!(server.poll_terrain_changes(), 1);
    assert_ne!(server.terrain_layout_revision(&path), layout);
    assert_ne!(server.terrain_collision_revision(&path), collision);
    assert_ne!(
        server.terrain(&path).unwrap().height_at(0.0, 0.0).unwrap(),
        height
    );

    fs::write(dir.path().join(&paths.splat), b"not a PNG")?;
    let layout = server.terrain_layout_revision(&path);
    assert!(server.reload_terrain(&path).is_err());
    assert_eq!(server.terrain(&path), Some(&data));
    assert_eq!(server.terrain_layout_revision(&path), layout);

    let another: AssetPath = "terrains/other.terrain.ron".parse()?;
    server.insert_terrain(another.clone(), fixture(2)?)?;
    save(dir.path(), &another, server.terrain(&another).unwrap())?;
    server.mark_terrain_saved(&another);
    let revision = server.terrain_layout_revision(&another);
    server.reload_terrain(&another)?;
    assert_eq!(server.terrain_layout_revision(&another), revision);
    Ok(())
}

#[test]
fn collision_normals_are_up_for_flat_terrain_on_both_triangles() -> Result<()> {
    let data = fixture(2)?;
    assert_eq!(data.normal_at(-0.1, -0.1), Some(Vec3::Y));
    assert_eq!(data.normal_at(0.1, 0.1), Some(Vec3::Y));
    Ok(())
}
