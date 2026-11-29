//! Pictures (account icons, champion icons, the app icon) decoded by Windows into what `gfx` draws.

use crate::gfx::Image;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::SHCreateMemStream;

/// Decodes an image file, scaled down so neither side is larger than `max`. For .ico the largest frame.
pub fn decode(bytes: &[u8], max: u32) -> windows_core::Result<Image> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = SHCreateMemStream(Some(bytes)).ok_or_else(windows_core::Error::empty)?;
        let decoder = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
        let mut best = (0, 0);
        for i in 0..decoder.GetFrameCount()?.min(32) {
            let (mut w, mut h) = (0, 0);
            decoder.GetFrame(i)?.GetSize(&mut w, &mut h)?;
            if w > best.0 {
                best = (w, i);
            }
        }
        let frame = decoder.GetFrame(best.1)?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h)?;
        let converter = wic.CreateFormatConverter()?;
        converter.Initialize(&frame, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let mut source: IWICBitmapSource = windows_core::Interface::cast(&converter)?;
        if w.max(h) > max {
            let k = f64::from(max) / f64::from(w.max(h));
            (w, h) = (((f64::from(w) * k) as u32).max(1), ((f64::from(h) * k) as u32).max(1));
            let scaler = wic.CreateBitmapScaler()?;
            scaler.Initialize(&source, w, h, WICBitmapInterpolationModeFant)?;
            source = windows_core::Interface::cast(&scaler)?;
        }
        let mut px = vec![0; (w * h * 4) as usize];
        source.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
        Ok(Image { w, h, px })
    }
}

thread_local!(static CACHE: RefCell<HashMap<PathBuf, Option<Rc<Image>>>> = Default::default());

/// A picture file, decoded once until `forget`.
pub fn file(path: &Path, max: u32) -> Option<Rc<Image>> {
    CACHE.with(|c| {
        c.borrow_mut()
            .entry(path.to_path_buf())
            .or_insert_with(|| decode(&std::fs::read(path).ok()?, max).ok().map(Rc::new))
            .clone()
    })
}

/// Drops every cached picture (an icon may have been downloaded or replaced).
pub fn forget() {
    CACHE.with(|c| c.borrow_mut().clear());
}

pub fn app_icon() -> Option<Rc<Image>> {
    thread_local!(static ICON: Option<Rc<Image>> = decode(include_bytes!("../assets/app.ico"), 64).ok().map(Rc::new));
    ICON.with(Clone::clone)
}
