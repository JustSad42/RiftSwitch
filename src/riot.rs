//! Finds, queries, stops and starts the Riot Client and the League client.

use crate::model::{Game, Penalty, Rank, Time, now, title};
use crate::settings::log;
use crate::win::{from_wide, wide};
use chrono::{Local, TimeZone};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows_core::{PCWSTR, w};

// ---------- where things are (test hooks point the app at a fake Riot Client) ----------

fn test_dir() -> Option<PathBuf> {
    std::env::var_os("RIFTSWITCH_RIOT_DIR").map(Into::into)
}

pub fn test_mode() -> bool {
    test_dir().is_some()
}

fn local_root() -> PathBuf {
    if let Some(dir) = test_dir() {
        return dir;
    }
    // A test copy or a unit test without a fake Riot folder must never reach the real client.
    if cfg!(test) || crate::settings::test_copy() {
        return std::env::temp_dir().join("riftswitch-no-riot-client");
    }
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join(r"Riot Games\Riot Client")
}

/// A test copy without a fake client sees no processes and no League at all.
fn cut_off() -> bool {
    !test_mode() && (cfg!(test) || crate::settings::test_copy())
}

/// The folder where a "Stay signed in" session lives.
pub fn data_dir() -> PathBuf {
    local_root().join("Data")
}
pub fn session_file() -> PathBuf {
    data_dir().join(crate::session::FILE)
}
fn lock_file() -> PathBuf {
    local_root().join("Config").join("lockfile")
}

fn installs() -> Option<Value> {
    let root = std::env::var_os("ProgramData")?;
    serde_json::from_str(&std::fs::read_to_string(PathBuf::from(root).join(r"Riot Games\RiotClientInstalls.json")).ok()?).ok()
}

fn client_exe() -> Option<PathBuf> {
    if test_mode() {
        return std::env::var_os("RIFTSWITCH_RIOT_EXE").map(Into::into);
    }
    let installs = installs();
    ["rc_default", "rc_live"]
        .iter()
        .filter_map(|k| installs.as_ref()?[*k].as_str().map(PathBuf::from))
        .chain([PathBuf::from(r"C:\Riot Games\Riot Client\RiotClientServices.exe")])
        .find(|p| p.is_file())
}

/// League install folders (each has a lockfile while the League client runs).
fn league_dirs() -> Vec<PathBuf> {
    if test_mode() || cut_off() {
        return Vec::new();
    }
    let mut dirs: Vec<PathBuf> = installs()
        .and_then(|v| v["associated_client"].as_object().cloned())
        .into_iter()
        .flatten()
        .map(|(path, _)| path)
        .filter(|p| p.to_lowercase().contains("league of legends"))
        .map(PathBuf::from)
        .collect();
    let usual = Path::new(r"C:\Riot Games\League of Legends");
    if dirs.is_empty() && usual.is_dir() {
        dirs.push(usual.into());
    }
    dirs
}

// ---------- processes ----------

/// Everything that keeps the signed-in session in memory or the Data folder open.
const CLIENTS: [&str; 10] = [
    "LeagueClientUxRender", "LeagueClientUx", "LeagueClient", "LeagueCrashHandler64", "LeagueCrashHandler",
    "Riot Client", "RiotClientUxRender", "RiotClientUx", "RiotClientServices", "RiotClientCrashHandler",
];
/// A match in progress. Never closed by the switcher.
const GAMES: [(&str, &str); 3] = [("League of Legends", "League of Legends"), ("VALORANT-Win64-Shipping", "VALORANT"), ("LoR", "Legends of Runeterra")];
/// Closing the League client in these phases costs a dodge or a leave.
const COMMITTED: [&str; 7] = ["Matchmaking", "ReadyCheck", "ChampSelect", "GameStart", "InProgress", "Reconnect", "CheckedIntoTournament"];

