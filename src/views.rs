//! What the main window shows: the account list, the settings page, the edit sheet, the busy panel
//! and the toast. Painting only reads state (and notes content sizes back for scrolling).

use crate::gfx::{Align, R, Wrap, bold, display, measure, r, text};
use crate::images;
use crate::model::{Account, Time, tier_colour};
use crate::settings::Settings;
use crate::store::Store;
use crate::switcher::{Core, Outcome};
use crate::textbox::TextBox;
use crate::theme::soft;
use crate::ui::{Canvas, Id, Opt, PILL, Style, badge_width};

pub struct Editor {
    pub id: String,
    /// Nickname, note, tags.
    pub fields: [TextBox; 3],
    pub color: String,
    pub focus: usize,
    /// Asking whether to remove the account.
    pub confirm: bool,
}

/// The longest each field of the editor may be.
pub const LIMITS: [usize; 3] = [40, 140, 120];

#[derive(Default)]
pub struct MainState {
    pub scroll: f32,
    pub list_height: f32,
    pub content_height: f32,
    pub settings: bool,
    pub settings_scroll: f32,
    pub settings_height: f32,
    pub filter: Option<String>,
    pub editor: Option<Editor>,
    pub toast: Option<Outcome>,
    pub busy_step: String,
    pub recording: bool,
    pub hotkey_error: String,
    pub update_status: String,
    pub update_ready: bool,
    pub starts_with_windows: bool,
    pub can_register: bool,
    /// The account being dragged to a new place.
    pub dragging: Option<String>,
    pub caret: bool,
}

impl MainState {
    /// Clamps the scroll position of the page in front; true if there is anything to scroll.
    pub fn scroll_by(&mut self, delta: f32) -> bool {
        let (view, content, at) = if self.settings {
            (self.list_height, self.settings_height, &mut self.settings_scroll)
        } else {
            (self.list_height, self.content_height, &mut self.scroll)
        };
        let max = (content - view).max(0.0);
        *at = (*at + delta).clamp(0.0, max);
        max > 0.0
    }
}

/// Lays items out left to right, wrapping: (x, y) of each, and the height used.
fn flow(widths: &[f32], max: f32, gap: f32, line: f32) -> (Vec<(f32, f32)>, f32) {
    let (mut x, mut y) = (0.0, 0.0);
    let places = widths
        .iter()
        .map(|&w| {
            if x > 0.0 && x + w > max {
                (x, y) = (0.0, y + line);
            }
            let at = (x, y);
            x += w + gap;
            at
        })
        .collect();
    (places, if widths.is_empty() { 0.0 } else { y + line })
}

struct Badge {
    icon: &'static str,
    label: String,
    colour: u32,
    fill: u32,
    tip: String,
}

fn title_badges(c: &Canvas, a: &Account, active: bool, set: &Settings, now: Time) -> Vec<Badge> {
    let t = c.t;
    let mut out = Vec::new();
    if active {
        out.push(Badge { icon: "", label: "Signed in".into(), colour: t.good, fill: soft(t.good), tip: String::new() });
    }
    if a.needs_sign_in {
        let tip = "Its saved sign-in expired. Switch to it and sign in once with \"Stay signed in\" ticked.".into();
        out.push(Badge { icon: "", label: "Sign-in needed".into(), colour: t.warn, fill: soft(t.warn), tip });
    }
    if let Some(label) = a.penalty_text(now).filter(|_| set.show_penalty) {
        let colour = if a.penalty_severe { t.bad } else { t.warn };
        out.push(Badge { icon: "\u{E7BA}", label, colour, fill: soft(colour), tip: a.penalty_tip() });
    }
    out
}

fn rank_badges(c: &Canvas, a: &Account, active: bool, set: &Settings, now: Time) -> Vec<Badge> {
    let t = c.t;
    let mut out = Vec::new();
    if let Some(d) = a.lp_delta().filter(|_| set.show_lp_delta) {
        let colour = if d > 0 { t.good } else { t.bad };
        let session = if active { "this session" } else { "last session" };
        let sign = if d > 0 { "+" } else { "−" };
        out.push(Badge { icon: "", label: format!("{sign}{} LP", d.abs()), colour, fill: soft(colour), tip: format!("{sign}{} LP {session}", d.abs()) });
    }
    if let Some(s) = a.shown_streak().filter(|_| set.show_streak) {
        let (colour, icon) = if s > 0 { (t.good, "\u{E74A}") } else { (t.bad, "\u{E74B}") };
        let label = if s > 0 { format!("{s}W streak") } else { format!("{}L streak", -s) };
        out.push(Badge { icon, label, colour, fill: soft(colour), tip: "Current win/loss streak (all queues)".into() });
    }
    if set.show_decay && a.decay_days(now).is_some() {
        let urgent = a.decay_urgent(now);
        let (colour, fill) = if urgent { (t.warn, soft(t.warn)) } else { (t.muted, t.panel) };
        out.push(Badge { icon: "\u{E916}", label: a.decay_text(now), colour, fill, tip: a.decay_tip(now) });
    }
    out
}

