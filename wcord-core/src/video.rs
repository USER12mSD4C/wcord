//! Minimal video playback: libavformat demuxes, libavcodec decodes and
//! libswscale converts frames to RGBA for yhandi's image atlas.
//!
//! Decoding runs on its own thread and publishes the newest frame into a
//! shared slot; the UI reads whatever is current, so a slow frame never
//! backs up the decoder.

use crate::Waker;
use std::ffi::{c_void, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const AVMEDIA_TYPE_VIDEO: i32 = 0;
const AVMEDIA_TYPE_AUDIO: i32 = 1;
const AV_SAMPLE_FMT_S16: i32 = 1;
const AV_PIX_FMT_RGBA: i32 = 26;
const SWS_BILINEAR: i32 = 2;
/// Frames are scaled to fit this; the image atlas holds them comfortably.
const MAX_WIDTH: u32 = 1280;
const MAX_HEIGHT: u32 = 720;

#[repr(C)]
#[derive(Clone, Copy)]
struct AVRational {
    num: i32,
    den: i32,
}

#[repr(C)]
struct AVFormatContext {
    av_class: *const c_void,
    iformat: *const c_void,
    oformat: *const c_void,
    priv_data: *mut c_void,
    pb: *mut c_void,
    ctx_flags: i32,
    nb_streams: u32,
    streams: *mut *mut AVStream,
    // Fields between streams and url vary across libavformat versions;
    // the offsets below match libavformat 62 (probed: duration holds
    // 2_000_000 for a 2 s fixture at +104, followed by bit_rate).
    _between0: *mut c_void,
    _between1: *mut c_void,
    _between2: *mut c_void,
    _between3: *mut c_void,
    url: *const i8,
    start_time: i64,
    /// In AV_TIME_BASE units (microseconds); AV_NOPTS_VALUE when unknown.
    duration: i64,
}

#[repr(C)]
struct AVStream {
    av_class: *const c_void,
    index: i32,
    id: i32,
    codecpar: *mut AVCodecParameters,
    priv_data: *mut c_void,
    time_base: AVRational,
}

#[repr(C)]
struct AVCodecParameters {
    _private: [u8; 0],
}

#[repr(C)]
struct AVCodec {
    _private: [u8; 0],
}

#[repr(C)]
struct AVCodecContext {
    _private: [u8; 0],
}

#[repr(C)]
struct AVFrame {
    data: [*mut u8; 8],
    linesize: [i32; 8],
    extended_data: *mut *mut u8,
    width: i32,
    height: i32,
    nb_samples: i32,
    format: i32,
}

#[repr(C)]
struct AVPacket {
    buf: *mut c_void,
    pts: i64,
    dts: i64,
    data: *mut u8,
    size: i32,
    stream_index: i32,
    duration: i64,
}

#[repr(C)]
struct SwsContext {
    _private: [u8; 0],
}

#[repr(C)]
struct SwrContext {
    _private: [u8; 0],
}

#[repr(C)]
struct AVChannelLayout {
    order: i32,
    nb_channels: i32,
    mask: u64,
    opaque: *mut c_void,
}

#[link(name = "avformat")]
extern "C" {
    fn avformat_open_input(
        context: *mut *mut AVFormatContext,
        url: *const i8,
        format: *const c_void,
        options: *mut *mut c_void,
    ) -> i32;
    fn avformat_find_stream_info(context: *mut AVFormatContext, options: *mut *mut c_void) -> i32;
    fn av_find_best_stream(
        context: *mut AVFormatContext,
        kind: i32,
        wanted: i32,
        related: i32,
        decoder: *mut *const AVCodec,
        flags: i32,
    ) -> i32;
    fn av_read_frame(context: *mut AVFormatContext, packet: *mut AVPacket) -> i32;
    fn avformat_seek_file(
        context: *mut AVFormatContext,
        stream_index: i32,
        min_ts: i64,
        ts: i64,
        max_ts: i64,
        flags: i32,
    ) -> i32;
    fn avformat_close_input(context: *mut *mut AVFormatContext);
    fn av_guess_frame_rate(context: *mut AVFormatContext, stream: *mut AVStream, frame: *mut AVFrame) -> AVRational;
}

#[link(name = "avcodec")]
extern "C" {
    fn avcodec_alloc_context3(codec: *const AVCodec) -> *mut AVCodecContext;
    fn avcodec_parameters_to_context(context: *mut AVCodecContext, parameters: *const AVCodecParameters) -> i32;
    fn avcodec_open2(context: *mut AVCodecContext, codec: *const AVCodec, options: *mut *mut c_void) -> i32;
    fn avcodec_send_packet(context: *mut AVCodecContext, packet: *const AVPacket) -> i32;
    fn avcodec_receive_frame(context: *mut AVCodecContext, frame: *mut AVFrame) -> i32;
    fn avcodec_free_context(context: *mut *mut AVCodecContext);
    fn avcodec_flush_buffers(context: *mut AVCodecContext);
    fn av_packet_alloc() -> *mut AVPacket;
    fn av_packet_free(packet: *mut *mut AVPacket);
    fn av_packet_unref(packet: *mut AVPacket);
    fn av_new_packet(packet: *mut AVPacket, size: i32) -> i32;
    fn avcodec_find_decoder_by_name(name: *const i8) -> *const AVCodec;
}

#[link(name = "avutil")]
extern "C" {
    fn av_frame_alloc() -> *mut AVFrame;
    fn av_frame_free(frame: *mut *mut AVFrame);
    fn av_strerror(error: i32, buffer: *mut i8, size: usize) -> i32;
    fn av_opt_set_int(obj: *mut c_void, name: *const i8, value: i64, flags: i32) -> i32;
    fn av_opt_set_sample_fmt(obj: *mut c_void, name: *const i8, format: i32, flags: i32) -> i32;
    fn av_opt_set_chlayout(obj: *mut c_void, name: *const i8, layout: *const AVChannelLayout, flags: i32) -> i32;
    fn av_get_bytes_per_sample(format: i32) -> i32;
    fn av_sample_fmt_is_planar(format: i32) -> i32;
}

#[link(name = "swscale")]
extern "C" {
    fn sws_getContext(
        src_w: i32,
        src_h: i32,
        src_format: i32,
        dst_w: i32,
        dst_h: i32,
        dst_format: i32,
        flags: i32,
        src_filter: *mut c_void,
        dst_filter: *mut c_void,
        param: *const f64,
    ) -> *mut SwsContext;
    fn sws_scale(
        context: *mut SwsContext,
        src_slice: *const *const u8,
        src_stride: *const i32,
        src_slice_y: i32,
        src_slice_h: i32,
        dst: *const *mut u8,
        dst_stride: *const i32,
    ) -> i32;
    fn sws_freeContext(context: *mut SwsContext);
}

#[link(name = "swresample")]
extern "C" {
    fn swr_alloc() -> *mut SwrContext;
    fn swr_init(context: *mut SwrContext) -> i32;
    fn swr_convert(
        context: *mut SwrContext,
        out: *mut *mut u8,
        out_count: i32,
        input: *const *const u8,
        in_count: i32,
    ) -> i32;
    fn swr_free(context: *mut *mut SwrContext);
}

fn error_text(code: i32) -> String {
    let mut buffer = [0i8; 256];
    let text = unsafe {
        if av_strerror(code, buffer.as_mut_ptr(), buffer.len()) == 0 {
            std::ffi::CStr::from_ptr(buffer.as_ptr()).to_string_lossy().into_owned()
        } else {
            format!("ffmpeg error {code}")
        }
    };
    text
}

#[derive(Clone)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
    /// Increases with every decoded frame.
    pub generation: u64,
}

