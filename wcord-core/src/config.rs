//! On-disk configuration.
//!
//! Everything lives in a single small JSON file under the platform config
//! directory (XDG on Linux). Sessions are stored there (the same session
//! credential every Discord client keeps), written with mode 0600. wcord
//! never displays or asks for a token: accounts are added with QR login.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// One logged-in Discord account.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    /// Discord user id, known after the first READY.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// Display name / tag for the account switcher.
    #[serde(default)]
    pub name: String,
    /// Session credential. Never displayed.
    pub token: String,
    /// Environment-provided session: used but never written to disk.
    #[serde(skip)]
    pub ephemeral: bool,
}

impl Account {
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            "Discord account".to_string()
        } else {
            self.name.clone()
        }
    }
}

/// One persisted composer draft (restored after a restart).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftRecord {
    pub channel_id: u64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reply_to: Option<u64>,
    #[serde(default)]
    pub reply_author: String,
    #[serde(default)]
    pub attachments: Vec<PathBuf>,
}

/// A server folder in the guild rail: a named group of guilds shown as one
/// stacked icon that expands to reveal its members.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerFolder {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub guild_ids: Vec<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub accounts: Vec<Account>,
    pub active_account: Option<usize>,
    /// Legacy single-token field, migrated into `accounts` on load.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Built-in theme name or the file stem of a theme in `themes/`.
    pub theme: String,
    /// "vulkan" or "opengl"; None lets the binary decide.
    pub backend: Option<String>,
    /// Presence status: online, idle, dnd or invisible.
    pub status: String,
    /// Custom status text shown next to our presence (empty = none).
    #[serde(default)]
    pub custom_status: String,
    pub show_member_list: bool,
    pub max_messages_per_channel: usize,
    /// Plugin ids that are loaded but disabled.
    pub disabled_plugins: Vec<String>,
    /// Optional directory with Vencord plugin sources (for compatibility reports).
    pub vencord_dir: Option<String>,
    /// Desktop notifications for mentions and DMs.
    pub notifications: bool,
    /// Global UI zoom (1.0 = system scale). Everything, including text, is
    /// scaled by this.
    pub ui_scale: f32,
    /// Screen-share frame rate (30 or 60).
    #[serde(default = "default_share_fps")]
    pub share_fps: u32,
    /// Camera capture height in pixels (480, 720, or 1080).
    #[serde(default = "default_camera_height")]
    pub camera_height: u32,
    /// Voice input mode: "open", "ptt", or "activity".
    #[serde(default = "default_voice_mode")]
    pub voice_mode: String,
    /// Streamer mode: no desktop notifications or UI sounds, and the
    /// account email stays hidden.
    #[serde(default)]
    pub streamer_mode: bool,
    /// Remembered per-user voice playback volumes (user id, 0..=2).
    #[serde(default)]
    pub user_volumes: Vec<(u64, f32)>,
    /// Automatic microphone gain control.
    #[serde(default)]
    pub agc: bool,
    /// RNNoise microphone noise suppression.
    #[serde(default)]
    pub noise_suppression: bool,
    /// Voice-activity sensitivity 0.0..=1.0 (higher = quieter gate).
    #[serde(default = "default_voice_threshold")]
    pub voice_threshold: f32,
    /// PTT key id: alt_right, alt_left, ctrl_right, caps_lock.
    #[serde(default = "default_ptt_key")]
    pub ptt_key: String,
    /// Locally muted channels (no notifications or mention badges).
    pub muted_channels: Vec<u64>,
    /// Locally muted guilds (every channel inside them).
    pub muted_guilds: Vec<u64>,
    /// Media playback volume 0.0..=1.0 (videos and voice messages).
    #[serde(default = "default_media_volume")]
    pub media_volume: f32,
    /// Play built-in/custom UI sounds (notifications, ringtone, ...).
    #[serde(default = "default_true")]
    pub sounds_enabled: bool,
    /// Per-sound-event custom file overrides (event key -> path).
    #[serde(default)]
    pub sound_overrides: std::collections::HashMap<String, String>,
    /// Check GitHub Releases for a newer wcord on startup (default on).
    #[serde(default = "default_true")]
    pub update_checks: bool,
    /// Unix seconds of the last successful update-check scheduling.
    #[serde(default)]
    pub last_update_check: u64,
    /// GIFs saved locally from the picker. Discord keeps its own favorites in
    /// account settings, which are not exposed through the public API.
    #[serde(default)]
    pub saved_gifs: Vec<crate::discord::model::GifResult>,
    /// Manual guild-rail order (server ids); empty means Discord's order.
    #[serde(default)]
    pub guild_order: Vec<u64>,
    /// Manual DM/GC list order (channel ids); empty means recency order.
    #[serde(default)]
    pub dm_order: Vec<u64>,
    /// Manual in-guild channel order (channel ids), applied within each
    /// sidebar category segment; empty means Discord's position order.
    #[serde(default)]
    pub channel_order: Vec<u64>,
    /// Local channel category overrides from drags across categories:
    /// `(channel_id, category_id)` pairs (category 0 = uncategorized).
    /// Display-only; the server-side parent is untouched.
    #[serde(default)]
    pub channel_parents: Vec<(u64, u64)>,
    /// Manual category order (category ids) in guild sidebars.
    #[serde(default)]
    pub category_order: Vec<u64>,
    /// Last opened text channel per guild, restored on startup.
    #[serde(default)]
    pub last_channels: Vec<(u64, u64)>,
    /// Last active guild, preferred by startup auto-selection.
    #[serde(default)]
    pub last_guild: Option<u64>,
    /// Composer drafts per channel, restored after a restart.
    #[serde(default)]
    pub drafts: Vec<DraftRecord>,
    /// Last window inner size in physical pixels, restored on startup.
    #[serde(default)]
    pub window_size: Option<(u32, u32)>,
    /// Restored window position (physical px); validated against the
    /// primary monitor before use so stale multi-monitor coords are safe.
    pub window_position: Option<(i32, i32)>,
    /// Test-only config file location. Never serialized; production code
    /// leaves this `None`. Without it, tests calling `save_config` would
    /// clobber the user's real `~/.config/wcord/config.json`.
    #[serde(skip)]
    pub path_override: Option<PathBuf>,
    /// Server folders (groups) shown in the guild rail, like Discord folders.
    #[serde(default)]
    pub server_folders: Vec<ServerFolder>,
    /// Names of server folders currently expanded in the rail.
    #[serde(default)]
    pub open_server_folders: Vec<String>,
    /// PulseAudio sink name for voice playback; None is the system default.
    #[serde(default)]
    pub audio_output: Option<String>,
    /// PulseAudio source name for the microphone; None is the system default.
    #[serde(default)]
    pub audio_input: Option<String>,
    /// V4L2 camera device for outgoing video; None is the first available.
    #[serde(default)]
    pub camera: Option<String>,
    /// Channel category ids collapsed in the sidebar.
    #[serde(default)]
    pub collapsed_categories: Vec<u64>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            accounts: Vec::new(),
            active_account: None,
            token: None,
            theme: "midnight".into(),
            backend: None,
            status: "online".into(),
            custom_status: String::new(),
            show_member_list: true,
            max_messages_per_channel: 200,
            disabled_plugins: Vec::new(),
            vencord_dir: None,
            notifications: true,
            ui_scale: 1.15,
            share_fps: 30,
            camera_height: 720,
            voice_mode: "open".to_string(),
            voice_threshold: 0.5,
            noise_suppression: false,
            agc: false,
            ptt_key: "alt_right".to_string(),
            muted_channels: Vec::new(),
            muted_guilds: Vec::new(),
            user_volumes: Vec::new(),
            streamer_mode: false,
            media_volume: 1.0,
            sounds_enabled: true,
            sound_overrides: std::collections::HashMap::new(),
            update_checks: true,
            last_update_check: 0,
            saved_gifs: Vec::new(),
            guild_order: Vec::new(),
            dm_order: Vec::new(),
            channel_order: Vec::new(),
            channel_parents: Vec::new(),
            category_order: Vec::new(),
            last_channels: Vec::new(),
            last_guild: None,
            drafts: Vec::new(),
            window_size: None,
            window_position: None,
            path_override: None,
            server_folders: Vec::new(),
            open_server_folders: Vec::new(),
            audio_output: None,
            audio_input: None,
            camera: None,
            collapsed_categories: Vec::new(),
        }
    }
}

