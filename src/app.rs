//! The windows and the message loop. One thread owns all of this; workers (the watcher, switches,
//! the updater) only `post` events.
//!
//! Windows calls that send messages back to us (showing a window, menus, releasing the mouse) are
//! queued with `later` and run once the app is no longer borrowed.

use crate::gfx::{R, Surface, r};
use crate::popups::{self, Pill, QUICK_WIDTH, QuickState};
use crate::settings::{self, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, Settings};
use crate::store::Store;
use crate::switcher::{Kind, Note, Outcome, Switcher, outcome};
use crate::textbox::{Clip, Did, TextBox};
use crate::theme::Theme;
use crate::ui::{Canvas, Hot, Id, Opt};
use crate::views::{self, Editor, LIMITS, MainState};
use crate::win::wide;
use crate::{images, model, shell, updater};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{PCWSTR, w};

pub enum Event {
    Note(Note),
    /// A switch or "add account" finished.
    Done(Outcome),
    Show,
    UpdateStatus,
    UpdateReady,
}

static QUEUE: Mutex<VecDeque<Event>> = Mutex::new(VecDeque::new());
/// The hidden main window, woken when something is queued.
static HOST: AtomicIsize = AtomicIsize::new(0);
/// A window is open (or an account is being added): look at the Riot Client every 2 s, not 5.
static FAST: AtomicBool = AtomicBool::new(false);

pub fn post(event: Event) {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push_back(event);
    let host = HOST.load(SeqCst);
    if host != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(host as _)), WM_APP, WPARAM(0), LPARAM(0));
        }
    }
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static LATER: RefCell<VecDeque<Box<dyn FnOnce()>>> = Default::default();
}

fn later(task: impl FnOnce() + 'static) {
    LATER.with(|l| l.borrow_mut().push_back(Box::new(task)));
}

/// Runs `f` on the app (unless it is in use further up the stack), then whatever it queued.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    let result = APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)));
    if result.is_some() {
        while let Some(task) = LATER.with(|l| l.borrow_mut().pop_front()) {
            task();
        }
    }
    result
}

const TIMER_SPIN: usize = 1;
const TIMER_CARET: usize = 2;
const TIMER_TOOLTIP: usize = 3;
const TIMER_TOAST: usize = 4;
const TIMER_MINUTE: usize = 5;
const TIMER_QUICK_HIDE: usize = 6;
const TIMER_PILL_SECOND: usize = 7;
const TIMER_PILL_HIDE: usize = 8;
const TIMER_UPDATE: usize = 9;
const HOTKEY: i32 = 1;
/// The message the tray icon sends.
pub const WM_TRAY: u32 = WM_APP + 1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Which {
    Main,
    Quick,
}

#[derive(Default)]
struct Window {
    hwnd: HWND,
    surface: Option<Surface>,
    scale: f32,
    hits: Vec<Hot>,
    hover: Option<Id>,
    mouse: (f32, f32),
}

impl Window {
    fn hit(&self, x: f32, y: f32) -> Option<&Hot> {
        self.hits.iter().rev().find(|h| h.area.contains(x, y))
    }
    fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }
    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
}

/// What the mouse button went down on.
struct Press {
    id: Id,
    at: (f32, f32),
}

struct App {
    sw: Arc<Switcher>,
    set: Settings,
    theme: Theme,
    host: HWND,
    main: Window,
    quick: Window,
    pill_window: HWND,
    tip_window: HWND,
    st: MainState,
    q: QuickState,
    pill: Option<Pill>,
    pill_since: Instant,
    spin: usize,
    poke: Sender<()>,
    pressed: Option<Press>,
    /// Dragging the scrollbar: (mouse y, scroll) where it started.
    scrolling: Option<(f32, f32)>,
    selecting: Option<usize>,
    clicks: (Instant, (f32, f32), u32),
}

struct Clipboard(HWND);

impl Clip for Clipboard {
    fn get(&mut self) -> Option<String> {
        shell::clipboard_text(self.0)
    }
    fn set(&mut self, text: &str) {
        shell::set_clipboard_text(self.0, text);
    }
}

fn key_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(i32::from(vk.0)) < 0 }
}

/// Keeps a field within its length after typing or pasting.
fn limit(field: &mut TextBox, max: usize) {
    let text = field.text();
    if text.chars().count() > max {
        field.set(&text.chars().take(max).collect::<String>());
    }
}

impl App {
    // ---------- windows ----------

    fn window(&mut self, which: Which) -> &mut Window {
        match which {
            Which::Main => &mut self.main,
            Which::Quick => &mut self.quick,
        }
    }

    fn repaint(&self) {
        self.main.invalidate();
        self.quick.invalidate();
    }

    fn update_polling(&mut self) {
        let fast = self.main.visible() || self.quick.visible() || self.sw.core().adding;
        if FAST.swap(fast, SeqCst) != fast && fast {
            let _ = self.poke.send(()); // look now
        }
    }

    fn show_main(&mut self) {
        self.hide_quick_later();
        let hwnd = self.main.hwnd;
        self.main.invalidate();
        later(move || {
            unsafe {
                let _ = ShowWindow(hwnd, if IsIconic(hwnd).as_bool() { SW_RESTORE } else { SW_SHOW });
            }
            shell::force_foreground(hwnd);
            with(App::update_polling);
        });
    }

    fn close_main(&mut self) {
        if !self.set.close_to_tray {
            return quit();
        }
        self.stop_recording();
        let hwnd = self.main.hwnd;
        // nothing worth keeping while hidden
        self.main.surface = None;
        images::forget();
        if !self.set.tray_tip_shown {
            self.set.tray_tip_shown = true;
            self.set.save();
            self.balloon("RiftSwitch is still running", &format!("Press {} or click the tray icon to switch accounts.", self.set.hotkey_text()), false);
        }
        later(move || {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            shell::hide_tooltip();
            with(|a| {
                a.update_polling();
                a.try_apply_update();
            });
        });
    }