fn draw_badge(c: &mut Canvas, x: f32, y: f32, b: &Badge, account: &str) {
    let w = c.badge(x, y, b.icon, &b.label, b.colour, b.fill);
    if !b.tip.is_empty() {
        c.tip(r(x, y, w, PILL), Id::Info(account.into()), b.tip.clone());
    }
}

/// One account as a full card at `area.y`. Returns its height.
fn card(c: &mut Canvas, x: f32, y: f32, width: f32, a: &Account, core: &Core, set: &Settings, now: Time, dragged: bool) -> f32 {
    let t = c.t;
    let active = core.active.as_deref() == Some(a.id.as_str());
    let busy = core.busy.as_deref() == Some(a.id.as_str());
    let tx = x + 70.0;
    let tw = (width - 70.0 - 92.0).max(120.0);

    // measure first: the background goes underneath
    let name = a.display_name();
    let name_width = measure(&name, display(15.5), 210.0_f32.min(tw), Wrap::Line).0.ceil() + 2.0;
    let titles = title_badges(c, a, active, set, now);
    let mut widths = vec![name_width];
    widths.extend(titles.iter().map(|b| badge_width(b.icon, &b.label)));
    let (title_at, title_height) = flow(&widths, tw, 8.0, 22.0);

    let mut tags_line: Vec<f32> = a.tags.iter().map(|tag| badge_width("", tag)).collect();
    let age = a.age_text(now).filter(|_| set.show_age);
    if let Some(age) = &age {
        tags_line.push(measure(age, text(11.5), tw, Wrap::Line).0.ceil() + 4.0);
    }
    let (tags_at, tags_height) = flow(&tags_line, tw, 5.0, 23.0);

    let info = a.show_riot_id() || !a.region().is_empty() || a.level.is_some();
    let flex = a.flex.as_ref().filter(|f| f.ranked());
    let spark = a.spark().filter(|_| set.show_spark);
    let extras = rank_badges(c, a, active, set, now);
    let mut extra_widths: Vec<f32> = spark.iter().map(|_| 98.0).collect();
    extra_widths.extend(extras.iter().map(|b| badge_width(b.icon, &b.label)));
    let (extra_at, extra_height) = flow(&extra_widths, width - 82.0 - 50.0, 5.0, 24.0);
    let recent = set.show_recent && !a.recent.is_empty();
    let note_height = if a.note.is_empty() { 0.0 } else { measure(&a.note, text(12.0), tw, Wrap::Words).1.min(34.0).ceil() };

    let parts = [
        title_height,
        if info { 24.0 } else { 0.0 },
        if a.solo.is_some() { 24.0 } else { 0.0 },
        if flex.is_some() { 20.0 } else { 0.0 },
        if extra_height > 0.0 { extra_height + 4.0 } else { 0.0 },
        if recent { 37.0 } else { 0.0 },
        if note_height > 0.0 { note_height + 6.0 } else { 0.0 },
        if tags_height > 0.0 { tags_height + 5.0 } else { 0.0 },
    ];
    let height = parts.iter().sum::<f32>().max(46.0) + 22.0;
    let area = r(x, y, width, height);
    let over = matches!(&c.hover, Some(Id::Card(i) | Id::Switch(i) | Id::More(i) | Id::Info(i)) if *i == a.id);
    if dragged {
        c.s.push_opacity(0.45);
    }
    c.s.panel(area, 12.0, if active { t.accent_soft } else { t.card }, if active || dragged { t.accent } else if over { t.thumb } else { t.line });
    c.hot(area, Id::Card(a.id.clone()));

    c.avatar(a, &core.store.dir, r(x + 12.0, y + 11.0, 46.0, 46.0), active);
    let mut at = y + 11.0;
    for (i, (bx, by)) in title_at.iter().enumerate() {
        if i == 0 {
            c.s.text(&name, r(tx, at, name_width, 22.0), display(15.5), t.fg, Align::Left);
        } else {
            draw_badge(c, tx + bx, at + by + 1.0, &titles[i - 1], &a.id);
        }
    }
    at += parts[0];

    if info {
        let mut ix = tx;
        if a.show_riot_id() {
            let id = a.riot_id();
            let w = measure(&id, text(12.5), 170.0, Wrap::Line).0.ceil() + 2.0;
            c.s.text(&id, r(ix, at + 2.0, w, PILL), text(12.5), t.muted, Align::Left);
            ix += w + 8.0;
        }
        for label in [a.region(), a.level.map_or_else(String::new, |l| format!("Lv {l}"))].iter().filter(|s| !s.is_empty()) {
            ix += c.badge(ix, at + 2.0, "", label, t.muted, t.panel) + 5.0;
        }
        at += parts[1];
    }

    if let Some(solo) = &a.solo {
        let colour = 0xFF00_0000 | tier_colour(&solo.tier);
        c.s.circle(tx + 5.0, at + 13.0, 4.0, colour);
        let line = solo.short();
        let w = measure(&line, bold(12.5), tw, Wrap::Line).0.ceil() + 2.0;
        c.s.text(&line, r(tx + 15.0, at + 3.0, w, PILL), bold(12.5), colour, Align::Left);
        c.s.text("Solo", r(tx + 20.0 + w, at + 3.0, 40.0, PILL), text(11.5), t.muted, Align::Left);
        c.tip(r(tx + 15.0, at + 3.0, w, PILL), Id::Info(a.id.clone()), solo.record());
        at += parts[2];
    }
    if let Some(flex) = flex {
        let line = format!("{}  Flex", flex.short());
        let w = measure(&line, text(12.0), tw, Wrap::Line).0.ceil() + 2.0;
        c.s.text(&line, r(tx + 15.0, at, w, PILL), text(12.0), t.muted, Align::Left);
        c.tip(r(tx + 15.0, at, w, PILL), Id::Info(a.id.clone()), flex.record());
        at += parts[3];
    }

    if extra_height > 0.0 {
        let mut skip = 0;
        if let Some(values) = &spark {
            let (low, high) = (values.iter().copied().min().unwrap_or(0), values.iter().copied().max().unwrap_or(0));
            let range = (high - low).max(40) as f32;
            let point = |i: usize| (tx + i as f32 * 96.0 / (values.len() - 1) as f32, at + 4.0 + 20.0 - (values[i] - low) as f32 / range * 18.0 + 1.0);
            let colour = 0xE600_0000 | tier_colour(a.solo.as_ref().map_or("", |s| &s.tier));
            for i in 1..values.len() {
                c.s.line(point(i - 1), point(i), colour, 1.6);
            }
            c.tip(r(tx, at + 4.0, 96.0, 22.0), Id::Info(a.id.clone()), a.spark_tip());
            skip = 1;
        }
        for (b, (bx, by)) in extras.iter().zip(extra_at.iter().skip(skip)) {
            draw_badge(c, tx + bx, at + by + 6.0, b, &a.id);
        }
        at += parts[4];
    }

    if recent {
        for (i, g) in a.recent.iter().take(5).enumerate() {
            let gx = tx + i as f32 * 29.0;
            let tile = r(gx, at + 4.0, 24.0, 24.0);
            c.s.fill(tile, 6.0, t.panel);
            if let Some(img) = images::file(&Store::champion_path(&core.store.dir, g.champion_id), 48) {
                if g.remake {
                    c.s.push_opacity(0.45);
                }
                c.s.cover(&img, tile, 6.0);
                if g.remake {
                    c.s.pop_layer();
                }
            }
            let bar = if g.remake { t.muted } else if g.win { t.good } else { t.bad };
            c.s.fill(r(gx + 3.0, at + 31.0, 18.0, 3.0), 1.5, bar);
            c.tip(r(gx, at + 4.0, 24.0, 30.0), Id::Info(a.id.clone()), g.tip(now));
        }
        at += parts[5];
    }
    if note_height > 0.0 {
        c.s.push_clip(r(tx, at + 4.0, tw, note_height));
        c.s.paragraph(&a.note, r(tx, at + 4.0, tw, note_height), text(12.0), t.muted, Align::Left);
        c.s.pop_clip();
        at += parts[6];
    }
    if tags_height > 0.0 {
        for (i, (bx, by)) in tags_at.iter().enumerate() {
            let (px, py) = (tx + bx, at + 5.0 + by);
            match (a.tags.get(i), &age) {
                (Some(tag), _) => {
                    c.badge(px, py, "", tag, t.fg, t.accent_soft);
                }
                (None, Some(age)) => {
                    let area = r(px, py, tags_line[i], PILL);
                    c.s.text(age, area, text(11.5), if a.stale(now) { t.warn } else { t.muted }, Align::Left);
                    let tip = if a.stale(now) {
                        "This saved sign-in hasn't been used in a while, so Riot may ask for the password again. Switching to it refreshes it."
                    } else {
                        "Refreshed every time you play on this account."
                    };
                    c.tip(area, Id::Info(a.id.clone()), tip.into());
                }
                _ => {}
            }
        }
    }

    // the right-hand column
    let middle = y + height / 2.0;
    c.icon_button(r(x + width - 40.0, middle - 14.0, 28.0, 28.0), Id::More(a.id.clone()), "\u{E712}", "More");
    if busy {
        c.spinner(x + width - 58.0, middle, 8.0);
    } else if over && !active {
        c.button(r(x + width - 108.0, middle - 15.0, 64.0, 30.0), Id::Switch(a.id.clone()), "Switch", Style::Primary);
    }
    if dragged {
        c.s.pop_layer();
    }
    height
}

