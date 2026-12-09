//! Native plugin host.
//!
//! Plugins are `.so`/`.dylib`/`.dll` files exporting the symbols documented in
//! `wcord-plugin-api`. They are loaded once at startup (or on reload) and kept
//! mapped; calling a hook is a plain virtual call, so the runtime cost is
//! negligible and idle memory is just the mapped code.

use libloading::Library;
use std::path::{Path, PathBuf};
use wcord_plugin_api::{PluginEffect, PluginEvent, PluginHandle, PluginManifest, ABI_VERSION};

/// Owns the raw plugin object and calls the plugin's own destructor before
/// the library is unmapped.
struct HandlePtr {
    ptr: *mut PluginHandle,
    destroy: unsafe extern "C" fn(*mut PluginHandle),
}

// The plugin contract requires `WcordPlugin: Send`; the host only touches the
// handle from the UI thread.
unsafe impl Send for HandlePtr {}

impl HandlePtr {
    fn get(&self) -> &PluginHandle {
        unsafe { &*self.ptr }
    }

    fn get_mut(&mut self) -> &mut PluginHandle {
        unsafe { &mut *self.ptr }
    }
}

impl Drop for HandlePtr {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { (self.destroy)(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
    }
}

pub struct LoadedPlugin {
    pub manifest: PluginManifest,
    pub enabled: bool,
    pub path: PathBuf,
    handle: HandlePtr,
    // Must stay alive while `handle` points into it; fields drop in order.
    _library: Library,
}

impl LoadedPlugin {
    pub fn wants_tick(&self) -> bool {
        self.handle.get().wants_tick()
    }
}

pub struct PluginManager {
    plugins: Vec<LoadedPlugin>,
    pub errors: Vec<String>,
}

impl PluginManager {
    pub fn load_dir(dir: &Path, disabled: &[String]) -> (Self, Vec<String>) {
        let mut plugins = Vec::new();
        let mut errors = Vec::new();
        match std::fs::read_dir(dir) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                    if !matches!(ext, "so" | "dylib" | "dll") {
                        continue;
                    }
                    match unsafe { load_one(&path) } {
                        Ok(mut plugin) => {
                            plugin.enabled = !disabled.iter().any(|id| id == &plugin.manifest.id);
                            plugins.push(plugin);
                        }
                        Err(error) => errors.push(format!("{}: {error}", path.display())),
                    }
                }
            }
            Err(_) => {
                // No plugin directory yet is not an error.
            }
        }
        plugins.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
        (Self { plugins, errors: errors.clone() }, errors)
    }

    pub fn dispatch(&mut self, event: &PluginEvent) -> Vec<PluginEffect> {
        let mut effects = Vec::new();
        for plugin in self.plugins.iter_mut().filter(|p| p.enabled) {
            plugin.handle.get_mut().on_event(event, &mut effects);
        }
        effects
    }

    pub fn any_wants_tick(&self) -> bool {
        self.plugins.iter().any(|p| p.enabled && p.wants_tick())
    }

    pub fn enabled_count(&self) -> usize {
        self.plugins.iter().filter(|p| p.enabled).count()
    }

    pub fn list(&self) -> &[LoadedPlugin] {
        &self.plugins
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        self.plugins.iter().any(|p| p.manifest.id == id && p.enabled)
    }

    /// Returns the new enabled state.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> bool {
        for plugin in &mut self.plugins {
            if plugin.manifest.id == id {
                plugin.enabled = enabled;
                return enabled;
            }
        }
        enabled
    }
}

unsafe fn load_one(path: &Path) -> Result<LoadedPlugin, String> {
    let library = unsafe { Library::new(path) }.map_err(|e| e.to_string())?;
    let abi: libloading::Symbol<unsafe extern "C" fn() -> u32> =
        unsafe { library.get(b"wcord_plugin_abi_version\0") }.map_err(|e| e.to_string())?;
    if unsafe { abi() } != ABI_VERSION {
        return Err(format!("ABI mismatch (plugin {}, host {ABI_VERSION})", unsafe { abi() }));
    }
    let create: libloading::Symbol<unsafe extern "C" fn() -> *mut PluginHandle> =
        unsafe { library.get(b"wcord_plugin_create\0") }.map_err(|e| e.to_string())?;
    let destroy: libloading::Symbol<unsafe extern "C" fn(*mut PluginHandle)> =
        unsafe { library.get(b"wcord_plugin_destroy\0") }.map_err(|e| e.to_string())?;
    let ptr = unsafe { create() };
    if ptr.is_null() {
        return Err("plugin returned a null handle".into());
    }
    let manifest = unsafe { (*ptr).manifest().clone() };
    Ok(LoadedPlugin {
        manifest,
        enabled: true,
        path: path.to_path_buf(),
        handle: HandlePtr { ptr, destroy: *destroy },
        _library: library,
    })
}

