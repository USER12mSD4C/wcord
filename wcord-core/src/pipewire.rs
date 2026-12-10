//! Minimal libpipewire bindings for screen capture.
//!
//! The XDG desktop portal hands out a PipeWire file descriptor and node id
//! for the screen the user picked; a `pw_stream` connected to that node
//! delivers video frames. This module owns the PipeWire connection and the
//! stream, including the hand-encoded SPA format pod. Hand-written because
//! no PipeWire crate is vendored.

use std::collections::VecDeque;
use std::ffi::{c_void, CString};

#[repr(C)]
struct PwMainLoop {
    _private: [u8; 0],
}

#[repr(C)]
struct PwContext {
    _private: [u8; 0],
}

#[repr(C)]
struct PwCore {
    _private: [u8; 0],
}

#[repr(C)]
struct PwStream {
    _private: [u8; 0],
}

/// `struct spa_pod` header: size of the body, then the type.
#[repr(C)]
pub struct SpaPod {
    pub size: u32,
    pub type_: u32,
}

/// `struct spa_chunk`: valid region of a buffer.
#[repr(C)]
pub struct SpaChunk {
    pub offset: u32,
    pub size: u32,
    pub stride: i32,
    pub flags: i32,
}

/// `struct spa_data`: one memory plane of a buffer.
#[repr(C)]
pub struct SpaData {
    pub type_: u32,
    pub flags: u32,
    pub fd: i64,
    pub mapoffset: u32,
    pub maxsize: u32,
    pub data: *mut c_void,
    pub chunk: *mut SpaChunk,
}

/// `struct spa_buffer`: metadata plus data planes.
#[repr(C)]
pub struct SpaBuffer {
    pub n_metas: u32,
    pub n_datas: u32,
    pub metas: *mut c_void,
    pub datas: *mut SpaData,
}

/// `struct pw_buffer`: a buffer owned by a stream.
#[repr(C)]
pub struct PwBuffer {
    pub buffer: *mut SpaBuffer,
    pub user_data: *mut c_void,
    pub size: u64,
    pub requested: u64,
}

/// The subset of `struct pw_stream_events` we use (ABI order matters).
#[repr(C)]
struct PwStreamEvents {
    version: u32,
    destroy: Option<extern "C" fn(*mut c_void)>,
    state_changed: Option<extern "C" fn(*mut c_void, i32, i32, *const i8)>,
    control_info: Option<extern "C" fn(*mut c_void, u32, *const c_void)>,
    io_changed: Option<extern "C" fn(*mut c_void, u32, *mut c_void, u32)>,
    param_changed: Option<extern "C" fn(*mut c_void, u32, *const SpaPod)>,
    add_buffer: Option<extern "C" fn(*mut c_void, *mut PwBuffer)>,
    remove_buffer: Option<extern "C" fn(*mut c_void, *mut PwBuffer)>,
    process: Option<extern "C" fn(*mut c_void)>,
    drained: Option<extern "C" fn(*mut c_void)>,
    command: Option<extern "C" fn(*mut c_void, *const c_void)>,
    trigger_done: Option<extern "C" fn(*mut c_void)>,
}

