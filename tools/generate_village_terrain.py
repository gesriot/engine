#!/usr/bin/env python3
"""Generate Alderbrook's CC0 heightfield, splat weights and material swatches."""

import argparse
import json
import math
from pathlib import Path
import struct
import zlib

ASSETS = Path(__file__).resolve().parents[1] / "examples/village/assets"
SIZE = 513
STEP = 0.5
MIN_HEIGHT = -8.0
HEIGHT_UNIT = 1 / 2048
MAX_HEIGHT = MIN_HEIGHT + 65535 * HEIGHT_UNIT
TEXTURE_SIZE = 64
LAYERS = [
    # Name, sRGB, tile repeats per meter, roughness, normal detail strength.
    ("Meadow grass", (104, 139, 75), 0.52, 224, 0.72),
    ("River sand", (158, 133, 95), 0.70, 216, 0.90),
    ("Shale", (108, 108, 101), 0.56, 205, 1.20),
    ("Damp silt", (87, 100, 79), 0.64, 183, 0.75),
]


def png(width, height, depth, color_type, scanlines):
    def chunk(name, payload):
        return (
            struct.pack(">I", len(payload))
            + name
            + payload
            + struct.pack(">I", zlib.crc32(name + payload))
        )

    header = struct.pack(">IIBBBBB", width, height, depth, color_type, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(scanlines, 9))
        + chunk(b"IEND", b"")
    )


def smooth(lo, hi, x):
    t = min(1.0, max(0.0, (x - lo) / (hi - lo)))
    return t * t * (3 - 2 * t)


def bell(x, z, center_x, center_z, radius_x, radius_z, height):
    r2 = ((x - center_x) / radius_x) ** 2 + ((z - center_z) / radius_z) ** 2
    return height * max(0.0, 1 - r2) ** 2


def brook_x(z):
    # The existing bridge, wheel and glints keep their authored positions.
    return 7.6 + smooth(10, 28, abs(z)) * (3.4 * math.sin(z / 12) + 1.2 * math.sin(z / 5))


def brook_width(z):
    return 1.34 * (1 - smooth(55, 69, abs(z)))


def terrain_sample(x, z):
    d = abs(x - brook_x(z))
    radius = brook_width(z)
    wet = 1 - smooth(radius * 0.53, max(radius, 0.01), d)
    if radius == 0:
        wet = 0.0

    # Streets, building foundations, and the complete waypoint graph are
    # y=0 already. Blend hills in outside that footprint; the banks only
    # cut below the field, not across the approach to the bridge.
    outer = smooth(0, 17, max(abs(x) - 13, abs(z) - 12))
    hill = (
        bell(x, z, -32, -25, 30, 27, 8.5)
        + bell(x, z, 28, -34, 30, 44, 13)
        + bell(x, z, -18, 30, 31, 26, 7)
        + bell(x, z, 36, 27, 32, 29, 11)
        + bell(x, z, -65, -77, 65, 50, 20)
        + bell(x, z, 53, -72, 64, 46, 18)
        + bell(x, z, -58, 68, 61, 58, 14)
        + bell(x, z, 63, 67, 55, 49, 18)
    )
    rolling = (
        math.sin(x * 0.083 + z * 0.055) * math.cos(z * 0.14 - x * 0.035)
        + 0.25 * math.sin((x + z) * 0.29)
    )
    valley = smooth(radius + 0.6, radius + 8.4, d) if radius > 0 else 1.0
    valley += (1 - valley) * smooth(62, 70, abs(z))
    height = outer * (hill + rolling) * valley - wet * 0.92 * smooth(0, 1, radius)

    silt = wet * 0.92
    sand = (
        (1 - silt)
        * (1 - smooth(radius + 0.04, radius + 0.96, d))
        * smooth(0.0, 0.67, radius)
        * (0.53 + 0.17 * math.cos(z * 0.36 + x * 0.6))
    )
    rock = (1 - silt - sand) * smooth(4.0, 10.0, height + rolling * 1.85) * 0.86
    weights = [max(0.0, 1 - silt - sand - rock), sand, rock, silt]
    scaled = [255 * w / sum(weights) for w in weights]
    whole = [math.floor(w) for w in scaled]
    for layer in sorted(range(4), key=lambda i: scaled[i] - whole[i], reverse=True)[
        :255 - sum(whole)
    ]:
        whole[layer] += 1
    return round((height - MIN_HEIGHT) / HEIGHT_UNIT), bytes(whole)


