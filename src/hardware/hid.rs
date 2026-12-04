//! Plain Win32 HID access: list collections, open them, feature reports, and
//! input reads that can be stopped (overlapped I/O).

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDD_ATTRIBUTES, HIDP_CAPS, HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetFeature, HidD_GetHidGuid,
    HidD_GetPreparsedData, HidD_GetProductString, HidD_SetFeature, HidP_GetCaps, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    ReadFile, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{HSTRING, PCWSTR};

/// One HID top-level collection.
#[derive(Clone, Debug)]
pub struct Info {
    pub path: String,
    pub vid: u16,
    pub pid: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub input_len: u16,
    pub output_len: u16,
    pub feature_len: u16,
}

/// Every present HID collection.
pub fn list() -> Vec<Info> {
    let mut out = Vec::new();
    unsafe {
        let guid = HidD_GetHidGuid();
        let Ok(set) = SetupDiGetClassDevsW(Some(&guid), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE) else {
            return out;
        };
        let mut i = 0;
        loop {
            let mut data = SP_DEVICE_INTERFACE_DATA { cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInterfaces(set, None, &guid, i, &mut data).is_err() {
                break;
            }
            i += 1;
            let mut need = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(set, &data, None, 0, Some(&mut need), None);
            if need == 0 {
                continue;
            }
            let mut buf = vec![0u8; need as usize + 8];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &data, Some(detail), need, None, None).is_err() {
                continue;
            }
            let p = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
            let mut len = 0;
            while *p.add(len) != 0 {
                len += 1;
            }
            let path = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
            if let Some(info) = describe(&path) {
                out.push(info);
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

fn open_raw(path: &str, access: u32, flags: FILE_FLAGS_AND_ATTRIBUTES) -> Option<HANDLE> {
    unsafe {
        CreateFileW(&HSTRING::from(path), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, flags, None)
            .ok()
            .filter(|h| !h.is_invalid())
    }
}

fn describe(path: &str) -> Option<Info> {
    let h = open_raw(path, 0, FILE_FLAGS_AND_ATTRIBUTES(0))?;
    let info = unsafe {
        let mut attr = HIDD_ATTRIBUTES { Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32, ..Default::default() };
        let ok = HidD_GetAttributes(h, &mut attr);
        let mut caps = HIDP_CAPS::default();
        let mut pp = PHIDP_PREPARSED_DATA::default();
        if HidD_GetPreparsedData(h, &mut pp) {
            let _ = HidP_GetCaps(pp, &mut caps);
            let _ = HidD_FreePreparsedData(pp);
        }
        ok.then(|| Info {
            path: path.to_string(),
            vid: attr.VendorID,
            pid: attr.ProductID,
            usage_page: caps.UsagePage,
            usage: caps.Usage,
            input_len: caps.InputReportByteLength,
            output_len: caps.OutputReportByteLength,
            feature_len: caps.FeatureReportByteLength,
        })
    };
    unsafe {
        let _ = CloseHandle(h);
    }
    info
}

/// The product string of a collection (may be empty).
pub fn product(path: &str) -> String {
    let Some(h) = open_raw(path, 0, FILE_FLAGS_AND_ATTRIBUTES(0)) else { return String::new() };
    let mut buf = [0u16; 128];
    let ok = unsafe { HidD_GetProductString(h, buf.as_mut_ptr() as _, (buf.len() * 2) as u32) };
    unsafe {
        let _ = CloseHandle(h);
    }
    if !ok {
        return String::new();
    }
    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n]).trim().to_string()
}

/// An open collection. Reads and writes are overlapped so a read can wait
/// with a timeout and `cancel` can stop it from another thread.
pub struct Device {
    pub info: Info,
    handle: HANDLE,
}

unsafe impl Send for Device {}
unsafe impl Sync for Device {}

impl Device {
    pub fn open(info: &Info) -> Option<Device> {
        let handle = open_raw(&info.path, GENERIC_READ.0 | GENERIC_WRITE.0, FILE_FLAG_OVERLAPPED)
            .or_else(|| open_raw(&info.path, GENERIC_READ.0, FILE_FLAG_OVERLAPPED))?;
        Some(Device { info: info.clone(), handle })
    }

    /// Feature-only access (some collections refuse read/write opens).
    pub fn open_any(info: &Info) -> Option<Device> {
        let handle = open_raw(&info.path, GENERIC_READ.0 | GENERIC_WRITE.0, FILE_FLAGS_AND_ATTRIBUTES(0))
            .or_else(|| open_raw(&info.path, 0, FILE_FLAGS_AND_ATTRIBUTES(0)))?;
        Some(Device { info: info.clone(), handle })
    }

    pub fn get_feature(&self, buf: &mut [u8]) -> bool {
        unsafe { HidD_GetFeature(self.handle, buf.as_mut_ptr() as _, buf.len() as u32) }
    }

    pub fn set_feature(&self, buf: &[u8]) -> bool {
        unsafe { HidD_SetFeature(self.handle, buf.as_ptr() as _, buf.len() as u32) }
    }

    /// Reads one input report; None on timeout or error (see `failed`).
    pub fn read(&self, timeout_ms: u32) -> Result<Option<Vec<u8>>, ()> {
        let len = self.info.input_len as usize;
        if len == 0 {
            return Err(());
        }
        let mut buf = vec![0u8; len];
        unsafe {
            let event = CreateEventW(None, true, false, None).map_err(|_| ())?;
            let mut ov = OVERLAPPED { hEvent: event, ..Default::default() };
            let started = ReadFile(self.handle, Some(&mut buf), None, Some(&mut ov));
            let result = if started.is_ok() || windows::Win32::Foundation::GetLastError() == windows::Win32::Foundation::ERROR_IO_PENDING {
                if WaitForSingleObject(event, timeout_ms) == WAIT_OBJECT_0 {
                    let mut got = 0u32;
                    match GetOverlappedResult(self.handle, &ov, &mut got, false) {
                        Ok(()) => {
                            buf.truncate(got as usize);
                            Ok(Some(buf))
                        }
                        Err(_) => Err(()),
                    }
                } else {
                    let _ = CancelIoEx(self.handle, Some(&ov));
                    let mut got = 0u32;
                    let _ = GetOverlappedResult(self.handle, &ov, &mut got, true);
                    Ok(None)
                }
            } else {
                Err(())
            };
            let _ = CloseHandle(event);
            result
        }
    }

    /// Writes an output report (padded to the report length).
    pub fn write(&self, data: &[u8]) -> bool {
        let len = (self.info.output_len as usize).max(data.len());
        let mut buf = data.to_vec();
        buf.resize(len, 0);
        unsafe {
            let Ok(event) = CreateEventW(None, true, false, None) else { return false };
            let mut ov = OVERLAPPED { hEvent: event, ..Default::default() };
            let started = WriteFile(self.handle, Some(&buf), None, Some(&mut ov));
            let ok = if started.is_ok() || windows::Win32::Foundation::GetLastError() == windows::Win32::Foundation::ERROR_IO_PENDING {
                if WaitForSingleObject(event, 500) == WAIT_OBJECT_0 {
                    let mut n = 0u32;
                    GetOverlappedResult(self.handle, &ov, &mut n, false).is_ok()
                } else {
                    let _ = CancelIoEx(self.handle, Some(&ov));
                    let mut n = 0u32;
                    let _ = GetOverlappedResult(self.handle, &ov, &mut n, true);
                    false
                }
            } else {
                false
            };
            let _ = CloseHandle(event);
            ok
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = CancelIoEx(self.handle, None);
            let _ = CloseHandle(self.handle);
        }
    }
}
