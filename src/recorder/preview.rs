//! Plays a recording inside InputForge: the video's pictures come to the page
//! as they're due, and the sound files beside it play along.

use super::shelf::Take;
use std::path::Path;
use std::sync::{Arc, Mutex};
use windows::Foundation::{TimeSpan, TypedEventHandler, Uri};
use windows::Graphics::DirectX::Direct3D11::IDirect3DSurface;
use windows::Media::Core::MediaSource;
use windows::Media::Playback::{MediaPlaybackState, MediaPlayer};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11SurfaceFromDXGISurface;
use windows::core::{HSTRING, Interface};

type Res<T> = windows::core::Result<T>;

/// A picture: width, height, RGBA.
pub type Picture = (u32, u32, Vec<u8>);

pub struct Preview {
    /// The first one leads; the others are its sound files.
    all: Vec<MediaPlayer>,
    picture: Arc<Mutex<Option<Picture>>>,
}

/// A file as the player wants it: file:///C:/My%20Videos/…
fn uri(p: &Path) -> String {
    let p = p.to_string_lossy();
    let mut out = String::from(if p.starts_with(r"\\") { "file:" } else { "file:///" });
    for b in p.bytes() {
        match b {
            b'\\' => out.push('/'),
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b':' | b'-' | b'.' | b'_' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Where the player draws, and the copy the processor can read.
struct Canvas {
    ctx: ID3D11DeviceContext,
    draw: ID3D11Texture2D,
    read: ID3D11Texture2D,
    surface: IDirect3DSurface,
    w: u32,
    h: u32,
}
// The device is made safe for several threads (SetMultithreadProtected).
unsafe impl Send for Canvas {}
unsafe impl Sync for Canvas {}

impl Canvas {
    fn new(w: u32, h: u32) -> Res<Canvas> {
        unsafe {
            let make = |kind| -> Res<(ID3D11Device, ID3D11DeviceContext)> {
                let (mut d, mut c) = (None, None);
                D3D11CreateDevice(None, kind, Default::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d), None, Some(&mut c))?;
                Ok((d.unwrap(), c.unwrap()))
            };
            let (dev, ctx) = make(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| make(D3D_DRIVER_TYPE_WARP))?;
            let _ = dev.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let texture = |usage, bind: i32, cpu: i32| -> Res<ID3D11Texture2D> {
                let d = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: usage,
                    BindFlags: bind as u32,
                    CPUAccessFlags: cpu as u32,
                    MiscFlags: 0,
                };
                let mut t = None;
                dev.CreateTexture2D(&d, None, Some(&mut t))?;
                Ok(t.unwrap())
            };
            let draw = texture(D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0, 0)?;
            let read = texture(D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0)?;
            let surface = CreateDirect3D11SurfaceFromDXGISurface(&draw.cast::<IDXGISurface>()?)?.cast()?;
            Ok(Canvas { ctx, draw, read, surface, w, h })
        }
    }

    fn take(&self, p: &MediaPlayer) -> Res<Picture> {
        p.CopyFrameToVideoSurface(&self.surface)?;
        unsafe {
            self.ctx.CopyResource(&self.read, &self.draw);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&self.read, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let mut out = Vec::with_capacity((self.w * self.h * 4) as usize);
            for y in 0..self.h as usize {
                let row = std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), self.w as usize * 4);
                out.extend(row.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]));
            }
            self.ctx.Unmap(&self.read, 0);
            Ok((self.w, self.h, out))
        }
    }
}

/// The largest a picture is in the page.
const MOST: (u32, u32) = (960, 540);

impl Preview {
    pub fn open(t: &Take) -> Res<Preview> {
        let picture: Arc<Mutex<Option<Picture>>> = Default::default();
        let mut all = Vec::new();
        for f in &t.files {
            let p = MediaPlayer::new()?;
            // Not in Windows' media keys and volume flyout.
            p.CommandManager()?.SetIsEnabled(false)?;
            if f.is_video() {
                let (w, h) = super::files::picture_size(&f.path).unwrap_or(MOST);
                let k = (MOST.0 as f32 / w as f32).min(MOST.1 as f32 / h as f32).min(1.0);
                let canvas = Canvas::new(((w as f32 * k) as u32).max(16), ((h as f32 * k) as u32).max(16))?;
                p.SetIsVideoFrameServerEnabled(true)?;
                let out = picture.clone();
                p.VideoFrameAvailable(&TypedEventHandler::new(move |p: windows::core::Ref<MediaPlayer>, _| {
                    if let Some(p) = p.as_ref()
                        && let Ok(x) = canvas.take(p)
                    {
                        *out.lock().unwrap() = Some(x);
                    }
                    Ok(())
                }))?;
            }
            p.SetSource(&MediaSource::CreateFromUri(&Uri::CreateUri(&HSTRING::from(uri(&f.path)))?)?)?;
            all.push(p);
        }
        // The sound is in the video already: its own file stays quiet.
        if let Some(v) = t.video()
            && all.len() > 1
            && super::files::has_sound(&v.path)
        {
            for p in all.drain(1..) {
                let _ = p.Close();
            }
        }
        Ok(Preview { all, picture })
    }

    pub fn play(&self) {
        for p in &self.all {
            let _ = p.Play();
        }
    }
    pub fn pause(&self) {
        for p in &self.all {
            let _ = p.Pause();
        }
    }
    pub fn seek(&self, secs: f64) {
        for p in &self.all {
            if let Ok(s) = p.PlaybackSession() {
                let _ = s.SetPosition(TimeSpan { Duration: (secs * 1e7) as i64 });
            }
        }
    }
    /// Where it is, in seconds, and whether it has stopped by itself.
    pub fn position(&self) -> Option<(f64, bool)> {
        let s = self.all.first()?.PlaybackSession().ok()?;
        Some((s.Position().ok()?.Duration as f64 / 1e7, s.PlaybackState().ok()? == MediaPlaybackState::Paused))
    }
    /// The newest picture, once.
    pub fn picture(&self) -> Option<Picture> {
        self.picture.lock().unwrap().take()
    }

    /// Lets go of the files. Waits for the sound to stop, so not for the
    /// window's own thread.
    pub fn close(self) {
        for p in &self.all {
            let _ = p.Close();
        }
    }
}