impl std::fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The pixel buffer is large; never dump it into logs.
        f.debug_struct("VideoFrame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.rgba.len())
            .field("generation", &self.generation)
            .finish()
    }
}

#[derive(Default)]
pub struct VideoShared {
    pub frame: Option<VideoFrame>,
    pub finished: bool,
    pub error: Option<String>,
    /// Playback position of the latest frame, seconds from the start.
    pub position_sec: f64,
    /// Container duration in seconds (0 when unknown).
    pub duration_sec: f64,
}

pub type VideoSlot = Arc<Mutex<VideoShared>>;

#[derive(Clone)]
enum VideoCommand {
    Play { url: String, name: String, slot: VideoSlot },
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum VideoEvent {
    Started { name: String },
    Finished,
    Error(String),
}

/// Scale little-endian S16 PCM by `milli / 1000`, saturating. A trailing
/// odd byte (never valid S16) is left untouched.
pub fn scale_pcm16(bytes: &mut [u8], milli: u32) {
    if milli == 1000 {
        return;
    }
    for chunk in bytes.chunks_exact_mut(2) {
        let sample = i16::from_le_bytes([chunk[0], chunk[1]]) as i32;
        let scaled = ((sample * milli as i32) / 1000).clamp(i16::MIN as i32, i16::MAX as i32);
        chunk.copy_from_slice(&(scaled as i16).to_le_bytes());
    }
}

/// Handle to the video decoding worker.
pub struct VideoPlayer {
    commands: Sender<VideoCommand>,
    events: Receiver<VideoEvent>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    seek: Arc<Mutex<Option<f64>>>,
    volume: Arc<AtomicU32>,
}

impl VideoPlayer {
    pub fn spawn(waker: Waker) -> Self {
        let (commands, command_rx) = channel();
        let (event_tx, events) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let paused = Arc::new(AtomicBool::new(false));
        let worker_paused = paused.clone();
        let seek = Arc::new(Mutex::new(None));
        let worker_seek = seek.clone();
        let volume = Arc::new(AtomicU32::new(1000));
        let worker_volume = volume.clone();
        std::thread::Builder::new()
            .name("wcord-video".into())
            .spawn(move || run_worker(command_rx, event_tx, worker_stop, worker_paused, worker_seek, worker_volume, waker))
            .expect("spawn video thread");
        Self { commands, events, stop, paused, seek, volume }
    }

