use std::collections::BTreeSet;

use anyhow::{Context, Result};
use gltf::animation::util::ReadOutputs;

#[path = "support/glb.rs"]
mod glb;
#[path = "support/skinned_townsfolk.rs"]
mod skinned_townsfolk;

#[test]
fn shipped_townsfolk_matches_generator_and_covers_each_bone() -> Result<()> {
    let generated = skinned_townsfolk::skinned_townsfolk(false)?;
    assert_eq!(
        generated.as_slice(),
        include_bytes!("../../../assets/models/skinned_townsfolk.glb")
    );
    let model = gltf::Gltf::from_slice(&generated)?;
    let blob = model.blob.as_deref().context("missing GLB payload")?;
    let mesh_node = model.nodes().next().context("missing character node")?;
    let mesh = mesh_node
        .mesh()
        .context("character node must own the mesh")?;
    let skin = mesh_node
        .skin()
        .context("character node must own the skin")?;
    let bones: Vec<_> = skin.joints().collect();
    assert!(bones.len() >= 40);
    assert!(bones.iter().any(|bone| bone.name() == Some("right.hand")));
    assert_eq!(
        skin.reader(|_| Some(blob))
            .read_inverse_bind_matrices()
            .context("missing inverse bind matrices")?
            .len(),
        bones.len()
    );

    assert_eq!(mesh.primitives().len(), 1);
    let primitive = mesh.primitives().next().context("missing mesh primitive")?;
    let reader = primitive.reader(|_| Some(blob));
    let index_count = reader
        .read_indices()
        .context("missing indices")?
        .into_u32()
        .len();
    assert_eq!(index_count % 3, 0);
    assert!((5_000..=8_000).contains(&(index_count / 3)));
    let joint_ids = reader.read_joints(0).context("missing joints")?.into_u16();
    let weights = reader
        .read_weights(0)
        .context("missing weights")?
        .into_f32();
    assert_eq!(joint_ids.len(), weights.len());
    let mut influenced = BTreeSet::new();
    for (joints, weights) in joint_ids.zip(weights) {
        assert!((weights.iter().sum::<f32>() - 1.0).abs() < 1e-6);
        for (joint, weight) in joints.into_iter().zip(weights) {
            assert!(usize::from(joint) < bones.len());
            assert!((0.0..=1.0).contains(&weight));
            if weight > 0.0 {
                influenced.insert(joint);
            } else {
                assert_eq!(joint, 0);
            }
        }
    }
    assert_eq!(influenced.len(), bones.len());

    let animations: Vec<_> = model.animations().collect();
    // The fallen do not come back to the pose they started from, and a shot
    // goes on from where the drawing ended.
    let one_way = ["death", "draw", "shoot", "cast"];
    let expected = [
        ("idle", 5),
        ("walk", 5),
        ("attack", 8),
        ("block", 3),
        ("hurt", 4),
        ("death", 7),
        ("draw", 4),
        ("shoot", 5),
        ("cast", 4),
    ];
    assert_eq!(animations.len(), expected.len());
    for (clip, (name, keys)) in animations.into_iter().zip(expected) {
        assert_eq!(clip.name(), Some(name));
        let mut moves = false;
        for channel in clip.channels() {
            let reader = channel.reader(|_| Some(blob));
            let times: Vec<_> = reader
                .read_inputs()
                .context("missing timestamps")?
                .collect();
            assert_eq!(times.len(), keys);
            assert!(times.windows(2).all(|pair| pair[0] < pair[1]));
            let rotations = match reader.read_outputs() {
                Some(ReadOutputs::Rotations(rotations)) => rotations,
                Some(ReadOutputs::Translations(shift)) if name == "death" => {
                    assert_eq!(shift.len(), times.len());
                    continue;
                }
                _ => anyhow::bail!("{name} animates joint rotations"),
            };
            let values: Vec<_> = rotations.into_f32().collect();
            assert_eq!(values.len(), times.len());
            if !one_way.contains(&name) {
                assert_eq!(values.first(), values.last(), "{name} must end as it began");
            }
            moves |= values.windows(2).any(|p| p[0] != p[1]);
        }
        assert!(moves, "{name} must move at least one joint");
    }
    Ok(())
}

#[test]
fn village_traveler_reuses_the_rig_with_its_own_palette_and_bind() -> Result<()> {
    let generated = skinned_townsfolk::skinned_townsfolk(true)?;
    assert_eq!(
        generated.as_slice(),
        include_bytes!("../../../examples/village/assets/models/skinned_townsfolk.glb")
    );
    let model = gltf::Gltf::from_slice(&generated)?;
    let traveler = model
        .nodes()
        .find(|node| node.name() == Some("Traveler bind"))
        .context("missing traveler bind")?;
    let (position, _, _) = traveler.transform().decomposed();
    assert_eq!(position, [0.0, 0.15, 0.0]);
    assert_eq!(traveler.mesh().map(|mesh| mesh.index()), Some(0));
    let skin = traveler.skin().context("missing traveler skin")?;
    for name in ["head", "right.hand", "chest"] {
        assert!(skin.joints().any(|joint| joint.name() == Some(name)));
    }
    assert_eq!(
        model.materials().nth(2).and_then(|mat| mat.name()),
        Some("Traveler palette")
    );
    Ok(())
}
