//! Shared PulseAudio simple-API bindings (voice and media playback).

#[repr(C)]
pub(crate) struct PaSimple {
    _private: [u8; 0],
}

#[repr(C)]
pub(crate) struct PaSampleSpec {
    pub format: i32,
    pub rate: u32,
    pub channels: u8,
}

#[repr(C)]
pub(crate) struct PaChannelMap {
    pub channels: u8,
    pub map: [i32; 32],
}

#[repr(C)]
pub(crate) struct PaBufferAttr {
    pub maxlength: u32,
    pub tlength: u32,
    pub prebuf: u32,
    pub minreq: u32,
    pub fragsize: u32,
}

#[link(name = "pulse-simple")]
extern "C" {
    pub(crate) fn pa_simple_new(
        server: *const i8,
        name: *const i8,
        dir: i32,
        dev: *const i8,
        stream_name: *const i8,
        spec: *const PaSampleSpec,
        map: *const PaChannelMap,
        attr: *const PaBufferAttr,
        error: *mut i32,
    ) -> *mut PaSimple;
    pub(crate) fn pa_simple_write(
        stream: *mut PaSimple,
        data: *const u8,
        bytes: usize,
        error: *mut i32,
    ) -> i32;
    pub(crate) fn pa_simple_read(
        stream: *mut PaSimple,
        data: *mut u8,
        bytes: usize,
        error: *mut i32,
    ) -> i32;
    pub(crate) fn pa_simple_drain(stream: *mut PaSimple, error: *mut i32) -> i32;
    pub(crate) fn pa_simple_free(stream: *mut PaSimple);
}