    /// Start a video; returns the slot the decoder publishes frames into.
    pub fn play(&self, url: String, name: String) -> VideoSlot {
        self.stop.store(true, Ordering::Relaxed);
        self.paused.store(false, Ordering::Relaxed);
        if let Ok(mut seek) = self.seek.lock() {
            *seek = None;
        }
        let slot: VideoSlot = Arc::new(Mutex::new(VideoShared::default()));
        let _ = self.commands.send(VideoCommand::Play { url, name, slot: slot.clone() });
        slot
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// Ask the decoder to jump to `target_sec` (applied at the next
    /// packet boundary; queues and the sync clock reset).
    pub fn seek_to(&self, target_sec: f64) {
        if let Ok(mut seek) = self.seek.lock() {
            *seek = Some(target_sec.max(0.0));
        }
    }

    /// The pending (not yet applied) seek target, if any.
    pub fn peek_seek(&self) -> Option<f64> {
        self.seek.lock().ok().and_then(|seek| *seek)
    }

    /// Media volume 0.0..=1.0 applied to the audio track at write time.
    pub fn set_volume(&self, volume: f32) {
        let milli = (volume.clamp(0.0, 1.0) * 1000.0).round() as u32;
        self.volume.store(milli, Ordering::Relaxed);
    }

    pub fn volume(&self) -> f32 {
        self.volume.load(Ordering::Relaxed) as f32 / 1000.0
    }

    pub fn events(&self) -> Vec<VideoEvent> {
        let mut out = Vec::new();
        loop {
            match self.events.try_recv() {
                Ok(event) => out.push(event),
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
        out
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.commands.send(VideoCommand::Shutdown);
    }
}

fn run_worker(
    commands: Receiver<VideoCommand>,
    events: Sender<VideoEvent>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    seek: Arc<Mutex<Option<f64>>>,
    volume: Arc<AtomicU32>,
    waker: Waker,
) {
    while let Ok(command) = commands.recv() {
        match command {
            VideoCommand::Play { url, name, slot } => {
                stop.store(false, Ordering::Relaxed);
                let _ = events.send(VideoEvent::Started { name });
                waker();
                let result = download(&url).and_then(|path| {
                    let result = decode_file(&path, &stop, &paused, &seek, &volume, &slot, &waker);
                    let _ = std::fs::remove_file(&path);
                    result
                });
                if let Some(shared) = slot.lock().ok().as_mut() {
                    shared.finished = true;
                }
                match result {
                    Ok(()) => {
                        if !stop.load(Ordering::Relaxed) {
                            let _ = events.send(VideoEvent::Finished);
                        }
                    }
                    Err(error) => {
                        if !stop.load(Ordering::Relaxed) {
                            if let Ok(mut shared) = slot.lock() {
                                shared.error = Some(error.clone());
                            }
                            let _ = events.send(VideoEvent::Error(error));
                        }
                    }
                }
                waker();
            }
            VideoCommand::Shutdown => break,
        }
    }
}

fn download(url: &str) -> Result<PathBuf, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .user_agent("wcord/0.1 (native Discord client)")
        .build();
    let response = agent.get(url).call().map_err(|error| format!("download: {error}"))?;
    let mut hash: u32 = 0x811c_9dc5;
    for byte in url.as_bytes() {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    let dir = crate::config::cache_dir().join("video");
    std::fs::create_dir_all(&dir).map_err(|error| format!("cache dir: {error}"))?;
    let path = dir.join(format!("{hash:08x}.mp4"));
    let mut file = std::fs::File::create(&path).map_err(|error| format!("create: {error}"))?;
    std::io::copy(&mut response.into_reader(), &mut file).map_err(|error| format!("save: {error}"))?;
    Ok(path)
}

/// Fit a frame into the texture budget without changing its aspect.
fn fit_dimensions(width: u32, height: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (0, 0);
    }
    let scale = (MAX_WIDTH as f32 / width as f32)
        .min(MAX_HEIGHT as f32 / height as f32)
        .min(1.0);
    (((width as f32 * scale) as u32).max(1), ((height as f32 * scale) as u32).max(1))
}

fn decode_file(
    path: &std::path::Path,
    stop: &AtomicBool,
    paused: &AtomicBool,
    seek: &Mutex<Option<f64>>,
    volume: &AtomicU32,
    slot: &VideoSlot,
    waker: &Waker,
) -> Result<(), String> {
    unsafe {
        let c_path = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| "bad path".to_string())?;
        let mut format: *mut AVFormatContext = std::ptr::null_mut();
        let opened = avformat_open_input(&mut format, c_path.as_ptr(), std::ptr::null(), std::ptr::null_mut());
        if opened < 0 || format.is_null() {
            return Err(format!("could not open video: {}", error_text(opened)));
        }
        if avformat_find_stream_info(format, std::ptr::null_mut()) < 0 {
            avformat_close_input(&mut format);
            return Err("could not read video stream info".into());
        }
        let duration_sec = if (*format).duration > 0 {
            let sec = (*format).duration as f64 / 1_000_000.0;
            if sec < 86_400.0 { sec } else { 0.0 }
        } else {
            0.0
        };
        if let Ok(mut shared) = slot.lock() {
            shared.duration_sec = duration_sec;
        }
        let mut codec: *const AVCodec = std::ptr::null();
        let index = av_find_best_stream(format, AVMEDIA_TYPE_VIDEO, -1, -1, &mut codec, 0);
        if index < 0 || codec.is_null() {
            avformat_close_input(&mut format);
            return Err("no video stream found".into());
        }
        let stream = *(*format).streams.add(index as usize);
        if stream.is_null() {
            avformat_close_input(&mut format);
            return Err("missing video stream".into());
        }
        // Optional audio track, decoded and played through PulseAudio.
        let mut audio_codec: *const AVCodec = std::ptr::null();
        let audio_index = av_find_best_stream(format, AVMEDIA_TYPE_AUDIO, -1, -1, &mut audio_codec, 0);
        let audio_stream = if audio_index >= 0 && !audio_codec.is_null() {
            Some(*(*format).streams.add(audio_index as usize))
        } else {
            None
        };
        let context = avcodec_alloc_context3(codec);
        if context.is_null() {
            avformat_close_input(&mut format);
            return Err("could not allocate the decoder".into());
        }
        let mut cleanup = DecoderCleanup {
            format: Some(format),
            context: Some(context),
            audio_context: None,
            frame: None,
            audio_frame: None,
            packet: None,
            sws: None,
            swr: None,
            audio_stream: None,
            audio_tb: AVRational { num: 0, den: 0 },
            audio_first_duration: 0,
            play_started: None,
            video_base: None,
            audio_base: None,
        };
        if avcodec_parameters_to_context(context, (*stream).codecpar) < 0 {
            return Err("could not copy codec parameters".into());
        }
        if avcodec_open2(context, codec, std::ptr::null_mut()) < 0 {
            return Err("could not open the video decoder".into());
        }
        if let Some(audio_stream) = audio_stream {
            cleanup.audio_tb = (*audio_stream).time_base;
            let audio_context = avcodec_alloc_context3(audio_codec);
            if audio_context.is_null()
                || avcodec_parameters_to_context(audio_context, (*audio_stream).codecpar) < 0
                || avcodec_open2(audio_context, audio_codec, std::ptr::null_mut()) < 0
            {
                if !audio_context.is_null() {
                    avcodec_free_context(&mut { audio_context });
                }
            } else {
                cleanup.audio_context = Some(audio_context);
            }
        }
        let frame = av_frame_alloc();
        let audio_frame = av_frame_alloc();
        let packet = av_packet_alloc();
        if frame.is_null() || audio_frame.is_null() || packet.is_null() {
            return Err("could not allocate decode buffers".into());
        }
        cleanup.frame = Some(frame);
        cleanup.audio_frame = Some(audio_frame);
        cleanup.packet = Some(packet);

        let rate = av_guess_frame_rate(format, stream, std::ptr::null_mut());
        let fps = if rate.num > 0 && rate.den > 0 {
            rate.num as f32 / rate.den as f32
        } else {
            30.0
        };
        let interval = Duration::from_secs_f32(1.0 / fps.clamp(1.0, 120.0));
        let started = Instant::now();
        let mut next_frame_at = started;
        let mut generation = 0u64;
        // Packet timestamps attributed to decoded frames by ascending
        // PTS: frames emerge in presentation order while packets arrive
        // in decode order (B-frames reorder), so the next frame out owns
        // the smallest queued PTS. libavutil 60 dropped
        // av_frame_get_best_effort_timestamp, so packet PTS is the source.
        let mut video_pts: VecDeque<f64> = VecDeque::new();
        let mut audio_pts: VecDeque<f64> = VecDeque::new();
        // After a seek: decode-and-drop frames until each stream reaches
        // the target (container seek lands on the preceding keyframe).
        let mut video_discard_until: Option<f64> = None;
        let mut audio_discard_until: Option<f64> = None;

        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            while paused.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            if let Some(target) = seek.lock().ok().and_then(|mut guard| guard.take()) {
                let target_us = (target * 1_000_000.0) as i64;
                if avformat_seek_file(format, -1, i64::MIN, target_us, i64::MAX, 0) >= 0 {
                    avcodec_flush_buffers(context);
                    if let Some(audio_context) = cleanup.audio_context {
                        avcodec_flush_buffers(audio_context);
                    }
                    video_pts.clear();
                    audio_pts.clear();
                    video_discard_until = Some(target);
                    audio_discard_until = Some(target);
                    cleanup.video_base = None;
                    cleanup.audio_base = None;
                    cleanup.play_started = None;
                    if let Some(mut swr) = cleanup.swr.take() {
                        swr_free(&mut swr);
                    }
                    log::debug!("video seek to {target:.2}s");
                } else {
                    log::warn!("video seek to {target:.2}s failed");
                }
            }
            let read = av_read_frame(format, packet);
            if read < 0 {
                break;
            }
            if (*packet).stream_index == index {
                if let Some(sec) = pts_seconds((*packet).pts, (*stream).time_base) {
                    video_pts.push_back(sec);
                }
                avcodec_send_packet(context, packet);
            } else if cleanup.audio_context.is_some() && (*packet).stream_index == audio_index {
                if cleanup.audio_first_duration == 0 {
                    cleanup.audio_first_duration = (*packet).duration;
                }
                if let Some(sec) = pts_seconds((*packet).pts, cleanup.audio_tb) {
                    audio_pts.push_back(sec);
                }
                let audio_context = cleanup.audio_context.unwrap();
                avcodec_send_packet(audio_context, packet);
                while avcodec_receive_frame(audio_context, audio_frame) >= 0 {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let sec = audio_pts.pop_front();
                    if let Some(until) = audio_discard_until {
                        if sec.map(|value| value < until - 0.001).unwrap_or(false) {
                            continue;
                        }
                        audio_discard_until = None;
                    }
                    if let Err(error) = play_audio_frame(&mut cleanup, audio_frame, sec, &stop, paused, volume) {
                        // A broken audio track must never kill the video:
                        // drop it and keep decoding frames silently.
                        log::warn!("video audio disabled: {error}");
                        disable_audio_track(&mut cleanup);
                        break;
                    }
                }
            }
            av_packet_unref(packet);
            loop {
                let received = avcodec_receive_frame(context, frame);
                if received < 0 {
                    break;
                }
                let frame_sec = pop_min_pts(&mut video_pts);
                if let Some(until) = video_discard_until {
                    if frame_sec.map(|sec| sec < until - 0.001).unwrap_or(false) {
                        continue;
                    }
                    video_discard_until = None;
                }
                let (source_w, source_h) = ((*frame).width.max(1), (*frame).height.max(1));
                let (target_w, target_h) = fit_dimensions(source_w as u32, source_h as u32);
                let scale = sws_getContext(
                    source_w,
                    source_h,
                    (*frame).format,
                    target_w as i32,
                    target_h as i32,
                    AV_PIX_FMT_RGBA,
                    SWS_BILINEAR,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                );
                if scale.is_null() {
                    continue;
                }
                let mut rgba = vec![0u8; target_w as usize * target_h as usize * 4];
                let mut destination = rgba.as_mut_ptr();
                let mut destination_data = [destination as *mut u8; 4];
                let destination_stride = [(target_w * 4) as i32; 4];
                sws_scale(
                    scale,
                    (*frame).data.as_ptr() as *const *const u8,
                    (*frame).linesize.as_ptr(),
                    0,
                    source_h,
                    destination_data.as_mut_ptr(),
                    destination_stride.as_ptr(),
                );
                sws_freeContext(scale);
                let _ = &mut destination;
                generation += 1;
                // Pace by PTS when the stream carries timestamps (the
                // common case); fall back to frame-rate pacing below.
                if let Some(sec) = frame_sec {
                    if cleanup.video_base.is_none() {
                        cleanup.video_base = Some(sec);
                    }
                    if cleanup.play_started.is_none() {
                        cleanup.play_started = Some(Instant::now());
                    }
                    let base = timeline_base(cleanup.video_base, cleanup.audio_base);
                    let clock = cleanup.play_started.as_mut().expect("just set");
                    pace_to(clock, sec, base, Duration::ZERO, &stop, paused);
                }
                if let Ok(mut shared) = slot.lock() {
                    if stop.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    shared.frame = Some(VideoFrame {
                        width: target_w,
                        height: target_h,
                        rgba: Arc::from(rgba),
                        generation,
                    });
                    if let Some(sec) = frame_sec {
                        let base = timeline_base(cleanup.video_base, cleanup.audio_base);
                        shared.position_sec = (sec - base).max(0.0);
                    }
                }
                waker();
                if frame_sec.is_none() {
                    // No timestamps: pace to the stream's frame rate.
                    next_frame_at += interval;
                    let now = Instant::now();
                    if next_frame_at > now {
                        std::thread::sleep(next_frame_at - now);
                    } else if now - next_frame_at > Duration::from_millis(500) {
                        next_frame_at = now;
                    }
                }
            }
        }
        // Flush the decoders.
        avcodec_send_packet(context, std::ptr::null());
        loop {
            if avcodec_receive_frame(context, frame) < 0 {
                break;
            }
        }
        if let Some(audio_context) = cleanup.audio_context {
            avcodec_send_packet(audio_context, std::ptr::null());
            while avcodec_receive_frame(audio_context, audio_frame) >= 0 {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let sec = audio_pts.pop_front();
                if play_audio_frame(&mut cleanup, audio_frame, sec, &stop, paused, volume).is_err() {
                    break;
                }
            }
        }
        Ok(())
    }
}

/// Decodes raw compressed video frames (VP8 or H264 from RTP) into RGBA,
/// reusing yhandi's image-atlas texture path.
pub struct RawVideoDecoder {
    context: *mut AVCodecContext,
    frame: *mut AVFrame,
    packet: *mut AVPacket,
    sws: *mut SwsContext,
    sws_source: (i32, i32, i32),
    generation: u64,
}

impl RawVideoDecoder {
    pub fn new(codec: &str) -> Result<Self, String> {
        unsafe {
            let name = CString::new(codec).map_err(|_| "bad codec name".to_string())?;
            let decoder = avcodec_find_decoder_by_name(name.as_ptr());
            if decoder.is_null() {
                return Err(format!("decoder {codec} not available"));
            }
            let context = avcodec_alloc_context3(decoder);
            if context.is_null() || avcodec_open2(context, decoder, std::ptr::null_mut()) < 0 {
                return Err(format!("could not open the {codec} decoder"));
            }
            let frame = av_frame_alloc();
            let packet = av_packet_alloc();
            if frame.is_null() || packet.is_null() {
                return Err("could not allocate video decode buffers".into());
            }
            Ok(Self { context, frame, packet, sws: std::ptr::null_mut(), sws_source: (0, 0, 0), generation: 0 })
        }
    }

