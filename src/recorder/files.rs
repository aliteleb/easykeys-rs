//! Sound files through Windows' own encoders (Media Foundation): writing MP3,
//! M4A and FLAC, plain WAV, and reading any of them back to draw, cut and
//! measure.

use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::{GUID, HSTRING};

pub(super) type Res<T> = Result<T, String>;

pub(super) fn text(e: windows::core::Error) -> String {
    e.message()
}

/// Ready for Media Foundation on this thread.
pub fn start() {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    static ONCE: std::sync::Once = std::sync::Once::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        ONCE.call_once(|| {
            let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
        });
    }
}

/// What a file is: its ending, sample rate, channels and (for the ones that
/// lose detail) how many thousand bits a second.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Spec {
    pub ext: &'static str,
    pub rate: u32,
    pub ch: u16,
    pub kbps: u32,
}

pub enum Encoder {
    Wav { f: std::io::BufWriter<std::fs::File>, bytes: u64, saved: u64, spec: Spec },
    Mf { w: IMFSinkWriter, frames: u64, spec: Spec },
}

/// WAV's header holds its size, so it's kept up to date about this often
/// (bytes): a recording cut short still plays.
const WAV_STEP: u64 = 1 << 20;

fn wav_header(spec: &Spec, bytes: u64) -> Vec<u8> {
    let n = bytes.min(u32::MAX as u64 - 36) as u32;
    let block = spec.ch * 2;
    let mut h = Vec::with_capacity(44);
    h.extend(b"RIFF");
    h.extend((n + 36).to_le_bytes());
    h.extend(b"WAVEfmt ");
    h.extend(16u32.to_le_bytes());
    h.extend(1u16.to_le_bytes());
    h.extend(spec.ch.to_le_bytes());
    h.extend(spec.rate.to_le_bytes());
    h.extend((spec.rate * block as u32).to_le_bytes());
    h.extend(block.to_le_bytes());
    h.extend(16u16.to_le_bytes());
    h.extend(b"data");
    h.extend(n.to_le_bytes());
    h
}

pub(super) fn pcm_type(rate: u32, ch: u16) -> windows::core::Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, ch as u32)?;
        t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, ch as u32 * 2)?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * ch as u32 * 2)?;
        t.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        Ok(t)
    }
}

/// The encoder's own output type closest to `spec`.
pub(super) fn output_type(sub: &GUID, spec: &Spec) -> windows::core::Result<Option<IMFMediaType>> {
    let mut best: Option<(u32, IMFMediaType)> = None;
    unsafe {
        let all = MFTranscodeGetAudioOutputAvailableTypes(sub, MFT_ENUM_FLAG_ALL.0 as u32, None)?;
        for i in 0..all.GetElementCount()? {
            let Ok(t) = windows::core::Interface::cast::<IMFMediaType>(&all.GetElement(i)?) else { continue };
            let get = |k: &GUID| t.GetUINT32(k).unwrap_or(0);
            if get(&MF_MT_AUDIO_SAMPLES_PER_SECOND) != spec.rate || get(&MF_MT_AUDIO_NUM_CHANNELS) != spec.ch as u32 {
                continue;
            }
            // Raw AAC, as an .m4a holds it, not the kind for streaming.
            if get(&MF_MT_AAC_PAYLOAD_TYPE) != 0 {
                continue;
            }
            let bits = get(&MF_MT_AUDIO_BITS_PER_SAMPLE);
            if *sub == MFAudioFormat_FLAC && bits != 16 {
                continue;
            }
            let off = (get(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND) * 8).abs_diff(spec.kbps * 1000);
            if best.as_ref().is_none_or(|(b, _)| off < *b) {
                best = Some((off, t));
            }
        }
    }
    Ok(best.map(|(_, t)| t))
}

