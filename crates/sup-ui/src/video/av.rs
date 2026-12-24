//! Video on macOS, with the interface of the Media Foundation code in
//! `mf.rs`. Frames decode through VideoToolbox, sound through AudioToolbox.
//! Both read from memory. MP4 files are written through AVFoundation:
//! synthetic ones for tests and the mock server, and GIFs the user sends.

use super::{
    Crop, Plane,
    mp4::{self, Fault, Track},
};
use block2::RcBlock;
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_audio_toolbox::{
    AudioFileClose, AudioFileID, AudioFileOpenWithCallbacks, ExtAudioFileDispose,
    ExtAudioFileGetProperty, ExtAudioFileRead, ExtAudioFileRef, ExtAudioFileSeek,
    ExtAudioFileSetProperty, ExtAudioFileWrapAudioFileID, kExtAudioFileProperty_ClientDataFormat,
    kExtAudioFileProperty_FileDataFormat,
};
use objc2_av_foundation::{
    AVAssetWriter, AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor, AVAssetWriterStatus,
    AVFileTypeMPEG4, AVMediaTypeAudio, AVMediaTypeVideo, AVVideoAverageBitRateKey, AVVideoCodecKey,
    AVVideoCodecTypeH264, AVVideoCompressionPropertiesKey, AVVideoHeightKey, AVVideoWidthKey,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, kAudioFormatFlagIsFloat,
    kAudioFormatFlagIsPacked, kAudioFormatFlagIsSignedInteger, kAudioFormatLinearPCM,
    kAudioFormatMPEG4AAC,
};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::{
    CMAudioFormatDescriptionCreate, CMAudioSampleBufferCreateReadyWithPacketDescriptions,
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMSampleTimingInfo, CMTime,
    CMVideoFormatDescriptionCreateFromBigEndianImageDescriptionData,
    kCMBlockBufferAssureMemoryNowFlag, kCMImageDescriptionFlavor_ISOFamily, kCMTimeInvalid,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferPool, CVPixelBufferUnlockBaseAddress,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL, ns_string};
use objc2_video_toolbox::{VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionSession};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::c_void,
    ptr::{NonNull, null, null_mut},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

#[cfg(test)]
pub fn available() -> bool {
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Video,
    Audio,
}

/// The decoded picture: the visible area of its buffer and how to turn it
/// upright.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoFormat {
    pub crop: Crop,
    /// Clockwise degrees: 0, 90, 180 or 270.
    pub rotation: u32,
}

/// What [`Reader::next`] read.
pub enum Next {
    Sample(Sample),
    /// The output format changed. Read it again before the next sample.
    #[allow(dead_code)]
    Changed,
    End,
}

enum Content {
    Picture(CFRetained<CVPixelBuffer>),
    Sound(Vec<f32>),
}

pub struct Sample {
    inner: Content,
    pub at: Duration,
    pub length: Duration,
}

/// One stream of a media file in memory.
pub struct Reader<'a>(Stream<'a>);

