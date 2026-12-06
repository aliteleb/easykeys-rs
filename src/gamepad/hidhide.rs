//! Hiding the real controller from games, so they see only InputForge's
//! virtual one. A small driver does it (HidHide, by Nefarius, MIT); InputForge
//! installs it when asked (drivers.rs) and talks to it directly through its
//! control device, `\\.\HidHide`: which devices to hide, which programs may
//! still see them (InputForge itself), and on or off.

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_Registry_PropertyW, CM_Get_Device_ID_ListW, CM_Get_Device_ID_List_SizeW,
    CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CR_SUCCESS,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, QueryDosDeviceW};
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::{HSTRING, PCWSTR};

/// The driver's control codes: CTL_CODE(32769, n, METHOD_BUFFERED, FILE_READ_DATA).
const fn ctl(n: u32) -> u32 {
    (32769 << 16) | (1 << 14) | (n << 2)
}
const GET_ALLOWED: u32 = ctl(2048);
const SET_ALLOWED: u32 = ctl(2049);
const GET_HIDDEN: u32 = ctl(2050);
const SET_HIDDEN: u32 = ctl(2051);
const SET_ACTIVE: u32 = ctl(2053);
const SET_INVERSE: u32 = ctl(2055);

/// Device classes the driver watches: HID, and the two kinds of Xbox controller.
const CLASSES: [&str; 3] = ["{745a17a0-74d3-11d0-b6fe-00a0c90f57da}", "{d61ca365-5af4-4486-998b-9db4734c6ca3}", "{05f5cfe2-4733-4950-a6bb-07aad01a3a84}"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Missing,
    /// Installed, but Windows has to restart before it works.
    NeedsRestart,
    /// Installed and Windows has restarted since, yet it isn't working (it
    /// didn't start, or it isn't attached to controllers): `fix` repairs it.
    Broken,
    Ready,
}

/// The driver open. It allows one handle at a time, so this is closed again
/// right after use (and retried for a moment if another program has it).
struct Driver(HANDLE);

impl Drop for Driver {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open() -> Result<Driver, windows::core::Error> {
    let mut last = None;
    for _ in 0..20 {
        let r = unsafe {
            CreateFileW(&HSTRING::from(r"\\.\HidHide"), GENERIC_READ.0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None)
        };
        match r {
            Ok(h) => return Ok(Driver(h)),
            // Not there at all: no point waiting.
            Err(e) if e.code() == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.to_hresult() => return Err(e),
            Err(e) => last = Some(e),
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Err(last.unwrap_or_else(windows::core::Error::from_thread))
}

pub fn state() -> State {
    let there = match open() {
        Ok(_) => true,
        // Busy (another program has it open): it's there.
        Err(e) => e.code() != windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.to_hresult(),
    };
    if there {
        return if filters_missing().is_empty() { State::Ready } else { State::Broken };
    }
    let sys = std::env::var_os("SystemRoot").map(std::path::PathBuf::from).unwrap_or_else(|| r"C:\Windows".into());
    let Ok(meta) = std::fs::metadata(sys.join(r"System32\drivers\HidHide.sys")) else { return State::Missing };
    // Put there before Windows last started: it should be running by now.
    let installed = meta.created().or_else(|_| meta.modified()).ok();
    let up = std::time::Duration::from_millis(unsafe { windows::Win32::System::SystemInformation::GetTickCount64() });
    let booted = std::time::SystemTime::now().checked_sub(up);
    match (installed, booted) {
        (Some(i), Some(b)) if i < b => State::Broken,
        _ => State::NeedsRestart,
    }
}

const CLASS_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Class\";

/// A device class's UpperFilters, if the class is on this PC.
fn upper_filters(class: &str) -> Option<Vec<String>> {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_MULTI_SZ, RegGetValueW};
    let key = HSTRING::from(format!("{CLASS_KEY}{class}"));
    let name = HSTRING::from("UpperFilters");
    let mut buf = vec![0u16; 2048];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, &key, &name, RRF_RT_REG_MULTI_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut size)) };
    if r.is_ok() {
        buf.truncate(size as usize / 2);
        return Some(buf.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect());
    }
    // No value: the class is there but has no filters. No key: not on this PC.
    class_exists(&key).then(Vec::new)
}

