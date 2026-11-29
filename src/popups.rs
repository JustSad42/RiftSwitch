//! The quick switcher, the "Starting League" pill and tooltips.

use crate::gfx::{Align, Wrap, bold, measure, r, text};
use crate::model::{Account, tier_colour};
use crate::switcher::{Core, Kind};
use crate::textbox::TextBox;
use crate::ui::{Canvas, Id, Style};

pub const QUICK_WIDTH: f32 = 420.0;
const ROW: f32 = 52.0;
const ROWS: usize = 8;

#[derive(Default)]
pub struct QuickState {
    pub search: TextBox,
    /// The highlighted row, among the matches.
    pub selected: usize,
    pub first: usize,
    /// The footer while switching or after: (None while running, else how it ended), and the text.
    pub status: Option<(Option<Kind>, String)>,
    pub switching: bool,
    pub caret: bool,
}

impl QuickState {
    pub fn matches<'a>(&self, core: &'a Core) -> Vec<&'a Account> {
        let q = self.search.text();
        core.store.accounts.iter().filter(|a| a.matches(&q)).collect()
    }

    /// Starts on the first account that isn't the one already signed in.
    pub fn reset_selection(&mut self, core: &Core) {
        let found = self.matches(core);
        self.selected = found.iter().position(|a| core.active.as_deref() != Some(a.id.as_str())).unwrap_or(0);
        self.first = 0;
        self.keep_visible(found.len());
    }

    pub fn keep_visible(&mut self, count: usize) {
        self.selected = self.selected.min(count.saturating_sub(1));
        self.first = self.first.min(self.selected).max((self.selected + 1).saturating_sub(ROWS)).min(count.saturating_sub(ROWS));
    }

    pub fn height(&self, core: &Core) -> f32 {
        let count = self.matches(core).len();
        let list = if count == 0 { 80.0 } else { count.min(ROWS) as f32 * ROW + 12.0 };
        52.0 + list + 40.0
    }
}

pub fn quick(c: &mut Canvas, core: &Core, st: &mut QuickState) {
    let t = c.t;
    let w = QUICK_WIDTH;
    let h = st.height(core);
    c.s.glyph("\u{E721}", r(18.0, 16.0, 18.0, 22.0), 14.0, t.muted);
    if st.search.is_empty() {
        c.s.text("Switch account…", r(46.0, 16.0, 300.0, 22.0), text(15.0), t.muted, Align::Left);
    }
    st.search.draw(c.s, r(44.0, 17.0, w - 64.0, 21.0), text(15.0), t.fg, t.accent_soft, st.caret);
    c.hot(r(40.0, 10.0, w - 54.0, 34.0), Id::QuickSearch);
    c.s.fill(r(0.0, 52.0, w, 1.0), 0.0, t.line);

    let found = st.matches(core);
    st.keep_visible(found.len());
    if found.is_empty() {
        let (title, hint) = if core.store.accounts.is_empty() { ("No accounts yet", "Open RiftSwitch to add one.") } else { ("No matches", "Try a nickname, Riot ID, tag or region.") };
        c.s.text(title, r(0.0, 70.0, w, 20.0), bold(13.0), t.fg, Align::Center);
        c.s.text(hint, r(0.0, 92.0, w, 20.0), text(13.0), t.muted, Align::Center);
    }
    for (line, (i, a)) in found.iter().enumerate().skip(st.first).take(ROWS).enumerate() {
        let y = 58.0 + line as f32 * ROW;
        let area = r(6.0, y, w - 12.0, ROW - 2.0);
        let id = Id::QuickRow(a.id.clone());
        let fill = if i == st.selected { t.selected } else if c.is_hover(&id) { t.hover } else { 0 };
        c.s.fill(area, 9.0, fill);
        c.hot(area, id);
        let slot = core.store.accounts.iter().position(|x| x.id == a.id).unwrap_or(9);
        if slot < 9 {
            c.keycap(16.0, y + 15.0, &(slot + 1).to_string());
        }
        let active = core.active.as_deref() == Some(a.id.as_str());
        c.avatar(a, &core.store.dir, r(46.0, y + 8.0, 34.0, 34.0), active);
        let rank_width = if a.solo.is_some() { 90.0 } else { 0.0 };
        let text_width = w - 12.0 - 91.0 - rank_width;
        let name = a.display_name();
        let name_width = measure(&name, bold(13.5), text_width, Wrap::Line).0.ceil() + 2.0;
        c.s.text(&name, r(91.0, y + 7.0, name_width, 19.0), bold(13.5), t.fg, Align::Left);
        let state = if a.needs_sign_in { Some(("  ·  sign-in needed", t.warn)) } else { active.then_some(("  ·  signed in", t.good)) };
        if let Some((label, colour)) = state {
            c.s.text(label, r(91.0 + name_width, y + 7.0, (text_width - name_width).max(0.0), 19.0), text(12.0), colour, Align::Left);
        }
        let sub = if a.region().is_empty() { a.riot_id() } else { format!("{}  ·  {}", a.riot_id(), a.region()) };
        c.s.text(&sub, r(91.0, y + 26.0, text_width, 17.0), text(12.0), t.muted, Align::Left);
        if let Some(solo) = &a.solo {
            let x = w - 18.0 - rank_width;
            c.s.text(&solo.tier_name(), r(x, y + 8.0, rank_width, 18.0), bold(12.0), 0xFF00_0000 | tier_colour(&solo.tier), Align::Right);
            c.s.text(&solo.lp_line(), r(x, y + 26.0, rank_width, 16.0), text(11.0), t.muted, Align::Right);
        }
    }

    let y = h - 40.0;
    c.s.fill(r(0.0, y, w, 1.0), 0.0, t.line);
    match &st.status {
        Some((None, message)) => {
            c.spinner(23.0, y + 20.0, 7.0);
            c.s.text(message, r(38.0, y + 10.0, w - 52.0, 20.0), text(12.5), t.fg, Align::Left);
        }
        Some((Some(kind), message)) => {
            c.status_icon(r(13.0, y + 10.0, 20.0, 20.0), *kind);
            c.s.text(message, r(40.0, y + 10.0, w - 54.0, 20.0), text(12.5), t.fg, Align::Left);
            c.tip(r(40.0, y + 10.0, w - 54.0, 20.0), Id::Block, message.clone());
        }
        None => {
            let mut x = 14.0;
            x += c.keycap(x, y + 11.0, "↑") + 3.0;
            x += c.keycap(x, y + 11.0, "↓") + 6.0;
            c.s.text("Select", r(x, y + 10.0, 50.0, 20.0), text(11.5), t.muted, Align::Left);
            x += 48.0;
            x += c.keycap(x, y + 11.0, "Enter") + 5.0;
            c.s.text("or", r(x, y + 10.0, 16.0, 20.0), text(11.5), t.muted, Align::Left);
            x += 18.0;
            x += c.keycap(x, y + 11.0, "1-9") + 6.0;
            c.s.text("Switch", r(x, y + 10.0, 50.0, 20.0), text(11.5), t.muted, Align::Left);
            c.button(r(w - 126.0, y + 6.0, 118.0, 28.0), Id::OpenMain, "Open RiftSwitch", Style::Link);
        }
    }
}