    /// Feed one compressed frame; returns RGBA when the decoder emits one.
    pub fn push(&mut self, data: &[u8]) -> Result<Option<VideoFrame>, String> {
        if data.is_empty() {
            return Ok(None);
        }
        unsafe {
            if av_new_packet(self.packet, data.len() as i32) < 0 {
                return Err("could not allocate a video packet".into());
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), (*self.packet).data, data.len());
            let sent = avcodec_send_packet(self.context, self.packet);
            av_packet_unref(self.packet);
            if sent < 0 {
                return Err(format!("video decode: {}", error_text(sent)));
            }
            self.receive()
        }
    }

    /// Flush buffered frames at end of stream.
    pub fn flush(&mut self) -> Result<Vec<VideoFrame>, String> {
        unsafe {
            avcodec_send_packet(self.context, std::ptr::null());
            let mut frames = Vec::new();
            while let Some(frame) = self.receive()? {
                frames.push(frame);
            }
            Ok(frames)
        }
    }

    fn receive(&mut self) -> Result<Option<VideoFrame>, String> {
        unsafe {
            let received = avcodec_receive_frame(self.context, self.frame);
            if received < 0 {
                return Ok(None);
            }
            let (width, height, format) = ((*self.frame).width, (*self.frame).height, (*self.frame).format);
            if width <= 0 || height <= 0 {
                return Ok(None);
            }
            if self.sws.is_null() || self.sws_source != (width, height, format) {
                if !self.sws.is_null() {
                    sws_freeContext(self.sws);
                }
                self.sws = sws_getContext(
                    width,
                    height,
                    format,
                    width,
                    height,
                    AV_PIX_FMT_RGBA,
                    SWS_BILINEAR,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                );
                self.sws_source = (width, height, format);
            }
            if self.sws.is_null() {
                return Err("could not convert the video frame".into());
            }
            let mut rgba = vec![0u8; width as usize * height as usize * 4];
            let mut destination = rgba.as_mut_ptr();
            let mut destination_data = [destination as *mut u8; 4];
            let destination_stride = [width * 4; 4];
            sws_scale(
                self.sws,
                (*self.frame).data.as_ptr() as *const *const u8,
                (*self.frame).linesize.as_ptr(),
                0,
                height,
                destination_data.as_mut_ptr(),
                destination_stride.as_ptr(),
            );
            let _ = &mut destination;
            self.generation += 1;
            Ok(Some(VideoFrame {
                width: width as u32,
                height: height as u32,
                rgba: Arc::from(rgba),
                generation: self.generation,
            }))
        }
    }
}

impl Drop for RawVideoDecoder {
    fn drop(&mut self) {
        unsafe {
            if !self.sws.is_null() {
                sws_freeContext(self.sws);
            }
            av_packet_free(&mut self.packet);
            av_frame_free(&mut self.frame);
            avcodec_free_context(&mut self.context);
        }
    }
}

