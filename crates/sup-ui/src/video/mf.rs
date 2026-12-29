//! Windows Media Foundation: read video and audio from memory, and write
//! MP4 files: synthetic ones for tests and the mock server, and GIFs the
//! user sends.
//!
//! `mfplat.dll` and `mfreadwrite.dll` load at run time. Windows N editions
//! ship without them until the Media Feature Pack is installed, and a
//! static import would stop Sup from starting there.

use super::{Crop, Plane};
use std::{ffi::c_void, ptr::null_mut, sync::OnceLock, time::Duration};
use windows::{
    Win32::{
        Foundation::HGLOBAL,
        Media::MediaFoundation::*,
        System::{
            Com::StructuredStorage::{CreateStreamOnHGlobal, PROPVARIANT},
            Com::{COINIT_MULTITHREADED, CoInitializeEx, IStream, STREAM_SEEK_SET},
            LibraryLoader::{GetProcAddress, LoadLibraryW},
            Variant::VT_I8,
        },
    },
    core::{GUID, HRESULT, Interface, PCWSTR, s, w},
};

type Out = *mut *mut c_void;

/// The Media Foundation entry points Sup uses.
struct Api {
    create_attributes: unsafe extern "system" fn(Out, u32) -> HRESULT,
    byte_stream: unsafe extern "system" fn(*mut c_void, Out) -> HRESULT,
    media_type: unsafe extern "system" fn(Out) -> HRESULT,
    memory_buffer: unsafe extern "system" fn(u32, Out) -> HRESULT,
    sample: unsafe extern "system" fn(Out) -> HRESULT,
    reader: unsafe extern "system" fn(*mut c_void, *mut c_void, Out) -> HRESULT,
    writer: unsafe extern "system" fn(PCWSTR, *mut c_void, *mut c_void, Out) -> HRESULT,
}

/// Shown when Media Foundation is missing.
pub const MISSING: &str = "Video playback needs Windows Media Foundation. Install the Media Feature Pack, or open the video in another player";

fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| unsafe { load() })
        .as_ref()
        .ok_or_else(|| MISSING.to_string())
}

type Proc = unsafe extern "system" fn() -> isize;

/// Give an exported function its real signature.
unsafe fn cast<T: Copy>(proc: Proc) -> T {
    debug_assert_eq!(size_of::<T>(), size_of::<Proc>());
    unsafe { std::mem::transmute_copy(&proc) }
}

unsafe fn load() -> Option<Api> {
    unsafe {
        let plat = LoadLibraryW(w!("mfplat.dll")).ok()?;
        let rw = LoadLibraryW(w!("mfreadwrite.dll")).ok()?;
        let startup: unsafe extern "system" fn(u32, u32) -> HRESULT =
            cast(GetProcAddress(plat, s!("MFStartup"))?);
        // Media Foundation stays started for the life of the process.
        startup(MF_VERSION, MFSTARTUP_NOSOCKET).ok().ok()?;
        Some(Api {
            create_attributes: cast(GetProcAddress(plat, s!("MFCreateAttributes"))?),
            byte_stream: cast(GetProcAddress(plat, s!("MFCreateMFByteStreamOnStream"))?),
            media_type: cast(GetProcAddress(plat, s!("MFCreateMediaType"))?),
            memory_buffer: cast(GetProcAddress(plat, s!("MFCreateMemoryBuffer"))?),
            sample: cast(GetProcAddress(plat, s!("MFCreateSample"))?),
            reader: cast(GetProcAddress(
                rw,
                s!("MFCreateSourceReaderFromByteStream"),
            )?),
            writer: cast(GetProcAddress(rw, s!("MFCreateSinkWriterFromURL"))?),
        })
    }
}

/// Wrap a raw interface pointer an API call returned.
unsafe fn take<T: Interface>(hr: HRESULT, raw: *mut c_void) -> windows::core::Result<T> {
    hr.ok()?;
    Ok(unsafe { T::from_raw(raw) })
}

