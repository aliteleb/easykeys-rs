//! The screen as a light H.264 stream: Windows hands over each new picture on
//! the graphics card, which makes it smaller and packs it there too, so the
//! processor has next to nothing to do. The packed pictures go on the same
//! timeline as the sound, to a file or to the last minutes in memory.
//!
//! A picture that didn't change isn't packed again (once a second it is, to
//! keep time), so a still screen takes almost no space.

use super::capture::{Clock, RATE};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};
use windows::Foundation::TimeSpan;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureAccess, GraphicsCaptureAccessKind, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::Interface;

type Res<T> = windows::core::Result<T>;

/// How the screen is recorded.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Quality {
    /// The most lines a picture has (0: as many as the screen).
    pub lines: u32,
    pub fps: u32,
    /// Index in `KBPS`.
    pub level: usize,
    pub pointer: bool,
}

pub const LINES: [u32; 3] = [720, 1080, 0];
pub const FPS: [u32; 4] = [10, 15, 30, 60];
/// For 1080 lines at 30 pictures a second, the most each level uses.
const KBPS: [f32; 3] = [1100.0, 2500.0, 8000.0];

impl Quality {
    /// The size for a screen of `w` × `h`: never made larger, and even.
    pub fn size(&self, w: u32, h: u32) -> (u32, u32) {
        // An upright screen: its short side is what counts.
        let short = w.min(h).max(2);
        let k = if self.lines == 0 || self.lines >= short { 1.0 } else { self.lines as f64 / short as f64 };
        let even = |v: u32| ((v as f64 * k / 2.0).round() as u32 * 2).max(64);
        (even(w), even(h))
    }

    /// The most it uses for pictures of this size, in thousand bits a second.
    pub fn kbps(&self, w: u32, h: u32) -> u32 {
        let area = (w * h) as f32 / (1920.0 * 1080.0);
        // Twice the pictures isn't twice the change.
        (KBPS[self.level.min(2)] * area.powf(0.8) * (self.fps as f32 / 30.0).powf(0.6)) as u32
    }
}

/// What the packed pictures are.
#[derive(Debug, PartialEq)]
pub struct Kind {
    pub w: u32,
    pub h: u32,
    pub fps: u32,
    pub kbps: u32,
    /// What a player needs before the first picture (SPS and PPS).
    pub header: Vec<u8>,
}

/// A packed picture.
#[derive(Clone)]
pub struct Packet {
    /// When it was on the screen, as a frame of the sound's timeline.
    pub at: u64,
    /// Whole by itself: a recording can only start at one of these.
    pub key: bool,
    pub data: Arc<[u8]>,
    pub kind: Arc<Kind>,
}

pub enum Out {
    Picture(Packet),
    /// It can't be recorded.
    Failed(String),
}

/// The screen being captured, until dropped.
pub struct Screen {
    pub quality: Quality,
    pub monitor: isize,
    stop: Arc<AtomicBool>,
    key: Arc<AtomicBool>,
    pace: Arc<AtomicU32>,
}

/// Captures going on (for the log: one that nobody takes pictures from fills
/// the memory).
static RUNNING: AtomicU32 = AtomicU32::new(0);

pub fn running() -> u32 {
    RUNNING.load(Relaxed)
}

struct Counted;

impl Counted {
    fn new() -> Counted {
        RUNNING.fetch_add(1, Relaxed);
        Counted
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Relaxed);
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

/// The screen the pointer is on.
pub fn under_pointer() -> isize {
    let mut p = POINT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p);
        MonitorFromPoint(p, MONITOR_DEFAULTTOPRIMARY).0 as isize
    }
}

/// The main screen.
pub fn main_screen() -> isize {
    unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY).0 as isize }
}

/// Its size, in pixels.
pub fn size_of_screen(m: isize) -> (u32, u32) {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(HMONITOR(m as _), &mut i);
    }
    ((i.rcMonitor.right - i.rcMonitor.left).max(0) as u32, (i.rcMonitor.bottom - i.rcMonitor.top).max(0) as u32)
}