enum Stream<'a> {
    Video(Box<Video<'a>>),
    Audio(Audio<'a>),
}

impl<'a> Reader<'a> {
    /// Open the first `kind` stream of a file in memory. `None` when the file
    /// has no such stream. Video comes out as 32-bit BGRA, audio as 32-bit
    /// float.
    pub fn open(bytes: &'a [u8], _mime: &str, kind: Kind) -> Result<Option<Reader<'a>>, String> {
        let stream = match kind {
            Kind::Video => match mp4::read(bytes) {
                Ok(track) => Stream::Video(Box::new(Video::open(bytes, track)?)),
                Err(Fault::NoVideo) => return Ok(None),
                Err(Fault::Unsupported) => {
                    return Err("This video format is not supported".into());
                }
            },
            Kind::Audio => match Audio::open(bytes) {
                Some(audio) => Stream::Audio(audio?),
                None => return Ok(None),
            },
        };
        Ok(Some(Reader(stream)))
    }

    /// The file's length.
    pub fn duration(&self) -> Duration {
        match &self.0 {
            Stream::Video(v) => v.track.duration,
            Stream::Audio(_) => Duration::ZERO,
        }
    }

    pub fn video_format(&self) -> Result<VideoFormat, String> {
        match &self.0 {
            Stream::Video(v) => Ok(v.format()),
            Stream::Audio(_) => Err("This video could not be opened".into()),
        }
    }

    /// Channels and sample rate of the audio output.
    pub fn audio_format(&self) -> Result<(u16, u32), String> {
        match &self.0 {
            Stream::Audio(a) => Ok((a.channels, a.rate)),
            Stream::Video(_) => Err("This video's sound could not be decoded".into()),
        }
    }

    pub fn seek(&self, at: Duration) -> Result<(), String> {
        match &self.0 {
            Stream::Video(v) => {
                v.seek(at);
                Ok(())
            }
            Stream::Audio(a) => a.seek(at),
        }
    }

    pub fn next(&self) -> Result<Next, String> {
        match &self.0 {
            Stream::Video(v) => v.next(),
            Stream::Audio(a) => a.next(),
        }
    }
}

/// A decoded frame on its way out of the decoder's block.
struct Picture(CFRetained<CVPixelBuffer>);
// SAFETY: a pixel buffer is a reference-counted object that threads may
// share. The slot below hands it from one to the other.
unsafe impl Send for Picture {}

struct Video<'a> {
    bytes: &'a [u8],
    track: Track,
    description: CFRetained<CMFormatDescription>,
    session: CFRetained<VTDecompressionSession>,
    /// The size of the decoded buffers.
    size: Cell<(u32, u32)>,
    /// The next packet to decode.
    cursor: Cell<usize>,
    /// Packets from the last seek on, in the order they show.
    order: RefCell<Vec<usize>>,
    shown: Cell<usize>,
    /// Decoded frames whose turn has not come.
    waiting: RefCell<HashMap<usize, CFRetained<CVPixelBuffer>>>,
}

impl Drop for Video<'_> {
    fn drop(&mut self) {
        // SAFETY: the session is live and no decode runs: they are all
        // synchronous.
        unsafe { self.session.invalidate() };
    }
}

fn bgra() -> CFRetained<CFDictionary<CFString, CFType>> {
    let format = CFNumber::new_i32(kCVPixelFormatType_32BGRA as i32);
    // SAFETY: a constant string of the framework.
    let key = unsafe { kCVPixelBufferPixelFormatTypeKey };
    CFDictionary::from_slices(&[key], &[format.as_ref()])
}

impl<'a> Video<'a> {
    fn open(bytes: &'a [u8], track: Track) -> Result<Self, String> {
        let codec = || "This video codec is not supported on this Mac".to_string();
        let entry = NonNull::from(track.entry.as_slice()).cast::<u8>();
        let mut description = null();
        // SAFETY: the entry's bytes outlive the call, which copies them, and
        // the out pointer is a local.
        let description = unsafe {
            CMVideoFormatDescriptionCreateFromBigEndianImageDescriptionData(
                None,
                entry,
                track.entry.len(),
                0x0600, // kCFStringEncodingASCII
                Some(kCMImageDescriptionFlavor_ISOFamily),
                NonNull::from(&mut description),
            );
            let raw = NonNull::new(description.cast_mut()).ok_or_else(codec)?;
            CFRetained::from_raw(raw)
        };
        let mut session = null_mut();
        // SAFETY: valid objects, no callback, and a local out pointer.
        let session = unsafe {
            VTDecompressionSession::create(
                None,
                &description,
                None,
                Some(bgra().as_opaque()),
                null(),
                NonNull::from(&mut session),
            );
            CFRetained::from_raw(NonNull::new(session).ok_or_else(codec)?)
        };
        let video = Self {
            bytes,
            size: Cell::new((track.width, track.height)),
            track,
            description,
            session,
            cursor: Cell::new(0),
            order: RefCell::default(),
            shown: Cell::new(0),
            waiting: RefCell::default(),
        };
        video.seek(Duration::ZERO);
        Ok(video)
    }

    fn format(&self) -> VideoFormat {
        let (width, height) = self.size.get();
        VideoFormat {
            crop: Crop {
                x: 0,
                y: 0,
                width,
                height,
            },
            rotation: self.track.rotation,
        }
    }