/// One slim line per account.
fn row(c: &mut Canvas, x: f32, y: f32, width: f32, a: &Account, core: &Core, set: &Settings, now: Time, dragged: bool) -> f32 {
    let t = c.t;
    let active = core.active.as_deref() == Some(a.id.as_str());
    let area = r(x, y, width, 44.0);
    let over = matches!(&c.hover, Some(Id::Card(i) | Id::More(i) | Id::Info(i)) if *i == a.id);
    if dragged {
        c.s.push_opacity(0.45);
    }
    c.s.panel(area, 9.0, if active { t.accent_soft } else { t.card }, if active || dragged { t.accent } else if over { t.thumb } else { t.line });
    c.tip(area, Id::Card(a.id.clone()), a.note.clone());
    c.avatar(a, &core.store.dir, r(x + 9.0, y + 7.0, 30.0, 30.0), active);

    // from the right: menu, spinner, badges, rank
    c.icon_button(r(x + width - 34.0, y + 9.0, 26.0, 26.0), Id::More(a.id.clone()), "\u{E712}", "More");
    let mut right = x + width - 40.0;
    if core.busy.as_deref() == Some(a.id.as_str()) {
        c.spinner(right - 8.0, y + 22.0, 7.0);
        right -= 22.0;
    }
    for b in rank_badges(c, a, active, set, now).iter().filter(|b| b.icon != "\u{E916}").rev() {
        let w = badge_width(b.icon, &b.label);
        right -= w;
        draw_badge(c, right, y + 12.0, b, &a.id);
        right -= 5.0;
    }
    if let Some(solo) = &a.solo {
        let line = solo.short();
        let w = measure(&line, bold(12.0), 200.0, Wrap::Line).0.ceil() + 2.0;
        right -= w;
        c.s.text(&line, r(right, y + 12.0, w, PILL), bold(12.0), 0xFF00_0000 | tier_colour(&solo.tier), Align::Left);
        right -= 8.0;
    }

    let mut at = x + 49.0;
    let name = a.display_name();
    let w = measure(&name, bold(13.5), (right - at).clamp(30.0, 150.0), Wrap::Line).0.ceil() + 2.0;
    c.s.text(&name, r(at, y + 12.0, w, PILL), bold(13.5), t.fg, Align::Left);
    at += w + 5.0;
    let region = a.region();
    let region_width = measure(&region, text(11.5), 80.0, Wrap::Line).0.ceil();
    if at + region_width < right {
        c.s.text(&region, r(at, y + 12.0, region_width + 2.0, PILL), text(11.5), t.muted, Align::Left);
        at += region_width + 8.0;
    }
    let marks = [
        a.needs_sign_in.then(|| ("\u{E783}", t.warn, "Sign-in needed".to_string())),
        a.penalty_text(now).filter(|_| set.show_penalty).map(|p| ("\u{E7BA}", t.bad, p)),
        (set.show_decay && a.decay_urgent(now)).then(|| ("\u{E916}", t.warn, a.decay_text(now))),
    ];
    for (glyph, colour, tip) in marks.into_iter().flatten() {
        if at + 14.0 < right {
            c.s.glyph(glyph, r(at, y + 12.0, 14.0, PILL), 11.0, colour);
            c.tip(r(at, y + 12.0, 14.0, PILL), Id::Info(a.id.clone()), tip);
            at += 20.0;
        }
    }
    if dragged {
        c.s.pop_layer();
    }
    44.0
}