impl Screen {
    pub fn start(quality: Quality, monitor: isize, clock: Clock, tx: Sender<Out>) -> Screen {
        let s = Screen { quality, monitor, stop: Arc::new(AtomicBool::new(false)), key: Arc::new(AtomicBool::new(false)), pace: Arc::new(AtomicU32::new(quality.fps)) };
        let (stop, key, pace) = (s.stop.clone(), s.key.clone(), s.pace.clone());
        let _ = std::thread::Builder::new().name("screen recorder".into()).spawn(move || {
            let _counted = Counted::new();
            super::files::start();
            let mut tries = 0;
            let mut any = false;
            while !stop.load(Relaxed) {
                let began = Instant::now();
                let Err(e) = capture(quality, HMONITOR(monitor as _), clock, &tx, &stop, &key, &pace, &mut any) else { return };
                // The graphics driver started again, or a screen was unplugged:
                // carry on, unless it never works.
                tries = if began.elapsed() > Duration::from_secs(20) { 0 } else { tries + 1 };
                if tries >= if any { 20 } else { 2 } {
                    let _ = tx.send(Out::Failed(e.message()));
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
        s
    }

    /// The next picture is whole by itself, so a recording can start there.
    pub fn whole_picture(&self) {
        self.key.store(true, Relaxed);
    }

    /// Fewer pictures for a while, or as many as `quality` says: at once, in
    /// the same video. Packing takes the same work for every picture, moving
    /// much or little, so this is what the graphics card's work follows.
    pub fn pace(&self, fps: u32) {
        self.pace.store(fps.clamp(1, self.quality.fps), Relaxed);
    }
}

// ---------------------------------------------------------------- the graphics card

struct Gpu {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    video: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
    manager: IMFDXGIDeviceManager,
    luid: Option<windows::Win32::Foundation::LUID>,
}

/// The card this screen is plugged into.
fn adapter_of(m: HMONITOR) -> Option<IDXGIAdapter1> {
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        (0..).map_while(|i| f.EnumAdapters1(i).ok()).find(|a| (0..).map_while(|k| a.EnumOutputs(k).ok()).any(|o| o.GetDesc().is_ok_and(|d| d.Monitor == m)))
    }
}

impl Gpu {
    fn new(m: HMONITOR) -> Res<Gpu> {
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        let adapter = adapter_of(m);
        let luid = adapter.as_ref().and_then(|a| unsafe { a.GetDesc1() }.ok()).map(|d| d.AdapterLuid);
        let make = |a: Option<&IDXGIAdapter1>, kind| -> Res<(ID3D11Device, ID3D11DeviceContext)> {
            let (mut dev, mut ctx) = (None, None);
            unsafe { D3D11CreateDevice(a.map(|a| a.cast::<IDXGIAdapter>()).transpose()?.as_ref(), kind, Default::default(), flags, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))? };
            Ok((dev.unwrap(), ctx.unwrap()))
        };
        let (dev, ctx) = match &adapter {
            Some(a) => make(Some(a), D3D_DRIVER_TYPE_UNKNOWN).or_else(|_| make(None, D3D_DRIVER_TYPE_HARDWARE)),
            None => make(None, D3D_DRIVER_TYPE_HARDWARE),
        }
        .or_else(|_| make(None, D3D_DRIVER_TYPE_WARP))?;
        unsafe {
            let _ = dev.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.unwrap();
            manager.ResetDevice(&dev, token)?;
            Ok(Gpu { video: dev.cast()?, vctx: ctx.cast()?, dev, ctx, manager, luid })
        }
    }

    fn texture(&self, w: u32, h: u32, format: DXGI_FORMAT, usage: D3D11_USAGE, bind: u32, cpu: u32) -> Res<ID3D11Texture2D> {
        let d = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage,
            BindFlags: bind,
            CPUAccessFlags: cpu,
            MiscFlags: 0,
        };
        let mut t = None;
        unsafe { self.dev.CreateTexture2D(&d, None, Some(&mut t))? };
        Ok(t.unwrap())
    }
}

/// Makes a picture smaller and turns its colors into the kind video uses,
/// both on the graphics card.
struct Shrink {
    list: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
}

impl Shrink {
    fn new(g: &Gpu, from: (u32, u32), to: (u32, u32), fps: u32) -> Res<Shrink> {
        let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
        let d = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: from.0,
            InputHeight: from.1,
            OutputFrameRate: rate,
            OutputWidth: to.0,
            OutputHeight: to.1,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        unsafe {
            let list = g.video.CreateVideoProcessorEnumerator(&d)?;
            let vp = g.video.CreateVideoProcessor(&list, 0)?;
            g.vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            // No "improvements" by the driver: the colors as they are.
            g.vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            // From the screen's full-range RGB to BT.709, 16 to 235.
            // Bits: usage 0, RGB range 1, matrix 2, xvYCC 3, nominal range 4-5.
            g.vctx.VideoProcessorSetStreamColorSpace(&vp, 0, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 2 << 4 });
            g.vctx.VideoProcessorSetOutputColorSpace(&vp, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 1 << 2 | 1 << 4 });
            // The same shape inside the video, black around it (it only differs
            // when the screen's own shape changes while recording).
            let k = (to.0 as f64 / from.0 as f64).min(to.1 as f64 / from.1 as f64);
            let (w, h) = ((from.0 as f64 * k).round() as i32, (from.1 as f64 * k).round() as i32);
            let (x, y) = ((to.0 as i32 - w) / 2, (to.1 as i32 - h) / 2);
            g.vctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&RECT { left: x, top: y, right: x + w, bottom: y + h }));
            Ok(Shrink { list, vp })
        }
    }

    fn run(&self, g: &Gpu, from: &ID3D11Texture2D, to: &ID3D11Texture2D, slice: u32) -> Res<()> {
        unsafe {
            let d = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { FourCC: 0, ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } } };
            let mut input = None;
            g.video.CreateVideoProcessorInputView(from, &self.list, &d, Some(&mut input))?;
            let d = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: if slice == 0 { D3D11_VPOV_DIMENSION_TEXTURE2D } else { D3D11_VPOV_DIMENSION_TEXTURE2DARRAY },
                Anonymous: if slice == 0 {
                    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } }
                } else {
                    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2DArray: D3D11_TEX2D_ARRAY_VPOV { MipSlice: 0, FirstArraySlice: slice, ArraySize: 1 } }
                },
            };
            let mut output = None;
            g.video.CreateVideoProcessorOutputView(to, &self.list, &d, Some(&mut output))?;
            let mut s = D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: std::mem::ManuallyDrop::new(input), ..Default::default() };
            let r = g.vctx.VideoProcessorBlt(&self.vp, output.as_ref().unwrap(), 0, std::slice::from_ref(&s));
            std::mem::ManuallyDrop::drop(&mut s.pInputSurface);
            r
        }
    }
}

