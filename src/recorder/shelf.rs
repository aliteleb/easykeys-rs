//! The recordings on the disk: the files of one recording (a video, its
//! sound, or a sound for each voice) as one item, and what can be done with
//! them: cut, rename, take the sound out, and clear the old ones.

use super::files;
use super::mix::{Save, sound_of};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct File {
    pub path: PathBuf,
    /// When it was last changed (100 ns since 1601), and its size.
    pub time: u64,
    pub size: u64,
}

impl File {
    fn ext(&self) -> String {
        self.path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
    }
    pub fn is_video(&self) -> bool {
        self.ext() == "mp4"
    }
}

/// One recording: a file, or the ones made together.
#[derive(Clone, Debug)]
pub struct Take {
    /// What its files' names start with.
    pub name: String,
    /// The video first, then the sounds.
    pub files: Vec<File>,
}

/// What each voice's file has after the name.
const ENDS: [&str; 2] = [" - computer", " - mic"];
const KINDS: [&str; 5] = ["mp4", "mp3", "m4a", "flac", "wav"];

impl Take {
    pub fn video(&self) -> Option<&File> {
        self.files.first().filter(|f| f.is_video())
    }
    pub fn sounds(&self) -> impl Iterator<Item = &File> {
        self.files.iter().filter(|f| !f.is_video())
    }
    pub fn paths(&self) -> Vec<PathBuf> {
        self.files.iter().map(|f| f.path.clone()).collect()
    }
    /// The file that stands for it.
    pub fn main(&self) -> &File {
        &self.files[0]
    }
    pub fn time(&self) -> u64 {
        self.files.iter().map(|f| f.time).max().unwrap_or(0)
    }
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Where a file of this one goes under another name.
    fn renamed(&self, f: &Path, name: &str) -> PathBuf {
        let stem = f.file_stem().unwrap_or_default().to_string_lossy().to_string();
        let end = stem.strip_prefix(self.name.as_str()).unwrap_or("");
        f.with_file_name(format!("{name}{end}.{}", f.extension().unwrap_or_default().to_string_lossy()))
    }
}

/// The recordings in `folder`, newest first.
pub fn takes(folder: &Path) -> Vec<Take> {
    use std::os::windows::fs::MetadataExt;
    let mut all: std::collections::HashMap<String, Take> = Default::default();
    for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = e.path();
        let Some(ext) = path.extension().map(|x| x.to_string_lossy().to_lowercase()) else { continue };
        if !KINDS.contains(&ext.as_str()) || super::is_writing(&path) {
            continue;
        }
        let Some(m) = e.metadata().ok().filter(|m| m.is_file()) else { continue };
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
        let name = ENDS.iter().find_map(|x| stem.strip_suffix(x)).unwrap_or(&stem).to_string();
        let f = File { path, time: m.last_write_time(), size: m.file_size() };
        all.entry(name.to_lowercase()).or_insert_with(|| Take { name, files: Vec::new() }).files.push(f);
    }
    let mut v: Vec<Take> = all.into_values().collect();
    for t in &mut v {
        t.files.sort_by(|a, b| b.is_video().cmp(&a.is_video()).then_with(|| a.path.cmp(&b.path)));
        // Alone, it's called what its file is called.
        if let [one] = &t.files[..] {
            t.name = one.path.file_stem().unwrap_or_default().to_string_lossy().to_string();
        }
    }
    v.sort_by(|a, b| b.time().cmp(&a.time()).then_with(|| a.name.cmp(&b.name)));
    v
}

/// A name still as InputForge gave it: "Recording 2026-12-22 14-30-05 …".
pub fn own_name(name: &str) -> bool {
    let shape = b"Recording 0000-00-00 00-00-00";
    let b = name.as_bytes();
    b.len() >= shape.len() && shape.iter().zip(b).all(|(s, c)| if *s == b'0' { c.is_ascii_digit() } else { s == c })
}

pub fn now() -> u64 {
    let t = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}

/// The ones made more than `days` ago.
pub fn older(all: &[Take], days: u64) -> Vec<Take> {
    let line = now().saturating_sub(days * 86_400 * 10_000_000);
    all.iter().filter(|t| t.time() < line).cloned().collect()
}