/// (pid, name without ".exe") of every process.
fn processes() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut e).is_ok();
        while more {
            let mut name = from_wide(&e.szExeFile);
            if name.to_ascii_lowercase().ends_with(".exe") {
                name.truncate(name.len() - 4);
            }
            out.push((e.th32ProcessID, name));
            more = Process32NextW(snapshot, &mut e).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    out
}

fn running(names: &[&str]) -> Vec<u32> {
    if cut_off() {
        return Vec::new();
    }
    processes().into_iter().filter(|(_, p)| names.iter().any(|n| n.eq_ignore_ascii_case(p))).map(|(pid, _)| pid).collect()
}

/// The processes of the clients (in tests: only the stand-in exe).
fn clients() -> Vec<u32> {
    if test_mode() {
        let stem = client_exe().and_then(|e| Some(e.file_stem()?.to_string_lossy().into_owned()));
        return stem.map_or_else(Vec::new, |s| processes().into_iter().filter(|(_, p)| p.eq_ignore_ascii_case(&s)).map(|(pid, _)| pid).collect());
    }
    running(&CLIENTS)
}

pub fn is_running() -> bool {
    !clients().is_empty()
}

/// The Riot Client's full app is up. Riot also keeps a "background mode" running after Windows starts
/// (only RiotClientServices, no window): it has no Play button, so pressing Play there gets 404s.
pub fn full_client_running() -> bool {
    if test_mode() { is_running() } else { !running(&["Riot Client", "RiotClientUx"]).is_empty() }
}

fn league_running() -> bool {
    !running(&["LeagueClientUx", "LeagueClient"]).is_empty()
}

/// Why the clients must not be closed right now.
pub fn block_reason() -> Option<String> {
    if test_mode() {
        return None;
    }
    for (process, name) in GAMES {
        if !running(&[process]).is_empty() {
            return Some(format!("{name} is running. Finish your game before switching accounts."));
        }
    }
    for dir in league_dirs() {
        let Some(phase) = get(&dir.join("lockfile"), "LeagueClient", "/lol-gameflow/v1/gameflow-phase") else { continue };
        let Some(phase) = phase.as_str().filter(|p| COMMITTED.contains(p)) else { continue };
        return Some(
            match phase {
                "Matchmaking" => "You're in queue. Leave the queue first, or switching would pull you out of it.",
                "ReadyCheck" => "You're in a ready check. Switching now would decline it.",
                "ChampSelect" => "You're in champ select. Switching now would count as a dodge.",
                _ => "League says you're in a game. Finish it before switching accounts.",
            }
            .into(),
        );
    }
    None
}

