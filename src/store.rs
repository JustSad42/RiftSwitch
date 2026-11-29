//! Saved accounts (accounts.json) and their sessions (sessions\{puuid}.dat, encrypted with Windows
//! DPAPI for the current Windows user, so another user or PC can't read them).

use crate::model::{Account, PALETTE, now};
use crate::session::{self, Identity};
use crate::win::write_durably;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};

const ENTROPY: &[u8] = b"RiftSwitch.session.v1";

/// DPAPI for the current user, as .NET's ProtectedData does it.
fn dpapi(input: &[u8], protect: bool) -> Result<Vec<u8>, String> {
    let blob = |b: &[u8]| CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as *mut u8 };
    let (data, entropy, mut out) = (blob(input), blob(ENTROPY), CRYPT_INTEGER_BLOB::default());
    unsafe {
        let done = if protect {
            CryptProtectData(&data, None, Some(&entropy), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&data, None, Some(&entropy), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        done.map_err(|e| format!("Windows couldn't {} the saved sign-in: {}", if protect { "encrypt" } else { "decrypt" }, e.message()))?;
        let result = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(out.pbData as _)));
        Ok(result)
    }
}

pub struct Store {
    pub dir: PathBuf,
    pub accounts: Vec<Account>,
    /// Accounts rebuilt from saved sessions that were missing from the list.
    pub recovered: usize,
    /// The list was unreadable and the backup copy was used.
    pub used_backup: bool,
    last_json: String,
}

/// An id becomes a file name.
fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

impl Store {
    fn list(&self) -> PathBuf {
        self.dir.join("accounts.json")
    }
    pub fn icon_path(dir: &Path, id: &str) -> PathBuf {
        dir.join("icons").join(format!("{id}.jpg"))
    }
    pub fn champion_path(dir: &Path, champion: i32) -> PathBuf {
        dir.join("icons").join("champions").join(format!("{champion}.png"))
    }
    fn session_path(&self, id: &str) -> PathBuf {
        self.dir.join("sessions").join(format!("{id}.dat"))
    }

    pub fn load(dir: PathBuf) -> Store {
        let mut store = Store { dir, accounts: Vec::new(), recovered: 0, used_backup: false, last_json: String::new() };
        let mut list: Option<Vec<Account>> = None;
        for (file, is_backup) in [(store.list(), false), (store.dir.join("accounts.json.bak"), true)] {
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            if let Ok(read) = serde_json::from_str(text.trim_start_matches('\u{feff}')) {
                (list, store.used_backup) = (Some(read), is_backup);
                break;
            }
        }
        // Keep an unreadable list for inspection instead of overwriting it on the next save.
        if (list.is_none() || store.used_backup) && store.list().exists() {
            let aside = store.dir.join(format!("accounts.json.broken-{}", now().format("%Y%m%d-%H%M%S")));
            let _ = std::fs::copy(store.list(), aside);
        }
        let mut list = list.unwrap_or_default();
        list.sort_by_key(|a| a.order);
        for a in list {
            if safe_id(&a.id) && store.session_path(&a.id).exists() && store.find(&a.id).is_none() {
                store.accounts.push(a);
            }
        }
        store.recovered = store.recover_orphans();
        if store.recovered > 0 || store.used_backup {
            let _ = store.save();
        }
        store
    }

