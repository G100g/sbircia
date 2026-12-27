# 3D models

![A 3D model in sbircia](../images/model3d.png)

STL, OBJ, PLY, glTF / GLB and 3MF: the model, shaded, that you can turn around, and its
numbers.

| Action | How |
|---|---|
| rotate | drag, or Shift+← → ↑ ↓ |
| pan | Shift+drag, or drag with the right or middle button |
| zoom | wheel, pinch, + / − |
| reset the view | double click, `r` or Home |
| switch the up axis (Y / Z) | `u` |

The subtitle shows the size and the number of triangles. The **ⓘ info** button adds the
volume, the surface area, vertices and objects, and whether the mesh is **closed**: holes
(open edges) and non-manifold edges are counted and highlighted, because such a mesh does
not print well.

- **Units**: 3MF and glTF say which unit they use; STL, OBJ and PLY do not, and millimetres
  are assumed.
- STL, PLY and 3MF are shown with Z up (3D printing, CAD), OBJ and glTF with Y up.
- **3MF**: objects and components, also in separate files as Bambu Studio and OrcaSlicer save
  them; colours of materials; title, designer and application. Colours painted on single
  triangles are not shown.
- **Colours**: OBJ takes them from the `.mtl` file next to it, glTF from its materials.
  Textures are not loaded.
- Two million triangles load in about a second. Models above 30 million triangles are refused.

Without OpenGL the numbers are shown without the model.

## The 3mf script

3MF files saved by a slicer (Bambu Studio, OrcaSlicer, PrusaSlicer) also contain a picture of
the plate. If the `model3d` plugin cannot show a 3MF, the bundled `3mf` script shows that
picture instead.