fn default_share_fps() -> u32 {
    30
}

fn default_camera_height() -> u32 {
    720
}

fn default_voice_mode() -> String {
    "open".to_string()
}

fn default_voice_threshold() -> f32 {
    0.5
}

fn default_ptt_key() -> String {
    "alt_right".to_string()
}

fn default_media_volume() -> f32 {
    1.0
}

fn default_true() -> bool {
    true
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        PathBuf::from(xdg).join("wcord")
    } else {
        home_dir().join(".config").join("wcord")
    }
}

pub fn cache_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
        PathBuf::from(xdg).join("wcord")
    } else {
        home_dir().join(".cache").join("wcord")
    }
}

pub fn themes_dir() -> PathBuf {
    config_dir().join("themes")
}

pub fn plugins_dir() -> PathBuf {
    config_dir().join("plugins")
}

impl Config {
    pub fn path() -> PathBuf {
        config_dir().join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::path();
        let mut config: Config = match std::fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str(&raw).unwrap_or_else(|err| {
                log::warn!("config: {path:?} is invalid ({err}), using defaults");
                Config::default()
            }),
            Err(_) => Config::default(),
        };
        // Migrate the old single-token format.
        if let Some(token) = config.token.take() {
            if !config.accounts.iter().any(|a| a.token == token) {
                config.accounts.push(Account { id: None, name: "saved session".into(), token, ephemeral: false });
            }
        }
        if config.active_account.map_or(false, |index| index >= config.accounts.len()) {
            config.active_account = if config.accounts.is_empty() { None } else { Some(0) };
        }
        config
    }

    /// The file this config persists to (override for tests).
    pub fn file_path(&self) -> PathBuf {
        self.path_override.clone().unwrap_or_else(Self::path)
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = self.file_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Unique temp name: parallel saves (e.g. tests) must not collide
        // on one shared .json.tmp like they used to.
        static SAVE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SAVE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path.with_extension(format!("json.tmp-{}-{seq}", std::process::id()));

        // Ephemeral sessions are never written; remap the active index.
        let active_token = self.active_account.and_then(|i| self.accounts.get(i)).map(|a| a.token.clone());
        let mut persisted = self.clone();
        persisted.accounts.retain(|a| !a.ephemeral);
        persisted.active_account = active_token.and_then(|token| {
            persisted.accounts.iter().position(|a| a.token == token)
        });
        persisted.token = None;

        std::fs::write(&tmp, serde_json::to_vec_pretty(&persisted)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn active_token(&self) -> Option<&str> {
        self.active_account
            .and_then(|index| self.accounts.get(index))
            .map(|account| account.token.as_str())
    }

    pub fn active(&self) -> Option<&Account> {
        self.active_account.and_then(|index| self.accounts.get(index))
    }

    /// Add or refresh a session and make it active. Returns its index.
    pub fn upsert_account(&mut self, id: Option<u64>, name: &str, token: &str) -> usize {
        let index = if let Some(index) = self.accounts.iter().position(|a| a.token == token) {
            let account = &mut self.accounts[index];
            if id.is_some() {
                account.id = id;
            }
            if !name.is_empty() {
                account.name = name.to_string();
            }
            index
        } else {
            self.accounts.push(Account {
                id,
                name: name.to_string(),
                token: token.to_string(),
                ephemeral: false,
            });
            self.accounts.len() - 1
        };
        self.active_account = Some(index);
        index
    }

    pub fn remove_active_account(&mut self) {        if let Some(index) = self.active_account.take() {
            if index < self.accounts.len() {
                self.accounts.remove(index);
            }
        }
        self.active_account = if self.accounts.is_empty() { None } else { Some(0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip_json() {
        let config = Config { max_messages_per_channel: 42, ..Config::default() };
        let raw = serde_json::to_string(&config).unwrap();
        let parsed: Config = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed.max_messages_per_channel, 42);
    }

    #[test]
    fn share_fps_defaults_to_30_for_old_configs() {
        let parsed: Config = serde_json::from_str(r#"{"theme":"x"}"#).unwrap();
        assert_eq!(parsed.share_fps, 30);
        assert_eq!(parsed.camera_height, 720, "camera height defaults for old configs");
        assert![parsed.sounds_enabled];
        assert!(parsed.sound_overrides.is_empty());
        assert_eq!(Config::default().share_fps, 30);
        let custom: Config = serde_json::from_str(r#"{"share_fps":60}"#).unwrap();
        assert_eq!(custom.share_fps, 60);
    }

    #[test]
    fn update_check_defaults_on_for_old_configs() {
        let parsed: Config = serde_json::from_str(r#"{"theme":"x"}"#).unwrap();
        assert!(parsed.update_checks);
        assert_eq!(parsed.last_update_check, 0);
        let off: Config = serde_json::from_str(r#"{"update_checks":false,"last_update_check":42}"#).unwrap();
        assert!(!off.update_checks);
        assert_eq!(off.last_update_check, 42);
    }

    #[test]
    fn last_channels_roundtrip() {
        let parsed: Config = serde_json::from_str(r#"{"last_channels":[[10,14],[20,30]]}"#).unwrap();
        assert_eq!(parsed.last_channels, vec![(10, 14), (20, 30)]);
        let raw = serde_json::to_string(&parsed).unwrap();
        let reparsed: Config = serde_json::from_str(&raw).unwrap();
        assert_eq!(reparsed.last_channels, parsed.last_channels);
        let sized: Config = serde_json::from_str(r#"{"window_size":[1440,900]}"#).unwrap();
        assert_eq!(sized.window_size, Some((1440, 900)));
        assert_eq!(Config::default().window_size, None);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let parsed: Config = serde_json::from_str(r#"{"theme":"x","future_option":true}"#).unwrap();
        assert_eq!(parsed.theme, "x");
    }

    #[test]
    fn accounts_upsert_and_switch() {
        let mut config = Config::default();
        let a = config.upsert_account(Some(1), "alice", "tok-a");
        let b = config.upsert_account(Some(2), "bob", "tok-b");
        assert_ne!(a, b);
        assert_eq!(config.active_token(), Some("tok-b"));
        // Same token updates instead of duplicating.
        let again = config.upsert_account(Some(2), "bobby", "tok-b");
        assert_eq!(again, b);
        assert_eq!(config.accounts.len(), 2);
        assert_eq!(config.accounts[b].name, "bobby");
        config.remove_active_account();
        assert_eq!(config.accounts.len(), 1);
        assert_eq!(config.active_token(), Some("tok-a"));
    }

    #[test]
    fn legacy_token_is_migrated() {
        let parsed: Config = serde_json::from_str(r#"{"token":"old","theme":"nord"}"#).unwrap();
        assert_eq!(parsed.token.as_deref(), Some("old"));
    }
}
