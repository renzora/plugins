//! The Recorder section on the Settings overlay's Plugins tab, and the file it
//! is saved to.

use bevy::prelude::*;
use renzora::serde_json::{self, json, Value};
use renzora::ui::font::{ui_font, EmberFonts};
use renzora::ui::reactive::tracked::bind_2way;
use renzora::ui::reactive::Rx;
use renzora::ui::settings_sections::RegisterSettingsSection;
use renzora::ui::theme::*;
use renzora::ui::widgets::segmented;

use crate::{Config, Recorder};

pub(crate) fn register(app: &mut App) {
    app.register_settings_section("recorder", "Recorder", "record", build);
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

    let w = segmented(commands, &fonts.ui, &["Window", "Viewport"], 0);
    bind(commands, w, |c| c.source, |c, v| c.source = v);
    row(
        commands,
        fonts,
        root,
        "Source",
        "Window records the whole editor, for tutorials. Viewport records only the scene, at its render resolution.",
        w,
    );

    let w = segmented(commands, &fonts.ui, &["24", "30", "60"], 1);
    bind(commands, w, |c| c.fps, |c, v| c.fps = v);
    row(commands, fonts, root, "Frame rate", "Frames per second of the video.", w);

    let w = segmented(commands, &fonts.ui, &["MP4", "PNG sequence"], 0);
    bind(commands, w, |c| c.format, |c, v| c.format = v);
    row(
        commands,
        fonts,
        root,
        "Format",
        "MP4 needs ffmpeg on your PATH; without it a recording falls back to PNG frames.",
        w,
    );

    let note = commands
        .spawn((
            Text::new(
                "Start and stop with F9, the record button in the top bar, or the timer in the status bar. \
                 Recordings are saved to the project's recordings folder. Changes apply to the next recording."
                    .to_string(),
            ),
            ui_font(&fonts.ui, 9.5),
            TextColor(rgb(text_muted())),
        ))
        .id();
    commands.entity(root).add_child(note);

    root
}

/// Bind a widget both ways to one field of the config, saving on every edit.
fn bind(commands: &mut Commands, widget: Entity, get: fn(&Config) -> usize, set: fn(&mut Config, usize)) {
    bind_2way::<usize, _, _>(
        commands,
        widget,
        // Read through the `Rx` so the widget subscribes to the value it shows.
        move |rx: &Rx| rx.get_resource::<Recorder>().map(|r| get(&r.config)).unwrap_or_default(),
        move |w: &mut World, v: &usize| {
            let Some(mut r) = w.get_resource_mut::<Recorder>() else { return };
            set(&mut r.config, *v);
            save_config(&r.config);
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

/// `%APPDATA%/renzora/recorder.json` on Windows, `~/.config/renzora/`
/// elsewhere.
fn config_path() -> Option<std::path::PathBuf> {
    let base = if cfg!(windows) {
        std::path::PathBuf::from(std::env::var_os("APPDATA")?)
    } else {
        std::path::PathBuf::from(std::env::var_os("HOME")?).join(".config")
    };
    Some(base.join("renzora").join("recorder.json"))
}

pub(crate) fn load_config() -> Config {
    let d = Config::default();
    let Some(v) = config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return d;
    };
    let index = |k: &str, def: usize, max: usize| {
        v.get(k).and_then(Value::as_u64).map(|n| (n as usize).min(max)).unwrap_or(def)
    };
    Config {
        source: index("source", d.source, 1),
        fps: index("fps", d.fps, crate::FPS_CHOICES.len() - 1),
        format: index("format", d.format, 1),
    }
}

pub(crate) fn save_config(c: &Config) {
    let Some(path) = config_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let v = json!({ "source": c.source, "fps": c.fps, "format": c.format });
    if let Ok(text) = serde_json::to_string_pretty(&v) {
        let _ = std::fs::write(path, text);
    }
}
