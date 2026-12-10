//! Minimal libpipewire bindings for screen capture.
//!
//! The XDG desktop portal hands out a PipeWire file descriptor and node id
//! for the screen the user picked; a `pw_stream` connected to that node
//! delivers video frames. This module owns the PipeWire connection; stream
//! setup builds on it. Hand-written because no PipeWire crate is vendored.

use std::ffi::c_void;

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

#[link(name = "pipewire-0.3")]
extern "C" {
    fn pw_init(argc: *mut i32, argv: *mut *mut *mut i8);
    fn pw_deinit();
    fn pw_main_loop_new(props: *const c_void) -> *mut PwMainLoop;
    fn pw_main_loop_get_loop(main_loop: *mut PwMainLoop) -> *mut c_void;
    fn pw_main_loop_destroy(main_loop: *mut PwMainLoop);
    fn pw_context_new(loop_: *mut c_void, props: *mut c_void, user_data_size: usize) -> *mut PwContext;
    fn pw_context_connect(context: *mut PwContext, properties: *mut c_void, user_data_size: usize) -> *mut PwCore;
    fn pw_context_destroy(context: *mut PwContext);
    fn pw_core_disconnect(core: *mut PwCore);
}

/// A connection to the user's PipeWire daemon.
pub struct Pipewire {
    main_loop: *mut PwMainLoop,
    context: *mut PwContext,
    core: *mut PwCore,
}

// The pointers are owned by this struct and only used from the thread that
// holds it.
unsafe impl Send for Pipewire {}

impl Pipewire {
    /// Open a PipeWire connection (no portal interaction).
    pub fn connect() -> Result<Self, String> {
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
            let core = pw_context_connect(context, std::ptr::null_mut(), 0);
            if core.is_null() {
                pw_context_destroy(context);
                pw_main_loop_destroy(main_loop);
                return Err("pipewire: could not connect to the daemon".into());
            }
            Ok(Self { main_loop, context, core })
        }
    }

    /// The raw core pointer, for stream construction.
    pub(crate) fn core(&self) -> *mut PwCore {
        self.core
    }

    /// The raw main loop pointer, for stream construction.
    pub(crate) fn main_loop(&self) -> *mut PwMainLoop {
        self.main_loop
    }
}

impl Drop for Pipewire {
    fn drop(&mut self) {
        unsafe {
            pw_core_disconnect(self.core);
            pw_context_destroy(self.context);
            pw_main_loop_destroy(self.main_loop);
            pw_deinit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "connects to the local PipeWire daemon"]
    fn connects_to_the_pipewire_daemon() {
        let pipewire = Pipewire::connect().expect("connect");
        drop(pipewire);
    }
}
