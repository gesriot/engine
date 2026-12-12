# Save demo audio

The six mono demo recordings are original synthesized audio, dedicated to
the public domain under [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/).
There are no third-party recordings, samples, or performances. The generator
source is covered by the repository’s software license.

| File | Use |
| --- | --- |
| `door.wav` | Latch and creak when crossing a door |
| `token.wav` | Two bell tones when picking up a token |
| `ui_click.wav` | Pause menu button feedback |
| `fountain.wav` | Periodic water noise, looped in 3D beside the street fountain |
| `street.ogg` | Street score, looped and streamed |
| `house.ogg` | Interior score, looped and streamed |

Regenerate with `python3 tools/generate_save_demo_audio.py` from the repository
root. Python 3 and FFmpeg with libvorbis are needed to regenerate, not to
play. The sources specify notes, envelopes and deterministic noise seeds;
Ogg bytes can vary with encoder version.