/// Drop order matters: the decoder and frame must go before the format
/// context they came from.
struct DecoderCleanup {
    format: Option<*mut AVFormatContext>,
    context: Option<*mut AVCodecContext>,
    audio_context: Option<*mut AVCodecContext>,
    frame: Option<*mut AVFrame>,
    audio_frame: Option<*mut AVFrame>,
    packet: Option<*mut AVPacket>,
    sws: Option<*mut SwsContext>,
    swr: Option<*mut SwrContext>,
    audio_stream: Option<*mut crate::pulse::PaSimple>,
    /// Audio stream time_base + first packet duration, for deriving the
    /// input sample rate of the resampler.
    audio_tb: AVRational,
    audio_first_duration: i64,
    /// A/V sync state: playback clock origin and each stream's first
    /// timestamp (seconds), established by whichever stream arrives first.
    play_started: Option<Instant>,
    video_base: Option<f64>,
    audio_base: Option<f64>,
}

/// Decode and play any audio file with libavformat/libavcodec: voice
/// messages, ogg, wav, m4a, flac - whatever ffmpeg can decode. Returns when
/// the file ends or `stop` is set.
pub fn play_audio_file(path: &std::path::Path, stop: &AtomicBool, volume: &AtomicU32) -> Result<(), String> {
    unsafe {
        let c_path = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| "bad path".to_string())?;
        let mut format: *mut AVFormatContext = std::ptr::null_mut();
        let opened = avformat_open_input(&mut format, c_path.as_ptr(), std::ptr::null(), std::ptr::null_mut());
        if opened < 0 || format.is_null() {
            return Err(format!("could not open audio: {}", error_text(opened)));
        }
        let mut cleanup = DecoderCleanup {
            format: Some(format),
            context: None,
            audio_context: None,
            frame: None,
            audio_frame: None,
            packet: None,
            sws: None,
            swr: None,
            audio_stream: None,
            audio_tb: AVRational { num: 0, den: 0 },
            audio_first_duration: 0,
            play_started: None,
            video_base: None,
            audio_base: None,
        };
        if avformat_find_stream_info(format, std::ptr::null_mut()) < 0 {
            return Err("could not read audio info".into());
        }
        let mut codec: *const AVCodec = std::ptr::null();
        let index = av_find_best_stream(format, AVMEDIA_TYPE_AUDIO, -1, -1, &mut codec, 0);
        if index < 0 || codec.is_null() {
            return Err("no audio stream found".into());
        }
        let stream = *(*format).streams.add(index as usize);
        let context = avcodec_alloc_context3(codec);
        if context.is_null() {
            return Err("could not allocate the audio decoder".into());
        }
        cleanup.audio_context = Some(context);
        if avcodec_parameters_to_context(context, (*stream).codecpar) < 0
            || avcodec_open2(context, codec, std::ptr::null_mut()) < 0
        {
            return Err("could not open the audio decoder".into());
        }
        cleanup.audio_tb = (*stream).time_base;
        let frame = av_frame_alloc();
        let packet = av_packet_alloc();
        if frame.is_null() || packet.is_null() {
            return Err("could not allocate audio buffers".into());
        }
        cleanup.audio_frame = Some(frame);
        cleanup.packet = Some(packet);
        let mut audio_pts: VecDeque<f64> = VecDeque::new();
        let paused = AtomicBool::new(false);

        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            if av_read_frame(format, packet) < 0 {
                break;
            }
            if (*packet).stream_index == index {
                if cleanup.audio_first_duration == 0 {
                    cleanup.audio_first_duration = (*packet).duration;
                }
                if let Some(sec) = pts_seconds((*packet).pts, cleanup.audio_tb) {
                    audio_pts.push_back(sec);
                }
                avcodec_send_packet(context, packet);
                while avcodec_receive_frame(context, frame) >= 0 {
                    if stop.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    let sec = audio_pts.pop_front();
                    play_audio_frame(&mut cleanup, frame, sec, stop, &paused, volume)?;
                }
            }
            av_packet_unref(packet);
        }
        avcodec_send_packet(context, std::ptr::null());
        while avcodec_receive_frame(context, frame) >= 0 {
            let sec = audio_pts.pop_front();
            play_audio_frame(&mut cleanup, frame, sec, stop, &paused, volume)?;
        }
        Ok(())
    }
}

/// Tear down a failed/disabled audio track: decoder, resampler and the
/// PulseAudio stream, so playback continues video-only.
fn disable_audio_track(cleanup: &mut DecoderCleanup) {
    unsafe {
        if let Some(mut context) = cleanup.audio_context.take() {
            avcodec_free_context(&mut context);
        }
        if let Some(mut swr) = cleanup.swr.take() {
            swr_free(&mut swr);
        }
        if let Some(stream) = cleanup.audio_stream.take() {
            crate::pulse::pa_simple_free(stream);
        }
    }
}

/// Input sample rate derived from the stream time_base and the first
/// packet's duration: `rate = nb_samples * den / (duration * num)`.
/// (struct-offset and AVOption sample_rate lookups proved unreliable
/// across libavutil versions; time_base/duration are stable.)
fn stream_rate(time_base: AVRational, first_duration: i64, nb_samples: i32) -> i32 {
    if time_base.num > 0 && time_base.den > 0 && first_duration > 0 && nb_samples > 0 {
        let rate = nb_samples as i64 * time_base.den as i64 / (first_duration * time_base.num as i64);
        if (8_000..=384_000).contains(&rate) {
            return rate as i32;
        }
    }
    if time_base.num == 1 && time_base.den > 0 {
        return time_base.den;
    }
    48_000
}

/// Remove and return the smallest queued timestamp: the next frame the
/// decoder emits is the earliest presentation frame among those sent.
fn pop_min_pts(queue: &mut VecDeque<f64>) -> Option<f64> {
    let index = queue
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(index, _)| index)?;
    queue.remove(index)
}

/// Frame timestamp in seconds, or None for AV_NOPTS_VALUE / bad time_base.
fn pts_seconds(pts: i64, time_base: AVRational) -> Option<f64> {
    if pts == i64::MIN || time_base.num <= 0 || time_base.den <= 0 {
        return None;
    }
    Some(pts as f64 * time_base.num as f64 / time_base.den as f64)
}

/// Common timeline origin for A/V sync: the earlier of the two streams'
/// first timestamps (both are normally ~0 in an MP4).
fn timeline_base(video_base: Option<f64>, audio_base: Option<f64>) -> f64 {
    match (video_base, audio_base) {
        (Some(v), Some(a)) => v.min(a),
        (Some(v), None) => v,
        (None, Some(a)) => a,
        (None, None) => 0.0,
    }
}

/// Sleep until the playback clock reaches `sec` (minus `lead`, used to
/// keep audio slightly ahead of the display). Falls badly behind
/// (>500 ms) or faces a >2 s gap: resync the clock instead of sleeping.
fn pace_to(
    started: &mut Instant,
    sec: f64,
    base: f64,
    lead: Duration,
    stop: &AtomicBool,
    paused: &AtomicBool,
) {
    let offset = Duration::from_secs_f64((sec - base).clamp(0.0, 86_400.0)).saturating_sub(lead);
    loop {
        if paused.load(Ordering::Relaxed) {
            // Freeze the clock while paused so resume continues in sync.
            let pause_begin = Instant::now();
            while paused.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
            if let Some(shifted) = started.checked_add(pause_begin.elapsed()) {
                *started = shifted;
            }
            if stop.load(Ordering::Relaxed) {
                return;
            }
        }
        let now = Instant::now();
        let target = started.checked_add(offset).unwrap_or(now);
        if target <= now {
            if now.duration_since(target) > Duration::from_millis(500) {
                *started = now.checked_sub(offset).unwrap_or(now);
            }
            return;
        }
        if target.duration_since(now) > Duration::from_secs(2) {
            *started = now.checked_sub(offset).unwrap_or(now);
            return;
        }
        std::thread::sleep((target - now).min(Duration::from_millis(10)));
        if stop.load(Ordering::Relaxed) {
            return;
        }
    }
}