    /// Go to the last key frame that shows at or before `at`.
    fn seek(&self, at: Duration) {
        let packets = &self.track.packets;
        let start = packets
            .iter()
            .rposition(|p| p.key && p.at <= at)
            .unwrap_or(0);
        let mut order: Vec<usize> = (start..packets.len()).collect();
        order.sort_by_key(|&i| packets[i].at);
        *self.order.borrow_mut() = order;
        self.waiting.borrow_mut().clear();
        self.cursor.set(start);
        self.shown.set(0);
    }

    fn next(&self) -> Result<Next, String> {
        loop {
            let Some(&want) = self.order.borrow().get(self.shown.get()) else {
                return Ok(Next::End);
            };
            let ready = self.waiting.borrow_mut().remove(&want);
            if let Some(picture) = ready {
                self.shown.set(self.shown.get() + 1);
                self.size.set((
                    CVPixelBufferGetWidth(&picture) as u32,
                    CVPixelBufferGetHeight(&picture) as u32,
                ));
                let packet = self.track.packets[want];
                return Ok(Next::Sample(Sample {
                    inner: Content::Picture(picture),
                    at: packet.at,
                    length: packet.length,
                }));
            }
            let at = self.cursor.get();
            if at > want {
                // It decoded to nothing: a damaged frame, or one that needs
                // frames from before the seek.
                self.shown.set(self.shown.get() + 1);
                continue;
            }
            self.cursor.set(at + 1);
            if let Some(picture) = self.decode(at)? {
                self.waiting.borrow_mut().insert(at, picture);
            }
        }
    }

    /// Decode one packet. The next ones need it even when nobody sees it.
    fn decode(&self, index: usize) -> Result<Option<CFRetained<CVPixelBuffer>>, String> {
        let stopped = || "This video stopped decoding".to_string();
        let packet = self.track.packets[index];
        let data = self
            .bytes
            .get(packet.offset..packet.offset + packet.size)
            .ok_or_else(stopped)?;
        let sample = compressed(data, &self.description).ok_or_else(stopped)?;
        let slot: Arc<Mutex<Option<Picture>>> = Arc::default();
        let out = slot.clone();
        let handler = RcBlock::new(
            move |status: i32,
                  _: VTDecodeInfoFlags,
                  image: *mut CVImageBuffer,
                  _: CMTime,
                  _: CMTime| {
                if let (0, Some(image)) = (status, NonNull::new(image)) {
                    // SAFETY: the decoder passes a live buffer; this keeps
                    // a reference of its own.
                    let image = unsafe { CFRetained::retain(image) };
                    *out.lock().unwrap_or_else(PoisonError::into_inner) = Some(Picture(image));
                }
            },
        );
        // SAFETY: valid objects. Without the asynchronous flag the block
        // runs before the call returns.
        let status = unsafe {
            self.session.decode_frame_with_output_handler(
                &sample,
                VTDecodeFrameFlags::empty(),
                null_mut(),
                RcBlock::as_ptr(&handler),
            )
        };
        const SESSION_LOST: i32 = -12903; // kVTInvalidSessionErr
        if status == SESSION_LOST {
            return Err(stopped());
        }
        let picture = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
        Ok(picture.map(|p| p.0))
    }
}

/// A block buffer with a copy of `data`.
fn block(data: &[u8]) -> Option<CFRetained<CMBlockBuffer>> {
    let mut raw = null_mut();
    // SAFETY: the buffer allocates its own memory for `data`, which is then
    // copied in. The out pointer is a local.
    unsafe {
        CMBlockBuffer::create_with_memory_block(
            None,
            null_mut(),
            data.len(),
            None,
            null(),
            0,
            data.len(),
            kCMBlockBufferAssureMemoryNowFlag,
            NonNull::from(&mut raw),
        );
        let buffer = CFRetained::from_raw(NonNull::new(raw)?);
        let from = NonNull::from(data).cast::<c_void>();
        (CMBlockBuffer::replace_data_bytes(from, &buffer, 0, data.len()) == 0).then_some(buffer)
    }
}