impl Encoder {
    pub fn new(path: &Path, spec: Spec) -> Res<Encoder> {
        if spec.ext == "wav" {
            let mut f = std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| e.to_string())?);
            f.write_all(&wav_header(&spec, 0)).map_err(|e| e.to_string())?;
            return Ok(Encoder::Wav { f, bytes: 0, saved: 0, spec });
        }
        start();
        let (sub, container) = match spec.ext {
            "mp3" => (MFAudioFormat_MP3, MFTranscodeContainerType_MP3),
            "m4a" => (MFAudioFormat_AAC, MFTranscodeContainerType_MPEG4),
            "flac" => (MFAudioFormat_FLAC, MFTranscodeContainerType_FLAC),
            other => return Err(format!("no encoder for .{other}")),
        };
        let make = || -> windows::core::Result<Option<IMFSinkWriter>> {
            unsafe {
                let Some(out) = output_type(&sub, &spec)? else { return Ok(None) };
                let mut attrs = None;
                MFCreateAttributes(&mut attrs, 2)?;
                let attrs = attrs.unwrap();
                attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &container)?;
                attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
                let w = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, &attrs)?;
                let i = w.AddStream(&out)?;
                w.SetInputMediaType(i, &pcm_type(spec.rate, spec.ch)?, None)?;
                w.BeginWriting()?;
                Ok(Some(w))
            }
        };
        match make() {
            Ok(Some(w)) => Ok(Encoder::Mf { w, frames: 0, spec }),
            Ok(None) => Err(format!("this Windows can't make .{} files", spec.ext)),
            Err(e) => Err(text(e)),
        }
    }

    /// Adds samples (channels side by side).
    pub fn write(&mut self, data: &[i16]) -> Res<()> {
        if data.is_empty() {
            return Ok(());
        }
        let raw = unsafe { std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2) };
        match self {
            Encoder::Wav { f, bytes, saved, spec } => {
                f.write_all(raw).map_err(|e| e.to_string())?;
                *bytes += raw.len() as u64;
                if *bytes - *saved >= WAV_STEP {
                    *saved = *bytes;
                    wav_sizes(f, spec, *bytes).map_err(|e| e.to_string())?;
                }
                Ok(())
            }
            Encoder::Mf { w, frames, spec } => {
                // A tenth of a second to half a second at a time.
                let step = spec.rate as usize / 2 * spec.ch as usize;
                for part in data.chunks(step) {
                    let n = (part.len() / spec.ch as usize) as u64;
                    sound_sample(w, 0, part, *frames, n, spec.rate).map_err(text)?;
                    *frames += n;
                }
                Ok(())
            }
        }
    }

    pub fn finish(self) -> Res<()> {
        match self {
            Encoder::Wav { mut f, bytes, spec, .. } => {
                wav_sizes(&mut f, &spec, bytes).map_err(|e| e.to_string())?;
                f.flush().map_err(|e| e.to_string())
            }
            Encoder::Mf { w, .. } => unsafe { w.Finalize().map_err(text) },
        }
    }
}

fn wav_sizes(f: &mut std::io::BufWriter<std::fs::File>, spec: &Spec, bytes: u64) -> std::io::Result<()> {
    f.seek(SeekFrom::Start(0))?;
    f.write_all(&wav_header(spec, bytes))?;
    f.seek(SeekFrom::End(0))?;
    Ok(())
}

/// A frame of sound as Media Foundation counts time (100 ns).
pub(super) fn ticks(frame: u64, rate: u32) -> i64 {
    (frame as u128 * 10_000_000 / rate as u128) as i64
}

pub(super) fn sound_sample(w: &IMFSinkWriter, stream: u32, data: &[i16], at: u64, n: u64, rate: u32) -> windows::core::Result<()> {
    unsafe {
        let len = data.len() as u32 * 2;
        let b = MFCreateMemoryBuffer(len)?;
        let mut p = std::ptr::null_mut();
        b.Lock(&mut p, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr() as *const u8, p, len as usize);
        b.Unlock()?;
        b.SetCurrentLength(len)?;
        let s = MFCreateSample()?;
        s.AddBuffer(&b)?;
        s.SetSampleTime(ticks(at, rate))?;
        s.SetSampleDuration(ticks(at + n, rate) - ticks(at, rate))?;
        w.WriteSample(stream, &s)
    }
}

// ---------------------------------------------------------------- reading

/// The sound in a sample, 16 bits each.
pub(super) fn samples_of(s: &IMFSample) -> windows::core::Result<Vec<i16>> {
    unsafe {
        let b = s.ConvertToContiguousBuffer()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0u32);
        b.Lock(&mut p, None, Some(&mut n))?;
        let v = std::slice::from_raw_parts(p as *const i16, n as usize / 2).to_vec();
        let _ = b.Unlock();
        Ok(v)
    }
}

/// Reads a sound file as 16-bit samples.
pub struct Decoder {
    r: IMFSourceReader,
    pub rate: u32,
    pub ch: u16,
    pub secs: f64,
    /// What the file itself says it uses, in thousand bits a second (0 unknown).
    pub kbps: u32,
}

const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

fn reader(path: &Path) -> windows::core::Result<IMFSourceReader> {
    start();
    unsafe { MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None) }
}

fn length(r: &IMFSourceReader) -> f64 {
    unsafe {
        let v = r.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION);
        v.ok().and_then(|v| windows::Win32::System::Com::StructuredStorage::PropVariantToUInt64(&v).ok()).unwrap_or(0) as f64 / 1e7
    }
}

/// How long a sound file is, in seconds.
pub fn duration(path: &Path) -> Option<f64> {
    let r = reader(path).ok()?;
    Some(length(&r)).filter(|s| *s > 0.0)
}

/// A video's size.
pub fn picture_size(path: &Path) -> Option<(u32, u32)> {
    let t = unsafe { reader(path).ok()?.GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0).ok()? };
    let v = unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE).ok()? };
    Some(((v >> 32) as u32, v as u32)).filter(|s| s.0 > 0 && s.1 > 0)
}

