//! RiftSwitch: switch between your Riot accounts in one click.
//!
//! One thread owns the windows (`app`). The watcher, switches and the updater run on their own
//! threads and only `post` events. Nothing is drawn by a GPU, so no driver is loaded.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
#[allow(dead_code)] // shared with ClipVault, which uses more of it
mod gfx;
mod images;
mod model;
mod popups;
mod riot;
mod session;
mod settings;
mod shell;
#[cfg(test)]
mod snapshots;
mod store;
mod switcher;
#[allow(dead_code)] // shared with ClipVault, which uses more of it
mod textbox;
mod theme;
mod ui;
mod updater;
mod views;
mod win;

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::panic::set_hook(Box::new(|info| settings::log(&format!("Fatal: {info}"))));
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    app::run(&args);
}
