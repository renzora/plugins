# 2D Lighting

Dynamic lights and shadows for 2D games. Lights render into a lightmap that is laid over the 2D scene, so sprites, tilemaps and anything else drawn in 2D are lit without changing their materials.

**Add it:** select the game's 2D camera and switch on the **2D Lighting** section in its inspector, then add lights and shadow casters from **Add Entity → 2D**: **Point Light 2D** and **Occluder 2D**. The editor's 2D viewport previews the lighting as you place them.

**Lights:** colour, intensity, range, falloff, an inner core, a cone angle, and whether they cast shadows.

**Occluders:** circles, capsules, rounded rectangles, polygons and polylines. Each has an opacity, so shadows can be partial or coloured.

**Camera settings:** ambient light, soft shadows, z-sorted occlusion (a shadow only falls on sprites behind the occluder that cast it, which is what top-down games want), normal maps on sprites, and light banding for a stylised, stepped look.

**Scope:** Runtime (editor viewport and shipped game).

The renderer is [Firefly](https://github.com/PVDoriginal/firefly) by PVDoriginal (MIT OR Apache-2.0), carried as source.
