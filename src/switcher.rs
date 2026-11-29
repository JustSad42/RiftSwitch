//! Switches accounts and keeps saved sessions current. While the Riot Client runs, the session it
//! writes is copied back into the matching account every time it changes (the client rotates its
//! tokens), and a sign-in to an account not seen before is saved as a new one.
//!
//! Everything here blocks, so the app calls it from worker threads. Two locks: `core` is held only
//! briefly and never across network or process calls; `files` is held while the Riot Data folder is
//! read or replaced, so the watcher can't save a half-restored folder.

use crate::model::{Account, Time, now, streak_of};
use crate::riot::{self, Live};
use crate::session::{self, Identity};
use crate::settings::log;
use crate::store::Store;
use crate::win::write_durably;
use chrono::TimeDelta;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Success,
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug)]
pub struct Outcome {
    pub kind: Kind,
    pub title: String,
    pub message: String,
}

pub fn outcome(kind: Kind, title: impl Into<String>, message: impl Into<String>) -> Outcome {
    Outcome { kind, title: title.into(), message: message.into() }
}

/// What the window and tray are told.
#[derive(Debug)]
pub enum Note {
    /// Something worth telling the user.
    Notice(Outcome),
    /// A short progress line while switching.
    Progress(String),
    Changed,
    /// Riot accepted Play and is preparing League.
    LeagueStarting(String),
    /// League's process exists (true) or it never started.
    LeagueStarted(bool),
}

pub struct Core {
    pub store: Store,
    pub active: Option<String>,
    /// Signed in without "Stay signed in", so this account can't be saved.
    pub not_persistent: bool,
    /// Waiting for the user to sign in to a new account.
    pub adding: bool,
    /// A switch is running: the account it is for ("" while opening the sign-in screen).
    pub busy: Option<String>,
    last_write: Option<SystemTime>,
    league_check: Option<Instant>,
    streak_check: Option<Instant>,
    penalty_check: Option<Instant>,
    unsaved_ticks: u32,
    info_puuid: String,
    last_logged: String,
    live_cache: Option<(SystemTime, u64, Identity)>,
}

pub struct Switcher {
    core: Mutex<Core>,
    files: Mutex<()>,
    ticking: AtomicBool,
    emit: Box<dyn Fn(Note) + Send + Sync>,
}

fn due(last: Option<Instant>, every: u64) -> bool {
    last.is_none_or(|t| t.elapsed() > Duration::from_secs(every))
}

/// Signed in, but the session file holds no saved sign-in for that account.
pub fn unsaved(live: &Live, file: &Identity) -> bool {
    live.authenticated() && !(file.has_session && file.puuid == live.puuid)
}

impl Switcher {
    pub fn new(store: Store, emit: impl Fn(Note) + Send + Sync + 'static) -> Arc<Switcher> {
        let core = Core {
            store,
            active: None,
            not_persistent: false,
            adding: false,
            busy: None,
            last_write: None,
            league_check: None,
            streak_check: None,
            penalty_check: None,
            unsaved_ticks: 0,
            info_puuid: String::new(),
            last_logged: String::new(),
            live_cache: None,
        };
        Arc::new(Switcher { core: Mutex::new(core), files: Mutex::new(()), ticking: AtomicBool::new(false), emit: Box::new(emit) })
    }