// ---------------------------------------------------------------- packing

/// Windows' H.264 encoder: the graphics card's own, or the one that runs on
/// the processor where there's none.
struct Packer {
    mft: IMFTransform,
    api: Option<ICodecAPI>,
    /// The graphics card's: it says when it wants a picture and has one ready.
    events: Option<IMFMediaEventGenerator>,
    wants: u32,
    ready: u32,
    makes_samples: bool,
    out_size: u32,
    header: Vec<u8>,
}

fn pair(a: u32, b: u32) -> u64 {
    (a as u64) << 32 | b as u64
}

pub fn picture_type(sub: &windows::core::GUID, w: u32, h: u32, fps: u32) -> Res<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, sub)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pair(w, h))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pair(fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(t)
    }
}

/// The media type of the packed pictures, for the encoder and for the file.
pub fn packed_type(k: &Kind) -> Res<IMFMediaType> {
    let t = picture_type(&MFVideoFormat_H264, k.w, k.h, k.fps)?;
    unsafe {
        t.SetUINT32(&MF_MT_AVG_BITRATE, k.kbps * 1000)?;
        t.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
        if !k.header.is_empty() {
            t.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &k.header)?;
        }
    }
    Ok(t)
}

/// The encoders this PC has, the graphics card's (`hard`) or the processor's.
fn encoders(luid: Option<windows::Win32::Foundation::LUID>, hard: bool) -> Vec<IMFActivate> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
    let flags = if hard { MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER } else { MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER };
    let (mut list, mut n) = (std::ptr::null_mut(), 0);
    unsafe {
        let mut attrs = None;
        if hard && let Some(l) = luid {
            let _ = MFCreateAttributes(&mut attrs, 1);
            if let Some(a) = &attrs {
                let b = std::slice::from_raw_parts(&l as *const _ as *const u8, size_of_val(&l));
                let _ = a.SetBlob(&MFT_ENUM_ADAPTER_LUID, b);
            }
        }
        if MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&input), Some(&output), attrs.as_ref(), &mut list, &mut n).is_err() || list.is_null() {
            return Vec::new();
        }
        let v = std::slice::from_raw_parts_mut(list, n as usize).iter_mut().filter_map(|a| a.take()).collect();
        CoTaskMemFree(Some(list as _));
        v
    }
}