fn compressed(
    data: &[u8],
    description: &CMFormatDescription,
) -> Option<CFRetained<CMSampleBuffer>> {
    let buffer = block(data)?;
    let mut raw = null_mut();
    // SAFETY: one sample with its size and timing in locals that outlive
    // the call.
    unsafe {
        let timing = CMSampleTimingInfo {
            duration: kCMTimeInvalid,
            presentationTimeStamp: kCMTimeInvalid,
            decodeTimeStamp: kCMTimeInvalid,
        };
        let size = data.len();
        CMSampleBuffer::create_ready(
            None,
            Some(&buffer),
            Some(description),
            1,
            1,
            &timing,
            1,
            &size,
            NonNull::from(&mut raw),
        );
        Some(CFRetained::from_raw(NonNull::new(raw)?))
    }
}

/// A file's sound track. AudioToolbox reads the bytes through callbacks.
struct Audio<'a> {
    file: AudioFileID,
    sound: ExtAudioFileRef,
    channels: u16,
    rate: u32,
    /// Frames read since the start of the file.
    position: Cell<i64>,
    /// What the callbacks read. Boxed, so its address stays the same.
    #[allow(clippy::redundant_allocation)]
    _bytes: Box<&'a [u8]>,
}

impl Drop for Audio<'_> {
    fn drop(&mut self) {
        // SAFETY: both were opened in `open` and close once, the wrapper
        // first.
        unsafe {
            ExtAudioFileDispose(self.sound);
            AudioFileClose(self.file);
        }
    }
}

unsafe extern "C-unwind" fn read_bytes(
    client: NonNull<c_void>,
    at: i64,
    wanted: u32,
    out: NonNull<c_void>,
    count: NonNull<u32>,
) -> i32 {
    // SAFETY: `client` is the boxed slice in `Audio`, and `out` has room for
    // `wanted` bytes.
    unsafe {
        let bytes = client.cast::<&[u8]>().as_ref();
        let start = usize::try_from(at).unwrap_or(usize::MAX).min(bytes.len());
        let n = (wanted as usize).min(bytes.len() - start);
        std::ptr::copy_nonoverlapping(bytes[start..].as_ptr(), out.as_ptr().cast(), n);
        count.write(n as u32);
    }
    0
}

unsafe extern "C-unwind" fn byte_count(client: NonNull<c_void>) -> i64 {
    // SAFETY: as in `read_bytes`.
    unsafe { client.cast::<&[u8]>().as_ref().len() as i64 }
}

/// Interleaved PCM.
fn pcm(rate: u32, channels: u16, bits: u32, flags: u32) -> AudioStreamBasicDescription {
    let frame = channels as u32 * bits / 8;
    AudioStreamBasicDescription {
        mSampleRate: rate as f64,
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: flags | kAudioFormatFlagIsPacked,
        mBytesPerPacket: frame,
        mFramesPerPacket: 1,
        mBytesPerFrame: frame,
        mChannelsPerFrame: channels as u32,
        mBitsPerChannel: bits,
        mReserved: 0,
    }
}

impl<'a> Audio<'a> {
    /// `None` when the file has no sound track.
    fn open(bytes: &'a [u8]) -> Option<Result<Self, String>> {
        let boxed = Box::new(bytes);
        let client = NonNull::from(&*boxed).cast::<c_void>();
        let (mut file, mut sound) = (null_mut(), null_mut());
        // SAFETY: the callbacks read the boxed slice, which outlives the
        // file. Out pointers are locals.
        unsafe {
            if AudioFileOpenWithCallbacks(
                client,
                Some(read_bytes),
                None,
                Some(byte_count),
                None,
                0,
                NonNull::from(&mut file),
            ) != 0
            {
                return None;
            }
            if ExtAudioFileWrapAudioFileID(file, false, NonNull::from(&mut sound)) != 0 {
                AudioFileClose(file);
                return None;
            }
        }
        let mut audio = Self {
            file,
            sound,
            channels: 0,
            rate: 0,
            position: Cell::new(0),
            _bytes: boxed,
        };
        // SAFETY: zero is a valid bit pattern for this plain struct.
        let mut native: AudioStreamBasicDescription = unsafe { std::mem::zeroed() };
        let mut size = size_of::<AudioStreamBasicDescription>() as u32;
        // SAFETY: both properties hold this struct.
        let ok = unsafe {
            let got = ExtAudioFileGetProperty(
                sound,
                kExtAudioFileProperty_FileDataFormat,
                NonNull::from(&mut size),
                NonNull::from(&mut native).cast(),
            );
            audio.channels = native.mChannelsPerFrame.clamp(1, 2) as u16;
            audio.rate = (native.mSampleRate as u32).clamp(1, 192_000);
            let mut float = pcm(audio.rate, audio.channels, 32, kAudioFormatFlagIsFloat);
            got == 0
                && ExtAudioFileSetProperty(
                    sound,
                    kExtAudioFileProperty_ClientDataFormat,
                    size,
                    NonNull::from(&mut float).cast(),
                ) == 0
        };
        Some(if ok {
            Ok(audio)
        } else {
            Err("This video's sound could not be decoded".into())
        })
    }