/// Closes the League client and the Riot Client and returns once every process is gone.
pub fn stop() -> Result<(), String> {
    if !is_running() {
        return Ok(());
    }
    // Closed straight away: the Riot Client writes a refreshed session the moment it gets one, so
    // there's nothing to flush, and a polite quit only adds 1-3 seconds.
    let started = Instant::now();
    loop {
        let found = clients();
        if found.is_empty() {
            break;
        }
        for pid in found {
            unsafe {
                // exiting already, or elevated: the timeout reports it
                if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                    let _ = TerminateProcess(h, 1);
                    let _ = CloseHandle(h);
                }
            }
        }
        if started.elapsed() > Duration::from_secs(20) {
            return Err("The Riot Client could not be closed. Close it from the system tray and try again.".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    std::thread::sleep(Duration::from_millis(100)); // file handles can linger (restore also retries)
    Ok(())
}

/// Starts the Riot Client, which signs in with the stored session (and opens League if asked).
pub fn launch(league: bool) -> Result<(), String> {
    // ShellExecute wants COM, and switches run on their own threads
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let exe = client_exe().ok_or("The Riot Client wasn't found. Is it installed?")?;
    let file = wide(&exe.to_string_lossy());
    let folder = wide(&exe.parent().unwrap_or(&exe).to_string_lossy());
    let args = wide(if league { "--launch-product=league_of_legends --launch-patchline=live" } else { "" });
    let result = unsafe { ShellExecuteW(None, w!("open"), PCWSTR(file.as_ptr()), PCWSTR(args.as_ptr()), PCWSTR(folder.as_ptr()), SW_SHOWNORMAL) };
    if result.0 as usize > 32 { Ok(()) } else { Err(format!("Windows couldn't start the Riot Client (error {}).", result.0 as usize)) }
}

// ---------- local APIs ----------

struct Lock {
    port: u16,
    password: String,
}

/// Reads a lockfile (name:pid:port:password:protocol) whose owner process is still the right one.
fn read_lock(file: &Path, process: &str) -> Option<Lock> {
    let text = std::fs::read_to_string(file).ok()?;
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() < 5 {
        return None;
    }
    let (pid, port): (u32, u16) = (parts[1].parse().ok()?, parts[2].parse().ok()?);
    // A lockfile can outlive a crashed client; its port may belong to something else by now.
    processes().iter().any(|(p, name)| *p == pid && name.eq_ignore_ascii_case(process)).then(|| Lock { port, password: parts[3].to_string() })
}

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { ABC[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// Both clients serve their local API over HTTPS with a self-signed certificate. The certificate
/// check is off, so these agents are only ever given 127.0.0.1 addresses and follow no redirects.
fn agent(timeout: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout)))
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).disable_verification(true).build())
        .build()
        .into()
}
static QUICK: LazyLock<ureq::Agent> = LazyLock::new(|| agent(3));

fn address(lock: &Lock, path: &str) -> (String, String) {
    (format!("https://127.0.0.1:{}{path}", lock.port), format!("Basic {}", base64(format!("riot:{}", lock.password).as_bytes())))
}

fn get_bytes(file: &Path, process: &str, path: &str) -> Option<Vec<u8>> {
    let (url, auth) = address(&read_lock(file, process)?, path);
    let mut res = QUICK.get(&url).header("Authorization", &auth).call().ok()?;
    if !res.status().is_success() {
        return None;
    }
    res.body_mut().with_config().limit(8 << 20).read_to_vec().ok()
}

fn get(file: &Path, process: &str, path: &str) -> Option<Value> {
    serde_json::from_slice(&get_bytes(file, process, path)?).ok()
}

/// What the running Riot Client reports about its sign-in.
#[derive(Clone, Default, Debug)]
pub struct Live {
    /// The Riot Client's local API answered.
    pub reachable: bool,
    /// authenticated, needs_credentials, needs_multifactor_verification…
    pub session_type: Option<String>,
    pub puuid: Option<String>,
}

impl Live {
    pub fn authenticated(&self) -> bool {
        self.session_type.as_deref() == Some("authenticated") && self.puuid.is_some()
    }
}

pub fn query() -> Live {
    let mut live = Live::default();
    let Some(session) = get(&lock_file(), "RiotClientServices", "/rso-auth/v1/session") else { return live };
    live.reachable = true;
    live.session_type = session["type"].as_str().map(str::to_string);
    if live.session_type.as_deref() == Some("authenticated") {
        live.puuid = get(&lock_file(), "RiotClientServices", "/rso-auth/v1/authorization").and_then(|a| Some(a["subject"].as_str()?.to_lowercase()));
    }
    live
}

/// The signed-in player's level, icon and ranks, from the League client.
#[derive(Default, Debug)]
pub struct League {
    pub puuid: String,
    pub level: Option<i32>,
    pub icon: Option<i32>,
    pub solo: Option<Rank>,
    pub flex: Option<Rank>,
    pub decay_days: Option<i64>,
    pub decay_warning: bool,
    pub lock: PathBuf,
}

fn int(v: &Value) -> i32 {
    v.as_i64().and_then(|n| i32::try_from(n).ok()).unwrap_or(0)
}