fn scrollbar(c: &mut Canvas, view: R, content: f32, scroll: f32) {
    if content <= view.h {
        return;
    }
    let thumb = (view.h * view.h / content).max(30.0);
    let top = view.y + (view.h - thumb) * scroll / (content - view.h);
    let track = r(view.right() - 10.0, view.y, 10.0, view.h);
    c.s.fill(r(track.x + 3.0, top, 4.0, thumb), 2.0, c.t.thumb);
    c.hot(track, Id::Scroll);
}

fn window_buttons(c: &mut Canvas, w: f32, settings: bool) {
    let t = c.t;
    let mut buttons = vec![(Id::Close, "\u{E8BB}", ""), (Id::Minimize, "\u{E921}", "")];
    if settings {
        buttons.push((Id::Settings, "\u{E713}", "Settings"));
    }
    for (i, (id, glyph, tip)) in buttons.into_iter().enumerate() {
        let area = r(w - 46.0 * (i + 1) as f32, 0.0, 46.0, 32.0);
        let over = c.is_hover(&id);
        if over {
            c.s.fill(area, 0.0, if id == Id::Close { 0xFFE8_1123 } else { t.selected });
        }
        let colour = if over && id == Id::Close { 0xFFFF_FFFF } else { t.fg };
        c.s.glyph(glyph, area, if id == Id::Settings { 13.0 } else { 10.0 }, colour);
        c.tip(area, id, tip.into());
    }
}

fn banner(c: &mut Canvas, y: f32, w: f32, title: &str, body: &str, colour: u32, waiting: bool) -> f32 {
    let t = c.t;
    let body_width = w - 32.0 - 80.0;
    let body_height = measure(body, text(12.0), body_width, Wrap::Words).1.ceil();
    let height = body_height + 40.0;
    c.s.fill(r(16.0, y, w - 32.0, height), 10.0, colour);
    if waiting {
        c.spinner(37.0, y + 20.0, 7.0);
        c.icon_button(r(w - 50.0, y + 6.0, 28.0, 28.0), Id::CancelAdd, "\u{E711}", "Stop waiting");
    } else {
        c.s.glyph("\u{E7BA}", r(28.0, y + 11.0, 18.0, 18.0), 15.0, t.warn);
    }
    c.s.text(title, r(56.0, y + 10.0, body_width, 20.0), bold(13.0), t.fg, Align::Left);
    c.s.paragraph(body, r(56.0, y + 31.0, body_width, body_height), text(12.0), t.muted, Align::Left);
    height + 8.0
}