    fn seek(&self, at: Duration) -> Result<(), String> {
        let frame = (at.as_secs_f64() * self.rate as f64) as i64;
        // SAFETY: the file is open.
        if unsafe { ExtAudioFileSeek(self.sound, frame) } != 0 {
            return Err("This video could not jump to that point".into());
        }
        self.position.set(frame);
        Ok(())
    }

    fn next(&self) -> Result<Next, String> {
        const FRAMES: u32 = 4096;
        let mut out = vec![0f32; FRAMES as usize * self.channels as usize];
        let mut list = AudioBufferList {
            mNumberBuffers: 1,
            mBuffers: [AudioBuffer {
                mNumberChannels: self.channels as u32,
                mDataByteSize: size_of_val(out.as_slice()) as u32,
                mData: out.as_mut_ptr().cast(),
            }],
        };
        let mut frames = FRAMES;
        // SAFETY: the list describes `out`, which has room for the frames
        // asked for.
        let status = unsafe {
            ExtAudioFileRead(
                self.sound,
                NonNull::from(&mut frames),
                NonNull::from(&mut list),
            )
        };
        if status != 0 {
            return Err("The video's sound could not be read".into());
        }
        if frames == 0 {
            return Ok(Next::End);
        }
        out.truncate(frames as usize * self.channels as usize);
        let start = self.position.get();
        self.position.set(start + frames as i64);
        let at = |n: i64| Duration::from_secs_f64(n.max(0) as f64 / self.rate as f64);
        Ok(Next::Sample(Sample {
            inner: Content::Sound(out),
            at: at(start),
            length: at(frames as i64),
        }))
    }
}

impl Sample {
    /// Lock a video frame and pass its rows to `f`.
    pub fn plane<R>(&self, format: &VideoFormat, f: impl FnOnce(&Plane) -> R) -> Result<R, String> {
        let fail = || "A video frame could not be read".to_string();
        let Content::Picture(buffer) = &self.inner else {
            return Err(fail());
        };
        let lock = CVPixelBufferLockFlags::ReadOnly;
        // SAFETY: the memory is read only between lock and unlock, within
        // the rows the buffer reports.
        unsafe {
            if CVPixelBufferLockBaseAddress(buffer, lock) != 0 {
                return Err(fail());
            }
            let base = CVPixelBufferGetBaseAddress(buffer);
            let (pitch, height) = (
                CVPixelBufferGetBytesPerRow(buffer),
                CVPixelBufferGetHeight(buffer),
            );
            let (w, h) = (format.crop.width as usize, format.crop.height as usize);
            let out = if !base.is_null() && h <= height && w * 4 <= pitch {
                let data = std::slice::from_raw_parts(base.cast::<u8>(), pitch * height);
                Ok(f(&Plane::new(data, pitch, false, height)))
            } else {
                Err(fail())
            };
            CVPixelBufferUnlockBaseAddress(buffer, lock);
            out
        }
    }

