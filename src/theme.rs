//! Colours (0xAARRGGBB). Most are see-through so they sit on the frosted-glass background.

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};
use windows_core::w;

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub bg: u32,
    /// The window fill: tinted glass, or `bg` where Windows has no backdrop.
    pub surface: u32,
    pub panel: u32,
    pub card: u32,
    pub line: u32,
    pub fg: u32,
    pub muted: u32,
    pub hover: u32,
    pub selected: u32,
    pub thumb: u32,
    pub scrim: u32,
    pub good: u32,
    pub warn: u32,
    pub bad: u32,
    pub accent: u32,
    pub accent_soft: u32,
    pub on_accent: u32,
}

/// A see-through version of a colour, for badge backgrounds.
pub fn soft(c: u32) -> u32 {
    c & 0x00FF_FFFF | 0x2A00_0000
}

/// Glass backgrounds need Windows 11 22H2 or newer.
pub fn glass() -> bool {
    static GLASS: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        let mut buf = [0u16; 16];
        let mut size = (buf.len() * 2) as u32;
        let ok = unsafe {
            RegGetValueW(HKEY_LOCAL_MACHINE, w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"), w!("CurrentBuildNumber"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut size))
        };
        ok.is_ok() && crate::win::from_wide(&buf).parse::<u32>().is_ok_and(|b| b >= 22_621)
    });
    *GLASS
}

fn system_is_dark() -> bool {
    let (mut value, mut size) = (1u32, 4u32);
    let ok = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, None, Some(&mut value as *mut _ as _), Some(&mut size))
    };
    ok.is_err() || value == 0
}

impl Theme {
    /// `choice` as saved: 0 follow Windows, 1 dark, 2 light.
    pub fn pick(choice: u8) -> Theme {
        Theme::build(match choice {
            1 => true,
            2 => false,
            _ => system_is_dark(),
        }, glass())
    }

    pub fn build(dark: bool, glass: bool) -> Theme {
        let p = |d: u32, l: u32| if dark { d } else { l };
        let bg = p(0xFF23_242A, 0xFFF7_F7F9);
        let accent = p(0xFFE3_B95C, 0xFF9A_6A00);
        Theme {
            dark,
            bg,
            surface: if glass { p(0xB01A_1B20, 0xC4F3_F3F6) } else { bg },
            panel: p(0x12FF_FFFF, 0xA6FF_FFFF),
            card: p(0x0DFF_FFFF, 0x8CFF_FFFF),
            line: p(0x1AFF_FFFF, 0x1700_0000),
            fg: p(0xFFEE_EEF2, 0xFF18_181C),
            muted: p(0xFF9C_9EA8, 0xFF5F_616B),
            hover: p(0x10FF_FFFF, 0x0B00_0000),
            selected: p(0x1CFF_FFFF, 0x1400_0000),
            thumb: p(0x40FF_FFFF, 0x4000_0000),
            scrim: p(0xB314_1519, 0xCCF3_F3F6),
            good: p(0xFF4F_D1A5, 0xFF0F_8A66),
            warn: p(0xFFF2_B84B, 0xFFA8_6A0A),
            bad: p(0xFFF0_606E, 0xFFC6_2F3E),
            accent,
            accent_soft: accent & 0x00FF_FFFF | p(0x33, 0x26) << 24,
            on_accent: p(0xFF1A_1408, 0xFFFF_FFFF),
        }
    }
}
