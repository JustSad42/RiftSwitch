//! Draws every screen with made-up accounts into PNG files, to look at them (RS_SNAP=folder).

use crate::gfx::{Surface, measure, text};
use crate::model::{Account, Game, Rank, RankPoint, now};
use crate::popups::{self, Pill, QuickState};
use crate::settings::Settings;
use crate::store::Store;
use crate::switcher::{Core, Kind, Switcher, outcome};
use crate::textbox::TextBox;
use crate::theme::Theme;
use crate::ui::Canvas;
use crate::views::{self, Editor, MainState};
use chrono::TimeDelta;
use std::path::Path;
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows_core::{Interface, PCWSTR};

fn save(s: &Surface, path: &Path, dark: bool) {
    // the glass fill is see-through: put it over a plain backdrop
    let under: u32 = if dark { 0x20 } else { 0xE0 };
    let px: Vec<u8> = s
        .pixels()
        .chunks_exact(4)
        .flat_map(|p| {
            let over = |c: u8| (u32::from(c) + under * (255 - u32::from(p[3])) / 255).min(255) as u8;
            [over(p[0]), over(p[1]), over(p[2]), 255]
        })
        .collect();
    let name = crate::win::wide(&path.to_string_lossy());
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
        let stream = wic.CreateStream().unwrap();
        stream.InitializeFromFilename(PCWSTR(name.as_ptr()), GENERIC_WRITE.0).unwrap();
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()).unwrap();
        encoder.Initialize(&stream.cast::<windows::Win32::System::Com::IStream>().unwrap(), WICBitmapEncoderNoCache).unwrap();
        let (mut frame, mut options) = (None, None);
        encoder.CreateNewFrame(&mut frame, &mut options).unwrap();
        let frame = frame.unwrap();
        frame.Initialize(options.as_ref()).unwrap();
        let bitmap = wic.CreateBitmapFromMemory(s.w as u32, s.h as u32, &GUID_WICPixelFormat32bppBGRA, s.w as u32 * 4, &px).unwrap();
        frame.WriteSource(&bitmap, std::ptr::null()).unwrap();
        frame.Commit().unwrap();
        encoder.Commit().unwrap();
    }
}

fn sample(core: &mut Core) {
    let t = now();
    let rank = |tier: &str, division: &str, lp, wins, losses| Rank { tier: tier.into(), division: division.into(), lp, wins, losses };
    let game = |id: i64, win: bool, remake: bool| Game { game_id: id, champion_id: id as i32, champion: "Fiora".into(), win, remake, at: t.checked_sub_signed(TimeDelta::hours(id)), minutes: 30, mode: "Ranked Solo".into(), kills: 7, deaths: 2, assists: 9, ..Default::default() };
    let point = |lp| RankPoint { at: Some(t), tier: "DIAMOND".into(), division: "II".into(), lp };
    core.store.accounts = vec![
        Account { id: "a".into(), game_name: "Main Guy".into(), tag_line: "EUW".into(), platform: "EUW1".into(), label: "Main".into(), note: "The one that matters. Duo on weekends.".into(), color: "#E0B95B".into(),
            solo: Some(rank("DIAMOND", "II", 45, 120, 98)), flex: Some(rank("EMERALD", "I", 12, 20, 18)), level: Some(412), tags: vec!["Main".into(), "EUW".into()],
            rank_history: vec![point(10), point(40), point(22), point(60), point(45)], session_start: Some(point(20)), streak: Some(3), recent: (1..=5).map(|i| game(i, i != 3, i == 5)).collect(),
            decay_at: t.checked_add_signed(TimeDelta::days(2)), saved_at: t.checked_sub_signed(TimeDelta::minutes(8)), ..Default::default() },
        Account { id: "b".into(), game_name: "SmurfGal".into(), tag_line: "1234".into(), platform: "NA1".into(), color: "#9B7BFF".into(), needs_sign_in: true,
            solo: Some(rank("GOLD", "IV", 3, 10, 14)), level: Some(37), penalty: Some("Queue lockout".into()), penalty_until: t.checked_add_signed(TimeDelta::minutes(25)), penalty_severe: true,
            streak: Some(-4), saved_at: t.checked_sub_signed(TimeDelta::days(30)), ..Default::default() },
        Account { id: "c".into(), game_name: "A very long account name indeed".into(), tag_line: "TR1".into(), platform: "TR1".into(), color: "#4FD1A5".into(), solo: Some(Rank::default()), tags: vec!["Smurf".into()], ..Default::default() },
    ];
    core.active = Some("a".into());
}

