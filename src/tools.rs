//! Other programs as tools. A command with `{in}` and `{out}` is a filter: Coffee waits for it and
//! takes the result. A command with only `{in}` opens an editor, and Coffee reloads when it saves.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tool { pub name: String, pub command: String }
impl Tool { pub fn filter(&self) -> bool { self.command.contains("{out}") } }

fn file() -> PathBuf { crate::store::dir().join("tools.json") }
pub fn load() -> Vec<Tool> { std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(found) }
pub fn save(t: &[Tool]) { if let Ok(j) = serde_json::to_vec_pretty(t) { let _ = crate::store::write(&file(), &j); } }

/// Editors and filters already on this computer.
pub fn found() -> Vec<Tool> {
    let mut out = vec![];
    if cfg!(target_os = "macos") {
        let mut apps: Vec<PathBuf> = ["/Applications", "/Applications/Setapp"].iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten().map(|e| e.path()).collect();
        // Adobe puts each app in a folder of its own
        let deep: Vec<PathBuf> = apps.iter().filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("Adobe"))).filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten().map(|e| e.path()).collect();
        apps.extend(deep);
        for a in apps.iter().filter(|a| a.extension().is_some_and(|e| e == "app")) {
            let n = a.file_stem().unwrap_or_default().to_string_lossy().to_string();
            if ["GIMP", "Krita", "Adobe Photoshop", "Affinity", "Inkscape", "Pixelmator", "Photopea", "darktable"].iter().any(|k| n.starts_with(k)) { out.push(Tool { command: format!("open -a \"{}\" {{in}}", a.display()), name: n }); }
        }
    }
    for (bin, name, args) in [("gimp", "GIMP", "{in}"), ("krita", "Krita", "{in}"), ("inkscape", "Inkscape", "{in}"), ("magick", "ImageMagick: oil paint", "{in} -paint 6 {out}"), ("rembg", "rembg: remove background", "i {in} {out}")] {
        if out.iter().any(|t| t.name.starts_with(name)) { continue; }
        if let Some(p) = which(bin) { out.push(Tool { name: name.into(), command: format!("\"{}\" {args}", p.display()) }); }
    }
    out
}
fn which(bin: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from)); // apps on a Mac do not get the terminal's PATH
    let name = if cfg!(windows) { format!("{bin}.exe") } else { bin.into() };
    dirs.iter().map(|d| d.join(&name)).find(|p| p.is_file())
}
/// Split on spaces, keeping quoted parts whole. There is no shell, so `;` and `$` mean nothing.
fn words(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote, mut any) = (vec![], String::new(), None, false);
    for c in s.chars() { match quote { Some(q) if c == q => quote = None, None if c == '"' || c == '\'' => { quote = Some(c); any = true; } None if c.is_whitespace() => { if any || !cur.is_empty() { out.push(std::mem::take(&mut cur)); any = false; } } _ => cur.push(c) } }
    if any || !cur.is_empty() { out.push(cur); }
    out
}
/// Run a tool. A filter returns its finished file; an editor returns `input`, the file to watch.
pub fn run(t: &Tool, input: &Path, out: &Path) -> Result<PathBuf, String> {
    let w: Vec<String> = words(&t.command).into_iter().map(|w| w.replace("{in}", &input.to_string_lossy()).replace("{out}", &out.to_string_lossy())).collect();
    let (bin, args) = w.split_first().ok_or("This tool has no command")?;
    let bin = if bin.contains(['/', '\\']) { PathBuf::from(bin) } else { which(bin).unwrap_or_else(|| bin.into()) };
    let mut c = std::process::Command::new(&bin);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::null());
    let fail = |e: std::io::Error| format!("Could not start {}: {e}", bin.display());
    if !t.filter() { c.stderr(Stdio::null()).spawn().map_err(fail)?; return Ok(input.into()); }
    let r = c.stderr(Stdio::piped()).output().map_err(fail)?;
    if r.status.success() && std::fs::metadata(out).is_ok_and(|m| m.len() > 0) { return Ok(out.into()); }
    let e = String::from_utf8_lossy(&r.stderr);
    Err(format!("{} did not finish: {}", t.name, e.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it wrote no file")))
}
pub fn changed(p: &Path) -> u64 { std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn commands_are_split_without_a_shell() {
        assert_eq!(words(r#"open -a "My App" {in} '' a;b"#), ["open", "-a", "My App", "{in}", "", "a;b"]);
        let d = std::env::temp_dir().join(format!("coffee tool {}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (i, o) = (d.join("a b.txt"), d.join("out.txt"));
        std::fs::write(&i, "hi").unwrap();
        if cfg!(unix) {
            assert_eq!(run(&Tool { name: "copy".into(), command: "cp {in} {out}".into() }, &i, &o).unwrap(), o);
            std::fs::remove_file(&o).unwrap();
            assert!(run(&Tool { name: "no".into(), command: "false {in} {out}".into() }, &i, &o).unwrap_err().contains("did not finish"));
        }
        assert!(run(&Tool { name: "gone".into(), command: "no-such-program {in} {out}".into() }, &i, &o).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
