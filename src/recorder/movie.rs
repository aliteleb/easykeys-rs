//! An .mp4 of the screen: the pictures as they were packed (nothing is packed
//! twice), with or without the sound beside them.

use super::capture::RATE;
use super::files::{self, Res, Spec, output_type, pcm_type, sound_sample, start, text, ticks};
use super::screen::{Kind, Packet, packed_type, picture_type};
use std::path::Path;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::{GUID, HSTRING};

pub struct Movie {
    w: IMFSinkWriter,
    pictures: u32,
    sound: Option<u32>,
    /// The last picture waits here until the next one says how long it showed.
    held: Option<(u64, Packet)>,
    frames: u64,
}

impl Movie {
    /// `sound`: how the sound goes inside, in thousand bits a second.
    pub fn new(path: &Path, kind: &Kind, sound: Option<u32>) -> Res<Movie> {
        start();
        let make = || -> windows::core::Result<Movie> {
            unsafe {
                let mut attrs = None;
                MFCreateAttributes(&mut attrs, 2)?;
                let attrs = attrs.unwrap();
                attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
                attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
                let w = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, &attrs)?;
                let t = packed_type(kind)?;
                let pictures = w.AddStream(&t)?;
                // The same type in and out: they go in as they are.
                w.SetInputMediaType(pictures, &t, None)?;
                let aac = |kbps| output_type(&MFAudioFormat_AAC, &Spec { ext: "m4a", rate: RATE, ch: 2, kbps });
                let sound = match sound.map(aac).transpose()?.flatten() {
                    Some(t) => {
                        let i = w.AddStream(&t)?;
                        w.SetInputMediaType(i, &pcm_type(RATE, 2)?, None)?;
                        Some(i)
                    }
                    None => None,
                };
                w.BeginWriting()?;
                Ok(Movie { w, pictures, sound, held: None, frames: 0 })
            }
        };
        make().map_err(text)
    }

    /// Whether the sound goes inside.
    pub fn has_sound(&self) -> bool {
        self.sound.is_some()
    }

    fn write(&mut self, at: u64, until: u64, p: &Packet) -> Res<()> {
        let go = || -> windows::core::Result<()> {
            unsafe {
                let n = p.data.len() as u32;
                let b = MFCreateMemoryBuffer(n)?;
                let mut to = std::ptr::null_mut();
                b.Lock(&mut to, None, None)?;
                std::ptr::copy_nonoverlapping(p.data.as_ptr(), to, n as usize);
                b.Unlock()?;
                b.SetCurrentLength(n)?;
                let s = MFCreateSample()?;
                s.AddBuffer(&b)?;
                s.SetSampleTime(ticks(at, RATE))?;
                s.SetSampleDuration(ticks(until, RATE) - ticks(at, RATE))?;
                if p.key {
                    s.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
                }
                self.w.WriteSample(self.pictures, &s)
            }
        };
        go().map_err(text)
    }

    /// Adds a picture that was on the screen `at` frames (of sound) after the start.
    pub fn picture(&mut self, p: &Packet, at: u64) -> Res<()> {
        // It opens with the first one, however late that came.
        let at = if self.held.is_none() { 0 } else { at };
        if let Some((from, last)) = self.held.take() {
            let at = at.max(from + 1);
            self.write(from, at, &last)?;
            self.held = Some((at, p.clone()));
        } else {
            self.held = Some((at, p.clone()));
        }
        Ok(())
    }

    /// Adds sound, two channels.
    pub fn sound(&mut self, v: &[i16]) -> Res<()> {
        let Some(i) = self.sound else { return Ok(()) };
        for part in v.chunks(RATE as usize) {
            let n = part.len() as u64 / 2;
            sound_sample(&self.w, i, part, self.frames, n, RATE).map_err(text)?;
            self.frames += n;
        }
        Ok(())
    }

    /// Closes it, `frames` long.
    pub fn finish(mut self, frames: u64) -> Res<()> {
        if let Some((at, p)) = self.held.take() {
            self.write(at, frames.max(at + RATE as u64 / 60), &p)?;
        }
        unsafe { self.w.Finalize().map_err(text) }
    }
}

/// Saves the part from `a` to `b` seconds of a video as a new one. It's
/// packed again (by the graphics card, where it can), so it begins exactly
/// where asked and not at the nearest whole picture.
pub fn cut(from: &Path, to: &Path, a: f64, b: f64) -> Res<()> {
    start();
    let (Some((w, h)), secs) = (files::picture_size(from), files::duration(from).unwrap_or(b)) else { return Err("no video in it".into()) };
    // Its own share of space and a little more, and the most pictures a
    // second it can have had (a still screen has far fewer).
    let kbps = (std::fs::metadata(from).map_or(0, |m| m.len()) as f64 / secs.max(0.1) / 125.0) as u32;
    let fps = files::picture_rate(from).map_or(30, |r| if r > 31.0 { 60 } else { 30 });
    let kind = Kind { w, h, fps, kbps: (kbps * 5 / 4).max(800), header: Vec::new() };
    let r = part(from, to, &kind, (a * 1e7) as i64, (b * 1e7) as i64);
    if r.is_err() {
        let _ = std::fs::remove_file(to);
    }
    r.map_err(text)
}