#[test]
#[ignore]
fn snapshots() {
    let out = std::path::PathBuf::from(std::env::var("RS_SNAP").expect("RS_SNAP"));
    std::fs::create_dir_all(&out).unwrap();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let sw = Switcher::new(Store::load(out.join("empty-data")), |_| {});
    let draw = |name: &str, w: f32, h: f32, dark: bool, scale: f32, f: &mut dyn FnMut(&mut Canvas)| {
        let s = Surface::new((w * scale) as i32, (h * scale) as i32).unwrap();
        let theme = Theme::build(dark, true);
        s.begin(scale, theme.surface);
        let mut c = Canvas::new(&s, theme, None, 2);
        f(&mut c);
        assert!(!c.hits.is_empty() || name.starts_with("pill"), "{name} has nothing to click");
        s.end();
        save(&s, &out.join(format!("{name}.png")), dark);
    };
    let set = Settings::default();
    assert!(measure("x", text(12.0), 100.0, crate::gfx::Wrap::Line).0 > 0.0);
    draw("empty", 470.0, 700.0, true, 1.0, &mut |c| views::main_window(c, 470.0, 700.0, &sw.core(), &set, &mut MainState::default(), now()));
    sample(&mut sw.core());
    for (name, dark, compact) in [("cards", true, false), ("cards-light", false, false), ("compact", true, true)] {
        let set = Settings { compact, ..Default::default() };
        draw(name, 470.0, 700.0, dark, 1.0, &mut |c| views::main_window(c, 470.0, 700.0, &sw.core(), &set, &mut MainState::default(), now()));
    }
    draw("cards-small-150", 400.0, 500.0, true, 1.5, &mut |c| views::main_window(c, 400.0, 500.0, &sw.core(), &set, &mut MainState::default(), now()));
    for (name, scroll) in [("settings", 0.0), ("settings-end", 5000.0)] {
        let mut st = MainState { settings: true, ..Default::default() };
        draw(name, 470.0, 700.0, true, 1.0, &mut |c| {
            views::main_window(c, 470.0, 700.0, &sw.core(), &set, &mut st, now());
        });
        st.scroll_by(scroll);
        draw(name, 470.0, 700.0, true, 1.0, &mut |c| views::main_window(c, 470.0, 700.0, &sw.core(), &set, &mut st, now()));
    }
    for (name, confirm) in [("editor", false), ("editor-remove", true)] {
        let mut fields = [TextBox::new(false), TextBox::new(false), TextBox::new(false)];
        fields[0].set("Main");
        fields[2].set("Main");
        let mut st = MainState { editor: Some(Editor { id: "a".into(), fields, color: "#E0B95B".into(), focus: 0, confirm }), caret: true, ..Default::default() };
        draw(name, 470.0, 700.0, true, 1.0, &mut |c| views::main_window(c, 470.0, 700.0, &sw.core(), &set, &mut st, now()));
    }
    sw.core().adding = true;
    sw.core().not_persistent = false;
    let mut st = MainState { toast: Some(outcome(Kind::Warning, "Can't switch right now", "You're in champ select. Switching now would count as a dodge.")), ..Default::default() };
    draw("adding-toast", 470.0, 700.0, true, 1.0, &mut |c| views::main_window(c, 470.0, 700.0, &sw.core(), &set, &mut st, now()));
    sw.core().adding = false;
    sw.core().busy = Some("b".into());
    let mut st = MainState { busy_step: "Closing Riot Client…".into(), ..Default::default() };
    draw("busy", 470.0, 700.0, true, 1.0, &mut |c| views::main_window(c, 470.0, 700.0, &sw.core(), &set, &mut st, now()));
    sw.core().busy = None;
    let mut q = QuickState::default();
    q.reset_selection(&sw.core());
    let height = q.height(&sw.core());
    draw("quick", popups::QUICK_WIDTH, height, true, 1.0, &mut |c| popups::quick(c, &sw.core(), &mut q));
    q.status = Some((None, "Switching to Main…".into()));
    draw("quick-switching", popups::QUICK_WIDTH, height, false, 1.0, &mut |c| popups::quick(c, &sw.core(), &mut q));
    let pill = Pill { account: sw.core().store.accounts[0].clone(), done: None, seconds: 4 };
    let (w, h) = pill.size();
    draw("pill", w, h, true, 1.0, &mut |c| pill.paint(c, &out));
}