/// The whole main window.
pub fn main_window(c: &mut Canvas, w: f32, h: f32, core: &Core, set: &Settings, st: &mut MainState, now: Time) {
    if st.settings {
        settings_page(c, w, h, set, st);
    } else {
        list_page(c, w, h, core, set, st, now);
    }
    if let Some(target) = &core.busy {
        busy_panel(c, w, h, core, target, &st.busy_step);
    }
    if st.editor.is_some() {
        edit_sheet(c, w, h, core, st);
    }
    if let Some(toast) = &st.toast {
        let width = (w - 32.0).min(420.0);
        let body = if toast.message.is_empty() { 0.0 } else { measure(&toast.message, text(12.0), width - 62.0, Wrap::Words).1.ceil() };
        let title = measure(&toast.title, bold(13.0), width - 62.0, Wrap::Words).1.ceil();
        let height = (title + body + 24.0).max(48.0);
        let area = r((w - width) / 2.0, h - 70.0 - height, width, height);
        c.sheet(area, 12.0);
        c.status_icon(r(area.x + 14.0, area.y + 11.0, 26.0, 26.0), toast.kind);
        let top = area.y + (height - title - body) / 2.0;
        c.s.paragraph(&toast.title, r(area.x + 51.0, top, width - 62.0, title), bold(13.0), c.t.fg, Align::Left);
        c.s.paragraph(&toast.message, r(area.x + 51.0, top + title + 1.0, width - 62.0, body), text(12.0), c.t.muted, Align::Left);
        c.hot(area, Id::Toast);
    }
}

fn list_page(c: &mut Canvas, w: f32, h: f32, core: &Core, set: &Settings, st: &mut MainState, now: Time) {
    let t = c.t;
    if let Some(icon) = images::app_icon() {
        c.s.image(&icon, r(16.0, 13.0, 18.0, 18.0), 1.0);
    }
    c.s.text("RiftSwitch", r(43.0, 11.0, 140.0, 22.0), display(14.0), t.fg, Align::Left);
    window_buttons(c, w, true);

    let mut y = 48.0;
    if core.adding {
        y += banner(c, y, w, "Waiting for you to sign in", "Sign in in the Riot Client and tick Stay signed in. The account is saved as soon as you're in.", t.accent_soft, true);
    }
    if core.not_persistent && !core.adding {
        y += banner(c, y, w, "This sign-in can't be saved", "\"Stay signed in\" wasn't ticked. Use Add account and tick it when you sign in.", soft(t.warn), false);
    }
    let tags = core.store.all_tags();
    if st.filter.as_ref().is_some_and(|f| !tags.iter().any(|t| t.to_lowercase() == f.to_lowercase())) {
        st.filter = None;
    }
    let has = |a: &Account, tag: &str| a.tags.iter().any(|t| t.to_lowercase() == tag.to_lowercase());
    if !tags.is_empty() {
        let labels: Vec<(String, Option<String>)> = std::iter::once(("All".to_string(), None))
            .chain(tags.iter().map(|t| (format!("{t}  {}", core.store.accounts.iter().filter(|a| has(a, t)).count()), Some(t.clone()))))
            .collect();
        let widths: Vec<f32> = labels.iter().map(|(l, _)| measure(l, text(12.0), 400.0, Wrap::Line).0 + 24.0).collect();
        let (places, height) = flow(&widths, w - 32.0, 6.0, 31.0);
        for ((label, tag), (x, line)) in labels.into_iter().zip(places) {
            let on = st.filter.as_ref().map(|f| f.to_lowercase()) == tag.as_ref().map(|t| t.to_lowercase());
            c.chip(16.0 + x, y + line, &label, on, Id::Filter(tag));
        }
        y += height + 3.0;
    }

    let view = r(0.0, y, w, (h - 57.0 - y).max(0.0));
    st.list_height = view.h;
    st.scroll_by(0.0);
    if core.store.accounts.is_empty() {
        st.content_height = 0.0;
        if !core.adding {
            let (cx, cy) = (w / 2.0, view.y + view.h / 2.0);
            c.s.circle(cx, cy - 90.0, 42.0, t.accent_soft);
            c.s.glyph("\u{E8AB}", r(cx - 42.0, cy - 132.0, 84.0, 84.0), 34.0, t.accent);
            c.s.text("Add your first account", r(0.0, cy - 30.0, w, 28.0), display(19.0), t.fg, Align::Center);
            c.s.paragraph(
                "Sign in to each account once in the Riot Client with \"Stay signed in\" ticked. After that, switching takes one click. Your passwords are never stored.",
                r(cx - 160.0, cy + 6.0, 320.0, 70.0), text(13.0), t.muted, Align::Center,
            );
            c.button(r(cx - 64.0, cy + 90.0, 128.0, 34.0), Id::Add, "Add account", Style::Primary);
        }
    } else {
        c.s.push_clip(view);
        c.clip = Some(view);
        let mut at = view.y + 4.0 - st.scroll;
        for a in core.store.accounts.iter().filter(|a| st.filter.as_ref().is_none_or(|f| has(a, f))) {
            let dragged = st.dragging.as_deref() == Some(a.id.as_str());
            // off-screen cards are only measured, by drawing them into the clip
            let draw = if set.compact { row } else { card };
            let height = draw(c, 16.0, at, w - 32.0, a, core, set, now, dragged);
            at += height + if set.compact { 5.0 } else { 8.0 };
        }
        st.content_height = at + st.scroll - view.y;
        c.clip = None;
        c.s.pop_clip();
        scrollbar(c, view, st.content_height, st.scroll);
    }

    // footer
    let top = h - 57.0;
    c.s.fill(r(0.0, top, w, 1.0), 0.0, t.line);
    c.button(r(16.0, top + 13.0, 112.0, 31.0), Id::Add, "+  Add account", Style::Secondary);
    let label_width = measure("Open League", text(12.5), 120.0, Wrap::Line).0.ceil();
    let toggle = w - 56.0;
    c.s.text("Open League", r(toggle - label_width - 9.0, top + 18.0, label_width + 2.0, 20.0), text(12.5), t.muted, Align::Left);
    c.toggle(toggle, top + 18.0, set.launch_league, Id::LaunchToggle);
    let keys = set.hotkey_parts();
    let widths: Vec<f32> = keys.iter().map(|k| (measure(k, text(11.0), 200.0, Wrap::Line).0 + 12.0).max(20.0)).collect();
    let total = widths.iter().sum::<f32>() + 3.0 * (widths.len() - 1) as f32;
    let (from, to) = (136.0, toggle - label_width - 17.0);
    if total <= to - from {
        let mut x = ((w - total) / 2.0).clamp(from, to - total);
        c.tip(r(x, top + 19.0, total, 19.0), Id::Block, "Quick switcher, from anywhere".into());
        for key in keys {
            x += c.keycap(x, top + 19.0, &key) + 3.0;
        }
    }
}

