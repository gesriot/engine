#!/usr/bin/env python3
"""Synthesize the CC0 sounds of the examples; the music requires FFmpeg/libvorbis.

`--combat` writes only the combat sounds of Alderbrook, without FFmpeg.
"""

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
ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "assets/audio/save_demo"
VILLAGE = ROOT / "examples/village/assets/audio"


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


MEASURE = 2.0
CROSSFADE = 0.35


def write_track(path, chords, serial):
    # Every note is placed on a circle as long as the track, so what still
    # sounds at the end continues at the start and the loop has no gap.
    length = len(chords) * MEASURE

    def score(t):
        value = 0
        for measure, (root, third, fifth) in enumerate(chords):
            # Neighbouring chords overlap; their weights add up to one.
            age = (t - measure * MEASURE + CROSSFADE) % length
            if age < MEASURE + 2 * CROSSFADE:
                rise = min(1, age / (2 * CROSSFADE))
                fall = min(1, (MEASURE + 2 * CROSSFADE - age) / (2 * CROSSFADE))
                weight = math.sin(math.pi / 2 * min(rise, fall)) ** 2
                value += weight * (
                    0.075 * sine(root / 2, age)
                    + 0.04 * sine(third, age)
                    + 0.045 * sine(fifth, age)
                )
            for beat, pitch in enumerate((root, fifth, third, fifth * 2)):
                # A soft attack, then a tail that rings into the next beats.
                age = (t - measure * MEASURE - beat * 0.5) % length
                if age < 1.6:
                    envelope = min(1, age / 0.012) * math.exp(-3.2 * age) * (1 - age / 1.6)
                    value += 0.12 * envelope * (sine(pitch, age) + 0.18 * sine(2 * pitch, age))
        # The engine's Vorbis decoder drops the last 5 ms of every repeat. Fade
        # just before them, so the cut is silent; the next note hides the dip.
        seam = min(1, t / 0.004, max(0, length - 0.006 - t) / 0.008)
        return 0.7 * seam * value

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


def noise(rng, low, high):
    """White noise between two one-pole filters, given in hertz."""
    soft = slow = 0

    def sample(sweep=1.0):
        nonlocal soft, slow
        soft += (1 - math.exp(-TAU * high * sweep / RATE)) * (rng.uniform(-1, 1) - soft)
        slow += (1 - math.exp(-TAU * low * sweep / RATE)) * (soft - slow)
        return soft - slow

    return sample


def thud(age, start, end, decay):
    # The pitch drops while the sound dies away, like a soft heavy body.
    if age < 0:
        return 0
    phase = end * age + (start - end) * (1 - math.exp(-30 * age)) / 30
    return min(1, age * 700) * math.exp(-decay * age) * math.sin(TAU * phase)


def fade(t, length):
    return min(1, (length - t) / 0.03)


def write_combat():
    rng = random.Random(1206)
    air = noise(rng, 500, 1900)

    def swing(t):
        # The loudest and brightest moment is when the weapon is fastest.
        rise = math.sin(math.pi * min(1, t / 0.3)) ** 2.4
        return 0.9 * rise * air(0.55 + 0.9 * rise)

    skin = noise(rng, 180, 2600)

    def hit(t):
        slap = min(1, t * 900) * math.exp(-48 * t) * skin()
        return fade(t, 0.26) * (0.66 * thud(t, 210, 72, 17) + 0.6 * slap)

    chip = noise(rng, 900, 5200)

    def block(t):
        ring = sum(
            gain * math.exp(-decay * t) * sine(hz, t)
            for hz, gain, decay in [(412, 0.30, 24), (1093, 0.24, 30), (1874, 0.13, 38)]
        )
        return fade(t, 0.3) * min(1, t * 1200) * (ring + 0.6 * math.exp(-85 * t) * chip())

    cloth = noise(rng, 250, 1500)

    def fall(t):
        rustle = 0.5 * math.sin(math.pi * min(1, t / 0.6)) * cloth()
        weight = 0.7 * thud(t, 130, 52, 13) + 0.36 * thud(t - 0.15, 160, 66, 19)
        return fade(t, 0.6) * (weight + rustle)

    for name, duration, signal in [
        ("swing", 0.3, swing),
        ("hit", 0.26, hit),
        ("block", 0.3, block),
        ("fall", 0.6, fall),
    ]:
        write_wave(VILLAGE / f"{name}.wav", duration, signal)


def write_shots():
    rng = random.Random(1207)
    snap = noise(rng, 700, 4200)

    def bow(t):
        # The string slaps, hums for a moment, and the arrow leaves with air.
        hum = sum(
            gain * math.exp(-decay * t) * sine(hz, t)
            for hz, gain, decay in [(147, 0.42, 15), (296, 0.24, 21), (521, 0.1, 30)]
        )
        slap = 0.55 * math.exp(-70 * t) * snap()
        return fade(t, 0.34) * min(1, t * 900) * (hum + slap)

    splinter = noise(rng, 500, 3600)

    def arrow_hit(t):
        # A knock on wood, then the shaft quivers.
        quiver = 0.16 * math.exp(-13 * t) * sine(188, t) * (0.6 + 0.4 * sine(31, t))
        knock = 0.62 * thud(t, 340, 128, 26) + 0.6 * math.exp(-60 * t) * splinter()
        return fade(t, 0.3) * (knock + quiver)

    flame = noise(rng, 160, 1500)

    def fire_throw(t):
        rise = min(1, t / 0.09) * math.exp(-4.5 * max(0, t - 0.09))
        flutter = 0.8 + 0.2 * sine(23, t)
        return fade(t, 0.55) * 1.5 * rise * flutter * flame(0.7 + 0.9 * rise)

    blast = noise(rng, 60, 1300)

    def fire_burst(t):
        roar = 1.7 * min(1, t * 300) * math.exp(-5.2 * t) * blast(0.35 + 1.5 * math.exp(-8 * t))
        return 0.45 * fade(t, 0.9) * (0.62 * thud(t, 150, 41, 7) + roar)

    def heal(t):
        # Three soft bells, each a step higher.
        value = 0
        for index, hz in enumerate((523.25, 659.25, 783.99)):
            age = t - 0.09 * index
            if age > 0:
                envelope = min(1, age * 60) * math.exp(-4.6 * age)
                value += 0.2 * envelope * (sine(hz, age) + 0.3 * sine(2 * hz, age))
        return fade(t, 1.0) * value

    for name, duration, signal in [
        ("bow", 0.34, bow),
        ("arrow_hit", 0.3, arrow_hit),
        ("fire_throw", 0.55, fire_throw),
        ("fire_burst", 0.9, fire_burst),
        ("heal", 1.0, heal),
    ]:
        write_wave(VILLAGE / f"{name}.wav", duration, signal)


def main():
    write_combat()
    write_shots()
    if "--combat" in sys.argv[1:]:
        return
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
