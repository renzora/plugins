//! Video Effects: things to add. Titles and solids, transitions, and
//! ready-made looks.

use bevy::prelude::*;
use renzora::ui::font::EmberFonts;
use renzora::ui::theme::{accent, text_muted};
use renzora::ui::widgets::section;

use super::*;
use crate::model::Ease;

/// The ready-made titles, each a clip with its text styled, placed and, for
/// some, animated.
const TITLES: [&str; 6] = ["Plain title", "Lower third", "Big and bold", "Subtitle", "Pop in", "Rolling credits"];

pub fn build(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let root = panel_root(commands, "video-effects-panel");
    commands.entity(root).entry::<Node>().and_modify(|mut n| n.height = Val::Auto);

    let (titles, sec) = section(commands, fonts, "text-t", "Titles", accent());
    let b = body(commands);
    let items: Vec<(&str, Act)> = TITLES.iter().enumerate().map(|(i, n)| (*n, Act::AddTitle(i))).collect();
    let kids = [button_grid(commands, fonts, &items), note(commands, fonts, "Added at the playhead. Change the words in Video Clip.")];
    commands.entity(b).add_children(&kids);
    commands.entity(sec).add_child(b);

    let (layers, sec) = section(commands, fonts, "stack", "Layers", accent());
    let b = body(commands);
    let kids = [
        button_grid(commands, fonts, &[("Solid colour", Act::AddSolid), ("Adjustment", Act::AddAdjustment)]),
        note(commands, fonts, "An adjustment has no picture: its colour and blur apply to everything under it."),
    ];
    commands.entity(b).add_children(&kids);
    commands.entity(sec).add_child(b);

    let (transitions, sec) = section(commands, fonts, "intersect", "Transitions", accent());
    let b = body(commands);
    let items: Vec<(&str, Act)> = TransitionKind::ALL.iter().map(|k| (k.name(), Act::Transition(*k))).collect();
    let kids = [
        note(commands, fonts, "Select the clip that should come in with it, or none for the cut nearest the playhead."),
        button_grid(commands, fonts, &items),
    ];
    commands.entity(b).add_children(&kids);
    commands.entity(sec).add_child(b);

    let (looks_root, sec) = section(commands, fonts, "sparkle", "Looks", accent());
    let b = body(commands);
    let looks = looks();
    let items: Vec<(&str, Act)> = looks.iter().enumerate().map(|(i, l)| (l.0, Act::Look(i))).collect();
    let kids = [button_grid(commands, fonts, &items), note(commands, fonts, "A starting point for the selected clips. Adjust it under Colour in Video Clip.")];
    commands.entity(b).add_children(&kids);
    commands.entity(sec).add_child(b);

    commands.entity(root).add_children(&[titles, layers, transitions, looks_root]);
    root
}

pub(super) fn note(commands: &mut Commands, fonts: &EmberFonts, text: &str) -> Entity {
    label(commands, fonts, text, SMALL, text_muted())
}

pub fn add_title(e: &mut Editor, which: usize, frame: i64) {
    let d = &e.doc;
    let h = d.height as f32;
    let (len, fade) = (d.default_len(), d.frames(0.4));
    let base = Title { size: (h * 0.09).round(), ..Title::default() };
    let mut c = Clip { start: frame, len, fade_in: fade, fade_out: fade, ..Clip::default() };
    let title = match which {
        1 => {
            c.y = Param::new((h * 0.34).round());
            // Slides in from the left as it fades.
            let to = -(d.width as f32 * 0.24).round();
            c.x.set_key(0, to - h * 0.12);
            c.x.set_key(fade.max(1), to);
            Title { text: "Name\nWhat they do".into(), size: (h * 0.052).round(), align: Align::Left, box_opacity: 0.6, shadow: 0.0, ..base }
        }
        2 => Title { text: "BIG AND BOLD".into(), size: (h * 0.17).round(), outline: (h * 0.008).round(), ..base },
        3 => {
            c.y = Param::new((h * 0.4).round());
            (c.fade_in, c.fade_out) = (0, 0);
            Title { text: "What is being said".into(), size: (h * 0.05).round(), outline: (h * 0.003).max(1.0).round(), ..base }
        }
        4 => {
            let t = d.frames(0.18).max(2);
            c.scale.set_key(0, 0.2);
            c.scale.set_key(t, 1.15);
            c.scale.set_key(t * 2, 1.0);
            c.fade_in = 0;
            Title { text: "Pop!".into(), size: (h * 0.15).round(), ..base }
        }
        5 => {
            c.len = d.frames(12.0);
            (c.fade_in, c.fade_out) = (0, 0);
            // From under the frame to over it, at one speed.
            for (t, y) in [(0, h * 0.95), (c.len - 1, -h * 0.95)] {
                c.y.set_key(t, y);
            }
            for k in &mut c.y.keys {
                k.ease = Ease::Linear;
            }
            Title { text: "Directed by\nYour Name\n\nMusic by\nSomeone Else\n\nMade in Renzora".into(), size: (h * 0.06).round(), line_spacing: 1.4, ..base }
        }
        _ => base,
    };
    c.name = TITLES.get(which).copied().unwrap_or("Title").into();
    c.content = Content::Title(title);
    e.add_made("add title", c);
}
