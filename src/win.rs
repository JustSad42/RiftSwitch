//! Small Windows helpers shared by everything.

use std::io::Write;
use std::path::Path;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The text up to the first NUL.
pub fn from_wide(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())])
}

/// Writes a file so that a crash or power cut leaves either the old or the new version, never an
/// empty one: the data is flushed to the disk before it replaces the old file. With `backup`, the
/// previous version is kept there.
pub fn write_durably(path: &Path, bytes: &[u8], backup: Option<&Path>) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    if let Some(backup) = backup.filter(|_| path.exists()) {
        // copy, not rename: `path` never goes missing
        let _ = std::fs::copy(path, backup);
    }
    std::fs::rename(&tmp, path)
}
