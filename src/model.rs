//! Accounts as saved in accounts.json (the same file and field names as the C# versions), and the
//! texts the cards show for them. No Windows calls: everything takes `now`.

use chrono::{DateTime, Local, NaiveDateTime, TimeDelta, TimeZone};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub type Time = DateTime<Local>;

pub fn now() -> Time {
    Local::now()
}

/// .NET's timestamps: with an offset, or without one (local). Year 1 is "never".
pub mod stamp {
    use super::*;

    pub fn parse(s: &str) -> Option<Time> {
        if s.starts_with("0001-") {
            return None;
        }
        if let Ok(t) = DateTime::parse_from_rfc3339(s) {
            return Some(t.with_timezone(&Local));
        }
        let naive = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f").ok()?;
        Local.from_local_datetime(&naive).earliest()
    }

    fn write(t: &Time) -> String {
        t.to_rfc3339_opts(chrono::SecondsFormat::Micros, false)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Time>, D::Error> {
        Ok(Option::<String>::deserialize(d)?.and_then(|s| parse(&s)))
    }

    pub fn serialize<S: Serializer>(t: &Option<Time>, s: S) -> Result<S::Ok, S::Error> {
        t.as_ref().map(write).serialize(s)
    }

    /// For the fields C# can't read as null.
    pub fn required<S: Serializer>(t: &Option<Time>, s: S) -> Result<S::Ok, S::Error> {
        t.as_ref().map_or_else(|| "0001-01-01T00:00:00".to_string(), write).serialize(s)
    }
}

/// A `null` in the file means the default.
fn or_default<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

const TIERS: [&str; 7] = ["IRON", "BRONZE", "SILVER", "GOLD", "PLATINUM", "EMERALD", "DIAMOND"];
const DIVISIONS: [&str; 4] = ["IV", "III", "II", "I"];

fn apex(tier: &str) -> bool {
    matches!(tier, "MASTER" | "GRANDMASTER" | "CHALLENGER")
}

/// "GOLD" to "Gold".
pub fn title(word: &str) -> String {
    let mut c = word.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c.flat_map(char::to_lowercase)).collect())
}

/// Position on the ladder in LP (Iron IV 0 LP = 0, each division 100, Master+ = 2800 + LP).
pub fn ladder(tier: &str, division: &str, lp: i32) -> Option<i32> {
    if apex(tier) {
        return Some(2800 + lp);
    }
    let t = TIERS.iter().position(|x| *x == tier)?;
    let d = DIVISIONS.iter().position(|x| *x == division)?;
    Some(t as i32 * 400 + d as i32 * 100 + lp)
}

/// 0xRRGGBB of a tier.
pub fn tier_colour(tier: &str) -> u32 {
    match tier {
        "IRON" => 0x8E8A86,
        "BRONZE" => 0xC08458,
        "SILVER" => 0xA9B7C4,
        "GOLD" => 0xE6B54A,
        "PLATINUM" => 0x3FC1AE,
        "EMERALD" => 0x33C474,
        "DIAMOND" => 0x7F95FF,
        "MASTER" => 0xB866F0,
        "GRANDMASTER" => 0xEE5A55,
        "CHALLENGER" => 0xF4D35E,
        _ => 0x8A8D99,
    }
}

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct Rank {
    /// IRON to CHALLENGER, "" = unranked.
    #[serde(deserialize_with = "or_default")]
    pub tier: String,
    /// I to IV, "" for apex tiers.
    #[serde(deserialize_with = "or_default")]
    pub division: String,
    pub lp: i32,
    pub wins: i32,
    pub losses: i32,
}

impl Rank {
    pub fn ranked(&self) -> bool {
        !self.tier.is_empty()
    }
    pub fn tier_name(&self) -> String {
        if self.ranked() { title(&self.tier) } else { "Unranked".into() }
    }
    pub fn short(&self) -> String {
        if !self.ranked() {
            "Unranked".into()
        } else if apex(&self.tier) {
            format!("{} · {} LP", self.tier_name(), self.lp)
        } else {
            format!("{} {} · {} LP", self.tier_name(), self.division, self.lp)
        }
    }
    pub fn lp_line(&self) -> String {
        if !self.ranked() {
            String::new()
        } else if apex(&self.tier) {
            format!("{} LP", self.lp)
        } else {
            format!("{} · {} LP", self.division, self.lp)
        }
    }
    pub fn record(&self) -> String {
        match self.wins + self.losses {
            0 => String::new(),
            n => format!("{}W {}L · {}%", self.wins, self.losses, (100.0 * f64::from(self.wins) / f64::from(n)).round()),
        }
    }
}

