//! The line "Who's using this?" in Windows 11's own right-click menu. The
//! lines programs write in the registry are only under "Show more options"
//! there; in the menu itself Windows takes those of a package, with a DLL
//! that answers for the line (menu/src/lib.rs).
//!
//! The package is a folder of ours that Windows is told about, for this user.
//! Unsigned, Windows only takes it in developer mode: without that, the line
//! stays where it was.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use windows::Win32::System::Registry::*;
use windows::core::{HSTRING, PWSTR};

/// Made by build.rs from menu/.
static DLL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/inputforge_menu.dll"));
static LOGO: &[u8] = include_bytes!("../../assets/app/logo.png");

const NAME: &str = "InputForge.Menu";
/// The package's own version, not InputForge's: higher only when the DLL or
/// the manifest changes. A package registered anew may be missing from the
/// menu until Explorer starts again, so an update leaves it as it is.
const VERSION: &str = "0.11.0.0";
const OWN: &str = r"Software\InputForge";
const PACKAGES: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";

fn manifest() -> String {
    // The DLL's own name for the line: ID in menu/src/lib.rs.
    let id = "3f0d7c52-8a41-4e0b-9b1e-6c5d2a94e7b3";
    let line = |of: &str| format!(r#"<desktop5:ItemType Type="{of}"><desktop5:Verb Id="Who" Clsid="{id}" /></desktop5:ItemType>"#);
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
  xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
  xmlns:uap10="http://schemas.microsoft.com/appx/manifest/uap/windows10/10"
  xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
  xmlns:desktop4="http://schemas.microsoft.com/appx/manifest/desktop/windows10/4"
  xmlns:desktop5="http://schemas.microsoft.com/appx/manifest/desktop/windows10/5"
  xmlns:com="http://schemas.microsoft.com/appx/manifest/com/windows10"
  IgnorableNamespaces="uap uap10 rescap desktop4 desktop5 com">
  <Identity Name="{NAME}" Publisher="CN=InputForge" ProcessorArchitecture="x64" Version="{VERSION}" />
  <Properties>
    <DisplayName>InputForge</DisplayName>
    <PublisherDisplayName>InputForge</PublisherDisplayName>
    <Logo>logo.png</Logo>
    <uap10:AllowExternalContent>true</uap10:AllowExternalContent>
  </Properties>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.22000.0" MaxVersionTested="10.0.26100.0" />
  </Dependencies>
  <Resources><Resource Language="en-us" /></Resources>
  <Capabilities><rescap:Capability Name="runFullTrust" /></Capabilities>
  <Applications>
    <Application Id="Menu" Executable="InputForge.exe" uap10:TrustLevel="mediumIL" uap10:RuntimeBehavior="win32App">
      <uap:VisualElements AppListEntry="none" DisplayName="InputForge" Description="InputForge" BackgroundColor="transparent" Square150x150Logo="logo.png" Square44x44Logo="logo.png" />
      <Extensions>
        <com:Extension Category="windows.comServer">
          <com:ComServer>
            <com:SurrogateServer DisplayName="InputForge"><com:Class Id="{id}" Path="inputforge_menu.dll" ThreadingModel="STA" /></com:SurrogateServer>
          </com:ComServer>
        </com:Extension>
        <desktop4:Extension Category="windows.fileExplorerContextMenus">
          <desktop4:FileExplorerContextMenus>{}{}</desktop4:FileExplorerContextMenus>
        </desktop4:Extension>
      </Extensions>
    </Application>
  </Applications>
</Package>
"#,
        line("*"),
        line("Directory")
    )
}

/// Windows 11, in developer mode.
fn possible() -> bool {
    let build = super::explorer::read_in(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuildNumber").and_then(|b| b.parse::<u32>().ok()).unwrap_or(0);
    let (mut on, mut n) = (0u32, 4u32);
    let key = HSTRING::from(r"SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock");
    unsafe {
        let _ = RegGetValueW(HKEY_LOCAL_MACHINE, &key, &HSTRING::from("AllowDevelopmentWithoutDevLicense"), RRF_RT_REG_DWORD, None, Some(&mut on as *mut u32 as _), Some(&mut n));
    }
    build >= 22000 && on == 1
}

/// The package Windows knows of: (its full name, its folder).
fn registered() -> Option<(String, PathBuf)> {
    unsafe {
        let mut k = HKEY::default();
        RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(PACKAGES), None, KEY_READ, &mut k).ok().ok()?;
        let mut found = None;
        for i in 0.. {
            let mut name = [0u16; 260];
            let mut n = name.len() as u32;
            if RegEnumKeyExW(k, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None).is_err() {
                break;
            }
            let name = String::from_utf16_lossy(&name[..n as usize]);
            if name.starts_with(&format!("{NAME}_")) {
                let dir = super::explorer::read_in(HKEY_CURRENT_USER, &format!(r"{PACKAGES}\{name}"), "PackageRootFolder").unwrap_or_default();
                found = Some((name, dir.into()));
                break;
            }
        }
        let _ = RegCloseKey(k);
        found
    }
}

