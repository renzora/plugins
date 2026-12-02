# Ragdoll

Skeletal ragdolls with no manual rigging. Add **Ragdoll** to a skinned model's root and the plugin builds one physics body per bone, joined by limited joints, matched to the bind pose so nothing pops when it switches on.

**Add it:** Add Component → Ragdoll on the model root (the entity with the animator). Tick **Active**, or call `enable_ragdoll()` from a script, and the skeleton goes limp; untick it or call `disable_ragdoll()` and the character blends back into its animation over **Get Up Time**.

**Partial ragdolls:** set **Partial Bone** to a bone name (an upper arm, the head) and only that bone's subtree ragdolls while the rest keeps animating. **Physics Blend** below 1 mixes the simulated pose with the animation instead of handing it over, for staggers and hit reactions.

**Tuning:** stiffness, swing and twist limits, damping and gravity scale are read when the bodies are first built. Change them before the first Play, or remove and re-add the component to rebuild.

**Scripting:** `enable_ragdoll`, `disable_ragdoll`, `enable_partial_ragdoll(bone, blend)`, `set_ragdoll_blend(blend)` and `set_ragdoll_get_up_time(seconds)`, all acting on the script's own entity.

**Physics:** runs on the engine's physics, so it simulates only in Play mode.

**Scope:** Runtime (editor viewport and shipped game).