/// How the encoder spends its share, before it starts.
fn settle(api: &ICodecAPI, k: &Kind) {
    let set = |key: &windows::core::GUID, v: VARIANT| unsafe { api.SetValue(key, &v) }.is_ok();
    // A quiet screen uses less than its share, a busy one more for a moment.
    if !set(&CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32)) {
        set(&CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_UnconstrainedVBR.0 as u32));
    }
    set(&CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(k.kbps * 1000));
    set(&CODECAPI_AVEncCommonMaxBitRate, VARIANT::from(k.kbps * 2500));
    // Pictures leave in the order they come in.
    set(&CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
    set(&CODECAPI_AVLowLatencyMode, VARIANT::from(true));
    // Whole pictures are asked for by time (`KEY_EVERY`), not by count.
    set(&CODECAPI_AVEncMPVGOPSize, VARIANT::from(k.fps * 20));
}

impl Packer {
    fn open(g: &Gpu, k: &Kind, hard: bool) -> Res<Packer> {
        let mut last = windows::core::Error::from(MF_E_TOPO_CODEC_NOT_FOUND);
        for a in encoders(g.luid, hard) {
            match unsafe { a.ActivateObject::<IMFTransform>() }.and_then(|m| Packer::with(m, g, k, hard)) {
                Ok(p) => return Ok(p),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn with(mft: IMFTransform, g: &Gpu, k: &Kind, hard: bool) -> Res<Packer> {
        unsafe {
            let attrs = mft.GetAttributes().ok();
            let is_async = attrs.as_ref().is_some_and(|a| a.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0);
            if is_async {
                attrs.as_ref().unwrap().SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            }
            if hard {
                mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, g.manager.as_raw() as usize)?;
            }
            let api = mft.cast::<ICodecAPI>().ok();
            if let Some(a) = &api {
                settle(a, k);
            }
            mft.SetOutputType(0, &packed_type(k)?, 0)?;
            mft.SetInputType(0, &picture_type(&MFVideoFormat_NV12, k.w, k.h, k.fps)?, 0)?;
            let info = mft.GetOutputStreamInfo(0)?;
            let makes = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
            let events = if is_async { Some(mft.cast::<IMFMediaEventGenerator>()?) } else { None };
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Packer { mft, api, events, wants: 0, ready: 0, makes_samples: info.dwFlags & makes != 0, out_size: info.cbSize.max(1 << 20), header: Vec::new() })
        }
    }

    fn listen(&mut self) -> Res<()> {
        let Some(ev) = &self.events else { return Ok(()) };
        loop {
            match unsafe { ev.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(e) => {
                    let t = unsafe { e.GetType()? } as i32;
                    if t == METransformNeedInput.0 {
                        self.wants += 1;
                    } else if t == METransformHaveOutput.0 {
                        self.ready += 1;
                    } else if t == MEError.0 {
                        unsafe { e.GetStatus()?.ok()? };
                    }
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(e),
            }
        }
    }

    /// Whether it takes a picture now.
    fn free(&self) -> bool {
        self.events.is_none() || self.wants > 0
    }

    fn put(&mut self, s: &IMFSample, whole: bool) -> Res<()> {
        unsafe {
            if whole && let Some(a) = &self.api {
                let _ = a.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
            }
            self.mft.ProcessInput(0, s, 0)?;
        }
        self.wants = self.wants.saturating_sub(1);
        Ok(())
    }

    /// The packed pictures that are ready: time (100 ns), whole or not, bytes.
    fn take(&mut self) -> Res<Vec<(i64, bool, Vec<u8>)>> {
        self.listen()?;
        let mut all = Vec::new();
        while self.events.is_none() || self.ready > 0 {
            let mine = if self.makes_samples {
                None
            } else {
                unsafe {
                    let s = MFCreateSample()?;
                    s.AddBuffer(&MFCreateMemoryBuffer(self.out_size)?)?;
                    Some(s)
                }
            };
            let mut o = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: std::mem::ManuallyDrop::new(mine), dwStatus: 0, pEvents: Default::default() }];
            let mut status = 0;
            let r = unsafe { self.mft.ProcessOutput(0, &mut o, &mut status) };
            let [mut o] = o;
            let s = unsafe {
                std::mem::ManuallyDrop::drop(&mut o.pEvents);
                std::mem::ManuallyDrop::take(&mut o.pSample)
            };
            match r {
                Ok(()) => {
                    self.ready = self.ready.saturating_sub(1);
                    let Some(s) = s else { continue };
                    let data = bytes_of(&s)?;
                    if self.header.is_empty() {
                        self.header = unsafe { blob(&self.mft) }.unwrap_or_else(|| header_in(&data));
                    }
                    let key = has(&data, 5) || unsafe { s.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0;
                    all.push((unsafe { s.GetSampleTime() }.unwrap_or(0), key, data));
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    self.ready = 0;
                    break;
                }
                // It settled its own output type: take it and go on.
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => unsafe {
                    self.ready = self.ready.saturating_sub(1);
                    let t = self.mft.GetOutputAvailableType(0, 0)?;
                    self.mft.SetOutputType(0, &t, 0)?;
                },
                Err(e) => return Err(e),
            }
        }
        Ok(all)
    }
}

fn bytes_of(s: &IMFSample) -> Res<Vec<u8>> {
    unsafe {
        let b = s.ConvertToContiguousBuffer()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0u32);
        b.Lock(&mut p, None, Some(&mut n))?;
        let v = std::slice::from_raw_parts(p, n as usize).to_vec();
        let _ = b.Unlock();
        Ok(v)
    }
}