impl Api {
    fn attributes(&self) -> windows::core::Result<IMFAttributes> {
        let mut raw = null_mut();
        unsafe { take((self.create_attributes)(&mut raw, 4), raw) }
    }
    fn media_type(&self) -> windows::core::Result<IMFMediaType> {
        let mut raw = null_mut();
        unsafe { take((self.media_type)(&mut raw), raw) }
    }
    fn byte_stream(&self, stream: &IStream) -> windows::core::Result<IMFByteStream> {
        let mut raw = null_mut();
        unsafe { take((self.byte_stream)(stream.as_raw(), &mut raw), raw) }
    }
}

/// Media Foundation needs COM on each thread that uses it. Only worker
/// threads call this: the UI thread keeps COM single-threaded.
fn com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

#[cfg(test)]
pub fn available() -> bool {
    api().is_ok()
}

fn hns(d: Duration) -> i64 {
    (d.as_nanos() / 100) as i64
}

fn from_hns(t: i64) -> Duration {
    Duration::from_nanos(t.max(0) as u64 * 100)
}

/// An in-memory stream holding a copy of `bytes`.
fn memory(bytes: &[u8]) -> windows::core::Result<IStream> {
    unsafe {
        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
        for chunk in bytes.chunks(1 << 30) {
            stream
                .Write(chunk.as_ptr().cast(), chunk.len() as u32, None)
                .ok()?;
        }
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        Ok(stream)
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Video,
    Audio,
}

impl Kind {
    fn stream(self) -> u32 {
        match self {
            Kind::Video => MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
            Kind::Audio => MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
        }
    }
}

/// The decoded picture: its buffer size, the visible area and how to turn
/// it upright.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoFormat {
    pub width: u32,
    pub height: u32,
    pub stride: i32,
    pub crop: Crop,
    /// Clockwise degrees: 0, 90, 180 or 270.
    pub rotation: u32,
}

/// One stream of a media file in memory.
pub struct Reader {
    reader: IMFSourceReader,
    kind: Kind,
}

/// What [`Reader::next`] read.
pub enum Next {
    Sample(Sample),
    /// The output format changed. Read it again before the next sample.
    Changed,
    End,
}

pub struct Sample {
    inner: IMFSample,
    pub at: Duration,
    pub length: Duration,
}

impl Reader {
    /// Open the first `kind` stream of a file in memory. `None` when the file
    /// has no such stream. Video comes out as 32-bit BGRX, audio as 32-bit
    /// float.
    pub fn open(bytes: &[u8], mime: &str, kind: Kind) -> Result<Option<Reader>, String> {
        let api = api()?;
        com();
        let fail = |_| "This video could not be opened".to_string();
        unsafe {
            let stream = api
                .byte_stream(&memory(bytes).map_err(fail)?)
                .map_err(fail)?;
            // The MIME type helps the resolver pick the right container.
            if !mime.is_empty()
                && let Ok(attrs) = stream.cast::<IMFAttributes>()
            {
                let mime = wide(mime);
                let _ = attrs.SetString(&MF_BYTESTREAM_CONTENT_TYPE, PCWSTR(mime.as_ptr()));
            }
            let attrs = api.attributes().map_err(fail)?;
            attrs
                .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                .map_err(fail)?;
            let mut raw = null_mut();
            let reader: IMFSourceReader =
                take((api.reader)(stream.as_raw(), attrs.as_raw(), &mut raw), raw)
                    .map_err(|_| "This video format is not supported".to_string())?;
            reader
                .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
                .map_err(fail)?;
            match reader.SetStreamSelection(kind.stream(), true) {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_INVALIDSTREAMNUMBER => return Ok(None),
                Err(_) => return Err("This video could not be opened".into()),
            }
            let out = api.media_type().map_err(fail)?;
            let (major, sub) = match kind {
                Kind::Video => (MFMediaType_Video, MFVideoFormat_RGB32),
                Kind::Audio => (MFMediaType_Audio, MFAudioFormat_Float),
            };
            out.SetGUID(&MF_MT_MAJOR_TYPE, &major).map_err(fail)?;
            out.SetGUID(&MF_MT_SUBTYPE, &sub).map_err(fail)?;
            reader
                .SetCurrentMediaType(kind.stream(), None, &out)
                .map_err(|_| match kind {
                    Kind::Video => "This video codec is not supported on this PC".to_string(),
                    Kind::Audio => "This video's sound could not be decoded".to_string(),
                })?;
            let reader = Reader { reader, kind };
            if kind == Kind::Audio {
                reader.settle();
            }
            Ok(Some(reader))
        }
    }

