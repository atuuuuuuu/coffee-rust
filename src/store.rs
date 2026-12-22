//! Where Coffee keeps settings, photo edits and the recovery copy of a project.
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

pub fn dir() -> PathBuf {
    let home = || PathBuf::from(std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default());
    let d = if let Some(d) = std::env::var_os("COFFEE_DATA") { PathBuf::from(d) }
        else if cfg!(target_os = "macos") { home().join("Library/Application Support/Coffee") }
        else if cfg!(windows) { std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(home).join("Coffee") }
        else { std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local/share")).join("Coffee") };
    let _ = std::fs::create_dir_all(&d);
    d
}
/// Write through a temporary file, so a crash never leaves half a file behind.
pub fn write(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    let tmp = path.with_file_name(name);
    std::fs::write(&tmp, data).and_then(|_| std::fs::rename(&tmp, path)).map_err(|e| { let _ = std::fs::remove_file(&tmp); format!("Could not save {}: {e}", path.display()) })
}
fn edit_file(photo: &Path) -> PathBuf {
    let mut h = std::hash::DefaultHasher::new();
    photo.hash(&mut h);
    let d = dir().join("edits");
    let _ = std::fs::create_dir_all(&d);
    d.join(format!("{:016x}.json", h.finish()))
}
pub fn load_edit(photo: &Path) -> Option<crate::photo::Edit> { serde_json::from_slice(&std::fs::read(edit_file(photo)).ok()?).ok() }
pub fn save_edit(photo: &Path, e: &crate::photo::Edit) { if let Ok(j) = serde_json::to_vec(e) { let _ = write(&edit_file(photo), &j); } }
pub fn recovery() -> PathBuf { dir().join("recovery.brew") }
