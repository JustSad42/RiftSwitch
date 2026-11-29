//! Reads, packs and replaces the Riot Client's Data folder. The whole folder is copied so switching
//! keeps working if Riot spreads the session over more files. Every writer needs the client closed.
//! The pack format is the one the C# versions wrote (.NET BinaryWriter).

use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

pub const FILE: &str = "RiotGamesPrivateSettings.yaml";
/// Trusted-device cookie. It identifies this PC, not an account, and Riot keeps it across its own sign-out.
const DEVICE_SECTION: &str = "rso-authenticator";
const MAGIC: &str = "RSWP1";

/// Who a stored session belongs to, read from the id_token.
#[derive(Clone, Default, Debug)]
pub struct Identity {
    /// A "Stay signed in" session (refresh token) is stored.
    pub has_session: bool,
    pub puuid: Option<String>,
    pub game_name: Option<String>,
    pub tag_line: Option<String>,
    /// League platform, e.g. EUW1.
    pub platform: Option<String>,
}

/// The value of a `key: value` line (quotes removed), if the line is for `key`.
fn value_of<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let v = line.trim().strip_prefix(key)?.trim_start().strip_prefix(':')?.trim();
    let v = v.strip_prefix('"').unwrap_or(v);
    let v = v.strip_suffix('"').unwrap_or(v);
    (!v.is_empty() && v != "null" && v != "~" && !v.contains(|c: char| c.is_whitespace() || c == '"')).then_some(v)
}

pub fn inspect(yaml: &str) -> Identity {
    let mut id = Identity::default();
    for line in yaml.lines() {
        if value_of(line, "refresh_token").is_some_and(|v| v.len() > 20) {
            id.has_session = true;
        }
        if let Some(token) = value_of(line, "id_token") {
            read_id_token(token, &mut id);
        }
    }
    id
}

fn base64url(s: &str) -> Option<Vec<u8>> {
    let (mut out, mut bits, mut have) = (Vec::with_capacity(s.len() * 3 / 4), 0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        bits = bits << 6 | u32::from(v);
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    Some(out)
}

fn read_id_token(jwt: &str, id: &mut Identity) {
    let Some(payload) = jwt.split('.').nth(1).and_then(base64url) else { return };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&payload) else { return };
    let text = |v: &serde_json::Value| v.as_str().map(str::to_string);
    if let Some(sub) = text(&v["sub"]) {
        id.puuid = Some(sub.to_lowercase());
    }
    id.game_name = text(&v["acct"]["game_name"]).or(id.game_name.take());
    id.tag_line = text(&v["acct"]["tag_line"]).or(id.tag_line.take());
    for region in v["lol_region"].as_array().into_iter().flatten() {
        let Some(cpid) = text(&region["cpid"]) else { continue };
        if region["active"] == true || id.platform.is_none() {
            id.platform = Some(cpid);
        }
    }
}

/// "acct 6732 · token 194D3BC9 #2": account, refresh-token fingerprint and Riot's write counter.
/// The log never holds a token.
pub fn describe(yaml: Option<&str>) -> String {
    let Some(yaml) = yaml else { return "no session file".into() };
    let who = inspect(yaml);
    if !who.has_session {
        return "signed out".into();
    }
    let field = |key| yaml.lines().find_map(|l| value_of(l, key));
    let print = field("refresh_token").map_or_else(|| "?".into(), |t| Sha256::digest(t.as_bytes())[..4].iter().map(|b| format!("{b:02X}")).collect::<String>());
    let account: String = who.puuid.unwrap_or_default().chars().take(4).collect();
    format!("acct {account} · token {print} #{}", field("refresh_token_write_count").unwrap_or("?"))
}

fn put_string(out: &mut Vec<u8>, s: &str) {
    let mut n = s.len();
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
    out.extend_from_slice(s.as_bytes());
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let (head, rest) = self.0.split_at_checked(n).ok_or("This saved session is cut short.")?;
        self.0 = rest;
        Ok(head)
    }
    fn int(&mut self) -> Result<usize, String> {
        let n = i32::from_le_bytes(self.bytes(4)?.try_into().map_err(|_| "bad length")?);
        usize::try_from(n).map_err(|_| "This saved session is damaged.".into())
    }
    fn string(&mut self) -> Result<&'a str, String> {
        let (mut n, mut shift) = (0usize, 0);
        loop {
            let b = self.bytes(1)?[0];
            n |= usize::from(b & 0x7F) << shift;
            shift += 7;
            if b < 0x80 {
                break;
            }
            if shift > 28 {
                return Err("This saved session is damaged.".into());
            }
        }
        std::str::from_utf8(self.bytes(n)?).map_err(|_| "This saved session is damaged.".into())
    }
}