fn class_exists(key: &HSTRING) -> bool {
    use windows::Win32::System::Registry::{HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegOpenKeyExW};
    let mut h = HKEY::default();
    let ok = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, key, None, KEY_READ, &mut h) }.is_ok();
    if ok {
        unsafe {
            let _ = RegCloseKey(h);
        }
    }
    ok
}

/// The controller classes the driver should sit on but doesn't (so nothing
/// there gets hidden).
fn filters_missing() -> Vec<&'static str> {
    CLASSES.iter().copied().filter(|c| upper_filters(c).is_some_and(|f| !f.iter().any(|x| x.eq_ignore_ascii_case("HidHide")))).collect()
}

/// What's wrong, for the log.
pub fn diagnose() -> String {
    let filters: Vec<String> = CLASSES.iter().map(|c| format!("{c}={:?}", upper_filters(c))).collect();
    format!("state {:?}, filters {}", state(), filters.join(" "))
}

/// Run as administrator (`--fix-hidhide`): starts the driver and, once it
/// runs, puts it back on the controller classes. Returns a Windows error code
/// (0 when it worked). The driver is started first, so a driver that can't
/// run is never put in front of devices (they would stop working).
pub fn fix() -> u32 {
    use windows::Win32::System::Services::{CloseServiceHandle, OpenSCManagerW, OpenServiceW, SC_MANAGER_CONNECT, SERVICE_START, StartServiceW};
    unsafe {
        let Ok(scm) = OpenSCManagerW(None, None, SC_MANAGER_CONNECT) else { return windows::Win32::Foundation::GetLastError().0 };
        let svc = OpenServiceW(scm, &HSTRING::from("HidHide"), SERVICE_START);
        let code = match svc {
            Err(e) => e.code().0 as u32 & 0xFFFF,
            Ok(svc) => {
                let r = StartServiceW(svc, None);
                let _ = CloseServiceHandle(svc);
                match r {
                    Ok(()) => 0,
                    Err(e) => match e.code().0 as u32 & 0xFFFF {
                        1056 => 0, // already running
                        c => c,
                    },
                }
            }
        };
        let _ = CloseServiceHandle(scm);
        if code != 0 {
            return code;
        }
    }
    for class in filters_missing() {
        let mut list = upper_filters(class).unwrap_or_default();
        list.push("HidHide".into());
        let mut buf: Vec<u16> = Vec::new();
        for s in &list {
            buf.extend(s.encode_utf16());
            buf.push(0);
        }
        buf.push(0);
        use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, REG_MULTI_SZ, RegSetKeyValueW};
        let key = HSTRING::from(format!("{CLASS_KEY}{class}"));
        let r = unsafe { RegSetKeyValueW(HKEY_LOCAL_MACHINE, &key, &HSTRING::from("UpperFilters"), REG_MULTI_SZ.0, Some(buf.as_ptr() as _), (buf.len() * 2) as u32) };
        if r.is_err() {
            return r.0;
        }
    }
    0
}

impl Driver {
    fn get_list(&self, code: u32) -> Result<Vec<String>, String> {
        unsafe {
            let mut need = 0u32;
            DeviceIoControl(self.0, code, None, 0, None, 0, Some(&mut need), None).map_err(|e| e.message())?;
            let mut buf = vec![0u16; need.div_ceil(2) as usize];
            let mut got = 0u32;
            if !buf.is_empty() {
                DeviceIoControl(self.0, code, None, 0, Some(buf.as_mut_ptr() as _), need, Some(&mut got), None).map_err(|e| e.message())?;
            }
            buf.truncate(got as usize / 2);
            Ok(buf.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect())
        }
    }

    fn set_list(&self, code: u32, list: &[String]) -> Result<(), String> {
        let mut buf: Vec<u16> = Vec::new();
        for s in list {
            buf.extend(s.encode_utf16());
            buf.push(0);
        }
        buf.push(0);
        if buf.len() < 2 {
            buf.push(0);
        }
        unsafe {
            DeviceIoControl(self.0, code, Some(buf.as_ptr() as _), (buf.len() * 2) as u32, None, 0, None, None).map_err(|e| e.message())
        }
    }

    fn set_flag(&self, code: u32, on: bool) -> Result<(), String> {
        let b = on as u8;
        unsafe { DeviceIoControl(self.0, code, Some(&b as *const u8 as _), 1, None, 0, None, None).map_err(|e| e.message()) }
    }
}