fn part(from: &Path, to: &Path, kind: &Kind, a: i64, b: i64) -> windows::core::Result<()> {
    unsafe {
        let attributes = || -> windows::core::Result<IMFAttributes> {
            let mut x = None;
            MFCreateAttributes(&mut x, 3)?;
            let x = x.unwrap();
            x.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            Ok(x)
        };
        let x = attributes()?;
        // Pictures of the size they're shown at, without the encoder's padding.
        x.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(from.as_os_str()), &x)?;
        // Which stream is which.
        let (mut video, mut sound) = (None, None);
        for i in 0u32.. {
            let Ok(t) = r.GetNativeMediaType(i, 0) else { break };
            match t.GetMajorType()? {
                k if k == MFMediaType_Video && video.is_none() => video = Some(i),
                k if k == MFMediaType_Audio && sound.is_none() => sound = Some(i),
                _ => r.SetStreamSelection(i, false)?,
            }
        }
        let video = video.ok_or_else(|| windows::core::Error::from(MF_E_INVALIDSTREAMNUMBER))?;
        r.SetCurrentMediaType(video, None, &picture_type(&MFVideoFormat_NV12, kind.w, kind.h, kind.fps)?)?;

        let x = attributes()?;
        x.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
        x.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        let w = MFCreateSinkWriterFromURL(&HSTRING::from(to.as_os_str()), None, &x)?;
        let pictures = w.AddStream(&packed_type(kind)?)?;
        // Told how to spend its share before it starts: the file's header has
        // to match what it makes.
        let how = attributes()?;
        how.SetUINT32(&CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32)?;
        how.SetUINT32(&CODECAPI_AVEncCommonMeanBitRate, kind.kbps * 1000)?;
        how.SetUINT32(&CODECAPI_AVEncCommonMaxBitRate, kind.kbps * 2500)?;
        how.SetUINT32(&CODECAPI_AVEncMPVDefaultBPictureCount, 0)?;
        how.SetUINT32(&CODECAPI_AVEncMPVGOPSize, kind.fps * 4)?;
        w.SetInputMediaType(pictures, &r.GetCurrentMediaType(video)?, &how)?;
        // The sound: its rate and channels, and the stream it goes to.
        let mut voice = None;
        if let Some(i) = sound {
            let rate = r.GetNativeMediaType(i, 0)?.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
            r.SetCurrentMediaType(i, None, &pcm_type(rate, 2)?)?;
            let kbps = r.GetNativeMediaType(i, 0)?.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND).unwrap_or(20_000) * 8 / 1000;
            if let Some(t) = output_type(&MFAudioFormat_AAC, &Spec { ext: "m4a", rate, ch: 2, kbps })? {
                let o = w.AddStream(&t)?;
                w.SetInputMediaType(o, &pcm_type(rate, 2)?, None)?;
                voice = Some((o, rate));
            }
        }
        w.BeginWriting()?;
        r.SetCurrentPosition(&GUID::zeroed(), &windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from(a))?;

        // The picture showing now; it's written once the next one ends it.
        let mut held: Option<(i64, IMFSample)> = None;
        let put = |s: &IMFSample, from: i64, until: i64| -> windows::core::Result<()> {
            s.SetSampleTime(from)?;
            s.SetSampleDuration(until - from)?;
            w.WriteSample(pictures, s)
        };
        let (mut pictures_done, mut sound_done, mut frames) = (false, voice.is_none(), 0u64);
        while !(pictures_done && sound_done) {
            let (mut i, mut flags, mut at, mut s) = (0u32, 0u32, 0i64, None);
            let next = if pictures_done { sound.unwrap_or(video) } else if sound_done { video } else { MF_SOURCE_READER_ANY_STREAM.0 as u32 };
            r.ReadSample(next, 0, Some(&mut i), Some(&mut flags), Some(&mut at), Some(&mut s))?;
            let over = flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0;
            if i == video {
                if let Some(s) = s.filter(|_| at < b) {
                    // Before the part, only the last one counts: it's on the
                    // screen when the part begins.
                    let t = (at - a).max(0);
                    if let Some((from, last)) = held.take()
                        && t > from
                    {
                        put(&last, from, t)?;
                    }
                    held = Some((t, s));
                } else if over || at >= b {
                    pictures_done = true;
                }
            } else if Some(i) == sound {
                if let (Some(s), Some((o, rate))) = (s, voice)
                    && at < b
                {
                    let v = files::samples_of(&s)?;
                    let n = (v.len() / 2) as i64;
                    let frame = |t: i64| (t as i128 * rate as i128 / 10_000_000) as i64;
                    let first = frame(at);
                    let lo = (frame(a) - first).clamp(0, n) as usize;
                    let hi = (frame(b) - first).clamp(0, n) as usize;
                    if lo < hi {
                        sound_sample(&w, o, &v[lo * 2..hi * 2], frames, (hi - lo) as u64, rate)?;
                        frames += (hi - lo) as u64;
                    }
                } else if over || at >= b {
                    sound_done = true;
                }
            }
        }
        if let Some((from, last)) = held.take() {
            put(&last, from, (b - a).max(from + 100_000))?;
        }
        w.Finalize()
    }
}