    /// Decode the first sound and go back. The decoder only then knows the
    /// real format: AAC at a low rate can come out at twice the rate and
    /// with two channels.
    fn settle(&self) {
        for _ in 0..16 {
            if !matches!(self.next(), Ok(Next::Changed)) {
                break;
            }
        }
        let _ = self.seek(Duration::ZERO);
    }

    /// The file's length.
    pub fn duration(&self) -> Duration {
        unsafe {
            self.reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .map(|v| from_hns(v.Anonymous.Anonymous.Anonymous.hVal))
                .unwrap_or_default()
        }
    }

    pub fn video_format(&self) -> Result<VideoFormat, String> {
        let fail = |_| "This video could not be opened".to_string();
        unsafe {
            let t = self
                .reader
                .GetCurrentMediaType(self.kind.stream())
                .map_err(fail)?;
            let size = t.GetUINT64(&MF_MT_FRAME_SIZE).map_err(fail)?;
            let (width, height) = ((size >> 32) as u32, size as u32);
            let stride = t
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map(|s| s as i32)
                .unwrap_or(width as i32 * 4);
            let mut crop = Crop {
                x: 0,
                y: 0,
                width,
                height,
            };
            // Codecs pad frames to whole macroblocks. The aperture is the
            // part meant to be seen.
            let mut area = [0u8; 16];
            if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None)
                .is_ok()
            {
                let x = i16::from_le_bytes([area[2], area[3]]).max(0) as u32;
                let y = i16::from_le_bytes([area[6], area[7]]).max(0) as u32;
                let w =
                    i32::from_le_bytes(area[8..12].try_into().unwrap_or_default()).max(0) as u32;
                let h =
                    i32::from_le_bytes(area[12..16].try_into().unwrap_or_default()).max(0) as u32;
                if w > 0 && h > 0 && x + w <= width && y + h <= height {
                    crop = Crop {
                        x,
                        y,
                        width: w,
                        height: h,
                    };
                }
            }
            // Phones record sideways and store the turn in the container.
            let rotation = self
                .reader
                .GetNativeMediaType(self.kind.stream(), 0)
                .and_then(|n| n.GetUINT32(&MF_MT_VIDEO_ROTATION))
                .unwrap_or(0)
                % 360;
            Ok(VideoFormat {
                width,
                height,
                stride,
                crop,
                rotation: rotation / 90 * 90,
            })
        }
    }

    /// Channels and sample rate of the audio output.
    pub fn audio_format(&self) -> Result<(u16, u32), String> {
        unsafe {
            let t = self
                .reader
                .GetCurrentMediaType(self.kind.stream())
                .map_err(|_| "This video's sound could not be decoded".to_string())?;
            let channels = t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2);
            let rate = t
                .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
                .unwrap_or(48_000);
            Ok((channels.clamp(1, 8) as u16, rate.max(1)))
        }
    }

    pub fn seek(&self, at: Duration) -> Result<(), String> {
        let mut position = PROPVARIANT::default();
        unsafe {
            let inner = &mut position.Anonymous.Anonymous;
            inner.vt = VT_I8;
            inner.Anonymous.hVal = hns(at);
            self.reader
                .SetCurrentPosition(&GUID::zeroed(), &position)
                .map_err(|_| "This video could not jump to that point".to_string())
        }
    }

    pub fn next(&self) -> Result<Next, String> {
        let mut flags = 0u32;
        let mut at = 0i64;
        let mut sample: Option<IMFSample> = None;
        unsafe {
            self.reader
                .ReadSample(
                    self.kind.stream(),
                    0,
                    None,
                    Some(&mut flags as *mut _),
                    Some(&mut at as *mut _),
                    Some(&mut sample as *mut _),
                )
                .map_err(|_| "This video stopped decoding".to_string())?;
        }
        let flags = flags as i32;
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 != 0 {
            return Ok(Next::End);
        }
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 != 0 {
            return Ok(Next::Changed);
        }
        Ok(match sample {
            Some(inner) => {
                let length = unsafe { inner.GetSampleDuration() }.unwrap_or(0);
                Next::Sample(Sample {
                    inner,
                    at: from_hns(at),
                    length: from_hns(length),
                })
            }
            // A gap or stream tick: nothing to show, read on.
            None => Next::Changed,
        })
    }
}