    fn show_quick(&mut self) {
        self.q.switching = self.sw.core().busy.is_some();
        self.q.search.set("");
        self.q.status = self.q.switching.then(|| (None, "Switching…".to_string()));
        self.q.reset_selection(&self.sw.core());
        let (hwnd, height) = (self.quick.hwnd, self.q.height(&self.sw.core()));
        // upper part of the screen the mouse is on, like Windows search
        let (area, scale) = shell::cursor_monitor();
        let (w, h) = ((QUICK_WIDTH * scale) as i32, (height * scale) as i32);
        let x = area.left + (area.right - area.left - w) / 2;
        let y = area.top + ((area.bottom - area.top) as f32 * 0.22) as i32;
        self.quick.scale = scale;
        self.q.caret = true;
        later(move || {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_QUICK_HIDE);
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
                let _ = SetTimer(Some(hwnd), TIMER_CARET, 530, None);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            shell::force_foreground(hwnd);
            with(App::update_polling);
        });
    }

    fn hide_quick_later(&mut self) {
        if !self.quick.visible() {
            return;
        }
        let hwnd = self.quick.hwnd;
        self.quick.surface = None;
        later(move || {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_QUICK_HIDE);
                let _ = KillTimer(Some(hwnd), TIMER_CARET);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            shell::hide_tooltip();
            with(|a| {
                a.update_polling();
                a.try_apply_update();
            });
        });
    }

    /// The quick switcher's height follows what the search finds.
    fn size_quick(&mut self) {
        let (hwnd, scale) = (self.quick.hwnd, self.quick.scale);
        let height = (self.q.height(&self.sw.core()) * scale) as i32;
        self.quick.invalidate();
        later(move || unsafe {
            let _ = SetWindowPos(hwnd, None, 0, 0, (QUICK_WIDTH * scale) as i32, height, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        });
    }

    // ---------- telling the user ----------

    fn balloon(&self, title: &str, message: &str, warning: bool) {
        shell::balloon(self.host, title, message, warning);
    }

    fn toast(&mut self, o: Outcome) {
        let ms = if matches!(o.kind, Kind::Warning | Kind::Error) { 9000 } else { 4500 };
        self.st.toast = Some(o);
        unsafe {
            let _ = SetTimer(Some(self.main.hwnd), TIMER_TOAST, ms, None);
        }
        self.main.invalidate();
    }

    /// Shows a result in the main window if it's open, else in the quick switcher or by the tray.
    fn notify(&mut self, o: Outcome) {
        let main_open = self.main.visible() && !unsafe { IsIconic(self.main.hwnd).as_bool() };
        if main_open {
            self.toast(o);
        } else if self.quick.visible() {
            let message = if o.message.is_empty() { o.title.clone() } else { format!("{}. {}", o.title, o.message) };
            let ms = if o.kind == Kind::Success { 1600 } else { 6000 };
            self.q.status = Some((Some(o.kind), message));
            unsafe {
                let _ = SetTimer(Some(self.quick.hwnd), TIMER_QUICK_HIDE, ms, None);
            }
            self.quick.invalidate();
        } else {
            self.balloon(&o.title, &o.message, matches!(o.kind, Kind::Warning | Kind::Error));
        }
    }

    // ---------- actions ----------

    fn switch_to(&mut self, id: String) {
        let (sw, league) = (self.sw.clone(), self.set.launch_league);
        std::thread::spawn(move || post(Event::Done(sw.switch(&id, league))));
    }

    fn start_add(&mut self) {
        let sw = self.sw.clone();
        std::thread::spawn(move || {
            let result = sw.begin_add();
            if result.kind != Kind::Info {
                post(Event::Done(result));
            }
        });
    }

    fn pick(&mut self, id: String) {
        if self.q.switching {
            return;
        }
        let Some(name) = self.sw.core().store.find(&id).map(model::Account::display_name) else { return };
        self.q.switching = true;
        self.q.status = Some((None, format!("Switching to {name}…")));
        self.quick.invalidate();
        self.switch_to(id);
    }

    fn try_apply_update(&mut self) {
        let idle = self.sw.core().busy.is_none() && !self.main.visible() && !self.quick.visible();
        if idle && updater::ready() && updater::apply_and_restart(false) {
            quit();
        }
    }

    fn register_hotkey(&self, mods: u32, vk: u32) -> bool {
        unsafe {
            let _ = UnregisterHotKey(Some(self.host), HOTKEY);
            // a test copy must not take the real one's shortcut
            settings::test_copy() || RegisterHotKey(Some(self.host), HOTKEY, HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT, vk).is_ok()
        }
    }

    fn stop_recording(&mut self) {
        if std::mem::take(&mut self.st.recording) {
            self.register_hotkey(self.set.hotkey_modifiers, self.set.hotkey_key);
            self.main.invalidate();
        }
    }

    /// A key pressed while the shortcut button is listening.
    fn record(&mut self, vk: VIRTUAL_KEY) {
        if vk == VK_ESCAPE {
            return self.stop_recording();
        }
        if matches!(vk, VK_CONTROL | VK_MENU | VK_SHIFT | VK_LWIN | VK_RWIN | VK_LCONTROL | VK_RCONTROL | VK_LMENU | VK_RMENU | VK_LSHIFT | VK_RSHIFT) {
            return;
        }
        let mods = [(VK_CONTROL, MOD_CONTROL), (VK_MENU, MOD_ALT), (VK_SHIFT, MOD_SHIFT), (VK_LWIN, MOD_WIN), (VK_RWIN, MOD_WIN)]
            .into_iter()
            .filter(|(k, _)| key_down(*k))
            .fold(0, |all, (_, m)| all | m);
        let vk = u32::from(vk.0);
        if mods == 0 || mods == MOD_SHIFT {
            self.st.hotkey_error = "Use at least Ctrl, Alt or Win with the key.".into();
        } else if !self.register_hotkey(mods, vk) {
            self.st.hotkey_error = format!("{} is used by another app. Try another.", settings::hotkey_parts(mods, vk).join(" + "));
        } else {
            (self.set.hotkey_modifiers, self.set.hotkey_key) = (mods, vk);
            self.set.save();
            self.st.recording = false;
            self.st.hotkey_error.clear();
        }
        self.main.invalidate();
    }

    fn open_editor(&mut self, id: &str, remove: bool) {
        let core = self.sw.core();
        let Some(a) = core.store.find(id) else { return };
        let mut fields = [TextBox::new(false), TextBox::new(false), TextBox::new(false)];
        fields[0].set(&a.label);
        fields[1].set(&a.note);
        fields[2].set(&a.tags.join(", "));
        fields[0].select_all();
        self.st.editor = Some(Editor { id: a.id.clone(), fields, color: a.color.clone(), focus: 0, confirm: remove });
        self.st.caret = true;
        drop(core);
        unsafe {
            let _ = SetTimer(Some(self.main.hwnd), TIMER_CARET, 530, None);
        }
        self.main.invalidate();
    }

    fn close_editor(&mut self) {
        self.st.editor = None;
        unsafe {
            let _ = KillTimer(Some(self.main.hwnd), TIMER_CARET);
        }
        self.main.invalidate();
    }

    fn save_editor(&mut self) {
        if let Some(e) = &self.st.editor {
            let mut core = self.sw.core();
            if let Some(a) = core.store.find_mut(&e.id) {
                a.label = e.fields[0].text().trim().to_string();
                a.note = e.fields[1].text().trim().to_string();
                a.tags = model::parse_tags(&e.fields[2].text());
                if !e.color.is_empty() {
                    a.color.clone_from(&e.color);
                }
            }
            if let Err(e) = core.store.save() {
                crate::settings::log(&format!("couldn't save the account list: {e}"));
            }
        }
        self.close_editor();
    }

    fn open_settings(&mut self) {
        self.st.settings = true;
        self.st.settings_scroll = 0.0;
        self.st.hotkey_error.clear();
        self.st.starts_with_windows = settings::starts_with_windows();
        self.st.can_register = !settings::dev_build();
        self.main.invalidate();
    }

    fn toggle(&mut self, opt: Opt) {
        let s = &mut self.set;
        let flag = match opt {
            Opt::Startup => {
                if !settings::dev_build() {
                    settings::set_start_with_windows(!settings::starts_with_windows());
                }
                self.st.starts_with_windows = settings::starts_with_windows();
                return;
            }
            Opt::LaunchLeague => &mut s.launch_league,
            Opt::CloseToTray => &mut s.close_to_tray,
            Opt::Compact => &mut s.compact,
            Opt::AutoUpdate => &mut s.auto_update,
            Opt::Recent => &mut s.show_recent,
            Opt::Decay => &mut s.show_decay,
            Opt::Penalty => &mut s.show_penalty,
            Opt::Streak => &mut s.show_streak,
            Opt::LpDelta => &mut s.show_lp_delta,
            Opt::Spark => &mut s.show_spark,
            Opt::Age => &mut s.show_age,
        };
        *flag = !*flag;
        s.save();
    }

    fn activate(&mut self, id: Id) {
        match id {
            Id::Close => self.close_main(),
            Id::Minimize => {
                let hwnd = self.main.hwnd;
                later(move || unsafe {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                });
            }
            Id::Settings => self.open_settings(),
            Id::Back => {
                self.stop_recording();
                self.st.settings = false;
            }
            Id::Card(a) | Id::Switch(a) => self.switch_to(a),
            Id::More(a) => self.account_menu(a),
            Id::Filter(tag) => (self.st.filter, self.st.scroll) = (tag, 0.0),
            Id::Add => self.start_add(),
            Id::CancelAdd => self.sw.cancel_add(),
            Id::LaunchToggle => self.toggle(Opt::LaunchLeague),
            Id::Toast => self.st.toast = None,
            Id::Scrim | Id::Cancel => self.close_editor(),
            Id::Save => self.save_editor(),
            Id::Swatch(n) => {
                if let Some(e) = &mut self.st.editor {
                    e.color = model::PALETTE[n % model::PALETTE.len()].into();
                }
            }
            Id::Suggest(tag) => {
                if let Some(e) = &mut self.st.editor {
                    let mut tags = model::parse_tags(&e.fields[2].text());
                    tags.push(tag);
                    e.fields[2].set(&tags.join(", "));
                    limit(&mut e.fields[2], LIMITS[2]);
                }
            }
            Id::AskRemove | Id::Keep => {
                if let Some(e) = &mut self.st.editor {
                    e.confirm = id == Id::AskRemove;
                }
            }
            Id::Remove => {
                if let Some(e) = &self.st.editor {
                    let mut core = self.sw.core();
                    let name = core.store.find(&e.id).map(model::Account::display_name);
                    core.store.remove(&e.id);
                    drop(core);
                    if let Some(name) = name {
                        self.toast(outcome(Kind::Info, format!("Removed {name}"), ""));
                    }
                }
                self.close_editor();
            }
            Id::Toggle(opt) => self.toggle(opt),
            Id::Theme(choice) => {
                self.set.theme = choice;
                self.set.save();
                self.apply_theme();
            }
            Id::Hotkey => {
                if self.st.recording {
                    self.stop_recording();
                } else {
                    self.st.recording = true;
                    self.st.hotkey_error.clear();
                    unsafe {
                        let _ = UnregisterHotKey(Some(self.host), HOTKEY);
                    }
                }
            }
            Id::Update => {
                if updater::ready() {
                    if updater::apply_and_restart(true) {
                        quit();
                    }
                } else {
                    updater::check(true);
                }
            }
            Id::OpenFolder => {
                let dir = settings::data_dir();
                let _ = std::fs::create_dir_all(&dir);
                later(move || shell::open(&dir.to_string_lossy()));
            }
            Id::QuickRow(a) => self.pick(a),
            Id::OpenMain => self.show_main(),
            Id::Field(_) | Id::QuickSearch | Id::Block | Id::Info(_) | Id::Scroll => {}
        }
        self.repaint();
    }

    fn account_menu(&mut self, id: String) {
        let core = self.sw.core();
        let Some(index) = core.store.accounts.iter().position(|a| a.id == id) else { return };
        let a = &core.store.accounts[index];
        let active = core.active.as_deref() == Some(id.as_str());
        let mut lines = Vec::new();
        if !active {
            lines.push(shell::Line::item("Switch", Choice::Switch, core.busy.is_none()));
        }
        lines.push(shell::Line::item("Edit nickname, color, note", Choice::Edit, true));
        lines.push(shell::Line::item("Copy Riot ID", Choice::Copy, true));
        if !a.game_name.is_empty() && !a.platform.is_empty() {
            lines.push(shell::Line::Separator);
            for (n, (site, _)) in a.links().iter().enumerate() {
                lines.push(shell::Line::item(&format!("Open on {site}"), Choice::Link(n), true));
            }
        }
        lines.push(shell::Line::Separator);
        lines.push(shell::Line::item("Move up", Choice::Up, index > 0));
        lines.push(shell::Line::item("Move down", Choice::Down, index + 1 < core.store.accounts.len()));
        lines.push(shell::Line::Separator);
        lines.push(shell::Line::item("Remove", Choice::Remove, true));
        drop(core);
        let (hwnd, dark) = (self.main.hwnd, self.theme.dark);
        shell::hide_tooltip();
        later(move || {
            if let Some(choice) = shell::menu(hwnd, dark, lines) {
                with(|app| app.chose(id, choice));
            }
        });
    }

    fn chose(&mut self, id: String, choice: Choice) {
        let found = {
            let core = self.sw.core();
            core.store.accounts.iter().position(|a| a.id == id).map(|i| (i, core.store.accounts[i].riot_id(), core.store.accounts[i].links()))
        };
        let Some((index, riot_id, links)) = found else { return };
        match choice {
            Choice::Switch => self.switch_to(id),
            Choice::Edit => self.open_editor(&id, false),
            Choice::Remove => self.open_editor(&id, true),
            Choice::Copy => {
                if shell::set_clipboard_text(self.main.hwnd, &riot_id) {
                    self.toast(outcome(Kind::Success, "Riot ID copied", riot_id));
                }
            }
            Choice::Link(n) => {
                let url = links[n.min(2)].1.clone();
                later(move || shell::open(&url));
            }
            Choice::Up | Choice::Down => {
                let mut core = self.sw.core();
                let to = if matches!(choice, Choice::Up) { index.saturating_sub(1) } else { index + 1 };
                core.store.move_to(&id, to);
                let _ = core.store.save();
            }
        }
        self.repaint();
    }

    fn tray_menu(&mut self) {
        let core = self.sw.core();
        let mut lines = Vec::new();
        if let Some(v) = updater::ready_version() {
            lines.push(shell::Line::item(&format!("Restart to update to {v}"), TrayChoice::Update, true));
            lines.push(shell::Line::Separator);
        }
        for (i, a) in core.store.accounts.iter().enumerate() {
            let mut label = if a.show_riot_id() { format!("{}   ({})", a.display_name(), a.riot_id()) } else { a.display_name() };
            if i < 9 {
                label = format!("{}.  {label}", i + 1);
            }
            let checked = core.active.as_deref() == Some(a.id.as_str());
            lines.push(shell::Line::Item { label, choice: TrayChoice::Account(a.id.clone()), enabled: core.busy.is_none(), checked });
        }
        if !core.store.accounts.is_empty() {
            lines.push(shell::Line::Separator);
        }
        lines.push(shell::Line::item("Add account…", TrayChoice::Add, true));
        lines.push(shell::Line::item("Open RiftSwitch", TrayChoice::Open, true));
        lines.push(shell::Line::Item { label: "Start with Windows".into(), choice: TrayChoice::Startup, enabled: !settings::dev_build(), checked: settings::starts_with_windows() });
        lines.push(shell::Line::Separator);
        lines.push(shell::Line::item("Quit RiftSwitch", TrayChoice::Quit, true));
        drop(core);
        let (host, dark) = (self.host, self.theme.dark);
        later(move || {
            let Some(choice) = shell::menu(host, dark, lines) else { return };
            with(|app| match choice {
                TrayChoice::Account(id) => app.switch_to(id),
                TrayChoice::Add => {
                    app.show_main();
                    app.start_add();
                }
                TrayChoice::Open => app.show_main(),
                TrayChoice::Startup => app.toggle(Opt::Startup),
                TrayChoice::Update => {
                    if updater::apply_and_restart(false) {
                        quit();
                    }
                }
                TrayChoice::Quit => quit(),
            });
        });
    }

    fn apply_theme(&mut self) {
        self.theme = Theme::pick(self.set.theme);
        for hwnd in [self.main.hwnd, self.quick.hwnd] {
            let dark = self.theme.dark;
            later(move || style_window(hwnd, dark));
        }
        self.repaint();
    }

    // ---------- events from the workers ----------

    fn event(&mut self, event: Event) {
        match event {
            Event::Note(Note::Notice(o)) => self.notify(o),
            Event::Note(Note::Progress(line)) => {
                if self.quick.visible() && self.q.switching {
                    self.q.status = Some((None, line.clone()));
                }
                self.st.busy_step = line;
                self.repaint();
            }
            Event::Note(Note::Changed) => {
                images::forget();
                if self.sw.core().busy.is_none() {
                    self.st.busy_step.clear();
                }
                self.update_polling();
                self.repaint();
            }
            Event::Note(Note::LeagueStarting(id)) => {
                let Some(account) = self.sw.core().store.find(&id).cloned() else { return };
                self.pill = Some(Pill { account, done: None, seconds: 0 });
                self.pill_since = Instant::now();
                unsafe {
                    let _ = KillTimer(Some(self.host), TIMER_PILL_HIDE);
                    let _ = SetTimer(Some(self.host), TIMER_PILL_SECOND, 1000, None);
                    let _ = SetTimer(Some(self.host), TIMER_SPIN, 90, None);
                }
                self.draw_pill();
            }
            Event::Note(Note::LeagueStarted(ok)) => {
                if let Some(p) = &mut self.pill {
                    p.done = Some(ok);
                    unsafe {
                        let _ = KillTimer(Some(self.host), TIMER_PILL_SECOND);
                        let _ = KillTimer(Some(self.host), TIMER_SPIN);
                        let _ = SetTimer(Some(self.host), TIMER_PILL_HIDE, if ok { 2000 } else { 6000 }, None);
                    }
                    self.draw_pill();
                }
            }
            Event::Done(o) => {
                self.q.switching = false;
                self.notify(o);
                self.update_polling();
                self.repaint();
            }
            Event::Show => self.show_main(),
            Event::UpdateStatus | Event::UpdateReady => {
                self.st.update_status = updater::status();
                self.st.update_ready = updater::ready();
                self.main.invalidate();
                if self.set.auto_update {
                    self.try_apply_update();
                }
            }
        }
    }

    fn draw_pill(&mut self) {
        let Some(pill) = &self.pill else { return };
        let (area, scale) = shell::cursor_monitor();
        let (w, h) = pill.size();
        let Some(surface) = Surface::new((w * scale) as i32, (h * scale) as i32) else { return };
        let dir = self.sw.core().store.dir.clone();
        surface.begin(scale, 0);
        let mut c = Canvas::new(&surface, self.theme, None, self.spin);
        pill.paint(&mut c, &dir);
        surface.end();
        let at = POINT { x: area.left + (area.right - area.left - surface.w) / 2, y: area.top };
        let hwnd = self.pill_window;
        later(move || shell::present(hwnd, &surface, at));
    }

    fn timer(&mut self, hwnd: HWND, timer: usize) {
        let stop = || unsafe {
            let _ = KillTimer(Some(hwnd), timer);
        };
        match timer {
            TIMER_SPIN => {
                self.spin = (self.spin + 1) % 8;
                if hwnd == self.host { self.draw_pill() } else { unsafe { let _ = InvalidateRect(Some(hwnd), None, false); } }
            }
            TIMER_CARET => {
                if hwnd == self.main.hwnd {
                    self.st.caret = !self.st.caret;
                    self.main.invalidate();
                } else {
                    self.q.caret = !self.q.caret;
                    self.quick.invalidate();
                }
            }
            TIMER_TOOLTIP => {
                stop();
                let window = if hwnd == self.main.hwnd { &self.main } else { &self.quick };
                let Some(hot) = window.hit(window.mouse.0, window.mouse.1).filter(|h| !h.tip.is_empty()) else { return };
                shell::tooltip(self.tip_window, self.theme, &hot.tip, window.scale);
            }
            TIMER_TOAST => {
                stop();
                self.st.toast = None;
                self.main.invalidate();
            }
            TIMER_MINUTE => self.repaint(),
            TIMER_QUICK_HIDE => {
                stop();
                self.hide_quick_later();
            }
            TIMER_PILL_SECOND => {
                if let Some(p) = &mut self.pill {
                    p.seconds = self.pill_since.elapsed().as_secs();
                }
                self.draw_pill();
            }
            TIMER_PILL_HIDE => {
                stop();
                self.pill = None;
                let pill = self.pill_window;
                later(move || unsafe {
                    let _ = ShowWindow(pill, SW_HIDE);
                });
            }
            TIMER_UPDATE => {
                // first shortly after starting, then every 6 hours
                unsafe {
                    let _ = SetTimer(Some(self.host), TIMER_UPDATE, 6 * 3600 * 1000, None);
                }
                if self.set.auto_update {
                    updater::check(false);
                    self.try_apply_update();
                }
            }
            _ => {}
        }
    }

    // ---------- painting ----------

    fn paint(&mut self, which: Which, dc: HDC) {
        let (theme, spin) = (self.theme, self.spin);
        let window = self.window(which);
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(window.hwnd, &mut client);
        }
        let (pw, ph) = (client.right, client.bottom);
        if window.surface.as_ref().is_none_or(|s| s.w != pw.max(1) || s.h != ph.max(1)) {
            window.surface = Surface::new(pw, ph);
        }
        let Some(surface) = window.surface.take() else { return };
        let (scale, hover, hwnd) = (window.scale, window.hover.clone(), window.hwnd);
        surface.begin(scale, theme.surface);
        let mut c = Canvas::new(&surface, theme, hover, spin);
        {
            let core = self.sw.core();
            match which {
                Which::Main => views::main_window(&mut c, pw as f32 / scale, ph as f32 / scale, &core, &self.set, &mut self.st, model::now()),
                Which::Quick => popups::quick(&mut c, &core, &mut self.q),
            }
        }
        surface.end();
        let (hits, spinning) = (std::mem::take(&mut c.hits), c.spinning);
        unsafe {
            let _ = BitBlt(dc, 0, 0, surface.w, surface.h, Some(surface.dc), 0, 0, SRCCOPY);
            if spinning {
                let _ = SetTimer(Some(hwnd), TIMER_SPIN, 90, None);
            } else {
                let _ = KillTimer(Some(hwnd), TIMER_SPIN);
            }
        }
        let window = self.window(which);
        window.hits = hits;
        window.surface = Some(surface);
    }

    // ---------- the mouse ----------

    fn mouse_move(&mut self, which: Which, x: f32, y: f32, held: bool) {
        let window = self.window(which);
        window.mouse = (x, y);
        let hwnd = window.hwnd;
        let hover = window.hit(x, y).map(|h| h.id.clone());
        if hover != window.hover {
            window.hover = hover.clone();
            window.invalidate();
            shell::hide_tooltip();
        }
        unsafe {
            let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut track);
            if !held && !shell::tooltip_shown() {
                let _ = SetTimer(Some(hwnd), TIMER_TOOLTIP, 450, None);
            }
        }
        if !held {
            return;
        }
        if let Some((from, scroll)) = self.scrolling {
            let (view, content) = if self.st.settings { (self.st.list_height, self.st.settings_height) } else { (self.st.list_height, self.st.content_height) };
            let thumb = (view * view / content.max(1.0)).max(30.0);
            let target = scroll + (y - from) * (content - view) / (view - thumb).max(1.0);
            let now = if self.st.settings { self.st.settings_scroll } else { self.st.scroll };
            self.st.scroll_by(target - now);
            self.main.invalidate();
        } else if let Some(field) = self.selecting {
            let text = match which {
                Which::Main => self.st.editor.as_mut().map(|e| &mut e.fields[field.min(2)]),
                Which::Quick => Some(&mut self.q.search),
            };
            if let Some(t) = text {
                t.drag(x, y);
            }
            self.window(which).invalidate();
        } else if let Some(Press { id: Id::Card(id), at }) = &self.pressed {
            if (x - at.0).abs() < 6.0 && (y - at.1).abs() < 6.0 && self.st.dragging.is_none() {
                return;
            }
            // Live reorder: the dragged card takes the place of the one under the mouse.
            self.st.dragging = Some(id.clone());
            let over = self.main.hit(x, y).and_then(|h| match &h.id {
                Id::Card(o) | Id::Switch(o) | Id::More(o) | Id::Info(o) if o != id => Some(o.clone()),
                _ => None,
            });
            if let Some(over) = over {
                let mut core = self.sw.core();
                if let Some(index) = core.store.accounts.iter().position(|a| a.id == over) {
                    core.store.move_to(id, index);
                }
                // forget where things were until the list is drawn again, or the two would swap back
                self.main.hits.clear();
            }
            self.main.invalidate();
        }
    }

    fn mouse_down(&mut self, which: Which, x: f32, y: f32) {
        shell::hide_tooltip();
        let (last, at, n) = self.clicks;
        let again = last.elapsed() < Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() })) && (x - at.0).abs() < 4.0 && (y - at.1).abs() < 4.0;
        self.clicks = (Instant::now(), (x, y), if again { n + 1 } else { 1 });
        let Some(id) = self.window(which).hit(x, y).map(|h| h.id.clone()) else { return };
        let (shift, count) = (key_down(VK_SHIFT), self.clicks.2);
        match &id {
            Id::Field(i) => {
                if let Some(e) = &mut self.st.editor {
                    e.focus = *i;
                    e.fields[(*i).min(2)].press(x, y, shift, count);
                    self.selecting = Some(*i);
                    self.st.caret = true;
                }
            }
            Id::QuickSearch => {
                self.q.search.press(x, y, shift, count);
                self.selecting = Some(0);
            }
            Id::Scroll => {
                let scroll = if self.st.settings { self.st.settings_scroll } else { self.st.scroll };
                self.scrolling = Some((y, scroll));
            }
            _ => {}
        }
        if id != Id::Hotkey {
            self.stop_recording();
        }
        self.pressed = Some(Press { id, at: (x, y) });
        self.window(which).invalidate();
    }

    fn mouse_up(&mut self, which: Which, x: f32, y: f32) {
        let pressed = self.pressed.take();
        self.scrolling = None;
        self.selecting = None;
        if self.st.dragging.take().is_some() {
            let _ = self.sw.core().store.save();
            self.main.invalidate();
            return;
        }
        let released = self.window(which).hit(x, y).map(|h| h.id.clone());
        if let Some(p) = pressed.filter(|p| released.as_ref() == Some(&p.id)) {
            self.activate(p.id);
        }
    }

    // ---------- the keyboard ----------

    fn key(&mut self, which: Which, vk: VIRTUAL_KEY) -> bool {
        let (ctrl, shift) = (key_down(VK_CONTROL), key_down(VK_SHIFT));
        let plain = !ctrl && !shift && !key_down(VK_MENU);
        // 1-9, on the main row or the number pad
        let digit = [(VK_1, VK_9), (VK_NUMPAD1, VK_NUMPAD9)].iter().find(|(a, b)| vk.0 >= a.0 && vk.0 <= b.0).map(|(a, _)| usize::from(vk.0 - a.0));
        let at = |a: &App, n: usize| a.sw.core().store.accounts.get(n).map(|x| x.id.clone());
        let mut clip = Clipboard(self.window(which).hwnd);
        match which {
            Which::Quick => {
                let count = self.q.matches(&self.sw.core()).len();
                match vk {
                    VK_ESCAPE => self.hide_quick_later(),
                    VK_DOWN | VK_UP if count > 0 => {
                        self.q.selected = (self.q.selected + if vk == VK_DOWN { 1 } else { count - 1 }) % count;
                        self.q.keep_visible(count);
                    }
                    VK_RETURN => {
                        let id = self.q.matches(&self.sw.core()).get(self.q.selected).map(|a| a.id.clone());
                        if let Some(id) = id {
                            self.pick(id);
                        }
                    }
                    // numbers switch only while the search is empty, so they can still be searched for
                    _ if plain && self.q.search.is_empty() && digit.is_some() => {
                        if let Some(id) = digit.and_then(|n| at(self, n)) {
                            self.pick(id);
                        }
                        // the digit's WM_CHAR must not land in the search box
                        later(|| unsafe {
                            let mut m = MSG::default();
                            let _ = PeekMessageW(&mut m, None, WM_CHAR, WM_CHAR, PM_REMOVE);
                        });
                    }
                    _ => {
                        let did = self.q.search.key(vk, ctrl, shift, &mut clip);
                        if did == Did::Changed {
                            self.q.reset_selection(&self.sw.core());
                            self.size_quick();
                        }
                        if did == Did::Nothing {
                            return false;
                        }
                    }
                }
                self.quick.invalidate();
                true
            }
            Which::Main => {
                if self.st.recording {
                    self.record(vk);
                    return true;
                }
                if vk == VK_F4 && key_down(VK_MENU) {
                    return false;
                }
                if let Some(e) = &mut self.st.editor {
                    match vk {
                        VK_ESCAPE => self.close_editor(),
                        VK_RETURN if !e.confirm => self.save_editor(),
                        VK_TAB => e.focus = (e.focus + if shift { 2 } else { 1 }) % 3,
                        _ => {
                            let i = e.focus.min(2);
                            if e.fields[i].key(vk, ctrl, shift, &mut clip) == Did::Nothing {
                                return false;
                            }
                            limit(&mut e.fields[i], LIMITS[i]);
                            self.st.caret = true;
                        }
                    }
                } else if vk == VK_ESCAPE {
                    if self.st.settings { self.st.settings = false } else { self.close_main() }
                } else if let Some(n) = digit.filter(|_| plain && !self.st.settings) {
                    if let Some(id) = at(self, n) {
                        self.switch_to(id);
                    }
                } else {
                    return false;
                }
                self.main.invalidate();
                true
            }
        }
    }

    fn character(&mut self, which: Which, c: u16) {
        match which {
            Which::Quick => {
                if self.q.search.character(c) == Did::Changed {
                    self.q.reset_selection(&self.sw.core());
                    self.size_quick();
                }
            }
            Which::Main => {
                if let Some(e) = &mut self.st.editor {
                    let i = e.focus.min(2);
                    if e.fields[i].character(c) == Did::Changed {
                        limit(&mut e.fields[i], LIMITS[i]);
                    }
                    self.st.caret = true;
                    self.main.invalidate();
                }
            }
        }
    }

    // ---------- messages ----------

    fn message(&mut self, h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if h == self.host {
            return self.host_message(msg, wp, lp);
        }
        let which = if h == self.main.hwnd { Which::Main } else if h == self.quick.hwnd { Which::Quick } else { return None };
        let scale = self.window(which).scale.max(0.5);
        let point = (f32::from(lp.0 as i16) / scale, f32::from((lp.0 >> 16) as i16) / scale);
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = unsafe { BeginPaint(h, &mut ps) };
                self.paint(which, dc);
                unsafe {
                    let _ = EndPaint(h, &ps);
                }
            }
            WM_NCHITTEST if which == Which::Main => {
                let mut p = POINT { x: i32::from(lp.0 as i16), y: i32::from((lp.0 >> 16) as i16) };
                let mut c = RECT::default();
                unsafe {
                    let _ = ScreenToClient(h, &mut p);
                    let _ = GetClientRect(h, &mut c);
                }
                let (x, y) = (p.x as f32 / scale, p.y as f32 / scale);
                let area = r(0.0, 0.0, c.right as f32 / scale, c.bottom as f32 / scale);
                let result = edge(x, y, area).unwrap_or_else(|| {
                    // the top strip drags the window
                    if y < 44.0 && self.main.hit(x, y).is_none() { HTCAPTION } else { HTCLIENT }
                });
                return Some(LRESULT(result as isize));
            }
            WM_MOUSEMOVE => self.mouse_move(which, point.0, point.1, wp.0 & 1 != 0),
            WM_MOUSELEAVE => {
                self.window(which).hover = None;
                self.window(which).invalidate();
                shell::hide_tooltip();
                unsafe {
                    let _ = KillTimer(Some(h), TIMER_TOOLTIP);
                }
            }
            WM_NCMOUSEMOVE => shell::hide_tooltip(),
            WM_LBUTTONDOWN => {
                unsafe { SetCapture(h) };
                self.mouse_down(which, point.0, point.1);
            }
            WM_LBUTTONUP => {
                // releasing sends WM_CAPTURECHANGED straight back
                later(|| unsafe {
                    let _ = ReleaseCapture();
                });
                self.mouse_up(which, point.0, point.1);
            }
            WM_RBUTTONUP if which == Which::Main && self.st.editor.is_none() => {
                let id = self.main.hit(point.0, point.1).and_then(|h| match &h.id {
                    Id::Card(a) | Id::Switch(a) | Id::More(a) | Id::Info(a) => Some(a.clone()),
                    _ => None,
                });
                if let Some(id) = id {
                    self.account_menu(id);
                }
            }
            WM_MOUSEWHEEL => {
                let notches = f32::from((wp.0 >> 16) as i16) / 120.0;
                shell::hide_tooltip();
                match which {
                    Which::Main if self.st.editor.is_none() => {
                        self.st.scroll_by(-notches * 60.0);
                    }
                    Which::Quick => {
                        let count = self.q.matches(&self.sw.core()).len();
                        if count > 0 {
                            self.q.selected = (self.q.selected as isize - notches.signum() as isize).clamp(0, count as isize - 1) as usize;
                            self.q.keep_visible(count);
                        }
                    }
                    Which::Main => {}
                }
                self.window(which).invalidate();
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => return self.key(which, VIRTUAL_KEY(wp.0 as u16)).then_some(LRESULT(0)),
            WM_CHAR => self.character(which, wp.0 as u16),
            WM_SYSCHAR if self.st.recording => {}
            WM_TIMER => self.timer(h, wp.0),
            WM_ACTIVATE if which == Which::Quick => {
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE && !self.q.switching {
                    self.hide_quick_later();
                }
                return None;
            }
            WM_ACTIVATE => {
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    self.stop_recording();
                    shell::hide_tooltip();
                }
                return None;
            }
            WM_SIZE => {
                self.update_polling();
                self.window(which).invalidate();
            }
            WM_DPICHANGED => {
                self.window(which).scale = unsafe { GetDpiForWindow(h) } as f32 / 96.0;
                if which == Which::Main {
                    let to = unsafe { *(lp.0 as *const RECT) };
                    later(move || unsafe {
                        let _ = SetWindowPos(h, None, to.left, to.top, to.right - to.left, to.bottom - to.top, SWP_NOZORDER | SWP_NOACTIVATE);
                    });
                }
                self.window(which).invalidate();
            }
            WM_GETMINMAXINFO => {
                let info = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
                info.ptMinTrackSize = POINT { x: (400.0 * scale) as i32, y: (500.0 * scale) as i32 };
            }
            WM_CLOSE => {
                if which == Which::Main { self.close_main() } else { self.hide_quick_later() }
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }

    fn host_message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_APP => loop {
                let Some(e) = QUEUE.lock().unwrap_or_else(|e| e.into_inner()).pop_front() else { break };
                self.event(e);
            },
            WM_TRAY => match shell::tray_event(lp) {
                shell::Tray::Click => {
                    if self.quick.visible() { self.hide_quick_later() } else { self.show_quick() }
                }
                shell::Tray::Menu => self.tray_menu(),
                shell::Tray::Balloon => self.show_main(),
                shell::Tray::Other => {}
            },
            WM_HOTKEY if wp.0 == HOTKEY as usize => {
                if self.quick.visible() { self.hide_quick_later() } else { self.show_quick() }
            }
            WM_TIMER => self.timer(self.host, wp.0),
            // Windows' theme changed
            WM_SETTINGCHANGE => self.apply_theme(),
            WM_ENDSESSION if wp.0 != 0 => {
                let _ = self.sw.core().store.save();
            }
            m if m == shell::taskbar_created() => shell::add_tray(self.host),
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