#[link(name = "pipewire-0.3")]
extern "C" {
    fn pw_init(argc: *mut i32, argv: *mut *mut *mut i8);
    fn pw_deinit();
    fn pw_main_loop_new(props: *const c_void) -> *mut PwMainLoop;
    fn pw_main_loop_get_loop(main_loop: *mut PwMainLoop) -> *mut c_void;
    fn pw_main_loop_destroy(main_loop: *mut PwMainLoop);
    fn pw_context_new(loop_: *mut c_void, props: *mut c_void, user_data_size: usize) -> *mut PwContext;
    fn pw_context_connect(context: *mut PwContext, properties: *mut c_void, user_data_size: usize) -> *mut PwCore;
    fn pw_context_connect_fd(
        context: *mut PwContext,
        fd: i32,
        properties: *mut c_void,
        user_data_size: usize,
    ) -> *mut PwCore;
    fn pw_context_destroy(context: *mut PwContext);
    fn pw_core_disconnect(core: *mut PwCore);

    fn pw_loop_iterate(loop_: *mut c_void, timeout: i32) -> i32;
    fn pw_properties_new_string(s: *const i8) -> *mut c_void;
    fn pw_stream_new_simple(
        loop_: *mut c_void,
        name: *const i8,
        props: *mut c_void,
        events: *const PwStreamEvents,
        data: *mut c_void,
    ) -> *mut PwStream;
    fn pw_stream_connect(
        stream: *mut PwStream,
        direction: i32,
        target_id: u32,
        flags: u32,
        params: *const *const SpaPod,
        n_params: u32,
    ) -> i32;
    fn pw_stream_destroy(stream: *mut PwStream);
    fn pw_stream_dequeue_buffer(stream: *mut PwStream) -> *mut PwBuffer;
    fn pw_stream_queue_buffer(stream: *mut PwStream, buffer: *mut PwBuffer) -> i32;
    fn pw_stream_set_active(stream: *mut PwStream, active: bool) -> i32;
    fn pw_stream_get_node_id(stream: *mut PwStream) -> u32;
    fn pw_stream_trigger_process(stream: *mut PwStream);
}

// SPA constants, read from the installed headers.
const SPA_TYPE_ID: u32 = 3;
const SPA_TYPE_INT: u32 = 4;
const SPA_TYPE_RECTANGLE: u32 = 10;
const SPA_TYPE_FRACTION: u32 = 11;
const SPA_TYPE_OBJECT: u32 = 15;
const SPA_TYPE_OBJECT_FORMAT: u32 = 262147;
const SPA_TYPE_OBJECT_PARAM_BUFFERS: u32 = 262148;
const SPA_PARAM_ENUM_FORMAT: u32 = 3;
const SPA_PARAM_BUFFERS: u32 = 5;
const SPA_PARAM_BUFFERS_BUFFERS: u32 = 1;
const SPA_PARAM_BUFFERS_BLOCKS: u32 = 2;
const SPA_PARAM_BUFFERS_SIZE: u32 = 3;
const SPA_PARAM_BUFFERS_STRIDE: u32 = 4;
const SPA_FORMAT_MEDIA_TYPE: u32 = 1;
const SPA_FORMAT_MEDIA_SUBTYPE: u32 = 2;
const SPA_FORMAT_VIDEO_FORMAT: u32 = 131073;
const SPA_FORMAT_VIDEO_SIZE: u32 = 131075;
const SPA_FORMAT_VIDEO_FRAMERATE: u32 = 131076;
const SPA_MEDIA_TYPE_VIDEO: u32 = 2;
const SPA_MEDIA_SUBTYPE_RAW: u32 = 1;
const SPA_VIDEO_FORMAT_I420: u32 = 2;

const PW_DIRECTION_INPUT: i32 = 0;
const PW_DIRECTION_OUTPUT: i32 = 1;
const PW_STREAM_FLAG_AUTOCONNECT: u32 = 1;
const PW_STREAM_FLAG_MAP_BUFFERS: u32 = 4;
const PW_STREAM_FLAG_DRIVER: u32 = 8;
const PW_ID_ANY: u32 = u32::MAX;
const PW_VERSION_STREAM_EVENTS: u32 = 2;

/// Which side of the graph a stream is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamDirection {
    /// Consume frames from a source (screen capture).
    Capture,
    /// Produce frames into the graph (used by tests and previews).
    Source,
}

/// The negotiated video geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoFormat {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl VideoFormat {
    /// Bytes in one packed I420 frame.
    pub fn frame_size(&self) -> usize {
        (self.width as usize * self.height as usize * 3) / 2
    }
}

/// Builds SPA pods byte by byte, mirroring the variadic C macros.
///
/// A pod is an 8-byte header (`size`, `type`) followed by its body, and every
/// pod starts 8-byte aligned. An object pod's body is an id pod followed by
/// property pods (`key`, `flags`, value pod).
#[derive(Default)]
struct PodBuilder {
    data: Vec<u8>,
}

impl PodBuilder {
    fn align8(&mut self) {
        while self.data.len() % 8 != 0 {
            self.data.push(0);
        }
    }