fn busy_panel(c: &mut Canvas, w: f32, h: f32, core: &Core, target: &str, step: &str) {
    let t = c.t;
    c.s.fill(r(0.0, 0.0, w, h), 0.0, t.scrim);
    c.hot(r(0.0, 0.0, w, h), Id::Block);
    let account = core.store.find(target);
    let title = account.map_or_else(|| "Getting the sign-in screen ready".into(), |a| format!("Switching to {}", a.display_name()));
    let width = (measure(&title, display(16.0), w - 80.0, Wrap::Line).0.max(measure(step, text(13.0), w - 80.0, Wrap::Line).0) + 56.0).max(290.0).min(w - 24.0);
    let area = r((w - width) / 2.0, h / 2.0 - 90.0, width, 180.0);
    c.sheet(area, 16.0);
    c.spinner(w / 2.0, area.y + 58.0, 36.0);
    if let Some(a) = account {
        c.avatar(a, &core.store.dir, r(w / 2.0 - 26.0, area.y + 32.0, 52.0, 52.0), false);
    }
    c.s.text(&title, r(area.x + 14.0, area.y + 110.0, width - 28.0, 24.0), display(16.0), t.fg, Align::Center);
    c.s.text(step, r(area.x + 14.0, area.y + 138.0, width - 28.0, 22.0), text(13.0), t.muted, Align::Center);
}