fn read_rank(queues: &Value, queue: &str) -> Option<Rank> {
    let e = queues.get(queue)?;
    let tier = e["tier"].as_str().unwrap_or("");
    if tier.is_empty() || tier == "NONE" {
        return Some(Rank::default());
    }
    let division = e["division"].as_str().filter(|d| *d != "NA").unwrap_or("");
    Some(Rank { tier: tier.into(), division: division.into(), lp: int(&e["leaguePoints"]), wins: int(&e["wins"]), losses: int(&e["losses"]) })
}

pub fn query_league() -> Option<League> {
    for dir in league_dirs() {
        let lock = dir.join("lockfile");
        let Some(me) = get(&lock, "LeagueClient", "/lol-summoner/v1/current-summoner") else { continue };
        let Some(puuid) = me["puuid"].as_str() else { return None };
        let mut info = League {
            puuid: puuid.to_lowercase(),
            level: me["summonerLevel"].as_i64().map(|n| n as i32),
            icon: me["profileIconId"].as_i64().map(|n| n as i32),
            ..Default::default()
        };
        if let Some(ranked) = get(&lock, "LeagueClient", "/lol-ranked/v1/current-ranked-stats") {
            let queues = &ranked["queueMap"];
            info.solo = read_rank(queues, "RANKED_SOLO_5x5");
            info.flex = read_rank(queues, "RANKED_FLEX_SR");
            // Diamond+ inactivity: days left in the decay bank (only meaningful when it's >= 0).
            let warnings = &queues["RANKED_SOLO_5x5"]["warnings"];
            info.decay_days = warnings["daysUntilDecay"].as_i64().filter(|d| *d >= 0);
            info.decay_warning = warnings["displayDecayWarning"] == true;
        }
        info.lock = lock;
        return Some(info);
    }
    None
}

pub fn profile_icon(lock: &Path, icon: i32) -> Option<Vec<u8>> {
    get_bytes(lock, "LeagueClient", &format!("/lol-game-data/assets/v1/profile-icons/{icon}.jpg")).filter(|b| !b.is_empty())
}
pub fn champion_icon(lock: &Path, champion: i32) -> Option<Vec<u8>> {
    get_bytes(lock, "LeagueClient", &format!("/lol-game-data/assets/v1/champion-icons/{champion}.png")).filter(|b| !b.is_empty())
}

fn queue_name(queue: i32, mode: &str) -> String {
    match queue {
        420 => "Ranked Solo",
        440 => "Ranked Flex",
        400 => "Normal Draft",
        430 => "Normal Blind",
        490 => "Quickplay",
        450 => "ARAM",
        900 | 1900 => "URF",
        1020 => "One for All",
        700 => "Clash",
        _ => match mode {
            "CHERRY" => "Arena",
            "ARAM" => "ARAM",
            "URF" => "URF",
            "CLASSIC" => "Summoner's Rift",
            "" => "Game",
            other => return title(other),
        },
    }
    .into()
}

fn stamp(milliseconds: i64) -> Option<Time> {
    Local.timestamp_millis_opt(milliseconds).single()
}

/// The last matched games, newest first. Customs and Practice Tool are left out; games under 5
/// minutes are marked as remakes.
pub fn parse_games(games: &Value, names: &std::collections::HashMap<i32, String>) -> Vec<Game> {
    let mut out: Vec<Game> = games
        .as_array()
        .into_iter()
        .flatten()
        .filter(|g| g["gameType"].as_str().is_none_or(|t| t == "MATCHED_GAME"))
        .filter_map(|g| {
            let p = g["participants"].get(0)?;
            let s = p.get("stats")?;
            let seconds = int(&g["gameDuration"]);
            let champion = int(&p["championId"]);
            let mode = g["gameMode"].as_str().unwrap_or("");
            Some(Game {
                game_id: g["gameId"].as_i64().unwrap_or(0),
                champion_id: champion,
                champion: names.get(&champion).cloned().unwrap_or_default(),
                win: s["win"] == true,
                remake: seconds > 0 && seconds < 300,
                placement: if mode == "CHERRY" { int(&s["subteamPlacement"]) } else { 0 },
                at: g["gameCreation"].as_i64().filter(|ms| *ms > 0).and_then(stamp),
                minutes: seconds / 60,
                mode: queue_name(int(&g["queueId"]), mode),
                kills: int(&s["kills"]),
                deaths: int(&s["deaths"]),
                assists: int(&s["assists"]),
            })
        })
        .collect();
    out.sort_by(|a, b| b.at.cmp(&a.at));
    out.truncate(20);
    out
}