/// Configure a resampler for this frame: source format/channels from the
/// frame, sample rate from the decoder context (a 44.1 kHz track must not
/// be told it is 48 kHz), to 48 kHz stereo S16.
fn init_swr(frame: *mut AVFrame, in_rate: i32) -> Result<*mut SwrContext, String> {
    unsafe {
        let swr = swr_alloc();
        if swr.is_null() {
            return Err("could not allocate the resampler".into());
        }
        let format = (*frame).format;
        let bytes = av_get_bytes_per_sample(format);
        let planar = av_sample_fmt_is_planar(format) != 0;
        let channels = if planar {
            (0..8).filter(|index| !(*frame).data[*index].is_null()).count().max(1)
        } else if bytes > 0 && (*frame).nb_samples > 0 && (*frame).linesize[0] > 0 {
            ((*frame).linesize[0] / (bytes * (*frame).nb_samples)).max(1) as usize
        } else {
            2
        };
        let in_rate = if in_rate > 0 { in_rate } else { 48_000 };
        let input_layout = AVChannelLayout { order: 0, nb_channels: channels as i32, mask: 0, opaque: std::ptr::null_mut() };
        let output_layout = AVChannelLayout { order: 0, nb_channels: 2, mask: 0, opaque: std::ptr::null_mut() };
        av_opt_set_chlayout(swr as *mut c_void, b"in_chlayout\0".as_ptr() as *const i8, &input_layout, 0);
        av_opt_set_chlayout(swr as *mut c_void, b"out_chlayout\0".as_ptr() as *const i8, &output_layout, 0);
        av_opt_set_int(swr as *mut c_void, b"in_sample_rate\0".as_ptr() as *const i8, in_rate as i64, 0);
        av_opt_set_int(swr as *mut c_void, b"out_sample_rate\0".as_ptr() as *const i8, 48_000, 0);
        av_opt_set_sample_fmt(swr as *mut c_void, b"in_sample_fmt\0".as_ptr() as *const i8, format, 0);
        av_opt_set_sample_fmt(swr as *mut c_void, b"out_sample_fmt\0".as_ptr() as *const i8, AV_SAMPLE_FMT_S16, 0);
        if swr_init(swr) < 0 {
            swr_free(&mut { swr });
            return Err("could not configure the audio resampler".into());
        }
        Ok(swr)
    }
}

/// Resample one decoded frame to 48 kHz stereo S16 bytes.
fn resample_frame(swr: *mut SwrContext, frame: *mut AVFrame) -> Vec<u8> {
    unsafe {
        let capacity = ((*frame).nb_samples.max(1) as usize * 2 + 64) * 2 * 2;
        let mut output = vec![0u8; capacity];
        let mut output_ptr = output.as_mut_ptr();
        let converted = swr_convert(
            swr,
            &mut output_ptr,
            (capacity / 4) as i32,
            (*frame).extended_data as *const *const u8,
            (*frame).nb_samples,
        );
        if converted > 0 {
            output.truncate(converted as usize * 2 * 2);
            output
        } else {
            Vec::new()
        }
    }
}

/// Drain any samples still held inside the resampler.
fn flush_swr(swr: *mut SwrContext) -> Vec<u8> {
    unsafe {
        let mut output = vec![0u8; 8192 * 2 * 2];
        let mut output_ptr = output.as_mut_ptr();
        let converted = swr_convert(swr, &mut output_ptr, 8192, std::ptr::null(), 0);
        if converted > 0 {
            output.truncate(converted as usize * 2 * 2);
            output
        } else {
            Vec::new()
        }
    }
}

/// Drain every decoded frame currently available into `pcm`, creating
/// the resampler (at the stream-derived input rate) on the first frame.
fn pump_audio_frames(
    context: *mut AVCodecContext,
    frame: *mut AVFrame,
    swr: &mut *mut SwrContext,
    tb: AVRational,
    first_duration: i64,
    pcm: &mut Vec<u8>,
) -> Result<(), String> {
    unsafe {
        loop {
            if avcodec_receive_frame(context, frame) < 0 {
                break;
            }
            if swr.is_null() {
                let in_rate = stream_rate(tb, first_duration, (*frame).nb_samples);
                *swr = init_swr(frame, in_rate)?;
            }
            pcm.extend_from_slice(&resample_frame(*swr, frame));
        }
        Ok(())
    }
}

/// Decode a media file's audio track to 48 kHz stereo S16 PCM without
/// touching an audio server (used by tests; playback streams instead).
pub fn decode_audio_track_pcm(path: &std::path::Path, stop: &AtomicBool) -> Result<Vec<u8>, String> {
    unsafe {
        let c_path = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| "bad path".to_string())?;
        let mut format: *mut AVFormatContext = std::ptr::null_mut();
        let opened = avformat_open_input(&mut format, c_path.as_ptr(), std::ptr::null(), std::ptr::null_mut());
        if opened < 0 || format.is_null() {
            return Err(format!("could not open media: {}", error_text(opened)));
        }
        if avformat_find_stream_info(format, std::ptr::null_mut()) < 0 {
            avformat_close_input(&mut format);
            return Err("could not read media info".into());
        }
        let mut codec: *const AVCodec = std::ptr::null();
        let index = av_find_best_stream(format, AVMEDIA_TYPE_AUDIO, -1, -1, &mut codec, 0);
        if index < 0 || codec.is_null() {
            avformat_close_input(&mut format);
            return Err("no audio stream found".into());
        }
        let stream = *(*format).streams.add(index as usize);
        let context = avcodec_alloc_context3(codec);
        if context.is_null() {
            avformat_close_input(&mut format);
            return Err("could not allocate the audio decoder".into());
        }
        let mut cleanup = DecoderCleanup {
            format: Some(format),
            context: None,
            audio_context: Some(context),
            frame: None,
            audio_frame: Some(av_frame_alloc()),
            packet: Some(av_packet_alloc()),
            sws: None,
            swr: None,
            audio_stream: None,
            audio_tb: AVRational { num: 0, den: 0 },
            audio_first_duration: 0,
            play_started: None,
            video_base: None,
            audio_base: None,
        };
        if cleanup.audio_frame == Some(std::ptr::null_mut()) || cleanup.packet == Some(std::ptr::null_mut()) {
            return Err("could not allocate audio buffers".into());
        }
        if avcodec_parameters_to_context(context, (*stream).codecpar) < 0
            || avcodec_open2(context, codec, std::ptr::null_mut()) < 0
        {
            return Err("could not open the audio decoder".into());
        }
        let frame = cleanup.audio_frame.unwrap();
        let packet = cleanup.packet.unwrap();
        let tb = (*stream).time_base;
        let mut first_duration: i64 = 0;
        let mut swr: *mut SwrContext = std::ptr::null_mut();
        let mut pcm: Vec<u8> = Vec::new();
        while !stop.load(Ordering::Relaxed) {
            if av_read_frame(format, packet) < 0 {
                break;
            }
            if (*packet).stream_index == index {
                if first_duration == 0 {
                    first_duration = (*packet).duration;
                }
                avcodec_send_packet(context, packet);
                pump_audio_frames(context, frame, &mut swr, tb, first_duration, &mut pcm)?;
            }
            av_packet_unref(packet);
        }
        avcodec_send_packet(context, std::ptr::null());
        pump_audio_frames(context, frame, &mut swr, tb, first_duration, &mut pcm)?;
        if !swr.is_null() {
            // Flush the resampler's tail so the last samples are not lost.
            pcm.extend_from_slice(&flush_swr(swr));
            swr_free(&mut swr);
        }
        Ok(pcm)
    }
}

