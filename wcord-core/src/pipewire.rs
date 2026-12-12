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
const SPA_VIDEO_FORMAT_RGBX: u32 = 7;
const SPA_VIDEO_FORMAT_BGRX: u32 = 8;
const SPA_VIDEO_FORMAT_XRGB: u32 = 9;
const SPA_VIDEO_FORMAT_XBGR: u32 = 10;
const SPA_VIDEO_FORMAT_RGBA: u32 = 11;
const SPA_VIDEO_FORMAT_BGRA: u32 = 12;
const SPA_VIDEO_FORMAT_ARGB: u32 = 13;
const SPA_VIDEO_FORMAT_ABGR: u32 = 14;
const SPA_VIDEO_FORMAT_RGB: u32 = 15;
const SPA_VIDEO_FORMAT_BGR: u32 = 16;
const SPA_TYPE_CHOICE: u32 = 19;
const SPA_CHOICE_ENUM: u32 = 3;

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

    /// A choice property: `SPA_TYPE_CHOICE` (Enum) wrapping Id values.
    /// The first value is the default; the node picks one it supports.
    fn prop_choice_ids(&mut self, key: u32, values: &[u32]) {
        self.prop_begin(key);
        let start = self.pod_begin(SPA_TYPE_CHOICE);
        self.data.extend_from_slice(&SPA_CHOICE_ENUM.to_ne_bytes());
        self.data.extend_from_slice(&0u32.to_ne_bytes()); // flags
        // Child pod header describing each value element.
        self.data.extend_from_slice(&4u32.to_ne_bytes());
        self.data.extend_from_slice(&SPA_TYPE_ID.to_ne_bytes());
        for value in values {
            self.data.extend_from_slice(&value.to_ne_bytes());
        }
        self.pod_end(start);
    }

    /// Enum-format pod offering several raw layouts. Portal screen nodes
    /// commonly offer only BGRx/BGRA (not I420), so a capture must accept
    /// what the node has and convert; see `planes_to_i420`.
    fn video_format_choice(format: VideoFormat) -> Vec<u8> {
        let mut builder = Self::default();
        let object = builder.object_begin(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_ENUM_FORMAT);
        builder.prop_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
        builder.prop_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
        builder.prop_choice_ids(
            SPA_FORMAT_VIDEO_FORMAT,
            &[
                SPA_VIDEO_FORMAT_BGRX,
                SPA_VIDEO_FORMAT_BGRA,
                SPA_VIDEO_FORMAT_RGBX,
                SPA_VIDEO_FORMAT_RGBA,
                SPA_VIDEO_FORMAT_XBGR,
                SPA_VIDEO_FORMAT_XRGB,
                SPA_VIDEO_FORMAT_ABGR,
                SPA_VIDEO_FORMAT_ARGB,
                SPA_VIDEO_FORMAT_I420,
                SPA_VIDEO_FORMAT_BGR,
                SPA_VIDEO_FORMAT_RGB,
            ],
        );
        builder.prop_rectangle(SPA_FORMAT_VIDEO_SIZE, format.width, format.height);
        builder.prop_fraction(SPA_FORMAT_VIDEO_FRAMERATE, format.fps, 1);
        builder.pod_end(object);
        builder.data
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
        // Portal nodes may deliver packed 32-bit pixels (4 bytes/px), larger
        // than packed I420: ask for enough room for either layout.
        let want = format.frame_size().max(format.width as usize * format.height as usize * 4);
        builder.prop_int(SPA_PARAM_BUFFERS_SIZE, want as i32);
        builder.prop_int(SPA_PARAM_BUFFERS_STRIDE, format.width as i32);
        builder.pod_end(object);
        builder.data
    }
}

/// Byte offsets (R, G, B) and bytes-per-pixel for packed RGB layouts.
/// Names follow GStreamer memory order (BGRx = [B, G, R, x] in memory).
fn packed_rgb_offsets(format: u32) -> Option<(usize, usize, usize, usize)> {
    Some(match format {
        SPA_VIDEO_FORMAT_RGBX | SPA_VIDEO_FORMAT_RGBA => (0, 1, 2, 4),
        SPA_VIDEO_FORMAT_BGRX | SPA_VIDEO_FORMAT_BGRA => (2, 1, 0, 4),
        SPA_VIDEO_FORMAT_XRGB | SPA_VIDEO_FORMAT_ARGB => (1, 2, 3, 4),
        SPA_VIDEO_FORMAT_XBGR | SPA_VIDEO_FORMAT_ABGR => (3, 2, 1, 4),
        SPA_VIDEO_FORMAT_RGB => (0, 1, 2, 3),
        SPA_VIDEO_FORMAT_BGR => (2, 1, 0, 3),
        _ => return None,
    })
}

