//! Reading the registry, and the list of installed programs that many
//! launchers' games show up in.

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_SAM_FLAGS, RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW,
    RegOpenKeyExW,
};
use windows::core::{HSTRING, PWSTR};

pub use windows::Win32::System::Registry::{HKEY_CURRENT_USER as HKCU, HKEY_LOCAL_MACHINE as HKLM};

/// Which view of the registry: 32-bit programs see WOW6432Node.
#[derive(Clone, Copy)]
pub enum View {
    Native,
    Bits32,
    Bits64,
}

/// An open key, closed when dropped.
pub struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

impl Key {
    pub fn open(root: HKEY, path: &str, view: View) -> Option<Key> {
        let sam: REG_SAM_FLAGS = match view {
            View::Native => KEY_READ,
            View::Bits32 => KEY_READ | KEY_WOW64_32KEY,
            View::Bits64 => KEY_READ | KEY_WOW64_64KEY,
        };
        let mut h = HKEY::default();
        let ok = unsafe { RegOpenKeyExW(root, &HSTRING::from(path), None, sam, &mut h) } == ERROR_SUCCESS;
        ok.then_some(Key(h))
    }

    pub fn sub(&self, name: &str) -> Option<Key> {
        let mut h = HKEY::default();
        let ok = unsafe { RegOpenKeyExW(self.0, &HSTRING::from(name), None, KEY_READ, &mut h) } == ERROR_SUCCESS;
        ok.then_some(Key(h))
    }

    /// The names of the keys inside.
    pub fn subkeys(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut buf = [0u16; 512];
        for i in 0.. {
            let mut len = buf.len() as u32;
            let r = unsafe { RegEnumKeyExW(self.0, i, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) };
            if r != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        out
    }

    /// A text value ("" for the default one); None when it isn't there.
    pub fn string(&self, name: &str) -> Option<String> {
        let name = HSTRING::from(name);
        let mut size = 0u32;
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
        if unsafe { RegGetValueW(self.0, None, &name, flags, None, None, Some(&mut size)) } != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u16; size as usize / 2 + 1];
        let mut size = (buf.len() * 2) as u32;
        if unsafe { RegGetValueW(self.0, None, &name, flags, None, Some(buf.as_mut_ptr() as _), Some(&mut size)) } != ERROR_SUCCESS {
            return None;
        }
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    pub fn dword(&self, name: &str) -> Option<u32> {
        let mut v = 0u32;
        let mut size = 4u32;
        let ok = unsafe { RegGetValueW(self.0, None, &HSTRING::from(name), RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as _), Some(&mut size)) } == ERROR_SUCCESS;
        ok.then_some(v)
    }
}

/// One value, opening the key just for it.
pub fn string(root: HKEY, path: &str, name: &str, view: View) -> Option<String> {
    Key::open(root, path, view)?.string(name).filter(|s| !s.is_empty())
}

/// A program in Windows' list of installed apps.
#[derive(Clone, Debug, Default)]
pub struct Program {
    /// Its key's name (GOG: "1454587428_is1", Riot: "Riot Game valorant.live").
    pub key: String,
    pub name: String,
    pub publisher: String,
    pub dir: String,
    pub uninstall: String,
    pub icon: String,
}

/// Every installed program, from the machine's two views and the user's.
/// Read once per scan and shared by the sources that need it.
pub fn programs() -> Vec<Program> {
    const PATH: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    let mut out = Vec::new();
    for (root, view) in [(HKEY_LOCAL_MACHINE, View::Bits64), (HKEY_LOCAL_MACHINE, View::Bits32), (HKEY_CURRENT_USER, View::Native)] {
        let Some(list) = Key::open(root, PATH, view) else { continue };
        for name in list.subkeys() {
            let Some(k) = list.sub(&name) else { continue };
            let Some(display) = k.string("DisplayName").filter(|s| !s.trim().is_empty()) else { continue };
            out.push(Program {
                key: name,
                name: display,
                publisher: k.string("Publisher").unwrap_or_default(),
                dir: k.string("InstallLocation").map(|s| clean_dir(&s)).unwrap_or_default(),
                uninstall: k.string("UninstallString").unwrap_or_default(),
                icon: k.string("DisplayIcon").unwrap_or_default(),
            });
        }
    }
    out
}

/// A folder as Windows writes it: backslashes, no quotes or trailing slash.
pub fn clean_dir(s: &str) -> String {
    let s = s.trim().trim_matches('"').replace('/', "\\");
    let t = s.trim_end_matches('\\');
    // "C:\" stays a drive, not "C:".
    if t.len() == 2 && t.ends_with(':') { format!("{t}\\") } else { t.to_string() }
}

/// The exe of a "DisplayIcon"-style value: `"C:\x\game.exe",0` gives `C:\x\game.exe`.
pub fn icon_exe(s: &str) -> String {
    let s = s.trim();
    let s = match s.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(""),
        None => s.rsplit_once(',').filter(|(_, n)| n.trim().parse::<i32>().is_ok()).map(|(p, _)| p).unwrap_or(s),
    };
    s.replace('/', "\\")
}

/// The program a command line starts: `"C:\a b\x.exe" --flag` gives `C:\a b\x.exe`.
pub fn command_exe(s: &str) -> String {
    let s = s.trim();
    match s.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or("").to_string(),
        None => match s.to_ascii_lowercase().find(".exe") {
            Some(i) => s[..i + 4].to_string(),
            None => s.split(' ').next().unwrap_or("").to_string(),
        },
    }
}

/// The value of `--name=value` (or `-name=value`) in a command line, quotes taken off.
pub fn arg(cmd: &str, name: &str) -> Option<String> {
    let at = cmd.find(name)? + name.len();
    let rest = &cmd[at..];
    let v = match rest.strip_prefix('"') {
        Some(q) => q.split('"').next().unwrap_or(""),
        None => rest.split(|c: char| c.is_whitespace() || c == '"').next().unwrap_or(""),
    };
    (!v.is_empty()).then(|| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_from_values() {
        assert_eq!(icon_exe(r#""D:\Battlefield 1\bf1.exe""#), r"D:\Battlefield 1\bf1.exe");
        assert_eq!(icon_exe(r"C:\x\game.exe,0"), r"C:\x\game.exe");
        assert_eq!(command_exe(r#""D:\Riot Games\Riot Client\RiotClientServices.exe" --uninstall-product=valorant"#), r"D:\Riot Games\Riot Client\RiotClientServices.exe");
        assert_eq!(command_exe(r"C:\Program Files\x\uninstall.exe -uninstall=gta5"), r"C:\Program Files\x\uninstall.exe");
        assert_eq!(arg("x.exe --uninstall-product=valorant --uninstall-patchline=live", "--uninstall-product="), Some("valorant".into()));
        assert_eq!(arg(r#"a --uid="wow_enus" b"#, "--uid="), Some("wow_enus".into()));
        assert_eq!(clean_dir("D:/Riot Games/VALORANT/live/"), r"D:\Riot Games\VALORANT\live");
        assert_eq!(clean_dir(r"C:\"), r"C:\");
    }
}