unsafe fn blob(mft: &IMFTransform) -> Option<Vec<u8>> {
    unsafe {
        let t = mft.GetOutputCurrentType(0).ok()?;
        let n = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).ok()?;
        let mut v = vec![0; n as usize];
        t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut v, None).ok()?;
        (!v.is_empty()).then_some(v)
    }
}

/// Where each part (NAL) of a packed picture starts, after its 00 00 01, and
/// where the next one's mark begins.
fn parts(d: &[u8]) -> Vec<(usize, usize)> {
    let marks: Vec<usize> = (0..d.len().saturating_sub(3)).filter(|i| d[*i] == 0 && d[*i + 1] == 0 && d[*i + 2] == 1).collect();
    marks.iter().enumerate().map(|(k, m)| (m + 3, marks.get(k + 1).copied().unwrap_or(d.len()))).collect()
}

fn has(d: &[u8], kind: u8) -> bool {
    // Only the start is looked at: what comes before the picture itself is short.
    parts(&d[..d.len().min(4096)]).iter().any(|(a, _)| d[*a] & 31 == kind)
}

/// The SPS and PPS inside a whole picture.
fn header_in(d: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    for (a, b) in parts(d) {
        if matches!(d[a] & 31, 7 | 8) {
            let end = d[a..b].iter().rposition(|x| *x != 0).map_or(b, |i| a + i + 1);
            v.extend([0, 0, 0, 1]);
            v.extend(&d[a..end]);
        }
    }
    v
}

// ---------------------------------------------------------------- the thread

/// A whole picture at least this often: where a saved part can begin.
pub const KEY_EVERY: Duration = Duration::from_secs(4);
/// A still screen's picture is sent again this often.
const STILL: Duration = Duration::from_millis(1000);

fn item_for(m: HMONITOR) -> Res<GraphicsCaptureItem> {
    unsafe { windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?.CreateForMonitor(m) }
}

/// Closes the capture whatever way it ends.
struct Session(GraphicsCaptureSession, Direct3D11CaptureFramePool);
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.0.Close();
        let _ = self.1.Close();
    }
}

/// Pictures for the graphics card's encoder.
fn pictures(g: &Gpu, k: &Kind) -> Res<IMFVideoSampleAllocatorEx> {
    unsafe {
        let mut p: Option<IMFVideoSampleAllocatorEx> = None;
        MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut p as *mut _ as *mut _)?;
        let p = p.unwrap();
        p.SetDirectXManager(&g.manager)?;
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        attrs.SetUINT32(&MF_SA_D3D11_BINDFLAGS, D3D11_BIND_RENDER_TARGET.0 as u32)?;
        p.InitializeSampleAllocatorEx(4, 12, &attrs, &picture_type(&MFVideoFormat_NV12, k.w, k.h, k.fps)?)?;
        Ok(p)
    }
}