/// A solo-queue rank at a moment in time.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default, rename_all = "PascalCase")]
pub struct RankPoint {
    #[serde(with = "stamp")]
    pub at: Option<Time>,
    #[serde(deserialize_with = "or_default")]
    pub tier: String,
    #[serde(deserialize_with = "or_default")]
    pub division: String,
    pub lp: i32,
}

impl RankPoint {
    pub fn value(&self) -> Option<i32> {
        ladder(&self.tier, &self.division, self.lp)
    }
    pub fn name(&self) -> String {
        if self.tier.is_empty() {
            return "Unranked".into();
        }
        let division = if self.division.is_empty() || apex(&self.tier) { String::new() } else { format!(" {}", self.division) };
        format!("{}{division} {} LP", title(&self.tier), self.lp)
    }
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default, rename_all = "PascalCase")]
pub struct Game {
    pub game_id: i64,
    pub champion_id: i32,
    #[serde(deserialize_with = "or_default")]
    pub champion: String,
    pub win: bool,
    pub remake: bool,
    /// Arena placement (1-8), 0 elsewhere.
    pub placement: i32,
    #[serde(serialize_with = "stamp::required", deserialize_with = "stamp::deserialize")]
    pub at: Option<Time>,
    pub minutes: i32,
    #[serde(deserialize_with = "or_default")]
    pub mode: String,
    pub kills: i32,
    pub deaths: i32,
    pub assists: i32,
}

/// "just now", "5 min ago", "3 h ago", "yesterday", "4 days ago"
fn ago(span: TimeDelta, just_under_minutes: i64) -> String {
    let minutes = span.num_minutes();
    if minutes < just_under_minutes {
        "just now".into()
    } else if minutes < 60 {
        format!("{} min ago", minutes.max(1))
    } else if minutes < 24 * 60 {
        format!("{} h ago", minutes / 60)
    } else if minutes < 48 * 60 {
        "yesterday".into()
    } else {
        format!("{} days ago", minutes / (24 * 60))
    }
}

impl Game {
    pub fn result(&self) -> String {
        if self.remake {
            "Remake".into()
        } else if self.placement > 0 {
            let n = self.placement;
            format!("{n}{} place", match n { 1 => "st", 2 => "nd", 3 => "rd", _ => "th" })
        } else if self.win {
            "Win".into()
        } else {
            "Loss".into()
        }
    }
    pub fn tip(&self, now: Time) -> String {
        let champion = if self.champion.is_empty() { format!("Champion {}", self.champion_id) } else { self.champion.clone() };
        let when = self.at.map_or_else(String::new, |at| ago(now - at, 0));
        format!("{champion} · {}\n{} · {}/{}/{} · {} min\n{when}", self.result(), self.mode, self.kills, self.deaths, self.assists, self.minutes)
    }
}

/// Wins (positive) or losses (negative) in a row, newest first, remakes skipped.
pub fn streak_of(newest_first: &[Game]) -> Option<i32> {
    let mut games = newest_first.iter().filter(|g| !g.remake);
    let first = games.next()?.win;
    let n = 1 + games.take_while(|g| g.win == first).count() as i32;
    Some(if first { n } else { -n })
}

/// A queue penalty read from the League client.
#[derive(Clone, Debug, PartialEq)]
pub struct Penalty {
    pub name: String,
    pub detail: String,
    pub severe: bool,
    pub until: Option<Time>,
    pub games: Option<i32>,
}

pub const PALETTE: [&str; 8] = ["#E0B95B", "#5BC0EB", "#9B7BFF", "#F2667A", "#4FD1A5", "#F59F45", "#E879C6", "#8FA3B8"];

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default, rename_all = "PascalCase")]
pub struct Account {
    /// PUUID.
    #[serde(deserialize_with = "or_default")]
    pub id: String,
    #[serde(deserialize_with = "or_default")]
    pub game_name: String,
    #[serde(deserialize_with = "or_default")]
    pub tag_line: String,
    #[serde(deserialize_with = "or_default")]
    pub platform: String,
    #[serde(serialize_with = "stamp::required", deserialize_with = "stamp::deserialize")]
    pub saved_at: Option<Time>,
    #[serde(with = "stamp")]
    pub last_used: Option<Time>,
    pub order: i32,
    #[serde(deserialize_with = "or_default")]
    pub label: String,
    #[serde(deserialize_with = "or_default")]
    pub note: String,
    #[serde(deserialize_with = "or_default")]
    pub color: String,
    pub needs_sign_in: bool,
    pub solo: Option<Rank>,
    pub flex: Option<Rank>,
    pub level: Option<i32>,
    pub icon_id: Option<i32>,
    #[serde(with = "stamp")]
    pub rank_updated: Option<Time>,
    #[serde(deserialize_with = "or_default")]
    pub tags: Vec<String>,
    /// Solo rank each time it changed (newest last).
    #[serde(deserialize_with = "or_default")]
    pub rank_history: Vec<RankPoint>,
    /// Solo rank when the current (or last) session on this account started.
    pub session_start: Option<RankPoint>,
    /// Set when the account becomes active; the next rank reading starts the session.
    pub session_pending: bool,
    pub streak: Option<i32>,
    #[serde(deserialize_with = "or_default")]
    pub recent: Vec<Game>,
    /// When solo rank starts decaying if no ranked games are played.
    #[serde(with = "stamp")]
    pub decay_at: Option<Time>,
    pub decay_warn: bool,
    pub penalty: Option<String>,
    #[serde(deserialize_with = "or_default")]
    pub penalty_detail: String,
    #[serde(with = "stamp")]
    pub penalty_until: Option<Time>,
    pub penalty_games: Option<i32>,
    pub penalty_severe: bool,
}

