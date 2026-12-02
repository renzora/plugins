# Cloth

Verlet cloth for flags, capes, banners and curtains. Any indexed mesh becomes cloth: its vertices are simulated as points joined by sticks, and the result is written back into the mesh every frame.

**Add it:** put a `ClothBuilder` on an entity with a mesh and pin some of its vertices, by id, by vertex colour or by position. An unpinned cloth has nothing holding it up and falls away. Pins can follow another entity (a flagpole, a character's shoulder bone) through a `VertexAnchor`.

**Wind:** cloth follows the world wind from the World Environment, so it moves with the grass and the trees around it. Extra wind forces pushed onto the `Winds` resource add on top.

**Editing:** the simulation only runs while the game does. In the editor a cloth holds its rest shape, the same way physics bodies hold still.

**Scope:** Runtime (editor viewport and shipped game).

The simulation is [bevy_silk](https://github.com/ManevilleF/bevy_silk) by Felix de Maneville (MIT), carried as source.