    fn pod_begin(&mut self, type_: u32) -> usize {
        self.align8();
        let start = self.data.len();
        self.data.extend_from_slice(&0u32.to_ne_bytes());
        self.data.extend_from_slice(&type_.to_ne_bytes());
        start
    }

    fn pod_end(&mut self, start: usize) {
        let size = (self.data.len() - start - 8) as u32;
        self.data[start..start + 4].copy_from_slice(&size.to_ne_bytes());
        self.align8();
    }

    fn pod_u32(&mut self, type_: u32, value: u32) {
        let start = self.pod_begin(type_);
        self.data.extend_from_slice(&value.to_ne_bytes());
        self.pod_end(start);
    }

    fn object_begin(&mut self, object_type: u32, id: u32) -> usize {
        let start = self.pod_begin(SPA_TYPE_OBJECT);
        self.data.extend_from_slice(&object_type.to_ne_bytes());
        self.data.extend_from_slice(&id.to_ne_bytes());
        start
    }

    fn prop_begin(&mut self, key: u32) {
        self.align8();
        self.data.extend_from_slice(&key.to_ne_bytes());
        self.data.extend_from_slice(&0u32.to_ne_bytes());
    }

    fn prop_id(&mut self, key: u32, value: u32) {
        self.prop_begin(key);
        self.pod_u32(SPA_TYPE_ID, value);
    }

    fn prop_int(&mut self, key: u32, value: i32) {
        self.prop_begin(key);
        self.pod_u32(SPA_TYPE_INT, value as u32);
    }

    fn prop_rectangle(&mut self, key: u32, width: u32, height: u32) {
        self.prop_begin(key);
        let start = self.pod_begin(SPA_TYPE_RECTANGLE);
        self.data.extend_from_slice(&width.to_ne_bytes());
        self.data.extend_from_slice(&height.to_ne_bytes());
        self.pod_end(start);
    }

    fn prop_fraction(&mut self, key: u32, num: u32, denom: u32) {
        self.prop_begin(key);
        let start = self.pod_begin(SPA_TYPE_FRACTION);
        self.data.extend_from_slice(&num.to_ne_bytes());
        self.data.extend_from_slice(&denom.to_ne_bytes());
        self.pod_end(start);
    }

    /// A `SPA_TYPE_OBJECT_Format` enum-format pod for raw I420 video.
    fn video_format(format: VideoFormat) -> Vec<u8> {
        let mut builder = Self::default();
        let object = builder.object_begin(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_ENUM_FORMAT);
        builder.prop_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
        builder.prop_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
        builder.prop_id(SPA_FORMAT_VIDEO_FORMAT, SPA_VIDEO_FORMAT_I420);
        builder.prop_rectangle(SPA_FORMAT_VIDEO_SIZE, format.width, format.height);
        builder.prop_fraction(SPA_FORMAT_VIDEO_FRAMERATE, format.fps, 1);
        builder.pod_end(object);
        builder.data
    }

    /// A `SPA_TYPE_OBJECT_ParamBuffers` pod sized for one I420 frame.
    fn video_buffers(format: VideoFormat) -> Vec<u8> {
        let mut builder = Self::default();
        let object = builder.object_begin(SPA_TYPE_OBJECT_PARAM_BUFFERS, SPA_PARAM_BUFFERS);
        builder.prop_int(SPA_PARAM_BUFFERS_BUFFERS, 4);
        builder.prop_int(SPA_PARAM_BUFFERS_BLOCKS, 1);
        builder.prop_int(SPA_PARAM_BUFFERS_SIZE, format.frame_size() as i32);
        builder.prop_int(SPA_PARAM_BUFFERS_STRIDE, format.width as i32);
        builder.pod_end(object);
        builder.data
    }
}

enum StreamRole {
    Capture {
        frames: VecDeque<Vec<u8>>,
        max_queued: usize,
    },
    Source {
        format: VideoFormat,
        produced: u64,
        limit: u64,
    },
}

/// State shared with the C callbacks through the stream's user data pointer.
struct StreamContext {
    stream: *mut PwStream,
    role: StreamRole,
    state: i32,
    error: Option<String>,
    frames_received: u64,
}