impl Account {
    pub fn riot_id(&self) -> String {
        if self.tag_line.is_empty() { self.game_name.clone() } else { format!("{}#{}", self.game_name, self.tag_line) }
    }
    pub fn display_name(&self) -> String {
        [&self.label, &self.game_name].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_else(|| "Unknown account".into())
    }
    pub fn show_riot_id(&self) -> bool {
        !self.label.is_empty() && !self.game_name.is_empty()
    }
    pub fn initial(&self) -> String {
        self.display_name().chars().next().map_or_else(|| "?".into(), |c| c.to_uppercase().collect())
    }
    pub fn region(&self) -> String {
        let p = self.platform.to_uppercase();
        let known = match p.as_str() {
            "EUW1" => "EUW", "EUN1" => "EUNE", "NA1" => "NA", "KR" => "KR", "BR1" => "BR", "LA1" => "LAN", "LA2" => "LAS",
            "OC1" => "OCE", "TR1" => "TR", "RU" => "RU", "JP1" => "JP", "PH2" => "PH", "SG2" => "SG", "TH2" => "TH",
            "TW2" => "TW", "VN2" => "VN", "ME1" => "ME", "PBE1" => "PBE",
            other => other.trim_end_matches(|c: char| c.is_ascii_digit()),
        };
        known.to_string()
    }

