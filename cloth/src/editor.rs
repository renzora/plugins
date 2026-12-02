//! The Cloth Inspector section and its Add Component entry.
//!
//! `renzora::plugin!` compiles this only beside the editor, so a game build
//! carries none of it.

use bevy::prelude::*;
use renzora::{AppEditorExt, FieldDef, FieldType, FieldValue, InspectorEntry};

use crate::{Cloth, ClothPin};

pub(crate) fn register(app: &mut App) {
    app.register_inspector(cloth_entry());
}

fn cloth_entry() -> InspectorEntry {
    InspectorEntry {
        type_id: "cloth",
        display_name: "Cloth",
        icon: "flag",
        category: "physics",
        has_fn: |w, e| w.get::<Cloth>(e).is_some(),
        add_fn: Some(|w, e| {
            w.entity_mut(e).insert(Cloth::default());
        }),
        remove_fn: Some(|w, e| {
            w.entity_mut(e).remove::<(Cloth, crate::ClothState, Mesh3d)>();
        }),
        is_enabled_fn: None,
        set_enabled_fn: None,
        fields: vec![
            renzora::float_field!("Width", Cloth, width, 0.05, 0.1, 50.0),
            renzora::float_field!("Height", Cloth, height, 0.05, 0.1, 50.0),
            renzora::float_field!("Detail", Cloth, detail, 0.5, 1.0, 40.0),
            pin_field(),
            renzora::float_field!("Stiffness", Cloth, stiffness, 0.01, 0.0, 1.0),
            renzora::float_field!("Bend", Cloth, bend, 0.01, 0.0, 1.0),
            renzora::float_field!("Weight", Cloth, weight, 0.05, 0.0, 10.0),
            renzora::float_field!("Damping", Cloth, damping, 0.005, 0.0, 1.0),
            renzora::float_field!("Wind", Cloth, wind, 0.05, 0.0, 10.0),
            FieldDef::toggle_group(
                renzora::bool_field!("Collide", Cloth, collide),
                vec![
                    renzora::float_field!("Thickness", Cloth, thickness, 0.005, 0.0, 0.5),
                    renzora::int_field!("Collides With", Cloth, collides_with, u32, 1.0, 0.0, 4294967295.0),
                ],
            ),
            renzora::int_field!("Iterations", Cloth, iterations, u32, 1.0, 1.0, 32.0),
        ],
    }
}

fn pin_field() -> FieldDef {
    FieldDef {
        name: "Pin",
        field_type: FieldType::Enum { options: ClothPin::LABELS },
        get_fn: |w, e| w.get::<Cloth>(e).map(|c| FieldValue::Enum(c.pin.label().to_string())),
        set_fn: |w, e, v| {
            if let (FieldValue::Enum(label), Some(mut c)) = (v, w.get_mut::<Cloth>(e)) {
                if let Some(pin) = ClothPin::from_label(&label) {
                    c.pin = pin;
                }
            }
        },
    }
}