pub fn pack(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    put_string(&mut out, MAGIC);
    out.extend((files.len() as i32).to_le_bytes());
    for (name, content) in files {
        put_string(&mut out, name);
        out.extend((content.len() as i32).to_le_bytes());
        out.extend_from_slice(content);
    }
    out
}

pub fn unpack(pack: &[u8]) -> Result<Vec<(&str, &[u8])>, String> {
    let mut r = Reader(pack);
    if r.string()? != MAGIC {
        return Err("This saved session has an unknown format.".into());
    }
    let count = r.int()?;
    let mut files = Vec::new();
    for _ in 0..count {
        let name = r.string()?;
        let n = r.int()?;
        files.push((name, r.bytes(n)?));
    }
    Ok(files)
}

/// The session settings file inside a pack (to read its identity).
pub fn yaml_in(pack: &[u8]) -> Option<String> {
    let files = unpack(pack).ok()?;
    let (_, content) = files.iter().find(|(name, _)| name.eq_ignore_ascii_case(FILE))?;
    Some(String::from_utf8_lossy(content).into_owned())
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            walk(root, &path, out)?;
        } else {
            let name = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('/', "\\");
            // the Riot Client rewrites these while it runs; Rust opens with full sharing
            out.push((name, std::fs::read(&path)?));
        }
    }
    Ok(())
}

/// Packs every file of the Data folder.
pub fn capture(data: &Path) -> std::io::Result<Vec<u8>> {
    let mut files = Vec::new();
    if data.is_dir() {
        walk(data, data, &mut files)?;
    }
    Ok(pack(&files))
}

/// File handles of a process that just exited can linger for a moment.
fn retry(mut action: impl FnMut() -> std::io::Result<()>) -> Result<(), String> {
    let mut attempt = 1;
    loop {
        match action() {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 8 => std::thread::sleep(Duration::from_millis(200)),
            Err(e) => return Err(e.to_string()),
        }
        attempt += 1;
    }
}

fn clear(dir: &Path) -> std::io::Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() { std::fs::remove_dir_all(&path)? } else { std::fs::remove_file(&path)? }
    }
    Ok(())
}

/// Replaces the Data folder with a pack made by `capture`.
pub fn restore(data: &Path, pack: &[u8]) -> Result<(), String> {
    // Read and check everything before anything is deleted: a damaged pack must not cost the live session.
    let mut files: Vec<(PathBuf, &[u8])> = Vec::new();
    for (name, content) in unpack(pack)? {
        let relative = PathBuf::from(name.replace('\\', std::path::MAIN_SEPARATOR_STR));
        if name.contains(':') || relative.components().any(|c| !matches!(c, Component::Normal(_))) || relative.as_os_str().is_empty() {
            return Err("This saved session points outside the Riot Client folder.".into());
        }
        files.push((data.join(relative), content));
    }
    retry(|| {
        clear(data)?;
        for (path, content) in &files {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, content)?;
        }
        Ok(())
    })
}

fn device_block(yaml: &str) -> Option<String> {
    let (mut block, mut inside) = (String::new(), false);
    for line in yaml.lines() {
        if line.chars().next().is_some_and(|c| !c.is_whitespace() && c != '#' && c != '-') {
            inside = line.split(':').next().is_some_and(|k| k.trim().trim_matches(['"', '\'']) == DEVICE_SECTION);
        }
        if inside && !line.trim().is_empty() {
            block.push_str(line);
            block.push('\n');
        }
    }
    (!block.is_empty()).then_some(block)
}

/// Leaves the Data folder as Riot's own "Sign out" does: no session, trusted-device cookie kept, so
/// the next sign-in isn't treated as coming from a new PC.
pub fn sign_out(data: &Path) -> Result<(), String> {
    let file = data.join(FILE);
    // an unreadable file must not silently lose the cookie
    let device = if file.exists() { device_block(&std::fs::read_to_string(&file).map_err(|e| e.to_string())?) } else { None };
    retry(|| {
        clear(data)?;
        if let Some(block) = &device {
            std::fs::create_dir_all(data)?;
            std::fs::write(&file, block)?;
        }
        Ok(())
    })
}