/// `C:\Apps\x.exe` as the driver knows programs: `\Device\HarddiskVolume3\Apps\x.exe`.
fn device_path(path: &std::path::Path) -> Option<String> {
    let s = path.to_string_lossy();
    let (drive, rest) = s.split_at_checked(2)?;
    if !drive.ends_with(':') {
        return None;
    }
    let mut buf = [0u16; 512];
    let n = unsafe { QueryDosDeviceW(&HSTRING::from(drive), Some(&mut buf)) } as usize;
    let first = buf[..n].split(|c| *c == 0).next()?;
    if first.is_empty() {
        return None;
    }
    Some(format!("{}{}", String::from_utf16_lossy(first), rest))
}

/// Every controller attached now that games could see, leaving out virtual
/// ones (ViGEmBus's, so InputForge's own controller stays visible).
pub fn gaming_devices() -> Vec<String> {
    controllers(false)
}

fn controllers(with_virtual: bool) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut len = 0u32;
        if CM_Get_Device_ID_List_SizeW(&mut len, PCWSTR::null(), CM_GETIDLIST_FILTER_PRESENT) != CR_SUCCESS || len == 0 {
            return out;
        }
        let mut ids = vec![0u16; len as usize];
        if CM_Get_Device_ID_ListW(PCWSTR::null(), &mut ids, CM_GETIDLIST_FILTER_PRESENT) != CR_SUCCESS {
            return out;
        }
        for id in ids.split(|c| *c == 0).filter(|s| !s.is_empty()) {
            let id = String::from_utf16_lossy(id);
            let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
            let mut node = 0u32;
            if CM_Locate_DevNodeW(&mut node, PCWSTR(wide.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
                continue;
            }
            let prop = |which: u32| -> Vec<String> {
                let mut buf = [0u16; 2048];
                let mut size = (buf.len() * 2) as u32;
                if CM_Get_DevNode_Registry_PropertyW(node, which, None, Some(buf.as_mut_ptr() as _), &mut size, 0) != CR_SUCCESS {
                    return Vec::new();
                }
                buf[..size as usize / 2].split(|c| *c == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf16_lossy(s).to_ascii_uppercase()).collect()
            };
            const CLASSGUID: u32 = 9; // CM_DRP_CLASSGUID
            const HARDWAREID: u32 = 2; // CM_DRP_HARDWAREID
            const COMPATIBLEIDS: u32 = 3; // CM_DRP_COMPATIBLEIDS
            let class = prop(CLASSGUID).into_iter().next().unwrap_or_default().to_ascii_lowercase();
            let wanted = if class == CLASSES[1] || class == CLASSES[2] {
                true
            } else if class == CLASSES[0] {
                // A HID device that's a joystick or gamepad (or XInput's: "IG_").
                // Newer Windows (with its own "hidgamepad" driver) lists these
                // among the hardware ids and leaves the compatible ids empty.
                let game = |c: &String| c.contains("HID_DEVICE_SYSTEM_GAME") || c.contains("HID_DEVICE_UP:0001_U:0004") || c.contains("HID_DEVICE_UP:0001_U:0005");
                id.to_ascii_uppercase().contains("IG_") || prop(COMPATIBLEIDS).iter().any(game) || prop(HARDWAREID).iter().any(game)
            } else {
                false
            };
            if wanted && (with_virtual || !is_virtual(&id)) {
                out.push(id);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// A controller made by a virtual bus (ViGEmBus, and so InputForge's own):
/// somewhere up its device tree is a bus installed under ROOT\SYSTEM.
fn is_virtual(path: &str) -> bool {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_Device_IDW, CM_Get_Parent, CM_LOCATE_DEVNODE_PHANTOM};
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let mut node = 0u32;
        if CM_Locate_DevNodeW(&mut node, PCWSTR(wide.as_ptr()), CM_LOCATE_DEVNODE_PHANTOM) != CR_SUCCESS {
            return false;
        }
        for _ in 0..12 {
            let mut parent = 0u32;
            if CM_Get_Parent(&mut parent, node, 0) != CR_SUCCESS {
                return false;
            }
            node = parent;
            let mut buf = [0u16; 400];
            if CM_Get_Device_IDW(node, &mut buf, 0) == CR_SUCCESS {
                let id = String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(0)]).to_ascii_uppercase();
                if id.starts_with("ROOT\\SYSTEM\\") || id.contains("VIGEM") {
                    return true;
                }
                if id.starts_with("HTREE\\") {
                    return false;
                }
            }
        }
    }
    false
}

