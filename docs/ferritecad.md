# FerriteCAD → GLB

The engine imports glTF 2.0 / GLB, not FBX. Export the assembly from
[FerriteCAD](https://github.com/gesriot/ferrite-cad) as **FBX 7.4 ASCII**.
For an external converter, use a build of [FBX2glTF](https://github.com/facebookincubator/FBX2glTF)
with the Autodesk FBX SDK (for example, its 0.9.7 release). From the engine checkout:

```sh
mkdir -p assets/models
FBX2glTF --binary --input "/path/to/assembly.fbx" --output "assets/models/ferrite-assembly"
```

On Windows the executable may be named `FBX2glTF-windows-x64.exe`; pass the
same flags. The output is `assets/models/ferrite-assembly.glb`.
Do not add `--draco`: the engine does not decode Draco. Do not apply any extra
scale, axis conversion, root rotation or transform baking by hand. The
converter reads the FBX axis/unit metadata; FerriteCAD and the engine use
meters and right-handed Y-up. A 1000 mm edge from CAD should be 1 m in the
engine. Do not force UV flips for this workflow.

In **Asset Browser**, refresh if needed, open `models/`, select the GLB and
click **Import into Scene** or drag it into **Hierarchy**. You can save the
scene as RON; it records the GLB path and primitive labels, not runtime handles.

## Acceptance assembly

1. Make an asymmetric part with a known 1000 mm edge. Insert it twice in one
   FerriteCAD assembly, with distinct positions and a known rotation on one copy.
2. Export, convert and import with the steps above. Compare both positions and
   orientation to the CAD assembly. Check that the known edge spans one grid
   meter, Y points up, and neither copy is mirrored or rotated unexpectedly.
3. Use the hierarchy or saved RON to verify that both placements refer to the
   same GLB mesh primitive(s) when the converter retained shared references.
   The engine preserves existing glTF sharing; it does not deduplicate unrelated
   primitives that the converter emitted separately.
4. Undo once and verify that both copies and their imported parent disappear
   together. Redo and reopen the saved RON to check the whole tree and materials.

The committed synthetic GLB covers engine-side sharing and transforms. It
does not replace this end-to-end test using a real FerriteCAD export.