extern "C" fn on_state_changed(data: *mut c_void, _old: i32, state: i32, error: *const i8) {
    let context = unsafe { &mut *(data as *mut StreamContext) };
    context.state = state;
    if !error.is_null() {
        let message = unsafe { std::ffi::CStr::from_ptr(error) }.to_string_lossy().to_string();
        if !message.is_empty() {
            context.error = Some(message);
        }
    }
}

extern "C" fn on_process(data: *mut c_void) {
    let context = unsafe { &mut *(data as *mut StreamContext) };
    // The stream pointer is only needed for the buffer calls, and those are
    // dispatched from the same object that owns this context.
    let stream = context.stream;
    if stream.is_null() {
        return;
    }
    match &mut context.role {
        StreamRole::Capture { frames, max_queued } => loop {
            let buffer = unsafe { pw_stream_dequeue_buffer(stream) };
            if buffer.is_null() {
                break;
            }
            unsafe {
                let spa_buffer = &*(*buffer).buffer;
                if spa_buffer.n_datas > 0 && !spa_buffer.datas.is_null() {
                    let plane = &*spa_buffer.datas;
                    if !plane.data.is_null() && !plane.chunk.is_null() {
                        let chunk = &*plane.chunk;
                        let offset = chunk.offset as usize;
                        let size = chunk.size as usize;
                        if size > 0 && offset + size <= plane.maxsize as usize {
                            let bytes = std::slice::from_raw_parts(
                                (plane.data as *const u8).add(offset),
                                size,
                            );
                            frames.push_back(bytes.to_vec());
                            if frames.len() > *max_queued {
                                frames.pop_front();
                            }
                            context.frames_received += 1;
                        }
                    }
                }
                pw_stream_queue_buffer(stream, buffer);
            }
        },
        StreamRole::Source { format, produced, limit } => {
            if *produced >= *limit {
                return;
            }
            let buffer = unsafe { pw_stream_dequeue_buffer(stream) };
            if buffer.is_null() {
                return;
            }
            unsafe {
                let spa_buffer = &*(*buffer).buffer;
                if spa_buffer.n_datas > 0 && !spa_buffer.datas.is_null() {
                    let plane = &mut *spa_buffer.datas;
                    if !plane.data.is_null() && !plane.chunk.is_null() {
                        let frame_size = format.frame_size();
                        let size = frame_size.min(plane.maxsize as usize);
                        let chunk = &mut *plane.chunk;
                        chunk.offset = 0;
                        chunk.size = size as u32;
                        chunk.stride = format.width as i32;
                        // A moving diagonal gradient, enough to prove data flows.
                        let pixels = std::slice::from_raw_parts_mut(
                            plane.data as *mut u8,
                            size,
                        );
                        for (index, byte) in pixels.iter_mut().enumerate() {
                            *byte = ((index as u64 + *produced * 7) % 256) as u8;
                        }
                    }
                }
                pw_stream_queue_buffer(stream, buffer);
            }
            *produced += 1;
            // Driving the graph: ask for the next cycle while frames are wanted.
            if *produced < *limit {
                unsafe { pw_stream_trigger_process(stream) };
            }
        }
    }
}

static EVENTS: PwStreamEvents = PwStreamEvents {
    version: PW_VERSION_STREAM_EVENTS,
    destroy: None,
    state_changed: Some(on_state_changed),
    control_info: None,
    io_changed: None,
    param_changed: None,
    add_buffer: None,
    remove_buffer: None,
    process: Some(on_process),
    drained: None,
    command: None,
    trigger_done: None,
};

/// The daemon connection shared by every stream made from it.
struct PwInner {
    main_loop: *mut PwMainLoop,
    context: *mut PwContext,
    core: *mut PwCore,
}

// The pointers are owned by this struct and only used from the thread that
// holds it.
unsafe impl Send for PwInner {}