    /// The account's colour (0xRRGGBB): the chosen one, else one that stays the same for this id.
    pub fn colour(&self) -> u32 {
        let pick = if self.color.is_empty() {
            PALETTE[self.id.bytes().fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b.into())) % PALETTE.len()]
        } else {
            &self.color
        };
        u32::from_str_radix(pick.trim_start_matches('#'), 16).map_or(0x808080, |c| c & 0x00FF_FFFF)
    }

    /// Records a new solo rank: a history point if it changed, the session start if one is pending.
    pub fn record_solo(&mut self, r: &Rank, now: Time) {
        if !r.ranked() {
            return;
        }
        let point = RankPoint { at: Some(now), tier: r.tier.clone(), division: r.division.clone(), lp: r.lp };
        if self.rank_history.last().is_none_or(|last| last.value() != point.value()) {
            self.rank_history.push(point.clone());
            let extra = self.rank_history.len().saturating_sub(300);
            self.rank_history.drain(..extra);
        }
        if self.session_pending || self.session_start.is_none() {
            self.session_start = Some(point);
            self.session_pending = false;
        }
    }

    /// LP gained or lost since the session started (across promotions).
    pub fn lp_delta(&self) -> Option<i32> {
        let from = self.session_start.as_ref()?.value()?;
        let s = self.solo.as_ref()?;
        let now = ladder(&s.tier, &s.division, s.lp)?;
        (now != from).then_some(now - from)
    }

    /// Wins or losses in a row, when there are at least two.
    pub fn shown_streak(&self) -> Option<i32> {
        self.streak.filter(|s| s.abs() >= 2)
    }

    pub fn decay_days(&self, now: Time) -> Option<i64> {
        let at = self.decay_at?;
        let applies = self.solo.as_ref().is_some_and(|s| s.tier == "DIAMOND" || apex(&s.tier));
        applies.then(|| ((at - now).num_seconds() as f64 / 86_400.0).ceil().max(0.0) as i64)
    }
    pub fn decay_urgent(&self, now: Time) -> bool {
        self.decay_days(now).is_some_and(|d| d <= 3 || self.decay_warn)
    }
    pub fn decay_text(&self, now: Time) -> String {
        match self.decay_days(now) {
            None => String::new(),
            Some(0) => "Decaying".into(),
            Some(1) => "Decay in 1 day".into(),
            Some(d) => format!("Decay in {d} days"),
        }
    }
    pub fn decay_tip(&self, now: Time) -> String {
        if self.decay_days(now) == Some(0) {
            return "This account is losing LP to inactivity. Play a ranked solo game to stop it.".into();
        }
        let day = self.decay_at.map_or_else(String::new, |t| t.format("%a %-d %b").to_string());
        format!("Solo rank starts decaying on {day} unless you play ranked solo. Each game adds days back.")
    }

    pub fn apply_penalty(&mut self, p: Option<Penalty>) {
        self.penalty_detail = p.as_ref().map_or_else(String::new, |p| p.detail.clone());
        self.penalty_until = p.as_ref().and_then(|p| p.until);
        self.penalty_games = p.as_ref().and_then(|p| p.games);
        self.penalty_severe = p.as_ref().is_some_and(|p| p.severe);
        self.penalty = p.map(|p| p.name);
    }
    /// The badge text of a penalty that hasn't run out.
    pub fn penalty_text(&self, now: Time) -> Option<String> {
        let name = self.penalty.as_ref()?;
        if let Some(until) = self.penalty_until {
            if until <= now {
                return None;
            }
            let seconds = (until - now).num_seconds() as f64;
            let left = if seconds < 3600.0 {
                format!("{} min left", (seconds / 60.0).ceil().max(1.0))
            } else if seconds < 48.0 * 3600.0 {
                format!("{} h left", (seconds / 3600.0).ceil())
            } else {
                format!("{} days left", (seconds / 86_400.0).ceil())
            };
            return Some(format!("{name} · {left}"));
        }
        Some(match self.penalty_games {
            Some(g) => format!("{name} · {g} game{}", if g == 1 { "" } else { "s" }),
            None => name.clone(),
        })
    }
    pub fn penalty_tip(&self) -> String {
        let ends = self.penalty_until.map_or_else(String::new, |u| format!("\nEnds {}.", u.format("%a %-d %b, %H:%M")));
        format!("{}{ends}\nChecked while League was open on this account.", self.penalty_detail)
    }

    /// Ladder values for the history graph (at most the last 30).
    pub fn spark(&self) -> Option<Vec<i32>> {
        let all: Vec<i32> = self.rank_history.iter().filter_map(RankPoint::value).collect();
        (all.len() >= 2).then(|| all[all.len().saturating_sub(30)..].to_vec())
    }
    pub fn spark_tip(&self) -> String {
        let ranked: Vec<&RankPoint> = self.rank_history.iter().filter(|p| p.value().is_some()).collect();
        let (Some(first), Some(last)) = (ranked.first(), ranked.last()) else { return String::new() };
        // the first of equal peaks
        let peak = ranked.iter().rev().max_by_key(|p| p.value()).unwrap_or(first);
        let day = |p: &RankPoint| p.at.map_or_else(String::new, |t| t.format("%-d %b").to_string());
        format!("LP history since {}: {} → {}\nPeak: {} ({})", day(first), first.name(), last.name(), peak.name(), day(peak))
    }

    pub fn age_text(&self, now: Time) -> Option<String> {
        Some(format!("Sign-in saved {}", ago(now - self.saved_at?, 2)))
    }
    /// Not refreshed for 3 weeks: Riot may ask for the password again.
    pub fn stale(&self, now: Time) -> bool {
        self.saved_at.is_some_and(|t| now - t > TimeDelta::days(21))
    }

    fn name_tag(&self) -> String {
        format!("{}-{}", self.game_name, self.tag_line)
            .bytes()
            .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
            .collect()
    }
    pub fn links(&self) -> [(&'static str, String); 3] {
        let (region, platform, who) = (self.region().to_lowercase(), self.platform.to_lowercase(), self.name_tag());
        [
            ("op.gg", format!("https://op.gg/lol/summoners/{region}/{who}")),
            ("u.gg", format!("https://u.gg/lol/profile/{platform}/{who}/overview")),
            ("League of Graphs", format!("https://www.leagueofgraphs.com/summoner/{region}/{who}")),
        ]
    }

    /// Does the quick switcher's search match?
    pub fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        q.is_empty()
            || [self.display_name(), self.riot_id(), self.note.clone(), self.region()].iter().chain(&self.tags).any(|s| s.to_lowercase().contains(&q))
    }
}

/// Up to 6 tags of up to 20 characters from "a, b, c", without repeats.
pub fn parse_tags(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in text.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        let t: String = t.chars().take(20).collect();
        if out.len() < 6 && !out.iter().any(|x| x.to_lowercase() == t.to_lowercase()) {
            out.push(t);
        }
    }
    out
}
