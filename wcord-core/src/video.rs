//! Minimal video playback: libavformat demuxes, libavcodec decodes and
//! libswscale converts frames to RGBA for yhandi's image atlas.
//!
//! Decoding runs on its own thread and publishes the newest frame into a
//! shared slot; the UI reads whatever is current, so a slow frame never
//! backs up the decoder.

use crate::Waker;
use std::ffi::{c_void, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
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

/// Handle to the video decoding worker.
pub struct VideoPlayer {
    commands: Sender<VideoCommand>,
    events: Receiver<VideoEvent>,
    stop: Arc<AtomicBool>,
}

impl VideoPlayer {
    pub fn spawn(waker: Waker) -> Self {
        let (commands, command_rx) = channel();
        let (event_tx, events) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        std::thread::Builder::new()
            .name("wcord-video".into())
            .spawn(move || run_worker(command_rx, event_tx, worker_stop, waker))
            .expect("spawn video thread");
        Self { commands, events, stop }
    }

    /// Start a video; returns the slot the decoder publishes frames into.
    pub fn play(&self, url: String, name: String) -> VideoSlot {
        self.stop.store(true, Ordering::Relaxed);
        let slot: VideoSlot = Arc::new(Mutex::new(VideoShared::default()));
        let _ = self.commands.send(VideoCommand::Play { url, name, slot: slot.clone() });
        slot
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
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
    waker: Waker,
) {
    while let Ok(command) = commands.recv() {
        match command {
            VideoCommand::Play { url, name, slot } => {
                stop.store(false, Ordering::Relaxed);
                let _ = events.send(VideoEvent::Started { name });
                waker();
                let result = download(&url).and_then(|path| {
                    let result = decode_file(&path, &stop, &slot, &waker);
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

fn decode_file(path: &std::path::Path, stop: &AtomicBool, slot: &VideoSlot, waker: &Waker) -> Result<(), String> {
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
        };
        if avcodec_parameters_to_context(context, (*stream).codecpar) < 0 {
            return Err("could not copy codec parameters".into());
        }
        if avcodec_open2(context, codec, std::ptr::null_mut()) < 0 {
            return Err("could not open the video decoder".into());
        }
        if let Some(audio_stream) = audio_stream {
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

        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let read = av_read_frame(format, packet);
            if read < 0 {
                break;
            }
            if (*packet).stream_index == index {
                avcodec_send_packet(context, packet);
            } else if cleanup.audio_context.is_some() && (*packet).stream_index == audio_index {
                avcodec_send_packet(cleanup.audio_context.unwrap(), packet);
                while avcodec_receive_frame(cleanup.audio_context.unwrap(), audio_frame) >= 0 {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    play_audio_frame(&mut cleanup, audio_frame)?;
                }
            }
            av_packet_unref(packet);
            loop {
                let received = avcodec_receive_frame(context, frame);
                if received < 0 {
                    break;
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
                }
                waker();
                // Pace to the stream's frame rate, but never fall behind.
                next_frame_at += interval;
                let now = Instant::now();
                if next_frame_at > now {
                    std::thread::sleep(next_frame_at - now);
                } else if now - next_frame_at > Duration::from_millis(500) {
                    next_frame_at = now;
                }
            }
        }
        // Flush the decoder.
        avcodec_send_packet(context, std::ptr::null());
        loop {
            if avcodec_receive_frame(context, frame) < 0 {
                break;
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
}

/// Decode and play any audio file with libavformat/libavcodec: voice
/// messages, ogg, wav, m4a, flac - whatever ffmpeg can decode. Returns when
/// the file ends or `stop` is set.
pub fn play_audio_file(path: &std::path::Path, stop: &AtomicBool) -> Result<(), String> {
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
        let frame = av_frame_alloc();
        let packet = av_packet_alloc();
        if frame.is_null() || packet.is_null() {
            return Err("could not allocate audio buffers".into());
        }
        cleanup.audio_frame = Some(frame);
        cleanup.packet = Some(packet);

        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            if av_read_frame(format, packet) < 0 {
                break;
            }
            if (*packet).stream_index == index {
                avcodec_send_packet(context, packet);
                while avcodec_receive_frame(context, frame) >= 0 {
                    if stop.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    play_audio_frame(&mut cleanup, frame)?;
                }
            }
            av_packet_unref(packet);
        }
        avcodec_send_packet(context, std::ptr::null());
        while avcodec_receive_frame(context, frame) >= 0 {
            play_audio_frame(&mut cleanup, frame)?;
        }
        Ok(())
    }
}

/// Decode one audio frame, resample it to 48 kHz stereo S16 and write it to
/// PulseAudio. The stream is opened on the first frame.
fn play_audio_frame(cleanup: &mut DecoderCleanup, frame: *mut AVFrame) -> Result<(), String> {
    unsafe {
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
            let swr = swr_alloc();
            if swr.is_null() {
                return Err("could not allocate the resampler".into());
            }
            cleanup.swr = Some(swr);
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
            let input_layout = AVChannelLayout { order: 0, nb_channels: channels as i32, mask: 0, opaque: std::ptr::null_mut() };
            let output_layout = AVChannelLayout { order: 0, nb_channels: 2, mask: 0, opaque: std::ptr::null_mut() };
            av_opt_set_chlayout(swr as *mut c_void, b"in_chlayout\0".as_ptr() as *const i8, &input_layout, 0);
            av_opt_set_chlayout(swr as *mut c_void, b"out_chlayout\0".as_ptr() as *const i8, &output_layout, 0);
            av_opt_set_int(swr as *mut c_void, b"in_sample_rate\0".as_ptr() as *const i8, 48_000, 0);
            av_opt_set_int(swr as *mut c_void, b"out_sample_rate\0".as_ptr() as *const i8, 48_000, 0);
            av_opt_set_sample_fmt(swr as *mut c_void, b"in_sample_fmt\0".as_ptr() as *const i8, format, 0);
            av_opt_set_sample_fmt(swr as *mut c_void, b"out_sample_fmt\0".as_ptr() as *const i8, AV_SAMPLE_FMT_S16, 0);
            if swr_init(swr) < 0 {
                return Err("could not configure the audio resampler".into());
            }
        }
        let mut output = vec![0u8; 4096 * 2 * 2];
        let mut output_ptr = output.as_mut_ptr();
        let converted = swr_convert(
            cleanup.swr.unwrap(),
            &mut output_ptr,
            4096,
            (*frame).extended_data as *const *const u8,
            (*frame).nb_samples,
        );
        if converted > 0 {
            let mut error = 0i32;
            let bytes = converted as usize * 2 * 2;
            if crate::pulse::pa_simple_write(cleanup.audio_stream.unwrap(), output.as_ptr(), bytes, &mut error) < 0 {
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

    /// `WCORD_VIDEO_FILE=clip.mp4 cargo test -p wcord-core decodes_a_real_mp4 -- --ignored`
    #[test]
    #[ignore = "needs WCORD_VIDEO_FILE with a real MP4"]
    fn decodes_a_real_mp4() {
        let path = std::env::var("WCORD_VIDEO_FILE").expect("WCORD_VIDEO_FILE");
        let slot: VideoSlot = Arc::new(Mutex::new(VideoShared::default()));
        let stop = AtomicBool::new(false);
        let waker: Waker = Arc::new(|| {});
        decode_file(std::path::Path::new(&path), &stop, &slot, &waker).expect("decode");
        let shared = slot.lock().unwrap();
        let frame = shared.frame.as_ref().expect("at least one frame");
        assert!(frame.width > 0 && frame.height > 0);
        assert_eq!(frame.rgba.len(), frame.width as usize * frame.height as usize * 4);
        assert!(frame.generation >= 1);
    }
}
