#!/usr/bin/env python3
"""Synthesize the save demo's small CC0 sound set; requires FFmpeg/libvorbis."""

import array
import math
from pathlib import Path
import random
import subprocess
import sys
import tempfile
import wave

RATE = 24_000
TAU = math.tau
OUT = Path(__file__).resolve().parents[1] / "assets/audio/save_demo"


def sine(hz, t):
    return math.sin(TAU * hz * t)


def write_wave(path, duration, signal):
    samples = array.array(
        "h",
        (
            round(32767 * max(-1, min(1, signal(i / RATE))))
            for i in range(round(duration * RATE))
        ),
    )
    if sys.byteorder != "little":
        samples.byteswap()
    with wave.open(str(path), "wb") as stream:
        stream.setparams((1, 2, RATE, 0, "NONE", "not compressed"))
        stream.writeframes(samples.tobytes())


def write_track(path, chords, serial):
    # Notes bloom and decay over each two-second measure. The last note
    # reaches zero at the loop boundary; no crossfade is baked into the file.
    def score(t):
        measure = int(t / 2)
        phase = t - measure * 2
        root, third, fifth = chords[measure]
        pad = math.sin(math.pi * phase / 2) ** 2 * (
            0.10 * sine(root / 2, phase)
            + 0.055 * sine(third, phase)
            + 0.06 * sine(fifth, phase)
        )
        beat = int(phase / 0.5)
        age = phase - beat * 0.5
        note = (root, fifth, third, fifth * 2)[beat]
        pluck = 0.2 * math.sin(math.pi * age / 0.5) ** 2 * math.exp(-7 * age) * (
            sine(note, age) + 0.18 * sine(2 * note, age)
        )
        return pad + pluck

    with tempfile.TemporaryDirectory() as directory:
        wav = Path(directory) / "track.wav"
        write_wave(wav, len(chords) * 2, score)
        subprocess.run([
            "ffmpeg", "-nostdin", "-y", "-loglevel", "error", "-i", str(wav),
            "-map_metadata", "-1", "-c:a", "libvorbis", "-q:a", "4",
            "-fflags", "+bitexact", "-flags:a", "+bitexact",
            "-serial_offset", str(serial), str(path),
        ], check=True)


def note(midi):
    return 440 * 2 ** ((midi - 69) / 12)


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    rng = random.Random(207)
    rolling_noise = 0

    def door(t):
        nonlocal rolling_noise
        rolling_noise = 0.84 * rolling_noise + 0.16 * rng.uniform(-1, 1)
        latch = math.exp(-65 * t) * (0.18 * sine(280, t) + 0.42 * rolling_noise)
        creak = math.sin(math.pi * t / 0.48) ** 2 * 0.2 * (
            sine(115 + 31 * sine(2.1, t), t) + 0.33 * rolling_noise
        )
        return min(t * 600, 1) * (latch + creak)

    def token(t):
        def bell(age, fundamental):
            if age < 0:
                return 0
            return min(1, age * 250) * math.exp(-age * 16) * (
                0.36 * sine(fundamental, age) + 0.12 * sine(fundamental * 2.7, age)
            )

        return (bell(t, 659.25) + bell(t - 0.075, 987.77)) * (1 - t / 0.55)

    # A bank of phase-offset tones with integer frequencies repeats smoothly.
    water_bands = [(rng.randint(80, 2800), rng.random()) for _ in range(50)]

    def fountain(t):
        rain = sum(sine(hz, t + phase) for hz, phase in water_bands) / len(water_bands)
        ripple = 0.67 + 0.19 * sine(5, t) + 0.14 * sine(9, t)
        return 0.85 * rain * ripple

    write_wave(OUT / "door.wav", 0.48, door)
    write_wave(OUT / "token.wav", 0.55, token)
    def click(t):
        return 0.52 * sine(803, t) * math.sin(math.pi * t / 0.067) ** 2 * math.exp(-55 * t)

    write_wave(OUT / "ui_click.wav", 0.067, click)
    write_wave(OUT / "fountain.wav", 2.0, fountain)
    for filename, score, serial in [
        ("street.ogg", [(57, 61, 64), (54, 57, 61), (50, 54, 57), (52, 56, 59)], 2071),
        ("house.ogg", [(48, 51, 55), (44, 48, 51), (53, 56, 60), (55, 58, 62)], 2072),
    ]:
        write_track(OUT / filename, [tuple(map(note, chord)) for chord in score], serial)


if __name__ == "__main__":
    main()
