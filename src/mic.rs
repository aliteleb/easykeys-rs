//! Microphone mute through Core Audio: the default capture device for every
//! role (console, multimedia, communications), like the C# version.

use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, ERole, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eCommunications,
    eConsole, eMultimedia,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};

fn capture_volumes() -> Vec<IAudioEndpointVolume> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return Vec::new();
        };
        let mut ids: Vec<String> = Vec::new();
        let mut devices: Vec<IMMDevice> = Vec::new();
        let roles: [ERole; 3] = [eConsole, eMultimedia, eCommunications];
        for role in roles {
            if let Ok(d) = enumerator.GetDefaultAudioEndpoint(eCapture, role) {
                let id = d.GetId().ok().and_then(|p| p.to_string().ok()).unwrap_or_default();
                if !ids.contains(&id) {
                    ids.push(id);
                    devices.push(d);
                }
            }
        }
        if devices.is_empty()
            && let Ok(all) = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)
        {
            for i in 0..all.GetCount().unwrap_or(0) {
                if let Ok(d) = all.Item(i) {
                    devices.push(d);
                }
            }
        }
        devices.iter().filter_map(|d| d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()).collect()
    }
}

/// True when every capture device is muted (false when there is none).
pub fn is_muted() -> bool {
    let vols = capture_volumes();
    !vols.is_empty() && vols.iter().all(|v| unsafe { v.GetMute().map(|b| b.as_bool()).unwrap_or(false) })
}

pub fn set_muted(muted: bool) -> bool {
    let vols = capture_volumes();
    for v in &vols {
        unsafe {
            let _ = v.SetMute(muted, std::ptr::null());
        }
    }
    !vols.is_empty()
}

/// Flips the mute state and returns the new one.
pub fn toggle_mute() -> bool {
    let target = !is_muted();
    set_muted(target);
    is_muted()
}
