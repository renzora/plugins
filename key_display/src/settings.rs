//! The Key Display section on the Settings overlay's Plugins tab, and the file
//! it is saved to.

use bevy::prelude::*;
use renzora::serde_json::{self, json, Value};
use renzora::ui::font::{ui_font, EmberFonts};
use renzora::ui::reactive::tracked::bind_2way;
use renzora::ui::reactive::Rx;
use renzora::ui::settings_sections::RegisterSettingsSection;
use renzora::ui::theme::*;
use renzora::ui::widgets::{dropdown, segmented, toggle_switch};

use crate::{Config, KeyDisplay};

pub(crate) fn register(app: &mut App) {
    app.register_settings_section("key_display", "Key Display", "keyboard", build);
}

fn build(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let root = commands
        .spawn(Node {
            width: Val::Percent(100.0),
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(10.0),
            ..default()
        })
        .id();

    let w = toggle_switch(commands, true);
    bind(commands, w, |c| c.enabled, |c, v| c.enabled = v);
    row(commands, fonts, root, "Show key display", "Toggle it from anywhere with F8 (rebind it under Shortcuts).", w);

    let w = dropdown(commands, fonts, &["Top left", "Top right", "Bottom left", "Bottom right"], 3);
    bind(commands, w, |c| c.corner, |c, v| c.corner = v);
    row(commands, fonts, root, "Corner", "Where the keys appear in the editor window.", w);

    let w = segmented(commands, &fonts.ui, &["Small", "Medium", "Large"], 1);
    bind(commands, w, |c| c.size, |c, v| c.size = v);
    row(commands, fonts, root, "Size", "Large reads best in a video scaled down for the web.", w);

    let w = toggle_switch(commands, false);
    bind(commands, w, |c| c.mouse, |c, v| c.mouse = v);
    row(commands, fonts, root, "Show mouse buttons", "Clicks too, with any modifier held: Ctrl + LMB.", w);

    let w = toggle_switch(commands, true);
    bind(commands, w, |c| c.hide_while_typing, |c, v| c.hide_while_typing = v);
    row(
        commands,
        fonts,
        root,
        "Hide while typing",
        "Plain letters typed into a text field stay hidden. Shortcuts with Ctrl or Alt still show.",
        w,
    );

    root
}

/// Bind a widget both ways to one field of the config, saving on every edit.
fn bind<T>(commands: &mut Commands, widget: Entity, get: fn(&Config) -> T, set: fn(&mut Config, T))
where
    T: PartialEq + Clone + Default + Send + Sync + 'static,
{
    bind_2way::<T, _, _>(
        commands,
        widget,
        // Read through the `Rx` so the widget subscribes to the value it shows.
        move |rx: &Rx| rx.get_resource::<KeyDisplay>().map(|k| get(&k.config)).unwrap_or_default(),
        move |w: &mut World, v: &T| {
            let Some(mut k) = w.get_resource_mut::<KeyDisplay>() else { return };
            set(&mut k.config, v.clone());
            k.dirty = true;
            save_config(&k.config);
        },
    );
}

fn row(commands: &mut Commands, fonts: &EmberFonts, parent: Entity, label: &str, description: &str, widget: Entity) {
    let row = commands
        .spawn(Node {
            width: Val::Percent(100.0),
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: Val::Px(10.0),
            ..default()
        })
        .id();
    let col = commands
        .spawn(Node { flex_direction: FlexDirection::Column, flex_grow: 1.0, flex_shrink: 1.0, ..default() })
        .id();
    let l = commands
        .spawn((Text::new(label.to_string()), ui_font(&fonts.ui, 11.5), TextColor(rgb(text_primary()))))
        .id();
    let d = commands
        .spawn((Text::new(description.to_string()), ui_font(&fonts.ui, 9.5), TextColor(rgb(text_muted()))))
        .id();
    commands.entity(col).add_children(&[l, d]);
    commands.entity(row).add_children(&[col, widget]);
    commands.entity(parent).add_child(row);
}

/// `%APPDATA%/renzora/key_display.json` on Windows, `~/.config/renzora/`
/// elsewhere: a preference of the person recording, not of the project.
fn config_path() -> Option<std::path::PathBuf> {
    let base = if cfg!(windows) {
        std::path::PathBuf::from(std::env::var_os("APPDATA")?)
    } else {
        std::path::PathBuf::from(std::env::var_os("HOME")?).join(".config")
    };
    Some(base.join("renzora").join("key_display.json"))
}

/// A missing file or a missing key takes that setting's default, so a config
/// written by an older version keeps working.
pub(crate) fn load_config() -> Config {
    let d = Config::default();
    let Some(v) = config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return d;
    };
    let flag = |k: &str, def: bool| v.get(k).and_then(Value::as_bool).unwrap_or(def);
    let index = |k: &str, def: usize, max: usize| {
        v.get(k).and_then(Value::as_u64).map(|n| (n as usize).min(max)).unwrap_or(def)
    };
    Config {
        enabled: flag("enabled", d.enabled),
        corner: index("corner", d.corner, 3),
        size: index("size", d.size, 2),
        mouse: flag("mouse", d.mouse),
        hide_while_typing: flag("hide_while_typing", d.hide_while_typing),
    }
}

pub(crate) fn save_config(c: &Config) {
    let Some(path) = config_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let v = json!({
        "enabled": c.enabled,
        "corner": c.corner,
        "size": c.size,
        "mouse": c.mouse,
        "hide_while_typing": c.hide_while_typing,
    });
    if let Ok(text) = serde_json::to_string_pretty(&v) {
        let _ = std::fs::write(path, text);
    }
}
