//! The Ragdoll Inspector section.
//!
//! `renzora::plugin!` declares this module itself and compiles it only beside
//! the editor, so a lean game build carries none of it. Written out rather than
//! derived with `Inspectable`, which needs the editor contract wherever the
//! struct itself compiles. The `type_id` is the one the derive produced, so
//! layouts and Add Component history saved against the engine-built ragdoll
//! still find it.

use bevy::prelude::*;
use renzora::{AppEditorExt, InspectorEntry};

use crate::Ragdoll;

pub(crate) fn register(app: &mut App) {
    app.register_inspector(InspectorEntry {
        type_id: "ragdoll",
        display_name: "Ragdoll",
        icon: "bone",
        category: "physics",
        has_fn: |w, e| w.get::<Ragdoll>(e).is_some(),
        add_fn: Some(|w, e| {
            w.entity_mut(e).insert(Ragdoll::default());
        }),
        remove_fn: Some(|w, e| {
            w.entity_mut(e).remove::<Ragdoll>();
        }),
        is_enabled_fn: None,
        set_enabled_fn: None,
        fields: vec![
            renzora::bool_field!("Active", Ragdoll, active),
            renzora::float_field!("Stiffness", Ragdoll, stiffness, 0.01, 0.0, 1.0),
            renzora::float_field!("Swing Limit", Ragdoll, swing_limit_degrees, 1.0, 0.0, 170.0),
            renzora::float_field!("Twist Limit", Ragdoll, twist_limit_degrees, 1.0, 0.0, 170.0),
            renzora::float_field!("Linear Damping", Ragdoll, linear_damping, 0.1, 0.0, 20.0),
            renzora::float_field!("Angular Damping", Ragdoll, angular_damping, 0.1, 0.0, 20.0),
            renzora::float_field!("Gravity Scale", Ragdoll, gravity_scale, 0.01, 0.0, 3.0),
            renzora::float_field!("Physics Blend", Ragdoll, blend, 0.01, 0.0, 1.0),
            renzora::string_field!("Partial Bone", Ragdoll, bone),
            renzora::float_field!("Get Up Time", Ragdoll, get_up_time, 0.01, 0.0, 10.0),
        ],
    });
}
