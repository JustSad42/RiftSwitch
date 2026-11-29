//! Where things live, the settings file, the switch log, "start with Windows" and the Start menu entry.

use crate::win::{from_wide, wide, write_durably};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyNameTextW, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows_core::{Interface, PCWSTR, w};

/// RIFTSWITCH_DATA points a test copy at a scratch folder.
pub fn test_copy() -> bool {
    std::env::var_os("RIFTSWITCH_DATA").is_some()
}

pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("RIFTSWITCH_DATA") {
        return dir.into();
    }
    // a test must never resolve the real data folder
    assert!(!cfg!(test), "RIFTSWITCH_DATA isn't set");
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("RiftSwitch")
}

pub const MOD_ALT: u32 = 1;
pub const MOD_CONTROL: u32 = 2;
pub const MOD_SHIFT: u32 = 4;
pub const MOD_WIN: u32 = 8;

/// settings.json, with the C# versions' names.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default, rename_all = "PascalCase")]
pub struct Settings {
    /// Open League after switching (otherwise just the Riot Client).
    pub launch_league: bool,
    pub close_to_tray: bool,
    pub auto_update: bool,
    /// 0 = follow Windows, 1 = dark, 2 = light.
    pub theme: u8,
    pub tray_tip_shown: bool,
    pub compact: bool,
    pub show_recent: bool,
    pub show_decay: bool,
    pub show_penalty: bool,
    pub show_streak: bool,
    pub show_lp_delta: bool,
    pub show_spark: bool,
    pub show_age: bool,
    pub hotkey_modifiers: u32,
    pub hotkey_key: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            launch_league: true,
            close_to_tray: true,
            auto_update: true,
            theme: 0,
            tray_tip_shown: false,
            compact: false,
            show_recent: true,
            show_decay: true,
            show_penalty: true,
            show_streak: true,
            show_lp_delta: true,
            show_spark: true,
            show_age: true,
            hotkey_modifiers: MOD_CONTROL | MOD_ALT,
            hotkey_key: 'A' as u32,
        }
    }
}

impl Settings {
    pub fn load() -> Settings {
        std::fs::read_to_string(data_dir().join("settings.json"))
            .ok()
            .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let dir = data_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = write_durably(&dir.join("settings.json"), json.as_bytes(), None);
        }
    }

    /// The shortcut as separate keys: ["Ctrl", "Alt", "A"].
    pub fn hotkey_parts(&self) -> Vec<String> {
        hotkey_parts(self.hotkey_modifiers, self.hotkey_key)
    }
    pub fn hotkey_text(&self) -> String {
        self.hotkey_parts().join(" + ")
    }
}

pub fn hotkey_parts(mods: u32, vk: u32) -> Vec<String> {
    let mut parts: Vec<String> = [(MOD_CONTROL, "Ctrl"), (MOD_ALT, "Alt"), (MOD_SHIFT, "Shift"), (MOD_WIN, "Win")]
        .into_iter()
        .filter(|(m, _)| mods & m != 0)
        .map(|(_, name)| name.to_string())
        .collect();
    parts.push(match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        0xC0 => "`".into(),
        0x20 => "Space".into(),
        _ => {
            let mut name = [0u16; 32];
            unsafe {
                let scan = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC_EX);
                let extended = u32::from(scan & 0xFF00 != 0 || (0x21..=0x2E).contains(&vk));
                GetKeyNameTextW(((scan & 0xFF) << 16 | extended << 24) as i32, &mut name);
            }
            Some(from_wide(&name)).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Key {vk}"))
        }
    });
    parts
}

/// switch.log: each step of a switch with its timing, and a fingerprint of the session. Never a token.
pub fn log(line: &str) {
    static GATE: Mutex<()> = Mutex::new(());
    let _gate = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("switch.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 512 * 1024) {
        let _ = std::fs::rename(&path, dir.join("switch.log.old"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let stamp = if line.is_empty() { String::new() } else { format!("{}  ", crate::model::now().format("%Y-%m-%d %H:%M:%S")) };
        let _ = write!(f, "{stamp}{line}\r\n");
    }
}

pub fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

/// A build run from the build folder, or a test copy, never registers itself anywhere.
pub fn dev_build() -> bool {
    let exe = exe_path().to_string_lossy().to_lowercase();
    test_copy() || exe.contains(r"\target\") || exe.contains(r"\bin\debug\")
}

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR = w!("RiftSwitch");

pub fn starts_with_windows() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, NAME, RRF_RT_REG_SZ, None, None, None).is_ok() }
}

pub fn set_start_with_windows(on: bool) {
    unsafe {
        if on {
            let value = wide(&format!("\"{}\" --background", exe_path().display()));
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, NAME, REG_SZ.0, Some(value.as_ptr() as _), (value.len() * 2) as u32);
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, NAME);
        }
    }
}

/// RiftSwitch's entry in the Start menu (current user only), made once. COM must be initialised.
pub fn make_start_menu_entry() {
    let Some(appdata) = std::env::var_os("APPDATA") else { return };
    let link = PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs\RiftSwitch.lnk");
    if link.exists() {
        return;
    }
    let exe = exe_path();
    let make = || -> windows_core::Result<()> {
        unsafe {
            let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let path = wide(&exe.to_string_lossy());
            shell.SetPath(PCWSTR(path.as_ptr()))?;
            let folder = wide(&exe.parent().unwrap_or(&exe).to_string_lossy());
            shell.SetWorkingDirectory(PCWSTR(folder.as_ptr()))?;
            shell.SetIconLocation(PCWSTR(path.as_ptr()), 0)?;
            shell.SetDescription(w!("RiftSwitch: switch Riot accounts in one click"))?;
            let target = wide(&link.to_string_lossy());
            shell.cast::<IPersistFile>()?.Save(PCWSTR(target.as_ptr()), true)
        }
    };
    let _ = make();
}