    /// The samples of an audio packet.
    pub fn floats(&self) -> Result<Vec<f32>, String> {
        match &self.inner {
            Content::Sound(s) => Ok(s.clone()),
            Content::Picture(_) => Err("The video's sound could not be read".into()),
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

/// Write an H.264 and AAC MP4. `draw` paints frame `n` as BGRA rows, top
/// to bottom, into the buffer that still holds the frame before.
///
/// AVAssetWriter needs a file, so the video passes through Sup's folder in
/// the user's temporary folder and is deleted after reading. Generated test
/// media and GIFs the user sends take this path; received videos never do.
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
    let _ = std::fs::remove_file(&file);
    let written = objc2::rc::autoreleasepool(|_| write_file(spec, &file, draw))
        .and_then(|()| std::fs::read(&file).map_err(|e| e.to_string()));
    let _ = std::fs::remove_file(&file);
    written
}

fn settings(list: &[(&NSString, &AnyObject)]) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<&NSString> = list.iter().map(|(k, _)| *k).collect();
    let values: Vec<&AnyObject> = list.iter().map(|(_, v)| *v).collect();
    NSDictionary::from_slices(&keys, &values)
}

/// Seconds as `ticks` of a clock at `scale`.
fn ticks(ticks: i64, scale: u32) -> CMTime {
    // SAFETY: plain arithmetic on values.
    unsafe { CMTime::new(ticks, scale as i32) }
}

const RATE: u32 = 48_000;

fn write_file(
    spec: &Synthetic,
    file: &std::path::Path,
    mut draw: impl FnMut(u32, &mut [u8]),
) -> Result<(), String> {
    let (w, h, fps) = (spec.width, spec.height, spec.fps.max(1));
    let frames = (spec.seconds * fps as f32).round() as u32;
    let number = NSNumber::new_u32;
    // SAFETY: AVFoundation's constants are immutable, the settings hold the
    // value types their keys document, and every object stays on this
    // thread.
    unsafe {
        let (
            Some(mp4),
            Some(video_type),
            Some(audio_type),
            Some(codec_key),
            Some(h264),
            Some(width_key),
            Some(height_key),
            Some(extra_key),
            Some(bits_key),
        ) = (
            AVFileTypeMPEG4,
            AVMediaTypeVideo,
            AVMediaTypeAudio,
            AVVideoCodecKey,
            AVVideoCodecTypeH264,
            AVVideoWidthKey,
            AVVideoHeightKey,
            AVVideoCompressionPropertiesKey,
            AVVideoAverageBitRateKey,
        )
        else {
            return Err("AVFoundation is not available".into());
        };
        let url = NSURL::fileURLWithPath(&NSString::from_str(&file.to_string_lossy()));
        let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&url, mp4)
            .map_err(|e| e.localizedDescription().to_string())?;
        let fail = || {
            let why = writer.error().map(|e| e.localizedDescription().to_string());
            format!(
                "AVFoundation could not write the video: {}",
                why.unwrap_or_else(|| "unknown error".into())
            )
        };
        let extra = settings(&[(bits_key, &number(1_200_000))]);
        let video = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
            video_type,
            Some(&settings(&[
                (codec_key, h264),
                (width_key, &number(w)),
                (height_key, &number(h)),
                (extra_key, &extra),
            ])),
        );
        // CFString and NSString are the same object.
        let format_key: &NSString =
            &*(kCVPixelBufferPixelFormatTypeKey as *const CFString).cast::<NSString>();
        let adaptor = AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
            &video,
            Some(&settings(&[
                (format_key, &number(kCVPixelFormatType_32BGRA)),
                (ns_string!("Width"), &number(w)),
                (ns_string!("Height"), &number(h)),
            ])),
        );
        writer.addInput(&video);
        let audio = spec.sound.then(|| {
            // The keys of AVAudioSettings.h.
            AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                audio_type,
                Some(&settings(&[
                    (ns_string!("AVFormatIDKey"), &number(kAudioFormatMPEG4AAC)),
                    (ns_string!("AVSampleRateKey"), &number(RATE)),
                    (ns_string!("AVNumberOfChannelsKey"), &number(2)),
                    (ns_string!("AVEncoderBitRateKey"), &number(128_000)),
                ])),
            )
        });
        if let Some(audio) = &audio {
            writer.addInput(audio);
        }
        if !writer.startWriting() {
            return Err(fail());
        }
        writer.startSessionAtSourceTime(ticks(0, 1));
        let per_frame = RATE / fps;
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        // The writer interleaves the tracks and may hold one back until the
        // other catches up, so feed whichever is ready.
        let (mut drawn, mut heard, mut waited) = (0, 0, 0);
        while drawn < frames || (audio.is_some() && heard < frames) {
            let mut moved = false;
            if drawn < frames && video.isReadyForMoreMediaData() {
                draw(drawn, &mut pixels);
                let pool = adaptor.pixelBufferPool().ok_or_else(fail)?;
                let mut raw = null_mut();
                CVPixelBufferPool::create_pixel_buffer(None, &pool, NonNull::from(&mut raw));
                let buffer = CFRetained::from_raw(NonNull::new(raw).ok_or_else(fail)?);
                fill(&buffer, &pixels, w as usize * 4).ok_or_else(fail)?;
                let at = ticks(drawn as i64, fps);
                if !adaptor.appendPixelBuffer_withPresentationTime(&buffer, at) {
                    return Err(fail());
                }
                drawn += 1;
                if drawn == frames {
                    video.markAsFinished();
                }
                moved = true;
            }
            if let Some(audio) = &audio
                && heard < frames
                && audio.isReadyForMoreMediaData()
            {
                let sample = chime(heard * per_frame, per_frame).ok_or_else(fail)?;
                if !audio.appendSampleBuffer(&sample) {
                    return Err(fail());
                }
                heard += 1;
                if heard == frames {
                    audio.markAsFinished();
                }
                moved = true;
            }
            if moved {
                waited = 0;
            } else if waited == 10_000 {
                return Err(fail());
            } else {
                waited += 1;
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        writer.finishWritingWithCompletionHandler(&RcBlock::new(move || {
            let _ = tx.send(());
        }));
        let _ = rx.recv();
        match writer.status() {
            AVAssetWriterStatus::Completed => Ok(()),
            _ => Err(fail()),
        }
    }
}