/// Tries for up to a second, while something still holds a file.
fn patiently<T>(f: impl Fn() -> std::io::Result<T>) -> Result<T, String> {
    let mut left = 10;
    loop {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) if left == 0 => return Err(e.to_string()),
            Err(_) => left -= 1,
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// To the Recycle Bin; where there isn't one, Windows asks first. Says
/// whether they're gone.
pub fn recycle(paths: &[PathBuf], owner: isize) -> Result<bool, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::*;
    let paths: Vec<&PathBuf> = paths.iter().filter(|p| p.exists()).collect();
    if paths.is_empty() {
        return Ok(true);
    }
    let from: Vec<u16> = paths.iter().flat_map(|p| p.as_os_str().encode_wide().chain([0])).chain([0]).collect();
    patiently(|| {
        let mut op = SHFILEOPSTRUCTW {
            hwnd: windows::Win32::Foundation::HWND(owner as _),
            wFunc: FO_DELETE,
            pFrom: windows::core::PCWSTR(from.as_ptr()),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_SILENT | FOF_NOERRORUI).0 as u16,
            ..Default::default()
        };
        let r = unsafe { SHFileOperationW(&mut op) };
        let gone = paths.iter().all(|p| !p.exists());
        if gone || (r == 0 && op.fAnyOperationsAborted.as_bool()) { Ok(gone) } else { Err(std::io::Error::from_raw_os_error(r.max(1))) }
    })
}

/// Another name for all its files. `Err(None)`: that name is taken.
pub fn rename(t: &Take, name: &str) -> Result<Vec<(PathBuf, PathBuf)>, Option<String>> {
    let moves: Vec<(PathBuf, PathBuf)> = t.files.iter().map(|f| (f.path.clone(), t.renamed(&f.path, name))).collect();
    // (The same name in other letters' case is the same file.)
    if moves.iter().any(|(a, b)| b.exists() && !b.as_os_str().eq_ignore_ascii_case(a.as_os_str())) {
        return Err(None);
    }
    for (i, (a, b)) in moves.iter().enumerate() {
        if let Err(e) = patiently(|| std::fs::rename(a, b)) {
            // All of them or none.
            for (a, b) in &moves[..i] {
                let _ = std::fs::rename(b, a);
            }
            return Err(Some(e));
        }
    }
    Ok(moves)
}

/// Its sound files; a video that only has the sound inside gets one made.
pub fn sound_files(t: &Take, save: &Save) -> Result<Vec<PathBuf>, String> {
    let have: Vec<PathBuf> = t.sounds().map(|f| f.path.clone()).collect();
    match t.video() {
        Some(v) if have.is_empty() => {
            let s = Save { folder: v.path.parent().unwrap_or(Path::new("")).to_path_buf(), ..save.clone() };
            Ok(vec![sound_of(&v.path, &t.name, &s)?])
        }
        _ => Ok(have),
    }
}

/// Saves the part from `a` to `b` seconds as a recording of its own.
pub fn cut(t: &Take, a: f64, b: f64) -> Result<(), String> {
    // One number for all of them, so they stay together.
    let mut name = format!("{} - part", t.name);
    let mut n = 2;
    while t.files.iter().any(|f| t.renamed(&f.path, &name).exists()) {
        name = format!("{} - part {n}", t.name);
        n += 1;
    }
    let mut made = Vec::new();
    for f in &t.files {
        let to = t.renamed(&f.path, &name);
        let r = if f.is_video() { super::movie::cut(&f.path, &to, a, b) } else { files::cut(&f.path, &to, a, b) };
        made.push(to);
        if let Err(e) = r {
            for p in &made {
                let _ = std::fs::remove_file(p);
            }
            return Err(e);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_made_together_are_one() {
        let dir = std::env::temp_dir().join(format!("inputforge-shelf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let n = "Recording 2026-12-22 14-30-05";
        for f in [format!("{n}.mp4"), format!("{n}.mp3"), "Talk - computer.wav".into(), "Talk - mic.wav".into(), "Only - mic.mp3".into(), "Taken.mp3".into(), "notes.txt".into()] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        let v = takes(&dir);
        assert_eq!(v.len(), 4);
        let get = |name: &str| v.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("{name}: {v:?}"));
        let a = get(n);
        assert!(a.video().is_some() && a.sounds().count() == 1);
        assert_eq!(get("Talk").files.len(), 2);
        assert!(get("Only - mic").video().is_none());
        // Renaming keeps each one's ending; a taken name is refused.
        assert_eq!(rename(a, "taken").unwrap_err(), None);
        rename(a, "Class").unwrap();
        assert!(dir.join("Class.mp4").exists() && dir.join("Class.mp3").exists() && !dir.join(format!("{n}.mp4")).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn knows_its_own_names() {
        assert!(own_name("Recording 2026-12-22 14-30-05"));
        assert!(own_name("Recording 2026-12-22 14-30-05 - part"));
        assert!(!own_name("Recording of the class"));
        assert!(!own_name("Meeting 2026-12-22 14-30-05"));
    }
}
