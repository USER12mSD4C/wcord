//! Shared PulseAudio simple-API bindings (voice and media playback).

#[repr(C)]
pub(crate) struct PaSimple {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct PaSampleSpec {
    pub format: i32,
    pub rate: u32,
    pub channels: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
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

/// `pa_simple_new` with a deadline: the connect is synchronous and can
/// block indefinitely against a hung audio server, freezing whichever
/// worker thread called it. Runs on a helper thread; on timeout the
/// caller gets None and the helper frees the late stream itself.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pa_simple_new_timeout(
    name: &str,
    dir: i32,
    dev: Option<&str>,
    stream_name: &str,
    spec: &PaSampleSpec,
    map: &PaChannelMap,
    timeout: std::time::Duration,
) -> Option<*mut PaSimple> {
    let (tx, rx) = std::sync::mpsc::channel::<usize>();
    let name = name.to_string();
    let dev = dev.map(str::to_string);
    let stream_name = stream_name.to_string();
    let spec = *spec;
    let map = *map;
    std::thread::Builder::new()
        .name("wcord-pa-open".into())
        .spawn(move || unsafe {
            let c_name = std::ffi::CString::new(name).unwrap_or_default();
            let c_dev = dev.and_then(|d| std::ffi::CString::new(d).ok());
            let c_stream = std::ffi::CString::new(stream_name).unwrap_or_default();
            let mut error = 0i32;
            let stream = pa_simple_new(
                std::ptr::null(),
                c_name.as_ptr(),
                dir,
                c_dev.as_ref().map(|d| d.as_ptr()).unwrap_or(std::ptr::null()),
                c_stream.as_ptr(),
                &spec,
                &map,
                std::ptr::null(),
                &mut error,
            );
            if stream.is_null() {
                let _ = tx.send(0);
            } else if tx.send(stream as usize).is_err() {
                pa_simple_free(stream);
            }
        })
        .ok()?;
    match rx.recv_timeout(timeout) {
        Ok(0) | Err(_) => None,
        Ok(ptr) => Some(ptr as *mut PaSimple),
    }
}