impl PwInner {
    fn open(fd: Option<i32>) -> Result<Self, String> {
        unsafe {
            pw_init(std::ptr::null_mut(), std::ptr::null_mut());
            let main_loop = pw_main_loop_new(std::ptr::null());
            if main_loop.is_null() {
                return Err("pipewire: main loop".into());
            }
            let context = pw_context_new(pw_main_loop_get_loop(main_loop), std::ptr::null_mut(), 0);
            if context.is_null() {
                pw_main_loop_destroy(main_loop);
                return Err("pipewire: context".into());
            }
            let core = match fd {
                Some(fd) => pw_context_connect_fd(context, fd, std::ptr::null_mut(), 0),
                None => pw_context_connect(context, std::ptr::null_mut(), 0),
            };
            if core.is_null() {
                pw_context_destroy(context);
                pw_main_loop_destroy(main_loop);
                return Err("pipewire: could not connect to the daemon".into());
            }
            Ok(Self { main_loop, context, core })
        }
    }

    fn iterate(&self, timeout_ms: i32) -> i32 {
        unsafe { pw_loop_iterate(pw_main_loop_get_loop(self.main_loop), timeout_ms) }
    }
}

impl Drop for PwInner {
    fn drop(&mut self) {
        unsafe {
            pw_core_disconnect(self.core);
            pw_context_destroy(self.context);
            pw_main_loop_destroy(self.main_loop);
            pw_deinit();
        }
    }
}

/// A connection to the user's PipeWire daemon.
pub struct Pipewire {
    inner: std::sync::Arc<PwInner>,
}

impl Pipewire {
    /// Open a PipeWire connection to the default daemon.
    pub fn connect() -> Result<Self, String> {
        Ok(Self { inner: std::sync::Arc::new(PwInner::open(None)?) })
    }

    /// Open a PipeWire connection over a file descriptor, as handed out by
    /// the XDG portal's ScreenCast `OpenPipeWireRemote`. Takes ownership of
    /// the descriptor.
    pub fn connect_fd(fd: i32) -> Result<Self, String> {
        Ok(Self { inner: std::sync::Arc::new(PwInner::open(Some(fd))?) })
    }

    /// Create a raw I420 video stream.
    ///
    /// `target_id` is the node to consume from for a capture stream (as the
    /// portal reports it) or to link to for a source stream (tests link a
    /// source to a capture stream this way).
    pub fn video_stream(
        &mut self,
        name: &str,
        direction: StreamDirection,
        target_id: Option<u32>,
        format: VideoFormat,
    ) -> Result<VideoStream, String> {
        let loop_ = unsafe { pw_main_loop_get_loop(self.inner.main_loop) };
        let role = match direction {
            StreamDirection::Capture => StreamRole::Capture { frames: VecDeque::new(), max_queued: 4 },
            StreamDirection::Source => StreamRole::Source { format, produced: 0, limit: 120 },
        };
        let context = Box::new(StreamContext {
            stream: std::ptr::null_mut(),
            role,
            state: 0,
            error: None,
            frames_received: 0,
        });
        let context_ptr = Box::into_raw(context);
        let events = &EVENTS as *const PwStreamEvents;
        unsafe {
            let name = CString::new(name).map_err(|_| "pipewire: bad stream name".to_string())?;
            let props = pw_properties_new_string(
                b"media.type=Video\0media.category=Capture\0media.role=Screen\0".as_ptr() as *const i8,
            );
            let stream = pw_stream_new_simple(loop_, name.as_ptr(), props, events, context_ptr as *mut c_void);
            if stream.is_null() {
                drop(Box::from_raw(context_ptr));
                return Err("pipewire: stream".into());
            }
            (*context_ptr).stream = stream;
            let format_bytes = PodBuilder::video_format(format);
            let buffers_bytes = PodBuilder::video_buffers(format);
            let pods: [*const SpaPod; 2] =
                [format_bytes.as_ptr() as *const SpaPod, buffers_bytes.as_ptr() as *const SpaPod];
            let direction_id = match direction {
                StreamDirection::Capture => PW_DIRECTION_INPUT,
                StreamDirection::Source => PW_DIRECTION_OUTPUT,
            };
            let (flags, target) = match direction {
                StreamDirection::Capture => (
                    PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS,
                    target_id.unwrap_or(PW_ID_ANY),
                ),
                // A source produces into the graph; it needs no link of its
                // own and drives the graph for its consumers.
                StreamDirection::Source => (PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_DRIVER, PW_ID_ANY),
            };
            let result = pw_stream_connect(stream, direction_id, target, flags, pods.as_ptr(), 2);
            if result < 0 {
                pw_stream_destroy(stream);
                drop(Box::from_raw(context_ptr));
                return Err(format!("pipewire: stream connect failed ({result})"));
            }
            Ok(VideoStream {
                pipewire: self.inner.clone(),
                stream,
                context: context_ptr,
                _pods: (format_bytes, buffers_bytes),
            })
        }
    }