/// Decode one audio frame, resample it to 48 kHz stereo S16 and write it to
/// PulseAudio. The stream is opened on the first frame.
fn play_audio_frame(
    cleanup: &mut DecoderCleanup,
    frame: *mut AVFrame,
    frame_sec: Option<f64>,
    stop: &AtomicBool,
    paused: &AtomicBool,
    volume: &AtomicU32,
) -> Result<(), String> {
    unsafe {
        // Pace by PTS (250 ms of lead keeps the PulseAudio buffer fed
        // without letting audio drift ahead of the picture).
        if let Some(sec) = frame_sec {
            if cleanup.audio_base.is_none() {
                cleanup.audio_base = Some(sec);
            }
            if cleanup.play_started.is_none() {
                cleanup.play_started = Some(Instant::now());
            }
            let base = timeline_base(cleanup.video_base, cleanup.audio_base);
            let started = cleanup.play_started.as_mut().expect("just set");
            pace_to(started, sec, base, Duration::from_millis(250), stop, paused);
        }
        if cleanup.audio_stream.is_none() {
            let mut error = 0i32;
            let spec = crate::pulse::PaSampleSpec { format: 3 /* S16LE */, rate: 48_000, channels: 2 };
            let mut map = crate::pulse::PaChannelMap { channels: 2, map: [0; 32] };
            map.map[0] = 1;
            map.map[1] = 2;
            let stream = crate::pulse::pa_simple_new(
                std::ptr::null(),
                b"wcord\0".as_ptr() as *const i8,
                1,
                std::ptr::null(),
                b"video\0".as_ptr() as *const i8,
                &spec,
                &map,
                std::ptr::null(),
                &mut error,
            );
            if stream.is_null() {
                return Err(format!("audio output unavailable ({error})"));
            }
            cleanup.audio_stream = Some(stream);
        }
        if cleanup.swr.is_none() {
            let in_rate = stream_rate(cleanup.audio_tb, cleanup.audio_first_duration, (*frame).nb_samples);
            cleanup.swr = Some(init_swr(frame, in_rate)?);
        }
        let mut pcm = resample_frame(cleanup.swr.unwrap(), frame);
        scale_pcm16(&mut pcm, volume.load(Ordering::Relaxed));
        if !pcm.is_empty() {
            let mut error = 0i32;
            if crate::pulse::pa_simple_write(cleanup.audio_stream.unwrap(), pcm.as_ptr(), pcm.len(), &mut error) < 0 {
                return Err(format!("audio write failed ({error})"));
            }
        }
        Ok(())
    }
}