    pub fn core(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn busy(&self) -> bool {
        self.core().busy.is_some()
    }

    fn tell(&self, note: Note) {
        (self.emit)(note)
    }

    fn progress(&self, line: impl Into<String>) {
        self.tell(Note::Progress(line.into()))
    }

    fn set_active(&self, core: &mut Core, id: Option<String>) {
        // A different account signed in: its next rank reading starts a new session.
        if id.is_some() && id != core.active {
            if let Some(a) = id.as_deref().and_then(|id| core.store.find_mut(id)) {
                a.session_pending = true;
                core.streak_check = None;
            }
        }
        core.active = id;
    }

    /// The identity in the live session file; only read and decoded when the file changed.
    fn inspect_live(&self) -> Identity {
        let path = riot::session_file();
        let Ok((written, length)) = std::fs::metadata(&path).and_then(|m| Ok((m.modified()?, m.len()))) else { return Identity::default() };
        if let Some((w, l, who)) = &self.core().live_cache {
            if *w == written && *l == length {
                return who.clone();
            }
        }
        let Ok(text) = std::fs::read(&path) else { return Identity::default() };
        let who = session::inspect(&String::from_utf8_lossy(&text));
        self.core().live_cache = Some((written, length, who.clone()));
        who
    }

    fn written() -> Option<SystemTime> {
        std::fs::metadata(riot::session_file()).and_then(|m| m.modified()).ok()
    }

    // ---------- watching ----------

    pub fn tick(&self) {
        if self.busy() || self.ticking.swap(true, SeqCst) {
            return;
        }
        self.watch();
        self.ticking.store(false, SeqCst);
    }

    fn watch(&self) {
        self.capture_if_changed();
        let live = riot::query();
        if self.busy() {
            return;
        }
        // "Stay signed in" is judged by the session file, not the client's persistLogin flag (it reads
        // false after every restore). Only flagged after a few seconds: the client writes the file
        // just after signing in.
        let file = self.inspect_live();
        let changed = {
            let mut core = self.core();
            if core.busy.is_some() {
                return;
            }
            core.unsaved_ticks = if unsaved(&live, &file) { core.unsaved_ticks + 1 } else { 0 };
            let not_persistent = core.unsaved_ticks >= 3;
            let active = if live.authenticated() {
                live.puuid
            } else if live.reachable {
                None // client open on the sign-in screen
            } else {
                file.puuid.filter(|_| file.has_session)
            };
            let changed = active != core.active || not_persistent != core.not_persistent;
            if changed {
                core.not_persistent = not_persistent;
                self.set_active(&mut core, active);
            }
            changed
        };
        if changed {
            self.tell(Note::Changed);
        }
        let check = {
            let mut core = self.core();
            let check = due(core.league_check, 15);
            if check {
                core.league_check = Some(Instant::now());
            }
            check
        };
        if check {
            self.update_league_info();
        }
    }

    /// Saves the live session into its account when the Riot Client has rewritten it.
    fn capture_if_changed(&self) {
        let _files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        let Some(written) = Self::written() else { return };
        {
            let mut core = self.core();
            if core.busy.is_some() || core.last_write == Some(written) {
                return;
            }
            core.last_write = Some(written);
        }
        self.capture(true);
    }

    /// Copies the live session into its saved account. The caller holds `files`. The session's YAML if
    /// something was saved.
    fn capture(&self, announce: bool) -> Option<String> {
        let who = self.inspect_live();
        if !who.has_session || who.puuid.is_none() {
            return None;
        }
        let pack = session::capture(&riot::data_dir()).ok()?;
        // The client may rewrite the file while it's being copied: only keep a copy that is still that account.
        let yaml = session::yaml_in(&pack)?;
        let copy = session::inspect(&yaml);
        if !copy.has_session || copy.puuid != who.puuid {
            return None;
        }
        let id = copy.puuid.clone()?;
        let notice = {
            let mut core = self.core();
            let is_new = match core.store.upsert(&copy, &pack) {
                Ok(is_new) => is_new,
                Err(e) => {
                    log(&format!("couldn't save the sign-in: {e}"));
                    core.last_write = None; // try again next tick
                    return None;
                }
            };
            let print = session::describe(Some(&yaml));
            if announce && print != core.last_logged {
                log(&format!("monitor saved {}{print}", if is_new { "NEW " } else { "" }));
            }
            core.last_logged = print;
            let notice = (announce && (is_new || core.adding)).then(|| {
                core.adding = false;
                let a = core.store.find(&id);
                if is_new {
                    outcome(Kind::Success, format!("Added {}", a.map_or_else(String::new, Account::riot_id)), "Saved. You can switch to it any time.")
                } else {
                    outcome(Kind::Success, format!("Updated {}", a.map_or_else(String::new, Account::display_name)), "Its saved sign-in was refreshed.")
                }
            });
            self.set_active(&mut core, Some(id));
            notice
        };
        if let Some(n) = notice {
            self.tell(Note::Notice(n));
        }
        self.tell(Note::Changed);
        Some(yaml)
    }

    fn update_league_info(&self) {
        let Some(info) = riot::query_league() else { return };
        let (dir, games_wanted, penalty_wanted, icon_wanted) = {
            let core = &mut *self.core();
            // A different account in League than last time: fetch everything right away.
            if info.puuid != core.info_puuid {
                core.info_puuid.clone_from(&info.puuid);
                (core.streak_check, core.penalty_check) = (None, None);
            }
            let (streak_due, penalty_due) = (due(core.streak_check, 180), due(core.penalty_check, 60));
            let dir = core.store.dir.clone();
            let Some(a) = core.store.find_mut(&info.puuid) else { return };
            let played = |a: &Account| [&a.solo, &a.flex].iter().filter_map(|r| r.as_ref()).map(|r| r.wins + r.losses).sum::<i32>();
            let before = played(a);
            a.solo = info.solo.clone().or(a.solo.take());
            a.flex = info.flex.clone().or(a.flex.take());
            a.level = info.level.or(a.level);
            a.rank_updated = Some(now());
            if let Some(solo) = &info.solo {
                a.record_solo(solo, now());
            }
            apply_decay(a, info.decay_days, info.decay_warning, info.solo.is_some(), now());
            // Recent games and streak: on sign-in, after a ranked game, and every few minutes.
            let games_wanted = played(a) != before || streak_due;
            let icon_wanted = info.icon.filter(|icon| a.icon_id != Some(*icon) || !Store::icon_path(&dir, &a.id).exists());
            if games_wanted {
                core.streak_check = Some(Instant::now());
            }
            if penalty_due {
                core.penalty_check = Some(Instant::now());
            }
            (dir, games_wanted, penalty_due, icon_wanted)
        };

        let games = games_wanted.then(|| riot::recent_games(&info.lock)).flatten();
        for champion in games.iter().flatten().take(5).map(|g| g.champion_id) {
            let path = Store::champion_path(&dir, champion);
            if champion > 0 && !path.exists() {
                if let Some(png) = riot::champion_icon(&info.lock, champion) {
                    let _ = path.parent().map(std::fs::create_dir_all);
                    let _ = write_durably(&path, &png, None);
                }
            }
        }
        let penalty = if penalty_wanted { riot::penalty(&info.lock).ok() } else { None };
        let mut new_icon = None;
        if let Some(icon) = icon_wanted {
            if let Some(jpg) = riot::profile_icon(&info.lock, icon) {
                let path = Store::icon_path(&dir, &info.puuid);
                let _ = path.parent().map(std::fs::create_dir_all);
                if write_durably(&path, &jpg, None).is_ok() {
                    new_icon = Some(icon);
                }
            }
        }
        {
            let mut core = self.core();
            let Some(a) = core.store.find_mut(&info.puuid) else { return };
            if let Some(games) = games {
                a.streak = streak_of(&games);
                a.recent = games;
            }
            if let Some(p) = penalty {
                let moved = match (p.as_ref().and_then(|p| p.until), a.penalty_until) {
                    (Some(new), Some(old)) => (new - old).num_seconds().abs() > 60,
                    (new, old) => new != old,
                };
                if p.as_ref().map(|p| &p.name) != a.penalty.as_ref() || p.as_ref().and_then(|p| p.games) != a.penalty_games || moved {
                    a.apply_penalty(p);
                }
            }
            if new_icon.is_some() {
                a.icon_id = new_icon;
            }
            let _ = core.store.save();
        }
        self.tell(Note::Changed);
    }

    // ---------- switching ----------

    /// Claims the switcher; false if a switch is already running.
    fn claim(&self, target: &str) -> bool {
        let mut core = self.core();
        let free = core.busy.is_none();
        if free {
            core.busy = Some(target.to_string());
        }
        free
    }

    fn release(&self) {
        self.core().busy = None;
        self.tell(Note::Changed);
    }

    fn already() -> Outcome {
        outcome(Kind::Info, "Already switching", "Wait a moment and try again.")
    }

    pub fn switch(self: &Arc<Self>, id: &str, league: bool) -> Outcome {
        let Some((name, riot_id, on_it)) = ({
            let core = self.core();
            core.store.find(id).map(|a| (a.display_name(), a.riot_id(), core.active.as_deref() == Some(id) && !a.needs_sign_in))
        }) else {
            return outcome(Kind::Error, "Switch failed", "That account is gone.");
        };
        if self.busy() {
            return Self::already();
        }
        // Already on it: just make sure League is open.
        if on_it && riot::is_running() {
            if league {
                log("");
                log(&format!("==== Already on {riot_id}, opening League"));
                // Riot's background mode has no Play button: wake the full client first.
                if !riot::full_client_running() {
                    log("Riot Client is in background mode, waking it");
                    let _ = riot::launch(true);
                }
                let (me, id) = (self.clone(), id.to_string());
                std::thread::spawn(move || me.open_league(&id, true, Instant::now()));
            }
            return outcome(Kind::Info, format!("Already on {name}"), if league { "Opening League." } else { "" });
        }
        if !self.claim(id) {
            return Self::already();
        }
        if let Some(reason) = riot::block_reason() {
            self.release();
            return outcome(Kind::Warning, "Can't switch right now", reason);
        }
        self.core().adding = false;
        self.tell(Note::Changed);
        let clock = Instant::now();
        log("");
        let short: String = id.chars().take(4).collect();
        log(&format!("==== Switch to {riot_id} (acct {short}), open League: {league}"));
        let result = self.switch_to(id, &name, league, clock).unwrap_or_else(|e| {
            riot::switch_step(clock)(&format!("failed: {e}"));
            outcome(Kind::Error, "Switch failed", e)
        });
        self.release();
        result
    }

    fn switch_to(&self, id: &str, name: &str, league: bool, clock: Instant) -> Result<Outcome, String> {
        let step = riot::switch_step(clock);
        self.progress("Closing Riot Client…");
        riot::stop()?;
        step("clients closed");
        {
            let _files = self.files.lock().unwrap_or_else(|e| e.into_inner());
            self.progress("Saving current sign-in…");
            match self.capture(false) {
                Some(yaml) => step(&format!("saved current: {}", session::describe(Some(&yaml)))),
                None => step("nothing to save (signed out)"),
            }
            self.progress(format!("Loading {name}…"));
            let pack = self.core().store.load_session(id)?;
            session::restore(&riot::data_dir(), &pack)?;
            self.core().last_write = Self::written();
            step(&format!("restored: {}", session::describe(session::yaml_in(&pack).as_deref())));
        }
        self.progress("Starting Riot Client…");
        riot::launch(league)?;
        step("Riot Client started");
        {
            let mut core = self.core();
            if let Some(a) = core.store.find_mut(id) {
                a.last_used = Some(now());
            }
            let _ = core.store.save();
            self.set_active(&mut core, Some(id.to_string()));
        }
        self.tell(Note::Changed);
        self.progress("Signing in…");
        let mut result = self.wait_for_sign_in(id, name, clock);
        if result.kind != Kind::Success || !league {
            return Ok(result);
        }
        self.progress("Opening League…");
        if self.open_league(id, false, clock) {
            result.message = "League is open.".into();
        } else {
            result.kind = Kind::Info;
            result.message = "Press Play in the Riot Client to open League.".into();
        }
        Ok(result)
    }

    /// `announce_now`: no busy screen on this path, so show the "Starting League" pill straight away.
    fn open_league(&self, id: &str, announce_now: bool, clock: Instant) -> bool {
        let mut announced = false;
        if announce_now {
            announced = true;
            self.tell(Note::LeagueStarting(id.to_string()));
        }
        // Up to 75 s for Riot to accept Play: its client sometimes spends 20-40 s fetching settings first.
        let ok = riot::press_play(Duration::from_secs(75), riot::switch_step(clock), || {
            if !announced {
                announced = true;
                self.progress("Riot is starting League (takes about 10 s)…");
                self.tell(Note::LeagueStarting(id.to_string()));
            }
        });
        if !ok {
            riot::switch_step(clock)("League didn't start");
        }
        if announced {
            self.tell(Note::LeagueStarted(ok));
        }
        ok
    }

    /// Waits for the Riot Client to sign in with the restored session; it sometimes spends 30-40 s
    /// fetching its configuration first. A session only counts as expired once the client throws it
    /// away (rewrites the file without it).
    fn wait_for_sign_in(&self, id: &str, name: &str, clock: Instant) -> Outcome {
        let done = outcome(Kind::Success, format!("Switched to {name}"), "");
        if riot::test_mode() {
            return done;
        }
        let step = riot::switch_step(clock);
        let (start, mut slow) = (Instant::now(), false);
        while start.elapsed() < Duration::from_secs(120) {
            std::thread::sleep(Duration::from_millis(500));
            let live = riot::query();
            if live.authenticated() {
                if let Some(a) = self.core().store.find_mut(id) {
                    a.needs_sign_in = false;
                }
                let short: String = live.puuid.iter().flat_map(|p| p.chars().take(4)).collect();
                step(&format!("signed in as acct {short}"));
                if live.puuid.as_deref() == Some(id) {
                    return done;
                }
                self.set_active(&mut self.core(), live.puuid);
                return outcome(
                    Kind::Warning,
                    "Signed in to a different account",
                    "The Riot Client opened another account than the one picked. Sign in to the right one and it will be saved.",
                );
            }
            // Rejected: the client cleared the restored session from its file.
            if !self.inspect_live().has_session {
                step(&format!("saved session rejected by Riot (client session state: {})", live.session_type.as_deref().unwrap_or("unknown")));
                let mut core = self.core();
                if let Some(a) = core.store.find_mut(id) {
                    a.needs_sign_in = true;
                }
                let _ = core.store.save();
                self.set_active(&mut core, None);
                core.adding = true;
                return outcome(
                    Kind::Warning,
                    format!("Sign in to {name} once"),
                    "Riot didn't accept its saved sign-in. Sign in in the Riot Client with \"Stay signed in\" ticked, and RiftSwitch saves it again.",
                );
            }
            if !slow && start.elapsed() > Duration::from_secs(12) {
                slow = true;
                self.progress("Riot Client is slow to start, still waiting…");
                step("Riot Client still starting (slow start on Riot's side)");
            }
        }
        step("gave up waiting for sign-in after 2 min");
        outcome(Kind::Info, format!("Switched to {name}"), "The Riot Client is taking a long time to sign in.")
    }

    /// Signs the Riot Client out (keeping the current account saved) so a new account can sign in.
    pub fn begin_add(&self) -> Outcome {
        if !self.claim("") {
            return Self::already();
        }
        if let Some(reason) = riot::block_reason() {
            self.release();
            return outcome(Kind::Warning, "Can't add an account right now", reason);
        }
        self.tell(Note::Changed);
        let result = (|| -> Result<(), String> {
            self.progress("Closing Riot Client…");
            riot::stop()?;
            {
                let _files = self.files.lock().unwrap_or_else(|e| e.into_inner());
                self.progress("Saving current sign-in…");
                self.capture(false);
                self.progress("Opening the sign-in screen…");
                session::sign_out(&riot::data_dir())?;
                self.core().last_write = Self::written();
            }
            riot::launch(false)?;
            let mut core = self.core();
            self.set_active(&mut core, None);
            core.adding = true;
            Ok(())
        })();
        self.release();
        match result {
            Ok(()) => outcome(
                Kind::Info,
                "Sign in to your other account",
                "Use the Riot Client window. Tick \"Stay signed in\" and RiftSwitch saves the account automatically.",
            ),
            Err(e) => outcome(Kind::Error, "Couldn't open the sign-in screen", e),
        }
    }

    pub fn cancel_add(&self) {
        self.core().adding = false;
        self.tell(Note::Changed);
    }
}

/// The decay bank (Diamond+) is stored as a date, so the countdown goes on while the account isn't played.
fn apply_decay(a: &mut Account, days: Option<i64>, warning: bool, ranked_known: bool, now: Time) {
    let applies = a.solo.as_ref().is_some_and(|s| matches!(s.tier.as_str(), "DIAMOND" | "MASTER" | "GRANDMASTER" | "CHALLENGER"));
    match days.filter(|_| applies).and_then(TimeDelta::try_days).and_then(|d| now.checked_add_signed(d)) {
        Some(at) => {
            if a.decay_at.is_none_or(|old| (old - at).num_seconds().abs() > 3600) {
                a.decay_at = Some(at);
            }
            a.decay_warn = warning;
        }
        None if ranked_known && !applies => a.decay_at = None,
        None => {}
    }
}

#[cfg(test)]
#[path = "selftest.rs"]
mod selftest;