#[derive(Clone)]
enum Choice {
    Switch,
    Edit,
    Copy,
    Link(usize),
    Up,
    Down,
    Remove,
}

#[derive(Clone)]
enum TrayChoice {
    Update,
    Account(String),
    Add,
    Open,
    Startup,
    Quit,
}

/// Which resize edge a point near the border belongs to.
fn edge(x: f32, y: f32, area: R) -> Option<u32> {
    const GRIP: f32 = 6.0;
    let (l, r, t, b) = (x < GRIP, x >= area.w - GRIP, y < GRIP, y >= area.h - GRIP);
    Some(match (l, r, t, b) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, ..) => HTLEFT,
        (_, true, ..) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ => return None,
    })
}

/// Windows 11 look: frosted glass behind, rounded corners, the system shadow.
fn style_window(hwnd: HWND, dark: bool) {
    unsafe {
        let set = |attribute: DWMWINDOWATTRIBUTE, value: i32| {
            let _ = DwmSetWindowAttribute(hwnd, attribute, &value as *const _ as _, 4);
        };
        set(DWMWA_USE_IMMERSIVE_DARK_MODE, i32::from(dark));
        set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0);
        if crate::theme::glass() {
            let main = GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_THICKFRAME.0 != 0;
            set(DWMWA_SYSTEMBACKDROP_TYPE, if main { DWMSBT_MAINWINDOW.0 } else { DWMSBT_TRANSIENTWINDOW.0 });
            let all = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &all);
        }
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // our own title bar: the client area is the whole window
        WM_NCCALCSIZE if wp.0 != 0 => return LRESULT(0),
        WM_NCACTIVATE => return LRESULT(1),
        WM_ERASEBKGND => return LRESULT(1),
        _ => {}
    }
    match with(|app| app.message(h, msg, wp, lp)).flatten() {
        Some(result) => result,
        None => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

fn create(class: PCWSTR, style: WINDOW_STYLE, extra: WINDOW_EX_STYLE) -> HWND {
    unsafe {
        let instance = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.unwrap_or_default(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: LoadIconW(instance, PCWSTR(1 as _)).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        CreateWindowExW(extra, class, w!("RiftSwitch"), style, 0, 0, 1, 1, None, None, instance, None).unwrap_or_default()
    }
}

pub fn quit() {
    unsafe { PostQuitMessage(0) }
}

/// A test copy gets its own instance, so it never talks to the real one.
fn instance_name(what: &str) -> Vec<u16> {
    wide(&format!(r"Local\RiftSwitch.{what}{}", if settings::test_copy() { ".Test" } else { "" }))
}

/// False if another copy is running: it is asked to show its window.
fn single_instance() -> bool {
    use windows::Win32::System::Threading::*;
    let (mutex, show) = (instance_name("SingleInstance"), instance_name("Show"));
    unsafe {
        let Ok(_held) = CreateMutexW(None, true, PCWSTR(mutex.as_ptr())) else { return false };
        // the handle is never closed: the mutex lives as long as the process
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(show.as_ptr())) {
                let _ = SetEvent(event);
            }
            return false;
        }
        if let Ok(event) = CreateEventW(None, false, false, PCWSTR(show.as_ptr())) {
            let event = event.0 as isize;
            std::thread::spawn(move || {
                while WaitForSingleObject(HANDLE(event as _), INFINITE) == WAIT_OBJECT_0 {
                    post(Event::Show);
                }
            });
        }
    }
    true
}