fn edit_sheet(c: &mut Canvas, w: f32, h: f32, core: &Core, st: &mut MainState) {
    let t = c.t;
    let caret = st.caret;
    let Some(e) = st.editor.as_mut() else { return };
    let Some(a) = core.store.find(&e.id) else { return };
    c.s.fill(r(0.0, 0.0, w, h), 0.0, t.scrim);
    c.hot(r(0.0, 0.0, w, h), Id::Scrim);

    let current = crate::model::parse_tags(&e.fields[2].text());
    let suggestions: Vec<String> = core.store.all_tags().into_iter().filter(|tag| !current.iter().any(|x| x.to_lowercase() == tag.to_lowercase())).collect();
    let widths: Vec<f32> = suggestions.iter().map(|s| measure(&format!("+ {s}"), text(11.5), 300.0, Wrap::Line).0 + 18.0).collect();
    let (places, suggest_height) = flow(&widths, w - 40.0, 5.0, 28.0);
    let height = 420.0 + suggest_height;
    let top = (h - height).max(0.0);
    let area = r(0.0, top, w, h - top + 16.0);
    c.sheet(area, 16.0);
    c.hot(area, Id::Block);

    c.avatar(a, &core.store.dir, r(20.0, top + 18.0, 40.0, 40.0), false);
    c.s.text("Edit account", r(72.0, top + 18.0, w - 90.0, 22.0), display(16.0), t.fg, Align::Left);
    let who = if a.region().is_empty() { a.riot_id() } else { format!("{}  ·  {}", a.riot_id(), a.region()) };
    c.s.text(&who, r(72.0, top + 40.0, w - 90.0, 18.0), text(12.5), t.muted, Align::Left);

    let mut y = top + 76.0;
    let labels = ["Nickname", "Note", "Tags"];
    let hints = ["e.g. Main, Smurf, Duo account", "Anything to remember (shown on the card)", "e.g. Main, Smurf, EUW (separate with commas)"];
    for (i, field) in e.fields.iter_mut().enumerate() {
        // the colours sit between the nickname and the note
        if i == 1 {
            c.s.text("Color", r(20.0, y, 120.0, 18.0), text(12.0), t.muted, Align::Left);
            for (n, hex) in crate::model::PALETTE.iter().enumerate() {
                let colour = 0xFF00_0000 | u32::from_str_radix(&hex[1..], 16).unwrap_or(0x808080);
                let (cx, cy) = (32.0 + n as f32 * 34.0, y + 36.0);
                if e.color.eq_ignore_ascii_case(hex) {
                    c.s.circle(cx, cy, 14.0, t.fg);
                    c.s.circle(cx, cy, 12.0, t.bg);
                }
                c.s.circle(cx, cy, 10.0, colour);
                c.hot(r(cx - 15.0, cy - 15.0, 30.0, 30.0), Id::Swatch(n));
            }
            y += 62.0;
        }
        c.s.text(labels[i], r(20.0, y, 120.0, 18.0), text(12.0), t.muted, Align::Left);
        let area = r(20.0, y + 22.0, w - 40.0, 32.0);
        let focused = e.focus == i && !e.confirm;
        c.s.panel(area, 7.0, t.panel, if focused { t.accent } else { t.line });
        if field.is_empty() {
            c.s.text(hints[i], area.inset(9.0), text(13.0), t.muted, Align::Left);
        }
        field.draw(c.s, r(area.x + 9.0, area.y + 7.0, area.w - 18.0, 18.0), text(13.0), t.fg, t.accent_soft, focused && caret);
        c.hot(area, Id::Field(i));
        y += 66.0;
    }
    y -= 6.0;
    for ((tag, width), (x, line)) in suggestions.iter().zip(&widths).zip(places) {
        let area = r(20.0 + x, y + line, *width, 24.0);
        let id = Id::Suggest(tag.clone());
        c.s.panel(area, 7.0, if c.is_hover(&id) { t.selected } else { t.panel }, t.line);
        c.s.text(&format!("+ {tag}"), area, text(11.5), t.fg, Align::Center);
        c.hot(area, id);
    }

    let y = h - 54.0;
    if e.confirm {
        let question = format!("Remove {}? Its saved sign-in is deleted from this PC. Your Riot account isn't affected.", a.display_name());
        let box_area = r(20.0, y - 22.0, w - 40.0, 66.0);
        c.s.fill(box_area, 10.0, t.bg);
        c.s.fill(box_area, 10.0, soft(t.bad));
        c.s.paragraph(&question, r(32.0, y - 14.0, w - 40.0 - 180.0, 54.0), text(12.5), t.fg, Align::Left);
        c.button(r(w - 178.0, y - 5.0, 66.0, 30.0), Id::Keep, "Keep", Style::Secondary);
        c.button(r(w - 106.0, y - 5.0, 76.0, 30.0), Id::Remove, "Remove", Style::Danger);
    } else {
        c.button(r(14.0, y, 130.0, 32.0), Id::AskRemove, "Remove account", Style::Link);
        c.button(r(w - 190.0, y, 80.0, 32.0), Id::Cancel, "Cancel", Style::Secondary);
        c.button(r(w - 102.0, y, 82.0, 32.0), Id::Save, "Save", Style::Primary);
    }
}

