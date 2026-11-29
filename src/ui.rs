//! Drawing the controls. Views paint into a `Canvas`, which remembers what can be pointed at; the
//! app looks the mouse up there. Nothing here talks to a window.

use crate::gfx::{Align, R, Surface, Wrap, bold, display, measure, r, text};
use crate::images;
use crate::model::Account;
use crate::store::Store;
use crate::theme::{Theme, soft};
use std::path::Path;

/// Everything that can be pointed at.
#[derive(Clone, PartialEq, Debug)]
pub enum Id {
    /// Takes the mouse so nothing behind it gets it.
    Block,
    Settings,
    Minimize,
    Close,
    Back,
    Card(String),
    Switch(String),
    More(String),
    /// Something with only a tooltip, on an account's card.
    Info(String),
    Scroll,
    Filter(Option<String>),
    Add,
    CancelAdd,
    LaunchToggle,
    Toast,
    Scrim,
    Field(usize),
    Swatch(usize),
    Suggest(String),
    Save,
    Cancel,
    AskRemove,
    Keep,
    Remove,
    Toggle(Opt),
    Theme(u8),
    Hotkey,
    Update,
    OpenFolder,
    QuickRow(String),
    QuickSearch,
    OpenMain,
}

/// The on/off settings.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Opt {
    LaunchLeague,
    Startup,
    CloseToTray,
    Compact,
    AutoUpdate,
    Recent,
    Decay,
    Penalty,
    Streak,
    LpDelta,
    Spark,
    Age,
}

pub struct Hot {
    pub area: R,
    pub id: Id,
    pub tip: String,
}

pub struct Canvas<'a> {
    pub s: &'a Surface,
    pub t: Theme,
    pub hits: Vec<Hot>,
    /// What the mouse is on, from the last frame.
    pub hover: Option<Id>,
    /// How far round the spinners are, in steps of an eighth.
    pub spin: usize,
    /// A spinner was drawn, so the window has to keep animating.
    pub spinning: bool,
    /// Pointing is limited to this while a scrolled list is drawn.
    pub clip: Option<R>,
}

pub const PILL: f32 = 20.0;