pub fn run(args: &[String]) {
    let has = |flag: &str| args.iter().any(|a| a == flag);
    // After an update, the new version waits for the old one to finish closing.
    if let Some(pid) = args.iter().skip_while(|a| *a != "--wait-for").nth(1).and_then(|p| p.parse().ok()) {
        shell::wait_for_exit(pid, 15_000);
    }
    if !single_instance() {
        return;
    }
    updater::clean_up();
    let set = Settings::load();
    let store = Store::load(settings::data_dir());
    let (recovered, used_backup) = (store.recovered, store.used_backup);
    let sw = Switcher::new(store, |note| post(Event::Note(note)));

    let host = create(w!("RiftSwitchHost"), WS_OVERLAPPED, WS_EX_TOOLWINDOW);
    let main = create(w!("RiftSwitchMain"), WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_SYSMENU | WS_CAPTION, WS_EX_APPWINDOW);
    let quick = create(w!("RiftSwitchQuick"), WS_POPUP, WS_EX_TOOLWINDOW | WS_EX_TOPMOST);
    let overlay = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let pill_window = create(w!("RiftSwitchOverlay"), WS_POPUP, overlay);
    let tip_window = create(w!("RiftSwitchOverlay"), WS_POPUP, overlay | WS_EX_TRANSPARENT);
    let (poke, poked) = channel::<()>();
    let theme = Theme::pick(set.theme);
    let mut app = App {
        sw: sw.clone(),
        set,
        theme,
        host,
        main: Window { hwnd: main, ..Default::default() },
        quick: Window { hwnd: quick, ..Default::default() },
        pill_window,
        tip_window,
        st: MainState::default(),
        q: QuickState::default(),
        pill: None,
        pill_since: Instant::now(),
        spin: 0,
        poke,
        pressed: None,
        scrolling: None,
        selecting: None,
        clicks: (Instant::now(), (0.0, 0.0), 0),
    };
    // centred on the screen the mouse is on
    let (area, scale) = shell::cursor_monitor();
    let (w, h) = ((470.0 * scale) as i32, ((700.0 * scale) as i32).min(area.bottom - area.top));
    app.main.scale = scale;
    app.quick.scale = scale;
    unsafe {
        let _ = SetWindowPos(main, None, area.left + (area.right - area.left - w) / 2, area.top + (area.bottom - area.top - h) / 2, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        app.main.scale = GetDpiForWindow(main) as f32 / 96.0;
    }
    style_window(main, theme.dark);
    style_window(quick, theme.dark);
    shell::add_tray(host);
    let hotkey_ok = app.register_hotkey(app.set.hotkey_modifiers, app.set.hotkey_key);
    let hotkey = app.set.hotkey_text();
    APP.with(|a| *a.borrow_mut() = Some(app));
    HOST.store(host.0 as isize, SeqCst);

    if !settings::dev_build() {
        settings::make_start_menu_entry();
    }
    unsafe {
        let _ = SetTimer(Some(host), TIMER_MINUTE, 60_000, None);
        let _ = SetTimer(Some(host), TIMER_UPDATE, 30_000, None);
    }
    // the watcher: every 2 s while a window is open, every 5 s from the tray
    std::thread::spawn(move || {
        loop {
            // a panic in one tick must not end the watching
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sw.tick()));
            let _ = poked.recv_timeout(Duration::from_secs(if FAST.load(SeqCst) { 2 } else { 5 }));
        }
    });
    with(|a| {
        if recovered > 0 || used_backup {
            let title = if recovered > 0 { format!("Recovered {recovered} account{}", if recovered == 1 { "" } else { "s" }) } else { "Account list restored".into() };
            let lost = if recovered > 0 { " Nicknames, notes and tags on those accounts couldn't be recovered." } else { "" };
            a.balloon(&title, &format!("The account list was damaged and has been rebuilt from your saved sign-ins.{lost}"), false);
        }
        if !hotkey_ok {
            a.balloon(&format!("{hotkey} is taken"), "Another app uses that shortcut. Pick a different one in RiftSwitch's settings.", true);
        }
        if has("--updated") {
            a.balloon("RiftSwitch updated", &format!("Now on version {}.", env!("CARGO_PKG_VERSION")), false);
        }
        if !has("--background") {
            a.show_main();
        }
    });
    // anything posted before the window existed
    post_wake();

    let mut m = MSG::default();
    unsafe {
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    shell::remove_tray(host);
}

fn post_wake() {
    unsafe {
        let _ = PostMessageW(Some(HWND(HOST.load(SeqCst) as _)), WM_APP, WPARAM(0), LPARAM(0));
    }
}