fn settings_page(c: &mut Canvas, w: f32, h: f32, set: &Settings, st: &mut MainState) {
    let t = c.t;
    c.icon_button(r(8.0, 8.0, 28.0, 28.0), Id::Back, "\u{E72B}", "Back");
    c.s.text("Settings", r(44.0, 11.0, 120.0, 22.0), display(14.0), t.fg, Align::Left);
    window_buttons(c, w, false);

    let view = r(0.0, 44.0, w, h - 44.0);
    st.list_height = view.h;
    st.scroll_by(0.0);
    c.s.push_clip(view);
    c.clip = Some(view);
    let mut y = view.y + 4.0 - st.settings_scroll;
    let (x, width) = (20.0, w - 40.0);

    let section = |c: &mut Canvas, y: &mut f32, name: &str, first: bool| {
        *y += if first { 0.0 } else { 12.0 };
        c.s.text(name, r(x + 2.0, *y, width, 18.0), bold(12.0), c.t.accent, Align::Left);
        *y += 26.0;
    };
    // a row with a title, a hint, and room on the right for a control
    let row = |c: &mut Canvas, y: &mut f32, title: &str, hint: &str, control: f32| -> R {
        let text_width = width - 28.0 - control;
        let hint_height = if hint.is_empty() { 0.0 } else { measure(hint, text(12.0), text_width, Wrap::Words).1.ceil() + 2.0 };
        let area = r(x, *y, width, hint_height + 44.0);
        c.s.panel(area, 10.0, c.t.card, c.t.line);
        c.s.text(title, r(x + 14.0, *y + 12.0, text_width, 20.0), text(13.5), c.t.fg, Align::Left);
        c.s.paragraph(hint, r(x + 14.0, *y + 34.0, text_width, hint_height), text(12.0), c.t.muted, Align::Left);
        *y += area.h + 6.0;
        area
    };
    let switch = |c: &mut Canvas, y: &mut f32, title: &str, hint: &str, on: bool, opt: Opt| {
        let a = row(c, y, title, hint, 56.0);
        c.toggle(a.right() - 54.0, a.y + a.h / 2.0 - 10.0, on, Id::Toggle(opt));
    };

    section(c, &mut y, "SWITCHING", true);
    switch(c, &mut y, "Open League after switching", "Off: only the Riot Client opens, signed in to the account.", set.launch_league, Opt::LaunchLeague);
    let a = row(c, &mut y, "Quick switcher shortcut", "Opens a small account picker from anywhere. Press 1-9 or Enter to switch.", 140.0);
    let label = if st.recording { "Press keys…".to_string() } else { set.hotkey_text() };
    c.button(r(a.right() - 144.0, a.y + a.h / 2.0 - 16.0, 130.0, 32.0), Id::Hotkey, &label, Style::Secondary);
    if !st.hotkey_error.is_empty() {
        c.s.paragraph(&st.hotkey_error, r(x + 4.0, y, width, 34.0), text(12.0), t.bad, Align::Left);
        y += 36.0;
    }

    section(c, &mut y, "APP", false);
    switch(c, &mut y, "Start with Windows", if st.can_register { "Starts quietly in the tray so the shortcut always works." } else { "Not available in a build or test copy." }, st.starts_with_windows, Opt::Startup);
    switch(c, &mut y, "Keep running when closed", "Closing the window keeps RiftSwitch in the tray. Off: closing quits.", set.close_to_tray, Opt::CloseToTray);
    switch(c, &mut y, "Compact list", "One slim row per account, to see many at once.", set.compact, Opt::Compact);
    c.s.panel(r(x, y, width, 80.0), 10.0, t.card, t.line);
    c.s.text("Theme", r(x + 14.0, y + 12.0, 200.0, 20.0), text(13.5), t.fg, Align::Left);
    let mut cx = x + 14.0;
    for (value, name) in [(0, "Follow Windows"), (1, "Dark"), (2, "Light")] {
        cx += c.chip(cx, y + 42.0, name, set.theme == value, Id::Theme(value)) + 6.0;
    }
    y += 86.0;

    section(c, &mut y, "SHOW ON CARDS", false);
    for (title, hint, on, opt) in [
        ("Recent games", "Champion and win/loss of the last five games.", set.show_recent, Opt::Recent),
        ("Decay countdown", "Days until solo rank decays (Diamond and above).", set.show_decay, Opt::Decay),
        ("Penalties", "Queue lockout, low priority queue, ranked restrictions, dodge timer.", set.show_penalty, Opt::Penalty),
        ("Win/loss streak", "Wins or losses in a row.", set.show_streak, Opt::Streak),
        ("LP this session", "LP gained or lost since you signed in.", set.show_lp_delta, Opt::LpDelta),
        ("LP history graph", "Small line of solo rank over time.", set.show_spark, Opt::Spark),
        ("Sign-in age", "When each saved sign-in was last refreshed.", set.show_age, Opt::Age),
    ] {
        switch(c, &mut y, title, hint, on, opt);
    }

    section(c, &mut y, "UPDATES", false);
    switch(c, &mut y, "Update automatically", "Checks GitHub every few hours and installs while RiftSwitch is idle.", set.auto_update, Opt::AutoUpdate);
    let status = if st.update_status.is_empty() { "Updates come from GitHub." } else { &st.update_status };
    let a = row(c, &mut y, &format!("RiftSwitch {}", env!("CARGO_PKG_VERSION")), status, 124.0);
    c.button(r(a.right() - 126.0, a.y + a.h / 2.0 - 16.0, 112.0, 32.0), Id::Update, if st.update_ready { "Restart now" } else { "Check now" }, Style::Secondary);

    section(c, &mut y, "GOOD TO KNOW", false);
    let notes = [
        "Passwords are never stored. RiftSwitch keeps a copy of each account's \"Stay signed in\" session, encrypted so only your Windows user can read it.",
        "Don't use \"Sign out\" in the Riot Client. It ends the saved session on Riot's side, and you'd have to sign in to that account again. Switch with RiftSwitch instead.",
        "Ranks and levels fill in while League is open on an account.",
    ];
    let heights: Vec<f32> = notes.iter().map(|n| measure(n, text(12.0), width - 28.0, Wrap::Words).1.ceil()).collect();
    let box_height = heights.iter().sum::<f32>() + 8.0 * notes.len() as f32 + 50.0;
    c.s.panel(r(x, y, width, box_height), 10.0, t.card, t.line);
    let mut ny = y + 12.0;
    for (note, height) in notes.iter().zip(heights) {
        c.s.paragraph(note, r(x + 14.0, ny, width - 28.0, height), text(12.0), t.muted, Align::Left);
        ny += height + 8.0;
    }
    c.button(r(x + 8.0, ny, 220.0, 28.0), Id::OpenFolder, "Open RiftSwitch's data folder", Style::Link);
    y += box_height + 20.0;

    st.settings_height = y + st.settings_scroll - view.y;
    c.clip = None;
    c.s.pop_clip();
    scrollbar(c, view, st.settings_height, st.settings_scroll);
}