/// Copy tight rows of `row` bytes into a pixel buffer.
unsafe fn fill(buffer: &CVPixelBuffer, pixels: &[u8], row: usize) -> Option<()> {
    let lock = CVPixelBufferLockFlags::empty();
    // SAFETY: writes stay within the rows the locked buffer reports.
    unsafe {
        if CVPixelBufferLockBaseAddress(buffer, lock) != 0 {
            return None;
        }
        let base = CVPixelBufferGetBaseAddress(buffer).cast::<u8>();
        let pitch = CVPixelBufferGetBytesPerRow(buffer);
        let fits =
            !base.is_null() && pitch >= row && CVPixelBufferGetHeight(buffer) >= pixels.len() / row;
        if fits {
            for (y, line) in pixels.chunks_exact(row).enumerate() {
                std::ptr::copy_nonoverlapping(line.as_ptr(), base.add(y * pitch), row);
            }
        }
        CVPixelBufferUnlockBaseAddress(buffer, lock);
        fits.then_some(())
    }
}

/// A soft two-note chime per second, so sync is audible: `count` stereo
/// frames from frame `start`.
unsafe fn chime(start: u32, count: u32) -> Option<CFRetained<CMSampleBuffer>> {
    let mut bytes = Vec::with_capacity(count as usize * 4);
    for i in 0..count {
        let t = (start + i) as f32 / RATE as f32;
        let pitch = if t.fract() < 0.5 { 523.25 } else { 659.25 };
        let fade = 1.0 - (t.fract() % 0.5) * 2.0;
        let v = (t * pitch * std::f32::consts::TAU).sin() * 0.2 * fade * i16::MAX as f32;
        let v = (v as i16).to_le_bytes();
        bytes.extend([v[0], v[1], v[0], v[1]]);
    }
    let format = pcm(RATE, 2, 16, kAudioFormatFlagIsSignedInteger);
    let buffer = block(&bytes)?;
    let (mut description, mut raw) = (null(), null_mut());
    // SAFETY: the format describes the bytes, and out pointers are locals.
    unsafe {
        CMAudioFormatDescriptionCreate(
            None,
            NonNull::from(&format),
            0,
            null(),
            0,
            null(),
            None,
            NonNull::from(&mut description),
        );
        let description: CFRetained<CMFormatDescription> =
            CFRetained::from_raw(NonNull::new(description.cast_mut())?);
        CMAudioSampleBufferCreateReadyWithPacketDescriptions(
            None,
            &buffer,
            &description,
            count as isize,
            ticks(start as i64, RATE),
            null(),
            NonNull::from(&mut raw),
        );
        Some(CFRetained::from_raw(NonNull::new(raw)?))
    }
}