/// The drivers a device goes through ("\Driver\HidUsb"…), top first;
/// None when Windows won't say.
fn stack(id: &str) -> Option<Vec<String>> {
    use windows::Win32::Devices::Properties::{DEVPKEY_Device_Stack, DEVPROPTYPE};
    let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let mut node = 0u32;
        if CM_Locate_DevNodeW(&mut node, PCWSTR(wide.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        let mut kind = DEVPROPTYPE::default();
        if windows::Win32::Devices::DeviceAndDriverInstallation::CM_Get_DevNode_PropertyW(node, &DEVPKEY_Device_Stack, &mut kind, Some(buf.as_mut_ptr() as _), &mut size, 0) != CR_SUCCESS {
            return None;
        }
        buf.truncate(size as usize / 2);
        let list: Vec<String> = buf.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect();
        (!list.is_empty()).then_some(list)
    }
}

/// Controllers the driver isn't attached to: plugged in before it was
/// installed (or started), so it can't hide them until they're plugged in again.
pub fn unattached() -> Vec<String> {
    gaming_devices()
        .into_iter()
        .filter(|id| stack(id).is_some_and(|s| !s.iter().any(|d| d.to_ascii_lowercase().ends_with("\\hidhide"))))
        .collect()
}

/// Starts a device again (as if plugged in again), so the driver attaches.
/// Windows refuses while a program holds it; then the person has to.
pub fn restart(id: &str) -> bool {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_DISABLE_UI_NOT_OK, CM_Disable_DevNode, CM_Enable_DevNode};
    let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let mut node = 0u32;
        if CM_Locate_DevNodeW(&mut node, PCWSTR(wide.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
            return false;
        }
        if CM_Disable_DevNode(node, CM_DISABLE_UI_NOT_OK) != CR_SUCCESS {
            return false;
        }
        // Always back on, whatever happens.
        let mut on = false;
        for _ in 0..10 {
            if CM_Enable_DevNode(node, 0) == CR_SUCCESS {
                on = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        if !on {
            crate::log::warn(&format!("hiding: couldn't turn {id} back on"));
        }
        on
    }
}

/// Hides the controllers from every program but InputForge, or shows them
/// again. What other programs set in the driver stays.
pub fn set_hidden(on: bool) -> Result<(), String> {
    let d = open().map_err(|e| e.message())?;
    if !on {
        return d.set_flag(SET_ACTIVE, false);
    }
    // InputForge may still see them.
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let me = device_path(&me).ok_or("can't name InputForge's own program for the driver")?;
    let mut allowed = d.get_list(GET_ALLOWED)?;
    if !allowed.iter().any(|a| a.eq_ignore_ascii_case(&me)) {
        allowed.push(me);
        d.set_list(SET_ALLOWED, &allowed)?;
    }
    let mut hidden = d.get_list(GET_HIDDEN)?;
    let before = hidden.len();
    for dev in gaming_devices() {
        if !hidden.iter().any(|h| h.eq_ignore_ascii_case(&dev)) {
            hidden.push(dev);
        }
    }
    if hidden.len() != before {
        d.set_list(SET_HIDDEN, &hidden)?;
    }
    // The list is of programs that may see them (not ones that may not).
    d.set_flag(SET_INVERSE, false)?;
    d.set_flag(SET_ACTIVE, true)
}

#[cfg(test)]
mod tests {
    #[test]
    fn codes() {
        assert_eq!(super::GET_ALLOWED, 0x8001_6000);
        assert_eq!(super::SET_HIDDEN, 0x8001_600C);
        assert_eq!(super::SET_ACTIVE, 0x8001_6014);
    }

    #[test]
    #[ignore]
    fn print_state() {
        println!("{}", super::diagnose());
        println!("{:?} real {:?} all {:?} unattached {:?}", super::state(), super::gaming_devices(), super::controllers(true), super::unattached());
        println!("{:?}", super::device_path(&std::env::current_exe().unwrap()));
    }
}