// ----------------------------------------------------------- Vencord compat

#[derive(Debug, Clone)]
pub struct VencordPlugin {
    pub id: String,
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    /// Description of the native wcord feature that covers this plugin, if any.
    pub native: Option<&'static str>,
}

/// Native features that cover commonly used Vencord plugins. Arbitrary
/// Vencord plugins are JavaScript patches for Discord's web app and cannot
/// run inside a native client, but these behaviours exist here natively.
pub fn native_equivalent(id: &str) -> Option<&'static str> {
    Some(match id.to_ascii_lowercase().as_str() {
        "typingindicator" => "typing indicator above the composer",
        "platformindicators" => "status dots in the member list",
        "themeattributes" => "theme token support (Vencord CSS themes)",
        _ => return None,
    })
}

/// Parse the `@name` / `@description` JSDoc header of a Vencord plugin.
pub fn parse_meta(content: &str) -> Option<(String, String)> {
    let start = content.find("/**")?;
    let end = content[start..].find("*/")? + start;
    let block = &content[start..end];
    let mut name = None;
    let mut description = None;
    for line in block.lines() {
        let line = line.trim().trim_start_matches("*").trim();
        if let Some(rest) = line.strip_prefix("@name") {
            name = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("@description") {
            description = Some(rest.trim().to_string());
        }
    }
    Some((name?, description.unwrap_or_default()))
}

/// Scan a Vencord `src/plugins` tree (bounded: depth 4, 500 files, 256 KiB
/// per file) and report the plugins found.
pub fn scan_vencord(root: &Path) -> Vec<VencordPlugin> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut budget = 500usize;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 4 || budget == 0 {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push((path, depth + 1));
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if !matches!(ext, "ts" | "tsx" | "js" | "jsx") {
                continue;
            }
            budget = budget.saturating_sub(1);
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            if meta.len() > 256 * 1024 {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else { continue };
            let Some((name, description)) = parse_meta(&content) else { continue };
            let id = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("plugin")
                .to_string();
            if !seen.insert(id.clone()) {
                continue;
            }
            out.push(VencordPlugin {
                native: native_equivalent(&id),
                id,
                name,
                description,
                path,
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_is_parsed() {
        let source = r#"
            /**
             * @name Hello World
             * @author someone
             * @description does things
             */
            export default definePlugin({});
        "#;
        let (name, description) = parse_meta(source).unwrap();
        assert_eq!(name, "Hello World");
        assert_eq!(description, "does things");
    }

    #[test]
    fn vencord_scan_finds_plugins() {
        let dir = std::env::temp_dir().join(format!("wcord-vencord-test-{}", std::process::id()));
        let plugin = dir.join("typingIndicator");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(
            plugin.join("index.ts"),
            "/**\n * @name Typing Indicator\n * @description shows typers\n */\nexport default {};",
        )
        .unwrap();
        let found = scan_vencord(&dir);
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "typingIndicator");
        assert!(found[0].native.is_some());
    }

    #[test]
    fn unknown_vencord_plugin_has_no_native_equivalent() {
        assert!(native_equivalent("messageLogger").is_none());
        assert!(native_equivalent("typingIndicator").is_some());
    }

    /// Smoke test that the example plugin loads. Requires it to have been
    /// built first; skipped otherwise.
    #[test]
    fn example_plugin_loads_if_built() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/debug/libwcord_plugin_example_highlight.so");
        if !path.exists() {
            return;
        }
        let (mut manager, errors) = PluginManager::load_dir(path.parent().unwrap(), &[]);
        assert!(errors.is_empty(), "{errors:?}");
        let id = manager
            .list()
            .iter()
            .find(|p| p.manifest.id == "example-highlight")
            .map(|p| p.manifest.id.clone());
        let Some(id) = id else { return };
        manager.set_enabled(&id, true);
        let effects = manager.dispatch(&PluginEvent::Message(wcord_plugin_api::MessageView {
            id: 1,
            channel_id: 2,
            guild_id: None,
            author_id: 3,
            author: "a".into(),
            content: "this mentions uwu".into(),
            is_mention: false,
        }));
        assert!(effects.iter().any(|e| matches!(e, PluginEffect::HighlightMessage { .. })));
    }
}