fn copy_plane_rows(dst: &mut [u8], src: &[u8], stride: usize, row_bytes: usize, rows: usize) -> bool {
    if stride == 0 || rows == 0 {
        return false;
    }
    if src.len() < stride * (rows - 1) + row_bytes || dst.len() < row_bytes * rows {
        return false;
    }
    for row in 0..rows {
        dst[row * row_bytes..(row + 1) * row_bytes]
            .copy_from_slice(&src[row * stride..row * stride + row_bytes]);
    }
    true
}

/// Convert one captured buffer (any negotiated layout, possibly strided or
/// multi-plane dma-buf) into packed I420 of exactly `width*height*3/2`
/// bytes, which is what the H264 encoder's stdin expects.
fn planes_to_i420(
    format: u32,
    width: u32,
    height: u32,
    planes: &[(i32, &[u8])],
) -> Option<Vec<u8>> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || planes.is_empty() {
        return None;
    }
    let mut out = vec![0u8; w * h * 3 / 2];
    let (y_dst, rest) = out.split_at_mut(w * h);
    let (u_dst, v_dst) = rest.split_at_mut(w * h / 4);
    if format == SPA_VIDEO_FORMAT_I420 {
        let cw = w.div_ceil(2);
        let ch = h.div_ceil(2);
        let stride_of = |index: usize, fallback: usize| {
            let stride = planes.get(index).map(|(stride, _)| *stride).unwrap_or(0);
            if stride > 0 { stride as usize } else { fallback }
        };
        let ok = if planes.len() >= 3 {
            copy_plane_rows(y_dst, planes[0].1, stride_of(0, w), w, h)
                && copy_plane_rows(u_dst, planes[1].1, stride_of(1, cw), cw, ch)
                && copy_plane_rows(v_dst, planes[2].1, stride_of(2, cw), cw, ch)
        } else {
            let data = planes[0].1;
            let ys = stride_of(0, w);
            let cs = if ys >= 2 { ys / 2 } else { cw };
            let u_off = ys * h;
            let v_off = u_off + cs * ch;
            if data.len() < v_off + cs * ch {
                false
            } else {
                copy_plane_rows(y_dst, data, ys, w, h)
                    && copy_plane_rows(u_dst, &data[u_off..], cs, cw, ch)
                    && copy_plane_rows(v_dst, &data[v_off..], cs, cw, ch)
            }
        };
        return ok.then_some(out);
    }
    let (ro, go, bo, bpp) = packed_rgb_offsets(format)?;
    let (stride, data) = planes[0];
    let stride = if stride > 0 { stride as usize } else { w * bpp };
    let pixel = |x: usize, y: usize| -> Option<(i32, i32, i32)> {
        let base = y * stride + x * bpp;
        let need = base + bpp.max(ro + 1).max(go + 1).max(bo + 1);
        if need > data.len() {
            return None;
        }
        Some((data[base + ro] as i32, data[base + go] as i32, data[base + bo] as i32))
    };
    let clamp = |v: i32| v.clamp(0, 255) as u8;
    for y in 0..h {
        for x in 0..w {
            let (r, g, b) = pixel(x, y)?;
            y_dst[y * w + x] = clamp(((66 * r + 129 * g + 25 * b + 128) >> 8) + 16);
        }
    }
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    for cy in 0..ch {
        for cx in 0..cw {
            let (mut r, mut g, mut b, mut n) = (0i32, 0i32, 0i32, 0i32);
            for dy in 0..2usize {
                for dx in 0..2usize {
                    if let Some((pr, pg, pb)) = pixel((cx * 2 + dx).min(w - 1), (cy * 2 + dy).min(h - 1)) {
                        r += pr;
                        g += pg;
                        b += pb;
                        n += 1;
                    }
                }
            }
            if n == 0 {
                return None;
            }
            let (r, g, b) = (r / n, g / n, b / n);
            u_dst[cy * cw + cx] = clamp(((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128);
            v_dst[cy * cw + cx] = clamp(((112 * r - 94 * g - 18 * b + 128) >> 8) + 128);
        }
    }
    Some(out)
}

/// Parse a negotiated EnumFormat pod into `(video_format, width, height)`.
/// Bounds-checked; returns `None` for anything unexpected.
fn parse_format_pod(bytes: &[u8]) -> Option<(u32, u32, u32)> {
    let rd = |off: usize| -> Option<u32> {
        bytes.get(off..off + 4).map(|b| u32::from_ne_bytes(b.try_into().unwrap()))
    };
    let total = rd(0)? as usize + 8;
    if total < 16 || total > bytes.len() || rd(4)? != SPA_TYPE_OBJECT {
        return None;
    }
    let (mut format, mut width, mut height) = (None, None, None);
    let mut off = 16usize;
    while off + 16 <= total {
        let key = rd(off)?;
        let voff = off + 8;
        let vsize = rd(voff)? as usize;
        let vtype = rd(voff + 4)?;
        let vbody = voff + 8;
        if key == SPA_FORMAT_VIDEO_FORMAT && vtype == SPA_TYPE_ID {
            format = rd(vbody);
        } else if key == SPA_FORMAT_VIDEO_SIZE && vtype == SPA_TYPE_RECTANGLE {
            width = rd(vbody).map(|v| v as i32 as u32);
            height = rd(vbody + 4).map(|v| v as i32 as u32);
        }
        let next = voff + 8 + vsize;
        off = (next + 7) & !7;
    }
    Some((format?, width?, height?))
}

enum StreamRole {
    Capture {
        frames: VecDeque<Vec<u8>>,
        max_queued: usize,
        format: VideoFormat,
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
    /// `(format, width, height)` from the negotiated EnumFormat param.
    negotiated: Option<(u32, u32, u32)>,
}

extern "C" fn on_param_changed(data: *mut c_void, id: u32, pod: *const SpaPod) {
    if pod.is_null() || id != SPA_PARAM_ENUM_FORMAT {
        return;
    }
    let context = unsafe { &mut *(data as *mut StreamContext) };
    let header = unsafe { &*pod };
    let len = header.size as usize + 8;
    if len == 8 || len > 4096 {
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(pod as *const u8, len) };
    if let Some(parsed) = parse_format_pod(bytes) {
        if context.negotiated != Some(parsed) {
            log::debug!("pipewire: negotiated format {} at {}x{}", parsed.0, parsed.1, parsed.2);
            context.negotiated = Some(parsed);
        }
    }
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
    let negotiated = context.negotiated;
    match &mut context.role {
        StreamRole::Capture { frames, max_queued, format } => loop {
            let buffer = unsafe { pw_stream_dequeue_buffer(stream) };
            if buffer.is_null() {
                break;
            }
            unsafe {
                let spa_buffer = &*(*buffer).buffer;
                if spa_buffer.n_datas > 0 && !spa_buffer.datas.is_null() {
                    let n_datas = (spa_buffer.n_datas as usize).min(4);
                    let mut planes: Vec<(i32, &[u8])> = Vec::with_capacity(n_datas);
                    for index in 0..n_datas {
                        let plane = &*spa_buffer.datas.add(index);
                        if plane.data.is_null() || plane.chunk.is_null() {
                            continue;
                        }
                        let chunk = &*plane.chunk;
                        let offset = chunk.offset as usize;
                        let size = chunk.size as usize;
                        if size == 0 || offset + size > plane.maxsize as usize {
                            continue;
                        }
                        let bytes = std::slice::from_raw_parts(
                            (plane.data as *const u8).add(offset),
                            size,
                        );
                        planes.push((chunk.stride, bytes));
                    }
                    let (fmt, pw, ph) = negotiated.unwrap_or((SPA_VIDEO_FORMAT_I420, format.width, format.height));
                    if let Some(packed) = planes_to_i420(fmt, pw, ph, &planes) {
                        frames.push_back(packed);
                        if frames.len() > *max_queued {
                            frames.pop_front();
                        }
                        context.frames_received += 1;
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
    param_changed: Some(on_param_changed),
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
            StreamDirection::Capture => StreamRole::Capture { frames: VecDeque::new(), max_queued: 4, format },
            StreamDirection::Source => StreamRole::Source { format, produced: 0, limit: 120 },
        };
        let context = Box::new(StreamContext {
            stream: std::ptr::null_mut(),
            role,
            state: 0,
            error: None,
            frames_received: 0,
            negotiated: None,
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
            let format_bytes = match direction {
                // Capture must accept the node's layout (often BGRx-only).
                StreamDirection::Capture => PodBuilder::video_format_choice(format),
                StreamDirection::Source => PodBuilder::video_format(format),
            };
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
    fn choice_format_pod_is_well_formed_and_parses_back() {
        // The plain pod parses to its format/size.
        let plain = PodBuilder::video_format(VideoFormat { width: 640, height: 360, fps: 30 });
        assert_eq!(parse_format_pod(&plain), Some((SPA_VIDEO_FORMAT_I420, 640, 360)));
        // Garbage is rejected, not panicked on.
        assert_eq!(parse_format_pod(&[]), None);
        assert_eq!(parse_format_pod(&[7u8; 64]), None);
        // The choice pod is a well-formed object pod.
        let choice = PodBuilder::video_format_choice(VideoFormat { width: 1920, height: 1080, fps: 60 });
        assert_eq!(choice.len() % 8, 0);
        let pod = unsafe { &*(choice.as_ptr() as *const SpaPod) };
        assert_eq!(pod.type_, SPA_TYPE_OBJECT);
        assert_eq!(pod.size as usize, choice.len() - 8);
    }

    #[test]
    fn strided_i420_becomes_packed() {
        // 4x2 I420 with Y stride 8 (padded), chroma stride 4.
        let mut y = vec![0xEEu8; 16];
        for row in 0..2 {
            y[row * 8..row * 8 + 4].copy_from_slice(&[10, 20, 30, 40]);
        }
        let mut u = vec![0xEEu8; 4];
        u[..2].copy_from_slice(&[100, 110]);
        let mut v = vec![0xEEu8; 4];
        v[..2].copy_from_slice(&[200, 210]);
        let packed = planes_to_i420(SPA_VIDEO_FORMAT_I420, 4, 2, &[(8, &y), (4, &u), (4, &v)]).unwrap();
        assert_eq!(packed.len(), 4 * 2 * 3 / 2);
        assert_eq!(&packed[0..4], &[10, 20, 30, 40]);
        assert_eq!(&packed[4..8], &[10, 20, 30, 40]);
        assert_eq!(&packed[8..10], &[100, 110]);
        assert_eq!(&packed[10..12], &[200, 210]);
        // Single-plane strided I420.
        let mut single = vec![0xEEu8; 8 * 2 + 4 * 1 + 4 * 1];
        single[..16].copy_from_slice(&y);
        single[16..20].copy_from_slice(&u);
        single[20..24].copy_from_slice(&v);
        let packed1 = planes_to_i420(SPA_VIDEO_FORMAT_I420, 4, 2, &[(8, &single)]).unwrap();
        assert_eq!(packed1, packed);
        // Truncated planes are rejected.
        assert!(planes_to_i420(SPA_VIDEO_FORMAT_I420, 4, 2, &[(8, &y[..4])]).is_none());
        assert!(planes_to_i420(999, 4, 2, &[(0, &y)]).is_none());
    }

    #[test]
    fn bgrx_pixels_convert_to_i420() {
        // 2x2 solid red in BGRx memory order [B,G,R,x] = [0,0,255,255].
        let px = [0u8, 0, 255, 255];
        let frame: Vec<u8> = px.iter().copied().cycle().take(4 * 4).collect();
        let packed = planes_to_i420(SPA_VIDEO_FORMAT_BGRX, 2, 2, &[(8, &frame)]).unwrap();
        assert_eq!(packed.len(), 6);
        // BT.601 limited: pure red -> Y=82? R=255: Y=((66*255+128)>>8)+16 = 82.
        assert!(packed[..4].iter().all(|v| *v == 82), "Y plane: {:?}", &packed[..4]);
        // U for red ~90, V ~240.
        assert!(packed[4] > 80 && packed[4] < 100, "U={}", packed[4]);
        assert!(packed[5] > 230, "V={}", packed[5]);
        // Strided BGRA with padding converts identically.
        let mut padded = vec![0xEEu8; 32];
        for row in 0..2 {
            padded[row * 16..row * 16 + 8].copy_from_slice(&frame[row * 8..row * 8 + 8]);
        }
        let bgra = planes_to_i420(SPA_VIDEO_FORMAT_BGRA, 2, 2, &[(16, &padded)]).unwrap();
        assert_eq!(bgra, packed);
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