def height_and_splat():
    height_rows, splat_rows = bytearray(), bytearray()
    for row in range(SIZE):
        z = (row - (SIZE - 1) / 2) * STEP
        height_rows.append(0)  # PNG filter None.
        splat_rows.append(0)
        for column in range(SIZE):
            x = (column - (SIZE - 1) / 2) * STEP
            height, splat = terrain_sample(x, z)
            height_rows.extend(struct.pack(">H", height))
            splat_rows.extend(splat)
    return png(SIZE, SIZE, 16, 0, height_rows), png(SIZE, SIZE, 8, 6, splat_rows)


def hash_noise(x, y, seed):
    index = (x * 0x9E3779B1 + y * 0x85EBCA77 + seed * 0xC2B2AE3D) & 0xFFFFFFFF
    index = ((index ^ (index >> 16)) * 0x45D9F3B) & 0xFFFFFFFF
    index = ((index ^ (index >> 16)) * 0x45D9F3B) & 0xFFFFFFFF
    return ((index ^ (index >> 16)) & 0xFFFF) / 65535


def tile_noise(x, y, cells, seed):
    # Toroidal value noise: every octave, including its derivative, wraps.
    u, v = x * cells / TEXTURE_SIZE, y * cells / TEXTURE_SIZE
    i, j = math.floor(u), math.floor(v)
    s, t = smooth(0, 1, u - i), smooth(0, 1, v - j)
    a = hash_noise(i % cells, j % cells, seed)
    b = hash_noise((i + 1) % cells, j % cells, seed)
    c = hash_noise(i % cells, (j + 1) % cells, seed)
    d = hash_noise((i + 1) % cells, (j + 1) % cells, seed)
    return (a * (1 - s) + b * s) * (1 - t) + (c * (1 - s) + d * s) * t


def pbr_textures(seed, rgb, roughness, detail):
    def grain(x, y):
        return (
            0.47 * tile_noise(x, y, 4, seed)
            + 0.33 * tile_noise(x, y, 13, seed)
            + 0.20 * tile_noise(x, y, 29, seed)
        )

    relief = [
        [grain(x, y) for x in range(TEXTURE_SIZE)] for y in range(TEXTURE_SIZE)
    ]
    albedo, normal, orm = bytearray(), bytearray(), bytearray()
    for y in range(TEXTURE_SIZE):
        for plane in (albedo, normal, orm):
            plane.append(0)
        for x in range(TEXTURE_SIZE):
            value = relief[y][x]
            tint = tile_noise(x, y, 6, seed + 41) - 0.5
            variation = 1 + (value - 0.5) * 0.5
            albedo.extend(round(c * variation + tint * n) for c, n in zip(rgb, (17, -8, 9)))
            dx = detail * (relief[y][(x - 1) % TEXTURE_SIZE] - relief[y][(x + 1) % TEXTURE_SIZE])
            dy = detail * (relief[(y - 1) % TEXTURE_SIZE][x] - relief[(y + 1) % TEXTURE_SIZE][x])
            length = math.sqrt(1 + dx * dx + dy * dy)
            normal.extend(round(127.5 * (1 + n / length)) for n in (dx, dy, 1))
            orm.extend((round(229 + 26 * value), round(roughness + 26 * (value - 0.5)), 0))
    return [png(TEXTURE_SIZE, TEXTURE_SIZE, 8, 2, data) for data in (albedo, normal, orm)]


