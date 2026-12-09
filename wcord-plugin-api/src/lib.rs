//! Plugin ABI for wcord.
//!
//! wcord plugins are native shared libraries (`.so`, `.dylib`, `.dll`) built
//! against this crate. The host loads them with `libloading` and keeps them
//! mapped for the lifetime of the process, so a plugin costs only the memory
//! it actually allocates.
//!
//! A plugin exports three C symbols:
//!
//! ```ignore
//! #[no_mangle] pub extern "C" fn wcord_plugin_abi_version() -> u32 { wcord_plugin_api::ABI_VERSION }
//! #[no_mangle] pub extern "C" fn wcord_plugin_create() -> *mut wcord_plugin_api::PluginHandle { ... }
//! #[no_mangle] pub extern "C" fn wcord_plugin_destroy(handle: *mut wcord_plugin_api::PluginHandle) { ... }
//! ```
//!
//! Because `PluginHandle` is a Rust type, plugin and host must be built with
//! the same wcord-plugin-api version and a compatible Rust toolchain. That is
//! the price of zero-overhead native plugins; the alternative would be a
//! multi-megabyte scripting runtime in every process.

/// Bump whenever the types below change in an incompatible way.
pub const ABI_VERSION: u32 = 1;

#[derive(Debug, Clone)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
}

impl PluginManifest {
    pub fn new(id: &str, name: &str, version: &str, author: &str, description: &str) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            version: version.into(),
            author: author.into(),
            description: description.into(),
        }
    }
}

/// A cheap snapshot of a message. Plugins never get a reference into the
/// client's caches, so a misbehaving plugin cannot keep client memory alive.
#[derive(Debug, Clone)]
pub struct MessageView {
    pub id: u64,
    pub channel_id: u64,
    pub guild_id: Option<u64>,
    pub author_id: u64,
    pub author: String,
    pub content: String,
    pub is_mention: bool,
}

#[derive(Debug, Clone)]
pub struct ChannelView {
    pub id: u64,
    pub guild_id: Option<u64>,
    pub name: String,
}

#[derive(Debug, Clone)]
pub enum PluginEvent {
    /// Fired once after all plugins were loaded.
    Start,
    /// A new message arrived (also fired for the client's own messages).
    Message(MessageView),
    /// The user opened another channel.
    ChannelSelected(ChannelView),
    /// The user pressed Enter in the composer.
    ComposerSubmitted { channel_id: Option<u64>, text: String },
    /// Periodic event while plugins with `wants_tick` are enabled.
    Tick,
}

/// What a plugin can ask the client to do. Effects are applied by the host
/// after the event was dispatched to every plugin.
#[derive(Debug, Clone)]
pub enum PluginEffect {
    /// Override a theme token, e.g. `accent` or `background_primary`.
    ThemeVariable { name: String, value: String },
    /// Tint a message row.
    HighlightMessage { channel_id: u64, message_id: u64, color: [f32; 4] },
    /// Rewrite how a message is displayed (the stored message is untouched).
    ReplaceMessage { channel_id: u64, message_id: u64, text: String },
    /// Insert text into the composer.
    AppendComposer(String),
    /// Send a message through the REST client.
    SendMessage { channel_id: u64, content: String },
    /// Show a short status message.
    Toast(String),
}

pub trait WcordPlugin: Send {
    fn manifest(&self) -> &PluginManifest;
    fn on_event(&mut self, event: &PluginEvent, effects: &mut Vec<PluginEffect>);
    /// Whether this plugin wants periodic [`PluginEvent::Tick`] events.
    fn wants_tick(&self) -> bool {
        false
    }
}

/// The object crossing the dylib boundary. The host owns it and calls
/// `wcord_plugin_destroy` exactly once.
pub struct PluginHandle {
    inner: Box<dyn WcordPlugin>,
}

impl PluginHandle {
    pub fn new(plugin: impl WcordPlugin + 'static) -> Self {
        Self { inner: Box::new(plugin) }
    }

    pub fn manifest(&self) -> &PluginManifest {
        self.inner.manifest()
    }

    pub fn on_event(&mut self, event: &PluginEvent, effects: &mut Vec<PluginEffect>) {
        self.inner.on_event(event, effects);
    }

    pub fn wants_tick(&self) -> bool {
        self.inner.wants_tick()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo {
        manifest: PluginManifest,
    }

    impl WcordPlugin for Echo {
        fn manifest(&self) -> &PluginManifest {
            &self.manifest
        }

        fn on_event(&mut self, event: &PluginEvent, effects: &mut Vec<PluginEffect>) {
            if let PluginEvent::Message(message) = event {
                effects.push(PluginEffect::Toast(message.content.clone()));
            }
        }
    }

    #[test]
    fn handle_dispatches_events() {
        let mut handle = PluginHandle::new(Echo {
            manifest: PluginManifest::new("echo", "Echo", "1", "me", "echoes"),
        });
        assert_eq!(handle.manifest().id, "echo");
        let mut effects = Vec::new();
        handle.on_event(
            &PluginEvent::Message(MessageView {
                id: 1,
                channel_id: 2,
                guild_id: None,
                author_id: 3,
                author: "a".into(),
                content: "hi".into(),
                is_mention: false,
            }),
            &mut effects,
        );
        assert!(matches!(effects[0], PluginEffect::Toast(_)));
    }
}