/// Captures until `stop`; `any` is set once a picture came out.
fn capture(q: Quality, monitor: HMONITOR, clock: Clock, tx: &Sender<Out>, stop: &AtomicBool, key: &AtomicBool, pace: &AtomicU32, any: &mut bool) -> Res<()> {
    // The one asked for may be unplugged by now.
    let (monitor, item) = match item_for(monitor) {
        Ok(i) => (monitor, i),
        Err(_) => {
            let m = HMONITOR(main_screen() as _);
            (m, item_for(m)?)
        }
    };
    let g = Gpu::new(monitor)?;
    let dev: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&g.dev.cast::<IDXGIDevice>()?)? }.cast()?;
    let mut size = item.Size()?;
    let (w, h) = q.size(size.Width as u32, size.Height as u32);
    let mut kind = Kind { w, h, fps: q.fps, kbps: q.kbps(w, h), header: Vec::new() };
    // (INPUTFORGE_SOFT_VIDEO: development, as on a PC whose card can't pack.)
    let mut hard = std::env::var_os("INPUTFORGE_SOFT_VIDEO").is_none();
    let mut packer = match if hard { Packer::open(&g, &kind, true).ok() } else { None } {
        Some(p) => p,
        None => {
            hard = false;
            Packer::open(&g, &kind, false)?
        }
    };
    let mut said: Option<Arc<Kind>> = None;

    // Pictures for the encoder, used again and again.
    let pool = if hard { Some(pictures(&g, &kind)?) } else { None };
    // For the processor's encoder: a picture to draw on, and one it can read.
    let soft = if hard {
        None
    } else {
        Some((
            g.texture(w, h, DXGI_FORMAT_NV12, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0 as u32, 0)?,
            g.texture(w, h, DXGI_FORMAT_NV12, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32)?,
        ))
    };

    let format = DirectXPixelFormat::B8G8R8A8UIntNormalized;
    let frames = Direct3D11CaptureFramePool::CreateFreeThreaded(&dev, format, 2, size)?;
    let session = Session(frames.CreateCaptureSession(&item)?, frames.clone());
    let _ = session.0.SetIsCursorCaptureEnabled(q.pointer);
    // No yellow frame around the screen (Windows 11 lets go of it).
    if let Ok(ask) = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless) {
        let _ = ask.join();
    }
    let _ = session.0.SetIsBorderRequired(false);
    let mut fps = pace.load(Relaxed);
    let mut step = Duration::from_secs(1) / fps;
    // A fast screen isn't copied more often than it's used.
    let no_faster = |step: Duration| session.0.SetMinUpdateInterval(TimeSpan { Duration: (step.as_nanos() / 100) as i64 * 9 / 10 });
    let _ = no_faster(step);
    session.0.StartCapture()?;

    let screen_copy = |s: SizeInt32| g.texture(s.Width as u32, s.Height as u32, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_USAGE_DEFAULT, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32, 0);
    let mut last = screen_copy(size)?;
    let mut shrink = Shrink::new(&g, (size.Width as u32, size.Height as u32), (w, h), q.fps)?;
    let (mut have, mut fresh) = (false, false);
    let mut packed_at = Instant::now() - STILL;
    let mut whole_at: Option<Instant> = None;
    let mut next = Instant::now();
    while !stop.load(Relaxed) {
        let want = pace.load(Relaxed);
        if want != fps {
            fps = want;
            step = Duration::from_secs(1) / fps;
            let _ = no_faster(step);
        }
        // What's on the screen now.
        while let Ok(f) = frames.TryGetNextFrame() {
            let now = f.ContentSize()?;
            if now != size && now.Width > 0 && now.Height > 0 {
                // Another resolution: the video keeps its size.
                size = now;
                frames.Recreate(&dev, format, 2, size)?;
                last = screen_copy(size)?;
                shrink = Shrink::new(&g, (size.Width as u32, size.Height as u32), (w, h), q.fps)?;
                have = false;
                break;
            }
            let t: ID3D11Texture2D = unsafe { f.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()? };
            unsafe { g.ctx.CopyResource(&last, &t) };
            let _ = f.Close();
            (have, fresh) = (true, true);
        }
        packer.listen()?;
        let whole = key.load(Relaxed) || whole_at.is_none_or(|t| t.elapsed() >= KEY_EVERY);
        // (A whole picture waits for the next change or the next second.)
        if have && (fresh || key.load(Relaxed) || packed_at.elapsed() >= STILL) && packer.free() {
            let at = clock.now();
            let sample = match (&pool, &soft) {
                (Some(p), _) => match unsafe { p.AllocateSample() } {
                    Ok(s) => {
                        let b: IMFDXGIBuffer = unsafe { s.GetBufferByIndex(0)?.cast()? };
                        let mut t: Option<ID3D11Texture2D> = None;
                        unsafe { b.GetResource(&ID3D11Texture2D::IID, &mut t as *mut _ as *mut _)? };
                        shrink.run(&g, &last, t.as_ref().unwrap(), unsafe { b.GetSubresourceIndex()? })?;
                        Some(s)
                    }
                    // Every one is still being packed: this picture is skipped.
                    Err(e) if e.code() == MF_E_SAMPLEALLOCATOR_EMPTY => None,
                    Err(e) => return Err(e),
                },
                (None, Some((draw, read))) => {
                    shrink.run(&g, &last, draw, 0)?;
                    unsafe { g.ctx.CopyResource(read, draw) };
                    Some(read_back(&g, read, w, h)?)
                }
                _ => None,
            };
            if let Some(s) = sample {
                unsafe {
                    s.SetSampleTime((at as u128 * 10_000_000 / RATE as u128) as i64)?;
                    s.SetSampleDuration((step.as_nanos() / 100) as i64)?;
                }
                packer.put(&s, whole)?;
                fresh = false;
                packed_at = Instant::now();
                if whole {
                    key.store(false, Relaxed);
                    whole_at = Some(packed_at);
                }
            }
        }
        // It's done a few thousandths of a second later: collected before the
        // next picture, so nothing waits long.
        next += step;
        let now = Instant::now();
        if next < now {
            next = now;
        }
        for wait in [(next - now) / 2, next - now - (next - now) / 2] {
            std::thread::sleep(wait);
            for (t, key, data) in packer.take()? {
                let k = match &said {
                    Some(k) => k.clone(),
                    None => {
                        kind.header = std::mem::take(&mut packer.header);
                        let k = Arc::new(Kind { header: std::mem::take(&mut kind.header), ..kind });
                        said = Some(k.clone());
                        k
                    }
                };
                *any = true;
                let at = (t as u128 * RATE as u128).div_ceil(10_000_000) as u64;
                if tx.send(Out::Picture(Packet { at, key, data: data.into(), kind: k })).is_err() {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

/// The picture out of the graphics card, for the processor's encoder.
fn read_back(g: &Gpu, t: &ID3D11Texture2D, w: u32, h: u32) -> Res<IMFSample> {
    unsafe {
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        g.ctx.Map(t, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        let len = w * h * 3 / 2;
        let make = || -> Res<IMFSample> {
            let b = MFCreateMemoryBuffer(len)?;
            let mut p = std::ptr::null_mut();
            b.Lock(&mut p, None, None)?;
            // The brightness rows, then the color ones right below them.
            for y in 0..(h + h / 2) as usize {
                std::ptr::copy_nonoverlapping((m.pData as *const u8).add(y * m.RowPitch as usize), p.add(y * w as usize), w as usize);
            }
            b.Unlock()?;
            b.SetCurrentLength(len)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&b)?;
            Ok(s)
        };
        let r = make();
        g.ctx.Unmap(t, 0);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_even_and_never_larger() {
        let q = |lines| Quality { lines, fps: 30, level: 1, pointer: true };
        assert_eq!(q(720).size(1920, 1080), (1280, 720));
        assert_eq!(q(1080).size(1920, 1080), (1920, 1080));
        assert_eq!(q(1080).size(1366, 768), (1366, 768));
        assert_eq!(q(1080).size(3440, 1440), (2580, 1080));
        assert_eq!(q(0).size(2561, 1441), (2562, 1442));
        // Upright.
        assert_eq!(q(720).size(1080, 1920), (720, 1280));
    }

    #[test]
    fn finds_the_header_in_a_picture() {
        let d = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65, 9, 9];
        assert_eq!(header_in(&d), [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3]);
        assert!(has(&d, 5) && !has(&d[..13], 5));
    }

    /// Private memory of this process, in MB.
    fn taken() -> f64 {
        crate::monitor::own_memory().0 as f64 / 1_048_576.0
    }

    /// The last minutes stop while nobody is at the PC and start again after:
    /// many times a day, so nothing of it may stay in memory. (Uses the
    /// graphics card; no screen is captured.)
    #[test]
    #[ignore]
    fn the_encoder_leaves_nothing_behind() {
        unsafe {
            use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
        }
        let k = Kind { w: 1920, h: 1080, fps: 60, kbps: 3789, header: Vec::new() };
        let mut seen = Vec::new();
        for n in 0..16 {
            {
                let g = Gpu::new(HMONITOR(main_screen() as _)).unwrap();
                let mut p = Packer::open(&g, &k, true).unwrap();
                let _ = p.listen();
                std::thread::sleep(Duration::from_millis(250));
            }
            std::thread::sleep(Duration::from_millis(250));
            seen.push(taken());
            if n % 4 == 3 {
                println!("{:2} times: {:.0} MB", n + 1, taken());
            }
        }
        let each = (seen[15] - seen[5]) / 10.0;
        println!("{each:.1} MB each time");
        assert!(each < 1.0, "{each:.1} MB stay each time");
    }

    /// An hour of a game is 216,000 pictures. (Made-up pictures, packed as fast
    /// as the graphics card can.)
    #[test]
    #[ignore]
    fn packing_leaves_nothing_behind() {
        unsafe {
            use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
        }
        let k = Kind { w: 1920, h: 1080, fps: 60, kbps: 3789, header: Vec::new() };
        let g = Gpu::new(HMONITOR(main_screen() as _)).unwrap();
        let mut p = Packer::open(&g, &k, true).unwrap();
        let pool = pictures(&g, &k).unwrap();
        let from = g.texture(1920, 1080, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_USAGE_DEFAULT, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32, 0).unwrap();
        let shrink = Shrink::new(&g, (1920, 1080), (1920, 1080), 60).unwrap();
        let mut n = 0;
        let mut one = || {
            loop {
                p.take().unwrap();
                if p.free() && let Ok(s) = unsafe { pool.AllocateSample() } {
                    let b: IMFDXGIBuffer = unsafe { s.GetBufferByIndex(0).unwrap().cast().unwrap() };
                    let mut t: Option<ID3D11Texture2D> = None;
                    unsafe { b.GetResource(&ID3D11Texture2D::IID, &mut t as *mut _ as *mut _).unwrap() };
                    shrink.run(&g, &from, t.as_ref().unwrap(), unsafe { b.GetSubresourceIndex().unwrap() }).unwrap();
                    unsafe {
                        s.SetSampleTime(n as i64 * 166_667).unwrap();
                        s.SetSampleDuration(166_667).unwrap();
                    }
                    p.put(&s, n % 240 == 0).unwrap();
                    n += 1;
                    return;
                }
                std::thread::sleep(Duration::from_micros(300));
            }
        };
        let each = crate::ram::tests::stays("a picture of the video", 2400, &mut one);
        assert!(each < 20.0, "{each} bytes");
    }

    /// One long capture, its pictures thrown away at once: what each part of
    /// Windows' work leaves in memory while it goes on.
    #[test]
    #[ignore = "captures the screen for most of a minute, in memory"]
    fn a_long_capture_stays_small() {
        let clock = Clock::new();
        let q = Quality { lines: 1080, fps: 60, level: 1, pointer: true };
        let (tx, rx) = std::sync::mpsc::channel();
        let s = Screen::start(q, main_screen(), clock, tx);
        let used = || crate::ram::heaps().0 as f64 / 1_048_576.0;
        let (mut first, mut bytes, mut got, mut grew) = (0.0, 0, 0, 0.0);
        let began = Instant::now();
        for n in 0..6 {
            while began.elapsed() < Duration::from_secs(5 + n * 9) {
                // A whole picture each time: as much as a game gives.
                s.whole_picture();
                while let Ok(o) = rx.try_recv() {
                    if let Out::Picture(p) = o {
                        (got, bytes) = (got + 1, bytes + p.data.len());
                    }
                }
                std::thread::sleep(Duration::from_millis(16));
            }
            if n == 0 {
                (first, got, bytes) = (used(), 0, 0);
            }
            grew = used() - first;
            println!("{:2} s: {grew:+.1} MB in memory; {got} pictures, {:.1} MB", n * 9, bytes as f64 / 1_048_576.0);
        }
        drop(s);
        assert!(grew < 4.0, "{grew:.1} MB stay");
    }

    /// The same with the screen captured (in memory only) for a moment.
    #[test]
    #[ignore]
    fn the_capture_leaves_nothing_behind() {
        let clock = Clock::new();
        let q = Quality { lines: 1080, fps: 60, level: 1, pointer: true };
        let mut seen = Vec::new();
        for n in 0..16 {
            let (tx, rx) = std::sync::mpsc::channel();
            let s = Screen::start(q, main_screen(), clock, tx);
            std::thread::sleep(Duration::from_millis(1400));
            drop(s);
            let (mut got, mut bytes) = (0, 0);
            while let Ok(o) = rx.recv_timeout(Duration::from_millis(900)) {
                match o {
                    Out::Picture(p) => (got, bytes) = (got + 1, bytes + p.data.len()),
                    Out::Failed(e) => panic!("{e}"),
                }
            }
            seen.push(taken());
            if n % 4 == 3 {
                println!("{:2} times: {:.0} MB ({got} pictures, {} KB)", n + 1, taken(), bytes / 1024);
            }
        }
        let each = (seen[15] - seen[5]) / 10.0;
        println!("{each:.1} MB each time");
        assert!(each < 1.0, "{each:.1} MB stay each time");
    }
}