    /// Wait for stream events for up to `timeout_ms` milliseconds.
    pub fn iterate(&mut self, timeout_ms: i32) -> i32 {
        self.inner.iterate(timeout_ms)
    }
}

/// A running `pw_stream`, kept alive by a share of its `Pipewire` connection.
pub struct VideoStream {
    pipewire: std::sync::Arc<PwInner>,
    stream: *mut PwStream,
    context: *mut StreamContext,
    // The pods are referenced by PipeWire during negotiation; keep them alive.
    _pods: (Vec<u8>, Vec<u8>),
}

unsafe impl Send for VideoStream {}

impl VideoStream {
    /// The node id of this stream in the graph.
    pub fn node_id(&self) -> u32 {
        unsafe { pw_stream_get_node_id(self.stream) }
    }

    /// The stream state (0 = error, 1 = unconnected, 2 = connecting,
    /// 3 = paused, 4 = streaming).
    pub fn state(&self) -> i32 {
        unsafe { (*self.context).state }
    }

    /// The last error reported by PipeWire, if any.
    pub fn error(&self) -> Option<String> {
        unsafe { (*self.context).error.clone() }
    }

    /// Number of frames the process callback has handled.
    pub fn frames(&self) -> u64 {
        unsafe { (*self.context).frames_received }
    }

    /// Take the oldest captured frame, if one is queued.
    pub fn next_frame(&mut self) -> Option<Vec<u8>> {
        match unsafe { &mut (*self.context).role } {
            StreamRole::Capture { frames, .. } => frames.pop_front(),
            StreamRole::Source { .. } => None,
        }
    }

    /// Pump events, returning the number of dispatched events.
    pub fn iterate(&mut self, timeout_ms: i32) -> i32 {
        self.pipewire.iterate(timeout_ms)
    }

    /// Ask a driving source stream to run one graph cycle.
    pub fn trigger_process(&mut self) {
        unsafe { pw_stream_trigger_process(self.stream) }
    }

    /// Stop producing or consuming data.
    pub fn set_active(&mut self, active: bool) -> bool {
        unsafe { pw_stream_set_active(self.stream, active) >= 0 }
    }
}

