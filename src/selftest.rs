//! End-to-end test of switching against a fake Riot Client folder (ported from the C# --selftest).
//! It never sees the real client or the real data folder. Windows only; DPAPI needs a signed-in
//! session, so run it on the desktop, not over plain ssh.

use super::*;
use crate::model::{Rank, ladder, now, parse_tags};
use crate::riot::{parse_games, parse_penalty};
use serde_json::json;
use std::path::PathBuf;

const A: &str = "aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb";

fn b64(s: &str) -> String {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    s.as_bytes()
        .chunks(3)
        .flat_map(|c| {
            let n = c.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
            (0..=c.len()).map(move |i| ABC[(n >> (18 - 6 * i) & 63) as usize] as char)
        })
        .collect()
}

fn yaml(sub: &str, name: &str, tag: &str, cpid: &str, refresh: &str) -> String {
    let payload = json!({"sub": sub, "acct": {"game_name": name, "tag_line": tag}, "lol_region": [{"cpid": cpid, "active": true}]});
    let jwt = format!("{}.{}.sig", b64(r#"{"alg":"RS256"}"#), b64(&payload.to_string()));
    format!(
        "psl:\n    authorization:\n        riot-client:\n            claims: null\n            id_token: \"{jwt}\"\n            refresh_token: \"{refresh}\"\n            refresh_token_write_count: 1\nrso-authenticator:\n    tdid:\n        value: \"DEVICE-COOKIE-123\"\n"
    )
}

fn write_live(text: &str) {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    std::fs::create_dir_all(riot::data_dir()).unwrap();
    std::fs::write(riot::session_file(), text).unwrap();
    // Make sure the change is seen even within the file system's timestamp resolution.
    let later = SystemTime::now() + Duration::from_secs(N.fetch_add(100, SeqCst));
    std::fs::File::options().write(true).open(riot::session_file()).unwrap().set_modified(later).unwrap();
}

fn live() -> String {
    std::fs::read_to_string(riot::session_file()).unwrap()
}

fn saved(s: &Switcher, id: &str) -> String {
    session::yaml_in(&s.core().store.load_session(id).unwrap()).unwrap()
}

#[test]
#[ignore = "needs a signed-in Windows session (DPAPI) and starts a stand-in process"]
fn switching_end_to_end() {
    let root = std::env::temp_dir().join(format!("riftswitch-selftest-{}", std::process::id()));
    let (data, riot_dir) = (root.join("data"), root.join("riot"));
    std::fs::create_dir_all(&data).unwrap();
    // a stand-in "Riot Client" that stays running: a copy of cmd.exe under its own name
    let exe: PathBuf = root.join("FakeRiotForSelfTest.exe");
    std::fs::copy(std::env::var("ComSpec").unwrap(), &exe).unwrap();
    // SAFETY: this is the only test that runs with --ignored, and it sets these before using them.
    unsafe {
        std::env::set_var("RIFTSWITCH_DATA", &data);
        std::env::set_var("RIFTSWITCH_RIOT_DIR", &riot_dir);
        std::env::set_var("RIFTSWITCH_RIOT_EXE", &exe);
    }
    assert!(riot::test_mode() && riot::data_dir().starts_with(&root));

    let notes: Arc<Mutex<Vec<String>>> = Default::default();
    let heard = notes.clone();
    let sw = Switcher::new(Store::load(data.clone()), move |n| {
        if let Note::Notice(o) = n {
            heard.lock().unwrap().push(o.title)
        }
    });
    let extra = riot::data_dir().join("extra.dat");

    // 1. A is signed in with "Stay signed in": the first tick saves it.
    write_live(&yaml(A, "MainGuy", "EUW", "EUW1", "refreshA1-xxxxxxxxxxxxxxxxxxxxxxxx"));
    std::fs::write(&extra, "A-extra").unwrap();
    sw.tick();
    let a = sw.core().store.find(A).cloned().expect("signed-in account saved on first look");
    assert_eq!((a.riot_id().as_str(), a.region().as_str()), ("MainGuy#EUW", "EUW"));
    assert_eq!(sw.core().active.as_deref(), Some(A));
    assert!(notes.lock().unwrap().iter().any(|t| t.contains("Added")));

    // 2. The client rotates the refresh token: the saved copy follows.
    write_live(&yaml(A, "MainGuy", "EUW", "EUW1", "refreshA2-xxxxxxxxxxxxxxxxxxxxxxxx"));
    sw.tick();
    assert!(saved(&sw, A).contains("refreshA2"));

    // 3. Add account: signed out, device cookie kept.
    assert_eq!(sw.begin_add().kind, Kind::Info);
    assert!(sw.core().adding);
    assert!(!live().contains("refresh_token") && live().contains("DEVICE-COOKIE-123"));
    assert!(!extra.exists() && saved(&sw, A).contains("refreshA2"));
    riot::stop().unwrap();

    // 4. The user signs in to B: saved automatically.
    notes.lock().unwrap().clear();
    write_live(&yaml(B, "SmurfGal", "1234", "NA1", "refreshB1-xxxxxxxxxxxxxxxxxxxxxxxx"));
    sw.tick();
    assert_eq!(sw.core().store.accounts.len(), 2);
    assert!(!sw.core().adding && notes.lock().unwrap().iter().any(|t| t.contains("SmurfGal")));

    // 5. Switch to A.
    let r = sw.switch(A, true);
    assert_eq!(r.kind, Kind::Success, "{r:?}");
    assert!(live().contains("refreshA2"));
    assert_eq!(std::fs::read_to_string(&extra).unwrap(), "A-extra");
    assert!(saved(&sw, B).contains("refreshB1"));
    assert!(sw.core().active.as_deref() == Some(A) && sw.core().store.find(A).unwrap().last_used.is_some());
    std::thread::sleep(Duration::from_millis(400));
    assert!(riot::is_running(), "client launched after switching");

    // 6. A's token rotates while running; switching to B saves it first.
    write_live(&yaml(A, "MainGuy", "EUW", "EUW1", "refreshA3-xxxxxxxxxxxxxxxxxxxxxxxx"));
    assert_eq!(sw.switch(B, false).kind, Kind::Success);
    assert!(saved(&sw, A).contains("refreshA3"));
    assert!(live().contains("refreshB1") && !extra.exists());

    // 7. A fresh store reads both back, in order; the files are encrypted.
    let again = Store::load(data.clone());
    assert!(again.accounts.len() == 2 && again.accounts[0].id == A && again.accounts[1].id == B);
    assert!(session::yaml_in(&again.load_session(A).unwrap()).unwrap().contains("refreshA3"));
    let raw = std::fs::read(data.join("sessions").join(format!("{A}.dat"))).unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("refreshA3"));

    // 8. A sign-in without "Stay signed in" is not saved.
    write_live(&yaml("cccccccc-3333-4333-8333-cccccccccccc", "NoPersist", "X", "EUW1", "null"));
    sw.tick();
    assert_eq!(sw.core().store.accounts.len(), 2);

    // 8b. The "can't be saved" banner.
    let signed_in = Live { reachable: true, session_type: Some("authenticated".into()), puuid: Some(A.into()) };
    let of = |sub, refresh| session::inspect(&yaml(sub, "n", "t", "EUW1", refresh));
    assert!(!unsaved(&signed_in, &of(A, "refreshA9-xxxxxxxxxxxxxxxxxxxxxxxx")));
    assert!(unsaved(&signed_in, &of(A, "null")));
    assert!(unsaved(&signed_in, &of(B, "refreshB9-xxxxxxxxxxxxxxxxxxxxxxxx")));
    assert!(!unsaved(&Live { reachable: true, session_type: Some("needs_credentials".into()), puuid: None }, &of(A, "null")));

    // 8c. Tags, reorder.
    {
        let mut core = sw.core();
        core.store.accounts[0].tags = parse_tags("Main, EUW");
        core.store.accounts[1].tags = parse_tags("smurf, euw");
        assert_eq!(core.store.all_tags(), ["EUW", "Main", "smurf"]);
        let first = core.store.accounts[0].id.clone();
        core.store.move_to(&first, 1);
        core.store.save().unwrap();
        let reread = Store::load(data.clone());
        assert_eq!(reread.accounts[1].id, first);
        assert_eq!(reread.accounts[1].tags, ["Main", "EUW"]);
    }

    // 8d. A zeroed list falls back to the backup; with both gone, the sessions rebuild it.
    let list = data.join("accounts.json");
    std::fs::write(&list, [0u8; 2048]).unwrap();
    let fallback = Store::load(data.clone());
    assert!(fallback.used_backup && fallback.accounts.len() == 2);
    assert!(std::fs::read_dir(&data).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("accounts.json.broken-")));
    std::fs::write(&list, [0u8; 2048]).unwrap();
    std::fs::remove_file(data.join("accounts.json.bak")).unwrap();
    let rebuilt = Store::load(data.clone());
    assert_eq!(rebuilt.recovered, 2);
    assert_eq!(rebuilt.find(A).unwrap().riot_id(), "MainGuy#EUW");
    assert!(session::yaml_in(&rebuilt.load_session(A).unwrap()).unwrap().contains("refreshA3"));
    let clean = Store::load(data.clone());
    assert!(clean.recovered == 0 && !clean.used_backup && clean.accounts.len() == 2);

    // 9. A stale lockfile from a crashed client is ignored (owner process check).
    std::fs::create_dir_all(riot_dir.join("Config")).unwrap();
    std::fs::write(riot_dir.join("Config").join("lockfile"), format!("Riot Client:{}:1:pw:https", std::process::id())).unwrap();
    assert!(!riot::query().reachable);

    riot::stop().unwrap();
    assert!(!riot::is_running());
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn ranks_history_and_badges() {
    let rank = |tier: &str, division: &str, lp| Rank { tier: tier.into(), division: division.into(), lp, ..Default::default() };
    let mut acc = Account { id: "d".into(), game_name: "Climber".into(), tag_line: "EUW".into(), platform: "EUW1".into(), ..Default::default() };
    acc.record_solo(&rank("GOLD", "I", 80), now());
    assert_eq!(acc.session_start.as_ref().unwrap().value(), Some(3 * 400 + 3 * 100 + 80));
    assert_eq!(acc.lp_delta(), None);
    let plat = rank("PLATINUM", "IV", 15);
    acc.solo = Some(plat.clone());
    acc.record_solo(&plat, now());
    assert_eq!(acc.lp_delta(), Some(35), "counts across a promotion");
    acc.record_solo(&plat, now());
    assert!(acc.rank_history.len() == 2 && acc.spark().is_some());
    acc.session_pending = true;
    acc.record_solo(&plat, now());
    assert_eq!(acc.lp_delta(), None);
    let gold = rank("GOLD", "I", 90);
    acc.solo = Some(gold.clone());
    acc.record_solo(&gold, now());
    assert_eq!(acc.lp_delta(), Some(-25));
    assert_eq!(ladder("MASTER", "I", 120), Some(2920));
    assert_eq!(ladder("", "", 0), None);
    assert_eq!(acc.links()[0].1, "https://op.gg/lol/summoners/euw/Climber-EUW");
    assert!(acc.links()[1].1.contains("/euw1/Climber-EUW/"));
    acc.streak = Some(3);
    assert_eq!(acc.shown_streak(), Some(3));
    acc.streak = Some(-1);
    assert_eq!(acc.shown_streak(), None);
    acc.saved_at = now().checked_sub_signed(TimeDelta::days(30));
    assert!(acc.stale(now()) && acc.age_text(now()).unwrap().contains("30 days"));
}

#[test]
fn games_penalties_and_decay() {
    let t0 = now().timestamp_millis() - 3_600_000;
    let game = |id: i64, kind: &str, mode: &str, queue: i32, seconds: i32, at: i64, champion: i32, win: bool, place: i32| {
        json!({"gameId": id, "gameType": kind, "gameMode": mode, "queueId": queue, "gameDuration": seconds, "gameCreation": at,
               "participants": [{"championId": champion, "stats": {"win": win, "kills": 7, "deaths": 2, "assists": 9, "subteamPlacement": place}}]})
    };
    let games = json!([
        game(1, "CUSTOM_GAME", "PRACTICETOOL", 3140, 3527, t0, 114, false, 0),
        game(2, "MATCHED_GAME", "CLASSIC", 420, 1800, t0 - 3_000_000, 103, true, 0),
        game(3, "MATCHED_GAME", "CLASSIC", 420, 200, t0 - 6_000_000, 103, false, 0),
        game(4, "MATCHED_GAME", "CLASSIC", 420, 1700, t0 - 9_000_000, 64, true, 0),
        game(5, "MATCHED_GAME", "CHERRY", 1700, 1400, t0 - 12_000_000, 64, false, 2),
        game(6, "MATCHED_GAME", "ARAM", 450, 1200, t0 - 15_000_000, 22, false, 0),
    ]);
    let recent = parse_games(&games, &[(103, "Ahri".to_string())].into());
    assert!(recent.len() == 5 && recent[0].game_id == 2);
    assert!(recent[0].champion == "Ahri" && recent[0].mode == "Ranked Solo" && recent[0].tip(now()).contains("7/2/9"));
    assert!(recent[1].remake && recent[3].result() == "2nd place" && recent[3].mode == "Arena");
    assert_eq!(streak_of(&recent), Some(2), "remakes are skipped");

    let until = now().timestamp_millis() + 25 * 60_000;
    let eligibility = json!([
        {"queueId": 430, "restrictions": [{"restrictionCode": "QueueDisabled"}]},
        {"queueId": 400, "restrictions": [{"restrictionCode": "PlayerDodgeRestriction", "expiredTimestamp": 0}]},
        {"queueId": 420, "restrictions": [{"restrictionCode": "PlayerLeaverQueueLockoutRestriction", "expiredTimestamp": until}]},
    ]);
    let mut a = Account::default();
    a.apply_penalty(parse_penalty(&eligibility));
    assert!(a.penalty_text(now()).unwrap().starts_with("Queue lockout · 25 min"));
    a.penalty_until = now().checked_sub_signed(TimeDelta::minutes(1));
    assert_eq!(a.penalty_text(now()), None, "an expired penalty disappears");
    assert_eq!(parse_penalty(&json!([{"queueId": 420, "restrictions": []}, {"queueId": 430, "restrictions": [{"restrictionCode": "QueueDisabled"}]}])), None);
    a.apply_penalty(parse_penalty(&json!([{"queueId": 420, "restrictions": [{"restrictionCode": "PlayerGameBasedRankRestriction", "restrictionArgs": {"gamesRemaining": "4"}}]}])));
    assert_eq!(a.penalty_text(now()).unwrap(), "Ranked restricted · 4 games");

    let mut d = Account { solo: Some(Rank { tier: "MASTER".into(), lp: 824, ..Default::default() }), ..Default::default() };
    apply_decay(&mut d, Some(13), false, true, now());
    assert!(d.decay_text(now()) == "Decay in 13 days" && !d.decay_urgent(now()));
    d.decay_at = now().checked_add_signed(TimeDelta::days(2));
    assert!(d.decay_urgent(now()));
    d.solo = Some(Rank { tier: "EMERALD".into(), division: "I".into(), lp: 50, ..Default::default() });
    assert_eq!(d.decay_days(now()), None);
}

#[test]
fn session_packs_stay_inside_the_folder() {
    let packed = session::pack(&[("RiotGamesPrivateSettings.yaml".into(), b"x".to_vec()), (r"sub\other.dat".into(), vec![7; 300])]);
    assert_eq!(&packed[..6], b"\x05RSWP1");
    assert_eq!(session::unpack(&packed).unwrap()[1].1.len(), 300);
    assert!(session::unpack(&packed[..packed.len() - 1]).is_err(), "a cut pack is refused");
    let dir = std::env::temp_dir().join(format!("riftswitch-pack-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("keep"), "live").unwrap();
    for bad in [r"..\evil", r"C:\evil", r"\evil", r"a\..\..\evil", ""] {
        let p = session::pack(&[(bad.into(), vec![1])]);
        assert!(session::restore(&dir, &p).is_err(), "{bad}");
        assert!(dir.join("keep").exists(), "nothing is deleted for a bad pack");
    }
    session::restore(&dir, &packed).unwrap();
    assert!(dir.join("sub").join("other.dat").exists() && !dir.join("keep").exists());
    std::fs::remove_dir_all(dir).ok();
}

/// Reads data the C# version wrote (tools in the release notes make it), then writes it back for C#
/// to read. RS_COMPAT is that scratch data folder.
#[test]
#[ignore = "needs a data folder written by the C# version"]
fn reads_csharp_data() {
    let dir = PathBuf::from(std::env::var("RS_COMPAT").expect("RS_COMPAT"));
    // SAFETY: run on its own, by name.
    unsafe { std::env::set_var("RIFTSWITCH_DATA", &dir) };
    let mut store = Store::load(dir.clone());
    assert!(!store.used_backup && store.recovered == 0, "the C# list reads as it is");
    assert_eq!(store.accounts.len(), 2);
    let a = store.find(A).unwrap().clone();
    assert_eq!((a.label.as_str(), a.note.as_str(), a.color.as_str()), ("Main", "caf\u{e9} \"quoted\"", "#9B7BFF"));
    assert_eq!(a.tags, ["Main", "EUW"]);
    assert_eq!(a.solo.as_ref().unwrap().short(), "Diamond II \u{b7} 45 LP");
    assert_eq!((a.level, a.icon_id, a.streak, a.penalty_games), (Some(412), Some(5), Some(3), Some(4)));
    assert_eq!(a.rank_history.len(), 1);
    assert_eq!(a.session_start.as_ref().unwrap().lp, 45);
    assert_eq!(a.recent.len(), 1);
    assert!(a.recent[0].win && a.recent[0].champion == "Ahri" && a.recent[0].at.is_some());
    assert!(a.saved_at.is_some() && a.last_used.is_some() && a.decay_at.is_some() && a.penalty_until.is_some());
    assert!(a.decay_warn && a.penalty_severe);
    let b = store.find(B).unwrap();
    assert!(b.solo.is_none() && b.last_used.is_none() && b.penalty.is_none() && b.recent.is_empty());
    for id in [A, B] {
        let pack = store.load_session(id).expect("a session C# encrypted decrypts");
        assert_eq!(session::inspect(&session::yaml_in(&pack).unwrap()).puuid.as_deref(), Some(id));
    }
    let mut set = crate::settings::Settings::load();
    assert!(set.compact && set.theme == 2 && !set.show_spark && set.hotkey_key == 0x51 && set.hotkey_modifiers == 6);
    store.find_mut(A).unwrap().label = "FromRust".into();
    let pack = store.load_session(A).unwrap();
    let who = session::inspect(&session::yaml_in(&pack).unwrap());
    store.upsert(&who, &pack).unwrap(); // a session Rust encrypts
    store.save().unwrap();
    set.theme = 1;
    set.save();
}