/// The "Starting League" pill.
pub struct Pill {
    pub account: Account,
    /// None while League is starting, then whether it did.
    pub done: Option<bool>,
    pub seconds: u64,
}

impl Pill {
    fn lines(&self) -> (String, String) {
        match self.done {
            None => {
                let wait = "Riot takes about 10 seconds".to_string();
                (format!("Starting League on {}", self.account.display_name()), if self.seconds == 0 { wait } else { format!("{wait} · {}s", self.seconds) })
            }
            Some(true) => ("League is open".into(), "Good luck on the Rift".into()),
            Some(false) => ("League didn't start".into(), "Press Play in the Riot Client".into()),
        }
    }

    fn text_width(&self) -> f32 {
        let (title, sub) = self.lines();
        measure(&title, bold(13.5), 400.0, Wrap::Line).0.max(measure(&sub, text(12.0), 400.0, Wrap::Line).0).ceil() + 2.0
    }

    /// Size including the shadow's margin.
    pub fn size(&self) -> (f32, f32) {
        (self.text_width() + 8.0 + 30.0 + 11.0 + 14.0 + 20.0 + 16.0 + 36.0, 44.0 + 36.0)
    }

    pub fn paint(&self, c: &mut Canvas, dir: &std::path::Path) {
        let t = c.t;
        let (w, h) = self.size();
        let area = r(18.0, 18.0, w - 36.0, h - 36.0);
        c.sheet(area, 22.0);
        c.avatar(&self.account, dir, r(area.x + 8.0, area.y + 7.0, 30.0, 30.0), false);
        let (title, sub) = self.lines();
        let x = area.x + 49.0;
        c.s.text(&title, r(x, area.y + 5.0, self.text_width(), 18.0), bold(13.5), t.fg, Align::Left);
        c.s.text(&sub, r(x, area.y + 23.0, self.text_width(), 16.0), text(12.0), t.muted, Align::Left);
        let status = area.right() - 24.0;
        match self.done {
            None => c.spinner(status, area.y + 22.0, 7.0),
            Some(true) => c.s.glyph("\u{E73E}", r(status - 10.0, area.y + 12.0, 20.0, 20.0), 14.0, t.good),
            Some(false) => {}
        }
    }
}

pub const TIP_WIDTH: f32 = 300.0;

pub fn tip_size(tip: &str) -> (f32, f32) {
    let (w, h) = measure(tip, text(12.0), TIP_WIDTH, Wrap::Words);
    (w.ceil() + 22.0, h.ceil() + 16.0)
}

pub fn tooltip(c: &mut Canvas, tip: &str) {
    let (w, h) = tip_size(tip);
    c.s.panel(r(0.0, 0.0, w, h), 7.0, c.t.bg, c.t.thumb);
    c.s.paragraph(tip, r(11.0, 8.0, w - 21.0, h - 14.0), text(12.0), c.t.fg, Align::Left);
}