impl<'a> Canvas<'a> {
    pub fn new(s: &'a Surface, t: Theme, hover: Option<Id>, spin: usize) -> Canvas<'a> {
        Canvas { s, t, hits: Vec::new(), hover, spin, spinning: false, clip: None }
    }

    pub fn hot(&mut self, area: R, id: Id) {
        self.tip(area, id, String::new())
    }

    pub fn tip(&mut self, area: R, id: Id, tip: String) {
        let area = self.clip.map_or(area, |c| area.intersect(c));
        if area.w > 0.0 && area.h > 0.0 {
            self.hits.push(Hot { area, id, tip });
        }
    }

    pub fn is_hover(&self, id: &Id) -> bool {
        self.hover.as_ref() == Some(id)
    }

    /// A rounded label. Returns its width.
    pub fn badge(&mut self, x: f32, y: f32, icon: &str, label: &str, colour: u32, fill: u32) -> f32 {
        let w = badge_width(icon, label);
        self.s.fill(r(x, y, w, PILL), 6.0, fill);
        let mut at = x + 7.0;
        if !icon.is_empty() {
            self.s.glyph(icon, r(at, y, 11.0, PILL), 10.0, colour);
            at += 15.0;
        }
        self.s.text(label, r(at, y, x + w - at, PILL), text(11.5), colour, Align::Left);
        w
    }

    pub fn button(&mut self, area: R, id: Id, label: &str, style: Style) {
        let t = self.t;
        let over = self.is_hover(&id);
        let (fill, colour) = match style {
            Style::Primary => (if over { t.accent & 0x00FF_FFFF | 0xE000_0000 } else { t.accent }, t.on_accent),
            Style::Secondary => (if over { t.selected } else { t.panel }, t.fg),
            Style::Danger => (if over { t.bad & 0x00FF_FFFF | 0xE000_0000 } else { t.bad }, 0xFFFF_FFFF),
            Style::Link => (if over { t.hover } else { 0 }, t.accent),
        };
        self.s.fill(area, 7.0, fill);
        if style == Style::Secondary {
            self.s.border(area, 7.0, t.line, 1.0);
        }
        self.s.text(label, area, bold(12.5), colour, Align::Center);
        self.hot(area, id);
    }

    pub fn icon_button(&mut self, area: R, id: Id, glyph: &str, tip: &str) {
        if self.is_hover(&id) {
            self.s.fill(area, 7.0, self.t.selected);
        }
        self.s.glyph(glyph, area, 13.0, self.t.muted);
        self.tip(area, id, tip.into());
    }

    pub fn toggle(&mut self, x: f32, y: f32, on: bool, id: Id) {
        let t = self.t;
        let area = r(x, y, 40.0, 20.0);
        if on {
            self.s.fill(area, 10.0, t.accent);
            self.s.circle(x + 30.0, y + 10.0, 6.0, t.on_accent);
        } else {
            self.s.border(area, 10.0, t.thumb, 1.5);
            self.s.circle(x + 10.0, y + 10.0, 5.0, t.muted);
        }
        self.hot(area, id);
    }

    pub fn chip(&mut self, x: f32, y: f32, label: &str, on: bool, id: Id) -> f32 {
        let t = self.t;
        let w = measure(label, text(12.0), 400.0, Wrap::Line).0 + 24.0;
        let area = r(x, y, w, 26.0);
        let fill = if on { t.accent_soft } else if self.is_hover(&id) { t.hover } else { 0 };
        self.s.panel(area, 13.0, fill, if on { t.accent } else { t.line });
        self.s.text(label, area, text(12.0), if on { t.fg } else { t.muted }, Align::Center);
        self.hot(area, id);
        w
    }

    pub fn keycap(&mut self, x: f32, y: f32, label: &str) -> f32 {
        let w = (measure(label, text(11.0), 200.0, Wrap::Line).0 + 12.0).max(20.0);
        self.s.panel(r(x, y, w, 19.0), 5.0, self.t.panel, self.t.line);
        self.s.text(label, r(x, y, w, 19.0), text(11.0), self.t.muted, Align::Center);
        w
    }

    pub fn spinner(&mut self, cx: f32, cy: f32, radius: f32) {
        for i in 0..8 {
            let a = i as f32 * std::f32::consts::TAU / 8.0;
            let age = (self.spin + 8 - i) % 8;
            let c = self.t.accent & 0x00FF_FFFF | ((255 - age * 30) as u32) << 24;
            self.s.circle(cx + radius * a.cos(), cy + radius * a.sin(), (radius / 4.5).clamp(1.2, 3.2), c);
        }
        self.spinning = true;
    }

    /// The account's picture, or its initial on its colour. With `dot`, a "signed in" mark.
    pub fn avatar(&mut self, a: &Account, dir: &Path, area: R, dot: bool) {
        let colour = a.colour();
        match images::file(&Store::icon_path(dir, &a.id), 96) {
            Some(img) => {
                self.s.cover(&img, area, area.w / 2.0);
                self.s.border(area, area.w / 2.0, 0xFF00_0000 | colour, 1.5);
            }
            None => {
                self.s.fill(area, area.w / 2.0, 0x3800_0000 | colour);
                self.s.border(area, area.w / 2.0, 0xFF00_0000 | colour, 1.5);
                self.s.text(&a.initial(), area, display(area.w * 0.42), 0xFF00_0000 | colour, Align::Center);
            }
        }
        if dot {
            let (x, y) = (area.right() - area.w * 0.14, area.bottom() - area.h * 0.14);
            self.s.circle(x, y, area.w * 0.15, self.t.bg);
            self.s.circle(x, y, area.w * 0.10, self.t.good);
        }
    }

    /// A floating box with a soft shadow.
    pub fn sheet(&mut self, area: R, radius: f32) {
        for i in 1..=6 {
            let d = i as f32 * 2.0;
            self.s.fill(r(area.x - d, area.y - d + 4.0, area.w + 2.0 * d, area.h + 2.0 * d), radius + d, 0x0A00_0000);
        }
        self.s.panel(area, radius, self.t.bg, self.t.line);
    }

    pub fn status_icon(&mut self, area: R, kind: crate::switcher::Kind) {
        use crate::switcher::Kind::*;
        let (colour, glyph) = match kind {
            Success => (self.t.good, "\u{E73E}"),
            Warning => (self.t.warn, "\u{E7BA}"),
            Error => (self.t.bad, "\u{E783}"),
            Info => (self.t.accent, "\u{E946}"),
        };
        self.s.fill(area, area.w / 2.0, soft(colour));
        self.s.glyph(glyph, area, area.w * 0.46, colour);
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Style {
    Primary,
    Secondary,
    Danger,
    Link,
}

pub fn badge_width(icon: &str, label: &str) -> f32 {
    measure(label, text(11.5), 400.0, Wrap::Line).0.ceil() + 14.0 + if icon.is_empty() { 0.0 } else { 15.0 }
}
