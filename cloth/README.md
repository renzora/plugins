# Cloth

Flags, banners, curtains and capes that hang from an entity, collide with the scene and blow in the world wind.

**Add it:** Add Component → Cloth, on any entity. A sheet of cloth appears hanging from the entity's origin: its top edge runs along the entity's local X, centred on it, and it hangs down -Y. Turn the entity to face the cloth another way. Move it, or parent it to something (a flagpole, a character's back bone), and the pinned points go with it. Put any material on it; both sides are real faces, so a material that culls back faces still shows from behind.

**Shape:** **Width** and **Height** in metres, and **Detail** in points per metre (more folds finer and costs more). **Pin** chooses what holds still: the top edge (banner, curtain, cape), the left edge (a flag on a pole), the top corners (a sheet on a line), all four corners (an awning), or nothing (it falls and settles).

**Feel:** **Stiffness** resists stretching, **Bend** resists folding (low for silk, high for canvas), **Weight** scales gravity, **Damping** calms it, **Iterations** trades cost for a firmer shape.

**Wind:** the cloth follows the World Environment's wind, the same wind the grass, trees and clouds move with. It pushes hardest where the cloth faces it squarely, so a flag flutters rather than being shoved sideways. **Wind** scales how much it responds.

**Collision:** through the physics API, on whatever backend the project uses. The cloth keeps **Thickness** away from spheres, capsules, boxes, cylinders and terrain, so a cape drapes over the character's capsule and a dropped sheet lands on the ground. Mesh colliders are not collided with. **Collides With** is a collision layer mask.

**Editing:** the cloth holds its rest shape while editing and simulates in Play (and Simulate). Changing its size, detail or pinning rebuilds it; every other setting applies live.

**Scope:** Runtime (editor viewport and shipped game).
