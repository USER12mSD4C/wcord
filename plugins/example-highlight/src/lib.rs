//! Example wcord plugin: highlights messages containing a keyword.
//!
//! Build with `cargo build -p wcord-plugin-example-highlight`, then copy
//! `target/debug/libwcord_plugin_example_highlight.so` into
//! `~/.config/wcord/plugins/`.

use wcord_plugin_api::{
    PluginEffect, PluginEvent, PluginHandle, PluginManifest, WcordPlugin, ABI_VERSION,
};

const KEYWORD: &str = "uwu";

struct KeywordHighlight {
    manifest: PluginManifest,
}

impl KeywordHighlight {
    fn new() -> Self {
        Self {
            manifest: PluginManifest::new(
                "example-highlight",
                "Keyword Highlight",
                env!("CARGO_PKG_VERSION"),
                "wcord",
                "Tints messages that contain 'uwu'",
            ),
        }
    }
}

impl WcordPlugin for KeywordHighlight {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    fn on_event(&mut self, event: &PluginEvent, effects: &mut Vec<PluginEffect>) {
        match event {
            PluginEvent::Message(message) => {
                if message.content.to_lowercase().contains(KEYWORD) {
                    effects.push(PluginEffect::HighlightMessage {
                        channel_id: message.channel_id,
                        message_id: message.id,
                        color: [1.0, 0.65, 0.2, 0.22],
                    });
                }
            }
            PluginEvent::Start => {
                // A theme tweak on startup, just to show the API off.
                effects.push(PluginEffect::ThemeVariable {
                    name: "mention_bg".into(),
                    value: "#4a3a1a".into(),
                });
            }
            _ => {}
        }
    }
}

#[no_mangle]
pub extern "C" fn wcord_plugin_abi_version() -> u32 {
    ABI_VERSION
}

#[no_mangle]
pub extern "C" fn wcord_plugin_create() -> *mut PluginHandle {
    Box::into_raw(Box::new(PluginHandle::new(KeywordHighlight::new())))
}

/// # Safety
/// `handle` must come from [`wcord_plugin_create`] and be destroyed once.
#[no_mangle]
pub unsafe extern "C" fn wcord_plugin_destroy(handle: *mut PluginHandle) {
    if !handle.is_null() {
        drop(Box::from_raw(handle));
    }
}
