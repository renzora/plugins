# Parkour

A traversal character controller: vaulting a rail, mantling onto a roof, hanging off a ledge and shimmying along it, climbing ladders, running along walls and kicking off them, and swinging from ropes.

**Add it:** Add Component → Parkour Controller on the character (the entity whose `Transform` moves, usually the animator). Make it kinematic or give it no physics body at all. Ledges and walls are found by casting at the level, so ordinary geometry is vaultable and climbable with no authoring.

**Level markers:** Parkour Ladder marks a ladder, Parkour Swing Anchor marks a point to swing from, and Parkour Blocker opts a piece of geometry out of traversal.

**Animation:** Parkour Animations names the clip to crossfade into for each state (idle, run, vault, hang, ...). Leave it off to drive animation yourself from `ParkourReadState.state`.

**Scripting:** `parkour_move(x, y, z)`, `parkour_sprint(on)`, `parkour_jump()`, `parkour_action()` and `parkour_release()`, all acting on the script's own entity. Read `ParkourReadState` with `get("ParkourReadState.can_vault")` and friends. Don't also call `move_controller()` on the same entity: the controller owns gravity and collision.

**Editor:** the controller's sweep capsule, ground and ledge probes, and the arc of a traversal are drawn in the viewport, shown and hidden with **Gizmos → Physics**.

**Physics:** runs on the engine's physics, so it moves the character only in Play or Simulate.

**Scope:** Runtime (editor viewport and shipped game).