impl Drop for DecoderCleanup {
    fn drop(&mut self) {
        unsafe {
            if let Some(mut context) = self.context.take() {
                avcodec_free_context(&mut context);
            }
            if let Some(mut frame) = self.frame.take() {
                av_frame_free(&mut frame);
            }
            if let Some(mut packet) = self.packet.take() {
                av_packet_free(&mut packet);
            }
            if let Some(context) = self.sws.take() {
                sws_freeContext(context);
            }
            if let Some(mut swr) = self.swr.take() {
                swr_free(&mut swr);
            }
            if let Some(stream) = self.audio_stream.take() {
                crate::pulse::pa_simple_free(stream);
            }
            if let Some(mut context) = self.audio_context.take() {
                avcodec_free_context(&mut context);
            }
            if let Some(mut frame) = self.audio_frame.take() {
                av_frame_free(&mut frame);
            }
            if let Some(mut format) = self.format.take() {
                avformat_close_input(&mut format);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_rate_derives_from_time_base_and_duration() {
        let tb = AVRational { num: 1, den: 44_100 };
        assert_eq!(stream_rate(tb, 1024, 1024), 44_100);
        let tb48 = AVRational { num: 1, den: 48_000 };
        assert_eq!(stream_rate(tb48, 1024, 1024), 48_000);
        // Millisecond movie timescale: 1024 samples over 23 units.
        let tb_ms = AVRational { num: 1, den: 1000 };
        assert_eq!(stream_rate(tb_ms, 23, 1024), 44_521);
        // No usable timing information: assume 48 kHz.
        assert_eq!(stream_rate(AVRational { num: 0, den: 0 }, 0, 0), 48_000);
        assert_eq!(stream_rate(tb, 0, 1024), 44_100, "unit time_base falls back to den");
    }

    #[test]
    fn pts_and_timeline_helpers() {
        let tb = AVRational { num: 1, den: 44_100 };
        assert!((pts_seconds(1024, tb).unwrap() - 0.02322).abs() < 0.0001);
        assert_eq!(pts_seconds(i64::MIN, tb), None, "AV_NOPTS_VALUE");
        assert_eq!(pts_seconds(1024, AVRational { num: 0, den: 0 }), None);
        assert_eq!(timeline_base(Some(0.03), Some(0.01)), 0.01);
        assert_eq!(timeline_base(Some(0.03), None), 0.03);
        assert_eq!(timeline_base(None, None), 0.0);
    }

    #[test]
    fn pop_min_pts_yields_presentation_order() {
        // Decode order with B-frame reordering: I(0) P(3) B(1) B(2).
        let mut queue: VecDeque<f64> = [0.0, 3.0, 1.0, 2.0].into_iter().collect();
        let out: Vec<f64> = (0..4).map(|_| pop_min_pts(&mut queue).unwrap()).collect();
        assert_eq!(out, vec![0.0, 1.0, 2.0, 3.0]);
        assert_eq!(pop_min_pts(&mut queue), None);
    }

    #[test]
    fn pace_to_resyncs_instead_of_sleeping_forever() {
        let stop = AtomicBool::new(false);
        let paused = AtomicBool::new(false);
        // Clock started 20 s ago but frame is only at 10 s: way behind.
        let mut started = Instant::now() - Duration::from_secs(20);
        pace_to(&mut started, 10.0, 0.0, Duration::ZERO, &stop, &paused);
        let drift = Instant::now().duration_since(started);
        assert!(
            drift > Duration::from_secs(9) && drift < Duration::from_secs(11),
            "clock resynced so the target is now, drift = {drift:?}"
        );
        // A >2 s gap ahead resyncs instead of sleeping through it: the
        // call itself returns immediately (clock origin shifts so the
        // target becomes now).
        let mut started = Instant::now();
        let called_at = Instant::now();
        pace_to(&mut started, 3600.0, 0.0, Duration::ZERO, &stop, &paused);
        assert!(
            called_at.elapsed() < Duration::from_secs(2),
            "far-future target resyncs immediately, took {:?}",
            called_at.elapsed()
        );
        // Pausing freezes the clock: unpausing shifts the origin forward
        // by the paused span instead of jumping ahead.
        let paused = Arc::new(AtomicBool::new(true));
        let flip = paused.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            flip.store(false, Ordering::Relaxed);
        });
        let mut started = Instant::now();
        let origin = started;
        pace_to(&mut started, 0.0, 0.0, Duration::ZERO, &stop, &paused);
        let shift = started.duration_since(origin);
        assert!(
            shift >= Duration::from_millis(50) && shift < Duration::from_secs(2),
            "clock shifted by the paused span, shift = {shift:?}"
        );
    }

    #[test]
    fn scale_pcm16_applies_gain_with_saturation() {
        let mut pcm: Vec<u8> = [1000i16, -1000, 30_000, -30_000]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        scale_pcm16(&mut pcm, 500);
        let out: Vec<i16> = pcm.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(out, vec![500, -500, 15_000, -15_000]);
        scale_pcm16(&mut pcm, 0);
        assert!(pcm.iter().all(|b| *b == 0), "zero gain silences");
        let mut hot: Vec<u8> = [30_000i16, -30_000].iter().flat_map(|s| s.to_le_bytes()).collect();
        scale_pcm16(&mut hot, 2000);
        let out: Vec<i16> = hot.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(out, vec![i16::MAX, i16::MIN], "gain saturates instead of wrapping");
        let mut unity = vec![1u8, 2, 3];
        scale_pcm16(&mut unity, 1000);
        assert_eq!(unity, vec![1, 2, 3], "unity gain is a no-op (odd tail byte untouched)");
    }

    #[test]
    fn frames_fit_the_texture_budget() {
        assert_eq!(fit_dimensions(1920, 1080), (1280, 720));
        assert_eq!(fit_dimensions(640, 480), (640, 480));
        assert_eq!(fit_dimensions(100, 1000), (72, 720));
        assert_eq!(fit_dimensions(0, 10), (0, 0));
    }

    /// `WCORD_H264_FILE=frame.h264 cargo test -p wcord-core decodes_a_raw_h264_frame -- --ignored`
    #[test]
    #[ignore = "needs WCORD_H264_FILE with a raw Annex-B H264 access unit"]
    fn decodes_a_raw_h264_frame() {
        let path = std::env::var("WCORD_H264_FILE").expect("WCORD_H264_FILE");
        let bytes = std::fs::read(&path).expect("read h264");
        let mut decoder = RawVideoDecoder::new("h264").expect("decoder");
        let mut frame = decoder.push(&bytes).expect("decode");
        if frame.is_none() {
            frame = decoder.flush().expect("flush").into_iter().next();
        }
        let frame = frame.expect("a decoded frame");
        assert!(frame.width > 0 && frame.height > 0);
        assert_eq!(frame.rgba.len(), frame.width as usize * frame.height as usize * 4);
        assert!(frame.generation >= 1);
    }

    /// Audio track of a real MP4 decodes to 48 kHz stereo S16 at the
    /// right duration and is not silent. Fixture used for development:
    /// 2 s of testsrc + 440 Hz sine at 44.1 kHz AAC in MP4 (the sample
    /// rate bug only shows when the input rate is not already 48 kHz).
    /// `WCORD_VIDEO_FILE=clip44.mp4 cargo test -p wcord-core decodes_mp4_audio_track -- --ignored`
    #[test]
    #[ignore = "needs WCORD_VIDEO_FILE with a real MP4 (2s, with audio)"]
    fn decodes_mp4_audio_track() {
        let path = std::env::var("WCORD_VIDEO_FILE").expect("WCORD_VIDEO_FILE");
        let stop = AtomicBool::new(false);
        let pcm = decode_audio_track_pcm(std::path::Path::new(&path), &stop).expect("decode audio track");
        assert!(!pcm.is_empty(), "audio track produced samples");
        // Stereo S16 at 48 kHz = 4 bytes per frame; 2 s ~= 96000 frames.
        let frames = pcm.len() / 4;
        // The pre-fix resampler was told the source was already 48 kHz,
        // which would yield 88200 frames for this 44.1 kHz fixture.
        assert!(
            (90_000..=102_000).contains(&frames),
            "resampled duration roughly 2s at 48 kHz, got {frames} frames"
        );
        let peak = pcm
            .chunks_exact(2)
            .map(|chunk| i16::from_le_bytes([chunk[0], chunk[1]]).abs())
            .max()
            .unwrap_or(0);
        assert!(peak > 1000, "decoded audio is not silent (peak {peak})");
    }

    /// `WCORD_VIDEO_FILE=clip.mp4 cargo test -p wcord-core decodes_a_real_mp4 -- --ignored`
    #[test]
    #[ignore = "needs WCORD_VIDEO_FILE with a real MP4"]
    fn decodes_a_real_mp4() {
        let path = std::env::var("WCORD_VIDEO_FILE").expect("WCORD_VIDEO_FILE");
        let slot: VideoSlot = Arc::new(Mutex::new(VideoShared::default()));
        let stop = AtomicBool::new(false);
        let paused = AtomicBool::new(false);
        let seek: Mutex<Option<f64>> = Mutex::new(None);
        let waker: Waker = Arc::new(|| {});
        decode_file(std::path::Path::new(&path), &stop, &paused, &seek, &AtomicU32::new(1000), &slot, &waker).expect("decode");
        let shared = slot.lock().unwrap();
        let frame = shared.frame.as_ref().expect("at least one frame");
        assert!(frame.width > 0 && frame.height > 0);
        assert_eq!(frame.rgba.len(), frame.width as usize * frame.height as usize * 4);
        assert!(frame.generation >= 1);
        assert!(
            (1.5..=2.6).contains(&shared.duration_sec),
            "container duration published, got {}s",
            shared.duration_sec
        );
        assert!(shared.position_sec > 1.5, "played to the end, position {}", shared.position_sec);
    }

    /// Seeking to 1 s before decoding a 2 s / 15 fps fixture yields
    /// roughly half the frames of a full decode.
    /// `WCORD_VIDEO_FILE=clip44.mp4 cargo test -p wcord-core seeks_in_a_real_mp4 -- --ignored`
    #[test]
    #[ignore = "needs WCORD_VIDEO_FILE with a real MP4 (2s, 15fps)"]
    fn seeks_in_a_real_mp4() {
        let path = std::env::var("WCORD_VIDEO_FILE").expect("WCORD_VIDEO_FILE");
        let slot: VideoSlot = Arc::new(Mutex::new(VideoShared::default()));
        let stop = AtomicBool::new(false);
        let paused = AtomicBool::new(false);
        let seek: Mutex<Option<f64>> = Mutex::new(Some(1.0));
        let waker: Waker = Arc::new(|| {});
        decode_file(std::path::Path::new(&path), &stop, &paused, &seek, &AtomicU32::new(1000), &slot, &waker).expect("decode");
        let shared = slot.lock().unwrap();
        let frame = shared.frame.as_ref().expect("at least one frame");
        assert!(
            frame.generation < 25,
            "seek skipped the first second of frames, decoded {} total",
            frame.generation
        );
        assert!(
            (0.5..=1.6).contains(&shared.position_sec),
            "position counts from the seek landing point: {}",
            shared.position_sec
        );
    }
}
