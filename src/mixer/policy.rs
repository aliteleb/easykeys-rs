//! Two things Windows' own sound settings do through interfaces it doesn't
//! document: picking the default device, and giving one app a device of its
//! own (Settings > System > Sound > Volume mixer). Their layouts are known
//! from EarTrumpet (MIT) and have been the same since Windows 10 1803 / 21H2.

use std::ffi::c_void;
use windows::Win32::Media::Audio::{EDataFlow, ERole, eCapture, eCommunications, eConsole, eMultimedia};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::WinRT::RoGetActivationFactory;
use windows::core::{GUID, HRESULT, HSTRING, IInspectable, IUnknown, Interface, PCWSTR, Result};

const POLICY_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
/// Per-app devices: since 21H2, and before it.
const APP_POLICY: [GUID; 2] = [GUID::from_u128(0xab3d4648_e242_459f_b02f_541c70306324), GUID::from_u128(0x2a59116d_6c4f_45e0_a74f_707e3fef9258)];

const TOKEN: &str = r"\\?\SWD#MMDEVAPI#";
const RENDER: &str = "#{e6327cad-dcec-4949-ae8a-991e976a79d2}";
const CAPTURE: &str = "#{2eef81be-33fa-4800-9670-1cd474972c3f}";

/// The method at `slot` of a COM object, as the function type `F`.
unsafe fn method<F: Copy>(obj: *mut c_void, slot: usize) -> F {
    unsafe {
        let table = *(obj as *const *const *const c_void);
        std::mem::transmute_copy(&*table.add(slot))
    }
}

/// The interface `iid` of `obj`, released when dropped.
fn ask(obj: &impl Interface, iid: &GUID) -> Option<IUnknown> {
    let mut p = std::ptr::null_mut();
    unsafe {
        obj.query(iid, &mut p).ok().ok()?;
        (!p.is_null()).then(|| IUnknown::from_raw(p))
    }
}

/// Makes `device` the one Windows plays to (or records from), for every use.
pub fn set_default(device: &str) -> Result<()> {
    let client: IUnknown = unsafe { CoCreateInstance(&POLICY_CLIENT, None, CLSCTX_ALL)? };
    let Some(config) = ask(&client, &POLICY_CONFIG) else { return Err(windows::Win32::Foundation::E_NOINTERFACE.into()) };
    let id = HSTRING::from(device);
    type SetDefault = unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT;
    for role in [eConsole, eMultimedia, eCommunications] {
        unsafe { method::<SetDefault>(config.as_raw(), 13)(config.as_raw(), PCWSTR(id.as_ptr()), role).ok()? };
    }
    Ok(())
}

/// Which device each app has been given.
pub struct AppDevices(IUnknown);

impl AppDevices {
    /// `None` on a Windows that has no such thing.
    pub fn new() -> Option<AppDevices> {
        let factory: IInspectable = unsafe { RoGetActivationFactory(&HSTRING::from("Windows.Media.Internal.AudioPolicyConfig")).ok()? };
        APP_POLICY.iter().find_map(|iid| ask(&factory, iid)).map(AppDevices)
    }

    /// Sends the app of process `pid` to `device` from now on; `None`: to the default one.
    pub fn set(&self, pid: u32, flow: EDataFlow, device: Option<&str>) -> Result<()> {
        let id = match device {
            Some(d) => HSTRING::from(format!("{TOKEN}{d}{}", if flow == eCapture { CAPTURE } else { RENDER })),
            None => HSTRING::new(),
        };
        type Set = unsafe extern "system" fn(*mut c_void, u32, EDataFlow, ERole, *mut c_void) -> HRESULT;
        for role in [eMultimedia, eConsole] {
            unsafe { method::<Set>(self.0.as_raw(), 25)(self.0.as_raw(), pid, flow, role, std::mem::transmute_copy(&id)).ok()? };
        }
        Ok(())
    }

    /// The device the app of `pid` was given, if it has one of its own.
    pub fn get(&self, pid: u32, flow: EDataFlow) -> Option<String> {
        type Get = unsafe extern "system" fn(*mut c_void, u32, EDataFlow, ERole, *mut *mut c_void) -> HRESULT;
        let mut out = HSTRING::new();
        unsafe { method::<Get>(self.0.as_raw(), 26)(self.0.as_raw(), pid, flow, eMultimedia, &mut out as *mut HSTRING as _).ok().ok()? };
        let s = out.to_string();
        let s = s.strip_prefix(TOKEN).unwrap_or(&s);
        let s = s.strip_suffix(RENDER).or_else(|| s.strip_suffix(CAPTURE)).unwrap_or(s);
        (!s.is_empty()).then(|| s.to_string())
    }
}
