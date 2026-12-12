use anyhow::Context;

#[path = "support/dialogue_capsule.rs"]
mod dialogue_capsule;
#[path = "support/glb.rs"]
mod glb;

#[test]
fn shipped_dialogue_capsule_matches_its_generator() -> anyhow::Result<()> {
    let generated = dialogue_capsule::dialogue_capsule()?;
    assert_eq!(
        generated.as_slice(),
        include_bytes!("../../../assets/models/dialogue_capsule.glb")
    );
    let document = gltf::Gltf::from_slice(&generated)?;
    let positions = document
        .meshes()
        .next()
        .context("missing capsule mesh")?
        .primitives()
        .next()
        .context("missing capsule primitive")?
        .bounding_box();
    assert_eq!(positions.min, [-0.30, -0.75, -0.30]);
    assert_eq!(positions.max, [0.30, 0.75, 0.30]);
    Ok(())
}