/// None if the League client didn't answer.
pub fn recent_games(lock: &Path) -> Option<Vec<Game>> {
    static NAMES: std::sync::Mutex<Option<std::collections::HashMap<i32, String>>> = std::sync::Mutex::new(None);
    let doc = get(lock, "LeagueClient", "/lol-match-history/v1/products/lol/current-summoner/matches?begIndex=0&endIndex=24")?;
    let games = &doc["games"]["games"];
    if !games.is_array() {
        return None;
    }
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if names.is_none() {
        let all = get(lock, "LeagueClient", "/lol-game-data/assets/v1/champion-summary.json");
        let map: std::collections::HashMap<i32, String> = all
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|c| Some((int(&c["id"]), c["name"].as_str()?.to_string())).filter(|(id, _)| *id > 0))
            .collect();
        *names = (!map.is_empty()).then_some(map);
    }
    Some(parse_games(games, names.as_ref().unwrap_or(&Default::default())))
}

/// Lobby restriction codes meaning "this account can't (or shouldn't) queue", most serious first.
const PENALTIES: [(&str, &str, &str, bool); 14] = [
    ("PlayerBannedRestriction", "Banned", "This account is banned.", true),
    ("PlayerRankedSuspensionRestriction", "Ranked suspended", "This account can't play ranked right now.", true),
    ("PlayerQueueSuspendedRestriction", "Queue suspended", "This account can't use matchmaking right now.", true),
    ("PlayerLeaverQueueLockoutRestriction", "Queue lockout", "Locked out of matchmaking for leaving or going AFK.", true),
    ("PlayerDisruptiveGameplayLockoutRestriction", "Queue lockout", "Locked out of matchmaking for disruptive gameplay.", true),
    ("PlayerLeaverBustedRestriction", "Low priority queue", "Has to wait in low priority queue for leaving games.", true),
    ("PlayerGameBasedRankRestriction", "Ranked restricted", "Has to play normal games before ranked opens again.", true),
    ("PlayerTimeBasedRankRestriction", "Ranked restricted", "Can't play ranked until the restriction ends.", true),
    ("PlayerDodgeRestriction", "Dodge timer", "Can't queue until the dodge timer ends.", true),
    ("PlayerReadyCheckFailRestriction", "Queue timer", "Can't queue for a few minutes after missing ready checks.", true),
    ("PlayerTimedRestriction", "Queue timer", "Temporarily can't queue.", true),
    ("PlayerLeaverTaintedWarningRestriction", "Leaver warning", "Leaving or going AFK in another game will lead to a penalty.", false),
    ("PlayerBingeRestriction", "Playtime limit", "Has hit a playtime limit.", false),
    ("PlayerTimePlayedRestriction", "Playtime limit", "Has hit a playtime limit.", false),
];
const PENALTY_QUEUES: [i32; 5] = [420, 440, 400, 490, 450];