    /// Re-adds accounts whose saved session exists but which aren't in the list. Name, tag and region
    /// come from the session; nicknames, notes and rank history can't be recovered this way.
    fn recover_orphans(&mut self) -> usize {
        let Ok(entries) = std::fs::read_dir(self.dir.join("sessions")) else { return 0 };
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dat")))
            .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
            .collect();
        files.sort();
        let mut added = 0;
        for (written, path) in files {
            let Some(id) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
            if self.find(&id).is_some() || !safe_id(&id) {
                continue;
            }
            // not ours to read (another Windows user) or damaged: leave it
            let Ok(pack) = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| dpapi(&b, false)) else { continue };
            let Some(who) = session::yaml_in(&pack).map(|y| session::inspect(&y)) else { continue };
            if !who.has_session || who.puuid.as_deref() != Some(id.as_str()) {
                continue;
            }
            self.accounts.push(Account {
                id,
                game_name: who.game_name.unwrap_or_default(),
                tag_line: who.tag_line.unwrap_or_default(),
                platform: who.platform.unwrap_or_default(),
                saved_at: Some(written.into()),
                color: PALETTE[self.accounts.len() % PALETTE.len()].into(),
                ..Default::default()
            });
            added += 1;
        }
        added
    }

    /// Writes the list if anything changed.
    pub fn save(&mut self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        for (i, a) in self.accounts.iter_mut().enumerate() {
            a.order = i as i32;
        }
        let json = serde_json::to_string_pretty(&self.accounts)?;
        if json == self.last_json {
            return Ok(()); // don't rewrite the file every few seconds
        }
        write_durably(&self.list(), json.as_bytes(), Some(&self.dir.join("accounts.json.bak")))?;
        self.last_json = json;
        Ok(())
    }

    pub fn find(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }
    pub fn find_mut(&mut self, id: &str) -> Option<&mut Account> {
        self.accounts.iter_mut().find(|a| a.id == id)
    }

    /// Stores a session pack for an account, adding the account if it's new. True if it is.
    pub fn upsert(&mut self, who: &Identity, pack: &[u8]) -> Result<bool, String> {
        let id = who.puuid.clone().filter(|id| safe_id(id)).ok_or("The session names no account.")?;
        // the session first: an account is never listed without one
        let sealed = dpapi(pack, true)?;
        std::fs::create_dir_all(self.dir.join("sessions")).map_err(|e| e.to_string())?;
        write_durably(&self.session_path(&id), &sealed, None).map_err(|e| e.to_string())?;
        let is_new = self.find(&id).is_none();
        if is_new {
            let color = PALETTE[self.accounts.len() % PALETTE.len()].into();
            self.accounts.push(Account { id: id.clone(), color, ..Default::default() });
        }
        if let Some(a) = self.find_mut(&id) {
            for (to, from) in [(&mut a.game_name, &who.game_name), (&mut a.tag_line, &who.tag_line), (&mut a.platform, &who.platform)] {
                if let Some(v) = from.as_ref().filter(|v| !v.is_empty()) {
                    to.clone_from(v);
                }
            }
            a.saved_at = Some(now());
            a.needs_sign_in = false;
        }
        self.save().map_err(|e| e.to_string())?;
        Ok(is_new)
    }

    pub fn load_session(&self, id: &str) -> Result<Vec<u8>, String> {
        dpapi(&std::fs::read(self.session_path(id)).map_err(|e| e.to_string())?, false)
    }

    pub fn remove(&mut self, id: &str) {
        if self.find(id).is_none() {
            return;
        }
        self.accounts.retain(|a| a.id != id);
        let _ = std::fs::remove_file(self.session_path(id));
        let _ = std::fs::remove_file(Store::icon_path(&self.dir, id));
        let _ = self.save();
    }

    /// Moves an account to a position in the list. Saved by the caller.
    pub fn move_to(&mut self, id: &str, index: usize) {
        let Some(from) = self.accounts.iter().position(|a| a.id == id) else { return };
        if index < self.accounts.len() && index != from {
            let a = self.accounts.remove(from);
            self.accounts.insert(index, a);
        }
    }

    /// Every tag used on any account, sorted, without repeats in different cases.
    pub fn all_tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = Vec::new();
        for t in self.accounts.iter().flat_map(|a| &a.tags) {
            if !tags.iter().any(|x| x.to_lowercase() == t.to_lowercase()) {
                tags.push(t.clone());
            }
        }
        tags.sort_by_key(|t| t.to_uppercase());
        tags
    }
}