/// How many pictures a second a video has, on average.
pub fn picture_rate(path: &Path) -> Option<f64> {
    let t = unsafe { reader(path).ok()?.GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0).ok()? };
    let v = unsafe { t.GetUINT64(&MF_MT_FRAME_RATE).ok()? };
    Some((v >> 32) as f64 / (v as u32).max(1) as f64)
}

/// Whether a video has sound in it.
pub fn has_sound(path: &Path) -> bool {
    reader(path).is_ok_and(|r| unsafe { r.GetNativeMediaType(AUDIO, 0) }.is_ok())
}

impl Decoder {
    pub fn open(path: &Path) -> Res<Decoder> {
        Decoder::with(path, None)
    }

    /// Turned into this rate and number of channels, whatever the file has.
    pub fn open_as(path: &Path, rate: u32, ch: u16) -> Res<Decoder> {
        Decoder::with(path, Some((rate, ch)))
    }

    fn with(path: &Path, kind: Option<(u32, u16)>) -> Res<Decoder> {
        let go = || -> windows::core::Result<Decoder> {
            unsafe {
                let r = reader(path)?;
                let native = r.GetNativeMediaType(AUDIO, 0)?;
                let kbps = native.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND).unwrap_or(0) * 8 / 1000;
                let want = MFCreateMediaType()?;
                want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                want.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                want.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                match kind {
                    Some((rate, ch)) => r.SetCurrentMediaType(AUDIO, None, &pcm_type(rate, ch)?)?,
                    None => r.SetCurrentMediaType(AUDIO, None, &want)?,
                }
                let t = r.GetCurrentMediaType(AUDIO)?;
                let secs = length(&r);
                Ok(Decoder { rate: t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?, ch: t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? as u16, r, secs, kbps })
            }
        };
        go().map_err(text)
    }

    /// The next piece and the time it starts at, in seconds; `None` at the end.
    pub fn next(&mut self) -> Res<Option<(f64, Vec<i16>)>> {
        loop {
            let (mut flags, mut at, mut sample) = (0u32, 0i64, None);
            unsafe {
                self.r.ReadSample(AUDIO, 0, None, Some(&mut flags), Some(&mut at), Some(&mut sample)).map_err(text)?;
                if let Some(s) = sample {
                    return Ok(Some((at as f64 / 1e7, samples_of(&s).map_err(text)?)));
                }
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
        }
    }

    /// Jumps to about `secs`; the next piece may start a little earlier.
    fn seek(&mut self, secs: f64) {
        let v = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from((secs * 1e7) as i64);
        unsafe {
            let _ = self.r.SetCurrentPosition(&GUID::zeroed(), &v);
        }
    }
}

/// The loudest point in each of `n` equal parts of a file, 0..1.
pub fn peaks(path: &Path, n: usize, stop: &dyn Fn() -> bool) -> Res<Vec<f32>> {
    let mut d = Decoder::open(path)?;
    let total = (d.secs * d.rate as f64).max(1.0);
    let mut out = vec![0f32; n];
    let mut frame = 0u64;
    while let Some((_, v)) = d.next()? {
        if stop() {
            return Err(String::new());
        }
        for f in v.chunks(d.ch.max(1) as usize) {
            let i = ((frame as f64 / total * n as f64) as usize).min(n - 1);
            let top = f.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0) as f32 / 32768.0;
            out[i] = out[i].max(top);
            frame += 1;
        }
    }
    Ok(out)
}

/// Saves the part from `a` to `b` seconds of `from` as a new file of the same kind.
pub fn cut(from: &Path, to: &Path, a: f64, b: f64) -> Res<()> {
    let mut d = Decoder::open(from)?;
    let ext = match from.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "wav" => "wav",
        "m4a" => "m4a",
        "flac" => "flac",
        _ => "mp3",
    };
    let mut e = Encoder::new(to, Spec { ext, rate: d.rate, ch: d.ch, kbps: d.kbps })?;
    if a > 1.0 {
        d.seek(a - 0.5);
    }
    let (rate, ch) = (d.rate as f64, d.ch as usize);
    let frame = |t: f64| (t * rate).round() as i64;
    let mut go = || -> Res<()> {
        while let Some((at, v)) = d.next()? {
            let first = frame(at);
            let n = (v.len() / ch) as i64;
            if first >= frame(b) {
                break;
            }
            let lo = (frame(a) - first).clamp(0, n) as usize;
            let hi = (frame(b) - first).clamp(0, n) as usize;
            if lo < hi {
                e.write(&v[lo * ch..hi * ch])?;
            }
        }
        Ok(())
    };
    let r = go();
    let done = r.and(e.finish());
    if done.is_err() {
        let _ = std::fs::remove_file(to);
    }
    done
}