/// Windows' own command for packages. Its words go to the log if it fails.
fn powershell(command: &str) -> bool {
    // (Its full path: this may run as an administrator.)
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let out = std::process::Command::new(format!(r"{windows}\System32\WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", &format!("$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; {command}")])
        // PowerShell 7's own modules, if it's what started InputForge.
        .env_remove("PSModulePath")
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output();
    match out {
        Ok(o) if o.status.success() => true,
        Ok(o) => {
            let said = String::from_utf8_lossy(&o.stderr);
            crate::log::warn(&format!("Windows 11's menu: {}", said.lines().filter(|l| !l.trim().is_empty()).take(4).collect::<Vec<_>>().join(" ")));
            false
        }
        Err(e) => {
            crate::log::warn(&format!("Windows 11's menu: {e}"));
            false
        }
    }
}

fn quoted(p: &Path) -> String {
    format!("'{}'", p.display().to_string().replace('\'', "''"))
}

/// A number for what's in the package: another folder for another one (the
/// DLL that's there may be loaded).
fn stamp(manifest: &str) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    (manifest, DLL).hash(&mut h);
    format!("{:016x}", h.finish())
}

/// Puts the line there (`text`, starting `exe`), or takes it away. Whether
/// it's there now.
pub fn set(on: bool, text: &str, exe: &str) -> bool {
    use super::explorer::write;
    if !on || !possible() {
        for v in ["MenuText", "MenuExe"] {
            unsafe {
                let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(OWN), &HSTRING::from(v));
            }
        }
        if let Some((name, _)) = registered() {
            powershell(&format!("Remove-AppxPackage -Package '{name}'"));
            let _ = std::fs::remove_dir_all(crate::data::data_dir().join("menu"));
        }
        return false;
    }
    write(OWN, "MenuText", text);
    write(OWN, "MenuExe", exe);
    let manifest = manifest();
    let all = crate::data::data_dir().join("menu");
    let dir = all.join(stamp(&manifest));
    let has = registered();
    if has.as_ref().is_some_and(|(_, d)| d.to_string_lossy().eq_ignore_ascii_case(&dir.to_string_lossy())) && dir.join("inputforge_menu.dll").is_file() {
        return true;
    }
    let made = std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(dir.join("inputforge_menu.dll"), DLL))
        .and_then(|_| std::fs::write(dir.join("logo.png"), LOGO))
        .and_then(|_| std::fs::write(dir.join("AppxManifest.xml"), &manifest));
    if let Err(e) = made {
        crate::log::warn(&format!("Windows 11's menu: {e}"));
        return has.is_some();
    }
    if let Some((name, _)) = &has {
        powershell(&format!("Remove-AppxPackage -Package '{name}'"));
    }
    let ok = powershell(&format!("Add-AppxPackage -Register {} -ExternalLocation {}", quoted(&dir.join("AppxManifest.xml")), quoted(&dir)));
    if ok {
        crate::log::info("the line is in Windows 11's menu");
        // Folders of versions before (one may still be in use: next time).
        for f in std::fs::read_dir(&all).into_iter().flatten().flatten() {
            if f.path() != dir {
                let _ = std::fs::remove_dir_all(f.path());
            }
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_package_and_its_dll_agree() {
        let src = include_str!("../../menu/src/lib.rs");
        let id = src.split("from_u128(0x").nth(1).unwrap().split(')').next().unwrap().replace('_', "-");
        assert_eq!(manifest().matches(&id).count(), 3);
        assert!(DLL.starts_with(b"MZ") && LOGO.starts_with(b"\x89PNG"));
    }

    /// Takes the package away and registers it again, for real, starting the
    /// exe in MENU_EXE.
    #[test]
    #[ignore = "changes this PC's right-click menu"]
    fn away_and_there_again() {
        let exe = std::env::var("MENU_EXE").unwrap();
        let t = std::time::Instant::now();
        assert!(!set(false, "", ""));
        println!("away: {} in {} ms", registered().is_none(), t.elapsed().as_millis());
        assert!(registered().is_none() && !crate::data::data_dir().join("menu").exists());
        let t = std::time::Instant::now();
        assert!(set(true, "Who's using this?", &exe));
        println!("there: {} in {} ms", registered().is_some(), t.elapsed().as_millis());
        let t = std::time::Instant::now();
        assert!(set(true, "Who's using this?", &exe));
        println!("nothing to do: {} ms", t.elapsed().as_millis());
    }

    /// Once it's registered: Windows starts the DLL and it answers for a real
    /// file, also with a path that ends in \\.
    #[test]
    #[ignore = "needs the package registered on this PC"]
    fn answers_through_windows() {
        use windows::Win32::System::Com::*;
        use windows::Win32::UI::Shell::*;
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let t = std::time::Instant::now();
            let c: IExplorerCommand = CoCreateInstance(&windows::core::GUID::from_u128(0x3f0d7c52_8a41_4e0b_9b1e_6c5d2a94e7b3), None, CLSCTX_LOCAL_SERVER).unwrap();
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(r"C:\Windows\win.ini"), None).unwrap();
            let items: IShellItemArray = SHCreateShellItemArrayFromShellItem(&item).unwrap();
            println!("line [{}] icon [{}] state {} in {} ms", c.GetTitle(&items).unwrap().to_string().unwrap(), c.GetIcon(&items).unwrap().to_string().unwrap(), c.GetState(&items, false).unwrap(), t.elapsed().as_millis());
            if std::env::var_os("PRESS").is_some() {
                let own: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(std::env::var_os("PRESS").unwrap()), None).unwrap();
                let own: IShellItemArray = SHCreateShellItemArrayFromShellItem(&own).unwrap();
                c.Invoke(&own, None).unwrap();
            }
        }
    }
}
