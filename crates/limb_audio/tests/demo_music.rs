use std::path::Path;

use anyhow::Result;
use kira::sound::static_sound::StaticSoundData;

#[test]
fn demo_music_never_falls_silent() -> Result<()> {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for folder in ["assets/audio/save_demo", "examples/village/assets/audio"] {
        for name in ["street.ogg", "house.ogg"] {
            let track = StaticSoundData::from_file(checkout.join(folder).join(name))?;
            let window = track.sample_rate as usize / 20;
            let mut loudness: Vec<f32> = track
                .frames
                .chunks_exact(window)
                .map(|frames| {
                    let energy: f32 = frames.iter().map(|frame| frame.left * frame.left).sum();
                    (energy / window as f32).sqrt()
                })
                .collect();
            loudness.sort_by(f32::total_cmp);
            let median = loudness[loudness.len() / 2];
            // A gap in a looped score sounds like a dropout of the engine.
            assert!(
                loudness[0] > median * 0.4,
                "{folder}/{name}: quietest {} of {median}",
                loudness[0]
            );
        }
    }
    Ok(())
}