/// The most serious restriction in the lobby's eligibility answer.
pub fn parse_penalty(eligibility: &Value) -> Option<Penalty> {
    let mut best: Option<(usize, Penalty)> = None;
    for q in eligibility.as_array()? {
        if !PENALTY_QUEUES.contains(&int(&q["queueId"])) {
            continue;
        }
        for r in q["restrictions"].as_array().into_iter().flatten() {
            let Some(rank) = PENALTIES.iter().position(|p| r["restrictionCode"] == p.0) else { continue };
            if best.as_ref().is_some_and(|b| b.0 <= rank) {
                continue;
            }
            let (_, name, detail, severe) = PENALTIES[rank];
            let mut until = r["expiredTimestamp"].as_i64().filter(|t| *t > 1_000_000_000_000).and_then(stamp);
            let mut games = None;
            for (key, value) in r["restrictionArgs"].as_object().into_iter().flatten() {
                let text = value.as_str().map_or_else(|| value.to_string(), str::to_string);
                let Some(n) = text.parse::<i64>().ok().filter(|n| *n > 0) else { continue };
                let key = key.to_lowercase();
                if key.contains("game") {
                    games = games.or(i32::try_from(n).ok());
                } else if until.is_none() && key.contains("millis") {
                    until = chrono::TimeDelta::try_milliseconds(n).and_then(|d| now().checked_add_signed(d));
                }
            }
            best = Some((rank, Penalty { name: name.into(), detail: detail.into(), severe, until, games }));
        }
    }
    best.map(|b| b.1)
}

/// Which queues the signed-in player may join, as a penalty. Err when the client didn't answer.
pub fn penalty(lock: &Path) -> Result<Option<Penalty>, ()> {
    let (url, auth) = address(&read_lock(lock, "LeagueClient").ok_or(())?, "/lol-lobby/v2/eligibility/self");
    let mut res = QUICK.post(&url).header("Authorization", &auth).header("Content-Type", "application/json").send("[]").map_err(|_| ())?;
    if !res.status().is_success() {
        return Err(());
    }
    let doc: Value = res.body_mut().read_json().map_err(|_| ())?;
    let mut found = parse_penalty(&doc);
    // Games left on a ranked restriction (only reported here).
    if found.as_ref().is_none_or(|p| p.name == "Ranked restricted" && p.games.is_none()) {
        let left = get(lock, "LeagueClient", "/lol-leaver-buster/v1/ranked-restriction").map_or(0, |v| int(&v["punishedGamesRemaining"]));
        if left > 0 {
            let mut p = found.unwrap_or_else(|| Penalty {
                name: "Ranked restricted".into(),
                detail: PENALTIES[6].2.into(),
                severe: true,
                until: None,
                games: None,
            });
            p.games = Some(left);
            found = Some(p);
        }
    }
    Ok(found)
}

// ---------- pressing Play ----------

/// Pressing Play blocks the request (and the client's whole API) while Riot prepares the launch,
/// about 10-14 s. Sends it on its own thread.
fn send_play(lock: Lock) -> Receiver<Option<u16>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (url, auth) = address(&lock, "/product-launcher/v1/products/league_of_legends/patchlines/live");
        let code = agent(40).post(&url).header("Authorization", &auth).send_empty().ok().map(|r| r.status().as_u16());
        let _ = tx.send(code);
    });
    rx
}