impl Drop for VideoStream {
    fn drop(&mut self) {
        unsafe {
            pw_stream_destroy(self.stream);
            drop(Box::from_raw(self.context));
        }
        // The connection share and the pods are dropped afterwards by the
        // field drop glue.
        let _ = &self._pods;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i420_frame_size_matches_planes() {
        let format = VideoFormat { width: 320, height: 240, fps: 30 };
        assert_eq!(format.frame_size(), 320 * 240 + 2 * 160 * 120);
    }

    #[test]
    fn video_format_pod_is_well_formed() {
        let bytes = PodBuilder::video_format(VideoFormat { width: 1280, height: 720, fps: 30 });
        assert_eq!(bytes.len() % 8, 0);
        let pod = unsafe { &*(bytes.as_ptr() as *const SpaPod) };
        assert_eq!(pod.type_, SPA_TYPE_OBJECT);
        assert_eq!(pod.size as usize, bytes.len() - 8);
        // Body: object type, then the enum-format param id.
        let object_type = u32::from_ne_bytes(bytes[8..12].try_into().unwrap());
        let id = u32::from_ne_bytes(bytes[12..16].try_into().unwrap());
        assert_eq!(object_type, SPA_TYPE_OBJECT_FORMAT);
        assert_eq!(id, SPA_PARAM_ENUM_FORMAT);
        assert_eq!(bytes.len(), 136);
        // Width and height appear in the rectangle property.
        let needle: Vec<u8> = [1280u32, 720u32].iter().flat_map(|v| v.to_ne_bytes()).collect();
        assert!(bytes.windows(needle.len()).any(|window| window == needle));
    }

    #[test]
    #[ignore = "uses the local PipeWire daemon"]
    fn video_stream_carries_frames_between_streams() {
        let mut pipewire = Pipewire::connect().expect("connect");
        let format = VideoFormat { width: 320, height: 240, fps: 30 };
        let mut source = pipewire
            .video_stream("wcord-test-source", StreamDirection::Source, None, format)
            .expect("source");
        // Let the source node appear in the registry before linking to it.
        for _ in 0..10 {
            source.iterate(20);
        }
        let source_id = source.node_id();
        assert_ne!(source_id, 0);
        let mut capture = pipewire
            .video_stream("wcord-test-capture", StreamDirection::Capture, Some(source_id), format)
            .expect("capture");

        source.set_active(true);
        capture.set_active(true);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut frame = None;
        while std::time::Instant::now() < deadline && frame.is_none() {
            // Nothing in this test drives the graph but the source itself.
            source.trigger_process();
            source.iterate(50);
            capture.iterate(50);
            frame = capture.next_frame();
        }
        let frame = frame.expect("a captured frame");
        assert_eq!(frame.len(), format.frame_size());
        assert!(frame.iter().any(|byte| *byte != 0), "frame carries data");
        assert!(capture.state() >= 3, "capture stream negotiated (state {})", capture.state());
    }

    /// Captured PipeWire frames survive the raw I420 -> H264 encoder path.
    #[test]
    #[ignore = "uses the local PipeWire daemon and ffmpeg"]
    fn pipewire_frames_encode_to_h264() {
        use crate::video_tx::H264Encoder;
        use std::io::Write;

        let mut pipewire = Pipewire::connect().expect("connect");
        let format = VideoFormat { width: 320, height: 240, fps: 30 };
        let mut source = pipewire
            .video_stream("wcord-test-source", StreamDirection::Source, None, format)
            .expect("source");
        for _ in 0..10 {
            source.iterate(20);
        }
        let source_id = source.node_id();
        let mut capture = pipewire
            .video_stream("wcord-test-capture", StreamDirection::Capture, Some(source_id), format)
            .expect("capture");
        let (mut encoder, mut stdin) =
            H264Encoder::spawn_raw(format.width, format.height, format.fps).expect("encoder");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut encoded = 0;
        while std::time::Instant::now() < deadline && encoded < 3 {
            source.trigger_process();
            source.iterate(20);
            capture.iterate(20);
            while let Some(frame) = capture.next_frame() {
                stdin.write_all(&frame).expect("write frame");
                encoded += 1;
            }
        }
        drop(stdin);
        assert!(encoded >= 3, "captured {encoded} frames");
        let mut units = Vec::new();
        while let Some(unit) = encoder.next_nal() {
            units.push(unit);
        }
        assert!(units.iter().any(|unit| unit[0] & 0x1F == 7), "SPS");
        assert!(units.iter().any(|unit| unit[0] & 0x1F == 5), "IDR");
    }

    /// The portal hands out a socket fd; the daemon's own socket is the
    /// same kind of descriptor, so this exercises the fd connection path.
    #[test]
    #[ignore = "connects to the local PipeWire daemon"]
    fn connects_over_a_file_descriptor() {
        use std::os::fd::IntoRawFd;

        let runtime = std::env::var("XDG_RUNTIME_DIR").expect("XDG_RUNTIME_DIR");
        let socket = std::os::unix::net::UnixStream::connect(format!("{runtime}/pipewire-0"))
            .expect("daemon socket");
        let mut pipewire = Pipewire::connect_fd(socket.into_raw_fd()).expect("connect_fd");
        let stream = pipewire
            .video_stream(
                "wcord-test-fd-source",
                StreamDirection::Source,
                None,
                VideoFormat { width: 160, height: 120, fps: 15 },
            )
            .expect("stream over fd");
        assert_ne!(stream.node_id(), 0, "stream created on the fd connection");
    }

    #[test]
    #[ignore = "connects to the local PipeWire daemon"]
    fn connects_to_the_pipewire_daemon() {
        let pipewire = Pipewire::connect().expect("connect");
        drop(pipewire);
    }
}