def material_glb():
    binary, views, accessors, images, materials = bytearray(), [], [], [], []

    def data_view(payload, target=None):
        binary.extend(b"\0" * (-len(binary) % 4))
        view = {"buffer": 0, "byteOffset": len(binary), "byteLength": len(payload)}
        if target is not None:
            view["target"] = target
        views.append(view)
        binary.extend(payload)
        return len(views) - 1

    def accessor(values, pack_as, kind, component, extrema=False):
        width = {"SCALAR": 1, "VEC2": 2, "VEC3": 3}[kind]
        view = data_view(
            struct.pack(f"<{len(values)}{pack_as}", *values),
            34963 if kind == "SCALAR" else 34962,
        )
        result = {
            "bufferView": view, "componentType": component, "count": len(values) // width, "type": kind,
        }
        if extrema:
            result["min"] = [min(values[i::width]) for i in range(width)]
            result["max"] = [max(values[i::width]) for i in range(width)]
        accessors.append(result)
        return len(accessors) - 1

    def primitive(points, texcoords, triangles):
        return {
            "attributes": {
                "POSITION": accessor([coord for p in points for coord in p], "f", "VEC3", 5126, True),
                "NORMAL": accessor([0, 1, 0] * len(points), "f", "VEC3", 5126),
                "TEXCOORD_0": accessor(texcoords, "f", "VEC2", 5126),
            },
            "indices": accessor(triangles, "H", "SCALAR", 5123),
        }

    swatch = primitive([(0, 0, 0), (0, 0, 1), (1, 0, 0)], [0, 0, 0, 1, 1, 0], [0, 1, 2])
    for i, (name, rgb, _, roughness, detail) in enumerate(LAYERS):
        diffuse, normal, orm = range(i * 3, i * 3 + 3)
        for label, texture in zip(("albedo", "normal", "ORM"), pbr_textures(3 + 9 * i, rgb, roughness, detail)):
            images.append({"name": f"{name} {label}", "bufferView": data_view(texture), "mimeType": "image/png"})
        materials.append({
            "name": name,
            "pbrMetallicRoughness": {
                "baseColorTexture": {"index": diffuse},
                "metallicRoughnessTexture": {"index": orm},
                "metallicFactor": 0,
            },
            "normalTexture": {"index": normal},
            "occlusionTexture": {"index": orm},
        })

    # The river was already a decorative slab. A single ordinary static strip
    # follows the bed instead; no water simulation or special render pass.
    brook_points, brook_texcoords, brook_indices = [], [], []
    for row, z in enumerate(range(-68, 69)):
        x, width = brook_x(z), brook_width(z)
        brook_points.extend(((x - width, 0.036, z), (x + width, 0.036, z)))
        brook_texcoords.extend((0, z / 4, 1, z / 4))
        if row > 0:
            k = 2 * row
            brook_indices.extend((k - 2, k, k - 1, k - 1, k, k + 1))
    brook = primitive(brook_points, brook_texcoords, brook_indices)
    doc = {
        "asset": {"version": "2.0", "generator": "Alderbrook CC0 terrain and brook"},
        "scene": 0, "scenes": [{"nodes": [0, 1]}], "nodes": [{"mesh": 0}, {"mesh": 1}],
        "meshes": [
            {"name": "Terrain swatches", "primitives": [{**swatch, "material": i} for i in range(len(LAYERS))]},
            {"name": "Decorative brook", "primitives": [brook]},
        ],
        "materials": materials,
        "samplers": [{"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497}],
        "textures": [{"sampler": 0, "source": i} for i in range(len(images))],
        "images": images,
        "accessors": accessors, "bufferViews": views, "buffers": [{"byteLength": len(binary)}],
    }
    manifest = json.dumps(doc, separators=(",", ":"), ensure_ascii=True).encode()
    manifest += b" " * (-len(manifest) % 4)
    binary += b"\0" * (-len(binary) % 4)
    return (
        struct.pack("<4sII", b"glTF", 2, 28 + len(manifest) + len(binary))
        + struct.pack("<I4s", len(manifest), b"JSON")
        + manifest
        + struct.pack("<I4s", len(binary), b"BIN\0")
        + binary
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="compare generated data without writing it")
    args = parser.parse_args()
    height, splat = height_and_splat()
    layers = "\n".join(
        f'        (material: "models/terrain_layers.glb#mat{i}", tiling: {layer[2]}),'
        for i, layer in enumerate(LAYERS)
    )
    descriptor = (
        f"(\n    version: 1,\n    size: {SIZE},\n    step: {STEP},\n"
        f"    min_height: {MIN_HEIGHT},\n    max_height: {MAX_HEIGHT},\n"
        f"    layers: [\n{layers}\n    ],\n)\n"
    )
    files = {
        "terrains/alderbrook.terrain.ron": descriptor.encode(),
        "terrains/alderbrook.height.png": height,
        "terrains/alderbrook.splat.png": splat,
        "models/terrain_layers.glb": material_glb(),
    }
    for name, contents in files.items():
        path = ASSETS / name
        if args.check:
            if not path.is_file() or path.read_bytes() != contents:
                raise SystemExit(f"Regenerate {name} with tools/generate_village_terrain.py")
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(contents)


if __name__ == "__main__":
    main()