impl Sample {
    /// Lock a video frame and pass its rows to `f`.
    pub fn plane<R>(&self, format: &VideoFormat, f: impl FnOnce(&Plane) -> R) -> Result<R, String> {
        let fail = |_| "A video frame could not be read".to_string();
        let height = format.height as usize;
        let row = format.width as usize * 4;
        unsafe {
            let buffer = self.inner.ConvertToContiguousBuffer().map_err(fail)?;
            if let Ok(two) = buffer.cast::<IMF2DBuffer>() {
                let mut scan = null_mut();
                let mut pitch = 0i32;
                two.Lock2D(&mut scan, &mut pitch).map_err(fail)?;
                let abs = pitch.unsigned_abs() as usize;
                let out = if abs >= row && height > 0 {
                    // With a negative pitch, row 0 sits at the end of memory.
                    let start = if pitch < 0 {
                        scan.offset(pitch as isize * (height as isize - 1))
                    } else {
                        scan
                    };
                    let data = std::slice::from_raw_parts(start, abs * height);
                    Ok(f(&Plane::new(data, abs, pitch < 0, height)))
                } else {
                    Err("A video frame could not be read".to_string())
                };
                let _ = two.Unlock2D();
                return out;
            }
            let mut ptr = null_mut();
            let mut len = 0u32;
            buffer
                .Lock(&mut ptr, None, Some(&mut len as *mut _))
                .map_err(fail)?;
            let abs = format.stride.unsigned_abs() as usize;
            let out = if abs >= row && len as usize >= abs * height {
                let data = std::slice::from_raw_parts(ptr, abs * height);
                Ok(f(&Plane::new(data, abs, format.stride < 0, height)))
            } else {
                Err("A video frame could not be read".to_string())
            };
            let _ = buffer.Unlock();
            out
        }
    }

    /// The samples of an audio packet.
    pub fn floats(&self) -> Result<Vec<f32>, String> {
        let fail = |_| "The video's sound could not be read".to_string();
        unsafe {
            let buffer = self.inner.ConvertToContiguousBuffer().map_err(fail)?;
            let mut ptr = null_mut();
            let mut len = 0u32;
            buffer
                .Lock(&mut ptr, None, Some(&mut len as *mut _))
                .map_err(fail)?;
            let bytes = std::slice::from_raw_parts(ptr, len as usize);
            let out = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b))
                .collect();
            let _ = buffer.Unlock();
            Ok(out)
        }
    }
}

/// What a synthetic MP4 holds.
pub struct Synthetic {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub seconds: f32,
    pub sound: bool,
}

/// Write an H.264 and AAC MP4. `draw` paints frame `n` as BGRX rows, top
/// to bottom, into the buffer that still holds the frame before.
///
/// The MP4 sink rejects in-memory byte streams in `BeginWriting`, so the
/// file goes through `%TEMP%\Sup\synthetic` and is deleted after reading.
/// Generated test media and GIFs the user sends take this path; received
/// videos never do.
pub fn write_mp4(spec: &Synthetic, draw: impl FnMut(u32, &mut [u8])) -> Result<Vec<u8>, String> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join("Sup").join("synthetic");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!(
        "{}-{}.mp4",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let written = write_file(spec, &file, draw)
        .and_then(|()| std::fs::read(&file).map_err(|e| e.to_string()));
    let _ = std::fs::remove_file(&file);
    written
}