/// Presses Play for League in the running Riot Client, which no longer starts League on its own after
/// signing in. `starting` is called once Riot has accepted the press and is preparing League. True once
/// League's process exists. `timeout` is how long to keep trying before Riot accepts; after that Riot
/// gets another 40 s to start League.
pub fn press_play(timeout: Duration, step: impl Fn(&str), mut starting: impl FnMut()) -> bool {
    if test_mode() {
        starting();
        return true;
    }
    let clock = Instant::now();
    let (mut announced, mut woke) = (false, false);
    let mut last_refusal = 0u16;
    let mut accepted: Option<Duration> = None;
    let mut flying: Option<(Receiver<Option<u16>>, Duration)> = None;
    macro_rules! accept {
        ($how:expr) => {{
            accepted = Some(clock.elapsed());
            step($how);
            if !announced {
                announced = true;
                starting();
            }
        }};
    }
    loop {
        if league_running() {
            step("League started");
            if !announced {
                starting();
            }
            return true;
        }
        if (accepted.is_none() && clock.elapsed() > timeout) || clock.elapsed() > timeout + Duration::from_secs(40) {
            return false;
        }
        // A press is in flight: Riot holds the request while it prepares League.
        if let Some((rx, sent)) = &flying {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => {
                    if accepted.is_none() && clock.elapsed() - *sent > Duration::from_millis(1500) {
                        accept!("Play accepted, Riot is preparing League");
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                answer => {
                    let code = answer.ok().flatten();
                    flying = None;
                    let shown = code.map_or_else(|| "no answer".to_string(), |c| c.to_string());
                    if code.is_some_and(|c| (200..300).contains(&c) || c == 423) {
                        // 423 = already launching or launched
                        if accepted.is_none() {
                            accept!(&format!("Play accepted (HTTP {shown})"));
                        }
                    } else {
                        // Refused after all (it was only slow to answer): press again.
                        if accepted.is_some() {
                            step(&format!("Play was refused after all (HTTP {shown}), pressing again"));
                        }
                        accepted = None;
                        if code == Some(404) && !woke && !full_client_running() {
                            // Background mode: start the full client the way Riot's own shortcut does.
                            woke = true;
                            step("Riot Client was in background mode, waking it");
                            let _ = launch(true);
                        } else if code.is_some_and(|c| c != last_refusal) {
                            step(&format!("Play not ready yet (HTTP {shown}), retrying"));
                        }
                        last_refusal = code.unwrap_or(0);
                        std::thread::sleep(Duration::from_millis(if code == Some(404) { 500 } else { 250 }));
                    }
                }
            }
            continue;
        }
        // Pressed, but League hasn't shown up 20 s later: press once more (Riot answers 423 if it's on its way).
        if let Some(since) = accepted {
            if clock.elapsed() - since < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
            step("League hasn't started 20 s after Play, pressing again");
            accepted = Some(clock.elapsed());
        }
        // The client answers 464 until the account's agreements have loaded, about a second after sign-in.
        let Some(lock) = read_lock(&lock_file(), "RiotClientServices") else {
            std::thread::sleep(Duration::from_millis(300));
            continue;
        };
        flying = Some((send_play(lock), clock.elapsed()));
    }
}

pub fn switch_step(clock: Instant) -> impl Fn(&str) {
    move |what| log(&format!("{:>6.2}s  {what}", clock.elapsed().as_secs_f64()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against a stand-in for the two clients: HTTPS with a self-signed certificate on 127.0.0.1.
    /// RS_LOCKS is a folder with lockfiles "riot" and "league" whose owners have the clients' names.
    #[test]
    #[ignore = "needs the stand-in server"]
    fn talks_to_a_self_signed_local_client() {
        let dir = PathBuf::from(std::env::var("RS_LOCKS").expect("RS_LOCKS"));
        let (riot, league) = (dir.join("riot"), dir.join("league"));
        let session = get(&riot, "RiotClientServices", "/rso-auth/v1/session").expect("GET over self-signed TLS with the password");
        assert_eq!(session["type"], "authenticated");
        assert!(get(&riot, "LeagueClient", "/rso-auth/v1/session").is_none(), "another process's lockfile is ignored");
        assert!(get(&riot, "RiotClientServices", "/missing").is_none());
        assert!(get(&riot, "RiotClientServices", "/moved").is_none(), "redirects aren't followed");
        let found = penalty(&league).expect("POST answered").expect("a penalty");
        assert_eq!((found.name.as_str(), found.games), ("Ranked restricted", Some(3)));
        let code = send_play(read_lock(&riot, "RiotClientServices").unwrap()).recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(code, Some(423));
    }

    #[test]
    fn basic_auth() {
        assert_eq!(base64(b"riot:pw"), "cmlvdDpwdw==");
        assert_eq!(base64(b"abc"), "YWJj");
        assert_eq!(base64(b"ab"), "YWI=");
    }
}
