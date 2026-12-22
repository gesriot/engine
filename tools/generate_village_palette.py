#!/usr/bin/env python3
"""Generate the original CC0 Alderbrook palette and gable mesh as a tiny GLB."""

import json
from pathlib import Path
import struct

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "examples/village/assets/models/palette.glb"

# Linear RGB; names and order match the material enum in support/village.rs.
COLORS = [
    ("Meadow", (0.13, 0.255, 0.082)),
    ("Limestone", (0.53, 0.43, 0.31)),
    ("Oak", (0.23, 0.112, 0.045)),
    ("Plaster", (0.77, 0.61, 0.38)),
    ("Terracotta", (0.46, 0.105, 0.052)),
    ("Slate", (0.095, 0.155, 0.19)),
    ("River", (0.035, 0.28, 0.32)),
    ("Brass", (0.88, 0.52, 0.08)),
    ("Linen", (0.73, 0.64, 0.44)),
    ("Alder", (0.18, 0.40, 0.16)),
    ("Light leaves", (0.34, 0.51, 0.132)),
    ("Painted teal", (0.035, 0.33, 0.26)),
    ("Lantern glass", (0.76, 0.34, 0.073)),
    ("Hay", (0.58, 0.36, 0.09)),
]


def make_palette():
    binary = bytearray()
    views = []
    accessors = []

    def data(values, symbol, component_type, kind, target, extrema=None):
        binary.extend(b"\0" * (-len(binary) % 4))
        payload = struct.pack(f"<{len(values)}{symbol}", *values)
        views.append({"buffer": 0, "byteOffset": len(binary),
                      "byteLength": len(payload), "target": target})
        binary.extend(payload)
        accessors.append({"bufferView": len(views) - 1, "componentType": component_type,
                          "count": len(values) // (3 if kind == "VEC3" else 1), "type": kind})
        if extrema:
            accessors[-1].update(zip(("min", "max"), extrema))
        return len(accessors) - 1

    def mesh(vertices, normals, triangles):
        lower = list(map(min, zip(*vertices)))
        upper = list(map(max, zip(*vertices)))
        return {
            "attributes": {
                "POSITION": data([i for v in vertices for i in v], "f", 5126, "VEC3", 34962,
                                 (lower, upper)),
                "NORMAL": data([i for n in normals for i in n], "f", 5126, "VEC3", 34962),
            },
            "indices": data(triangles, "H", 5123, "SCALAR", 34963),
        }

    swatch = mesh([(0, 0, 0), (1, 0, 0), (0, 1, 0)], [(0, 0, 1)] * 3, [0, 1, 2])
    gable = mesh(
        [(-0.5, 0, 0.5), (0.5, 0, 0.5), (0, 1, 0.5),
         (-0.5, 0, -0.5), (0, 1, -0.5), (0.5, 0, -0.5)],
        [(0, 0, 1)] * 3 + [(0, 0, -1)] * 3,
        list(range(6)),
    )

    def material(name, rgb):
        result = {
            "name": name,
            "pbrMetallicRoughness": {
                "baseColorFactor": [*rgb, 1],
                "metallicFactor": 0.48 if name == "Brass" else 0,
                "roughnessFactor": 0.36 if name in ("Brass", "River") else 0.83,
            },
        }

        if name == "Lantern glass":
            result["emissiveFactor"] = [1, 0.61, 0.27]
            result["extensions"] = {"KHR_materials_emissive_strength": {"emissiveStrength": 2.5}}
        return result

    doc = {
        "asset": {"version": "2.0", "generator": "Alderbrook CC0 palette and gable"},
        "extensionsUsed": ["KHR_materials_emissive_strength"],
        "scene": 0,
        "scenes": [{"nodes": [0, 1]}],
        "nodes": [{"mesh": 0}, {"mesh": 1}],
        "meshes": [
            {"name": "Palette swatches", "primitives": [
                {**swatch, "material": i} for i in range(len(COLORS))
            ]},
            {"name": "Gable", "primitives": [{**gable, "material": 3}]},
        ],
        "materials": [material(name, rgb) for name, rgb in COLORS],
        "buffers": [{"byteLength": len(binary)}],
        "bufferViews": views,
        "accessors": accessors,
    }
    manifest = json.dumps(doc, separators=(",", ":"), ensure_ascii=True).encode()
    manifest += b" " * (-len(manifest) % 4)
    binary += b"\0" * (-len(binary) % 4)
    size = 12 + 8 + len(manifest) + 8 + len(binary)
    return (
        struct.pack("<4sII", b"glTF", 2, size)
        + struct.pack("<I4s", len(manifest), b"JSON")
        + manifest
        + struct.pack("<I4s", len(binary), b"BIN\0")
        + binary
    )


if __name__ == "__main__":
    OUT.write_bytes(make_palette())