fn write_file(
    spec: &Synthetic,
    file: &std::path::Path,
    mut draw: impl FnMut(u32, &mut [u8]),
) -> Result<(), String> {
    let api = api()?;
    com();
    let fail = |e: windows::core::Error| format!("Media Foundation could not write the video: {e}");
    let (w, h, fps) = (spec.width, spec.height, spec.fps.max(1));
    let frames = (spec.seconds * fps as f32).round() as u32;
    let frame_hns = 10_000_000 / fps as i64;
    unsafe {
        let attrs = api.attributes().map_err(fail)?;
        attrs
            .SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)
            .map_err(fail)?;
        attrs
            .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 0)
            .map_err(fail)?;
        let mut raw = null_mut();
        let path = wide(&file.to_string_lossy());
        let writer: IMFSinkWriter = take(
            (api.writer)(PCWSTR(path.as_ptr()), null_mut(), attrs.as_raw(), &mut raw),
            raw,
        )
        .map_err(fail)?;
        let video_type = |sub: &GUID| -> windows::core::Result<IMFMediaType> {
            let t = api.media_type()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, sub)?;
            t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)?;
            t.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)?;
            t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
            Ok(t)
        };
        let out = video_type(&MFVideoFormat_H264).map_err(fail)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, 1_200_000).map_err(fail)?;
        let video = writer.AddStream(&out).map_err(fail)?;
        let input = video_type(&MFVideoFormat_RGB32).map_err(fail)?;
        input
            .SetUINT32(&MF_MT_DEFAULT_STRIDE, w * 4)
            .map_err(fail)?;
        writer
            .SetInputMediaType(video, &input, None::<&IMFAttributes>)
            .map_err(fail)?;
        const RATE: u32 = 48_000;
        let audio = if spec.sound {
            let audio_type = |sub: &GUID| -> windows::core::Result<IMFMediaType> {
                let t = api.media_type()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
                t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                Ok(t)
            };
            let out = audio_type(&MFAudioFormat_AAC).map_err(fail)?;
            out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000)
                .map_err(fail)?;
            let index = writer.AddStream(&out).map_err(fail)?;
            let input = audio_type(&MFAudioFormat_PCM).map_err(fail)?;
            input
                .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)
                .map_err(fail)?;
            input
                .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * 4)
                .map_err(fail)?;
            writer
                .SetInputMediaType(index, &input, None::<&IMFAttributes>)
                .map_err(fail)?;
            Some(index)
        } else {
            None
        };
        writer.BeginWriting().map_err(fail)?;
        let write = |index: u32,
                     bytes: &dyn Fn(&mut [u8]),
                     len: u32,
                     at: i64,
                     length: i64|
         -> windows::core::Result<()> {
            let mut raw = null_mut();
            let buffer: IMFMediaBuffer = take((api.memory_buffer)(len, &mut raw), raw)?;
            let mut ptr = null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            bytes(std::slice::from_raw_parts_mut(ptr, len as usize));
            buffer.Unlock()?;
            buffer.SetCurrentLength(len)?;
            let mut raw = null_mut();
            let sample: IMFSample = take((api.sample)(&mut raw), raw)?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(at)?;
            sample.SetSampleDuration(length)?;
            writer.WriteSample(index, &sample)
        };
        let per_frame = RATE / fps;
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        for n in 0..frames {
            draw(n, &mut pixels);
            let at = n as i64 * frame_hns;
            write(
                video,
                &|out| out.copy_from_slice(&pixels),
                w * h * 4,
                at,
                frame_hns,
            )
            .map_err(fail)?;
            if let Some(index) = audio {
                // A soft two-note chime per second, so sync is audible.
                let tone = |i: u32| {
                    let t = (n * per_frame + i) as f32 / RATE as f32;
                    let pitch = if t.fract() < 0.5 { 523.25 } else { 659.25 };
                    let fade = 1.0 - (t.fract() % 0.5) * 2.0;
                    ((t * pitch * std::f32::consts::TAU).sin() * 0.2 * fade * i16::MAX as f32)
                        as i16
                };
                write(
                    index,
                    &|out| {
                        for (i, frame) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                            let v = tone(i as u32).to_le_bytes();
                            frame[..2].copy_from_slice(&v);
                            frame[2..].copy_from_slice(&v);
                        }
                    },
                    per_frame * 4,
                    at,
                    frame_hns,
                )
                .map_err(fail)?;
            }
        }
        writer.Finalize().map_err(fail)
    }
}
