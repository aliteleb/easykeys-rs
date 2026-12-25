//! One app's own sound, through Windows' process capture (Windows 10 2004
//! and later): nothing is put inside the app.

use std::sync::mpsc;
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::BLOB;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Threading::{CreateEventW, WaitForMultipleObjects};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{IUnknown, Interface, Ref, Result, implement};

pub const RATE: u32 = 48_000;
/// Windows waits for no more things at once.
const MOST: usize = 64;

/// Stereo 32-bit float samples.
pub fn format() -> WAVEFORMATEX {
    WAVEFORMATEX { wFormatTag: 3, nChannels: 2, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 8, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Ready(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Ready_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

pub enum Came {
    Sound,
    Other(usize),
    Nothing,
}

pub struct Tap {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    ready: HANDLE,
}

impl Tap {
    /// What process `pid` and the ones it started play. Call from a thread
    /// with COM set up for many threads.
    pub fn open(pid: u32) -> Result<Tap> {
        unsafe {
            let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
                ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
                Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                    ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId: pid, ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE },
                },
            };
            // Points at `params`, so it must not be cleared as if it owned it.
            let mut var = std::mem::ManuallyDrop::new(PROPVARIANT::default());
            {
                let inner = &mut *var.Anonymous.Anonymous;
                inner.vt = VT_BLOB;
                inner.Anonymous.blob = BLOB { cbSize: size_of_val(&params) as u32, pBlobData: &mut params as *mut _ as *mut u8 };
            }
            let (tx, rx) = mpsc::channel();
            let done: IActivateAudioInterfaceCompletionHandler = Ready(tx).into();
            let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*var), &done)?;
            if rx.recv_timeout(Duration::from_secs(3)).is_err() {
                return Err(windows::Win32::Foundation::E_FAIL.into());
            }
            let (mut hr, mut got) = (windows::core::HRESULT(0), None::<IUnknown>);
            op.GetActivateResult(&mut hr, &mut got)?;
            hr.ok()?;
            let client: IAudioClient = got.ok_or(windows::Win32::Foundation::E_FAIL)?.cast()?;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 200_000, 0, &format(), None)?;
            let ready = CreateEventW(None, false, false, None)?;
            let tap = Tap { capture: client.GetService()?, client, ready };
            tap.client.SetEventHandle(ready)?;
            tap.client.Start()?;
            Ok(tap)
        }
    }

    /// Waits up to `ms` for sound, or for one of `others` (its number).
    /// Nothing came: the app is silent or ended.
    pub fn wait(&self, ms: u32, others: &[HANDLE]) -> Came {
        let all: Vec<HANDLE> = std::iter::once(self.ready).chain(others.iter().copied()).take(MOST).collect();
        match unsafe { WaitForMultipleObjects(&all, false, ms) }.0.wrapping_sub(WAIT_OBJECT_0.0) as usize {
            0 => Came::Sound,
            n if n < all.len() => Came::Other(n - 1),
            _ => Came::Nothing,
        }
    }

    /// Adds all the sound there is to `out`. False: there was none.
    pub fn take(&self, out: &mut Vec<f32>) -> Result<bool> {
        unsafe {
            let before = out.len();
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut data, mut n, mut flags) = (std::ptr::null_mut(), 0, 0);
                self.capture.GetBuffer(&mut data, &mut n, &mut flags, None, None)?;
                let count = n as usize * 2;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    out.resize(out.len() + count, 0.0);
                } else {
                    out.extend_from_slice(std::slice::from_raw_parts(data as *const f32, count));
                }
                self.capture.ReleaseBuffer(n)?;
            }
            Ok(out.len() > before)
        }
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            let _ = CloseHandle(self.ready);
        }
    }
}
