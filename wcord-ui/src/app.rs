//! Application state: owns the Discord state, the network workers, the
//! theme, plugins and every piece of transient UI state.

use crate::media::MediaCache;
use crate::plugins::{PluginManager, VencordPlugin};
use crate::theme::{self, Color, Theme, ThemeFile};
use crate::widgets::{display_text, message_time, now_iso, truncate_width, TextInput};
use glam::Vec2;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use wcord_core::config::{config_dir, plugins_dir, themes_dir, Account};
use wcord_core::discord::gateway::GatewayEvent;
use wcord_core::discord::login::LoginEvent;
use wcord_core::discord::model::*;
use wcord_core::discord::qr_login::QrEvent;
use wcord_core::discord::rest::{RestOutcome, RestRequest};
use wcord_core::discord::voice::VoiceEvent;
use wcord_core::player::{AudioPlayer, PlayerEvent};
use wcord_core::video::{VideoEvent, VideoFrame, VideoPlayer, VideoSlot};
use wcord_core::state::ClientState;
use wcord_core::{Config, NetMsg, Network, Waker};
use wcord_plugin_api::{ChannelView, MessageView, PluginEffect, PluginEvent};
use yhandi_engine::TextMeasurer;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Login,
    Main,
    Settings,
}

/// Which login method the login card shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoginMode {
    #[default]
    Password,
    Qr,
}

/// Focused input on the login card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoginField {
    #[default]
    Email,
    Password,
    Mfa,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Themes,
    Plugins,
    Account,
    Voice,
}

#[derive(Debug, Clone)]
pub enum SettingsEntry {
    Theme { key: String },
    TogglePlugin { id: String },
    ReloadPlugins,
    SetStatus { status: String },
    SwitchAccount { index: usize },
    AddAccount,
    ToggleNotifications,
    CycleUiScale,
    CycleOutput,
    CycleInput,
    CycleCamera,
    CycleCameraResolution,
    CycleVoiceMode,
    ToggleNoiseSuppression,
    ToggleAgc,
    CyclePttKey,
    RefreshDevices,
    Logout,
    ToggleEmailReveal,
    ToggleStreamerMode,
    EditUsername,
    EditEmail,
    EditPhone,
    EditPassword,
    EditMfa,
    CheckForUpdates,
    InstallUpdate,
    ToggleUpdateChecks,
    ToggleSounds,
    SoundChoose { event: String },
    SoundReset { event: String },
    SoundTest { event: String },
}

#[derive(Debug, Clone)]
pub struct ReplyTarget {
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub author: String,
}

#[derive(Debug, Clone)]
pub struct EditTarget {
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
}

/// What was being written in a channel when the user switched away.
#[derive(Debug, Clone, Default)]
pub struct Draft {
    pub text: crate::widgets::TextInput,
    pub reply: Option<ReplyTarget>,
    pub editing: Option<EditTarget>,
    pub attachments: Vec<std::path::PathBuf>,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.text.is_empty()
            && self.reply.is_none()
            && self.editing.is_none()
            && self.attachments.is_empty()
    }
}

/// Icon shown next to a context menu entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextIcon {
    Reply,
    Edit,
    Delete,
    Emoji,
    Copy,
    Profile,
    Message,
    Mention,
    Join,
    Pin,
    Settings,
    MarkRead,
    Close,
    Volume,
    Check,
}

/// One entry of a right-click menu.
#[derive(Debug, Clone)]
pub struct ContextEntry {
    pub label: String,
    pub icon: ContextIcon,
    pub action: ContextAction,
    pub danger: bool,
}

impl ContextEntry {
    pub fn new(label: impl Into<String>, icon: ContextIcon, action: ContextAction) -> Self {
        Self { label: label.into(), icon, action, danger: false }
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

/// What a context menu entry does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextAction {
    Reply { channel: Snowflake, message: Snowflake },
    Edit { channel: Snowflake, message: Snowflake },
    Delete { channel: Snowflake, message: Snowflake },
    AddReaction { channel: Snowflake, message: Snowflake },
    CopyText(String),
    ViewProfile(Snowflake),
    OpenDm(Snowflake),
    Mention(Snowflake),
    JoinChannel(Snowflake),
    Pin { channel: Snowflake, message: Snowflake },
    ServerSettings(Snowflake),
    Unpin { channel: Snowflake, message: Snowflake },
    ViewPins { channel: Snowflake },
    MarkChannelRead(Snowflake),
    MarkGuildRead(Snowflake),
    ToggleMuteChannel(Snowflake),
    ToggleMuteGuild(Snowflake),
    MarkAllDmsRead,
    CloseDm(Snowflake),
    RenameGroupDm(Snowflake),
    OpenGroupAdd(Snowflake),
    MoveMemberTo(Snowflake),
    InviteSpeaker(Snowflake),
    MuteSpeaker(Snowflake),
    ServerMute(Snowflake),
    ServerDeafen(Snowflake),
    ForwardMessage { channel: Snowflake, message: Snowflake },
    /// Per-user volume slider row (dragged, not clicked).
    UserVolume(Snowflake),
    KickMember(Snowflake),
    BanMember(Snowflake),
    TimeoutMember(Snowflake),
    TimeoutFor { user: Snowflake, seconds: u64 },
    ConfirmKick(Snowflake),
    InvitePeople(Snowflake),
    LeaveGuild(Snowflake),
    ConfirmLeaveGuild(Snowflake),
    ConfirmBan(Snowflake),
    CancelAction,
    ToggleServerFolder(usize),
    DissolveServerFolder(usize),
    RenameServerFolder(usize),
    AddGuildToFolder { guild: Snowflake, folder: usize },
    RemoveGuildFromFolder(Snowflake),
}

/// An open right-click menu.
#[derive(Debug, Clone)]
pub struct ContextMenu {
    pub x: f32,
    pub y: f32,
    pub entries: Vec<ContextEntry>,
}

/// Sections of the server settings panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ServerSettingsTab {
    #[default]
    Overview,
    Channels,
    Roles,
    Invites,
    Bans,
    AuditLog,
    Emojis,
    Members,
    Webhooks,
    Stickers,
    AutoMod,
}

/// What a server settings row does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerSettingsAction {
    Tab(ServerSettingsTab),
    FocusName,
    SaveName,
    ChangeGuildIcon,
    ChangeGuildBanner,
    FocusChannel,
    CreateText,
    CreateVoice,
    DeleteChannel(Snowflake),
    EditChannel(Snowflake),
    FocusEditName,
    FocusEditUserLimit,
    ToggleEditNsfw,
    FocusEditTopic,
    FocusEditRate,
    SaveChannelEdit,
    CancelChannelEdit,
    ToggleOverwrites,
    SelectOverwriteRole(Snowflake),
    ToggleOverwriteAllow(u64),
    ToggleOverwriteDeny(u64),
    CreateRole,
    EditRole(Snowflake),
    FocusRoleName,
    FocusRoleColor,
    ToggleRolePerm(u64),
    ToggleRoleHoist,
    UploadRoleIcon,
    RemoveRoleIcon,
    ToggleRoleMentionable,
    SaveRole,
    CancelRoleEdit,
    DeleteRole(Snowflake),
    CreateInvite,
    FetchInvites,
    RevokeInvite(String),
    FetchBans,
    LoadMoreBans,
    FetchAuditLog,
    LoadMoreAudit,
    CycleAuditFilter,
    CycleAuditUser,
    UploadEmoji,
    DeleteEmoji(Snowflake),
    FocusMemberQuery,
    CycleVerification,
    CycleContentFilter,
    CycleNotifications,
    ViewMember(Snowflake),
    KickMember(Snowflake),
    BanMember(Snowflake),
    UnbanMember(Snowflake),
    FetchWebhooks,
    StartWebhookCreate,
    PickWebhookChannel(Snowflake),
    CancelWebhookCreate,
    FocusWebhookName,
    SubmitWebhookCreate,
    DeleteWebhook(Snowflake),
    CopyWebhookUrl(Snowflake),
    StartStickerCreate,
    FocusStickerField(u8),
    SubmitStickerCreate,
    CancelStickerCreate,
    DeleteSticker(Snowflake),
    FetchAutoMod,
    StartAutoModCreate,
    CycleAutoModPreset,
    FocusAutoModField(u8),
    SubmitAutoModCreate,
    CancelAutoModCreate,
    DeleteAutoModRule(Snowflake),
}

/// Open server settings panel.
#[derive(Debug, Default, Clone)]
pub struct ServerSettings {
    pub guild_id: Snowflake,
    pub tab: ServerSettingsTab,
    /// Editable server name (Overview).
    pub name: crate::widgets::TextInput,
    pub name_focused: bool,
    /// New channel name (Channels).
    pub channel_name: crate::widgets::TextInput,
    pub channel_focused: bool,
    /// Channel being edited inline (Channels): name/topic/slowmode.
    pub editing_channel: Option<Snowflake>,
    pub edit_name: crate::widgets::TextInput,
    pub edit_topic: crate::widgets::TextInput,
    pub edit_rate: crate::widgets::TextInput,
    /// Which edit field is focused: 0 none, 1 name, 2 topic, 3 slowmode.
    pub edit_focus: u8,
    /// NSFW toggle in the channel edit panel (text channels).
    pub edit_nsfw: bool,
    /// Voice user-limit text in the channel edit panel (voice channels).
    pub edit_user_limit: crate::widgets::TextInput,
    /// Permission-overwrite editor inside the channel edit panel.
    pub edit_overwrites_open: bool,
    pub edit_overwrite_role: Option<Snowflake>,
    pub edit_overwrites: Vec<wcord_core::discord::model::PermissionOverwrite>,
    /// Role being created/edited inline (Roles tab).
    pub editing_role: Option<Snowflake>,
    pub creating_role: bool,
    pub role_name: crate::widgets::TextInput,
    pub role_color: crate::widgets::TextInput,
    pub role_perms: u64,
    pub role_hoist: bool,
    /// Pending role-icon upload (data URI) in the role editor.
    pub role_icon_uri: Option<String>,
    /// Role icon removal requested in the editor.
    pub role_icon_cleared: bool,
    pub role_mentionable: bool,
    /// Which role field is focused: 0 none, 1 name, 2 color.
    pub role_focus: u8,
    /// Member search text (Members tab).
    pub member_query: crate::widgets::TextInput,
    pub member_query_focused: bool,
    /// Webhooks tab state.
    pub webhooks: Vec<wcord_core::discord::model::Webhook>,
    pub webhooks_loading: bool,
    pub webhook_picking: bool,
    pub webhook_channel: Option<Snowflake>,
    pub webhook_name: crate::widgets::TextInput,
    pub webhook_name_focused: bool,
    /// Sticker creation form, if open.
    pub sticker_form: Option<StickerCreateForm>,
    /// AutoMod tab state.
    pub automod_loading: bool,
    pub automod_form: Option<AutoModCreateForm>,
    pub invites: Vec<Invite>,
    pub invites_loading: bool,
    pub bans: Vec<wcord_core::discord::model::GuildBan>,
    pub bans_loading: bool,
    pub audit_entries: Vec<wcord_core::discord::model::AuditLogEntry>,
    pub audit_loading: bool,
    /// Index into AUDIT_ACTION_FILTERS (0 = all actions).
    pub audit_filter_idx: u8,
    /// Distinct actor ids from the latest audit fetch (filter menu).
    pub audit_actors: Vec<Snowflake>,
    /// Selected actor filter (None = anyone).
    pub audit_user: Option<Snowflake>,
    pub scroll: f32,
    pub max_scroll: f32,
}

/// Image opened in the full-window viewer.
#[derive(Debug, Clone, Default)]
pub struct ViewerImage {
    pub id: u32,
    pub url: String,
    pub filename: String,
    /// Other images from the same message, (url, filename) in draw order.
    pub siblings: Vec<(String, String)>,
    /// Index of the current image within `siblings` (0 when none).
    pub index: usize,
    /// Zoom scale (1.0 = actual pixels); None fits the window.
    pub zoom: Option<f32>,
    /// Pan offset in logical px while zoomed.
    pub pan: (f32, f32),
    /// Pixel size of the loaded image, recorded by the draw pass so
    /// panning can clamp without re-decoding.
    pub view_w: f32,
    pub view_h: f32,
}

/// Push-to-talk key choices: (config id, label).
pub const PTT_KEYS: [(&str, &str); 4] = [
    ("alt_right", "Right Alt"),
    ("alt_left", "Left Alt"),
    ("ctrl_right", "Right Ctrl"),
    ("caps_lock", "Caps Lock"),
];

/// AutoMod rule presets offered in the create form:
/// (trigger_type, label, default rule name).
pub const AUTOMOD_PRESETS: [(u8, &str, &str); 3] = [
    (1, "Block keywords", "Block keywords"),
    (5, "Mention spam", "Limit mentions"),
    (4, "Block profanity", "Profanity filter"),
];

/// AutoMod creation form state.
#[derive(Debug, Clone, Default)]
pub struct AutoModCreateForm {
    /// Index into AUTOMOD_PRESETS.
    pub preset: u8,
    pub name: TextInput,
    /// Comma-separated keywords (preset 0).
    pub keywords: TextInput,
    /// Mention limit as text (preset 1).
    pub limit: TextInput,
    /// Focused field: 0 name, 1 keywords/limit.
    pub focus: u8,
}

/// Sticker creation form state (file picked, fields pending).
#[derive(Debug, Clone, Default)]
pub struct StickerCreateForm {
    pub name: TextInput,
    pub description: TextInput,
    pub tags: TextInput,
    /// Focused field: 0 name, 1 description, 2 tags.
    pub focus: u8,
    pub file: std::path::PathBuf,
}

/// Scheduled-event creation form state.
#[derive(Debug, Clone, Default)]
pub struct EventCreateForm {
    pub name: TextInput,
    pub description: TextInput,
    pub start: TextInput,
    pub end: TextInput,
    pub location: TextInput,
    /// Voice/stage/text channel the event is attached to (voice mode).
    pub channel_id: Option<Snowflake>,
    /// False = voice-channel event (entity 2), true = external (entity 3).
    pub external: bool,
    /// Focused text field: 0 name, 1 start, 2 end, 3 location, 4 description.
    pub focus: u8,
    /// Event being edited (save sends PATCH instead of POST).
    pub editing: Option<Snowflake>,
}

/// Keep only the characters Discord allows in emoji names
/// (letters, digits, underscore), collapsing repeats of `_`.
pub fn sanitize_emoji_name(raw: &str) -> String {
    let mut out = String::new();
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() || (c == '_' && !out.ends_with('_') && !out.is_empty()) {
            out.push(c);
        }
    }
    while out.len() > 32 {
        out.pop();
    }
    out
}

/// Normalize a user-entered event time to ISO-8601 UTC:
/// `YYYY-MM-DDTHH:MM` gains `:00Z`, `...THH:MM:SS` gains `Z`;
/// already-suffixed values pass through. None when malformed.
/// Audit-log action filters offered in the Audit Log tab, in cycle
/// order: (action_type, label). None = all actions.
pub const AUDIT_ACTION_FILTERS: [(Option<u32>, &str); 13] = [
    (None, "All actions"),
    (Some(3), "Channel updated"),
    (Some(2), "Channel created"),
    (Some(4), "Channel deleted"),
    (Some(1), "Server updated"),
    (Some(8), "Member kicked"),
    (Some(10), "Member banned"),
    (Some(11), "Member unbanned"),
    (Some(12), "Member updated"),
    (Some(17), "Role created"),
    (Some(18), "Role updated"),
    (Some(19), "Role deleted"),
    (Some(29), "Message deleted"),
];

pub fn normalize_event_time(raw: &str) -> Option<String> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    let digit = |i: usize| bytes.get(i).map(|b| b.is_ascii_digit()).unwrap_or(false);
    let shape_ok = s.len() >= 16
        && digit(0) && digit(1) && digit(2) && digit(3)
        && bytes.get(4) == Some(&b'-')
        && digit(5) && digit(6)
        && bytes.get(7) == Some(&b'-')
        && digit(8) && digit(9)
        && bytes.get(10) == Some(&b'T')
        && digit(11) && digit(12)
        && bytes.get(13) == Some(&b':')
        && digit(14) && digit(15);
    if !shape_ok {
        return None;
    }
    match s.len() {
        16 => Some(format!("{s}:00Z")),
        19 if s.as_bytes()[16] == b':' && digit(17) && digit(18) => Some(format!("{s}Z")),
        _ if s.ends_with('Z') || s.contains('+') => Some(s.to_string()),
        _ => None,
    }
}

/// One bot modal dialog awaiting input.
#[derive(Debug, Clone)]
pub struct ModalForm {
    pub interaction_id: Snowflake,
    pub application_id: Snowflake,
    pub channel_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub custom_id: String,
    pub title: String,
    /// Display order: static texts and fields interleaved.
    pub items: Vec<ModalItem>,
    pub fields: Vec<ModalFieldState>,
    /// Focused field index (into `fields`).
    pub focus: usize,
}

#[derive(Debug, Clone)]
pub enum ModalItem {
    Text(String),
    Field(usize),
}

#[derive(Debug, Clone)]
pub struct ModalFieldState {
    pub custom_id: String,
    pub label: String,
    /// Original component type (4 = text input; others echoed back).
    pub raw_type: u32,
    /// Text input style: 1 short, 2 paragraph.
    pub style: u32,
    pub required: bool,
    pub placeholder: String,
    pub input: TextInput,
    pub min_length: Option<u32>,
    pub max_length: Option<u32>,
    /// Grouping of the original row, for faithful submit reconstruction.
    pub row_group: usize,
    pub row_is_label: bool,
    pub row_label: String,
    /// Non-text components submit this prefilled value instead.
    pub default_value: String,
    pub supported: bool,
    /// String-select options (label, value, description); empty for text.
    pub options: Vec<(String, String, String)>,
    /// Currently chosen select values.
    pub selected: Vec<String>,
    pub min_values: u32,
    pub max_values: u32,
    /// File upload (19) only: local paths picked for this field, in
    /// pick order. Staged by the REST worker at submit time.
    pub files: Vec<std::path::PathBuf>,
    /// File upload (19) only: accepted categories/extensions from the
    /// bot (`image`, `video`, `audio`, `.pdf`, ...).
    pub file_types: Vec<String>,
    /// Label-row helper text (`description` on the wrapping label).
    pub description: String,
}

/// Parse a hex color entry (`#RRGGBB` or `RRGGBB`) into its 24-bit
/// integer form, as color-picker (28) submit values use.
pub(crate) fn parse_hex_color(text: &str) -> Option<u32> {
    let digits = text.trim().strip_prefix('#').unwrap_or_else(|| text.trim());
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// Extensions belonging to a media category in a file-upload field's
/// `file_types` filter.
fn media_extensions(category: &str) -> Option<&'static [&'static str]> {
    Some(match category {
        "image" => &["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "heic", "heif", "avif"],
        "video" => &["mp4", "webm", "mov", "mkv", "avi"],
        "audio" => &["mp3", "ogg", "wav", "flac", "opus", "m4a"],
        _ => return None,
    })
}

/// Whether `filename` satisfies a file-upload field's type filter
/// (empty filter accepts everything). Categories match by extension,
/// dot-prefixed entries match that exact extension.
pub(crate) fn modal_file_accepted(file_types: &[String], filename: &str) -> bool {
    if file_types.is_empty() {
        return true;
    }
    let ext = filename.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if ext.is_empty() || ext == filename.to_ascii_lowercase() {
        return false;
    }
    file_types.iter().any(|kind| {
        let kind = kind.to_ascii_lowercase();
        match media_extensions(&kind) {
            Some(extensions) => extensions.contains(&ext.as_str()),
            None => kind.strip_prefix('.').map(|e| e == ext).unwrap_or(false),
        }
    })
}

/// (name, extensions) filter sets for the system file chooser, derived
/// from a file-upload field's type list.
fn modal_file_filters(file_types: &[String]) -> Vec<(String, Vec<String>)> {
    let mut filters = Vec::new();
    for kind in file_types {
        let kind = kind.to_ascii_lowercase();
        if let Some(extensions) = media_extensions(&kind) {
            filters.push((kind, extensions.iter().map(|e| e.to_string()).collect()));
        } else if let Some(ext) = kind.strip_prefix('.') {
            if !ext.is_empty() {
                filters.push((ext.to_string(), vec![ext.to_string()]));
            }
        }
    }
    filters
}

/// User profile shown in the right-hand panel.
#[derive(Debug, Clone, Default)]
pub struct ProfileView {
    pub user_id: Snowflake,
    pub loading: bool,
    pub data: Option<UserProfile>,
    /// Editable private note about this user.
    pub note: TextInput,
    pub note_focus: bool,
    /// Editable guild nickname (only shown when permitted).
    pub nick: TextInput,
    pub nick_focus: bool,
    /// Own-profile bio editor (only shown on our own profile).
    pub bio: TextInput,
    pub bio_focus: bool,
}

/// Which tab the add-server panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AddServerTab {
    #[default]
    Invite,
    Discover,
}

/// Add-server dialog: invite preview or the public server directory.
#[derive(Debug, Clone, Default)]
pub struct AddServer {
    pub tab: AddServerTab,
    pub invite: TextInput,
    pub preview: Option<Invite>,
    pub loading: bool,
    pub error: Option<String>,
    pub guilds: Vec<DiscoverableGuild>,
    pub discover_loading: bool,
    pub discover_total: u32,
}

/// GIF search popover, backed by Discord's GIF proxy.
#[derive(Debug, Clone, Default)]
pub struct GifPicker {
    pub query: TextInput,
    pub results: Vec<GifResult>,
    pub loading: bool,
    pub scroll: f32,
    /// Show the locally saved GIFs instead of the trending/search results.
    pub saved: bool,
    /// Keyboard-navigation cursor (arrow keys; Enter sends when active).
    pub selected: usize,
    pub nav_active: bool,
}

/// Small emoji grid, either reacting to a message or inserting into the
/// composer.
#[derive(Debug, Clone, Default)]
pub struct EmojiPicker {
    /// Message to react to; `None` inserts into the composer.
    pub target: Option<(Snowflake, Snowflake)>,
    pub anchor: Rect,
    pub query: TextInput,
    pub scroll: f32,
    /// Keyboard-navigation cursor over the flat emoji list (8 columns).
    pub selected: usize,
    pub nav_active: bool,
}

/// Open sticker picker.
#[derive(Debug, Clone)]
pub struct StickerPicker {
    pub anchor: Rect,
    /// Keyboard-navigation cursor (5-column grid).
    pub selected: usize,
    pub nav_active: bool,
}

/// Soundboard picker shown from the call stage.
#[derive(Debug, Clone, Default)]
pub struct SoundboardPicker {
    pub anchor: Rect,
    pub scroll: f32,
    /// Keyboard-navigation cursor over the sound list.
    pub selected: usize,
    pub nav_active: bool,
}

/// Emoji offered by the picker (unicode, rendered as Twemoji images).
pub const QUICK_EMOJI: &[&str] = &[
    "😀", "😂", "🤣", "😊", "😍", "🤔", "😎", "😭", "😡", "👍", "👎", "❤️", "🔥", "✨", "🎉", "💯",
    "🤝", "🙏", "👀", "💀", "🤡", "🥲", "😴", "🤯", "🥳", "😤", "🫡", "🤗", "😅", "🙃", "😉", "😇",
    "🤓", "😜", "🤪", "😬", "🫠", "😱", "😳", "🥺", "😢", "😮", "🤐", "😷", "🤒", "😵", "🤢", "🤮",
];

pub struct Toast {
    pub text: String,
    pub until: Instant,
}

#[derive(Debug, Clone)]
pub enum Pending {
    Messages { channel_id: Snowflake },
    Send { channel_id: Snowflake, nonce: String, local_id: Snowflake, content: String, reply_to: Option<Snowflake>, reply_mention: bool, files: Vec<std::path::PathBuf> },
    Edit { channel_id: Snowflake, message_id: Snowflake },
    Delete { channel_id: Snowflake, message_id: Snowflake },
    Typing,
    CreateDm { recipient_id: Snowflake },
    CreateThread { channel_id: Snowflake, message_id: Snowflake },
    CreateForumPost { channel_id: Snowflake },
    Gifs,
    JoinThread { thread_id: Snowflake },
    Relationships,
    FriendAction { action: FriendAction },
    AddFriendByName,
    ResolveInvite,
    JoinServer { label: String },
    DiscoverGuilds,
    GuildMembers { guild_id: Snowflake },
    Profile { user_id: Snowflake },
    Ack,
    Reaction,
    Pins { channel_id: Snowflake },
    ScheduledEvents { guild_id: Snowflake },
    AuditFetch { append: bool },
    AddGroupRecipient { channel_id: Snowflake, user_id: Snowflake },
    MoveMember { guild_id: Snowflake, user_id: Snowflake, prev_state: Option<wcord_core::discord::model::VoiceState> },
    InviteSpeaker { channel_id: Snowflake, user_id: Snowflake },
    StageMute { guild_id: Snowflake, channel_id: Snowflake, user_id: Snowflake, prev_mute: bool },
    StageInstanceFetch { channel_id: Snowflake },
    CreateStage { channel_id: Snowflake },
    EditStage { channel_id: Snowflake },
    EndStage { channel_id: Snowflake },
    EventInterest { guild_id: Snowflake, event_id: Snowflake, prev: bool },
    UnbanMember { guild_id: Snowflake, user_id: Snowflake, index: usize, ban: wcord_core::discord::model::GuildBan },
    BansFetch { append: bool },
    CreateEvent,
    EditEvent,
    DeleteEvent { guild_id: Snowflake, index: usize, event: wcord_core::discord::model::GuildScheduledEvent },
    CreateEmoji,
    CreateWebhook,
    DeleteWebhook { index: usize, webhook: wcord_core::discord::model::Webhook },
    CreateSticker,
    DeleteSticker { guild_id: Snowflake, index: usize, sticker: wcord_core::discord::model::Sticker },
    CreateAutoMod,
    InvitePeopleCopy,
    DeleteAutoMod { guild_id: Snowflake, index: usize, rule: wcord_core::discord::model::AutoModRule },    DeleteEmoji { guild_id: Snowflake, index: usize, emoji: wcord_core::discord::model::GuildEmoji },
    ServerVoiceMod { guild_id: Snowflake, user_id: Snowflake, prev_mute: bool, prev_deaf: bool },
    Search { query: String },
    Pin { channel_id: Snowflake, message_id: Snowflake },
    Threads { channel_id: Snowflake },
    ArchivedThreads { channel_id: Snowflake, more: bool },
    Server,
    Sticker,
    SlashIndex { scope: AppCommandScope },
    SlashRun { name: String, text: String },
    Component,
    Autocomplete,
}

/// The leaf slash-command option currently being typed in the composer.
#[derive(Debug, Clone)]
pub struct SlashFocus {
    pub command: ApplicationCommand,
    pub option: CommandOption,
    /// Text typed into the focused option so far.
    pub value: String,
    /// Whitespace token index of the focused option's text.
    pub token_index: usize,
    /// Completed argument tokens before the focused one.
    pub before: Vec<String>,
}

/// A debounced autocomplete (type-4) request waiting to be sent.
#[derive(Debug, Clone)]
pub struct AutocompleteRequest {
    pub key: String,
    pub command: ApplicationCommand,
    pub options: serde_json::Value,
    pub channel_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub due: Instant,
}

/// A clicked-or-clickable message component (button or select bar).
#[derive(Debug, Clone)]
pub struct ComponentHit {
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub application_id: Snowflake,
    pub message_flags: u64,
    pub custom_id: String,
    pub component_type: u32,
    /// Link buttons (style 5) open this URL instead of interacting.
    pub url: Option<String>,
    /// Select-bar options as (label, value, description).
    pub options: Vec<(String, String, String)>,
    pub placeholder: String,
    pub min_values: u32,
    pub max_values: u32,
    pub default_values: Vec<String>,
    pub rect: Rect,
    /// Overflow menus (25): per-message identity for popup toggling.
    pub menu_ordinal: u32,
    /// Overflow menus (25): (group label, items) for the popup.
    pub menu_groups: Vec<(Option<String>, Vec<MenuItemPlan>)>,
}

/// One overflow-menu action item as drawn/chosen by the popup.
#[derive(Debug, Clone, Default)]
pub struct MenuItemPlan {
    pub label: String,
    pub description: String,
    pub custom_id: String,
    pub url: Option<String>,
    pub emoji_url: Option<String>,
    pub disabled: bool,
    /// 1 default, 2 danger, 3 link.
    pub style: u32,
}

/// Open overflow-menu popup state.
#[derive(Debug, Clone)]
pub struct OpenMenuState {
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub application_id: Snowflake,
    pub message_flags: u64,
    pub menu_ordinal: u32,
    /// Button rect, refreshed every frame so the popup tracks scrolling.
    pub anchor: Rect,
    pub groups: Vec<(Option<String>, Vec<MenuItemPlan>)>,
}

/// Open select-menu popup state.
#[derive(Debug, Clone)]
pub struct SelectMenuState {
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub application_id: Snowflake,
    pub message_flags: u64,
    pub custom_id: String,
    pub component_type: u32,
    pub options: Vec<(String, String, String)>,
    pub min_values: u32,
    pub max_values: u32,
    pub selected: Vec<String>,
    /// Bar rect, refreshed every frame so the popup tracks scrolling.
    pub anchor: Rect,
}

/// One row of the slash-command popup above the composer.
#[derive(Debug, Clone)]
pub struct SlashCandidate {
    /// Text shown in the popup ("/name" at stage 0, subcommand name after).
    pub label: String,
    /// Command/option description, muted next to the label.
    pub description: String,
    /// Owning application name (stage 0 only).
    pub app: String,
    /// Token inserted into the composer when chosen (without any slash).
    pub insert_token: String,
}

/// How an attachment can be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    /// Audio (MP3, ogg/opus voice messages, wav...): played inside wcord.
    Audio,
    /// MP4 and friends: decoded into a texture inside wcord.
    Video,
    /// Plain file: shown as text only.
    Other,
}

/// A live video track from a call participant or Go Live stream.
#[derive(Clone)]
pub struct VoiceVideo {
    pub ssrc: u32,
    pub frame: VideoFrame,
    /// Stable image-atlas id for this track.
    pub texture_id: u32,
}

/// Which video-overlay bar is being dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoDrag {
    Seek,
    Volume,
}

/// An in-app video playback session.
pub struct VideoView {
    pub name: String,
    pub slot: VideoSlot,
    /// Stable image-atlas id for this video's frames.
    pub texture_id: u32,
    /// Last frame generation handed to the renderer.
    pub generation: u64,
    pub paused: bool,
}

/// What a button on a friend-list entry does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FriendAction {
    Accept,
    Ignore,
    Cancel,
    Remove,
    Block,
    Unblock,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w: w.max(0.0), h: h.max(0.0) }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, point: Vec2) -> bool {
        point.x >= self.x && point.x < self.right() && point.y >= self.y && point.y < self.bottom()
    }

    pub fn inset(&self, amount: f32) -> Rect {
        Rect::new(self.x + amount, self.y + amount, self.w - amount * 2.0, self.h - amount * 2.0)
    }
}

/// Hit boxes recorded while drawing, consumed by the event handler. Keeping
/// them in one place means layout logic exists exactly once.
#[derive(Default)]
pub struct Hitboxes {
    pub guild_buttons: Vec<(Option<Snowflake>, Rect)>,
    /// Folder icons in the rail: (index into config.server_folders, rect).
    pub folder_buttons: Vec<(usize, Rect)>,
    /// DM/GC sidebar rows (for drag reordering), separate from channel_rows.
    pub dm_rows: Vec<(Snowflake, Rect)>,
    /// The guild rail rect (drop targeting).
    pub rail_rect: Rect,
    /// "Find or start a conversation" pill at the top of the DM sidebar.
    pub dm_search: Rect,
    pub channel_rows: Vec<(Snowflake, Rect)>,
    pub member_rows: Vec<(Snowflake, Rect)>,
    pub message_rows: Vec<(Snowflake, Snowflake, Rect)>,
    pub reaction_buttons: Vec<(Snowflake, Snowflake, String, bool, Rect)>,
    pub edit_buttons: Vec<(Snowflake, Snowflake, Rect)>,
    pub delete_buttons: Vec<(Snowflake, Snowflake, Rect)>,
    pub thread_buttons: Vec<(Snowflake, Snowflake, Rect)>,
    pub reply_buttons: Vec<(Snowflake, Snowflake, Rect)>,
    pub attachment_remove: Vec<(usize, Rect)>,
    pub image_buttons: Vec<(u32, String, String, Rect, Snowflake, Snowflake)>,
    pub react_buttons: Vec<(Snowflake, Snowflake, Rect)>,
    pub emoji_cells: Vec<(String, Rect)>,
    pub emoji_panel: Rect,
    pub emoji_search: Rect,
    pub composer_emoji: Rect,
    pub composer_sticker: Rect,
    pub sticker_cells: Vec<(Snowflake, Rect)>,
    pub composer_gif: Rect,
    pub gif_cells: Vec<(String, Rect)>,
    pub gif_stars: Vec<(GifResult, Rect)>,
    pub gif_tabs: Vec<(bool, Rect)>,
    pub gif_search: Rect,
    pub gif_close: Rect,
    pub gif_panel: Rect,
    pub composer_file: Rect,
    pub voice_mute: Rect,
    pub voice_deaf: Rect,
    pub voice_screen: Rect,
    pub voice_leave: Rect,
    /// "Watch" buttons for live streams, by stream key.
    pub stream_watch: Vec<(String, Rect)>,
    pub screen_picker_rows: Vec<(usize, Rect)>,
    pub screen_picker_close: Rect,
    pub share_fps30: Rect,
    pub share_fps60: Rect,
    pub screen_picker_panel: Rect,
    pub screen_picker_portal: Rect,
    /// Right-click menu entries, by index.
    pub context_rows: Vec<(usize, Rect)>,
    /// Volume slider inside the open context menu, if any.
    pub context_slider: Option<(Snowflake, Rect)>,
    /// Own avatar in the user panel (opens the presence status menu).
    pub own_avatar: Rect,
    /// Rows of the presence status menu.
    pub status_rows: Vec<(String, Rect)>,
    /// "Set custom status" row and its editor field.
    pub status_custom_row: Rect,
    pub status_custom_field: Rect,
    /// "Edit Profile" / "Switch Accounts" rows in the status menu.
    pub status_profile_row: Rect,
    pub status_switch_row: Rect,
    pub pins_button: Rect,
    pub pins_panel: Rect,
    pub pins_close: Rect,
    pub pins_unpin: Vec<(Snowflake, Rect)>,
    pub pins_jump: Vec<(Snowflake, Rect)>,
    pub threads_button: Rect,
    pub events_button: Rect,
    pub events_panel: Rect,
    pub event_rows: Vec<(Snowflake, Option<Snowflake>, Rect)>,
    pub event_create_btn: Rect,
    pub event_form_fields: Vec<(u8, Rect)>,
    pub event_form_channels: Vec<(Snowflake, Rect)>,
    pub event_form_voice: Rect,
    pub event_form_external: Rect,
    pub event_form_create: Rect,
    pub event_subscribe: Vec<(Snowflake, Rect)>,
    pub event_edit: Vec<(Snowflake, Rect)>,
    pub event_delete: Vec<(Snowflake, Rect)>,
    pub threads_panel: Rect,
    pub threads_close: Rect,
    /// Archived/active toggle and load-more button in the threads panel.
    pub threads_toggle: Rect,
    pub threads_more: Rect,
    pub threads_rows: Vec<(Snowflake, Rect)>,
    pub server_settings_panel: Rect,
    pub server_settings_close: Rect,
    pub server_settings_tabs: Vec<(ServerSettingsTab, Rect)>,
    pub server_settings_rows: Vec<(ServerSettingsAction, Rect)>,
    pub server_name_input: Rect,
    pub server_channel_input: Rect,
    pub category_rows: Vec<(Snowflake, Rect)>,
    pub quick_panel: Rect,
    pub quick_rows: Vec<(usize, Rect)>,
    pub mention_rows: Vec<(usize, Rect)>,
    pub slash_rows: Vec<(usize, Rect)>,
    /// Clickable bot-message components (buttons and select bars).
    pub component_buttons: Vec<ComponentHit>,
    /// Rows of the open select-menu popup: (option value, rect).
    pub select_rows: Vec<(String, Rect)>,
    pub friends_button: Rect,
    pub friend_rows: Vec<(Snowflake, Rect)>,
    pub friend_add_input: Rect,
    pub friend_add_button: Rect,
    pub friend_accept_all: Rect,
    pub attachment_buttons: Vec<(String, String, MediaKind, Rect)>,
    pub audio_stop: Rect,
    pub video_stop: Rect,
    pub video_pause: Rect,
    pub video_seek: Rect,
    pub video_volume: Rect,
    pub call_button: Rect,
    pub call_accept: Rect,
    pub call_decline: Rect,
    pub call_hangup: Rect,
    /// Mic / screen-share buttons on the in-call stage (the sidebar
    /// voice panel has its own rects for the same actions).
    pub stage_mute: Rect,
    pub stage_request_speak: Rect,
    pub stage_start: Rect,
    pub stage_edit_topic: Rect,
    pub stage_end: Rect,
    pub stage_topic_panel: Rect,
    pub emoji_prompt_panel: Rect,
    pub emoji_prompt_save: Rect,
    pub emoji_prompt_cancel: Rect,
    pub stage_topic_input: Rect,
    pub stage_topic_save: Rect,
    pub stage_topic_cancel: Rect,
    pub stage_screen: Rect,
    pub stage_camera: Rect,
    pub stage_sound: Rect,
    /// Soundboard picker panel and rows: (sound_id, rect).
    pub soundboard_panel: Rect,
    pub soundboard_rows: Vec<(Snowflake, Rect)>,
    /// Group DM rename modal controls.
    pub rename_panel: Rect,
    /// Bot modal dialog hitboxes.
    pub modal_panel: Rect,
    pub modal_submit: Rect,
    pub modal_cancel: Rect,
    pub modal_fields: Vec<(usize, Rect)>,
    pub modal_option_rows: Vec<(usize, String, Rect)>,
    /// "Clear" (×) buttons on modal file-upload fields: (field index, rect).
    pub modal_file_clears: Vec<(usize, Rect)>,
    /// Hidden Components V2 spoiler blocks: ((channel, message, ordinal), rect).
    pub spoiler_blocks: Vec<((Snowflake, Snowflake, u32), Rect)>,
    /// Reply banner's ping toggle chip.
    pub reply_mention_toggle: Rect,
    /// Clickable overflow-menu item rows from the open popup.
    pub menu_item_hits: Vec<ComponentHit>,
    pub menu_panel: Rect,
    /// Collapsible item headers: ((channel, message, ordinal), rect).
    pub collapsible_headers: Vec<((Snowflake, Snowflake, u32), Rect)>,
    /// Forward picker modal controls.
    pub forward_panel: Rect,
    pub forward_input: Rect,
    pub forward_rows: Vec<(Snowflake, Rect)>,
    pub group_add_panel: Rect,
    pub group_add_input: Rect,
    pub group_add_rows: Vec<(Snowflake, Rect)>,
    pub move_panel: Rect,
    pub move_input: Rect,
    pub move_rows: Vec<(Option<Snowflake>, Rect)>,
    pub rename_input: Rect,
    pub rename_save: Rect,
    pub rename_cancel: Rect,
    /// "Join voice" button shown when viewing a voice channel we are
    /// not connected to.
    pub voice_join: Rect,
    pub friend_actions: Vec<(Snowflake, FriendAction, Rect)>,
    pub profile_close: Rect,
    pub profile_note_field: Rect,
    pub profile_bio_field: Rect,
    /// "Change avatar" button on our own profile popout.
    pub profile_avatar_btn: Rect,
    pub profile_nick_field: Rect,
    /// Clickable role pills in the profile popout (role assignment).
    pub profile_role_pills: Vec<(Snowflake, Rect)>,
    pub profile_message: Rect,
    pub add_server_button: Rect,
    pub add_server_panel: Rect,
    pub add_server_close: Rect,
    pub add_server_tabs: Vec<(AddServerTab, Rect)>,
    pub add_server_input: Rect,
    pub add_server_resolve: Rect,
    pub add_server_join: Rect,
    pub add_server_rows: Vec<(Snowflake, Rect)>,
    pub composer: Rect,
    pub login_retry: Rect,
    pub login_cancel: Rect,
    pub login_accounts: Vec<(usize, Rect)>,
    pub login_mode_tabs: Vec<(LoginMode, Rect)>,
    pub login_fields: Vec<(LoginField, Rect)>,
    pub login_submit: Rect,
    pub member_toggle: Rect,
    /// Search pill at the right of the chat header.
    pub header_search: Rect,
    pub settings_buttons: Vec<Rect>,
    pub jump_bottom: Rect,
    /// "Mark As Read" button on the new-messages bar.
    pub mark_read_bar: Rect,
    /// Clickable URLs inside message content.
    pub link_buttons: Vec<(String, Rect)>,
    /// Clickable reply previews: jump to the referenced message.
    pub reply_jumps: Vec<(Snowflake, Snowflake, Rect)>,
    /// Composer poll button and the poll editor fields.
    pub composer_poll: Rect,
    pub poll_question_field: Rect,
    pub poll_answer_fields: Vec<Rect>,
    pub poll_multi_toggle: Rect,
    /// Clickable poll answer rows: (channel, message, answer_id, rect).
    pub poll_answers: Vec<(Snowflake, Snowflake, i32, Rect)>,
    /// Forum view controls.
    pub forum_create_button: Rect,
    pub forum_title_field: Rect,
    /// Forum tag chips in the create-post compose area: (tag id, rect).
    pub forum_tag_chips: Vec<(Snowflake, Rect)>,
    pub forum_post_rows: Vec<(Snowflake, Rect)>,
    pub messages_area: Rect,
    pub members_area: Rect,
    pub sidebar_area: Rect,
    pub rail_area: Rect,
    pub settings_panel: Rect,
    pub settings_close: Rect,
    /// "Edit Profiles" link in the settings nav header.
    pub settings_profile_link: Rect,
    /// Settings nav search field.
    pub settings_search_field: Rect,
    /// Update banner pill and its buttons.
    pub update_banner: Rect,
    pub update_install_btn: Rect,
    pub update_dismiss_btn: Rect,
    pub settings_tabs: Vec<(SettingsTab, Rect)>,
    pub settings_account_remove: Vec<(usize, Rect)>,
    pub settings_rows: Vec<(usize, Rect)>,
    /// Media-volume slider track in Settings → Voice & Video.
    pub settings_volume: Rect,
    pub settings_sensitivity: Rect,
    pub search_panel: Rect,
    pub search_input: Rect,
    pub search_rows: Vec<(usize, Rect)>,
}

/// A search query split into Discord's filter syntax
/// (`from:@user`, `in:#channel`, `has:attachment`, `before:`/`after:`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedSearch {
    pub text: String,
    pub author_id: Option<Snowflake>,
    pub channel_id: Option<Snowflake>,
    pub has: Option<String>,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub channel: String,
    pub author: String,
    pub snippet: String,
    pub timestamp: String,
}

pub struct WcordApp {
    pub state: ClientState,
    pub network: Network,
    pub media: MediaCache,
    pub player: AudioPlayer,
    /// Name of the attachment currently playing, if any.
    pub playing_audio: Option<String>,
    pub video_player: VideoPlayer,
    pub video: Option<VideoView>,
    /// Go Live streams known in the current guilds, by stream key.
    pub streams: HashMap<String, Stream>,
    /// Stream the user asked to watch.
    pub watching_stream: Option<String>,
    /// Stream whose media connection is active.
    pub stream: Option<Stream>,
    /// Decoded video frames from voice/call participants, keyed by user.
    pub voice_video: HashMap<u64, VoiceVideo>,
    pub config: Config,
    pub theme: Theme,
    pub theme_base: Theme,
    pub themes: Vec<ThemeFile>,
    pub plugin_theme_vars: HashMap<String, Color>,
    pub plugins: PluginManager,
    pub vencord_plugins: Vec<VencordPlugin>,
    pub measurer: TextMeasurer,

    pub screen: Screen,
    pub settings_tab: SettingsTab,
    pub settings_entries: Vec<SettingsEntry>,
    pub settings_scroll: f32,
    /// Settings nav search box: filters the tab list by label/aliases.
    pub settings_search: crate::widgets::TextInput,
    pub settings_search_focus: bool,
    /// Whether the account email is shown unmasked in Settings → Account.
    pub email_revealed: bool,
    /// A newer release found by the update check, if any.
    pub update_available: Option<wcord_core::update::UpdateInfo>,
    /// Short user-readable update status for Settings → Account.
    pub update_status: String,
    /// The user dismissed the update banner for this run.
    pub update_dismissed: bool,
    /// The running check was triggered manually (toast its result).
    pub update_manual: bool,
    /// Last time the window size was persisted (resize save throttle).
    pub last_window_save: Option<Instant>,

    pub active_guild: Option<Snowflake>,
    pub active_channel: Option<Snowflake>,
    pub last_channel: HashMap<Snowflake, Snowflake>,
    pub composer: TextInput,
    pub composer_focused: bool,
    /// Forum "create post" compose mode: title field above the composer.
    pub forum_create: bool,
    pub forum_title_focus: bool,
    pub forum_title: TextInput,
    /// Tags picked for the forum post being composed.
    pub forum_tags: Vec<Snowflake>,
    pub attachments: Vec<std::path::PathBuf>,
    pub drag_hover: bool,
    pub viewer: Option<ViewerImage>,
    /// Bot modal dialog currently open, if any.
    pub modal: Option<ModalForm>,
    /// Field index whose select dropdown is open in the modal, if any.
    pub modal_select_open: Option<usize>,
    pub emoji_picker: Option<EmojiPicker>,
    pub sticker_picker: Option<StickerPicker>,
    pub soundboard_picker: Option<SoundboardPicker>,
    /// Group DM rename modal: (channel_id, name input).
    pub rename_dm: Option<(Snowflake, TextInput)>,
    /// Active stage instance in the viewed stage channel: (channel, instance id, topic).
    pub stage_instance: Option<(Snowflake, Snowflake, String)>,
    /// Start-stage topic prompt: (channel, topic input).
    pub stage_topic_prompt: Option<(Snowflake, TextInput)>,
    /// Emoji-name prompt after picking an upload file:
    /// (guild_id, image data URI, name input).
    pub emoji_name_prompt: Option<(Snowflake, String, TextInput)>,
    /// Server-folder rename modal: (index into config.server_folders, name input).
    pub folder_rename: Option<(usize, TextInput)>,
    /// Forward-message picker: (source channel, message, search input).
    pub forward_picker: Option<(Snowflake, Snowflake, TextInput)>,
    /// Add-people picker for a group DM: (channel, search input).
    pub group_add: Option<(Snowflake, TextInput)>,
    pub group_add_selected: usize,
    pub group_add_nav: bool,
    /// Move-to-channel picker: (guild, user, search input).
    pub move_picker: Option<(Snowflake, Snowflake, TextInput)>,
    pub move_selected: usize,
    pub move_nav: bool,
    /// Keyboard-navigation cursor for the forward picker.
    pub forward_selected: usize,
    pub forward_nav: bool,
    pub gif_picker: Option<GifPicker>,
    /// Add-server dialog (invite join or server discovery).
    pub add_server: Option<AddServer>,
    /// Voice channel we are connected to (None when not in voice).
    pub voice_channel: Option<Snowflake>,
    /// Debug aid: join this voice channel as soon as its guild loads
    /// (`WCORD_AUTOJOIN_VOICE`), used to exercise joins without a mouse.
    autojoin_voice: Option<Snowflake>,
    pub voice_guild: Option<Snowflake>,
    voice_session_id: Option<String>,
    voice_server: Option<(String, String)>,
    voice_started: bool,
    pub voice_connected: bool,
    /// Looping ringtone stop flag while an incoming call rings.
    pub ringtone_stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub ringtone_active: bool,
    /// Private call from CALL_CREATE/UPDATE, ringing or active.
    pub call: Option<Call>,
    /// A ringing call the user dismissed.
    pub call_dismissed: bool,
    /// Guild under the mouse button, and where the press started.
    pub drag_guild: Option<(Snowflake, Vec2)>,
    /// Folder icon being dragged to a new rail slot.
    pub drag_folder: Option<(usize, Vec2)>,
    pub dragging_folder: bool,
    /// Category header being dragged for reordering.
    pub drag_category: Option<(Snowflake, Vec2)>,
    pub dragging_category: bool,
    /// Guild channel row being dragged for reordering.
    pub drag_channel: Option<(Snowflake, Vec2)>,
    pub dragging_channel: bool,
    /// DM/GC row being dragged for reordering (same pattern as guilds).
    pub drag_dm: Option<(Snowflake, Vec2)>,
    pub dragging_dm: bool,
    pub dragging_guild: bool,
    pub self_mute: bool,
    pub self_deaf: bool,
    /// Whether the current voice connection is sharing the screen.
    pub screen_sharing: bool,
    /// Whether the local camera is being published (one publish slot
    /// shared with screen sharing).
    pub camera_on: bool,
    /// Sources offered by the screen-share chooser while it is open.
    pub screen_picker: Option<Vec<crate::screen_pick::ScreenSource>>,
    /// The open right-click menu, if any.
    pub context_menu: Option<ContextMenu>,
    /// Server settings for a guild, when open.
    pub server_settings: Option<ServerSettings>,
    /// Quick switcher (Ctrl+K): a filtered jump list of channels.
    pub quick_open: bool,
    pub quick: crate::widgets::TextInput,
    pub quick_results: Vec<(Snowflake, String)>,
    pub quick_selected: usize,
    /// Unfinished composer content per channel.
    pub drafts: std::collections::HashMap<Snowflake, Draft>,
    /// Channel categories collapsed in the sidebar.
    pub collapsed_categories: std::collections::HashSet<Snowflake>,
    /// Users currently speaking, with the time of their last speaking event.
    pub speaking: std::collections::HashMap<Snowflake, Instant>,
    /// Per-user playback volume multipliers (1.0 = unchanged).
    pub user_volumes: std::collections::HashMap<Snowflake, f32>,
    /// User whose volume slider is currently being dragged.
    pub volume_drag_user: Option<Snowflake>,
    /// Settings media-volume slider drag state.
    pub settings_volume_drag: bool,
    pub settings_sensitivity_drag: bool,
    /// Image-viewer pan drag state.
    pub viewer_dragging: bool,
    pub viewer_drag_last: Option<Vec2>,
    pub viewer_drag_moved: bool,
    /// Active drag on the video overlay's seek or volume bar.
    pub video_drag: Option<VideoDrag>,
    /// Presence status menu open from the user panel avatar.
    pub status_menu: bool,
    pub status_custom_focus: bool,
    pub status_custom_input: TextInput,
    /// Poll creation mode: question + up to four answers above the composer.
    pub poll_compose: bool,
    pub poll_question: TextInput,
    pub poll_answers: Vec<TextInput>,
    /// 0 none, 1 question, 2..5 answers[0..4].
    pub poll_focus: u8,
    pub poll_multiselect: bool,
    /// Per-channel slowmode deadline after our last sent message.
    pub slowmode_until: std::collections::HashMap<Snowflake, Instant>,
    /// Per channel: (last-read message when the channel was opened,
    /// newest message at that moment). Drives the "N new messages
    /// since HH:MM" bar while the reader is scrolled up.
    pub unread_anchor: std::collections::HashMap<Snowflake, (Snowflake, Snowflake)>,
    /// @-mention suggestions above the composer.
    pub mention_open: bool,
    pub mention_results: Vec<(Snowflake, String)>,
    pub mention_selected: usize,
    /// Slash-command popup above the composer, fed by the command index.
    pub slash_open: bool,
    pub slash_results: Vec<SlashCandidate>,
    pub slash_selected: usize,
    /// Whitespace-token index being completed (`/cmd sub |` -> 2).
    pub slash_token_index: usize,
    /// Composer text the user dismissed the popup for (Escape); reopening
    /// waits until the text changes.
    pub slash_suppressed_text: Option<String>,
    /// Command indexes by scope, fetched lazily per guild/channel.
    pub slash_commands: HashMap<AppCommandScope, Vec<ApplicationCommand>>,
    pub slash_app_names: HashMap<Snowflake, String>,
    pub slash_loading: HashSet<AppCommandScope>,
    /// Latest autocomplete (type-4) nonce sent; results echo it back.
    pub autocomplete_nonce: String,
    /// Choices from the latest autocomplete result: (name, value text).
    pub autocomplete_choices: Vec<(String, String)>,
    /// command|option key the current choices belong to.
    pub autocomplete_focus_key: String,
    /// Dedupe key of the last autocomplete actually sent.
    pub autocomplete_last_key: String,
    /// Debounced autocomplete request waiting for typing to pause.
    pub autocomplete_pending: Option<AutocompleteRequest>,
    /// Open bot-message select menu, if any.
    pub open_select: Option<SelectMenuState>,
    /// Open overflow-menu (25) popup, if any.
    pub open_menu: Option<OpenMenuState>,
    /// Last drawn canvas size, used to size the screen capture.
    pub viewport: (f32, f32),
    pub relationships: Vec<Relationship>,
    pub friends_open: bool,
    /// Wrapped message layouts, keyed by channel/message/previous/width.
    pub plan_cache: RefCell<HashMap<(Snowflake, Snowflake, Snowflake, u32), crate::view::MsgPlan>>,
    /// Member pagination: guilds with a page in flight, finished guilds and
    /// the next `after` cursor.
    pub members_loading: HashSet<Snowflake>,
    pub members_complete: HashSet<Snowflake>,
    pub members_next: HashMap<Snowflake, Option<Snowflake>>,
    /// Username typed into the friends view's add field.
    pub friend_input: TextInput,
    pub profile: Option<ProfileView>,
    pub profile_scroll: f32,
    pub search_open: bool,
    pub search: TextInput,
    pub search_results: Vec<SearchHit>,
    pub search_selected: usize,
    /// Debounced server-side search awaiting its pause in typing.
    pub search_pending: Option<(String, Instant)>,
    pub pending_jump: Option<(Snowflake, Snowflake)>,
    /// Pinned messages panel for `pinned_channel`.
    pub pins_open: bool,
    pub pinned_channel: Option<Snowflake>,
    pub pinned: Vec<Message>,
    pub pins_loading: bool,
    /// Scheduled-event creation form, if open.
    pub event_create: Option<EventCreateForm>,
    /// Scheduled-events panel for `events_guild`.
    pub events_open: bool,
    pub events_guild: Option<Snowflake>,
    pub events_loading: bool,
    pub pins_scroll: f32,
    pub max_pins_scroll: f32,
    /// Active threads browser for `threads_channel`.
    pub threads_open: bool,
    pub threads_channel: Option<Snowflake>,
    pub active_threads: Vec<Channel>,
    pub threads_loading: bool,
    pub threads_scroll: f32,
    pub max_threads_scroll: f32,
    /// Archived view of the threads browser (paginated public archived).
    pub threads_show_archived: bool,
    pub archived_threads: Vec<Channel>,
    pub archived_loading: bool,
    pub archived_has_more: bool,
    /// Pagination cursor: last page's final archive_timestamp.
    pub archived_before: Option<String>,
    pub login_error: Option<String>,
    pub login_mode: LoginMode,
    pub login_email: TextInput,
    pub login_password: TextInput,
    pub login_mfa: TextInput,
    pub login_mfa_ticket: Option<String>,
    pub login_mfa_methods: Vec<String>,
    pub login_focus: LoginField,
    pub login_busy: bool,
    pub qr_url: Option<String>,
    pub qr_user: Option<String>,
    pub qr_status: String,
    pub active_token: Option<String>,
    pub reply_to: Option<ReplyTarget>,
    /// Whether a reply pings the replied-to author (banner toggle).
    pub reply_mention: bool,
    /// Stage: our outstanding request-to-speak in the joined channel.
    pub requesting_speak: bool,
    pub editing: Option<EditTarget>,

    pub status_line: String,
    pub toast: Option<Toast>,
    pub pending: HashMap<u64, Pending>,
    pub next_request_id: u64,

    pub mouse: Option<Vec2>,
    pub mouse_down: bool,
    pub modifiers: winit::keyboard::ModifiersState,
    pub scale: f32,
    pub screen_size: Vec2,

    pub scroll: HashMap<Snowflake, f32>,
    pub max_scroll: HashMap<Snowflake, f32>,
    pub channel_scroll: f32,
    pub guild_scroll: f32,
    pub member_scroll: f32,
    pub max_guild_scroll: f32,
    pub max_channel_scroll: f32,
    pub max_member_scroll: f32,
    pub max_settings_scroll: f32,

    pub last_typing_sent: Option<Instant>,
    pub last_ack_sent: Option<Instant>,
    pub last_notification: Option<Instant>,
    pub plugin_tick_at: Instant,
    pub message_overrides: HashMap<(Snowflake, Snowflake), String>,
    pub message_highlights: HashMap<(Snowflake, Snowflake), Color>,
    /// Spoiler blocks (Components V2) the user has clicked to reveal,
    /// keyed by (channel, message, per-message spoiler ordinal).
    pub revealed_spoilers: HashSet<(Snowflake, Snowflake, u32)>,
    /// Collapsible (24) items the user has toggled from their default
    /// expanded state, keyed like `revealed_spoilers` (build-time ordinal).
    pub collapsible_toggles: HashSet<(Snowflake, Snowflake, u32)>,
    pub auto_selected: bool,
    pub dirty: bool,
    pub should_quit: bool,
    pub hit: Hitboxes,
    pub loaded_older: HashSet<Snowflake>,
    pub joined_threads: HashSet<Snowflake>,
    /// Available devices, refreshed when the settings screen opens.
    pub audio_outputs: Vec<String>,
    pub audio_inputs: Vec<String>,
    pub cameras: Vec<String>,
}

impl WcordApp {
    pub fn new(network: Network, config: Config, measurer: TextMeasurer, waker: Waker) -> Self {
        let collapsed_categories: std::collections::HashSet<Snowflake> =
            config.collapsed_categories.iter().copied().collect();
        let last_channel: HashMap<Snowflake, Snowflake> = config.last_channels.iter().copied().collect();
        let restored_user_volumes: std::collections::HashMap<Snowflake, f32> =
            config.user_volumes.iter().copied().collect();
        let restored_drafts: HashMap<Snowflake, Draft> = config
            .drafts
            .iter()
            .map(|record| {
                (
                    record.channel_id,
                    Draft {
                        text: crate::widgets::TextInput::new(record.text.clone()),
                        reply: record.reply_to.map(|message_id| ReplyTarget {
                            channel_id: record.channel_id,
                            message_id,
                            author: record.reply_author.clone(),
                        }),
                        editing: None,
                        attachments: record.attachments.clone(),
                    },
                )
            })
            .collect();
        // Layout uses the same glyph advances the renderer draws with.
        crate::widgets::set_global_measurer(measurer.clone());
        let themes = theme::discover(&themes_dir());
        let base = themes
            .iter()
            .find(|t| t.key == config.theme)
            .and_then(|t| t.load(&Theme::midnight()))
            .or_else(|| Theme::builtin(&config.theme))
            .unwrap_or_else(Theme::midnight);
        let (plugins, plugin_errors) =
            PluginManager::load_dir(&plugins_dir(), &config.disabled_plugins);
        let mut app = Self {
            state: ClientState::new(config.max_messages_per_channel),
            network,
            media: MediaCache::spawn(waker.clone()),
            player: AudioPlayer::spawn(waker.clone()),
            playing_audio: None,
            video_player: VideoPlayer::spawn(waker),
            video: None,
            streams: HashMap::new(),
            watching_stream: None,
            stream: None,
            voice_video: HashMap::new(),
            config,
            theme: base.clone(),
            theme_base: base,
            themes,
            plugin_theme_vars: HashMap::new(),
            plugins,
            vencord_plugins: Vec::new(),
            measurer,
            screen: Screen::Login,
            settings_tab: SettingsTab::Themes,
            settings_entries: Vec::new(),
            settings_scroll: 0.0,
            settings_search: crate::widgets::TextInput::default(),
            settings_search_focus: false,
            email_revealed: false,
            update_available: None,
            update_status: String::new(),
            update_dismissed: false,
            update_manual: false,
            last_window_save: None,
            active_guild: None,
            active_channel: None,
            last_channel,
            composer: TextInput::default(),
            composer_focused: false,
            forum_create: false,
            forum_title_focus: false,
            forum_title: TextInput::default(),
            forum_tags: Vec::new(),
            attachments: Vec::new(),
            drag_hover: false,
            viewer: None,
            modal: None,
            modal_select_open: None,
            emoji_picker: None,
            sticker_picker: None,
            soundboard_picker: None,
            rename_dm: None,
            stage_instance: None,
            stage_topic_prompt: None,
            emoji_name_prompt: None,
            folder_rename: None,
            forward_picker: None,
            group_add: None,
            group_add_selected: 0,
            group_add_nav: false,
            move_picker: None,
            move_selected: 0,
            move_nav: false,
            forward_selected: 0,
            forward_nav: false,
            gif_picker: None,
            add_server: None,
            voice_channel: None,
            autojoin_voice: std::env::var("WCORD_AUTOJOIN_VOICE")
                .ok()
                .and_then(|id| id.parse().ok()),
            voice_guild: None,
            voice_session_id: None,
            voice_server: None,
            voice_started: false,
            voice_connected: false,
            ringtone_stop: None,
            ringtone_active: false,
            call: None,
            call_dismissed: false,
            drag_guild: None,
            drag_folder: None,
            dragging_folder: false,
            drag_category: None,
            dragging_category: false,
            drag_channel: None,
            dragging_channel: false,
            drag_dm: None,
            dragging_dm: false,
            dragging_guild: false,
            self_mute: false,
            self_deaf: false,
            screen_sharing: false,
            camera_on: false,
            screen_picker: None,
            context_menu: None,
            server_settings: None,
            quick_open: false,
            quick: crate::widgets::TextInput::default(),
            quick_results: Vec::new(),
            quick_selected: 0,
            collapsed_categories,
            drafts: restored_drafts,
            speaking: std::collections::HashMap::new(),
            user_volumes: restored_user_volumes,
            volume_drag_user: None,
            settings_volume_drag: false,
            settings_sensitivity_drag: false,
            viewer_dragging: false,
            viewer_drag_last: None,
            viewer_drag_moved: false,
            video_drag: None,
            status_menu: false,
            status_custom_focus: false,
            status_custom_input: TextInput::default(),
            poll_compose: false,
            poll_question: TextInput::default(),
            poll_answers: (0..4).map(|_| TextInput::default()).collect(),
            poll_focus: 0,
            poll_multiselect: false,
            slowmode_until: std::collections::HashMap::new(),
            unread_anchor: std::collections::HashMap::new(),
            mention_open: false,
            mention_results: Vec::new(),
            mention_selected: 0,
            slash_open: false,
            slash_results: Vec::new(),
            slash_selected: 0,
            slash_token_index: 0,
            slash_suppressed_text: None,
            slash_commands: HashMap::new(),
            slash_app_names: HashMap::new(),
            slash_loading: HashSet::new(),
            autocomplete_nonce: String::new(),
            autocomplete_choices: Vec::new(),
            autocomplete_focus_key: String::new(),
            autocomplete_last_key: String::new(),
            autocomplete_pending: None,
            open_select: None,
            open_menu: None,
            viewport: (1280.0, 720.0),
            relationships: Vec::new(),
            friends_open: false,
            plan_cache: RefCell::new(HashMap::new()),
            members_loading: HashSet::new(),
            members_complete: HashSet::new(),
            members_next: HashMap::new(),
            friend_input: TextInput::default(),
            profile: None,
            profile_scroll: 0.0,
            search_open: false,
            search: TextInput::default(),
            search_results: Vec::new(),
            search_pending: None,
            search_selected: 0,
            pending_jump: None,
            pins_open: false,
            pinned_channel: None,
            pinned: Vec::new(),
            pins_loading: false,
            events_open: false,
            event_create: None,
            events_guild: None,
            events_loading: false,
            pins_scroll: 0.0,
            max_pins_scroll: 0.0,
            threads_open: false,
            threads_channel: None,
            active_threads: Vec::new(),
            threads_loading: false,
            threads_scroll: 0.0,
            max_threads_scroll: 0.0,
            threads_show_archived: false,
            archived_threads: Vec::new(),
            archived_loading: false,
            archived_has_more: false,
            archived_before: None,
            login_error: None,
            login_mode: LoginMode::default(),
            login_email: TextInput::default(),
            login_password: TextInput::default(),
            login_mfa: TextInput::default(),
            login_mfa_ticket: None,
            login_mfa_methods: Vec::new(),
            login_focus: LoginField::default(),
            login_busy: false,
            qr_url: None,
            qr_user: None,
            qr_status: "connecting to Discord...".into(),
            active_token: None,
            reply_to: None,
            reply_mention: true,
            requesting_speak: false,
            editing: None,
            status_line: String::new(),
            toast: None,
            pending: HashMap::new(),
            next_request_id: 1,
            mouse: None,
            mouse_down: false,
            modifiers: winit::keyboard::ModifiersState::empty(),
            scale: 1.0,
            screen_size: Vec2::ZERO,
            scroll: HashMap::new(),
            max_scroll: HashMap::new(),
            channel_scroll: 0.0,
            guild_scroll: 0.0,
            member_scroll: 0.0,
            max_guild_scroll: 0.0,
            max_channel_scroll: 0.0,
            max_member_scroll: 0.0,
            max_settings_scroll: 0.0,
            last_typing_sent: None,
            last_ack_sent: None,
            last_notification: None,
            plugin_tick_at: Instant::now() + Duration::from_secs(1),
            message_overrides: HashMap::new(),
            message_highlights: HashMap::new(),
            revealed_spoilers: HashSet::new(),
            collapsible_toggles: HashSet::new(),
            auto_selected: false,
            dirty: true,
            should_quit: false,
            hit: Hitboxes::default(),
            loaded_older: HashSet::new(),
            joined_threads: HashSet::new(),
            audio_outputs: Vec::new(),
            audio_inputs: Vec::new(),
            cameras: Vec::new(),
        };
        for error in plugin_errors {
            app.toast_text(format!("plugin: {error}"));
        }
        app.vencord_plugins = app
            .config
            .vencord_dir
            .as_ref()
            .map(PathBuf::from)
            .map(|dir| crate::plugins::scan_vencord(&dir))
            .unwrap_or_default();
        // Give plugins a chance to tweak the theme at startup.
        let effects = app.plugins.dispatch(&PluginEvent::Start);
        app.handle_effects(effects);
        app.apply_theme_overrides();

        if let Some(index) = app.config.active_account {
            app.connect_account(index);
        } else {
            app.reset_login_form();
        }
        app
    }

    /// Start networking for the first time. Kept separate from [`Self::new`]
    /// so the UI can be rendered headlessly in tests.
    /// Populate a fully fictional workspace for screenshots/demos
    /// (`WCORD_DEMO=1`, optional `WCORD_DEMO_SCREEN=guild|dm|call|modal`).
    /// No network is touched and no real account data is involved.
    pub fn seed_demo(&mut self, screen: &str) {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Call, Channel, Guild, Message, Presence, Relationship, User};

        let me: User = serde_json::from_value(serde_json::json!({
            "id": "1001", "username": "aria", "global_name": "Aria"
        }))
        .unwrap();
        let user = |id: &str, username: &str, global: &str| -> User {
            serde_json::from_value(serde_json::json!({
                "id": id, "username": username, "global_name": global
            }))
            .unwrap()
        };
        let kai = user("1002", "pilot.kai", "Kai");
        let mochi = user("1003", "mochi", "Mochi");
        let devon = user("1004", "devon", "Devon");
        let sable = user("1005", "sable", "Sable");
        self.state.me = Some(me.clone());
        for u in [&me, &kai, &mochi, &devon, &sable] {
            self.state.users.insert(u.id, u.clone());
        }
        let members = |users: &[&User]| -> Vec<serde_json::Value> {
            users
                .iter()
                .map(|u| serde_json::json!({"user": {"id": u.id.to_string(), "username": u.username, "global_name": u.global_name}}))
                .collect()
        };
        let guild1: Guild = serde_json::from_value(serde_json::json!({
            "id": "8001", "name": "Moonbase Dev",
            "channels": [
                {"id": "8010", "type": 4, "name": "Text Channels", "guild_id": "8001", "position": 0},
                {"id": "8011", "type": 0, "name": "announcements", "guild_id": "8001", "parent_id": "8010", "position": 0},
                {"id": "8012", "type": 0, "name": "general", "guild_id": "8001", "parent_id": "8010", "position": 1},
                {"id": "8013", "type": 0, "name": "screenshots", "guild_id": "8001", "parent_id": "8010", "position": 2},
                {"id": "8020", "type": 4, "name": "Voice", "guild_id": "8001", "position": 1},
                {"id": "8021", "type": 2, "name": "Lounge", "guild_id": "8001", "parent_id": "8020", "position": 0}
            ],
            "members": members(&[&me, &kai, &mochi, &devon, &sable]),
            "roles": [{"id": "8001", "name": "@everyone", "position": 0, "permissions": "1050624"}]
        }))
        .unwrap();
        self.state.apply(&GatewayEvent::GuildCreate(Box::new(guild1)));
        let guild2: Guild = serde_json::from_value(serde_json::json!({
            "id": "8002", "name": "Pixel Forge",
            "channels": [
                {"id": "8031", "type": 0, "name": "lobby", "guild_id": "8002", "position": 0}
            ],
            "members": members(&[&me, &kai, &mochi]),
            "roles": [{"id": "8002", "name": "@everyone", "position": 0, "permissions": "1050624"}]
        }))
        .unwrap();
        self.state.apply(&GatewayEvent::GuildCreate(Box::new(guild2)));

        let message = |id: &str, channel: &str, author: &User, content: &str, ts: &str| -> Message {
            serde_json::from_value(serde_json::json!({
                "id": id, "channel_id": channel, "content": content,
                "author": {"id": author.id.to_string(), "username": author.username, "global_name": author.global_name},
                "timestamp": ts
            }))
            .expect("demo message")
        };
        for m in [
            message("90001", "8011", &kai, "Release day: wcord 0.1.0 is out. Native, fast, no Electron.", "2026-12-13T09:00:00+00:00"),
            message("90002", "8012", &mochi, "the new build feels instant, window opens immediately", "2026-12-13T09:14:00+00:00"),
            message("90003", "8012", &me, "right? and it idles at almost no CPU", "2026-12-13T09:15:00+00:00"),
            message("90004", "8012", &devon, "dropped a folder of servers into the rail and it just worked", "2026-12-13T09:21:00+00:00"),
            message("90005", "8012", &kai, "voice sounds clean on the new build too, zero crackle", "2026-12-13T09:26:00+00:00"),
            message("90006", "8031", &mochi, "shipping the new sprite sheet tonight", "2026-12-13T08:40:00+00:00"),
        ] {
            self.state.apply(&GatewayEvent::MessageCreate(Box::new(m)));
        }

        // A fictional Components V2 bot message (container with text,
        // a section + link accessory, a separator, and buttons).
        let deploybot = user("1009", "deploybot", "Deploy Bot");
        self.state.users.insert(deploybot.id, deploybot.clone());
        let v2_message: Message = serde_json::from_value(serde_json::json!({
            "id": "90007", "channel_id": "8012", "content": "", "flags": 32768,
            "author": {"id": "1009", "username": "deploybot", "global_name": "Deploy Bot", "bot": true},
            "timestamp": "2026-12-13T09:31:00+00:00",
            "components": [
                {"type": 17, "accent_color": 5759239, "components": [
                    {"type": 10, "content": "**Build #482 passed**\nAll checks green in 3m 12s"},
                    {"type": 9, "components": [{"type": 10, "content": "Release notes are ready for review"}],
                     "accessory": {"type": 2, "style": 5, "label": "Notes", "url": "https://example.com/notes"}},
                    {"type": 14, "divider": true, "spacing": 1},
                    {"type": 1, "components": [
                        {"type": 2, "style": 1, "label": "Approve", "custom_id": "demo_approve"},
                        {"type": 2, "style": 2, "label": "Details", "custom_id": "demo_details"}
                    ]}
                ]}
            ]
        }))
        .unwrap();
        self.state.apply(&GatewayEvent::MessageCreate(Box::new(v2_message)));

        // DMs: one 1:1 and one group conversation.
        let dm1: Channel = serde_json::from_value(serde_json::json!({
            "id": "9101", "type": 1,
            "recipients": [{"id": "1002", "username": "pilot.kai", "global_name": "Kai"}],
            "last_message_id": "91013"
        }))
        .unwrap();
        self.state.insert_channel(dm1);
        let dm2: Channel = serde_json::from_value(serde_json::json!({
            "id": "9102", "type": 3, "name": "Weekend build crew",
            "recipients": [
                {"id": "1002", "username": "pilot.kai", "global_name": "Kai"},
                {"id": "1003", "username": "mochi", "global_name": "Mochi"},
                {"id": "1005", "username": "sable", "global_name": "Sable"}
            ],
            "last_message_id": "91022"
        }))
        .unwrap();
        self.state.insert_channel(dm2);
        for m in [
            message("91011", "9101", &kai, "yo, screenshare test later?", "2026-12-13T11:02:00+00:00"),
            message("91012", "9101", &me, "yes! portal picker should pop right up", "2026-12-13T11:03:00+00:00"),
            message("91013", "9101", &kai, "perfect, call me when ready", "2026-12-13T11:04:00+00:00"),
            message("91021", "9102", &mochi, "saturday build session at 18:00", "2026-12-13T10:30:00+00:00"),
            message("91022", "9102", &sable, "bringing the new assets", "2026-12-13T10:32:00+00:00"),
        ] {
            self.state.apply(&GatewayEvent::MessageCreate(Box::new(m)));
        }

        // Presences + relationships (friends view).
        for (u, status) in [(&me, "online"), (&kai, "online"), (&mochi, "idle"), (&devon, "dnd")] {
            let presence: Presence = serde_json::from_value(serde_json::json!({
                "user": {"id": u.id.to_string(), "username": u.username},
                "status": status, "activities": []
            }))
            .unwrap();
            self.state.presences.insert((0, u.id), presence);
        }
        self.relationships = [(&kai, 1u8), (&mochi, 1), (&sable, 3)]
            .iter()
            .map(|(u, kind)| -> Relationship {
                serde_json::from_value(serde_json::json!({
                    "id": u.id.to_string(), "type": kind,
                    "user": {"id": u.id.to_string(), "username": u.username, "global_name": u.global_name}
                }))
                .unwrap()
            })
            .collect();
        self.apply_guild_order();

        match screen {
            "dm" => {
                self.active_guild = None;
                self.select_channel(9101);
            }
            "call" => {
                self.active_guild = None;
                self.select_channel(9101);
                self.voice_channel = Some(9101);
                self.voice_connected = true;
                self.call = Some(serde_json::from_value::<Call>(serde_json::json!({
                    "channel_id": "9101",
                    "voice_states": [
                        {"user": {"id": "1001", "username": "aria", "global_name": "Aria"}, "session_id": "demo-me"},
                        {"user": {"id": "1002", "username": "pilot.kai", "global_name": "Kai"}, "session_id": "demo-kai"}
                    ]
                })).unwrap());
                self.call_dismissed = false;
            }
            "modal" => {
                // A fictional bot modal exercising every field kind,
                // including the inline radio/checkbox groups.
                self.active_guild = Some(8001);
                self.select_channel(8012);
                let open: wcord_core::discord::model::ModalOpen = serde_json::from_value(serde_json::json!({
                    "id": "9901", "application_id": "9900", "channel_id": "8012", "guild_id": "8001",
                    "data": {
                        "custom_id": "demo_prefs",
                        "title": "Demo Bot Preferences",
                        "components": [
                            {"type": 10, "content": "A fictional bot form, for layout reference only."},
                            {"type": 18, "label": "Class", "description": "Your class determines your play style.", "component":
                                {"type": 21, "custom_id": "class", "options": [
                                    {"label": "Warrior", "value": "warrior", "description": "Strong and brave", "default": true},
                                    {"label": "Rogue", "value": "rogue", "description": "Weak and squishy"},
                                    {"label": "Wizard", "value": "wizard", "description": "Nerd"}
                                ]}},
                            {"type": 18, "label": "Study days", "component":
                                {"type": 22, "custom_id": "days", "options": [
                                    {"label": "March 4th", "value": "march-4"},
                                    {"label": "March 5th", "value": "march-5", "default": true},
                                    {"label": "March 7th", "value": "march-7", "description": "Tough morning"}
                                ]}},
                            {"type": 18, "label": "Subscribe to updates", "component":
                                {"type": 23, "custom_id": "subscribe", "default": true}},
                            {"type": 18, "label": "Ship style", "component":
                                {"type": 3, "custom_id": "style", "required": false, "options": [
                                    {"label": "Fast and loose", "value": "fast"},
                                    {"label": "Careful and slow", "value": "slow"}
                                ]}},
                            {"type": 18, "label": "Accent color", "component":
                                {"type": 28, "custom_id": "accent", "default": 5763719}},
                            {"type": 1, "components": [
                                {"type": 4, "custom_id": "name", "label": "Callsign", "style": 1, "required": false, "placeholder": "e.g. nova", "value": "nova"}
                            ]}
                        ]
                    }
                }))
                .unwrap();
                self.open_modal(open);
            }
            _ => {
                self.active_guild = Some(8001);
                self.select_channel(8012);
            }
        }
        self.screen = Screen::Main;
        self.auto_selected = true;
        self.state.connection = wcord_core::state::Connection::Online;
        self.dirty = true;
    }

    /// Settings slider drag update: map pointer x onto the track.
    /// Push the configured voice mode to the voice worker.
    pub fn apply_voice_mode(&self) {
        self.network.voice_set_noise_suppression(self.config.noise_suppression);
        self.network.voice_set_agc(self.config.agc);
        match self.config.voice_mode.as_str() {
            "ptt" => {
                self.network.voice_set_activation(None);
                self.network.voice_set_ptt(false);
            }
            "activity" => {
                self.network.voice_set_ptt(true);
                self.network.voice_set_activation(Some(self.config.voice_threshold));
            }
            _ => {
                self.network.voice_set_ptt(true);
                self.network.voice_set_activation(None);
            }
        }
    }

    /// Set voice-activity sensitivity (0.0..=1.0) and push it live.
    pub fn set_voice_threshold(&mut self, threshold: f32) {
        self.config.voice_threshold = threshold.clamp(0.0, 1.0);
        if self.config.voice_mode == "activity" {
            self.network.voice_set_activation(Some(self.config.voice_threshold));
        }
        self.save_config();
    }

    pub fn settings_sensitivity_drag_to(&mut self, position: Vec2) {
        if !self.settings_sensitivity_drag {
            return;
        }
        let rect = self.hit.settings_sensitivity;
        if rect.w > 0.0 {
            let fraction = ((position.x - rect.x) / rect.w).clamp(0.0, 1.0);
            self.set_voice_threshold(fraction);
            self.dirty = true;
        }
    }

    pub fn settings_volume_drag_to(&mut self, position: Vec2) {
        if !self.settings_volume_drag {
            return;
        }
        let rect = self.hit.settings_volume;
        if rect.w > 0.0 {
            let fraction = ((position.x - rect.x) / rect.w).clamp(0.0, 1.0);
            self.set_media_volume(fraction);
        }
    }

    /// Set media playback volume (0.0..=1.0) for both players + persist.
    /// Resolve the sound file for an event: the user's override when
    /// it exists on disk, else the generated built-in default.
    pub fn sound_path_for(&self, event: &str) -> Option<std::path::PathBuf> {
        if let Some(path) = self.config.sound_overrides.get(event) {
            let path = std::path::PathBuf::from(path);
            if path.is_file() {
                return Some(path);
            }
        }
        let dir = match &self.config.path_override {
            Some(path) => path
                .parent()
                .map(|parent| parent.join("sounds"))
                .unwrap_or_else(|| wcord_core::config::config_dir().join("sounds")),
            None => wcord_core::config::config_dir().join("sounds"),
        };
        let file = dir.join(format!("{event}.wav"));
        if !file.exists() {
            if std::fs::create_dir_all(&dir).is_ok() {
                let _ = std::fs::write(&file, wcord_core::sounds::synth_wav(event));
            }
        }
        file.is_file().then_some(file)
    }

    fn sounds_gated(&self) -> bool {
        !self.config.sounds_enabled || std::env::var_os("WCORD_NO_SOUNDS").is_some()
    }

    /// Play a one-shot UI sound (queued behind any voice-message
    /// playback already running; never interrupts it).
    pub fn play_sound(&self, event: &str) {
        if self.config.streamer_mode || self.sounds_gated() {
            return;
        }
        if let Some(path) = self.sound_path_for(event) {
            self.player.play_local(path);
        }
    }

    /// Start/stop the looping ringtone to match incoming-call state.
    pub fn sync_ringtone(&mut self) {
        let ringing = self.incoming_caller().is_some() && !self.call_dismissed;
        if ringing && !self.ringtone_active {
            self.ringtone_active = true;
            if !self.sounds_gated() {
                if let Some(path) = self.sound_path_for("ringtone") {
                    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let thread_stop = stop.clone();
                    let volume = self.player.volume_arc();
                    std::thread::Builder::new()
                        .name("wcord-ringtone".into())
                        .spawn(move || {
                            while !thread_stop.load(std::sync::atomic::Ordering::Relaxed) {
                                if wcord_core::video::play_audio_file(&path, &thread_stop, &volume).is_err() {
                                    break;
                                }
                            }
                        })
                        .ok();
                    self.ringtone_stop = Some(stop);
                }
            }
        } else if !ringing && self.ringtone_active {
            self.ringtone_active = false;
            if let Some(stop) = self.ringtone_stop.take() {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    /// Pick a replacement sound file for one event (config override).
    pub fn pick_sound_file(&mut self, event: &str) {
        let mut dialog = rfd::FileDialog::new().add_filter("Audio", &["wav", "mp3", "ogg", "flac", "m4a", "aac", "opus"]);
        if let Some(home) = std::env::var_os("HOME") {
            let music = std::path::PathBuf::from(home).join("Music");
            if music.is_dir() {
                dialog = dialog.set_directory(music);
            }
        }
        let Some(path) = dialog.pick_file() else { return };
        self.config
            .sound_overrides
            .insert(event.to_string(), path.to_string_lossy().into_owned());
        self.save_config();
        self.play_sound(event);
        self.dirty = true;
    }

    /// Drop a sound override, back to the built-in default.
    pub fn reset_sound(&mut self, event: &str) {
        if self.config.sound_overrides.remove(event).is_some() {
            self.save_config();
            self.dirty = true;
        }
    }

    pub fn set_media_volume(&mut self, volume: f32) {
        let volume = volume.clamp(0.0, 1.0);
        self.config.media_volume = volume;
        self.player.set_volume(volume);
        self.video_player.set_volume(volume);
        self.save_config();
        self.dirty = true;
    }

    pub fn bootstrap(&mut self) {
        self.player.set_volume(self.config.media_volume);
        self.video_player.set_volume(self.config.media_volume);
        if std::env::var_os("WCORD_DEMO").is_some() {
            let screen = std::env::var("WCORD_DEMO_SCREEN").unwrap_or_else(|_| "guild".into());
            self.seed_demo(&screen);
            return;
        }
        if let Some(index) = self.config.active_account {
            self.connect_account(index);
        } else {
            self.reset_login_form();
        }
        //background update check, at most twice a day
        if self.config.update_checks {
            let now = now_millis() / 1000;
            if self.config.last_update_check == 0 || now.saturating_sub(self.config.last_update_check) > 43_200 {
                self.config.last_update_check = now;
                self.save_config();
                self.update_status = "checking for updates…".into();
                self.network.check_for_updates();
            }
        }
    }

    /// Does a settings tab pass the nav search filter? Matches the tab
    /// label and common aliases ("password" finds Account, etc.).
    pub fn settings_tab_visible(&self, tab: SettingsTab, label: &str) -> bool {
        let query = self.settings_search.text.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        if label.to_lowercase().contains(&query) {
            return true;
        }
        let aliases: &[&str] = match tab {
            SettingsTab::Account => &["password", "security", "mfa", "2fa", "email", "username", "notification", "presence", "status", "update", "version", "logout", "accounts"],
            SettingsTab::Voice => &["voice", "video", "microphone", "mic", "camera", "audio", "device", "output", "input", "screen", "share"],
            SettingsTab::Themes => &["appearance", "theme", "themes", "color", "colour", "scale", "zoom", "ui"],
            SettingsTab::Plugins => &["plugin", "plugins", "vencord"],
        };
        aliases.iter().any(|alias| alias.contains(&query))
    }

    /// Manually (re-)check for a newer release.
    pub fn check_for_updates(&mut self, manual: bool) {
        self.update_manual = manual;
        self.update_status = "checking for updates…".into();
        self.config.last_update_check = now_millis() / 1000;
        self.save_config();
        self.network.check_for_updates();
        self.dirty = true;
    }

    /// Download the available release; on success `apply_update` swaps it
    /// in and restarts.
    pub fn install_available_update(&mut self) {
        let Some(info) = self.update_available.clone() else { return };
        self.update_status = format!("downloading v{}…", info.version);
        self.toast_text(format!("downloading wcord v{}…", info.version));
        self.network.download_update(info);
        self.dirty = true;
    }

    /// Swap the verified downloaded binary over the running executable
    /// and restart in place. On success this never returns (exec).
    pub fn apply_update(&mut self, downloaded: &std::path::Path) {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                self.toast_text(format!("update failed: {error}"));
                return;
            }
        };
        self.save_config();
        let staged = exe
            .parent()
            .map(|dir| dir.join(format!(".wcord-new-{}", std::process::id())))
            .unwrap_or_else(|| exe.with_extension("new"));
        let swapped = std::fs::copy(downloaded, &staged)
            .and_then(|_| {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755));
                }
                std::fs::rename(&staged, &exe)
            });
        let _ = std::fs::remove_file(downloaded);
        let _ = std::fs::remove_file(&staged);
        match swapped {
            Ok(_) => {
                self.update_status = "restarting to finish the update…".into();
                #[cfg(unix)]
                {
                    use std::os::unix::process::CommandExt;
                    let args: Vec<String> = std::env::args().skip(1).collect();
                    let error = std::process::Command::new(&exe).args(&args).exec();
                    self.toast_text(format!("update installed but restart failed ({error}) — relaunch wcord"));
                }
                #[cfg(not(unix))]
                self.toast_text("update installed — restart wcord");
            }
            Err(error) => {
                self.update_status = format!("update failed: {error}");
                self.toast_text(format!("update failed: {error}"));
            }
        }
        self.dirty = true;
    }

    // ------------------------------------------------------------- helpers

    pub fn toast_text(&mut self, text: impl Into<String>) {
        // Demo mode has no session: request-failure toasts would only
        // pollute screenshots.
        if std::env::var_os("WCORD_DEMO").is_some() {
            return;
        }
        self.toast = Some(Toast { text: text.into(), until: Instant::now() + Duration::from_secs(6) });
        self.dirty = true;
    }

    pub fn theme_name(&self) -> &str {
        &self.theme.name
    }

    pub fn apply_theme_overrides(&mut self) {
        self.theme = self.theme_base.clone();
        for (token, color) in &self.plugin_theme_vars {
            self.theme.set_token(token, *color);
        }
    }

    pub fn select_theme(&mut self, key: &str) {
        let base = self
            .themes
            .iter()
            .find(|t| t.key == key)
            .and_then(|t| t.load(&Theme::midnight()))
            .or_else(|| Theme::builtin(key));
        if let Some(base) = base {
            self.theme_base = base;
            self.apply_theme_overrides();
            self.config.theme = key.to_string();
            self.save_config();
            self.dirty = true;
        }
    }

    pub fn save_config(&mut self) {
        if let Err(error) = self.config.save() {
            self.toast_text(format!("could not save config: {error}"));
        }
    }

    pub fn active_channel_name(&self) -> String {
        self.active_channel
            .map(|id| self.state.channel_name(id))
            .unwrap_or_else(|| "no channel".into())
    }

    pub fn status_color(&self, status: &str) -> Color {
        match status {
            "online" => self.theme.status_online,
            "idle" => self.theme.status_idle,
            "dnd" => self.theme.status_dnd,
            _ => self.theme.status_offline,
        }
    }

    // -------------------------------------------------------------- login

    /// Clear the login card back to a fresh password form.
    pub fn reset_login_form(&mut self) {
        self.login_mode = LoginMode::Password;
        self.login_email.clear();
        self.login_password.clear();
        self.login_mfa.clear();
        self.login_mfa_ticket = None;
        self.login_mfa_methods.clear();
        self.login_focus = LoginField::Email;
        self.login_busy = false;
        self.login_error = None;
        self.qr_url = None;
        self.qr_user = None;
        self.qr_status = "connecting to Discord...".into();
        self.dirty = true;
    }

    /// Switch between the password form and the QR code.
    pub fn switch_login_mode(&mut self, mode: LoginMode) {
        if self.login_mode == mode {
            return;
        }
        self.login_mode = mode;
        self.login_error = None;
        match mode {
            LoginMode::Qr => self.begin_qr_login(),
            LoginMode::Password => {
                self.network.cancel_qr();
                self.qr_url = None;
                self.qr_user = None;
            }
        }
        self.dirty = true;
    }

    /// The input currently focused on the login card.
    pub fn focused_login_input(&mut self) -> &mut TextInput {
        match self.login_focus {
            LoginField::Email => &mut self.login_email,
            LoginField::Password => &mut self.login_password,
            LoginField::Mfa => &mut self.login_mfa,
        }
    }

    /// Tab order on the login card.
    pub fn cycle_login_focus(&mut self) {
        self.login_focus = match self.login_focus {
            LoginField::Email => LoginField::Password,
            LoginField::Password => {
                if self.login_mfa_ticket.is_some() {
                    LoginField::Mfa
                } else {
                    LoginField::Email
                }
            }
            LoginField::Mfa => LoginField::Email,
        };
        self.dirty = true;
    }

    /// Enter on the login card: advance fields, then submit.
    pub fn submit_login(&mut self) {
        if self.login_busy {
            return;
        }
        if self.login_mode == LoginMode::Qr {
            self.begin_qr_login();
            return;
        }
        if let Some(ticket) = self.login_mfa_ticket.clone() {
            if self.login_mfa.is_empty() {
                self.login_focus = LoginField::Mfa;
                return;
            }
            self.login_busy = true;
            self.login_error = None;
            self.network.submit_mfa(&self.login_mfa.text, &ticket);
            return;
        }
        match self.login_focus {
            LoginField::Email => {
                self.login_focus = LoginField::Password;
            }
            LoginField::Password | LoginField::Mfa => {
                if self.login_email.is_empty() || self.login_password.is_empty() {
                    self.login_error = Some("Enter your email and password.".into());
                    return;
                }
                self.login_busy = true;
                self.login_error = None;
                self.network
                    .start_password_login(&self.login_email.text, &self.login_password.text);
            }
        }
        self.dirty = true;
    }

    fn on_login_token(&mut self, token: String) {
        let name = self.qr_user.clone().unwrap_or_else(|| "Discord account".into());
        let index = self.config.upsert_account(None, &name, &token);
        self.connect_account(index);
    }

    pub fn handle_login(&mut self, event: LoginEvent) {
        self.login_busy = false;
        match event {
            LoginEvent::Working => {
                self.login_busy = true;
                self.login_error = None;
            }
            LoginEvent::MfaRequired { ticket, methods } => {
                self.login_mfa_ticket = Some(ticket);
                self.login_mfa_methods = methods;
                self.login_mfa.clear();
                self.login_focus = LoginField::Mfa;
            }
            LoginEvent::Token(token) => self.on_login_token(token),
            LoginEvent::Captcha { service, .. } => {
                self.login_error = Some(format!(
                    "Discord requires a {service} captcha for this login. It cannot be solved without a web engine, so try another network or the QR login."
                ));
            }
            LoginEvent::Error(error) => self.login_error = Some(error),
        }
        self.dirty = true;
    }

    /// Open a fresh QR login session. No token, password or browser.
    pub fn begin_qr_login(&mut self) {
        self.qr_url = None;
        self.qr_user = None;
        self.login_error = None;
        self.qr_status = "connecting to Discord...".into();
        self.network.cancel_qr();
        self.network.start_qr();
        self.dirty = true;
    }

    /// Use a stored session (multi-account switcher).
    /// Remove one saved session and fix up the active index. Returns whether
    /// the removed account was the active one.
    pub fn remove_account_entry(
        accounts: &mut Vec<Account>,
        active: &mut Option<usize>,
        index: usize,
    ) -> bool {
        if index >= accounts.len() {
            return false;
        }
        let was_active = *active == Some(index);
        accounts.remove(index);
        *active = match *active {
            Some(current) if current == index => {
                if accounts.is_empty() {
                    None
                } else {
                    Some(current.min(accounts.len() - 1))
                }
            }
            Some(current) if current > index => Some(current - 1),
            other => other,
        };
        was_active
    }

    /// Remove a saved account from the settings list.
    pub fn remove_account(&mut self, index: usize) {
        let was_active = Self::remove_account_entry(&mut self.config.accounts, &mut self.config.active_account, index);
        self.save_config();
        if was_active {
            match self.config.active_account {
                Some(next) => self.connect_account(next),
                None => {
                    self.network.stop();
                    self.active_token = None;
                    self.screen = Screen::Login;
                    self.reset_login_form();
                }
            }
        }
        self.toast_text("account removed");
        self.dirty = true;
    }

    pub fn connect_account(&mut self, index: usize) {
        let Some(account) = self.config.accounts.get(index).cloned() else { return };
        self.config.active_account = Some(index);
        let status = self.config.status.clone();
        self.active_token = Some(account.token.clone());
        self.network.stop();
        self.network.start(&account.token, &status);
        self.state = ClientState::new(self.config.max_messages_per_channel);
        self.pending.clear();
        self.active_guild = None;
        self.active_channel = None;
        self.last_channel.clear();
        self.scroll.clear();
        self.max_scroll.clear();
        self.loaded_older.clear();
        self.composer.clear();
        self.attachments.clear();
        self.viewer = None;
        self.voice_channel = None;
        self.voice_guild = None;
        self.voice_session_id = None;
        self.requesting_speak = false;
        self.voice_server = None;
        self.voice_started = false;
        self.voice_connected = false;
        self.drag_hover = false;
        self.reply_to = None;
        self.editing = None;
        self.auto_selected = false;
        self.qr_url = None;
        self.qr_user = None;
        self.login_error = None;
        self.screen = Screen::Main;
        self.save_config();
        self.dirty = true;
    }

    pub fn add_account(&mut self) {
        self.screen = Screen::Login;
        self.reset_login_form();
    }

    pub fn cancel_qr(&mut self) {
        self.network.cancel_qr();
        if self.config.active().is_some() {
            self.screen = Screen::Main;
        }
        self.dirty = true;
    }

    pub fn logout(&mut self) {
        self.network.stop();
        self.config.remove_active_account();
        self.active_token = None;
        self.state = ClientState::new(self.config.max_messages_per_channel);
        self.active_guild = None;
        self.active_channel = None;
        self.composer.clear();
        self.attachments.clear();
        self.auto_selected = false;
        if let Some(index) = self.config.active_account {
            self.connect_account(index);
        } else {
            self.screen = Screen::Login;
            self.save_config();
            self.reset_login_form();
        }
        self.dirty = true;
    }

    // -------------------------------------------------------------- network

    pub fn request(&mut self, pending: Pending, request: RestRequest) -> u64 {
        let id = self.next_request_id;
        self.next_request_id += 1;
        self.pending.insert(id, pending);
        self.network.rest(id, request);
        id
    }

    pub fn drain_network(&mut self) {
        for message in self.network.drain() {
            match message {
                NetMsg::Gateway(event) => self.handle_gateway(event),
                NetMsg::Rest { id, outcome } => self.handle_rest(id, outcome),
                NetMsg::Qr(event) => self.handle_qr(event),
                NetMsg::Auth(event) => self.handle_login(event),
                NetMsg::Voice(event) => self.handle_voice(event),
                NetMsg::RateLimited { retry_after } => {
                    self.status_line = format!("rate limited, retrying in {retry_after:.1}s");
                }
                NetMsg::Log(line) => self.status_line = line,
                NetMsg::UpdateAvailable(info) => {
                    log::info!("update: v{} available (running v{})", info.version, wcord_core::update::VERSION);
                    self.update_status = format!("v{} available", info.version);
                    self.update_available = Some(info.clone());
                    self.update_manual = false;
                    if !self.update_dismissed {
                        self.toast_text(format!(
                            "wcord v{} is out — use the banner to update",
                            info.version
                        ));
                    }
                }
                NetMsg::UpdateUpToDate => {
                    log::info!("update: up to date (v{})", wcord_core::update::VERSION);
                    self.update_status = format!("up to date (v{})", wcord_core::update::VERSION);
                    if self.update_manual {
                        self.toast_text("wcord is up to date");
                    }
                    self.update_manual = false;
                }
                NetMsg::UpdateFailed(error) => {
                    log::warn!("update: {error}");
                    self.update_status = format!("update check failed: {error}");
                    if self.update_manual {
                        self.toast_text(format!("update check failed: {error}"));
                    }
                    self.update_manual = false;
                }
                NetMsg::UpdateDownloaded(path) => {
                    self.update_status = "restarting to finish the update…".into();
                    self.apply_update(&path);
                }
            }
        }
        self.media.drain();
        self.dirty = true;
    }

    fn handle_qr(&mut self, event: QrEvent) {
        match event {
            QrEvent::Connecting => {
                self.qr_status = "connecting to Discord...".into();
                self.qr_url = None;
            }
            QrEvent::Fingerprint(url) => {
                self.qr_url = Some(url);
                self.qr_status = "scan with the Discord mobile app".into();
            }
            QrEvent::UserData { username, discriminator, .. } => {
                self.qr_user = Some(if discriminator == "0" || discriminator.is_empty() {
                    username
                } else {
                    format!("{username}#{discriminator}")
                });
            }
            QrEvent::Token(token) => {
                self.on_login_token(token);
            }
            QrEvent::NeedCaptcha { service, .. } => {
                self.qr_url = None;
                self.login_error = Some(format!(
                    "Discord requires a {service} captcha for this login. Try again in a moment."
                ));
            }
            QrEvent::Cancelled => {
                self.qr_url = None;
                self.qr_status = "login cancelled".into();
            }
            QrEvent::Timeout => {
                self.qr_url = None;
                self.login_error = Some("The login QR expired. Try again.".into());
            }
            QrEvent::Error(error) => {
                self.qr_url = None;
                self.login_error = Some(error);
            }
        }
        self.dirty = true;
    }

    pub(crate) fn handle_gateway(&mut self, event: GatewayEvent) {
        let dispatch_view = match &event {
            GatewayEvent::MessageCreate(message) => Some(PluginEvent::Message(self.message_view(message))),
            _ => None,
        };
        let channel_selected = match &event {
            GatewayEvent::Ready(_) => true,
            _ => false,
        };
        let prev_voice_channel = match &event {
            GatewayEvent::VoiceState(voice) => self
                .state
                .guilds
                .values()
                .find_map(|guild| guild.voice_states.iter().find(|v| v.user_id == voice.user_id))
                .and_then(|v| v.channel_id),
            _ => None,
        };
        self.state.apply(&event);

        if let GatewayEvent::MessageCreate(message) = &event {
            self.maybe_notify(message);
        }

        match &event {
            GatewayEvent::Ready(_) => {
                if !self.config.custom_status.is_empty() {
                    // Identify sends an empty activity list; re-assert ours.
                    self.network.set_presence_custom(
                        &self.config.status.clone(),
                        &self.config.custom_status.clone(),
                    );
                }
                self.screen = Screen::Main;
                self.login_error = None;
                self.qr_url = None;
                self.qr_user = None;
                self.loaded_older.clear();
                // Learn the account's real name for the switcher.
                if let (Some(index), Some(me)) = (self.config.active_account, self.state.me.clone()) {
                    if let Some(account) = self.config.accounts.get_mut(index) {
                        account.id = Some(me.id);
                        account.name = if me.discriminator.as_deref().unwrap_or("0") == "0" {
                            me.display_name().to_string()
                        } else {
                            format!("{}#{}", me.username, me.discriminator.clone().unwrap_or_default())
                        };
                    }
                    self.save_config();
                }
                self.apply_guild_order();
                if self.active_guild.is_none() && self.active_channel.is_none() {
                    self.auto_select();
                }
                self.request(Pending::Relationships, RestRequest::FetchRelationships);
                self.maybe_autojoin_voice();
            }
            GatewayEvent::ModalOpen(open) => {
                self.open_modal((**open).clone());
            }
            GatewayEvent::AutocompleteResult { nonce, choices } => {
                // Only the newest request's answer is wanted; stale
                // results (superseded by later keystrokes) are dropped.
                if nonce.as_deref() == Some(self.autocomplete_nonce.as_str())
                    && !self.autocomplete_nonce.is_empty()
                {
                    self.autocomplete_choices = choices
                        .iter()
                        .map(|choice| {
                            let value = match &choice.value {
                                serde_json::Value::String(s) => s.clone(),
                                serde_json::Value::Bool(b) => b.to_string(),
                                serde_json::Value::Number(n) => n.to_string(),
                                _ => String::new(),
                            };
                            (choice.name.clone(), value)
                        })
                        .collect();
                    self.update_slashes();
                }
            }
            GatewayEvent::VoiceState(voice) => {
                let me = self.state.me.as_ref().map(|me| me.id);
                // Join/leave/connect/disconnect blips from the
                // pre-apply snapshot vs the new state.
                if !self.sounds_gated() {
                    if me == Some(voice.user_id) {
                        if prev_voice_channel.is_none() && voice.channel_id.is_some() {
                            self.play_sound("connect");
                        } else if prev_voice_channel.is_some() && voice.channel_id.is_none() && self.voice_connected {
                            self.play_sound("disconnect");
                        }
                    } else if let Some(my_channel) = self.voice_channel {
                        if voice.channel_id == Some(my_channel) && prev_voice_channel != Some(my_channel) {
                            self.play_sound("join");
                        } else if prev_voice_channel == Some(my_channel) && voice.channel_id != Some(my_channel) {
                            self.play_sound("leave");
                        }
                    }
                }
                log::debug!("voice state event: user {} channel {:?}", voice.user_id, voice.channel_id);
                if me != Some(voice.user_id) {
                    return;
                }
                if voice.channel_id == self.voice_channel {
                    self.voice_session_id = Some(voice.session_id.clone());
                    self.try_start_voice();
                } else if voice.channel_id.is_none()
                    && self.voice_channel.is_some()
                    && !self.voice_connected
                {
                    // Discord refused the join (permissions, full channel,
                    // expired session) or disconnected us before connecting.
                    self.voice_channel = None;
                    self.voice_guild = None;
                    self.voice_session_id = None;
                    self.voice_server = None;
                    self.voice_started = false;
                    self.status_line = "voice: not connected".into();
                    self.toast_text("voice: could not join the channel");
                }
            }
            GatewayEvent::VoiceServerUpdate { guild_id, token, endpoint } => {
                log::debug!("voice server event: guild {guild_id:?} endpoint {endpoint:?}");
                if *guild_id == self.voice_guild {
                    if let Some(endpoint) = endpoint {
                        self.voice_server = Some((endpoint.clone(), token.clone()));
                        self.try_start_voice();
                    }
                }
            }
            GatewayEvent::GuildCreate(_) => {
                // Guilds arrive after READY; let auto-select run again so
                // the first server opens instead of a DM.
                self.apply_guild_order();
                if self.active_guild.is_none() {
                    self.auto_selected = false;
                }
                self.maybe_autojoin_voice();
            }
            GatewayEvent::MessageUpdate(message) => {
                self.invalidate_plan(message.channel_id, message.id);
            }
            GatewayEvent::MessageDelete { id, channel_id } => {
                self.invalidate_plan(*channel_id, *id);
            }
            GatewayEvent::MessageDeleteBulk { ids, channel_id } => {
                for id in ids {
                    self.invalidate_plan(*channel_id, *id);
                }
            }
            GatewayEvent::ChannelPinsUpdate { channel_id } => {
                // Pins are fetched on open; refresh the open pins view.
                if self.pinned_channel == Some(*channel_id) {
                    self.pins_loading = true;
                    self.request(Pending::Pins { channel_id: *channel_id }, RestRequest::FetchPins { channel_id: *channel_id });
                }
            }
            GatewayEvent::InviteCreate(invite) => {
                if let Some(settings) = &mut self.server_settings {
                    if invite.guild.as_ref().map(|g| g.id) == Some(settings.guild_id) {
                        settings.invites.push((**invite).clone());
                    }
                }
            }
            GatewayEvent::InviteDelete { channel_id, code } => {
                if let Some(settings) = &mut self.server_settings {
                    settings.invites.retain(|i| !(i.channel.as_ref().map(|c| c.id) == Some(*channel_id) && &i.code == code));
                }
            }
            GatewayEvent::ReactionAdd { channel_id, message_id, .. }
            | GatewayEvent::ReactionRemove { channel_id, message_id, .. }
            | GatewayEvent::ReactionRemoveAll { channel_id, message_id }
            | GatewayEvent::ReactionRemoveEmoji { channel_id, message_id, .. } => {
                self.invalidate_plan(*channel_id, *message_id);
            }
            GatewayEvent::StreamCreate(stream) | GatewayEvent::StreamUpdate(stream) => {
                self.streams.insert(stream.stream_key.clone(), (**stream).clone());
                self.stream = Some((**stream).clone());
            }
            GatewayEvent::StreamServerUpdate { stream_key, endpoint, token } => {
                if let Some(stream) = &mut self.stream {
                    if stream.stream_key == *stream_key {
                        stream.endpoint = Some(endpoint.clone());
                        stream.token = Some(token.clone());
                    }
                }
                if let Some(stream) = self.streams.get_mut(stream_key.as_str()) {
                    stream.endpoint = Some(endpoint.clone());
                    stream.token = Some(token.clone());
                }
                // Join the stream's media server (the socket that carries its
                // video tracks) once the gateway hands out endpoint + token.
                // The stream's RTC connection uses its own server/channel ids.
                let (server, channel) = self
                    .stream
                    .as_ref()
                    .map(|stream| (stream.rtc_server_id, stream.rtc_channel_id))
                    .unwrap_or((None, None));
                let channel = channel.or(self.voice_channel);
                if let (Some(channel), Some(session), Some(me)) =
                    (channel, self.voice_session_id.clone(), self.state.me.clone())
                {
                    let guild = server
                        .or_else(|| self.stream.as_ref().and_then(|stream| stream.guild_id()))
                        .or(self.voice_guild);
                    self.network
                        .stream_connect(stream_key.clone(), guild, channel, me.id, &session, &endpoint, &token);
                }
            }
            GatewayEvent::StreamDelete { stream_key } => {
                self.streams.remove(stream_key.as_str());
                if self.watching_stream.as_deref() == Some(stream_key.as_str()) {
                    self.watching_stream = None;
                }
                if self.stream.as_ref().map(|stream| &stream.stream_key) == Some(&stream_key) {
                    self.stream = None;
                    self.network.stream_disconnect();
                }
            }
            GatewayEvent::CallCreate(call) | GatewayEvent::CallUpdate(call) => {
                if self.state.channel(call.channel_id).map(|channel| channel.is_dm()).unwrap_or(false) {
                    if matches!(&event, GatewayEvent::CallCreate(_)) {
                        self.call_dismissed = false;
                        // Ring loudly even when looking at another
                        // screen: in-app toast + desktop notification.
                        let me_id = self.state.me.as_ref().map(|me| me.id);
                        let already_in = self.voice_channel == Some(call.channel_id)
                            || call.voice_states.iter().any(|v| v.user.as_ref().map(|u| u.id) == me_id && me_id.is_some());
                        if !already_in {
                            let name = call
                                .voice_states
                                .iter()
                                .find_map(|v| v.user.clone().filter(|u| Some(u.id) != me_id))
                                .map(|u| u.display_name().to_string())
                                .unwrap_or_else(|| self.state.channel_name(call.channel_id));
                            self.toast_text(format!("{name} is calling"));
                            desktop_notify("wcord", &format!("{name} is calling"));
                        }
                    }
                    self.call = Some((**call).clone());
                }
                self.sync_ringtone();
            }
            GatewayEvent::CallDelete { channel_id } => {
                if self.call.as_ref().map(|call| call.channel_id) == Some(*channel_id) {
                    self.call = None;
                    self.call_dismissed = false;
                }
                self.sync_ringtone();
            }
            GatewayEvent::RelationshipAdd(relationship) => {
                self.relationships.retain(|r| r.id != relationship.id);
                self.relationships.push((**relationship).clone());
            }
            GatewayEvent::RelationshipRemove { user_id } => {
                self.relationships.retain(|r| r.id != *user_id);
            }
            GatewayEvent::Fatal { code, reason } => {
                self.screen = Screen::Login;
                self.login_error = Some(match code {
                    Some(code) => format!("{reason} ({code})"),
                    None => reason.clone(),
                });
                self.network.set_token(None);
            }
            _ => {}
        }

        // Keep the open channel read and loaded.
        if let Some(channel_id) = self.active_channel {
            if let Some(last) = self.state.last_message_id(channel_id) {
                self.mark_read(channel_id, last);
            }
            if self.state.messages(channel_id).next().is_none() && !self.pending.values().any(|p| matches!(p, Pending::Messages { channel_id: c } if *c == channel_id)) {
                self.fetch_history(channel_id);
            }
        }
        if channel_selected {
            if let Some(channel_id) = self.active_channel {
                self.dispatch_plugins(PluginEvent::ChannelSelected(self.channel_view(channel_id)));
            }
        }
        if let Some(view) = dispatch_view {
            self.dispatch_plugins(view);
        }
        if !self.auto_selected && self.screen == Screen::Main {
            self.auto_select();
        }
    }

    pub(crate) fn handle_rest(&mut self, id: u64, outcome: RestOutcome) {
        let Some(pending) = self.pending.remove(&id) else { return };
        match outcome {
            RestOutcome::Me(user) => {
                // Kept for callers that fetch the current user explicitly.
                self.state.me = Some(user.clone());
                self.state.users.insert(user.id, user);
            }
            RestOutcome::Messages { channel_id, messages } => {
                let had_messages = self.state.messages(channel_id).next().is_some();
                self.state.prepend_messages(channel_id, messages);
                if had_messages && self.active_channel == Some(channel_id) {
                    // Keep the viewport anchored at the top after loading older
                    // messages: the draw pass clamps this to the new maximum.
                    self.scroll.insert(channel_id, f32::MAX);
                }
            }
            RestOutcome::MessageSent { channel_id, nonce, message } => {
                if let Pending::Send { local_id, .. } = pending {
                    self.state.remove_message(channel_id, local_id);
                }
                let _ = nonce;
                self.state.apply_message(message);
            }
            RestOutcome::MessageEdited { channel_id, message_id, content, edited_timestamp } => {
                self.invalidate_plan(channel_id, message_id);
                self.state.edit_message(channel_id, message_id, content, edited_timestamp);
                self.toast_text("message edited");
            }
            RestOutcome::MessageDeleted { channel_id, message_id } => {
                self.invalidate_plan(channel_id, message_id);
                self.state.remove_message(channel_id, message_id);
            }
            RestOutcome::Pins { channel_id, messages } => {
                if self.pinned_channel == Some(channel_id) {
                    self.pinned = messages;
                    self.pins_loading = false;
                }
            }
            RestOutcome::ScheduledEvents { guild_id, events } => {
                self.state.set_scheduled_events(guild_id, events);
                if self.events_guild == Some(guild_id) {
                    self.events_loading = false;
                }
                self.dirty = true;
            }
            RestOutcome::ScheduledEventCreated(event) => {
                if let Some(guild_id) = event.guild_id {
                    let list = self.state.scheduled_events.entry(guild_id).or_default();
                    if !list.iter().any(|e| e.id == event.id) {
                        list.push((*event).clone());
                    }
                }
                self.event_create = None;
                self.toast_text("event created");
                self.dirty = true;
            }
            RestOutcome::ScheduledEventEdited(event) => {
                if let Some(guild_id) = event.guild_id {
                    let list = self.state.scheduled_events.entry(guild_id).or_default();
                    match list.iter().position(|e| e.id == event.id) {
                        Some(index) => list[index] = (*event).clone(),
                        None => list.push((*event).clone()),
                    }
                }
                self.event_create = None;
                self.toast_text("event updated");
                self.dirty = true;
            }
            RestOutcome::GuildWebhooks(webhooks) => {
                if let Some(settings) = &mut self.server_settings {
                    settings.webhooks = webhooks;
                    settings.webhooks_loading = false;
                }
                self.dirty = true;
            }
            RestOutcome::WebhookCreated(webhook) => {
                if let Some(settings) = &mut self.server_settings {
                    if !settings.webhooks.iter().any(|w| w.id == webhook.id) {
                        settings.webhooks.push((*webhook).clone());
                    }
                    settings.webhook_picking = false;
                    settings.webhook_channel = None;
                    settings.webhook_name_focused = false;
                }
                self.toast_text("webhook created");
                self.dirty = true;
            }
            RestOutcome::GuildAutoModRules { guild_id, rules } => {
                self.state.automod_rules.insert(guild_id, rules);
                if let Some(settings) = &mut self.server_settings {
                    settings.automod_loading = false;
                }
                self.dirty = true;
            }
            RestOutcome::AutoModRuleCreated(rule) => {
                if let Some(guild_id) = rule.guild_id {
                    let list = self.state.automod_rules.entry(guild_id).or_default();
                    if !list.iter().any(|r| r.id == rule.id) {
                        list.push((*rule).clone());
                    }
                }
                if let Some(settings) = &mut self.server_settings {
                    settings.automod_form = None;
                }
                self.toast_text("rule created");
                self.dirty = true;
            }
            RestOutcome::GuildStickerCreated(sticker) => {
                if let Some(settings) = &self.server_settings {
                    let guild_id = settings.guild_id;
                    if let Some(guild) = self.state.guilds.get_mut(&guild_id) {
                        if !guild.stickers.iter().any(|s| s.id == sticker.id) {
                            guild.stickers.push(sticker);
                        }
                    }
                }
                if let Some(settings) = &mut self.server_settings {
                    settings.sticker_form = None;
                }
                self.toast_text("sticker added");
                self.dirty = true;
            }
            RestOutcome::GuildEmojiCreated(emoji) => {
                if let Some(settings) = &self.server_settings {
                    let guild_id = settings.guild_id;
                    if let Some(guild) = self.state.guilds.get_mut(&guild_id) {
                        if !guild.emojis.iter().any(|e| e.id == emoji.id) {
                            guild.emojis.push(emoji);
                        }
                    }
                }
                self.emoji_name_prompt = None;
                self.toast_text("emoji added");
                self.dirty = true;
            }
            RestOutcome::StageInstance(instance) => {
                match &pending {
                    Pending::InviteSpeaker { channel_id, user_id } => {
                        match instance {
                            Some(instance) => {
                                self.request(
                                    Pending::InviteSpeaker { channel_id: *channel_id, user_id: *user_id },
                                    RestRequest::InviteSpeaker {
                                        channel_id: *channel_id,
                                        instance_id: instance.id,
                                        user_id: *user_id,
                                    },
                                );
                            }
                            None => self.toast_text("no active stage to invite to"),
                        }
                    }
                    Pending::StageInstanceFetch { channel_id } => {
                        self.stage_instance = instance
                            .as_ref()
                            .map(|i| (*channel_id, i.id, i.topic.clone().unwrap_or_default()));
                    }
                    Pending::CreateStage { channel_id } => {
                        if let Some(i) = &instance {
                            self.stage_instance = Some((*channel_id, i.id, i.topic.clone().unwrap_or_default()));
                        }
                        self.toast_text("stage started");
                    }
                    Pending::EditStage { channel_id } => {
                        if let Some(i) = &instance {
                            self.stage_instance = Some((*channel_id, i.id, i.topic.clone().unwrap_or_default()));
                        }
                    }
                    _ => {}
                }
            }
            RestOutcome::SearchMessages(messages) => {
                // Only apply if the query hasn't moved on since firing.
                if let Pending::Search { query } = &pending {
                    if *query == self.search.text && self.search_open {
                        let mut by_channel: std::collections::HashMap<Snowflake, Vec<Message>> = std::collections::HashMap::new();
                        for message in &messages {
                            by_channel.entry(message.channel_id).or_default().push(message.clone());
                        }
                        for (channel_id, mut msgs) in by_channel {
                            msgs.sort_by_key(|m| m.id);
                            self.state.prepend_messages(channel_id, msgs);
                        }
                        self.search_results = messages
                            .iter()
                            .map(|m| SearchHit {
                                channel_id: m.channel_id,
                                message_id: m.id,
                                channel: self.state.channel_name(m.channel_id),
                                author: m.author.display_name().to_string(),
                                snippet: m.content.replace('\n', " ").chars().take(110).collect(),
                                timestamp: message_time(&m.timestamp),
                            })
                            .collect();
                        self.search_selected = 0;
                        self.dirty = true;
                    }
                }
            }
            RestOutcome::ChannelCreated(channel) => {
                self.state.apply(&wcord_core::discord::gateway::GatewayEvent::ChannelCreate(Box::new(channel)));
                self.toast_text("channel created");
            }
            RestOutcome::InviteCreated(invite) => {
                if matches!(pending, Pending::InvitePeopleCopy) {
                    let url = format!("https://discord.com/invite/{}", invite.code);
                    self.copy_text(&url);
                } else {
                    if let Some(settings) = &mut self.server_settings {
                        settings.invites.push((*invite).clone());
                    }
                    self.toast_text("invite created");
                }
            }
            RestOutcome::GuildInvites(invites) => {
                if let Some(settings) = &mut self.server_settings {
                    settings.invites = invites;
                    settings.invites_loading = false;
                }
            }
            RestOutcome::GuildBans(bans) => {
                if let Some(settings) = &mut self.server_settings {
                    if matches!(pending, Pending::BansFetch { append: true }) {
                        for ban in bans {
                            if !settings.bans.iter().any(|b| b.user.id == ban.user.id) {
                                settings.bans.push(ban);
                            }
                        }
                    } else {
                        settings.bans = bans;
                    }
                    settings.bans_loading = false;
                }
            }
            RestOutcome::AuditLog { entries, users } => {
                for user in users {
                    self.state.users.insert(user.id, user);
                }
                if let Some(settings) = &mut self.server_settings {
                    if matches!(pending, Pending::AuditFetch { append: true }) {
                        for entry in entries {
                            if !settings.audit_entries.iter().any(|e| e.id == entry.id) {
                                settings.audit_entries.push(entry);
                            }
                        }
                    } else {
                        settings.audit_entries = entries;
                        // Rebuild the actor filter menu from this page.
                        let mut actors: Vec<Snowflake> = Vec::new();
                        for entry in &settings.audit_entries {
                            if let Some(user_id) = entry.user_id {
                                if !actors.contains(&user_id) {
                                    actors.push(user_id);
                                }
                            }
                        }
                        settings.audit_actors = actors;
                        if let Some(selected) = settings.audit_user {
                            if !settings.audit_actors.contains(&selected) {
                                settings.audit_user = None;
                            }
                        }
                    }
                    settings.audit_loading = false;
                }
                self.dirty = true;
            }
            RestOutcome::Threads { channel_id, threads } => {
                if self.threads_channel == Some(channel_id) {
                    for thread in &threads {
                        self.state.insert_channel(thread.clone());
                    }
                    self.active_threads = threads;
                    self.threads_loading = false;
                }
            }
            RestOutcome::ArchivedThreads { channel_id, threads, has_more } => {
                let more = matches!(pending, Pending::ArchivedThreads { more: true, .. });
                self.apply_archived_threads(channel_id, threads, has_more, more);
            }
            RestOutcome::ApplicationCommands { scope, commands, app_names } => {
                self.slash_loading.remove(&scope);
                self.slash_app_names.extend(app_names);
                let count = commands.len();
                self.slash_commands.insert(scope, commands);
                log::debug!("slash commands for {scope:?}: {count}");
                self.update_slashes();
            }
            RestOutcome::Typing | RestOutcome::Acked => {}
            RestOutcome::Done => match pending {
                Pending::FriendAction { .. } | Pending::AddFriendByName => {
                    // The action went through; re-read the list so the entry
                    // moves to its new section.
                    self.request(Pending::Relationships, RestRequest::FetchRelationships);
                }
                Pending::JoinServer { label } => {
                    self.add_server = None;
                    self.toast_text(format!("joined {label}"));
                }
                Pending::SlashRun { name, .. } => {
                    self.toast_text(format!("/{name} sent"));
                }
                Pending::Pin { channel_id, .. } => {
                    self.toast_text("pins updated");
                    if self.pins_open && self.pinned_channel == Some(channel_id) {
                        self.request(Pending::Pins { channel_id }, RestRequest::FetchPins { channel_id });
                    }
                }
                Pending::AddGroupRecipient { user_id, .. } => {
                    if let Some(user) = self.state.users.get(&user_id) {
                        self.toast_text(format!("added {}", user.display_name()));
                    }
                }
                Pending::MoveMember { user_id, .. } => {
                    if let Some(user) = self.state.users.get(&user_id) {
                        self.toast_text(format!("moved {}", user.display_name()));
                    }
                }
                Pending::InviteSpeaker { user_id, .. } => {
                    if let Some(user) = self.state.users.get(&user_id) {
                        self.toast_text(format!("invited {} to speak", user.display_name()));
                    }
                }
                Pending::EndStage { .. } => {
                    self.toast_text("stage ended");
                }
                Pending::UnbanMember { user_id, .. } => {
                    if let Some(user) = self.state.users.get(&user_id) {
                        self.toast_text(format!("unbanned {}", user.display_name()));
                    }
                }
                Pending::DeleteEvent { .. } => {
                    self.toast_text("event deleted");
                }
                Pending::DeleteEmoji { emoji, .. } => {
                    self.toast_text(format!("deleted :{}:", emoji.name));
                }
                Pending::DeleteAutoMod { rule, .. } => {
                    self.toast_text(format!("deleted rule {}", rule.name));
                }
                Pending::DeleteSticker { sticker, .. } => {
                    self.toast_text(format!("deleted sticker {}", sticker.name));
                }
                Pending::DeleteWebhook { webhook, .. } => {
                    let label = webhook.name.clone().unwrap_or_else(|| "webhook".to_string());
                    self.toast_text(format!("deleted {label}"));
                }
                _ => {}
            },
            RestOutcome::Invite(invite) => {
                if let Some(panel) = &mut self.add_server {
                    panel.loading = false;
                    panel.error = invite
                        .guild
                        .is_none()
                        .then(|| "that invite is not for a server".to_string());
                    panel.preview = Some(*invite);
                }
            }
            RestOutcome::GuildMembers { guild_id, members } => {
                let count = members.len();
                let last = members
                    .last()
                    .and_then(|member| member.user.as_ref().map(|user| user.id));
                self.state.merge_members(guild_id, members);
                self.members_loading.remove(&guild_id);
                match last {
                    Some(last) if count >= 1000 => {
                        self.members_next.insert(guild_id, Some(last));
                    }
                    _ => {
                        self.members_next.remove(&guild_id);
                        self.members_complete.insert(guild_id);
                    }
                }
            }
            RestOutcome::DiscoverableGuilds { guilds, total, offset } => {
                if let Some(panel) = &mut self.add_server {
                    panel.discover_loading = false;
                    panel.discover_total = total;
                    if offset == 0 {
                        panel.guilds = guilds;
                    } else {
                        panel.guilds.extend(guilds);
                    }
                }
            }
            RestOutcome::Relationships(relationships) => {
                self.relationships = relationships;
            }
            RestOutcome::Profile(profile) => {
                if let Pending::Profile { user_id } = pending {
                    if let Some(open) = &mut self.profile {
                        if open.user_id == user_id {
                            // Seed the nickname editor from the fetched
                            // guild member when we did not already have it.
                            if open.nick.text.is_empty() {
                                if let Some(nick) = profile.guild_member.as_ref().and_then(|m| m.nick.clone()) {
                                    open.nick = TextInput::new(nick);
                                }
                            }
                            // Seed the bio editor on our own profile.
                            if Some(user_id) == self.state.me.as_ref().map(|me| me.id) && open.bio.text.is_empty() {
                                if let Some(bio) = profile.user_profile.as_ref().and_then(|p| p.bio.clone()) {
                                    open.bio = TextInput::new(bio);
                                }
                            }
                            open.data = Some(*profile);
                            open.loading = false;
                        }
                    }
                }
            }
            RestOutcome::Gifs(gifs) => {
                if let Some(picker) = &mut self.gif_picker {
                    picker.results = gifs;
                    picker.loading = false;
                    picker.scroll = 0.0;
                    picker.selected = 0;
                    picker.nav_active = false;
                }
            }
            RestOutcome::DmCreated(channel) => {
                let id = channel.id;
                self.state.insert_private_channel(channel);
                self.active_guild = None;
                self.select_channel(id);
            }
            RestOutcome::ThreadCreated(channel) => {
                let id = channel.id;
                self.state.insert_channel(channel);
                if let Some(parent) = self.state.channel(id).and_then(|c| c.parent_id) {
                    if let Some(guild_id) = self.state.channel(parent).and_then(|c| c.guild_id) {
                        self.active_guild = Some(guild_id);
                    }
                }
                self.select_channel(id);
                self.request(
                    Pending::JoinThread { thread_id: id },
                    RestRequest::JoinThread { thread_id: id },
                );
                self.toast_text("thread created");
            }
            RestOutcome::Error { status, message, retry_after } => {
                if let Pending::MoveMember { guild_id, user_id, prev_state } = &pending {
                    if let Some(guild) = self.state.guilds.get_mut(guild_id) {
                        guild.voice_states.retain(|s| s.user_id != *user_id);
                        if let Some(prev) = prev_state {
                            guild.voice_states.push(prev.clone());
                        }
                    }
                }
                if let Pending::DeleteAutoMod { guild_id, index, rule } = &pending {
                    let list = self.state.automod_rules.entry(*guild_id).or_default();
                    let at = (*index).min(list.len());
                    list.insert(at, rule.clone());
                }
                if let Pending::DeleteSticker { guild_id, index, sticker } = &pending {
                    if let Some(guild) = self.state.guilds.get_mut(guild_id) {
                        let at = (*index).min(guild.stickers.len());
                        guild.stickers.insert(at, sticker.clone());
                    }
                }
                if let Pending::DeleteWebhook { index, webhook } = &pending {
                    if let Some(settings) = &mut self.server_settings {
                        let at = (*index).min(settings.webhooks.len());
                        settings.webhooks.insert(at, webhook.clone());
                    }
                }
                if let Pending::DeleteEmoji { guild_id, index, emoji } = &pending {
                    if let Some(guild) = self.state.guilds.get_mut(guild_id) {
                        let at = (*index).min(guild.emojis.len());
                        guild.emojis.insert(at, emoji.clone());
                    }
                }
                if let Pending::DeleteEvent { guild_id, index, event } = &pending {
                    let list = self.state.scheduled_events.entry(*guild_id).or_default();
                    let at = (*index).min(list.len());
                    list.insert(at, event.clone());
                }
                if let Pending::UnbanMember { user_id, index, ban, .. } = &pending {
                    if let Some(settings) = &mut self.server_settings {
                        let at = (*index).min(settings.bans.len());
                        settings.bans.insert(at, ban.clone());
                    }
                    let _ = user_id;
                }
                if let Pending::ServerVoiceMod { guild_id, user_id, prev_mute, prev_deaf } = &pending {
                    if let Some(guild) = self.state.guilds.get_mut(guild_id) {
                        for state in guild.voice_states.iter_mut().filter(|s| s.user_id == *user_id) {
                            state.mute = *prev_mute;
                            state.deaf = *prev_deaf;
                        }
                    }
                }
                if let Pending::EventInterest { guild_id, event_id, prev } = &pending {
                    if *prev {
                        self.state.subscribed_events.insert(*event_id);
                    } else {
                        self.state.subscribed_events.remove(event_id);
                    }
                    if let Some(list) = self.state.scheduled_events.get_mut(guild_id) {
                        for event in list.iter_mut().filter(|e| e.id == *event_id) {
                            event.user_count = Some(if *prev {
                                event.user_count.unwrap_or(0) + 1
                            } else {
                                event.user_count.unwrap_or(0).saturating_sub(1)
                            });
                        }
                    }
                }
                if let Pending::StageMute { guild_id, user_id, prev_mute, .. } = &pending {
                    if let Some(guild) = self.state.guilds.get_mut(guild_id) {
                        for state in guild.voice_states.iter_mut().filter(|s| s.user_id == *user_id) {
                            state.mute = *prev_mute;
                        }
                    }
                }
                if let Pending::AddGroupRecipient { channel_id, user_id } = pending {
                    // Roll back the optimistic recipient add.
                    if let Some(channel) = self.state.channels.get_mut(&channel_id) {
                        channel.recipients.retain(|u| u.id != user_id);
                    }
                }
                if let Pending::GuildMembers { guild_id } = pending {
                    self.members_loading.remove(&guild_id);
                }
                if let Pending::SlashIndex { scope } = pending {
                    self.slash_loading.remove(&scope);
                }
                if let Pending::SlashRun { text, .. } = &pending {
                    // Put the refused command back in the composer to fix.
                    if self.composer.text.is_empty() {
                        self.composer.set(text.clone());
                        self.update_slashes();
                    }
                }
                if matches!(pending, Pending::ArchivedThreads { .. }) {
                    self.archived_loading = false;
                }
                if matches!(pending, Pending::Threads { .. }) {
                    self.threads_loading = false;
                }
                if matches!(pending, Pending::Gifs) {
                    if let Some(picker) = &mut self.gif_picker {
                        picker.loading = false;
                    }
                }
                // Autocomplete failures are background noise (the app may
                // simply not implement it); never toast them. A failed
                // active-threads refresh is also silent when the browser
                // already shows the gateway-state list.
                let silent = matches!(pending, Pending::Autocomplete)
                    || matches!(pending, Pending::StageInstanceFetch { .. })
                    || matches!(pending, Pending::AuditFetch { append: true })
                    || matches!(pending, Pending::BansFetch { append: true })
                    || (matches!(pending, Pending::Threads { .. })
                        && !self.active_threads.is_empty());
                if !silent {
                    let text = match status {
                        Some(status) => format!("request failed ({status}): {message}"),
                        None => format!("request failed: {message}"),
                    };
                    let text = match retry_after {
                        Some(seconds) if seconds > 1.0 => format!("{text} (retry in {seconds:.1}s)"),
                        _ => text,
                    };
                    self.toast_text(text);
                }
                if let Pending::Send { channel_id, local_id, content, reply_to, reply_mention, files, .. } = pending {
                    self.state.remove_message(channel_id, local_id);
                    self.composer.set(content);
                    for file in files {
                        if self.attachments.len() < 5 {
                            self.attachments.push(file);
                        }
                    }
                    self.reply_mention = reply_mention;
                    if let Some(message_id) = reply_to {
                        self.reply_to = Some(ReplyTarget {
                            channel_id,
                            message_id,
                            author: self
                                .state
                                .messages(channel_id)
                                .find(|m| m.id == message_id)
                                .map(|m| m.author.display_name().to_string())
                                .unwrap_or_else(|| "message".into()),
                        });
                    }
                }
            }
        }
        self.dirty = true;
    }

    pub fn auto_select(&mut self) {
        // If the last session ended in DMs (no guild ever picked), reopen
        // the last DM instead of a guild.
        if self.config.last_guild.is_none() {
            if let Some(dm) = self
                .last_channel
                .get(&0)
                .copied()
                .filter(|id| self.state.channel(*id).map(|c| c.is_dm()).unwrap_or(false))
            {
                self.select_channel(dm);
                self.auto_selected = true;
                return;
            }
        }
        // Prefer the last active guild, then the first guild that has a
        // text channel. Guilds arrive after READY (as GUILD_CREATE), so
        // this also runs again then.
        let mut candidates: Vec<Snowflake> = Vec::new();
        if let Some(last) = self.config.last_guild {
            if self.state.guild_order.contains(&last) {
                candidates.push(last);
            }
        }
        for id in &self.state.guild_order {
            if !candidates.contains(id) {
                candidates.push(*id);
            }
        }
        for guild_id in candidates {
            if let Some(id) = self
                .state
                .guild_sidebar(guild_id)
                .iter()
                .find_map(|row| match row {
                    wcord_core::SidebarRow::Channel { id }
                        if !self.state.channel(*id).map(|c| c.is_voice_like()).unwrap_or(false) =>
                    {
                        Some(*id)
                    }
                    _ => None,
                })
            {
                self.active_guild = Some(guild_id);
                self.load_members(guild_id);
                self.select_channel(id);
                self.auto_selected = true;
                return;
            }
        }
        if self.active_guild.is_none() {
            if let Some(id) = self.state.dm_channels().first().copied() {
                self.select_channel(id);
                self.auto_selected = true;
            }
        }
    }

    pub fn select_channel(&mut self, channel_id: Snowflake) {
        log::debug!("select_channel {channel_id}");
        self.friends_open = false;
        // Park what was being written in the old channel and pick the new
        // channel's draft back up, like Discord does.
        if let Some(previous) = self.active_channel.filter(|previous| *previous != channel_id) {
            self.save_draft(previous);
        }
        if self.pinned_channel != Some(channel_id) {
            self.pins_open = false;
            self.pinned_channel = None;
        }
        if self.threads_channel != Some(channel_id) {
            self.threads_open = false;
            self.threads_channel = None;
        }
        self.active_channel = Some(channel_id);
        self.composer_focused = true;
        // Leaving a forum abandons its half-written post.
        if self.state.channel(channel_id).map(|c| c.kind) != Some(wcord_core::discord::model::CHANNEL_FORUM) {
            self.forum_create = false;
            self.forum_title_focus = false;
            self.forum_tags.clear();
        }
        // Entering a stage channel learns its active instance (topic
        // display, moderator controls); leaving drops the cached one.
        if self.state.channel(channel_id).map(|c| c.kind) == Some(wcord_core::discord::model::CHANNEL_STAGE) {
            let already = self.stage_instance.as_ref().map(|(ch, _, _)| *ch == channel_id).unwrap_or(false);
            let in_flight = self
                .pending
                .values()
                .any(|p| matches!(p, Pending::StageInstanceFetch { channel_id: c } if *c == channel_id));
            if !already && !in_flight {
                self.request(
                    Pending::StageInstanceFetch { channel_id },
                    RestRequest::FetchStageInstance { channel_id },
                );
            }
        } else if self.stage_instance.as_ref().map(|(ch, _, _)| *ch == channel_id).unwrap_or(false) {
            self.stage_instance = None;
        }
        self.reply_to = None;
        self.editing = None;
        if let Some(draft) = self.drafts.remove(&channel_id) {
            self.composer = draft.text;
            self.reply_to = draft.reply;
            self.editing = draft.editing;
            self.attachments = draft.attachments;
        }
        let mut persist_last_channel = false;
        if let Some(channel) = self.state.channel(channel_id) {
            let guild_key = channel.guild_id.unwrap_or(0);
            if let Some(guild_id) = channel.guild_id {
                self.active_guild = Some(guild_id);
                if self.config.last_guild != Some(guild_id) {
                    self.config.last_guild = Some(guild_id);
                    persist_last_channel = true;
                }
            }
            // Voice channels are views, not readable history: do not
            // restore into them on the next visit. DMs key under guild 0.
            if channel.is_text_like() {
                let changed = self.last_channel.get(&guild_key).copied() != Some(channel_id);
                self.last_channel.insert(guild_key, channel_id);
                if changed {
                    self.config
                        .last_channels
                        .retain(|(guild, _)| *guild != guild_key);
                    self.config.last_channels.push((guild_key, channel_id));
                    persist_last_channel = true;
                }
            }
            // Threads are not readable until the account joins them, and
            // Discord does not auto-join on click the way the web client does.
            if channel.is_thread() && !channel.thread_metadata.as_ref().map(|m| m.archived).unwrap_or(false) {
                if self.joined_threads.insert(channel_id) {
                    self.request(
                        Pending::JoinThread { thread_id: channel_id },
                        RestRequest::JoinThread { thread_id: channel_id },
                    );
                }
            }
        }
        if persist_last_channel {
            self.save_config();
        }
        self.channel_scroll = 0.0;
        self.member_scroll = 0.0;
        let text_like = self.state.channel(channel_id).map(|c| c.is_text_like()).unwrap_or(false);
        if text_like {
            // Snapshot the unread span before we mark everything read,
            // so the new-messages bar can refer back to it.
            match (self.state.last_read(channel_id), self.state.last_message_id(channel_id)) {
                (Some(read), Some(last)) if read < last => {
                    self.unread_anchor.insert(channel_id, (read, last));
                }
                _ => {
                    self.unread_anchor.remove(&channel_id);
                }
            }
            if let Some(last) = self.state.last_message_id(channel_id) {
                self.mark_read(channel_id, last);
            }
            if self.state.messages(channel_id).next().is_none() {
                self.fetch_history(channel_id);
            }
            // Slash commands for this scope, fetched once and cached.
            self.ensure_slash_commands();
            self.autocomplete_pending = None;
            self.autocomplete_choices.clear();
            self.autocomplete_last_key.clear();
            self.autocomplete_nonce.clear();
            self.update_slashes();
        }
        self.scroll.insert(channel_id, 0.0);
        self.dispatch_plugins(PluginEvent::ChannelSelected(self.channel_view(channel_id)));
        self.dirty = true;
    }

    /// Cycle the active guild by `delta` along the rail order (Alt+arrows).
    pub fn cycle_guild(&mut self, delta: isize) {
        let order = &self.state.guild_order;
        if order.is_empty() {
            return;
        }
        let cur = self
            .active_guild
            .and_then(|active| order.iter().position(|id| *id == active))
            .map(|i| i as isize)
            .unwrap_or(if delta >= 0 { -1 } else { 0 });
        let next = (cur + delta).rem_euclid(order.len() as isize) as usize;
        let guild_id = order[next];
        self.select_guild(Some(guild_id));
    }

    pub fn select_guild(&mut self, guild_id: Option<Snowflake>) {
        self.friends_open = false;
        self.active_guild = guild_id;
        self.channel_scroll = 0.0;
        self.member_scroll = 0.0;
        if let Some(guild_id) = guild_id {
            // Reveal the member row when its folder is collapsed.
            if let Some(fidx) = self.folder_index_of(guild_id) {
                if !self.folder_is_open(fidx) {
                    let key = self.folder_key(fidx);
                    self.config.open_server_folders.push(key);
                    self.save_config();
                }
            }
            self.load_members(guild_id);
        }
        match guild_id {
            Some(guild_id) => {
                if let Some(channel) = self
                    .last_channel
                    .get(&guild_id)
                    .copied()
                    .filter(|id| self.state.channel(*id).map(|c| c.is_text_like()).unwrap_or(false))
                {
                    self.select_channel(channel);
                } else if let Some(id) = self
                    .state
                    .guild_sidebar(guild_id)
                    .iter()
                    .find_map(|row| match row {
                        wcord_core::SidebarRow::Channel { id }
                            if !self.state.channel(*id).map(|c| c.is_voice_like()).unwrap_or(false) =>
                        {
                            Some(*id)
                        }
                        _ => None,
                    })
                {
                    self.select_channel(id);
                } else {
                    self.active_channel = None;
                }
            }
            None => {
                let restored = self
                    .last_channel
                    .get(&0)
                    .copied()
                    .filter(|id| self.state.channel(*id).map(|c| c.is_dm()).unwrap_or(false));
                if let Some(id) = restored.or_else(|| self.state.dm_channels().first().copied()) {
                    self.select_channel(id);
                } else {
                    self.active_channel = None;
                }
            }
        }
        self.dirty = true;
    }

    fn fetch_history(&mut self, channel_id: Snowflake) {
        if self.loaded_older.contains(&channel_id) {
            return;
        }
        self.loaded_older.insert(channel_id);
        let before = self.state.messages(channel_id).next().map(|m| m.id);
        self.request(
            Pending::Messages { channel_id },
            RestRequest::FetchMessages { channel_id, before, limit: 50 },
        );
    }

    pub fn load_older(&mut self) {
        let Some(channel_id) = self.active_channel else { return };
        let oldest = self.state.messages(channel_id).next().map(|m| m.id);
        if oldest.is_none() {
            return;
        }
        if self.pending.values().any(|p| matches!(p, Pending::Messages { channel_id: c } if *c == channel_id)) {
            return;
        }
        self.request(
            Pending::Messages { channel_id },
            RestRequest::FetchMessages { channel_id, before: oldest, limit: 50 },
        );
    }

    /// Desktop notification for a mention or DM in a channel that is not
    /// currently open. Throttled so a burst of messages does not spawn a
    /// process per message.
    fn maybe_notify(&mut self, message: &Message) {
        if self.config.streamer_mode || !self.config.notifications {
            return;
        }
        if self.state.me.as_ref().map(|me| me.id == message.author.id).unwrap_or(false) {
            return;
        }
        if self.active_channel == Some(message.channel_id) {
            return;
        }
        if self.is_channel_muted(message.channel_id) {
            return;
        }
        let is_dm = self.state.channel(message.channel_id).map(|c| c.is_dm()).unwrap_or(false);
        let mentioned = message
            .mentions
            .iter()
            .any(|u| self.state.me.as_ref().map(|me| me.id == u.id).unwrap_or(false));
        if !is_dm && !mentioned {
            return;
        }
        let now = Instant::now();
        if self.last_notification.map(|t| now.duration_since(t) < Duration::from_secs(3)).unwrap_or(false) {
            return;
        }
        self.last_notification = Some(now);
        let channel = self.state.channel_name(message.channel_id);
        let title = if is_dm { channel } else { format!("#{channel}") };
        let content = truncate_width(
            &crate::view::strip_markdown(&message.content),
            140.0,
            12.0,
            false,
        );
        let body = if content.is_empty() {
            format!("{} sent an attachment", message.author.display_name())
        } else {
            format!("{}: {content}", message.author.display_name())
        };
        self.play_sound(if mentioned { "mention" } else { "notification" });
        desktop_notify(&title, &body);
    }

    pub fn is_guild_muted(&self, guild_id: Snowflake) -> bool {
        self.config.muted_guilds.contains(&guild_id)
    }

    /// Channel muted directly, or via its guild (DMs only via direct mute).
    pub fn is_channel_muted(&self, channel_id: Snowflake) -> bool {
        self.config.muted_channels.contains(&channel_id)
            || self
                .state
                .channel(channel_id)
                .and_then(|channel| channel.guild_id)
                .map(|guild_id| self.is_guild_muted(guild_id))
                .unwrap_or(false)
    }

    pub fn toggle_mute_channel(&mut self, channel_id: Snowflake) {
        toggle_id(&mut self.config.muted_channels, channel_id);
        self.save_config();
        self.dirty = true;
    }

    pub fn toggle_mute_guild(&mut self, guild_id: Snowflake) {
        toggle_id(&mut self.config.muted_guilds, guild_id);
        self.save_config();
        self.dirty = true;
    }

    pub fn mark_read(&mut self, channel_id: Snowflake, message_id: Snowflake) {        self.state.mark_read(channel_id, Some(message_id));
        let now = Instant::now();
        let throttle = self.last_ack_sent.map(|t| now.duration_since(t) < Duration::from_secs(2)).unwrap_or(false);
        if !throttle {
            self.last_ack_sent = Some(now);
            self.request(Pending::Ack, RestRequest::AckMessage { channel_id, message_id });
        }
    }

    // ------------------------------------------------------------ messages

    /// Whether the account may post in the open channel.
    pub fn can_send_here(&self) -> bool {
        match (self.active_channel, self.state.me.as_ref()) {
            (Some(channel), Some(me)) => self.state.can_send_messages(channel, me.id),
            _ => true,
        }
    }

    /// Set our presence status (online/idle/dnd/invisible), persist
    /// it and tell the gateway.
    pub fn set_status(&mut self, status: &str) {
        self.config.status = status.to_string();
        self.save_config();
        self.network.set_presence_custom(status, &self.config.custom_status.clone());
        self.status_menu = false;
        self.status_custom_focus = false;
        self.dirty = true;
    }

    /// Set (or clear, when empty) the custom status text.
    pub fn set_custom_status(&mut self, text: &str) {
        self.config.custom_status = text.to_string();
        self.save_config();
        self.network
            .set_presence_custom(&self.config.status.clone(), text);
        self.status_custom_focus = false;
        self.dirty = true;
    }

    /// Playback volume multiplier for a user (1.0 = unchanged).
    pub fn user_volume(&self, user_id: Snowflake) -> f32 {
        self.user_volumes.get(&user_id).copied().unwrap_or(1.0)
    }

    /// Set (and remember) one user's playback volume, 0..=2.
    /// Persisted to config (rounded to 2dp; unchanged values at that
    /// precision skip the write so slider drags stay cheap).
    pub fn set_user_volume(&mut self, user_id: Snowflake, volume: f32) {
        let volume = volume.clamp(0.0, 2.0);
        self.user_volumes.insert(user_id, volume);
        self.network.set_user_volume(user_id, volume);
        let rounded = (volume * 100.0).round() / 100.0;
        let previous = self
            .config
            .user_volumes
            .iter()
            .find(|(id, _)| *id == user_id)
            .map(|(_, value)| *value);
        if previous != Some(rounded) {
            match self.config.user_volumes.iter_mut().find(|(id, _)| *id == user_id) {
                Some(entry) => entry.1 = rounded,
                None => self.config.user_volumes.push((user_id, rounded)),
            }
            self.save_config();
        }
        self.dirty = true;
    }

    /// Mark a channel read up to its newest known message (the
    /// context menu's "Mark As Read").
    /// Mark every unread channel in a guild read, acknowledging each on
    /// the server (bypassing the single-channel ack throttle).
    pub fn mark_guild_read(&mut self, guild_id: Snowflake) {
        let channels = self.state.guild_channels(guild_id);
        self.mark_channels_read(&channels);
    }

    /// Mark every unread DM/GC read, acknowledging each on the server.
    pub fn mark_all_dms_read(&mut self) {
        let channels = self.state.dm_channels();
        self.mark_channels_read(&channels);
    }

    fn mark_channels_read(&mut self, channels: &[Snowflake]) {
        let mut acked = 0;
        for &channel_id in channels {
            let Some(channel) = self.state.channel(channel_id) else { continue };
            if !channel.is_text_like() || self.state.unread(channel_id) == 0 && self.state.mentions(channel_id) == 0 {
                continue;
            }
            match self.state.last_message_id(channel_id) {
                Some(last) => {
                    self.state.mark_read(channel_id, Some(last));
                    self.request(Pending::Ack, RestRequest::AckMessage { channel_id, message_id: last });
                    acked += 1;
                }
                None => self.state.mark_read(channel_id, None),
            }
            if self.active_channel == Some(channel_id) {
                self.unread_anchor.remove(&channel_id);
            }
        }
        if acked > 0 {
            self.last_ack_sent = Some(Instant::now());
        }
        self.dirty = true;
    }

    pub fn mark_channel_read(&mut self, channel_id: Snowflake) {
        match self.state.last_message_id(channel_id) {
            Some(last) => self.mark_read(channel_id, last),
            None => self.state.mark_read(channel_id, None),
        }
        if self.active_channel == Some(channel_id) {
            self.unread_anchor.remove(&channel_id);
        }
        self.dirty = true;
    }

    /// Close a DM conversation (the context menu's "Close DM").
    pub fn close_dm(&mut self, channel_id: Snowflake) {
        let was_active = self.active_channel == Some(channel_id);
        self.state.remove_dm(channel_id);
        self.unread_anchor.remove(&channel_id);
        if was_active {
            self.composer.clear();
            match self.state.dm_channels().into_iter().next() {
                Some(next) => self.select_channel(next),
                None => {
                    self.active_channel = None;
                    if let Some(guild) = self.state.guild_order.first().copied() {
                        self.select_guild(Some(guild));
                    }
                }
            }
        }
        self.dirty = true;
    }

    /// Whether slowmode is currently bypassed for this channel
    /// (administrators and channel/message managers, plus DMs).
    pub fn slowmode_bypass(&self, channel_id: Snowflake) -> bool {
        let Some(me) = &self.state.me else { return false };
        let perms = self.state.permissions_for(channel_id, me.id);
        perms & (wcord_core::discord::model::PERM_ADMINISTRATOR
            | wcord_core::discord::model::PERM_MANAGE_CHANNELS
            | wcord_core::discord::model::PERM_MANAGE_MESSAGES)
            != 0
    }

    /// Remaining slowmode wait in this channel, if any is in effect
    /// for us right now.
    pub fn slowmode_remaining(&self, channel_id: Snowflake) -> Option<std::time::Duration> {
        if self.slowmode_bypass(channel_id) {
            return None;
        }
        let until = *self.slowmode_until.get(&channel_id)?;
        let remaining = until.checked_duration_since(Instant::now())?;
        if remaining.is_zero() {
            None
        } else {
            Some(remaining)
        }
    }

    /// Toggle the poll composer (question + answers above the box).
    pub fn toggle_poll_compose(&mut self) {
        self.poll_compose = !self.poll_compose;
        if self.poll_compose {
            self.forum_create = false;
            self.forum_title_focus = false;
            self.forum_tags.clear();
            self.poll_focus = 1;
            self.composer_focused = false;
        } else {
            self.poll_focus = 0;
        }
        self.dirty = true;
    }

    /// Vote on a poll answer (optimistic local tally; the gateway's
    /// MESSAGE_UPDATE confirms). Single-choice polls move the vote.
    pub fn vote_poll(&mut self, channel_id: Snowflake, message_id: Snowflake, answer_id: i32) {
        use wcord_core::discord::model::{PollAnswerCount, PollResults};
        let Some(message) = self
            .state
            .messages
            .get_mut(&channel_id)
            .and_then(|queue| queue.iter_mut().find(|m| m.id == message_id))
        else {
            return;
        };
        let Some(poll) = &mut message.poll else { return };
        if poll.results.as_ref().map(|r| r.is_finalized).unwrap_or(false) {
            return;
        }
        if let Some(expiry) = &poll.expiry {
            if expiry.as_str() < crate::widgets::now_iso().as_str() {
                return;
            }
        }
        if !poll.answers.iter().any(|a| a.answer_id == answer_id) {
            return;
        }
        let multi = poll.allow_multiselect;
        let results = poll.results.get_or_insert_with(|| PollResults {
            is_finalized: false,
            answer_counts: poll
                .answers
                .iter()
                .map(|a| PollAnswerCount { id: a.answer_id, count: 0, me_voted: false })
                .collect(),
        });
        if !results.answer_counts.iter().any(|c| c.id == answer_id) {
            results.answer_counts.push(PollAnswerCount { id: answer_id, count: 0, me_voted: false });
        }
        if multi {
            let entry = results.answer_counts.iter_mut().find(|c| c.id == answer_id).unwrap();
            if entry.me_voted {
                entry.me_voted = false;
                entry.count = entry.count.saturating_sub(1);
            } else {
                entry.me_voted = true;
                entry.count += 1;
            }
        } else {
            for entry in results.answer_counts.iter_mut() {
                if entry.id == answer_id {
                    if !entry.me_voted {
                        entry.me_voted = true;
                        entry.count += 1;
                    }
                } else if entry.me_voted {
                    entry.me_voted = false;
                    entry.count = entry.count.saturating_sub(1);
                }
            }
        }
        drop(message);
        self.request(
            Pending::Server,
            RestRequest::VotePoll { channel_id, message_id, answer_id },
        );
        self.dirty = true;
    }

    pub fn send_composer(&mut self) {
        let Some(channel_id) = self.active_channel else { return };
        // In a forum's create-post mode, Enter publishes the post
        // (title field + composer body) instead of a plain message.
        if self.forum_create {
            let content = self.composer.text.trim().to_string();
            let mut name = self.forum_title.text.trim().to_string();
            if name.is_empty() {
                name = content.lines().next().unwrap_or("").trim().chars().take(100).collect();
            }
            if name.is_empty() || content.is_empty() {
                self.toast_text("add a title and a message for the post");
                return;
            }
            let tags = std::mem::take(&mut self.forum_tags);
            self.request(
                Pending::CreateForumPost { channel_id },
                RestRequest::CreateForumPost { channel_id, name, content, tags },
            );
            self.composer.clear();
            self.clear_persisted_draft(channel_id);
            self.forum_title.clear();
            self.forum_create = false;
            self.forum_title_focus = false;
            self.dirty = true;
            return;
        }
        if self.poll_compose {
            use wcord_core::discord::model::{Poll, PollAnswer, PollMedia, PollQuestion};
            if let Some(remaining) = self.slowmode_remaining(channel_id) {
                self.toast_text(format!("Slow down - try again in {}s", remaining.as_secs().max(1)));
                return;
            }
            if !self.attachments.is_empty() {
                self.toast_text("polls cannot have attachments");
                return;
            }
            let question = self.poll_question.text.trim().to_string();
            let answers: Vec<String> = self
                .poll_answers
                .iter()
                .map(|a| a.text.trim().to_string())
                .filter(|a| !a.is_empty())
                .collect();
            if question.is_empty() || answers.len() < 2 {
                self.toast_text("add a question and at least two answers");
                return;
            }
            let content = self.composer.text.trim().to_string();
            let nonce = make_nonce(self.next_request_id);
            let local_id = u64::MAX - self.next_request_id;
            self.next_request_id += 1;
            let allow_multiselect = self.poll_multiselect;
            let poll = Poll {
                question: PollQuestion { text: question.clone() },
                answers: answers
                    .iter()
                    .enumerate()
                    .map(|(i, text)| PollAnswer {
                        answer_id: i as i32 + 1,
                        poll_media: PollMedia { text: Some(text.clone()), emoji: None },
                    })
                    .collect(),
                expiry: Some(crate::widgets::iso_after_secs(86_400)),
                allow_multiselect,
                layout_type: 1,
                results: None,
            };
            let message = Message {
                id: local_id,
                channel_id,
                author: self.state.me.clone().unwrap_or_default(),
                content: content.clone(),
                timestamp: now_iso(),
                nonce: Some(serde_json::Value::String(nonce.clone())),
                pending: true,
                poll: Some(poll),
                ..Message::default()
            };
            self.state.add_local_message(message);
            self.request(
                Pending::Send {
                    channel_id,
                    nonce: nonce.clone(),
                    local_id,
                    content: content.clone(),
                    reply_to: None,
                    reply_mention: false,
                    files: Vec::new(),
                },
                RestRequest::SendPoll {
                    channel_id,
                    content,
                    nonce,
                    question,
                    answers,
                    duration_secs: 86_400,
                    allow_multiselect,
                },
            );
            let rate = self.state.channel(channel_id).map(|c| c.rate_limit_per_user).unwrap_or(0);
            if rate > 0 && !self.slowmode_bypass(channel_id) {
                self.slowmode_until
                    .insert(channel_id, Instant::now() + std::time::Duration::from_secs(rate as u64));
            }
            self.composer.clear();
            self.clear_persisted_draft(channel_id);
            self.poll_question.clear();
            for answer in &mut self.poll_answers {
                answer.clear();
            }
            self.poll_multiselect = false;
            self.poll_compose = false;
            self.poll_focus = 0;
            self.scroll.insert(channel_id, 0.0);
            self.dirty = true;
            return;
        }
        if !self.can_send_here() {
            return;
        }
        let mut content = self.composer.text.trim().to_string();
        // Discord accepts attachment-only messages, but an edit needs text.
        if content.is_empty() && (self.attachments.is_empty() || self.editing.is_some()) {
            return;
        }
        if let Some(edit) = self.editing.clone() {
            self.composer.clear();
            self.request(
                Pending::Edit { channel_id: edit.channel_id, message_id: edit.message_id },
                RestRequest::EditMessage {
                    channel_id: edit.channel_id,
                    message_id: edit.message_id,
                    content: content.clone(),
                },
            );
            self.editing = None;
            return;
        }
        if let Some(remaining) = self.slowmode_remaining(channel_id) {
            self.toast_text(format!("Slow down - try again in {}s", remaining.as_secs().max(1)));
            return;
        }
        // "//" escapes to a literal leading slash; a single "/" runs a
        // slash command instead of sending a message.
        if content.starts_with("//") {
            content.remove(0);
        } else if self.try_run_slash_command(&content, channel_id) {
            return;
        }
        let reply_to = self.reply_to.as_ref().map(|r| r.message_id);
        let nonce = make_nonce(self.next_request_id);
        let local_id = u64::MAX - self.next_request_id;
        self.next_request_id += 1;

        let author = self.state.me.clone().unwrap_or_default();
        let files = std::mem::take(&mut self.attachments);
        let message = Message {
            id: local_id,
            channel_id,
            author,
            content: content.clone(),
            timestamp: now_iso(),
            nonce: Some(serde_json::Value::String(nonce.clone())),
            pending: true,
            attachments: files
                .iter()
                .map(|path| Attachment {
                    id: 0,
                    filename: path.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_string(),
                    size: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
                    url: String::new(),
                    content_type: None,
                    width: None,
                    height: None,
                })
                .collect(),
            ..Message::default()
        };
        self.state.add_local_message(message);
        log::debug!(
            "send message: channel {channel_id} nonce {nonce} chars {} files {}",
            content.chars().count(),
            files.len()
        );
        let reply_mention = self.reply_mention;
        let request = if files.is_empty() {
            RestRequest::SendMessage { channel_id, content: content.clone(), nonce: nonce.clone(), reply_to, reply_mention }
        } else {
            RestRequest::SendMessageWithFiles { channel_id, content: content.clone(), nonce: nonce.clone(), reply_to, reply_mention, files: files.clone() }
        };
        self.request(
            Pending::Send {
                channel_id,
                nonce,
                local_id,
                content,
                reply_to,
                reply_mention,
                files,
            },
            request,
        );
        let rate = self.state.channel(channel_id).map(|c| c.rate_limit_per_user).unwrap_or(0);
        if rate > 0 && !self.slowmode_bypass(channel_id) {
            self.slowmode_until
                .insert(channel_id, Instant::now() + std::time::Duration::from_secs(rate as u64));
        }
        self.composer.clear();
        self.play_sound("sent");
        self.reply_to = None;
        self.clear_persisted_draft(channel_id);
        self.scroll.insert(channel_id, 0.0);
        self.dirty = true;
    }

    pub fn send_plain(&mut self, channel_id: Snowflake, content: String) {
        if content.trim().is_empty() {
            return;
        }
        let nonce = make_nonce(self.next_request_id);
        self.request(
            Pending::Send { channel_id, nonce: nonce.clone(), local_id: u64::MAX - self.next_request_id, content: content.clone(), reply_to: None, reply_mention: false, files: Vec::new() },
            RestRequest::SendMessage { channel_id, content, nonce, reply_to: None, reply_mention: false },
        );
    }

    pub fn delete_message(&mut self, channel_id: Snowflake, message_id: Snowflake) {
        self.request(
            Pending::Delete { channel_id, message_id },
            RestRequest::DeleteMessage { channel_id, message_id },
        );
    }

    pub fn start_edit(&mut self, channel_id: Snowflake, message_id: Snowflake) {
        if let Some(message) = self.state.messages(channel_id).find(|m| m.id == message_id) {
            self.composer.set(message.content.clone());
            self.composer_focused = true;
            self.editing = Some(EditTarget { channel_id, message_id });
        }
    }

    pub fn send_typing(&mut self) {
        let Some(channel_id) = self.active_channel else { return };
        if !self.can_send_here() {
            return;
        }
        let now = Instant::now();
        if self.last_typing_sent.map(|t| now.duration_since(t) < Duration::from_secs(8)).unwrap_or(false) {
            return;
        }
        self.last_typing_sent = Some(now);
        self.request(Pending::Typing, RestRequest::SendTyping { channel_id });
    }

    pub fn open_dm(&mut self, user_id: Snowflake) {
        self.request(Pending::CreateDm { recipient_id: user_id }, RestRequest::CreateDm { recipient_id: user_id });
    }

    /// Open the system file chooser and attach what the user picks.
    pub fn pick_files(&mut self) {
        let mut dialog = rfd::FileDialog::new();
        if let Some(home) = std::env::var_os("HOME") {
            let pictures = PathBuf::from(home).join("Pictures");
            if pictures.is_dir() {
                dialog = dialog.set_directory(pictures);
            }
        }
        let Some(files) = dialog.pick_files() else { return };
        for path in files {
            if self.attachments.len() >= 5 {
                self.toast_text("at most 5 attachments per message");
                break;
            }
            self.attachments.push(path);
        }
        self.dirty = true;
    }

    // -------------------------------------------------------------- friends

    /// Show the friends list and refresh it from Discord.
    pub fn open_friends(&mut self) {
        self.friends_open = true;
        self.active_channel = None;
        self.request(Pending::Relationships, RestRequest::FetchRelationships);
        self.dirty = true;
    }

    /// Accept every incoming friend request.
    pub fn accept_all_friend_requests(&mut self) {
        let pending: Vec<Snowflake> = self
            .relationships
            .iter()
            .filter(|relationship| relationship.kind == RELATIONSHIP_INCOMING)
            .map(|relationship| relationship.id)
            .collect();
        if pending.is_empty() {
            return;
        }
        for user_id in &pending {
            self.request(
                Pending::FriendAction { action: FriendAction::Accept },
                RestRequest::AddFriend { user_id: *user_id },
            );
        }
        self.toast_text(format!("accepted {}", pending.len()));
        self.dirty = true;
    }

    /// Send the username in the friends add field as a friend request.
    pub fn send_friend_request(&mut self) {
        let username = self.friend_input.text.trim().to_string();
        if username.is_empty() {
            return;
        }
        self.request(
            Pending::AddFriendByName,
            RestRequest::AddFriendByName { username: username.clone() },
        );
        self.friend_input.clear();
        self.toast_text(format!("friend request sent to {username}"));
        self.dirty = true;
    }

    /// Run a friend-list action against Discord.
    pub fn friend_action(&mut self, user_id: Snowflake, action: FriendAction) {
        let request = match action {
            FriendAction::Accept => RestRequest::AddFriend { user_id },
            FriendAction::Block => RestRequest::BlockUser { user_id },
            FriendAction::Ignore
            | FriendAction::Cancel
            | FriendAction::Remove
            | FriendAction::Unblock => RestRequest::RemoveRelationship { user_id },
        };
        self.request(Pending::FriendAction { action }, request);
        self.toast_text(match action {
            FriendAction::Accept => "friend request accepted",
            FriendAction::Ignore => "friend request ignored",
            FriendAction::Cancel => "friend request cancelled",
            FriendAction::Remove => "friend removed",
            FriendAction::Block => "user blocked",
            FriendAction::Unblock => "user unblocked",
        });
        self.dirty = true;
    }

    /// Open the profile panel for a user.
    /// Play or stop one MP3 attachment.
    pub fn toggle_audio(&mut self, url: String, name: String) {
        if self.playing_audio.as_deref() == Some(name.as_str()) {
            self.stop_audio();
        } else {
            self.player.play(url, name.clone());
            self.playing_audio = Some(name);
            self.dirty = true;
        }
    }

    pub fn stop_audio(&mut self) {
        self.player.stop();
        self.playing_audio = None;
        self.dirty = true;
    }

    /// Play an MP4 in the in-app video overlay.
    pub fn play_video(&mut self, url: String, name: String) {
        let slot = self.video_player.play(url.clone(), name.clone());
        self.video = Some(VideoView {
            name,
            slot,
            texture_id: crate::media::url_id(&format!("video:{url}")),
            generation: 0,
            paused: false,
        });
        self.dirty = true;
    }

    pub fn stop_video(&mut self) {
        self.video_player.stop();
        self.video = None;
        self.dirty = true;
    }

    /// Step zoom through fit → 100% → 200% → 300% (and back), resetting
    /// the pan when returning to fit.
    pub fn viewer_zoom_step(&mut self, direction: isize) {
        let Some(viewer) = &mut self.viewer else { return };
        const LEVELS: [f32; 3] = [1.0, 2.0, 3.0];
        let current = match viewer.zoom {
            None => -1isize,
            Some(z) => LEVELS.iter().position(|level| (level - z).abs() < 0.01).map(|i| i as isize).unwrap_or(-1),
        };
        let next = (current + direction).clamp(-1, LEVELS.len() as isize - 1);
        viewer.zoom = if next < 0 { None } else { Some(LEVELS[next as usize]) };
        if viewer.zoom.is_none() {
            viewer.pan = (0.0, 0.0);
        }
        self.dirty = true;
    }

    pub fn viewer_reset_zoom(&mut self) {
        if let Some(viewer) = &mut self.viewer {
            viewer.zoom = None;
            viewer.pan = (0.0, 0.0);
            self.dirty = true;
        }
    }

    /// Pan the zoomed image, clamped so at least ~80 px of it stays on
    /// screen on every side.
    pub fn viewer_pan_by(&mut self, delta: Vec2) {
        let Some(viewer) = &mut self.viewer else { return };
        let Some(scale) = viewer.zoom else { return };
        let max_x = ((viewer.view_w * scale - self.screen_size.x).max(0.0) / 2.0 + 80.0);
        let max_y = ((viewer.view_h * scale - self.screen_size.y).max(0.0) / 2.0 + 80.0);
        viewer.pan = (
            (viewer.pan.0 + delta.x).clamp(-max_x, max_x),
            (viewer.pan.1 + delta.y).clamp(-max_y, max_y),
        );
        self.dirty = true;
    }

    /// Open a bot modal dialog (deduped by interaction id; text-display
    /// rows become static lines, label rows keep their wrapper).
    pub fn open_modal(&mut self, open: ModalOpen) {
        if self
            .modal
            .as_ref()
            .map(|modal| modal.interaction_id == open.id)
            .unwrap_or(false)
        {
            return;
        }
        // Entity-select options from guild state (capped; the modal's own
        // server-provided string options travel in the field definition).
        let guild_id = open
            .guild_id
            .or_else(|| self.state.channel(open.channel_id).and_then(|channel| channel.guild_id));
        let (user_options, role_options, channel_options): (
            Vec<(String, String, String)>,
            Vec<(String, String, String)>,
            Vec<(String, String, String)>,
        ) = match guild_id.and_then(|id| self.state.guilds.get(&id)) {
            Some(guild) => {
                let users = guild
                    .members
                    .iter()
                    .filter_map(|member| {
                        let user = member.user.as_ref()?;
                        Some((
                            member.display_name().to_string(),
                            user.id.to_string(),
                            user.username.clone(),
                        ))
                    })
                    .take(100)
                    .collect::<Vec<_>>();
                let roles = guild
                    .roles
                    .iter()
                    .filter(|role| role.id != guild.id)
                    .map(|role| (role.name.clone(), role.id.to_string(), String::new()))
                    .collect::<Vec<_>>();
                let channels = guild
                    .channels
                    .iter()
                    .filter(|channel| !channel.is_thread() && channel.kind != 4)
                    .map(|channel| {
                        let name = channel.name.clone().unwrap_or_default();
                        let label = if channel.is_text_like() {
                            format!("#{name}")
                        } else {
                            name
                        };
                        (label, channel.id.to_string(), String::new())
                    })
                    .collect::<Vec<_>>();
                (users, roles, channels)
            }
            None => (Vec::new(), Vec::new(), Vec::new()),
        };
        let mut fields: Vec<ModalFieldState> = Vec::new();
        let mut items: Vec<ModalItem> = Vec::new();
        let mut push_field = |field: &ModalField, row_group: usize, row_is_label: bool, row_label: String, row_description: String, fields: &mut Vec<ModalFieldState>, items: &mut Vec<ModalItem>| {
            let label = field
                .label
                .clone()
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| {
                    if row_label.is_empty() {
                        field.custom_id.clone()
                    } else {
                        row_label.clone()
                    }
                });
            let default_value = field
                .value
                .clone()
                .or_else(|| field.values.first().map(|value| match value {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                }))
                .unwrap_or_default();
            let index = fields.len();
            // Radio/checkbox groups default to required=true in the API
            // when the bot omits the field; text inputs and selects
            // default to false.
            let required = field.required.unwrap_or(matches!(field.raw_type, 19 | 21 | 22 | 23 | 28));
            let options: Vec<(String, String, String)> = match field.raw_type {
                3 | 21 | 22 => field
                    .options
                    .iter()
                    .map(|option| {
                        (
                            option.label.clone(),
                            option.value.clone(),
                            option.description.clone().unwrap_or_default(),
                        )
                    })
                    .collect(),
                5 => user_options.clone(),
                6 => role_options.clone(),
                7 => user_options.iter().cloned().chain(role_options.iter().cloned()).collect(),
                8 => channel_options.clone(),
                _ => Vec::new(),
            };
            let from_values: Vec<String> = field
                .values
                .iter()
                .map(|value| match value {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .filter(|value| !value.is_empty())
                .collect();
            let selected: Vec<String> = match field.raw_type {
                // Checkbox groups fall back to the options marked default.
                21 | 22 if from_values.is_empty() => field
                    .options
                    .iter()
                    .filter(|option| option.default)
                    .map(|option| option.value.clone())
                    .collect(),
                23 => {
                    if field.default_value.as_ref().and_then(|v| v.as_bool()).unwrap_or(false) {
                        vec!["true".to_string()]
                    } else {
                        Vec::new()
                    }
                }
                _ => from_values,
            };
            // Checkbox groups default max_values to the option count.
            let max_values = match field.raw_type {
                21 | 23 => 1,
                22 => field.max_values.unwrap_or(options.len() as u32).max(1),
                _ => field.max_values.unwrap_or(1).max(1),
            };
            fields.push(ModalFieldState {
                custom_id: field.custom_id.clone(),
                label,
                raw_type: field.raw_type,
                style: field.style,
                required,
                placeholder: field.placeholder.clone().unwrap_or_default(),
                input: TextInput::new(match field.raw_type {
                    // Color pickers start from their numeric default,
                    // shown as editable hex text.
                    28 => field
                        .default_value
                        .as_ref()
                        .and_then(|v| v.as_u64())
                        .map(|v| format!("#{v:06X}"))
                        .unwrap_or_default(),
                    _ => field.value.clone().unwrap_or_default(),
                }),
                min_length: field.min_length,
                max_length: field.max_length,
                row_group,
                row_is_label,
                row_label,
                supported: matches!(field.raw_type, 3 | 4 | 5 | 6 | 7 | 8 | 19 | 21 | 22 | 23 | 28),
                files: Vec::new(),
                file_types: field.file_types.clone(),
                description: row_description,
                default_value,
                options,
                selected,
                min_values: if required {
                    field.min_values.unwrap_or(1).max(1)
                } else {
                    field.min_values.unwrap_or(0)
                },
                max_values,
            });
            items.push(ModalItem::Field(index));
        };
        for (row_index, row) in open.data.components.iter().enumerate() {
            match row.raw_type {
                10 => {
                    if let Some(content) = &row.content {
                        if !content.trim().is_empty() {
                            items.push(ModalItem::Text(content.clone()));
                        }
                    }
                }
                18 => {
                    if let Some(field) = &row.component {
                        push_field(field, row_index, true, row.label.clone().unwrap_or_default(), row.description.clone().unwrap_or_default(), &mut fields, &mut items);
                    }
                }
                _ => {
                    for field in &row.components {
                        push_field(field, row_index, false, String::new(), String::new(), &mut fields, &mut items);
                    }
                }
            }
        }
        if fields.is_empty() && items.is_empty() {
            log::warn!("modal {} had no usable components; ignoring", open.id);
            return;
        }
        let focus = fields.iter().position(|field| field.supported).unwrap_or(0);
        self.modal_select_open = None;
        self.modal = Some(ModalForm {
            interaction_id: open.id,
            application_id: open.application_id,
            channel_id: open.channel_id,
            guild_id: open.guild_id,
            custom_id: open.data.custom_id,
            title: open.data.title,
            items,
            fields,
            focus,
        });
        self.dirty = true;
    }

    /// Focused modal field's text input, if any (selects have none).
    pub fn modal_focused_input(&mut self) -> Option<&mut TextInput> {
        let modal = self.modal.as_mut()?;
        let index = modal.focus;
        modal
            .fields
            .get_mut(index)
            .filter(|field| field.supported && matches!(field.raw_type, 4 | 28))
            .map(|field| &mut field.input)
    }

    /// Open the system file chooser for a file-upload field and append
    /// the picks (respecting the field's max count and type filter).
    pub fn pick_modal_files(&mut self, index: usize) {
        let file_types = match self.modal.as_ref().and_then(|m| m.fields.get(index)) {
            Some(field) if field.raw_type == 19 => field.file_types.clone(),
            _ => return,
        };
        let mut dialog = rfd::FileDialog::new();
        if let Some(home) = std::env::var_os("HOME") {
            let pictures = std::path::PathBuf::from(home).join("Pictures");
            if pictures.is_dir() {
                dialog = dialog.set_directory(pictures);
            }
        }
        for filter in modal_file_filters(&file_types) {
            dialog = dialog.add_filter(&filter.0, &filter.1);
        }
        let Some(picked) = dialog.pick_files() else { return };
        // Collect the outcome first so the toast can be shown after the
        // borrow of self.modal ends.
        let toast: Option<String> = {
            let Some(modal) = &mut self.modal else { return };
            let Some(field) = modal.fields.get_mut(index) else { return };
            modal.focus = index;
            let label = field.label.clone();
            let mut toast = None;
            for path in picked {
                if (field.files.len() as u32) >= field.max_values.max(1) {
                    toast = Some(format!("{} allows at most {} files", label, field.max_values.max(1)));
                    break;
                }
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !modal_file_accepted(&file_types, name) {
                    toast = Some(format!("{name} does not match the accepted file types"));
                    continue;
                }
                field.files.push(path);
            }
            toast
        };
        if let Some(message) = toast {
            self.toast_text(message);
        }
        self.dirty = true;
    }

    /// Remove every picked file from a file-upload field.
    pub fn clear_modal_files(&mut self, index: usize) {
        if let Some(modal) = &mut self.modal {
            if let Some(field) = modal.fields.get_mut(index) {
                field.files.clear();
            }
        }
        self.dirty = true;
    }

    /// Open/close the dropdown for a select field (also focuses it).
    pub fn toggle_modal_select(&mut self, index: usize) {
        self.modal_select_open = if self.modal_select_open == Some(index) {
            None
        } else {
            Some(index)
        };
        if let Some(modal) = &mut self.modal {
            modal.focus = index;
        }
        self.dirty = true;
    }

    /// Choose (or, for multi-selects, toggle) an option value.
    pub fn choose_modal_option(&mut self, index: usize, value: &str) {
        let over_max = self.modal.as_ref().and_then(|modal| modal.fields.get(index)).map(|field| {
            field.raw_type != 23
                && field.max_values > 1
                && !field.selected.iter().any(|v| v == value)
                && (field.selected.len() as u32) >= field.max_values
        }).unwrap_or(false);
        if over_max {
            self.toast_text("too many selections");
            return;
        }
        let Some(modal) = &mut self.modal else { return };
        modal.focus = index;
        let Some(field) = modal.fields.get_mut(index) else { return };
        if field.raw_type == 23 {
            // A lone checkbox toggles on/off.
            if field.selected.iter().any(|v| v == "true") {
                field.selected.clear();
            } else {
                field.selected = vec!["true".to_string()];
            }
        } else if field.max_values <= 1 {
            field.selected = vec![value.to_string()];
            self.modal_select_open = None;
        } else if let Some(position) = field.selected.iter().position(|v| v == value) {
            field.selected.remove(position);
        } else {
            field.selected.push(value.to_string());
        }
        self.dirty = true;
    }

    /// Cycle modal focus across supported fields.
    pub fn modal_cycle_focus(&mut self, delta: isize) {
        let Some(modal) = &mut self.modal else { return };
        let supported: Vec<usize> = modal
            .fields
            .iter()
            .enumerate()
            .filter(|(_, field)| field.supported)
            .map(|(index, _)| index)
            .collect();
        if supported.is_empty() {
            return;
        }
        let current = supported.iter().position(|index| *index == modal.focus).unwrap_or(0) as isize;
        let next = (current + delta).rem_euclid(supported.len() as isize) as usize;
        modal.focus = supported[next];
        self.dirty = true;
    }

    /// The submit-shaped JSON for one modal field, per component type:
    /// radio groups send a single `value` (or null), checkbox groups and
    /// selects send `values`, a lone checkbox sends a boolean `value`,
    /// text inputs send their text, and unsupported fields echo their
    /// defaults in the same shape. File uploads send the global staged
    /// indices ("0", "1", ...) assigned from `next_file`, which the
    /// caller advances field by field in submit order.
    pub(crate) fn modal_field_json(field: &ModalFieldState, next_file: &mut usize) -> serde_json::Value {
        match field.raw_type {
            21 => serde_json::json!({
                "type": field.raw_type,
                "custom_id": field.custom_id,
                "value": field.selected.first(),
            }),
            23 => serde_json::json!({
                "type": field.raw_type,
                "custom_id": field.custom_id,
                "value": field.selected.iter().any(|v| v == "true"),
            }),
            28 => serde_json::json!({
                "type": field.raw_type,
                "custom_id": field.custom_id,
                "value": parse_hex_color(&field.input.text),
            }),
            19 => {
                let start = *next_file;
                *next_file += field.files.len();
                serde_json::json!({
                    "type": field.raw_type,
                    "custom_id": field.custom_id,
                    "values": (start..start + field.files.len()).map(|i| i.to_string()).collect::<Vec<_>>(),
                })
            }
            3 | 5 | 6 | 7 | 8 | 22 => serde_json::json!({
                "type": field.raw_type,
                "custom_id": field.custom_id,
                "values": field.selected,
            }),
            _ => {
                let value = if field.supported {
                    field.input.text.clone()
                } else {
                    field.default_value.clone()
                };
                serde_json::json!({
                    "type": field.raw_type,
                    "custom_id": field.custom_id,
                    "value": value,
                })
            }
        }
    }

    /// Validate and submit the open modal (type-5 interaction), closing
    /// it on success. Validation failures keep it open with a toast.
    pub fn submit_modal(&mut self) {
        let Some(modal) = &self.modal else { return };
        for field in &modal.fields {
            if !field.supported {
                continue;
            }
            if field.raw_type == 28 {
                // Color picker: the hex text must parse (or be empty
                // when not required, submitting null).
                if parse_hex_color(&field.input.text).is_none() {
                    if field.required {
                        self.toast_text(if field.input.text.trim().is_empty() {
                            format!("{} is required", field.label)
                        } else {
                            "enter a hex color like #57F287".into()
                        });
                        return;
                    }
                    if !field.input.text.trim().is_empty() {
                        self.toast_text("enter a hex color like #57F287");
                        return;
                    }
                }
                continue;
            }
            if field.raw_type != 4 {
                let count = if field.raw_type == 19 {
                    field.files.len() as u32
                } else {
                    field.selected.len() as u32
                };
                let noun = if field.raw_type == 19 { "files" } else { "options" };
                if field.required && count == 0 {
                    self.toast_text(format!("{} is required", field.label));
                    return;
                }
                if count < field.min_values {
                    self.toast_text(format!("pick at least {} {} for {}", field.min_values, noun, field.label));
                    return;
                }
                if count > field.max_values {
                    self.toast_text(format!("pick at most {} {} for {}", field.max_values, noun, field.label));
                    return;
                }
                continue;
            }
            let value = &field.input.text;
            let len = value.chars().count() as u32;
            if field.required && value.trim().is_empty() {
                self.toast_text(format!("{} is required", field.label));
                return;
            }
            if let Some(min) = field.min_length {
                if len < min && !(value.is_empty() && !field.required) {
                    self.toast_text(format!("{} needs at least {min} characters", field.label));
                    return;
                }
            }
            if let Some(max) = field.max_length {
                if len > max {
                    self.toast_text(format!("{} allows at most {max} characters", field.label));
                    return;
                }
            }
        }
        if self.state.gateway_session_id.is_empty() {
            self.toast_text("not connected yet - cannot submit the form");
            return;
        }
        // Rebuild the original rows: action rows group their fields,
        // label rows wrap theirs.
        let mut rows: Vec<serde_json::Value> = Vec::new();
        let mut current_group: Option<usize> = None;
        // File uploads are staged in field order; the indices assigned
        // here are the values the REST worker uploads and references.
        let mut next_file = 0usize;
        let mut staged_files: Vec<std::path::PathBuf> = Vec::new();
        for field in &modal.fields {
            let field_json = Self::modal_field_json(field, &mut next_file);
            if field.raw_type == 19 {
                staged_files.extend(field.files.iter().cloned());
            }
            if current_group != Some(field.row_group) {
                current_group = Some(field.row_group);
                if field.row_is_label {
                    rows.push(serde_json::json!({
                        "type": 18,
                        "label": field.row_label,
                        "component": field_json,
                    }));
                } else {
                    rows.push(serde_json::json!({
                        "type": 1,
                        "components": [field_json],
                    }));
                }
            } else if field.row_is_label {
                // A label row holds exactly one component; extra fields in
                // the same group fall back to an action row.
                rows.push(serde_json::json!({
                    "type": 1,
                    "components": [field_json],
                }));
                current_group = None;
            } else if let Some(last) = rows.last_mut() {
                if let Some(components) = last.get_mut("components").and_then(|v| v.as_array_mut()) {
                    components.push(field_json);
                }
            }
        }
        let modal = self.modal.take().expect("checked above");
        self.modal_select_open = None;
        let nonce = make_nonce(self.next_request_id);
        self.next_request_id += 1;
        let payload = wcord_core::discord::rest::modal_submit_body(
            modal.channel_id,
            modal.guild_id,
            &nonce,
            &self.state.gateway_session_id.clone(),
            modal.application_id,
            modal.interaction_id,
            &modal.custom_id,
            serde_json::Value::Array(rows),
        );
        log::debug!("submit modal {}: {}", modal.custom_id, payload);
        if staged_files.is_empty() {
            self.request(
                Pending::Component,
                RestRequest::RunApplicationCommand { payload, files: Vec::new() },
            );
        } else {
            self.request(
                Pending::Component,
                RestRequest::SubmitModalWithFiles { payload, channel_id: modal.channel_id, files: staged_files },
            );
        }
        self.dirty = true;
    }

    /// Move to the next/previous sibling image in the viewer (wrapping).
    pub fn viewer_step(&mut self, delta: isize) {
        let Some(viewer) = &mut self.viewer else { return };
        if viewer.siblings.len() <= 1 {
            return;
        }
        let len = viewer.siblings.len() as isize;
        viewer.index = ((viewer.index as isize + delta).rem_euclid(len)) as usize;
        viewer.zoom = None;
        viewer.pan = (0.0, 0.0);
        let (url, filename) = viewer.siblings[viewer.index].clone();
        viewer.url = url;
        viewer.filename = filename;
        viewer.id = crate::media::url_id(&viewer.url);
        self.dirty = true;
    }

    /// Pause/resume playback; on a finished video this replays from 0.
    pub fn toggle_video_pause(&mut self) {
        let Some(video) = &mut self.video else { return };
        let finished = video.slot.lock().map(|shared| shared.finished).unwrap_or(false);
        if finished {
            self.video_player.seek_to(0.0);
            video.paused = false;
            self.video_player.set_paused(false);
        } else {
            video.paused = !video.paused;
            self.video_player.set_paused(video.paused);
        }
        self.dirty = true;
    }

    /// Seek by a relative offset (keyboard arrows), clamped to the media.
    pub fn seek_video_relative(&mut self, delta: f64) {
        let Some(video) = &self.video else { return };
        let (position, duration) = video
            .slot
            .lock()
            .map(|shared| (shared.position_sec, shared.duration_sec))
            .unwrap_or((0.0, 0.0));
        if duration > 0.0 {
            self.video_player.seek_to((position + delta).clamp(0.0, duration));
            self.dirty = true;
        }
    }

    /// Drag update for the seek/volume bars: map the pointer x onto the
    /// bar's fraction. Called from cursor-move while a bar drag is active.
    pub fn video_drag_to(&mut self, position: Vec2) {
        match self.video_drag {
            Some(VideoDrag::Seek) => {
                let rect = self.hit.video_seek;
                if rect.w > 0.0 {
                    let fraction = ((position.x - rect.x) / rect.w).clamp(0.0, 1.0);
                    self.seek_video(fraction);
                }
            }
            Some(VideoDrag::Volume) => {
                let rect = self.hit.video_volume;
                if rect.w > 0.0 {
                    let fraction = ((position.x - rect.x) / rect.w).clamp(0.0, 1.0);
                    self.set_media_volume(fraction);
                }
            }
            None => {}
        }
    }

    /// Seek to a fraction (0..1) of the video's duration.
    pub fn seek_video(&mut self, fraction: f32) {
        let Some(video) = &self.video else { return };
        let duration = video.slot.lock().map(|shared| shared.duration_sec).unwrap_or(0.0);
        if duration > 0.0 {
            self.video_player.seek_to(duration * fraction.clamp(0.0, 1.0) as f64);
            self.dirty = true;
        }
    }

    /// Drain decoder events.
    pub(crate) fn poll_video(&mut self) {
        for event in self.video_player.events() {
            match event {
                VideoEvent::Started { name } => {
                    if let Some(video) = &mut self.video {
                        video.name = name;
                    }
                }
                VideoEvent::Finished => self.video = None,
                VideoEvent::Error(error) => {
                    self.video = None;
                    self.toast_text(format!("video: {error}"));
                }
            }
            self.dirty = true;
        }
    }

    /// Jump to a message in its channel: switch guild/channel and
    /// scroll to it, fetching the surrounding page first when the
    /// message is not in the local cache yet.
    pub fn jump_to_message(&mut self, channel_id: Snowflake, message_id: Snowflake) {
        self.select_channel(channel_id);
        let cached = self.state.messages(channel_id).any(|m| m.id == message_id);
        if !cached {
            self.request(
                Pending::Messages { channel_id },
                RestRequest::FetchMessagesAround { channel_id, around: message_id },
            );
        }
        self.pending_jump = Some((channel_id, message_id));
        self.dirty = true;
    }

    /// Open a message link in the system browser. Only http(s) URLs
    /// are ever handed out, so a crafted message cannot run programs.
    /// Discord message links to known guilds/channels jump internally
    /// instead of launching the browser.
    pub fn open_url(&mut self, url: &str) {
        if !is_openable_url(url) {
            return;
        }
        if let Some((guild_id, channel_id, message_id)) = message_link_target(url) {
            let guild_known = guild_id.map(|g| self.state.guilds.contains_key(&g)).unwrap_or(true);
            if guild_known && self.state.channel(channel_id).is_some() {
                if let Some(guild_id) = guild_id {
                    self.select_guild(Some(guild_id));
                }
                self.jump_to_message(channel_id, message_id);
                return;
            }
        }
        if let Some(code) = invite_link_code(url) {
            // Invite links open the in-app join preview.
            self.open_add_server();
            if let Some(panel) = &mut self.add_server {
                panel.invite.set(&code);
            }
            self.resolve_invite();
            return;
        }
        for program in ["xdg-open", "gio", "gnome-open", "kde-open"] {
            let mut command = std::process::Command::new(program);
            if program == "gio" {
                command.args(["open", url]);
            } else {
                command.arg(url);
            }
            if command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().is_ok() {
                return;
            }
        }
        self.toast_text("no browser opener found (xdg-open)");
    }

    /// Hand unsupported audio to a system player.
    pub fn open_external_media(&mut self, url: String, name: String) {
        for program in ["ffplay", "vlc", "gst-play-1.0"] {
            let mut command = std::process::Command::new(program);
            match program {
                "ffplay" => {
                    command.args(["-autoexit", "-window_title", &name, &url]);
                }
                _ => {
                    command.arg(&url);
                }
            }
            if command.spawn().is_ok() {
                return;
            }
        }
        self.toast_text("no media player found (ffplay, vlc or gst-play)");
    }

    /// Drain finished playback events.
    pub(crate) fn poll_player(&mut self) {
        for event in self.player.events() {
            match event {
                PlayerEvent::Started { name } => self.playing_audio = Some(name),
                PlayerEvent::Finished => self.playing_audio = None,
                PlayerEvent::Error(error) => {
                    self.playing_audio = None;
                    self.toast_text(format!("audio: {error}"));
                }
            }
            self.dirty = true;
        }
    }

    /// Open the profile panel for a user.
    /// Open the pinned messages panel for the active channel.
    pub fn open_pins(&mut self) {
        let Some(channel_id) = self.active_channel else { return };
        self.pins_open = true;
        self.pinned_channel = Some(channel_id);
        self.pins_loading = true;
        self.pinned.clear();
        self.pins_scroll = 0.0;
        self.request(Pending::Pins { channel_id }, RestRequest::FetchPins { channel_id });
    }

    pub fn close_pins(&mut self) {
        self.pins_open = false;
        self.pinned_channel = None;
    }

    /// Open the scheduled-events panel for the active guild (fetching
    /// the live list with interested counts).
    pub fn open_events(&mut self) {
        let Some(guild_id) = self.active_guild else { return };
        self.events_open = true;
        self.events_guild = Some(guild_id);
        self.events_loading = true;
        self.request(
            Pending::ScheduledEvents { guild_id },
            RestRequest::FetchScheduledEvents { guild_id },
        );
    }

    pub fn close_events(&mut self) {
        self.events_open = false;
        self.events_guild = None;
        self.events_loading = false;
        self.event_create = None;
    }

    /// Whether our member can create scheduled events (MANAGE_EVENTS
    /// or ADMINISTRATOR, or the guild owner).
    pub fn can_create_events(&self, guild_id: Snowflake) -> bool {
        self.guild_perm_check(guild_id, (1u64 << 33) | (1 << 3))
    }

    /// Open the create-event form (moderators only; the button is
    /// hidden otherwise, this is a second guard).
    pub fn open_event_create(&mut self) {
        let Some(guild_id) = self.events_guild else { return };
        if !self.can_create_events(guild_id) {
            return;
        }
        self.event_create = Some(EventCreateForm::default());
        self.dirty = true;
    }

    /// Open the form prefilled to edit an existing event (moderators
    /// only; unknown events are ignored).
    pub fn open_event_edit(&mut self, event_id: Snowflake) {
        let Some(guild_id) = self.events_guild else { return };
        if !self.can_create_events(guild_id) {
            return;
        }
        let Some(event) = self
            .state
            .scheduled_events_for(guild_id)
            .into_iter()
            .find(|e| e.id == event_id)
        else {
            return;
        };
        let mut form = EventCreateForm::default();
        form.editing = Some(event_id);
        form.name.set(&event.name);
        if let Some(description) = &event.description {
            form.description.set(description);
        }
        // Prefill with the bare "YYYY-MM-DDTHH:MM" prefix when the
        // stored value has that shape; otherwise keep it verbatim.
        let start = if event.scheduled_start_time.len() >= 16 {
            &event.scheduled_start_time[..16]
        } else {
            &event.scheduled_start_time
        };
        form.start.set(start);
        if event.entity_type == 3 {
            form.external = true;
            if let Some(end) = &event.scheduled_end_time {
                let end = if end.len() >= 16 { &end[..16] } else { end };
                form.end.set(end);
            }
            if let Some(location) = event.entity_metadata.as_ref().and_then(|m| m.location.clone()) {
                form.location.set(location);
            }
        } else {
            form.channel_id = event.channel_id;
        }
        form.focus = 0;
        self.event_create = Some(form);
        self.dirty = true;
    }

    /// Delete an event (optimistic removal; rolled back on failure).
    pub fn delete_event(&mut self, event_id: Snowflake) {
        let Some(guild_id) = self.events_guild else { return };
        if !self.can_create_events(guild_id) {
            return;
        }
        let removed = self.state.scheduled_events.get_mut(&guild_id).and_then(|list| {
            list.iter()
                .position(|e| e.id == event_id)
                .map(|index| (index, list.remove(index)))
        });
        let Some((index, event)) = removed else { return };
        self.dirty = true;
        self.request(
            Pending::DeleteEvent { guild_id, index, event },
            RestRequest::DeleteScheduledEvent { guild_id, event_id },
        );
    }

    /// Whether our member can manage emojis (MANAGE_EMOJIS or
    /// ADMINISTRATOR, or the guild owner).
    pub fn can_manage_emojis(&self, guild_id: Snowflake) -> bool {
        self.guild_perm_check(guild_id, (1u64 << 30) | (1 << 3))
    }

    /// Pick an image file for a new guild emoji, then prompt for its
    /// name (prefilled from the file stem, sanitized).
    pub fn pick_emoji_file(&mut self) {
        let Some(settings) = &self.server_settings else { return };
        let guild_id = settings.guild_id;
        if !self.can_manage_emojis(guild_id) {
            return;
        }
        let mut dialog = rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg", "gif", "webp"]);
        if let Some(home) = std::env::var_os("HOME") {
            let pictures = std::path::PathBuf::from(home).join("Pictures");
            if pictures.is_dir() {
                dialog = dialog.set_directory(pictures);
            }
        }
        let Some(path) = dialog.pick_file() else { return };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.toast_text(format!("could not read emoji file: {error}"));
                return;
            }
        };
        // Discord caps emoji uploads at 256 KiB.
        if bytes.len() > 256 * 1024 {
            self.toast_text("emoji file too large (max 256 KiB)");
            return;
        }
        let filename = path.file_name().and_then(|n| n.to_str()).unwrap_or("emoji.png").to_string();
        let image = wcord_core::discord::rest::avatar_data_uri(&bytes, &filename);
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(sanitize_emoji_name)
            .filter(|s| s.len() >= 2)
            .unwrap_or_else(|| "emoji".to_string());
        self.emoji_name_prompt = Some((guild_id, image, TextInput::new(stem)));
        self.dirty = true;
    }

    /// Submit the emoji-name prompt: validate the name (2-32 chars,
    /// letters/digits/underscore) and queue the upload.
    pub fn save_emoji_name(&mut self) {
        let Some((guild_id, image, input)) = self.emoji_name_prompt.clone() else { return };
        let name = sanitize_emoji_name(&input.text);
        if name.len() < 2 || name.len() > 32 {
            self.toast_text("emoji name must be 2-32 letters, numbers or underscores");
            return;
        }
        self.emoji_name_prompt = None;
        self.request(
            Pending::CreateEmoji,
            RestRequest::CreateGuildEmoji { guild_id, name, image },
        );
    }

    /// Delete a guild emoji (optimistic removal; rolled back on failure).
    pub fn delete_emoji(&mut self, emoji_id: Snowflake) {
        let Some(settings) = &self.server_settings else { return };
        let guild_id = settings.guild_id;
        if !self.can_manage_emojis(guild_id) {
            return;
        }
        let removed = self.state.guilds.get_mut(&guild_id).and_then(|guild| {
            guild
                .emojis
                .iter()
                .position(|e| e.id == emoji_id)
                .map(|index| (index, guild.emojis.remove(index)))
        });
        let Some((index, emoji)) = removed else { return };
        self.dirty = true;
        self.request(
            Pending::DeleteEmoji { guild_id, index, emoji },
            RestRequest::DeleteGuildEmoji { guild_id, emoji_id },
        );
    }

    /// Whether our member can manage webhooks (MANAGE_WEBHOOKS or
    /// ADMINISTRATOR, or the guild owner).
    pub fn can_manage_webhooks(&self, guild_id: Snowflake) -> bool {
        self.guild_perm_check(guild_id, (1u64 << 29) | (1 << 3))
    }

    pub fn fetch_server_webhooks(&mut self) {
        let Some(settings) = &mut self.server_settings else { return };
        settings.webhooks_loading = true;
        let guild_id = settings.guild_id;
        self.request(Pending::Server, RestRequest::FetchGuildWebhooks { guild_id });
    }

    /// Begin webhook creation: channel picker first.
    pub fn start_webhook_create(&mut self) {
        let Some(guild_id) = self.server_settings.as_ref().map(|s| s.guild_id) else { return };
        if !self.can_manage_webhooks(guild_id) {
            return;
        }
        let Some(settings) = &mut self.server_settings else { return };
        settings.webhook_picking = true;
        settings.webhook_channel = None;
        settings.webhook_name_focused = false;
        self.dirty = true;
    }

    /// Submit webhook creation for the picked channel.
    pub fn submit_webhook_create(&mut self) {
        let Some(settings) = &self.server_settings else { return };
        let Some(channel_id) = settings.webhook_channel else { return };
        let name = settings.webhook_name.text.trim().to_string();
        let name = if name.is_empty() {
            self.state
                .guilds
                .get(&settings.guild_id)
                .map(|g| g.name.clone())
                .unwrap_or_else(|| "webhook".to_string())
        } else {
            name
        };
        self.request(
            Pending::CreateWebhook,
            RestRequest::CreateWebhook { channel_id, name },
        );
    }

    /// Delete a webhook (optimistic removal; rolled back on failure).
    pub fn delete_webhook(&mut self, webhook_id: Snowflake) {
        let Some(guild_id) = self.server_settings.as_ref().map(|s| s.guild_id) else { return };
        if !self.can_manage_webhooks(guild_id) {
            return;
        }
        let Some(settings) = &mut self.server_settings else { return };
        let removed = settings
            .webhooks
            .iter()
            .position(|w| w.id == webhook_id)
            .map(|index| (index, settings.webhooks.remove(index)));
        let Some((index, webhook)) = removed else { return };
        self.dirty = true;
        self.request(
            Pending::DeleteWebhook { index, webhook },
            RestRequest::DeleteWebhook { webhook_id },
        );
    }

    /// Pick a sticker file and open the creation form (moderators
    /// only). Discord caps sticker uploads at 512 KiB.
    pub fn pick_sticker_file(&mut self) {
        let Some(settings) = &self.server_settings else { return };
        if !self.can_manage_emojis(settings.guild_id) {
            return;
        }
        let mut dialog = rfd::FileDialog::new().add_filter("Stickers", &["png", "apng", "gif", "json"]);
        if let Some(home) = std::env::var_os("HOME") {
            let pictures = std::path::PathBuf::from(home).join("Pictures");
            if pictures.is_dir() {
                dialog = dialog.set_directory(pictures);
            }
        }
        let Some(path) = dialog.pick_file() else { return };
        match std::fs::metadata(&path) {
            Ok(meta) if meta.len() > 512 * 1024 => {
                self.toast_text("sticker file too large (max 512 KiB)");
                return;
            }
            Ok(_) => {}
            Err(error) => {
                self.toast_text(format!("could not read sticker file: {error}"));
                return;
            }
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "sticker".to_string());
        let mut form = StickerCreateForm::default();
        form.file = path;
        form.name = TextInput::new(stem);
        form.focus = 0;
        if let Some(settings) = &mut self.server_settings {
            settings.sticker_form = Some(form);
            settings.name_focused = false;
            settings.channel_focused = false;
            settings.member_query_focused = false;
            settings.webhook_name_focused = false;
        }
        self.dirty = true;
    }

    /// Validate and submit the sticker creation form.
    pub fn save_sticker_create(&mut self) {
        let Some(settings) = &self.server_settings else { return };
        let guild_id = settings.guild_id;
        let Some(form) = settings.sticker_form.clone() else { return };
        let name = form.name.text.trim().to_string();
        if name.chars().count() < 2 || name.chars().count() > 32 {
            self.toast_text("sticker name must be 2-32 characters");
            return;
        }
        let tags = form.tags.text.trim().to_string();
        if tags.is_empty() {
            self.toast_text("add tags so people can find the sticker");
            return;
        }
        let description = form.description.text.trim().to_string();
        if let Some(settings) = &mut self.server_settings {
            settings.sticker_form = None;
        }
        self.request(
            Pending::CreateSticker,
            RestRequest::CreateGuildSticker {
                guild_id,
                name,
                description,
                tags,
                file: form.file,
            },
        );
    }

    /// Delete a guild sticker (optimistic removal; rolled back on failure).
    pub fn delete_sticker(&mut self, sticker_id: Snowflake) {
        let Some(settings) = &self.server_settings else { return };
        let guild_id = settings.guild_id;
        if !self.can_manage_emojis(guild_id) {
            return;
        }
        let removed = self.state.guilds.get_mut(&guild_id).and_then(|guild| {
            guild
                .stickers
                .iter()
                .position(|s| s.id == sticker_id)
                .map(|index| (index, guild.stickers.remove(index)))
        });
        let Some((index, sticker)) = removed else { return };
        self.dirty = true;
        self.request(
            Pending::DeleteSticker { guild_id, index, sticker },
            RestRequest::DeleteGuildSticker { guild_id, sticker_id },
        );
    }

    pub fn fetch_automod_rules(&mut self) {
        let Some(settings) = &mut self.server_settings else { return };
        settings.automod_loading = true;
        let guild_id = settings.guild_id;
        self.request(Pending::Server, RestRequest::FetchAutoModRules { guild_id });
    }

    /// Open the AutoMod create form with the first preset.
    pub fn start_automod_create(&mut self) {
        let Some(guild_id) = self.server_settings.as_ref().map(|s| s.guild_id) else { return };
        if !self.can_manage_guild(guild_id) {
            return;
        }
        let Some(settings) = &mut self.server_settings else { return };
        let mut form = AutoModCreateForm::default();
        form.name = TextInput::new(AUTOMOD_PRESETS[0].2);
        form.limit = TextInput::new("4");
        settings.automod_form = Some(form);
        settings.name_focused = false;
        settings.channel_focused = false;
        settings.member_query_focused = false;
        settings.webhook_name_focused = false;
        self.dirty = true;
    }

    /// Validate and submit the AutoMod create form.
    pub fn save_automod_create(&mut self) {
        let Some(settings) = &self.server_settings else { return };
        let guild_id = settings.guild_id;
        let Some(form) = settings.automod_form.clone() else { return };
        let (trigger_type, _, default_name) = AUTOMOD_PRESETS[form.preset as usize % AUTOMOD_PRESETS.len()];
        let name = {
            let trimmed = form.name.text.trim().to_string();
            if trimmed.is_empty() { default_name.to_string() } else { trimmed }
        };
        let mut metadata = wcord_core::discord::model::AutoModTriggerMetadata::default();
        match form.preset {
            0 => {
                let keywords: Vec<String> = form
                    .keywords
                    .text
                    .split(',')
                    .map(|k| k.trim().to_string())
                    .filter(|k| !k.is_empty())
                    .collect();
                if keywords.is_empty() {
                    self.toast_text("add at least one keyword");
                    return;
                }
                metadata.keyword_filter = keywords;
            }
            1 => {
                let limit: u32 = form.limit.text.trim().parse().unwrap_or(0);
                if limit == 0 || limit > 50 {
                    self.toast_text("mention limit must be 1-50");
                    return;
                }
                metadata.mention_total_limit = Some(limit);
            }
            _ => {
                metadata.presets = vec![1];
            }
        }
        if let Some(settings) = &mut self.server_settings {
            settings.automod_form = None;
        }
        self.request(
            Pending::CreateAutoMod,
            RestRequest::CreateAutoModRule {
                guild_id,
                name,
                trigger_type,
                actions: vec![wcord_core::discord::model::AutoModAction {
                    kind: 1,
                    metadata: None,
                }],
                trigger_metadata: metadata,
            },
        );
    }

    /// Delete an AutoMod rule (optimistic removal; rolled back on failure).
    pub fn delete_automod_rule(&mut self, rule_id: Snowflake) {
        let Some(settings) = &self.server_settings else { return };
        let guild_id = settings.guild_id;
        if !self.can_manage_guild(guild_id) {
            return;
        }
        let removed = self.state.automod_rules.get_mut(&guild_id).and_then(|list| {
            list.iter()
                .position(|r| r.id == rule_id)
                .map(|index| (index, list.remove(index)))
        });
        let Some((index, rule)) = removed else { return };
        self.dirty = true;
        self.request(
            Pending::DeleteAutoMod { guild_id, index, rule },
            RestRequest::DeleteAutoModRule { guild_id, rule_id },
        );
    }

    /// Validate and submit the create-event form.
    pub fn save_event_create(&mut self) {
        let Some(form) = self.event_create.clone() else { return };
        let Some(guild_id) = self.events_guild else { return };
        let name = form.name.text.trim().to_string();
        if name.is_empty() {
            self.toast_text("add a name for the event");
            return;
        }
        let Some(start) = normalize_event_time(&form.start.text) else {
            self.toast_text("start time looks like 2026-12-20T18:00");
            return;
        };
        let (channel_id, entity_type, location, end) = if form.external {
            let location = form.location.text.trim().to_string();
            if location.is_empty() {
                self.toast_text("add a location for the external event");
                return;
            }
            let Some(end) = normalize_event_time(&form.end.text) else {
                self.toast_text("end time looks like 2026-12-20T19:00");
                return;
            };
            (None, 3u8, Some(location), Some(end))
        } else {
            let Some(channel_id) = form.channel_id else {
                self.toast_text("pick a channel for the event");
                return;
            };
            (Some(channel_id), 2u8, None, None)
        };
        let description = form.description.text.trim().to_string();
        self.event_create = None;
        let description = (!description.is_empty()).then_some(description);
        if let Some(event_id) = form.editing {
            self.request(
                Pending::EditEvent,
                RestRequest::EditScheduledEvent {
                    guild_id,
                    event_id,
                    channel_id,
                    name,
                    description,
                    scheduled_start_time: start,
                    scheduled_end_time: end,
                    entity_type,
                    location,
                },
            );
        } else {
            self.request(
                Pending::CreateEvent,
                RestRequest::CreateScheduledEvent {
                    guild_id,
                    channel_id,
                    name,
                    description,
                    scheduled_start_time: start,
                    scheduled_end_time: end,
                    entity_type,
                    location,
                },
            );
        }
    }

    /// The create-event form's focused text field, if the form is open.
    pub fn event_focused_input(&mut self) -> Option<&mut TextInput> {
        let form = self.event_create.as_mut()?;
        Some(match form.focus {
            0 => &mut form.name,
            1 => &mut form.start,
            2 => &mut form.end,
            3 => &mut form.location,
            _ => &mut form.description,
        })
    }

    /// Toggle our RSVP for an event (optimistic; rolled back on failure).
    pub fn toggle_event_interest(&mut self, event_id: Snowflake) {
        let Some(guild_id) = self.events_guild else { return };
        let prev = self.state.subscribed_events.contains(&event_id);
        let interested = !prev;
        if interested {
            self.state.subscribed_events.insert(event_id);
        } else {
            self.state.subscribed_events.remove(&event_id);
        }
        if let Some(list) = self.state.scheduled_events.get_mut(&guild_id) {
            for event in list.iter_mut().filter(|e| e.id == event_id) {
                event.user_count = Some(if interested {
                    event.user_count.unwrap_or(0) + 1
                } else {
                    event.user_count.unwrap_or(0).saturating_sub(1)
                });
            }
        }
        self.dirty = true;
        self.request(
            Pending::EventInterest { guild_id, event_id, prev },
            RestRequest::SetScheduledEventInterest { guild_id, event_id, interested },
        );
    }

    /// Open the active-threads browser for the active channel.
    pub fn open_threads(&mut self) {
        let Some(channel_id) = self.active_channel else { return };
        self.threads_open = true;
        if self.threads_channel != Some(channel_id) {
            self.archived_threads.clear();
            self.archived_before = None;
            self.archived_has_more = false;
            self.archived_loading = false;
        }
        self.threads_channel = Some(channel_id);
        self.threads_show_archived = false;
        self.threads_loading = true;
        // Seed instantly from gateway state (THREAD_LIST_SYNC/guild data);
        // the REST fetch below refreshes counts and any missing threads,
        // and its failure is silent when this list is non-empty.
        self.active_threads = self.state.active_threads_for(channel_id);
        self.threads_scroll = 0.0;
        self.request(Pending::Threads { channel_id }, RestRequest::FetchActiveThreads { channel_id });
    }

    pub fn close_threads(&mut self) {
        self.threads_open = false;
        self.threads_channel = None;
    }

    /// Flip the threads browser between active and archived views,
    /// fetching the first archived page on first entry.
    pub fn toggle_threads_archived(&mut self) {
        self.threads_show_archived = !self.threads_show_archived;
        self.threads_scroll = 0.0;
        if self.threads_show_archived && self.archived_threads.is_empty() && !self.archived_loading {
            self.fetch_archived_threads(false);
        }
        self.dirty = true;
    }

    pub fn fetch_archived_threads(&mut self, more: bool) {
        let Some(channel_id) = self.threads_channel else { return };
        self.archived_loading = true;
        let before = if more { self.archived_before.clone() } else { None };
        self.request(
            Pending::ArchivedThreads { channel_id, more },
            RestRequest::FetchArchivedThreads { channel_id, before },
        );
    }

    pub fn load_more_archived_threads(&mut self) {
        if self.archived_has_more && !self.archived_loading {
            self.fetch_archived_threads(true);
        }
    }

    /// Merge one archived page into the browser list (replacing the first
    /// page, appending later ones without duplicates) and remember the
    /// next pagination cursor.
    pub fn apply_archived_threads(
        &mut self,
        channel_id: Snowflake,
        page: Vec<Channel>,
        has_more: bool,
        more: bool,
    ) {
        if self.threads_channel != Some(channel_id) {
            return;
        }
        for thread in &page {
            self.state.insert_channel(thread.clone());
        }
        if more {
            for thread in page {
                if !self.archived_threads.iter().any(|existing| existing.id == thread.id) {
                    self.archived_threads.push(thread);
                }
            }
        } else {
            self.archived_threads = page;
        }
        self.archived_has_more = has_more;
        self.archived_before = self
            .archived_threads
            .last()
            .and_then(|thread| thread.thread_metadata.as_ref())
            .and_then(|meta| meta.archive_timestamp.clone());
        self.archived_loading = false;
        self.dirty = true;
    }

    /// Re-read the audio and camera device lists.
    pub fn refresh_devices(&mut self) {
        self.audio_outputs = wcord_core::devices::audio_outputs();
        self.audio_inputs = wcord_core::devices::audio_inputs();
        self.cameras = wcord_core::devices::cameras();
    }

    pub fn pin_message(&mut self, channel_id: Snowflake, message_id: Snowflake) {
        self.request(
            Pending::Pin { channel_id, message_id },
            RestRequest::PinMessage { channel_id, message_id },
        );
    }

    pub fn unpin_message(&mut self, channel_id: Snowflake, message_id: Snowflake) {
        self.request(
            Pending::Pin { channel_id, message_id },
            RestRequest::UnpinMessage { channel_id, message_id },
        );
    }

    /// Recompute @-mention suggestions from the composer text.
    pub fn update_mentions(&mut self) {
        self.mention_open = false;
        let prefix = self.composer.prefix().to_string();
        let Some(at) = prefix.rfind('@') else { return };
        if at > 0 {
            let before = prefix[..at].chars().last().unwrap_or(' ');
            if !before.is_whitespace() {
                return;
            }
        }
        let query = prefix[at + 1..].to_lowercase();
        if query.chars().any(char::is_whitespace) {
            return;
        }
        let Some(guild_id) = self.active_guild else { return };
        let Some(guild) = self.state.guilds.get(&guild_id) else { return };
        let results: Vec<(Snowflake, String)> = guild
            .members
            .iter()
            .filter_map(|member| member.user.as_ref())
            .filter(|user| {
                let name = user.display_name().to_lowercase();
                let username = user.username.to_lowercase();
                query.is_empty() || name.starts_with(&query) || username.starts_with(&query)
            })
            .map(|user| (user.id, user.display_name().to_string()))
            .take(8)
            .collect();
        if results.is_empty() {
            return;
        }
        self.mention_results = results;
        self.mention_selected = self.mention_selected.min(self.mention_results.len() - 1);
        self.mention_open = true;
    }

    pub fn close_mentions(&mut self) {
        self.mention_open = false;
    }

    pub fn move_mention_selection(&mut self, delta: isize) {
        if self.mention_results.is_empty() {
            return;
        }
        let len = self.mention_results.len() as isize;
        self.mention_selected = ((self.mention_selected as isize + delta).rem_euclid(len)) as usize;
        self.dirty = true;
    }

    /// Replace the typed `@query` with a mention of the selected member.
    pub fn choose_mention(&mut self, index: usize) {
        let Some((user_id, _)) = self.mention_results.get(index).cloned() else { return };
        let prefix = self.composer.prefix().to_string();
        let Some(at) = prefix.rfind('@') else { return };
        let keep: String = prefix[..at].to_string();
        let rest: String = self.composer.text.chars().skip(self.composer.cursor).collect();
        let mention = format!("<@{user_id}> ");
        let cursor = keep.chars().count() + mention.chars().count();
        self.composer.set(format!("{keep}{mention}{rest}"));
        self.composer.cursor = cursor;
        self.mention_open = false;
        self.dirty = true;
    }

    /// The command-index scope a channel's slash commands come from.
    pub fn slash_scope_for(&self, channel_id: Snowflake) -> Option<AppCommandScope> {
        let channel = self.state.channel(channel_id)?;
        Some(match channel.guild_id {
            Some(guild_id) => AppCommandScope::Guild(guild_id),
            None => AppCommandScope::Channel(channel_id),
        })
    }

    /// Fetch the active channel's command index once (and keep it cached).
    pub fn ensure_slash_commands(&mut self) {
        let Some(channel_id) = self.active_channel else { return };
        let Some(scope) = self.slash_scope_for(channel_id) else { return };
        if self.slash_commands.contains_key(&scope) || self.slash_loading.contains(&scope) {
            return;
        }
        self.slash_loading.insert(scope);
        let request = match scope {
            AppCommandScope::Guild(guild_id) => RestRequest::FetchGuildApplicationCommands { guild_id },
            AppCommandScope::Channel(channel_id) => {
                RestRequest::FetchChannelApplicationCommands { channel_id }
            }
        };
        self.request(Pending::SlashIndex { scope }, request);
    }

    /// Recompute the slash popup from the composer text before the cursor:
    /// first token completes command names; after a command (or group) name
    /// it completes subcommands.
    pub fn update_slashes(&mut self) {
        self.slash_open = false;
        if self
            .slash_suppressed_text
            .as_deref()
            .map(|text| text == self.composer.text.as_str())
            .unwrap_or(false)
        {
            return;
        }
        let prefix = self.composer.prefix().to_string();
        if !prefix.starts_with('/') || prefix.starts_with("//") {
            return;
        }
        let Some(channel_id) = self.active_channel else { return };
        let Some(scope) = self.slash_scope_for(channel_id) else { return };
        let tokens: Vec<&str> = prefix.split(' ').collect();
        let token_index = tokens.len() - 1;
        let current = tokens[token_index];
        let candidates: Vec<SlashCandidate> = if token_index == 0 {
            let query = current[1..].to_lowercase();
            self.slash_commands
                .get(&scope)
                .map(|commands| {
                    commands
                        .iter()
                        .filter(|command| {
                            command.raw_type == 1
                                && (query.is_empty()
                                    || command.name.to_lowercase().starts_with(&query))
                        })
                        .map(|command| SlashCandidate {
                            label: format!("/{}", command.name),
                            description: command.description.clone(),
                            app: self
                                .slash_app_names
                                .get(&command.application_id)
                                .cloned()
                                .unwrap_or_default(),
                            insert_token: command.name.clone(),
                        })
                        .take(8)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            // Walk the subcommand tree consuming finished tokens; the
            // options at the deepest matched level are the candidates.
            let mut found: Vec<SlashCandidate> = Vec::new();
            if let Some(commands) = self.slash_commands.get(&scope) {
                if let Some(command) = commands.iter().find(|command| {
                    command.name.eq_ignore_ascii_case(tokens[0][1..].trim_start_matches('/'))
                }) {
                    let mut level: &[CommandOption] = &command.options;
                    let mut matched = true;
                    for token in &tokens[1..token_index] {
                        match level.iter().find(|option| {
                            matches!(option.raw_type, 1 | 2) && option.name.eq_ignore_ascii_case(token)
                        }) {
                            Some(option) => level = &option.options,
                            None => {
                                matched = false;
                                break;
                            }
                        }
                    }
                    if matched {
                        let query = current.to_lowercase();
                        found = level
                            .iter()
                            .filter(|option| {
                                matches!(option.raw_type, 1 | 2)
                                    && (query.is_empty()
                                        || option.name.to_lowercase().starts_with(&query))
                            })
                            .map(|option| SlashCandidate {
                                label: option.name.clone(),
                                description: option.description.clone(),
                                app: String::new(),
                                insert_token: option.name.clone(),
                            })
                            .take(8)
                            .collect();
                    }
                }
            }
            found
        };
        let mut candidates = candidates;
        if candidates.is_empty() && token_index >= 1 {
            // Argument stage: static choices or server autocomplete.
            candidates = self.slash_argument_candidates(channel_id, &prefix, token_index);
        }
        if candidates.is_empty() {
            if token_index == 0 {
                self.ensure_slash_commands();
            }
            return;
        }
        self.slash_results = candidates;
        self.slash_token_index = token_index;
        self.slash_selected = self.slash_selected.min(self.slash_results.len() - 1);
        self.slash_open = true;
        // A slash popup replaces any mention popup for the same keystrokes.
        self.mention_open = false;
    }

    pub fn close_slashes(&mut self) {
        self.slash_open = false;
        self.slash_suppressed_text = Some(self.composer.text.clone());
    }

    pub fn move_slash_selection(&mut self, delta: isize) {
        if self.slash_results.is_empty() {
            return;
        }
        let len = self.slash_results.len() as isize;
        self.slash_selected = ((self.slash_selected as isize + delta).rem_euclid(len)) as usize;
        self.dirty = true;
    }

    /// Replace the token being completed with the chosen command/subcommand,
    /// followed by a space (ready for its arguments or next subcommand).
    pub fn choose_slash(&mut self, index: usize) {
        let Some(candidate) = self.slash_results.get(index).cloned() else { return };
        let prefix = self.composer.prefix().to_string();
        let tokens: Vec<&str> = prefix.split(' ').collect();
        if tokens.len() - 1 != self.slash_token_index {
            return;
        }
        let keep_len: usize = tokens[..self.slash_token_index].iter().map(|t| t.len() + 1).sum();
        let keep = &prefix[..keep_len.min(prefix.len())];
        let inserted = if self.slash_token_index == 0 {
            format!("/{} ", candidate.insert_token)
        } else {
            format!("{} ", candidate.insert_token)
        };
        let rest: String = self.composer.text.chars().skip(self.composer.cursor).collect();
        let cursor = keep.chars().count() + inserted.chars().count();
        self.composer.set(format!("{keep}{inserted}{rest}"));
        self.composer.cursor = cursor;
        self.composer_focused = true;
        self.slash_suppressed_text = None;
        self.update_slashes();
        self.dirty = true;
    }

    /// Determine the leaf option being typed at the end of `prefix`
    /// (which starts with `/name ...`), walking subcommands/groups and
    /// consuming completed argument tokens. None at subcommand-name stage.
    pub fn slash_argument_focus(&self, prefix: &str) -> Option<SlashFocus> {
        let tokens: Vec<&str> = prefix.split(' ').collect();
        if tokens.len() < 2 {
            return None;
        }
        let token_index = tokens.len() - 1;
        let current = tokens[token_index];
        let before: Vec<String> = tokens[1..token_index].iter().map(|t| t.to_string()).collect();
        let channel_id = self.active_channel?;
        let scope = self.slash_scope_for(channel_id)?;
        let command = self
            .slash_commands
            .get(&scope)?
            .iter()
            .find(|command| {
                command.raw_type == 1
                    && command.name.eq_ignore_ascii_case(tokens[0][1..].trim_start_matches('/'))
            })?
            .clone();
        enum Walk {
            Focus(CommandOption, String),
            Boundary,
        }
        fn walk(
            spec: &[CommandOption],
            before: &[String],
            pos: &mut usize,
            current: &str,
        ) -> Walk {
            for (index, option) in spec.iter().enumerate() {
                let last = index + 1 == spec.len();
                match option.raw_type {
                    1 => {
                        if before.get(*pos).map(|t| option.name.eq_ignore_ascii_case(t)) == Some(true) {
                            *pos += 1;
                            return walk(&option.options, before, pos, current);
                        }
                        return Walk::Boundary;
                    }
                    2 => {
                        if before.get(*pos).map(|t| option.name.eq_ignore_ascii_case(t)) != Some(true) {
                            return Walk::Boundary;
                        }
                        *pos += 1;
                        let Some(sub) = before.get(*pos) else { return Walk::Boundary };
                        let Some(child) = option
                            .options
                            .iter()
                            .find(|child| child.raw_type == 1 && child.name.eq_ignore_ascii_case(sub))
                        else {
                            return Walk::Boundary;
                        };
                        *pos += 1;
                        return walk(&child.options, before, pos, current);
                    }
                    11 => {
                        if *pos < before.len() {
                            *pos += 1;
                            continue;
                        }
                        return Walk::Focus(option.clone(), current.to_string());
                    }
                    _ => {
                        if option.raw_type == 3 && last && *pos < before.len() {
                            // Trailing string: everything left, plus the
                            // token being typed, is its value.
                            let mut value = before[*pos..].join(" ");
                            if !current.is_empty() {
                                if !value.is_empty() {
                                    value.push(' ');
                                }
                                value.push_str(current);
                            }
                            return Walk::Focus(option.clone(), value);
                        }
                        if *pos < before.len() {
                            *pos += 1;
                            continue;
                        }
                        return Walk::Focus(option.clone(), current.to_string());
                    }
                }
            }
            Walk::Boundary
        }
        let mut pos = 0usize;
        match walk(&command.options, &before, &mut pos, current) {
            Walk::Focus(option, value) => Some(SlashFocus {
                command,
                option,
                value,
                token_index,
                before,
            }),
            Walk::Boundary => None,
        }
    }

    /// Popup candidates for the argument being typed: the option's static
    /// choices when it declares any, else the latest server-autocomplete
    /// result (queueing a fresh type-4 request when the text moved on).
    pub fn slash_argument_candidates(
        &mut self,
        channel_id: Snowflake,
        prefix: &str,
        token_index: usize,
    ) -> Vec<SlashCandidate> {
        let Some(focus) = self.slash_argument_focus(prefix) else {
            return Vec::new();
        };
        let quoted = |value: &str| {
            if value.contains(char::is_whitespace) {
                format!("\"{value}\"")
            } else {
                value.to_string()
            }
        };
        if !focus.option.choices.is_empty() {
            let current = focus.value.to_lowercase();
            return focus
                .option
                .choices
                .iter()
                .filter_map(|choice| {
                    let value = match &choice.value {
                        serde_json::Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    if current.is_empty()
                        || choice.name.to_lowercase().starts_with(&current)
                        || value.to_lowercase().starts_with(&current)
                    {
                        Some(SlashCandidate {
                            label: choice.name.clone(),
                            description: if value == choice.name { String::new() } else { value.clone() },
                            app: String::new(),
                            insert_token: quoted(&value),
                        })
                    } else {
                        None
                    }
                })
                .take(10)
                .collect();
        }
        if focus.option.autocomplete {
            self.queue_autocomplete(&focus, channel_id);
            return self
                .autocomplete_choices
                .iter()
                .take(10)
                .map(|(name, value)| SlashCandidate {
                    label: name.clone(),
                    description: if value == name { String::new() } else { value.clone() },
                    app: String::new(),
                    insert_token: quoted(value),
                })
                .collect();
        }
        let _ = token_index;
        Vec::new()
    }

    /// Queue a debounced autocomplete request for the focused option when
    /// the typed text changed since the last one sent.
    pub fn queue_autocomplete(&mut self, focus: &SlashFocus, channel_id: Snowflake) {
        if self.state.gateway_session_id.is_empty() {
            return;
        }
        let focus_key = format!("{}|{}", focus.command.id, focus.option.name);
        if self.autocomplete_focus_key != focus_key {
            self.autocomplete_focus_key = focus_key.clone();
            self.autocomplete_choices.clear();
            self.autocomplete_last_key.clear();
            self.autocomplete_pending = None;
        }
        let key = format!("{focus_key}|{}", focus.value);
        if key == self.autocomplete_last_key {
            return;
        }
        if self
            .autocomplete_pending
            .as_ref()
            .map(|pending| pending.key == key)
            .unwrap_or(false)
        {
            return;
        }
        let Some(options) = self.build_autocomplete_options(focus) else {
            return;
        };
        self.autocomplete_pending = Some(AutocompleteRequest {
            key,
            command: focus.command.clone(),
            options,
            channel_id,
            guild_id: self.state.channel(channel_id).and_then(|c| c.guild_id),
            due: Instant::now() + Duration::from_millis(300),
        });
        self.dirty = true;
    }

    /// Build the `data.options` for a type-4 autocomplete interaction:
    /// completed arguments before the focused one, then the focused option
    /// carrying the partial text with `focused: true`.
    pub fn build_autocomplete_options(&self, focus: &SlashFocus) -> Option<serde_json::Value> {
        let tokens = slash_tokens(&focus.before.join(" "));
        let mut pos = 0usize;
        let mut injected = false;
        let options = self.ac_fill(
            &focus.command.options,
            &tokens,
            &mut pos,
            &focus.option.name,
            &focus.value,
            focus.command.guild_id,
            &mut injected,
        )
        .ok()?;
        if injected {
            Some(serde_json::Value::Array(options))
        } else {
            None
        }
    }

    fn ac_fill(
        &self,
        spec: &[CommandOption],
        tokens: &[String],
        pos: &mut usize,
        focus_name: &str,
        focus_value: &str,
        guild_id: Option<Snowflake>,
        injected: &mut bool,
    ) -> Result<Vec<serde_json::Value>, String> {
        let mut out = Vec::new();
        for option in spec {
            if *injected {
                break;
            }
            match option.raw_type {
                1 => {
                    let token = tokens.get(*pos).ok_or_else(|| format!("missing {}", option.name))?;
                    if !option.name.eq_ignore_ascii_case(token) {
                        return Err(format!("expected {}", option.name));
                    }
                    *pos += 1;
                    let nested = self.ac_fill(&option.options, tokens, pos, focus_name, focus_value, guild_id, injected)?;
                    out.push(serde_json::json!({"type": 1, "name": option.name, "options": nested}));
                }
                2 => {
                    let token = tokens.get(*pos).ok_or_else(|| format!("missing {}", option.name))?;
                    if !option.name.eq_ignore_ascii_case(token) {
                        return Err(format!("expected {}", option.name));
                    }
                    *pos += 1;
                    let sub = tokens.get(*pos).ok_or_else(|| "missing subcommand".to_string())?;
                    let child = option
                        .options
                        .iter()
                        .find(|child| child.raw_type == 1 && child.name.eq_ignore_ascii_case(sub))
                        .ok_or_else(|| "unknown subcommand".to_string())?;
                    *pos += 1;
                    let nested = self.ac_fill(&child.options, tokens, pos, focus_name, focus_value, guild_id, injected)?;
                    out.push(serde_json::json!({
                        "type": 2, "name": option.name,
                        "options": [serde_json::json!({"type": 1, "name": child.name, "options": nested})],
                    }));
                }
                11 => {
                    if option.name == focus_name {
                        out.push(serde_json::json!({
                            "type": 11, "name": option.name, "value": focus_value, "focused": true,
                        }));
                        *injected = true;
                    } else if *pos < tokens.len() {
                        *pos += 1;
                        out.push(serde_json::json!({"type": 11, "name": option.name, "value": 0}));
                    }
                }
                _ => {
                    if option.name == focus_name {
                        out.push(serde_json::json!({
                            "type": option.raw_type, "name": option.name,
                            "value": focus_value, "focused": true,
                        }));
                        *injected = true;
                    } else {
                        let token = tokens
                            .get(*pos)
                            .ok_or_else(|| format!("missing {}", option.name))?;
                        let value = self.slash_option_value(option, token, guild_id)?;
                        out.push(serde_json::json!({
                            "type": option.raw_type, "name": option.name, "value": value,
                        }));
                        *pos += 1;
                    }
                }
            }
        }
        Ok(out)
    }

    /// Parse the argument text after a slash command name into the
    /// `data.options` array its definition expects. Positional tokens fill
    /// options in order; a trailing string option takes the rest verbatim
    /// (modulo quote grouping). Subcommands nest by name.
    pub fn build_slash_options(
        &self,
        command: &ApplicationCommand,
        args: &str,
        guild_id: Option<Snowflake>,
        file_count: usize,
    ) -> Result<serde_json::Value, String> {
        let tokens = slash_tokens(args);
        let mut pos = 0usize;
        let mut file_index = 0usize;
        let options = self.fill_slash_options(&command.options, &tokens, &mut pos, guild_id, file_count, &mut file_index)?;
        if pos < tokens.len() {
            return Err(format!("unexpected argument \"{}\"", tokens[pos]));
        }
        Ok(serde_json::Value::Array(options))
    }

    fn fill_slash_options(
        &self,
        spec: &[CommandOption],
        tokens: &[String],
        pos: &mut usize,
        guild_id: Option<Snowflake>,
        file_count: usize,
        file_index: &mut usize,
    ) -> Result<Vec<serde_json::Value>, String> {
        let mut out = Vec::new();
        for (index, option) in spec.iter().enumerate() {
            let last = index + 1 == spec.len();
            match option.raw_type {
                // Subcommand: consume its own name, then fill its options.
                1 => {
                    let Some(token) = tokens.get(*pos) else {
                        return Err(format!("missing {}", option.name));
                    };
                    if !option.name.eq_ignore_ascii_case(token) {
                        return Err(format!("expected /{} to continue with {}", token, option.name));
                    }
                    *pos += 1;
                    let nested = self.fill_slash_options(
                        &option.options,
                        tokens,
                        pos,
                        guild_id,
                        file_count,
                        file_index,
                    )?;
                    out.push(serde_json::json!({
                        "type": 1,
                        "name": option.name,
                        "options": nested,
                    }));
                }
                // Subcommand group: consume its name, select the subcommand
                // named next, then fill that subcommand's options.
                2 => {
                    let Some(token) = tokens.get(*pos) else {
                        return Err(format!("missing {}", option.name));
                    };
                    if !option.name.eq_ignore_ascii_case(token) {
                        return Err(format!("expected /{} to continue with {}", token, option.name));
                    }
                    *pos += 1;
                    let Some(sub_token) = tokens.get(*pos) else {
                        return Err(format!("missing a subcommand of {}", option.name));
                    };
                    let Some(child) = option
                        .options
                        .iter()
                        .find(|child| child.raw_type == 1 && child.name.eq_ignore_ascii_case(sub_token))
                    else {
                        let names: Vec<&str> = option
                            .options
                            .iter()
                            .filter(|child| child.raw_type == 1)
                            .map(|child| child.name.as_str())
                            .collect();
                        return Err(format!(
                            "expected one of {} for {}",
                            names.join(", "),
                            option.name
                        ));
                    };
                    *pos += 1;
                    let nested = self.fill_slash_options(
                        &child.options,
                        tokens,
                        pos,
                        guild_id,
                        file_count,
                        file_index,
                    )?;
                    out.push(serde_json::json!({
                        "type": 2,
                        "name": option.name,
                        "options": [serde_json::json!({
                            "type": 1,
                            "name": child.name,
                            "options": nested,
                        })],
                    }));
                }
                11 => {
                    if *file_index >= file_count {
                        return Err(format!("/{} needs a file attachment", option.name));
                    }
                    out.push(serde_json::json!({
                        "type": 11, "name": option.name, "value": *file_index,
                    }));
                    *file_index += 1;
                }
                _ => {
                    if *pos >= tokens.len() {
                        if option.required {
                            return Err(format!("missing {}", option.name));
                        }
                        continue;
                    }
                    let token = if option.raw_type == 3 && last {
                        let rest = tokens[*pos..].join(" ");
                        *pos = tokens.len();
                        rest
                    } else {
                        let token = tokens[*pos].clone();
                        *pos += 1;
                        token
                    };
                    let value = self.slash_option_value(option, &token, guild_id)?;
                    out.push(serde_json::json!({
                        "type": option.raw_type, "name": option.name, "value": value,
                    }));
                }
            }
        }
        Ok(out)
    }

    fn slash_option_value(
        &self,
        option: &CommandOption,
        token: &str,
        guild_id: Option<Snowflake>,
    ) -> Result<serde_json::Value, String> {
        let invalid = |what: &str| format!("\"{token}\" is not a valid {what} for {}", option.name);
        // Declared choices are the only valid values; a typed choice name
        // maps onto its value.
        if !option.choices.is_empty() && matches!(option.raw_type, 3 | 4 | 10) {
            for choice in &option.choices {
                let value_text = match &choice.value {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if token == value_text {
                    return Ok(choice.value.clone());
                }
                if token.eq_ignore_ascii_case(&choice.name) {
                    return Ok(choice.value.clone());
                }
            }
            return Err(format!(
                "\"{token}\" is not one of the choices for {}",
                option.name
            ));
        }
        Ok(match option.raw_type {
            3 => serde_json::Value::String(token.to_string()),
            4 => {
                let parsed: i64 = token.parse().map_err(|_| invalid("integer"))?;
                serde_json::json!(parsed)
            }
            10 => {
                let parsed: f64 = token.parse().map_err(|_| invalid("number"))?;
                serde_json::json!(parsed)
            }
            5 => {
                let parsed = match token.to_lowercase().as_str() {
                    "true" | "yes" | "1" => true,
                    "false" | "no" | "0" => false,
                    _ => return Err(invalid("boolean")),
                };
                serde_json::json!(parsed)
            }
            6 => {
                let id = self.resolve_user_token(token, guild_id).ok_or_else(|| invalid("user"))?;
                serde_json::json!(id.to_string())
            }
            7 => {
                let id = self.resolve_channel_token(token, guild_id).ok_or_else(|| invalid("channel"))?;
                serde_json::json!(id.to_string())
            }
            8 => {
                let id = self.resolve_role_token(token, guild_id).ok_or_else(|| invalid("role"))?;
                serde_json::json!(id.to_string())
            }
            9 => {
                let id = self
                    .resolve_user_token(token, guild_id)
                    .or_else(|| self.resolve_role_token(token, guild_id))
                    .ok_or_else(|| invalid("user or role"))?;
                serde_json::json!(id.to_string())
            }
            _ => serde_json::Value::String(token.to_string()),
        })
    }

    fn resolve_user_token(&self, token: &str, guild_id: Option<Snowflake>) -> Option<Snowflake> {
        if let Some(id) = mention_id(token, "<@") {
            return Some(id);
        }
        if let Ok(id) = token.parse::<Snowflake>() {
            if self.state.user(id).is_some() {
                return Some(id);
            }
        }
        let wanted = token.trim_start_matches('@').to_lowercase();
        if let Some(guild_id) = guild_id {
            if let Some(guild) = self.state.guilds.get(&guild_id) {
                if let Some(member) = guild.members.iter().find(|member| {
                    member
                        .user
                        .as_ref()
                        .map(|user| {
                            user.display_name().to_lowercase() == wanted
                                || user.username.to_lowercase() == wanted
                        })
                        .unwrap_or(false)
                }) {
                    return member.user.as_ref().map(|user| user.id);
                }
            }
        }
        self.state
            .users
            .values()
            .find(|user| {
                user.display_name().to_lowercase() == wanted || user.username.to_lowercase() == wanted
            })
            .map(|user| user.id)
    }

    fn resolve_channel_token(&self, token: &str, guild_id: Option<Snowflake>) -> Option<Snowflake> {
        if let Some(id) = mention_id(token, "<#") {
            return Some(id);
        }
        if let Ok(id) = token.parse::<Snowflake>() {
            if self.state.channel(id).is_some() {
                return Some(id);
            }
        }
        let wanted = token.trim_start_matches('#').to_lowercase();
        self.state
            .channels
            .values()
            .filter(|channel| guild_id.map(|g| channel.guild_id == Some(g)).unwrap_or(true))
            .find(|channel| channel.name.as_deref().map(|n| n.to_lowercase()) == Some(wanted.clone()))
            .map(|channel| channel.id)
    }

    fn resolve_role_token(&self, token: &str, guild_id: Option<Snowflake>) -> Option<Snowflake> {
        if let Some(id) = mention_id(token, "<@&") {
            return Some(id);
        }
        if let Ok(id) = token.parse::<Snowflake>() {
            if guild_id
                .and_then(|g| self.state.guilds.get(&g))
                .map(|g| g.roles.iter().any(|role| role.id == id))
                .unwrap_or(false)
            {
                return Some(id);
            }
        }
        let wanted = token.trim_start_matches('@').to_lowercase();
        guild_id
            .and_then(|g| self.state.guilds.get(&g))
            .and_then(|guild| {
                guild
                    .roles
                    .iter()
                    .find(|role| role.name.to_lowercase() == wanted)
                    .map(|role| role.id)
            })
    }

    /// Send the composer content as a slash command when it is one.
    /// Returns true when the content was handled (sent, or refused with a
    /// toast) and must not fall through to a plain message send.
    pub fn try_run_slash_command(&mut self, content: &str, channel_id: Snowflake) -> bool {
        if self.editing.is_some() || !content.starts_with('/') {
            return false;
        }
        let Some(scope) = self.slash_scope_for(channel_id) else { return false };
        let name = content[1..].split_whitespace().next().unwrap_or_default();
        let Some(commands) = self.slash_commands.get(&scope) else {
            self.ensure_slash_commands();
            self.toast_text("slash commands are still loading - try again in a moment");
            return true;
        };
        let Some(command) = commands
            .iter()
            .find(|command| command.raw_type == 1 && command.name.eq_ignore_ascii_case(name))
            .cloned()
        else {
            self.toast_text(format!("unknown command /{name}"));
            return true;
        };
        if self.state.gateway_session_id.is_empty() {
            self.toast_text("not connected yet - cannot run commands");
            return true;
        }
        let file_options = count_attachment_options(&command.options);
        if file_options == 0 && !self.attachments.is_empty() {
            self.toast_text("that command does not take attachments");
            return true;
        }
        let args = content[1 + name.len()..].trim_start();
        let guild_id = self.state.channel(channel_id).and_then(|c| c.guild_id);
        let options = match self.build_slash_options(&command, args, guild_id, self.attachments.len()) {
            Ok(options) => options,
            Err(error) => {
                self.toast_text(format!("/{name}: {error}"));
                return true;
            }
        };
        let files = std::mem::take(&mut self.attachments);
        let filenames: Vec<String> = files
            .iter()
            .map(|path| path.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_string())
            .collect();
        let nonce = make_nonce(self.next_request_id);
        self.next_request_id += 1;
        let payload = wcord_core::discord::rest::slash_command_body(
            channel_id,
            guild_id,
            &nonce,
            &self.state.gateway_session_id.clone(),
            &command,
            options,
            &filenames,
        );
        log::debug!("run slash command /{} in {channel_id}: {}", command.name, payload);
        self.request(
            Pending::SlashRun { name: command.name.clone(), text: content.to_string() },
            RestRequest::RunApplicationCommand { payload, files },
        );
        self.composer.clear();
        self.reply_to = None;
        self.clear_persisted_draft(channel_id);
        self.slash_open = false;
        self.toast_text(format!("/{} sent", command.name));
        true
    }

    /// Send a type-3 component interaction (button click / select pick).
    pub fn send_component_interaction(
        &mut self,
        channel_id: Snowflake,
        message_id: Snowflake,
        application_id: Snowflake,
        message_flags: u64,
        component_type: u32,
        custom_id: &str,
        values: Option<&[String]>,
    ) {
        if self.state.gateway_session_id.is_empty() {
            self.toast_text("not connected yet - cannot use buttons");
            return;
        }
        let guild_id = self.state.channel(channel_id).and_then(|c| c.guild_id);
        let nonce = make_nonce(self.next_request_id);
        self.next_request_id += 1;
        let payload = wcord_core::discord::rest::component_interaction_body(
            channel_id,
            guild_id,
            &nonce,
            &self.state.gateway_session_id.clone(),
            message_id,
            message_flags,
            application_id,
            component_type,
            custom_id,
            values,
        );
        log::debug!("component interaction {custom_id} on message {message_id}: {payload}");
        self.request(
            Pending::Component,
            RestRequest::RunApplicationCommand { payload, files: Vec::new() },
        );
    }

    /// Activate a bot-message component: link buttons open their URL,
    /// buttons interact immediately, select bars open (or, when a
    /// multi-select already holds picks, submit) their popup.
    pub fn click_component(&mut self, hit: &ComponentHit) {
        if let Some(url) = &hit.url {
            self.open_url(url);
            return;
        }
        if hit.component_type == 2 {
            self.send_component_interaction(
                hit.channel_id,
                hit.message_id,
                hit.application_id,
                hit.message_flags,
                hit.component_type,
                &hit.custom_id.clone(),
                None,
            );
            return;
        }
        if hit.component_type == 25 {
            // Overflow menu button: toggle its popup.
            let already_open = self
                .open_menu
                .as_ref()
                .map(|menu| menu.message_id == hit.message_id && menu.menu_ordinal == hit.menu_ordinal)
                .unwrap_or(false);
            self.open_menu = if already_open {
                None
            } else {
                self.open_select = None;
                Some(OpenMenuState {
                    channel_id: hit.channel_id,
                    message_id: hit.message_id,
                    application_id: hit.application_id,
                    message_flags: hit.message_flags,
                    menu_ordinal: hit.menu_ordinal,
                    anchor: hit.rect,
                    groups: hit.menu_groups.clone(),
                })
            };
            self.dirty = true;
            return;
        }
        if hit.component_type == 26 {
            // Menu action item (link items already returned via url).
            self.open_menu = None;
            self.send_component_interaction(
                hit.channel_id,
                hit.message_id,
                hit.application_id,
                hit.message_flags,
                hit.component_type,
                &hit.custom_id.clone(),
                None,
            );
            return;
        }
        // Select menu.
        let already_open = self
            .open_select
            .as_ref()
            .map(|state| state.message_id == hit.message_id && state.custom_id == hit.custom_id)
            .unwrap_or(false);
        if already_open {
            if hit.max_values > 1 {
                let Some(state) = self.open_select.take() else { return };
                if (state.selected.len() as u32) < state.min_values {
                    self.toast_text(format!("pick at least {} options", state.min_values));
                    self.open_select = Some(state);
                    return;
                }
                self.send_component_interaction(
                    state.channel_id,
                    state.message_id,
                    state.application_id,
                    state.message_flags,
                    state.component_type,
                    &state.custom_id.clone(),
                    Some(&state.selected.clone()),
                );
            } else {
                self.open_select = None;
            }
            self.dirty = true;
            return;
        }
        let mut selected: Vec<String> = hit
            .default_values
            .iter()
            .filter(|value| hit.options.iter().any(|(_, v, _)| v == *value))
            .cloned()
            .collect();
        if hit.max_values <= 1 {
            selected.truncate(1);
        } else {
            selected.truncate(hit.max_values as usize);
        }
        self.open_menu = None;
        self.open_select = Some(SelectMenuState {
            channel_id: hit.channel_id,
            message_id: hit.message_id,
            application_id: hit.application_id,
            message_flags: hit.message_flags,
            custom_id: hit.custom_id.clone(),
            component_type: hit.component_type,
            options: hit.options.clone(),
            min_values: hit.min_values.max(1),
            max_values: hit.max_values.max(1),
            selected,
            anchor: hit.rect,
        });
        self.dirty = true;
    }

    /// Pick an option in the open select menu. Single-selects submit at
    /// once; multi-selects toggle (up to the maximum) and submit when the
    /// bar is clicked again.
    pub fn choose_select_option(&mut self, value: &str) {
        let Some(max_values) = self.open_select.as_ref().map(|state| state.max_values) else {
            return;
        };
        if max_values <= 1 {
            let state = self.open_select.take().expect("checked above");
            self.send_component_interaction(
                state.channel_id,
                state.message_id,
                state.application_id,
                state.message_flags,
                state.component_type,
                &state.custom_id.clone(),
                Some(&[value.to_string()]),
            );
            self.dirty = true;
            return;
        }
        let mut hint = false;
        let mut overflow = 0;
        {
            let Some(state) = self.open_select.as_mut() else { return };
            if let Some(position) = state.selected.iter().position(|v| v == value) {
                state.selected.remove(position);
            } else if (state.selected.len() as u32) < state.max_values {
                state.selected.push(value.to_string());
                hint = state.selected.len() == 1;
            } else {
                overflow = state.max_values;
            }
        }
        if hint {
            self.toast_text("click the menu bar again to send your picks");
        } else if overflow > 0 {
            self.toast_text(format!("at most {overflow} options"));
        }
        self.dirty = true;
    }

    /// Collapse or expand a channel category in the sidebar.
    pub fn toggle_category(&mut self, category_id: Snowflake) {
        if self.collapsed_categories.contains(&category_id) {
            self.collapsed_categories.remove(&category_id);
        } else {
            self.collapsed_categories.insert(category_id);
        }
        self.config.collapsed_categories = self.collapsed_categories.iter().copied().collect();
        self.save_config();
        self.dirty = true;
    }

    /// Keep the composer's content for `channel` while another channel opens.
    fn save_draft(&mut self, channel: Snowflake) {
        let draft = Draft {
            text: std::mem::take(&mut self.composer),
            reply: self.reply_to.take(),
            editing: self.editing.take(),
            attachments: std::mem::take(&mut self.attachments),
        };
        if draft.is_empty() {
            self.drafts.remove(&channel);
            self.sync_persisted_draft(channel, None);
        } else {
            let record = wcord_core::config::DraftRecord {
                channel_id: channel,
                text: draft.text.text.clone(),
                reply_to: draft.reply.as_ref().map(|r| r.message_id),
                reply_author: draft.reply.as_ref().map(|r| r.author.clone()).unwrap_or_default(),
                attachments: draft.attachments.clone(),
            };
            self.drafts.insert(channel, draft);
            self.sync_persisted_draft(channel, Some(record));
        }
    }

    /// Mirror one channel's draft into config (writing only on change).
    fn sync_persisted_draft(&mut self, channel: Snowflake, record: Option<wcord_core::config::DraftRecord>) {
        let before = self.config.drafts.clone();
        self.config.drafts.retain(|d| d.channel_id != channel);
        if let Some(record) = record {
            self.config.drafts.push(record);
        }
        if self.config.drafts != before {
            self.save_config();
        }
    }

    /// Drop any persisted draft for a channel (after its message sent).
    fn clear_persisted_draft(&mut self, channel: Snowflake) {
        self.drafts.remove(&channel);
        self.sync_persisted_draft(channel, None);
    }

    /// Show or hide the sticker picker above the composer.
    pub fn toggle_sticker_picker(&mut self) {
        if self.sticker_picker.is_some() {
            self.sticker_picker = None;
        } else {
            self.emoji_picker = None;
            self.sticker_picker = Some(StickerPicker {
                anchor: self.hit.composer_sticker,
                selected: 0,
                nav_active: false,
            });
        }
        self.dirty = true;
    }

    /// Stickers the current server offers.
    pub fn available_stickers(&self) -> Vec<wcord_core::discord::model::Sticker> {
        let mut stickers = self
            .active_guild
            .and_then(|id| self.state.guilds.get(&id))
            .map(|guild| guild.stickers.clone())
            .unwrap_or_default();
        stickers.retain(|sticker| sticker.available || sticker.available == false && sticker.format_type != 0);
        stickers.sort_by(|a, b| a.name.cmp(&b.name));
        stickers
    }

    /// Soundboard sounds of the guild we are connected in, by name.
    pub fn available_sounds(&self) -> Vec<wcord_core::discord::model::SoundboardSound> {
        let guild_id = self
            .voice_channel
            .and_then(|id| self.state.channel(id))
            .and_then(|c| c.guild_id)
            .or(self.active_guild);
        let mut sounds = guild_id
            .and_then(|id| self.state.guilds.get(&id))
            .map(|guild| guild.soundboard_sounds.clone())
            .unwrap_or_default();
        sounds.retain(|s| s.available != Some(false));
        sounds.sort_by(|a, b| a.name.cmp(&b.name));
        sounds
    }

    /// Move the soundboard picker's keyboard cursor by `dy` rows.
    pub fn soundboard_move_selection(&mut self, dy: isize) {
        let len = self.available_sounds().len();
        let Some(picker) = &mut self.soundboard_picker else { return };
        if len == 0 {
            return;
        }
        picker.nav_active = true;
        let cur = (picker.selected as isize + dy).clamp(0, len as isize - 1);
        picker.selected = cur as usize;
        let top = picker.selected as f32 * 38.0;
        if top < picker.scroll {
            picker.scroll = top;
        } else if top + 38.0 > picker.scroll + 260.0 {
            picker.scroll = top + 38.0 - 260.0;
        }
        self.dirty = true;
    }

    /// Sound id under the keyboard cursor, if navigation is active.
    pub fn soundboard_chosen_id(&self) -> Option<Snowflake> {
        let picker = self.soundboard_picker.as_ref()?;
        if !picker.nav_active {
            return None;
        }
        self.available_sounds().get(picker.selected).map(|s| s.id)
    }

    /// Play a soundboard sound in the current voice channel.
    pub fn send_soundboard(&mut self, sound_id: Snowflake) {
        let Some(channel_id) = self.voice_channel else { return };
        self.soundboard_picker = None;
        self.request(
            Pending::Server,
            RestRequest::SendSoundboardSound { channel_id, sound_id },
        );
        self.dirty = true;
    }

    /// Custom emojis of the active guild that we may use, by name.
    pub fn available_emojis(&self) -> Vec<wcord_core::discord::model::GuildEmoji> {
        let mut emojis = self
            .active_guild
            .and_then(|id| self.state.guilds.get(&id))
            .map(|guild| guild.emojis.clone())
            .unwrap_or_default();
        emojis.retain(|emoji| emoji.available != Some(false));
        emojis.sort_by(|a, b| a.name.cmp(&b.name));
        emojis
    }

    /// Emoji insert strings in display order (custom filtered, then the
    /// quick set when the query is empty) — the keyboard-nav list.
    pub fn emoji_flat(&self) -> Vec<String> {
        let Some(picker) = &self.emoji_picker else { return Vec::new() };
        let query = picker.query.text.to_lowercase();
        let mut out: Vec<String> = self
            .available_emojis()
            .into_iter()
            .filter(|e| query.is_empty() || e.name.to_lowercase().contains(&query))
            .map(|e| {
                if e.animated {
                    format!("<a:{}:{}>", e.name, e.id)
                } else {
                    format!("<:{}:{}>", e.name, e.id)
                }
            })
            .collect();
        if query.is_empty() {
            out.extend(QUICK_EMOJI.iter().map(|e| e.to_string()));
        }
        out
    }

    /// Move the emoji picker's keyboard cursor (8-column grid).
    pub fn emoji_move_selection(&mut self, dx: isize, dy: isize) {
        let len = self.emoji_flat().len();
        let Some(picker) = &mut self.emoji_picker else { return };
        if len == 0 {
            return;
        }
        picker.nav_active = true;
        let cols = 8isize;
        let cur = picker.selected as isize;
        let row = cur.div_euclid(cols);
        let col = cur.rem_euclid(cols);
        let new_row = (row + dy).clamp(0, ((len as isize - 1).div_euclid(cols)).max(0));
        let new_col = (col + dx).clamp(0, cols - 1);
        picker.selected = (new_row * cols + new_col).min(len as isize - 1).max(0) as usize;
        let top = (picker.selected / 8) as f32 * 34.0;
        if top < picker.scroll {
            picker.scroll = top;
        } else if top + 34.0 > picker.scroll + 220.0 {
            picker.scroll = top + 34.0 - 220.0;
        }
    }

    /// Insert/react with `emoji` (composer markup) and close the picker.
    pub fn pick_emoji(&mut self, emoji: String) {
        let Some(picker) = self.emoji_picker.take() else { return };
        match picker.target {
            Some((channel, message)) => {
                // Reactions use the API name ("name:id" for custom emoji),
                // not the composer markup.
                let api = if let Some(rest) = emoji.strip_prefix("<a:") {
                    rest.strip_suffix('>').unwrap_or(rest).to_string()
                } else if let Some(rest) = emoji.strip_prefix("<:") {
                    rest.strip_suffix('>').unwrap_or(rest).to_string()
                } else {
                    emoji
                };
                self.react_to(channel, message, api);
            }
            None => {
                self.composer.insert(&emoji);
                self.composer_focused = true;
            }
        }
        self.dirty = true;
    }

    /// Move the sticker picker's keyboard cursor (5-column grid).
    pub fn sticker_move_selection(&mut self, dx: isize, dy: isize) {
        let len = self.available_stickers().len();
        let Some(picker) = &mut self.sticker_picker else { return };
        if len == 0 {
            return;
        }
        picker.nav_active = true;
        let cols = 5isize;
        let cur = picker.selected as isize;
        let row = cur.div_euclid(cols);
        let col = cur.rem_euclid(cols);
        let new_row = (row + dy).clamp(0, ((len as isize - 1).div_euclid(cols)).max(0));
        let new_col = (col + dx).clamp(0, cols - 1);
        picker.selected = (new_row * cols + new_col).min(len as isize - 1).max(0) as usize;
        self.dirty = true;
    }

    /// Sticker under the keyboard cursor, if navigation is active.
    pub fn sticker_chosen(&self) -> Option<wcord_core::discord::model::Sticker> {
        let picker = self.sticker_picker.as_ref()?;
        if !picker.nav_active {
            return None;
        }
        self.available_stickers().get(picker.selected).cloned()
    }

    /// Send a sticker and close the picker.
    pub fn send_sticker(&mut self, channel_id: Snowflake, sticker_id: Snowflake) {
        self.sticker_picker = None;
        self.request(Pending::Sticker, RestRequest::SendSticker { channel_id, sticker_id });
        self.dirty = true;
    }

    /// Open the quick switcher (Ctrl+K).
    pub fn open_quick_switcher(&mut self) {
        self.quick_open = true;
        self.quick.clear();
        self.quick_selected = 0;
        self.refresh_quick_switcher();
        self.dirty = true;
    }

    pub fn close_quick_switcher(&mut self) {
        self.quick_open = false;
        self.dirty = true;
    }

    /// Rebuild the jump list: guild channels, then DMs, filtered by input.
    pub fn refresh_quick_switcher(&mut self) {
        let query = self.quick.text.to_lowercase();
        let mut results: Vec<(Snowflake, String)> = Vec::new();
        for guild_id in &self.state.guild_order {
            let guild = self.state.guilds.get(guild_id).map(|g| g.name.clone()).unwrap_or_default();
            for channel_id in self.state.guild_channels(*guild_id) {
                let Some(channel) = self.state.channel(channel_id) else { continue };
                if channel.kind == 4 {
                    continue;
                }
                let name = channel.name.clone().unwrap_or_default();
                results.push((channel_id, format!("#{name} - {guild}")));
            }
        }
        for channel in self.state.channels.values() {
            if channel.is_dm() {
                let name = channel.display_name(self.state.me.as_ref());
                results.push((channel.id, format!("@ {name}")));
            }
        }
        // Friends without an open DM: choosing the row starts one.
        // User targets are encoded with the high bit set (snowflakes never
        // reach it) and decoded in `quick_choose`.
        const USER_FLAG: Snowflake = 1 << 63;
        let dm_recipients: std::collections::HashSet<Snowflake> = self
            .state
            .channels
            .values()
            .filter(|c| c.is_dm())
            .filter_map(|c| c.recipients.first().map(|u| u.id))
            .collect();
        for relationship in &self.relationships {
            if relationship.kind == wcord_core::discord::model::RELATIONSHIP_FRIEND
                && !dm_recipients.contains(&relationship.user.id)
            {
                results.push((
                    relationship.user.id | USER_FLAG,
                    format!("@ {} - new DM", relationship.user.display_name()),
                ));
            }
        }
        if !query.is_empty() {
            results.retain(|(_, label)| label.to_lowercase().contains(&query));
        }
        results.truncate(12);
        self.quick_results = results;
        self.quick_selected = self.quick_selected.min(self.quick_results.len().saturating_sub(1));
    }

    pub fn move_quick_selection(&mut self, delta: isize) {
        if self.quick_results.is_empty() {
            return;
        }
        let len = self.quick_results.len() as isize;
        self.quick_selected = ((self.quick_selected as isize + delta).rem_euclid(len)) as usize;
        self.dirty = true;
    }

    /// Jump to the channel at `index` and close the switcher.
    pub fn quick_choose(&mut self, index: usize) {
        let Some((channel_id, _)) = self.quick_results.get(index).cloned() else { return };
        // High-bit entries are friends: start a DM with them instead.
        if channel_id & (1 << 63) != 0 {
            self.quick_open = false;
            self.open_dm(channel_id & !(1 << 63));
            return;
        }
        let dm = self.state.channel(channel_id).map(|channel| channel.is_dm()).unwrap_or(false);
        self.quick_open = false;
        if dm {
            self.active_guild = None;
            self.friends_open = false;
        }
        self.select_channel(channel_id);
    }

    /// Open server settings for a guild.
    pub fn open_server_settings(&mut self, guild_id: Snowflake) {
        let name = self.state.guilds.get(&guild_id).map(|guild| guild.name.clone()).unwrap_or_default();
        self.server_settings = Some(ServerSettings {
            guild_id,
            name: crate::widgets::TextInput::new(name),
            ..Default::default()
        });
        self.dirty = true;
    }

    pub fn close_server_settings(&mut self) {
        self.server_settings = None;
        self.dirty = true;
    }

    /// Pick a new guild icon file (data-URI PATCH, like avatars).
    pub fn change_guild_icon(&mut self) {
        let Some(settings) = &self.server_settings else { return };
        let guild_id = settings.guild_id;
        let current_name = self
            .state
            .guilds
            .get(&guild_id)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| settings.name.text.trim().to_string());
        let mut dialog = rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg", "gif", "webp"]);
        if let Some(home) = std::env::var_os("HOME") {
            let pictures = std::path::PathBuf::from(home).join("Pictures");
            if pictures.is_dir() {
                dialog = dialog.set_directory(pictures);
            }
        }
        let Some(path) = dialog.pick_file() else { return };
        match std::fs::read(&path) {
            Ok(bytes) => {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("icon.png").to_string();
                let icon = wcord_core::discord::rest::avatar_data_uri(&bytes, &name);
                self.request(
                    Pending::Server,
                    RestRequest::GuildEdit { guild_id, name: current_name, icon: Some(icon), banner: None },
                );
            }
            Err(error) => self.toast_text(format!("could not read icon file: {error}")),
        }
    }

    /// Pick a new guild banner file (data-URI PATCH with the current
    /// server name, like the icon).
    pub fn change_guild_banner(&mut self) {
        let Some(settings) = &self.server_settings else { return };
        let guild_id = settings.guild_id;
        let current_name = self
            .state
            .guilds
            .get(&guild_id)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| settings.name.text.trim().to_string());
        let mut dialog = rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg", "gif", "webp"]);
        if let Some(home) = std::env::var_os("HOME") {
            let pictures = std::path::PathBuf::from(home).join("Pictures");
            if pictures.is_dir() {
                dialog = dialog.set_directory(pictures);
            }
        }
        let Some(path) = dialog.pick_file() else { return };
        match std::fs::read(&path) {
            Ok(bytes) => {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("banner.png").to_string();
                let banner = wcord_core::discord::rest::avatar_data_uri(&bytes, &name);
                self.request(
                    Pending::Server,
                    RestRequest::GuildEdit { guild_id, name: current_name, icon: None, banner: Some(banner) },
                );
            }
            Err(error) => self.toast_text(format!("could not read banner file: {error}")),
        }
    }

    /// Whether our member can edit guild settings (MANAGE_GUILD or
    /// ADMINISTRATOR, or the guild owner).
    pub fn can_manage_guild(&self, guild_id: Snowflake) -> bool {
        self.guild_perm_check(guild_id, (1u64 << 5) | (1 << 3))
    }

    /// Cycle one guild safety setting (0 verification, 1 content
    /// filter, 2 notifications) and PATCH it; optimistic, gated by
    /// MANAGE_GUILD/ADMINISTRATOR/owner.
    pub fn cycle_guild_setting(&mut self, kind: u8) {
        let Some(settings) = &self.server_settings else { return };
        let guild_id = settings.guild_id;
        if !self.can_manage_guild(guild_id) {
            return;
        }
        let mut request = RestRequest::GuildSettingsEdit {
            guild_id,
            verification_level: None,
            explicit_content_filter: None,
            default_message_notifications: None,
        };
        {
            let Some(guild) = self.state.guilds.get_mut(&guild_id) else { return };
            match kind {
                0 => {
                    guild.verification_level = (guild.verification_level + 1) % 5;
                    if let RestRequest::GuildSettingsEdit { verification_level, .. } = &mut request {
                        *verification_level = Some(guild.verification_level);
                    }
                }
                1 => {
                    guild.explicit_content_filter = (guild.explicit_content_filter + 1) % 3;
                    if let RestRequest::GuildSettingsEdit { explicit_content_filter, .. } = &mut request {
                        *explicit_content_filter = Some(guild.explicit_content_filter);
                    }
                }
                _ => {
                    guild.default_message_notifications = (guild.default_message_notifications + 1) % 2;
                    if let RestRequest::GuildSettingsEdit { default_message_notifications, .. } = &mut request {
                        *default_message_notifications = Some(guild.default_message_notifications);
                    }
                }
            }
        }
        self.request(Pending::Server, request);
        self.dirty = true;
    }

    pub fn save_server_name(&mut self) {
        let Some(settings) = &self.server_settings else { return };
        let name = settings.name.text.trim().to_string();
        if name.is_empty() {
            return;
        }
        let guild_id = settings.guild_id;
        self.request(Pending::Server, RestRequest::GuildEdit { guild_id, name, icon: None, banner: None });
    }

    pub fn create_server_channel(&mut self, kind: u8) {
        let Some(settings) = &self.server_settings else { return };
        let guild_id = settings.guild_id;
        let mut name = settings.channel_name.text.trim().to_string();
        if name.is_empty() {
            name = if kind == wcord_core::discord::model::CHANNEL_VOICE {
                "new-voice".to_string()
            } else {
                "new-channel".to_string()
            };
        }
        self.request(Pending::Server, RestRequest::CreateGuildChannel { guild_id, name, kind });
        if let Some(settings) = &mut self.server_settings {
            settings.channel_name.clear();
        }
    }

    pub fn delete_server_channel(&mut self, channel_id: Snowflake) {
        self.request(Pending::Server, RestRequest::DeleteChannel { channel_id });
    }

    /// Open the inline editor for one channel (name/topic/slowmode).
    pub fn begin_edit_channel(&mut self, channel_id: Snowflake) {
        let Some(channel) = self.state.channel(channel_id).cloned() else { return };
        if let Some(settings) = &mut self.server_settings {
            settings.editing_channel = Some(channel_id);
            settings.edit_name = TextInput::new(channel.name.clone().unwrap_or_default());
            settings.edit_topic = TextInput::new(channel.topic.clone().unwrap_or_default());
            settings.edit_rate = TextInput::new(if channel.rate_limit_per_user > 0 {
                channel.rate_limit_per_user.to_string()
            } else {
                String::new()
            });
            settings.edit_nsfw = channel.nsfw;
            settings.edit_user_limit = TextInput::new(if channel.user_limit > 0 {
                channel.user_limit.to_string()
            } else {
                String::new()
            });
            settings.edit_focus = 1;
            settings.name_focused = false;
            settings.channel_focused = false;
            settings.scroll = 0.0;
            settings.edit_overwrites = channel.permission_overwrites.clone();
            settings.edit_overwrite_role = Some(channel.guild_id.unwrap_or_default());
            settings.edit_overwrites_open = false;
        }
        self.dirty = true;
    }

    /// Toggle one permission bit in the selected role's overwrite
    /// (allow and deny are mutually exclusive, like Discord's grid).
    pub fn toggle_overwrite_bit(&mut self, bit: u64, allow_side: bool) {
        use wcord_core::discord::model::PermissionOverwrite;
        let Some(settings) = &mut self.server_settings else { return };
        let Some(role_id) = settings.edit_overwrite_role else { return };
        let idx = match settings.edit_overwrites.iter().position(|ow| ow.kind == 0 && ow.id == role_id) {
            Some(idx) => idx,
            None => {
                settings.edit_overwrites.push(PermissionOverwrite {
                    id: role_id,
                    kind: 0,
                    allow: 0,
                    deny: 0,
                });
                settings.edit_overwrites.len() - 1
            }
        };
        let entry = &mut settings.edit_overwrites[idx];
        if allow_side {
            if entry.allow & bit != 0 {
                entry.allow &= !bit;
            } else {
                entry.allow |= bit;
                entry.deny &= !bit;
            }
        } else if entry.deny & bit != 0 {
            entry.deny &= !bit;
        } else {
            entry.deny |= bit;
            entry.allow &= !bit;
        }
        self.dirty = true;
    }

    /// Save the inline channel edit (PATCH + optimistic local update;
    /// the gateway's CHANNEL_UPDATE broadcast confirms it).
    pub fn save_channel_edit(&mut self) {
        let Some(settings) = &self.server_settings else { return };
        let Some(channel_id) = settings.editing_channel else { return };
        let name = settings.edit_name.text.trim().to_string();
        let topic = settings.edit_topic.text.trim().to_string();
        let rate: u32 = settings.edit_rate.text.trim().parse().unwrap_or(0);
        let voice_edit = self.state.channel(channel_id).map(|c| c.is_voice_like()).unwrap_or(false);
        let nsfw = if voice_edit { None } else { Some(settings.edit_nsfw) };
        let user_limit = if voice_edit {
            let parsed: u32 = settings.edit_user_limit.text.trim().parse().unwrap_or(0);
            Some(parsed.min(99))
        } else {
            None
        };
        // Role overwrites with both bits clear are dropped; member
        // overwrites pass through untouched.
        let overwrites: Vec<wcord_core::discord::model::PermissionOverwrite> = settings
            .edit_overwrites
            .iter()
            .filter(|ow| ow.kind != 0 || ow.allow != 0 || ow.deny != 0)
            .cloned()
            .collect();
        self.request(
            Pending::Server,
            RestRequest::EditChannel {
                channel_id,
                name: if name.is_empty() { None } else { Some(name.clone()) },
                topic: Some(topic.clone()),
                rate_limit_per_user: Some(rate),
                permission_overwrites: Some(overwrites.clone()),
                parent_id: None,
                position: None,
                nsfw,
                user_limit,
            },
        );
        if let Some(channel) = self.state.channels.get_mut(&channel_id) {
            if !name.is_empty() {
                channel.name = Some(name);
            }
            channel.topic = if topic.is_empty() { None } else { Some(topic) };
            channel.rate_limit_per_user = rate;
            channel.permission_overwrites = overwrites;
            if let Some(nsfw) = nsfw {
                channel.nsfw = nsfw;
            }
            if let Some(limit) = user_limit {
                channel.user_limit = limit;
            }
        }
        if let Some(settings) = &mut self.server_settings {
            settings.editing_channel = None;
            settings.edit_focus = 0;
        }
        self.toast_text("channel updated");
        self.dirty = true;
    }

    /// Open the role editor for a brand-new role.
    pub fn begin_create_role(&mut self) {
        use wcord_core::discord::model::{PERM_SEND_MESSAGES, PERM_VIEW_CHANNEL};
        if let Some(settings) = &mut self.server_settings {
            settings.creating_role = true;
            settings.editing_role = None;
            settings.role_name = TextInput::new("new role");
            settings.role_color = TextInput::new("");
            settings.role_perms = PERM_VIEW_CHANNEL | PERM_SEND_MESSAGES;
            settings.role_hoist = false;
            settings.role_mentionable = false;
            settings.role_icon_uri = None;
            settings.role_icon_cleared = false;
            settings.role_focus = 1;
            settings.scroll = 0.0;
            settings.editing_channel = None;
            settings.edit_focus = 0;
        }
        self.dirty = true;
    }

    /// Open the role editor for an existing role.
    pub fn begin_edit_role(&mut self, role_id: Snowflake) {
        let Some(settings) = &self.server_settings else { return };
        let guild_id = settings.guild_id;
        let Some(role) = self
            .state
            .guilds
            .get(&guild_id)
            .and_then(|g| g.roles.iter().find(|r| r.id == role_id).cloned())
        else {
            return;
        };
        if let Some(settings) = &mut self.server_settings {
            settings.creating_role = false;
            settings.editing_role = Some(role_id);
            settings.role_name = TextInput::new(role.name.clone());
            settings.role_color = TextInput::new(if role.color != 0 {
                format!("#{:06X}", role.color)
            } else {
                String::new()
            });
            settings.role_perms = role.permissions;
            settings.role_hoist = role.hoist;
            settings.role_mentionable = role.mentionable;
            settings.role_icon_uri = None;
            settings.role_icon_cleared = false;
            settings.role_focus = 1;
            settings.scroll = 0.0;
            settings.editing_channel = None;
            settings.edit_focus = 0;
        }
        self.dirty = true;
    }

    /// Save the role editor (create or edit), with optimistic local
    /// state for edits; gateway role events confirm both.
    /// Pick a role icon file; held as a data URI and sent with the
    /// next role save.
    pub fn pick_role_icon(&mut self) {
        let mut dialog = rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg", "gif", "webp"]);
        if let Some(home) = std::env::var_os("HOME") {
            let pictures = std::path::PathBuf::from(home).join("Pictures");
            if pictures.is_dir() {
                dialog = dialog.set_directory(pictures);
            }
        }
        let Some(path) = dialog.pick_file() else { return };
        match std::fs::read(&path) {
            Ok(bytes) if bytes.len() <= 512 * 1024 => {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("icon.png").to_string();
                let uri = wcord_core::discord::rest::avatar_data_uri(&bytes, &name);
                if let Some(settings) = &mut self.server_settings {
                    settings.role_icon_uri = Some(uri);
                    settings.role_icon_cleared = false;
                }
                self.dirty = true;
            }
            Ok(_) => self.toast_text("role icon too large (max 512 KiB)"),
            Err(error) => self.toast_text(format!("could not read icon file: {error}")),
        }
    }

    pub fn save_role(&mut self) {
        let Some(settings) = &self.server_settings else { return };
        let guild_id = settings.guild_id;
        let name = settings.role_name.text.trim().to_string();
        if name.is_empty() {
            self.toast_text("role name cannot be empty");
            return;
        }
        let color_text = settings.role_color.text.trim().trim_start_matches('#');
        let color: u32 = if color_text.is_empty() {
            0
        } else {
            match u32::from_str_radix(color_text, 16) {
                Ok(value) => value,
                Err(_) => {
                    self.toast_text("invalid color - use RRGGBB hex");
                    return;
                }
            }
        };
        let (permissions, hoist, mentionable) = (settings.role_perms, settings.role_hoist, settings.role_mentionable);
        let icon: Option<Option<String>> = if settings.role_icon_cleared {
            Some(None)
        } else {
            settings.role_icon_uri.clone().map(Some)
        };
        if settings.creating_role {
            self.request(
                Pending::Server,
                RestRequest::CreateRole { guild_id, name, color, permissions, hoist, mentionable, icon },
            );
            self.toast_text("role created");
        } else if let Some(role_id) = settings.editing_role {
            self.request(
                Pending::Server,
                RestRequest::EditRole { guild_id, role_id, name: name.clone(), color, permissions, hoist, mentionable, icon: icon.clone() },
            );
            if let Some(guild) = self.state.guilds.get_mut(&guild_id) {
                if let Some(role) = guild.roles.iter_mut().find(|r| r.id == role_id) {
                    role.name = name;
                    role.color = color;
                    role.permissions = permissions;
                    role.hoist = hoist;
                    role.mentionable = mentionable;
                    if icon == Some(None) {
                        role.icon = None;
                    }
                    // Uploads keep the old hash until the gateway syncs.
                }
            }
            self.toast_text("role updated");
        } else {
            return;
        }
        if let Some(settings) = &mut self.server_settings {
            settings.creating_role = false;
            settings.editing_role = None;
            settings.role_focus = 0;
            settings.role_icon_uri = None;
            settings.role_icon_cleared = false;
        }
        self.dirty = true;
    }

    pub fn delete_role(&mut self, role_id: Snowflake) {
        let Some(settings) = &self.server_settings else { return };
        let guild_id = settings.guild_id;
        self.request(Pending::Server, RestRequest::DeleteRole { guild_id, role_id });
        if let Some(guild) = self.state.guilds.get_mut(&guild_id) {
            guild.roles.retain(|r| r.id != role_id);
        }
        if let Some(settings) = &mut self.server_settings {
            if settings.editing_role == Some(role_id) {
                settings.editing_role = None;
                settings.role_focus = 0;
            }
        }
        self.toast_text("role deleted");
        self.dirty = true;
    }

    pub fn fetch_server_bans(&mut self) {
        let Some(settings) = &mut self.server_settings else { return };
        settings.bans_loading = true;
        let guild_id = settings.guild_id;
        self.request(
            Pending::BansFetch { append: false },
            RestRequest::FetchGuildBans { guild_id, after: None },
        );
    }

    /// Fetch the next page of bans (appended on arrival).
    pub fn load_more_bans(&mut self) {
        let Some(settings) = &mut self.server_settings else { return };
        if settings.bans_loading {
            return;
        }
        let Some(last) = settings.bans.last().map(|b| b.user.id) else { return };
        settings.bans_loading = true;
        let guild_id = settings.guild_id;
        self.request(
            Pending::BansFetch { append: true },
            RestRequest::FetchGuildBans { guild_id, after: Some(last) },
        );
    }

    /// Unban a member (optimistic removal; rolled back on failure).
    pub fn unban_member(&mut self, user_id: Snowflake) {
        let (guild_id, removed) = {
            let Some(settings) = &mut self.server_settings else { return };
            let guild_id = settings.guild_id;
            let removed = settings
                .bans
                .iter()
                .position(|b| b.user.id == user_id)
                .map(|index| (index, settings.bans.remove(index)));
            (guild_id, removed)
        };
        let Some((index, ban)) = removed else { return };
        self.dirty = true;
        self.request(
            Pending::UnbanMember { guild_id, user_id, index, ban },
            RestRequest::UnbanMember { guild_id, user_id },
        );
    }

    /// Current audit action filter (None = all actions).
    pub fn audit_action_filter(&self) -> Option<u32> {
        self.server_settings
            .as_ref()
            .and_then(|settings| AUDIT_ACTION_FILTERS.get(settings.audit_filter_idx as usize))
            .and_then(|(action_type, _)| *action_type)
    }

    /// Current audit actor filter (None = anyone).
    pub fn audit_user_filter(&self) -> Option<Snowflake> {
        self.server_settings.as_ref().and_then(|settings| settings.audit_user)
    }

    /// Advance the audit actor filter (Anyone, then each known
    /// actor) and refetch from the top.
    pub fn cycle_audit_user(&mut self) {
        if let Some(settings) = &mut self.server_settings {
            let current = settings
                .audit_user
                .and_then(|user_id| settings.audit_actors.iter().position(|id| *id == user_id))
                .map(|index| index + 1)
                .unwrap_or(0);
            let next = if current >= settings.audit_actors.len() {
                None
            } else {
                Some(settings.audit_actors[current])
            };
            settings.audit_user = next;
        }
        self.fetch_audit_log();
    }

    /// Advance the audit action filter and refetch from the top.
    pub fn cycle_audit_filter(&mut self) {
        if let Some(settings) = &mut self.server_settings {
            let next = (settings.audit_filter_idx as usize + 1) % AUDIT_ACTION_FILTERS.len();
            settings.audit_filter_idx = next as u8;
        }
        self.fetch_audit_log();
    }

    pub fn fetch_audit_log(&mut self) {
        let Some(settings) = &mut self.server_settings else { return };
        settings.audit_loading = true;
        settings.audit_entries.clear();
        let guild_id = settings.guild_id;
        let action_type = self.audit_action_filter();
        let user_id = self.audit_user_filter();
        self.request(
            Pending::AuditFetch { append: false },
            RestRequest::FetchAuditLog { guild_id, before: None, action_type, user_id },
        );
    }

    /// Fetch the next older page of audit entries (appended on arrival).
    pub fn load_more_audit(&mut self) {
        let Some(settings) = &mut self.server_settings else { return };
        let Some(last) = settings.audit_entries.last().map(|e| e.id) else { return };
        if settings.audit_loading {
            return;
        }
        settings.audit_loading = true;
        let guild_id = settings.guild_id;
        let action_type = self.audit_action_filter();
        let user_id = self.audit_user_filter();
        self.request(
            Pending::AuditFetch { append: true },
            RestRequest::FetchAuditLog { guild_id, before: Some(last), action_type, user_id },
        );
    }

    pub fn fetch_server_invites(&mut self) {
        let Some(settings) = &mut self.server_settings else { return };
        settings.invites_loading = true;
        let guild_id = settings.guild_id;
        self.request(Pending::Server, RestRequest::FetchGuildInvites { guild_id });
    }

    pub fn create_server_invite(&mut self) {
        let Some(settings) = &self.server_settings else { return };
        let guild_id = settings.guild_id;
        let channel = self
            .active_channel
            .filter(|id| {
                self.state.channel(*id).map(|channel| channel.guild_id == Some(guild_id)).unwrap_or(false)
            })
            .or_else(|| {
                self.state
                    .guild_channels(guild_id)
                    .into_iter()
                    .find(|id| self.state.channel(*id).map(|channel| channel.is_text_like()).unwrap_or(false))
            });
        let Some(channel_id) = channel else { return };
        self.request(Pending::Server, RestRequest::CreateInvite { channel_id });
    }

    pub fn revoke_server_invite(&mut self, code: String) {
        self.request(Pending::Server, RestRequest::DeleteInvite { code });
    }

    pub fn open_profile(&mut self, user_id: Snowflake) {
        let note = self
            .relationships
            .iter()
            .find(|r| r.id == user_id)
            .and_then(|r| r.note.clone())
            .unwrap_or_default();
        let nick = self
            .active_guild
            .and_then(|guild_id| self.state.guilds.get(&guild_id))
            .and_then(|guild| guild.members.iter().find(|mem| mem.user.as_ref().map(|u| u.id) == Some(user_id)))
            .and_then(|mem| mem.nick.clone())
            .unwrap_or_default();
        self.profile = Some(ProfileView {
            user_id,
            loading: true,
            data: None,
            note: TextInput::new(note),
            note_focus: false,
            nick: TextInput::new(nick),
            nick_focus: false,
            bio: TextInput::default(),
            bio_focus: false,
        });
        self.profile_scroll = 0.0;
        self.request(Pending::Profile { user_id }, RestRequest::FetchUserProfile { user_id });
        self.dirty = true;
    }

    /// Whether we may assign roles in this guild, and the position of
    /// our highest role (i32::MAX for administrators/owners).
    /// Our effective permissions in a guild and the position of our
    /// highest role (i32::MAX for administrators and the owner).
    pub fn guild_perms(&self, guild_id: Snowflake) -> (u64, i32) {
        let Some(me) = &self.state.me else { return (0, 0) };
        let Some(guild) = self.state.guilds.get(&guild_id) else { return (0, 0) };
        if guild.owner_id == Some(me.id) {
            return (u64::MAX, i32::MAX);
        }
        let mut perms: u64 = guild
            .roles
            .iter()
            .find(|r| r.id == guild_id)
            .map(|r| r.permissions)
            .unwrap_or(0);
        let mut highest = 0i32;
        if let Some(member) = guild.members.iter().find(|mem| mem.user.as_ref().map(|u| u.id) == Some(me.id)) {
            for role_id in &member.roles {
                if let Some(role) = guild.roles.iter().find(|r| r.id == *role_id) {
                    perms |= role.permissions;
                    highest = highest.max(role.position);
                }
            }
        }
        if perms & wcord_core::discord::model::PERM_ADMINISTRATOR != 0 {
            highest = i32::MAX;
        }
        (perms, highest)
    }

    pub fn role_management(&self, guild_id: Snowflake) -> (bool, i32) {
        let (perms, highest) = self.guild_perms(guild_id);
        let can = perms & wcord_core::discord::model::PERM_ADMINISTRATOR != 0
            || perms & wcord_core::discord::model::PERM_MANAGE_ROLES != 0;
        (can, highest)
    }

    /// Whether we may kick/ban/time out this member in a guild:
    /// permission bit held and their highest role below ours.
    pub fn moderation_power(&self, guild_id: Snowflake, target: Snowflake) -> (bool, bool, bool) {
        use wcord_core::discord::model::{
            PERM_ADMINISTRATOR, PERM_BAN_MEMBERS, PERM_KICK_MEMBERS, PERM_MUTE_MEMBERS,
        };
        let Some(me) = &self.state.me else { return (false, false, false) };
        if target == me.id {
            return (false, false, false);
        }
        let Some(guild) = self.state.guilds.get(&guild_id) else { return (false, false, false) };
        if guild.owner_id == Some(target) {
            return (false, false, false);
        }
        let target_highest = guild
            .members
            .iter()
            .find(|mem| mem.user.as_ref().map(|u| u.id) == Some(target))
            .map(|mem| {
                mem.roles
                    .iter()
                    .filter_map(|role_id| guild.roles.iter().find(|r| r.id == *role_id))
                    .map(|r| r.position)
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        // Hierarchy uses actual role positions even for administrators
        // (only the server owner stands above everyone).
        let my_highest = if guild.owner_id == Some(me.id) {
            i32::MAX
        } else {
            guild
                .members
                .iter()
                .find(|mem| mem.user.as_ref().map(|u| u.id) == Some(me.id))
                .map(|mem| {
                    mem.roles
                        .iter()
                        .filter_map(|role_id| guild.roles.iter().find(|r| r.id == *role_id))
                        .map(|r| r.position)
                        .max()
                        .unwrap_or(0)
                })
                .unwrap_or(0)
        };
        if target_highest >= my_highest {
            return (false, false, false);
        }
        let (perms, _) = self.guild_perms(guild_id);
        (
            perms & (PERM_ADMINISTRATOR | PERM_KICK_MEMBERS) != 0,
            perms & (PERM_ADMINISTRATOR | PERM_BAN_MEMBERS) != 0,
            perms & (PERM_ADMINISTRATOR | PERM_MUTE_MEMBERS) != 0,
        )
    }

    /// Whether this guild member is currently timed out.
    pub fn is_timed_out(&self, guild_id: Snowflake, user_id: Snowflake) -> bool {
        let Some(member) = self
            .state
            .guilds
            .get(&guild_id)
            .and_then(|g| g.members.iter().find(|mem| mem.user.as_ref().map(|u| u.id) == Some(user_id)))
        else {
            return false;
        };
        member
            .communication_disabled_until
            .as_deref()
            .map(|until| until > crate::widgets::now_iso().as_str())
            .unwrap_or(false)
    }

    /// Time out a member for `seconds` (0 removes the timeout).
    pub fn timeout_member(&mut self, user_id: Snowflake, seconds: u64) {
        let Some(guild_id) = self.active_guild else { return };
        let name = self.state.user_name(user_id);
        let until = if seconds == 0 {
            None
        } else {
            Some(crate::widgets::iso_after_secs(seconds))
        };
        self.request(
            Pending::Server,
            RestRequest::TimeoutMember { guild_id, user_id, until: until.clone() },
        );
        if let Some(guild) = self.state.guilds.get_mut(&guild_id) {
            if let Some(member) = guild.members.iter_mut().find(|mem| mem.user.as_ref().map(|u| u.id) == Some(user_id)) {
                member.communication_disabled_until = until;
            }
        }
        if seconds == 0 {
            self.toast_text(format!("removed timeout from {name}"));
        } else {
            self.toast_text(format!("timed out {name}"));
        }
        self.dirty = true;
    }

    /// Kick a member from the active guild (optimistic local removal).
    pub fn kick_member(&mut self, user_id: Snowflake) {
        let Some(guild_id) = self.active_guild else { return };
        self.kick_member_guild(guild_id, user_id);
    }

    pub fn kick_member_guild(&mut self, guild_id: Snowflake, user_id: Snowflake) {
        let name = self.state.user_name(user_id);
        self.request(Pending::Server, RestRequest::KickMember { guild_id, user_id });
        if let Some(guild) = self.state.guilds.get_mut(&guild_id) {
            guild.members.retain(|mem| mem.user.as_ref().map(|u| u.id) != Some(user_id));
        }
        self.toast_text(format!("kicked {name}"));
        self.dirty = true;
    }

    /// Ban a member from the active guild (optimistic local removal).
    pub fn ban_member(&mut self, user_id: Snowflake) {
        let Some(guild_id) = self.active_guild else { return };
        self.ban_member_guild(guild_id, user_id);
    }

    pub fn ban_member_guild(&mut self, guild_id: Snowflake, user_id: Snowflake) {
        let name = self.state.user_name(user_id);
        self.request(Pending::Server, RestRequest::BanMember { guild_id, user_id });
        if let Some(guild) = self.state.guilds.get_mut(&guild_id) {
            guild.members.retain(|mem| mem.user.as_ref().map(|u| u.id) != Some(user_id));
        }
        self.toast_text(format!("banned {name}"));
        self.dirty = true;
    }

    /// Grant or revoke one role on a guild member (profile popout).
    pub fn toggle_member_role(&mut self, user_id: Snowflake, role_id: Snowflake) {
        let Some(guild_id) = self.active_guild else { return };
        let has = self
            .state
            .guilds
            .get(&guild_id)
            .and_then(|g| g.members.iter().find(|mem| mem.user.as_ref().map(|u| u.id) == Some(user_id)))
            .map(|mem| mem.roles.contains(&role_id))
            .unwrap_or(false);
        let request = if has {
            RestRequest::RemoveMemberRole { guild_id, user_id, role_id }
        } else {
            RestRequest::AddMemberRole { guild_id, user_id, role_id }
        };
        self.request(Pending::Server, request);
        if let Some(guild) = self.state.guilds.get_mut(&guild_id) {
            if let Some(member) = guild.members.iter_mut().find(|mem| mem.user.as_ref().map(|u| u.id) == Some(user_id)) {
                if has {
                    member.roles.retain(|r| *r != role_id);
                } else {
                    member.roles.push(role_id);
                }
            }
        }
        // The popout's cached guild_member copy must follow suit.
        if let Some(view) = &mut self.profile {
            if view.user_id == user_id {
                if let Some(member) = &mut view.data.as_mut().and_then(|d| d.guild_member.as_mut()) {
                    if has {
                        member.roles.retain(|r| *r != role_id);
                    } else if !member.roles.contains(&role_id) {
                        member.roles.push(role_id);
                    }
                }
            }
        }
        self.dirty = true;
    }

    /// Highest role position of a member (server owner = i32::MAX).
    fn member_highest_position(&self, guild_id: Snowflake, user_id: Snowflake) -> i32 {
        let Some(guild) = self.state.guilds.get(&guild_id) else { return 0 };
        if guild.owner_id == Some(user_id) {
            return i32::MAX;
        }
        guild
            .members
            .iter()
            .find(|mem| mem.user.as_ref().map(|u| u.id) == Some(user_id))
            .map(|mem| {
                mem.roles
                    .iter()
                    .filter_map(|role_id| guild.roles.iter().find(|r| r.id == *role_id))
                    .map(|r| r.position)
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0)
    }

    /// Whether we may edit this user's nickname in the active guild.
    pub fn can_edit_nickname(&self, user_id: Snowflake) -> bool {
        use wcord_core::discord::model::{PERM_ADMINISTRATOR, PERM_CHANGE_NICKNAME, PERM_MANAGE_NICKNAMES};
        let Some(guild_id) = self.active_guild else { return false };
        let Some(me) = &self.state.me else { return false };
        let (perms, _) = self.guild_perms(guild_id);
        if user_id == me.id {
            return perms & (PERM_ADMINISTRATOR | PERM_CHANGE_NICKNAME) != 0;
        }
        if perms & (PERM_ADMINISTRATOR | PERM_MANAGE_NICKNAMES) == 0 {
            return false;
        }
        self.member_highest_position(guild_id, user_id) < self.member_highest_position(guild_id, me.id)
    }

    /// Save the popout's nickname field for the viewed user.
    pub fn save_nickname(&mut self) {
        let Some(guild_id) = self.active_guild else { return };
        let Some(view) = &self.profile else { return };
        let user_id = view.user_id;
        let text = view.nick.text.trim().to_string();
        let nick = if text.is_empty() { None } else { Some(text) };
        self.request(
            Pending::Profile { user_id },
            RestRequest::EditMemberNick { guild_id, user_id, nick: nick.clone() },
        );
        if let Some(guild) = self.state.guilds.get_mut(&guild_id) {
            if let Some(member) = guild.members.iter_mut().find(|mem| mem.user.as_ref().map(|u| u.id) == Some(user_id)) {
                member.nick = nick.clone();
            }
        }
        if let Some(view) = &mut self.profile {
            if let Some(member) = view.data.as_mut().and_then(|d| d.guild_member.as_mut()) {
                member.nick = nick;
            }
            view.nick_focus = false;
        }
        self.toast_text("nickname saved");
        self.dirty = true;
    }

    /// Open the forward picker for a message.
    pub fn begin_forward(&mut self, channel_id: Snowflake, message_id: Snowflake) {
        self.forward_picker = Some((channel_id, message_id, TextInput::default()));
        self.forward_selected = 0;
        self.forward_nav = false;
        self.dirty = true;
    }

    /// Move the forward picker's keyboard cursor by `dy` rows.
    pub fn forward_move_selection(&mut self, dy: isize) {
        let Some((_, _, input)) = &self.forward_picker else { return };
        let len = self.forward_destinations(&input.text).len();
        if len == 0 {
            return;
        }
        self.forward_nav = true;
        let cur = (self.forward_selected as isize + dy).clamp(0, len as isize - 1);
        self.forward_selected = cur as usize;
        self.dirty = true;
    }

    /// Destination under the keyboard cursor, if navigation is active.
    pub fn forward_chosen_id(&self) -> Option<Snowflake> {
        if !self.forward_nav {
            return None;
        }
        let (_, _, input) = self.forward_picker.as_ref()?;
        self.forward_destinations(&input.text)
            .get(self.forward_selected)
            .map(|(id, _, _)| *id)
    }

    /// Forward the picked message into `dest_channel_id`.
    pub fn send_forward(&mut self, dest_channel_id: Snowflake) {
        let Some((source_channel_id, message_id, _)) = self.forward_picker.clone() else { return };
        self.forward_picker = None;
        self.request(
            Pending::Server,
            RestRequest::ForwardMessage { channel_id: dest_channel_id, source_channel_id, message_id },
        );
        self.toast_text("forwarded");
        self.dirty = true;
    }

    /// Open the move-to-channel picker for a voice member.
    pub fn open_move_picker(&mut self, user_id: Snowflake) {
        let Some(guild_id) = self.active_guild else { return };
        self.move_picker = Some((guild_id, user_id, TextInput::default()));
        self.move_selected = 0;
        self.move_nav = false;
        self.dirty = true;
    }

    /// Voice-like channels in the picker guild the member can move to,
    /// as (channel id, name, occupancy), filtered by the query.
    pub fn move_candidates(&self, guild_id: Snowflake, query: &str) -> Vec<(Option<Snowflake>, String, String)> {
        let Some(guild) = self.state.guilds.get(&guild_id) else { return Vec::new() };
        let q = query.to_lowercase();
        let mut out: Vec<(Option<Snowflake>, String, String)> = Vec::new();
        if "disconnect".contains(&q) || q.is_empty() {
            out.push((None, "Disconnect".to_string(), "Remove from voice".to_string()));
        }
        out.extend(
            guild
                .channels
                .iter()
                .filter(|c| c.is_voice_like())
                .filter(|c| q.is_empty() || c.name.as_deref().unwrap_or("").to_ascii_lowercase().contains(&q))
                .map(|c| {
                    let n = guild.voice_states.iter().filter(|s| s.channel_id == Some(c.id)).count();
                    (Some(c.id), c.name.clone().unwrap_or_default(), format!("{n} in voice"))
                }),
        );
        out
    }

    pub fn move_move_selection(&mut self, dy: isize) {
        let Some((guild_id, _, input)) = &self.move_picker else { return };
        let len = self.move_candidates(*guild_id, &input.text).len();
        if len == 0 {
            return;
        }
        self.move_nav = true;
        let cur = (self.move_selected as isize + dy).clamp(0, len as isize - 1);
        self.move_selected = cur as usize;
        self.dirty = true;
    }

    pub fn move_chosen_id(&self) -> Option<Option<Snowflake>> {
        if !self.move_nav {
            return None;
        }
        let (guild_id, _, input) = self.move_picker.as_ref()?;
        self.move_candidates(*guild_id, &input.text)
            .get(self.move_selected)
            .map(|(id, _, _)| *id)
    }

    /// Move a voice member to another channel (optimistic local voice
    /// state; rolled back on request failure, gateway confirms).
    pub fn move_member_to(&mut self, dest_channel_id: Option<Snowflake>) {
        let Some((guild_id, user_id, _)) = self.move_picker.clone() else { return };
        self.move_picker = None;
        let mut prev_state = None;
        if let Some(guild) = self.state.guilds.get_mut(&guild_id) {
            if let Some(state) = guild.voice_states.iter_mut().find(|s| s.user_id == user_id) {
                prev_state = Some(state.clone());
                state.channel_id = dest_channel_id;
            }
            if dest_channel_id.is_none() {
                guild.voice_states.retain(|s| s.user_id != user_id);
            }
        }
        self.dirty = true;
        self.request(
            Pending::MoveMember { guild_id, user_id, prev_state },
            RestRequest::MoveVoiceMember { guild_id, user_id, channel_id: dest_channel_id },
        );
    }

    /// Forward destinations: the active guild's text-like channels
    /// plus every DM, as (id, label, sublabel).
    pub fn forward_destinations(&self, query: &str) -> Vec<(Snowflake, String, String)> {
        let mut out: Vec<(Snowflake, String, String)> = Vec::new();
        if let Some(guild_id) = self.active_guild {
            if let Some(guild) = self.state.guilds.get(&guild_id) {
                for channel in &guild.channels {
                    if channel.is_text_like() {
                        out.push((
                            channel.id,
                            channel.display_name(self.state.me.as_ref()),
                            guild.name.clone(),
                        ));
                    }
                }
            }
        }
        for id in self.state.dm_channels() {
            out.push((id, self.state.channel_name(id), "Direct Message".into()));
        }
        let q = query.to_lowercase();
        if !q.is_empty() {
            out.retain(|(_, label, sub)| label.to_lowercase().contains(&q) || sub.to_lowercase().contains(&q));
        }
        out
    }

    /// Open the start-stage topic prompt for a stage channel.
    pub fn begin_stage(&mut self, channel_id: Snowflake) {
        self.stage_topic_prompt = Some((channel_id, TextInput::default()));
        self.dirty = true;
    }

    /// Open the topic prompt prefilled with the live topic (edit), or
    /// empty when starting a new stage.
    pub fn begin_stage_edit(&mut self, channel_id: Snowflake) {
        let topic = self
            .stage_instance
            .as_ref()
            .filter(|(ch, _, _)| *ch == channel_id)
            .map(|(_, _, topic)| topic.clone())
            .unwrap_or_default();
        self.stage_topic_prompt = Some((channel_id, TextInput::new(topic)));
        self.dirty = true;
    }

    /// Create the stage instance with the prompted topic, or edit the
    /// live instance's topic when one is active in this channel.
    pub fn save_stage_topic(&mut self) {
        let Some((channel_id, input)) = self.stage_topic_prompt.take() else { return };
        let topic = input.text.trim().to_string();
        if topic.is_empty() {
            self.toast_text("add a topic for the stage");
            return;
        }
        let live_instance = self
            .stage_instance
            .as_ref()
            .filter(|(ch, _, _)| *ch == channel_id)
            .map(|(_, id, _)| *id);
        match live_instance {
            Some(instance_id) => {
                self.request(
                    Pending::EditStage { channel_id },
                    RestRequest::EditStageInstance { channel_id, instance_id, topic },
                );
            }
            None => {
                self.request(
                    Pending::CreateStage { channel_id },
                    RestRequest::CreateStageInstance { channel_id, topic },
                );
            }
        }
    }

    /// End the active stage in the viewed stage channel.
    pub fn end_stage(&mut self) {
        let Some((channel_id, instance_id)) = self.stage_instance.as_ref().map(|(c, i, _)| (*c, *i)) else { return };
        self.stage_instance = None;
        self.dirty = true;
        self.request(
            Pending::EndStage { channel_id },
            RestRequest::EndStageInstance { channel_id, instance_id },
        );
    }

    /// Open the add-people picker for a group DM.
    pub fn open_group_add(&mut self, channel_id: Snowflake) {
        self.group_add = Some((channel_id, TextInput::default()));
        self.group_add_selected = 0;
        self.group_add_nav = false;
        self.dirty = true;
    }

    /// Friends who can still be added to the picker channel, as
    /// (user id, display name, @username), filtered by the query.
    pub fn group_add_candidates(&self, channel_id: Snowflake, query: &str) -> Vec<(Snowflake, String, String)> {
        let existing: Vec<Snowflake> = self
            .state
            .channel(channel_id)
            .map(|c| c.recipients.iter().map(|u| u.id).collect())
            .unwrap_or_default();
        let me = self.state.me.as_ref().map(|u| u.id);
        let q = query.to_lowercase();
        let mut out: Vec<(Snowflake, String, String)> = self
            .relationships
            .iter()
            .filter(|r| r.kind == 1)
            .map(|r| &r.user)
            .filter(|u| Some(u.id) != me && !existing.contains(&u.id))
            .filter(|u| q.is_empty() || u.display_name().to_ascii_lowercase().contains(&q) || u.username.to_ascii_lowercase().contains(&q))
            .map(|u| (u.id, u.display_name().to_string(), format!("@{}", u.username)))
            .collect();
        out.sort_by(|a, b| a.1.cmp(&b.1));
        out
    }

    pub fn group_add_move_selection(&mut self, dy: isize) {
        let Some((channel_id, input)) = &self.group_add else { return };
        let len = self.group_add_candidates(*channel_id, &input.text).len();
        if len == 0 {
            return;
        }
        self.group_add_nav = true;
        let cur = (self.group_add_selected as isize + dy).clamp(0, len as isize - 1);
        self.group_add_selected = cur as usize;
        self.dirty = true;
    }

    /// Candidate under the keyboard cursor, if navigation is active.
    pub fn group_add_chosen_id(&self) -> Option<Snowflake> {
        if !self.group_add_nav {
            return None;
        }
        let (channel_id, input) = self.group_add.as_ref()?;
        self.group_add_candidates(*channel_id, &input.text)
            .get(self.group_add_selected)
            .map(|(id, _, _)| *id)
    }

    /// Add a friend to the picker group DM (optimistic; rolled back
    /// if the request fails). The picker stays open for more adds.
    pub fn add_group_recipient(&mut self, user_id: Snowflake) {
        let Some((channel_id, _)) = self.group_add.clone() else { return };
        if let Some(channel) = self.state.channels.get_mut(&channel_id) {
            if !channel.recipients.iter().any(|u| u.id == user_id) {
                if let Some(user) = self.state.users.get(&user_id).cloned().or_else(|| {
                    self.relationships.iter().find(|r| r.user.id == user_id).map(|r| r.user.clone())
                }) {
                    channel.recipients.push(user);
                }
            }
        }
        self.dirty = true;
        self.request(
            Pending::AddGroupRecipient { channel_id, user_id },
            RestRequest::AddGroupRecipient { channel_id, user_id },
        );
    }

    /// Open the rename modal for a group DM.
    pub fn begin_rename_dm(&mut self, channel_id: Snowflake) {
        let current = self.state.channel(channel_id).and_then(|c| c.name.clone()).unwrap_or_default();
        self.rename_dm = Some((channel_id, TextInput::new(current)));
        self.dirty = true;
    }

    /// Open the rename modal for a server folder.
    pub fn begin_rename_folder(&mut self, index: usize) {
        let Some(folder) = self.config.server_folders.get(index) else { return };
        let current = folder.name.clone();
        self.folder_rename = Some((index, TextInput::new(current)));
        self.dirty = true;
    }

    /// Save the folder rename (local config only; empty clears the name).
    pub fn save_rename_folder(&mut self) {
        let Some((index, input)) = &self.folder_rename else { return };
        let index = *index;
        let name = input.text.trim().to_string();
        self.folder_rename = None;
        if let Some(folder) = self.config.server_folders.get_mut(index) {
            folder.name = name;
        }
        self.save_config();
        self.dirty = true;
    }

    /// Save the group DM rename (channel PATCH + optimistic rename).
    pub fn save_rename_dm(&mut self) {
        let Some((channel_id, input)) = &self.rename_dm else { return };
        let channel_id = *channel_id;
        let name = input.text.trim().to_string();
        if name.is_empty() {
            self.toast_text("group name cannot be empty");
            return;
        }
        self.request(
            Pending::Server,
            RestRequest::EditChannel {
                channel_id,
                name: Some(name.clone()),
                topic: None,
                rate_limit_per_user: None,
                permission_overwrites: None,
                parent_id: None,
                position: None,
                nsfw: None,
                user_limit: None,
            },
        );
        if let Some(channel) = self.state.channels.get_mut(&channel_id) {
            channel.name = Some(name);
        }
        self.rename_dm = None;
        self.dirty = true;
    }

    /// Persist the profile popout's note field for the viewed user.
    /// Save our own bio from the profile popout editor.
    pub fn save_own_bio(&mut self) {
        let Some(view) = &self.profile else { return };
        let bio = view.bio.text.clone();
        self.request(Pending::Profile { user_id: view.user_id }, RestRequest::EditOwnBio { bio: bio.clone() });
        if let Some(view) = &mut self.profile {
            view.bio_focus = false;
            if let Some(data) = &mut view.data {
                if let Some(profile) = &mut data.user_profile {
                    profile.bio = if bio.is_empty() { None } else { Some(bio.clone()) };
                }
            }
        }
        self.toast_text("profile updated");
        self.dirty = true;
    }

    /// Set our own avatar from image bytes (size-guarded, queued as one
    /// PATCH /users/@me; the returned user updates our cached avatar).
    pub fn set_own_avatar_from_bytes(&mut self, bytes: &[u8], filename: &str) {
        if bytes.len() > 8 * 1024 * 1024 {
            self.toast_text("avatar image is too large (max 8 MB)");
            return;
        }
        let Some(me_id) = self.state.me.as_ref().map(|me| me.id) else { return };
        let avatar = wcord_core::discord::rest::avatar_data_uri(bytes, filename);
        self.request(
            Pending::Profile { user_id: me_id },
            RestRequest::EditOwnAvatar { avatar },
        );
        self.toast_text("avatar updated");
        self.dirty = true;
    }

    /// File-picker flow behind the own-profile avatar button.
    pub fn pick_own_avatar(&mut self) {
        let mut dialog = rfd::FileDialog::new();
        if let Some(home) = std::env::var_os("HOME") {
            let pictures = std::path::PathBuf::from(home).join("Pictures");
            if pictures.is_dir() {
                dialog = dialog.set_directory(pictures);
            }
        }
        let Some(path) = dialog.pick_file() else { return };
        match std::fs::read(&path) {
            Ok(bytes) => {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("avatar.png").to_string();
                self.set_own_avatar_from_bytes(&bytes, &name);
            }
            Err(error) => self.toast_text(format!("could not read avatar file: {error}")),
        }
    }

    pub fn save_profile_note(&mut self) {
        let Some(view) = &self.profile else { return };
        let user_id = view.user_id;
        let note = view.note.text.clone();
        self.request(
            Pending::Profile { user_id },
            RestRequest::SetUserNote { user_id, note: note.clone() },
        );
        if let Some(rel) = self.relationships.iter_mut().find(|r| r.id == user_id) {
            rel.note = if note.trim().is_empty() { None } else { Some(note) };
        }
        if let Some(view) = &mut self.profile {
            view.note_focus = false;
        }
        self.dirty = true;
    }

    // ----------------------------------------------------------- add server

    /// Open the add-server dialog and load the directory.
    pub fn open_add_server(&mut self) {
        self.add_server = Some(AddServer::default());
        self.load_discovery();
        self.dirty = true;
    }

    pub fn close_add_server(&mut self) {
        self.add_server = None;
        self.dirty = true;
    }

    /// Resolve whatever invite link or code is in the input.
    pub fn resolve_invite(&mut self) {
        let Some(panel) = &mut self.add_server else { return };
        let code = invite_code(&panel.invite.text);
        if code.is_empty() {
            panel.error = Some("paste an invite link or code".into());
            self.dirty = true;
            return;
        }
        panel.loading = true;
        panel.error = None;
        panel.preview = None;
        self.request(Pending::ResolveInvite, RestRequest::ResolveInvite { code });
        self.dirty = true;
    }

    /// Accept the previewed invite.
    pub fn join_invite(&mut self) {
        let Some(panel) = &self.add_server else { return };
        let Some(preview) = &panel.preview else { return };
        let code = preview.code.clone();
        let label = preview
            .guild
            .as_ref()
            .map(|guild| guild.name.clone())
            .unwrap_or_else(|| code.clone());
        self.request(Pending::JoinServer { label }, RestRequest::JoinInvite { code });
        self.dirty = true;
    }

    /// Join a guild from the public directory.
    pub fn join_discoverable(&mut self, guild_id: Snowflake) {
        let label = self
            .add_server
            .as_ref()
            .and_then(|panel| panel.guilds.iter().find(|guild| guild.id == guild_id))
            .map(|guild| guild.name.clone())
            .unwrap_or_else(|| guild_id.to_string());
        self.request(Pending::JoinServer { label }, RestRequest::JoinGuild { guild_id });
        self.dirty = true;
    }

    /// Drop the cached layout of one message (after an edit, delete or
    /// reaction change).
    fn invalidate_plan(&mut self, channel_id: Snowflake, message_id: Snowflake) {
        self.plan_cache.borrow_mut().retain(|(channel, message, _, _), _| {
            !(*channel == channel_id && *message == message_id)
        });
    }

    /// Fetch the next page of members for a guild (1000 per request).
    pub fn load_members(&mut self, guild_id: Snowflake) {
        if self.members_loading.contains(&guild_id) || self.members_complete.contains(&guild_id) {
            return;
        }
        let after = *self.members_next.get(&guild_id).unwrap_or(&None);
        self.members_loading.insert(guild_id);
        self.request(
            Pending::GuildMembers { guild_id },
            RestRequest::FetchGuildMembers { guild_id, after, limit: 1000 },
        );
        self.dirty = true;
    }

    /// Fetch the first page of the server directory once.
    pub fn load_discovery(&mut self) {
        let Some(panel) = &mut self.add_server else { return };
        if panel.discover_loading || !panel.guilds.is_empty() {
            return;
        }
        panel.discover_loading = true;
        self.request(
            Pending::DiscoverGuilds,
            RestRequest::FetchDiscoverableGuilds { offset: 0, limit: 30 },
        );
        self.dirty = true;
    }

    // --------------------------------------------------------------- voice

    /// Sort the guild rail by the saved manual order.
    pub fn apply_guild_order(&mut self) {
        if self.config.guild_order.is_empty() {
            return;
        }
        let rank: HashMap<Snowflake, usize> = self
            .config
            .guild_order
            .iter()
            .enumerate()
            .map(|(index, id)| (*id, index))
            .collect();
        // Stable: guilds without a saved position keep their relative order.
        self.state
            .guild_order
            .sort_by_key(|id| rank.get(id).copied().unwrap_or(usize::MAX));
    }

    /// Index of the folder containing `guild_id`, if any.
    pub fn folder_index_of(&self, guild_id: Snowflake) -> Option<usize> {
        self.config
            .server_folders
            .iter()
            .position(|folder| folder.guild_ids.contains(&guild_id))
    }

    /// Stable identity of a folder for open-state persistence (first member).
    fn folder_key(&self, index: usize) -> String {
        self.config.server_folders[index]
            .guild_ids
            .first()
            .map(|id| id.to_string())
            .unwrap_or_default()
    }

    pub fn folder_is_open(&self, index: usize) -> bool {
        self.config.open_server_folders.contains(&self.folder_key(index))
    }

    /// Expand/collapse a folder (persisted in config).
    pub fn toggle_server_folder(&mut self, index: usize) {
        let key = self.folder_key(index);
        if let Some(pos) = self.config.open_server_folders.iter().position(|k| *k == key) {
            self.config.open_server_folders.remove(pos);
        } else {
            self.config.open_server_folders.push(key);
        }
        self.save_config();
        self.dirty = true;
    }

    /// Dissolve a folder: members become ungrouped, rail order preserved.
    pub fn dissolve_server_folder(&mut self, index: usize) {
        if index >= self.config.server_folders.len() {
            return;
        }
        let key = self.folder_key(index);
        self.config.open_server_folders.retain(|k| *k != key);
        self.config.server_folders.remove(index);
        self.save_config();
        self.dirty = true;
    }

    /// Drop folders that fell below two members, and de-duplicate membership.
    pub fn prune_server_folders(&mut self) {
        let mut seen = std::collections::HashSet::new();
        for folder in &mut self.config.server_folders {
            folder.guild_ids.retain(|id| seen.insert(*id));
        }
        self.config.server_folders.retain(|folder| folder.guild_ids.len() >= 2);
        let valid_keys: std::collections::HashSet<String> = self
            .config
            .server_folders
            .iter()
            .filter_map(|f| f.guild_ids.first().map(|id| id.to_string()))
            .collect();
        self.config.open_server_folders.retain(|k| valid_keys.contains(k));
    }

    /// Move `guild_id` into folder `index` (creating membership), out of any
    /// folder it was in before.
    pub fn move_guild_to_folder(&mut self, guild_id: Snowflake, index: usize) {
        if let Some(old) = self.folder_index_of(guild_id) {
            self.config.server_folders[old].guild_ids.retain(|id| *id != guild_id);
        }
        if !self.config.server_folders[index].guild_ids.contains(&guild_id) {
            self.config.server_folders[index].guild_ids.push(guild_id);
        }
        self.prune_server_folders();
    }

    /// DM/GC channels in display order: saved manual order first, then the
    /// rest by recency (the state's default).
    pub fn ordered_dms(&self) -> Vec<Snowflake> {
        let base = self.state.dm_channels();
        if self.config.dm_order.is_empty() {
            return base;
        }
        let rank: HashMap<Snowflake, usize> = self
            .config
            .dm_order
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, i))
            .collect();
        let mut ranked: Vec<Snowflake> = base.iter().copied().filter(|id| rank.contains_key(id)).collect();
        ranked.sort_by_key(|id| rank[id]);
        let unranked: Vec<Snowflake> = base.iter().copied().filter(|id| !rank.contains_key(id)).collect();
        ranked.extend(unranked);
        ranked
    }

    /// Guild sidebar rows with the manual channel order applied within
    /// each category segment, plus local category overrides from drags
    /// across categories. Thread rows stay attached to their parent
    /// channel's group and move with it.
    pub fn ordered_sidebar_rows(&self, guild_id: Snowflake) -> Vec<wcord_core::SidebarRow> {
        use wcord_core::SidebarRow;
        let rows = self.state.guild_sidebar(guild_id);
        if self.config.channel_order.is_empty()
            && self.config.channel_parents.is_empty()
            && self.config.category_order.is_empty()
        {
            return rows;
        }
        let rank: HashMap<Snowflake, usize> = self
            .config
            .channel_order
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, i))
            .collect();
        let overrides: HashMap<Snowflake, Snowflake> = self.config.channel_parents.iter().copied().collect();
        let is_thread = |id: Snowflake| self.state.channel(id).map(|c| c.is_thread()).unwrap_or(false);

        // Parse into category order + channel groups (thread rows attached).
        struct Group {
            head: Snowflake,
            orig_parent: Snowflake,
            rows: Vec<SidebarRow>,
        }
        let mut categories: Vec<(Snowflake, SidebarRow)> = Vec::new();
        let mut groups: Vec<Group> = Vec::new();
        let mut cur_parent: Snowflake = 0;
        for row in rows {
            match row {
                SidebarRow::Category { id, .. } => {
                    cur_parent = id;
                    categories.push((id, row));
                }
                SidebarRow::Channel { id } => {
                    if is_thread(id) {
                        match groups.last_mut() {
                            Some(group) => group.rows.push(row),
                            None => groups.push(Group { head: id, orig_parent: cur_parent, rows: vec![row] }),
                        }
                    } else {
                        groups.push(Group { head: id, orig_parent: cur_parent, rows: vec![row] });
                    }
                }
            }
        }
        let known: std::collections::HashSet<Snowflake> = categories.iter().map(|(id, _)| *id).collect();
        let effective_parent = |group: &Group| -> Snowflake {
            let parent = overrides.get(&group.head).copied().unwrap_or(group.orig_parent);
            if parent == 0 || known.contains(&parent) {
                parent
            } else {
                0 // stale override (category deleted): fall back to orphans
            }
        };
        let mut out: Vec<SidebarRow> = Vec::new();
        let mut emit_bucket = |parent: Snowflake, out: &mut Vec<SidebarRow>| {
            let mut bucket: Vec<&Group> = groups.iter().filter(|g| effective_parent(g) == parent).collect();
            bucket.sort_by_key(|g| rank.get(&g.head).copied().unwrap_or(usize::MAX));
            for group in bucket {
                out.extend(group.rows.iter().cloned());
            }
        };
        emit_bucket(0, &mut out);
        let cat_rank: HashMap<Snowflake, usize> = self
            .config
            .category_order
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, i))
            .collect();
        let mut sorted_categories = categories;
        sorted_categories.sort_by_key(|(id, _)| cat_rank.get(id).copied().unwrap_or(usize::MAX));
        for (cat_id, cat_row) in &sorted_categories {
            out.push(cat_row.clone());
            emit_bucket(*cat_id, &mut out);
        }
        out
    }

    /// Whether our member in this guild holds MANAGE_CHANNELS (or
    /// ADMINISTRATOR, or owns the guild) — the gate for server-side
    /// channel moves. Without it drags stay display-only, like Discord's
    /// local ordering for members who cannot manage channels.
    pub fn can_manage_channels(&self, guild_id: Snowflake) -> bool {
        let Some(me) = self.state.me.as_ref().map(|me| me.id) else { return false };
        let Some(guild) = self.state.guilds.get(&guild_id) else { return false };
        if guild.owner_id == Some(me) {
            return true;
        }
        let Some(member) = guild
            .members
            .iter()
            .find(|member| member.user.as_ref().map(|u| u.id) == Some(me))
        else {
            return false;
        };
        // ADMINISTRATOR (1<<3) or MANAGE_CHANNELS (1<<4); the @everyone
        // role (id == guild id) is implicit on every member.
        guild.roles.iter().any(|role| {
            (role.id == guild_id || member.roles.contains(&role.id))
                && role.permissions & 0x18 != 0
        })
    }

    /// Whether our member may moderate a stage (MANAGE_CHANNELS or
    /// MUTE_MEMBERS, ADMINISTRATOR, or guild owner): inviting speakers
    /// and muting them go through this gate.
    pub fn can_moderate_stage(&self, guild_id: Snowflake) -> bool {
        let Some(me) = self.state.me.as_ref().map(|me| me.id) else { return false };
        let Some(guild) = self.state.guilds.get(&guild_id) else { return false };
        if guild.owner_id == Some(me) {
            return true;
        }
        let Some(member) = guild
            .members
            .iter()
            .find(|member| member.user.as_ref().map(|u| u.id) == Some(me))
        else {
            return false;
        };
        // ADMINISTRATOR (1<<3) | MANAGE_CHANNELS (1<<4) | MUTE_MEMBERS (1<<22).
        guild.roles.iter().any(|role| {
            (role.id == guild_id || member.roles.contains(&role.id))
                && role.permissions & 0x400018 != 0
        })
    }

    /// Our cached voice state for a user in a guild, if any.
    pub fn voice_state_of(&self, guild_id: Snowflake, user_id: Snowflake) -> Option<&wcord_core::discord::model::VoiceState> {
        self.state
            .guilds
            .get(&guild_id)
            .and_then(|guild| guild.voice_states.iter().find(|v| v.user_id == user_id))
    }

    /// Invite an audience member to speak: fetch the active stage
    /// instance first (the invite needs its id), chained in the
    /// StageInstance outcome handler.
    pub fn invite_speaker(&mut self, user_id: Snowflake) {
        let Some(guild_id) = self.active_guild else { return };
        let Some(channel_id) = self.voice_state_of(guild_id, user_id).and_then(|v| v.channel_id) else { return };
        self.request(
            Pending::InviteSpeaker { channel_id, user_id },
            RestRequest::FetchStageInstance { channel_id },
        );
    }

    /// Server-mute/unmute a stage speaker (optimistic, rolled back
    /// on request failure).
    pub fn mute_speaker(&mut self, user_id: Snowflake) {
        let Some(guild_id) = self.active_guild else { return };
        let Some((channel_id, prev_mute)) = self
            .voice_state_of(guild_id, user_id)
            .and_then(|v| v.channel_id.map(|c| (c, v.mute)))
        else {
            return;
        };
        if let Some(guild) = self.state.guilds.get_mut(&guild_id) {
            for state in guild.voice_states.iter_mut().filter(|s| s.user_id == user_id) {
                state.mute = !prev_mute;
            }
        }
        self.dirty = true;
        self.request(
            Pending::StageMute { guild_id, channel_id, user_id, prev_mute },
            RestRequest::SetVoiceMemberMute { channel_id, user_id, mute: !prev_mute },
        );
    }

    /// Whether our member's guild roles grant any of `mask`
    /// (owner and ADMINISTRATOR always pass; @everyone implicit).
    pub fn guild_perm_check(&self, guild_id: Snowflake, mask: u64) -> bool {
        let Some(me) = self.state.me.as_ref().map(|me| me.id) else { return false };
        let Some(guild) = self.state.guilds.get(&guild_id) else { return false };
        if guild.owner_id == Some(me) {
            return true;
        }
        let Some(member) = guild
            .members
            .iter()
            .find(|member| member.user.as_ref().map(|u| u.id) == Some(me))
        else {
            return false;
        };
        guild.roles.iter().any(|role| {
            (role.id == guild_id || member.roles.contains(&role.id))
                && role.permissions & mask != 0
        })
    }

    /// Server-mute a voice member (optimistic, rolled back on
    /// failure). Deafening also mutes, like the official client.
    pub fn set_server_voice(&mut self, user_id: Snowflake, mute: Option<bool>, deaf: Option<bool>) {
        let Some(guild_id) = self.active_guild else { return };
        let Some((prev_mute, prev_deaf)) = self
            .voice_state_of(guild_id, user_id)
            .map(|v| (v.mute, v.deaf))
        else {
            return;
        };
        let new_mute = match (mute, deaf) {
            (_, Some(true)) => Some(true),
            (m, _) => m.or(Some(prev_mute)),
        };
        if let Some(guild) = self.state.guilds.get_mut(&guild_id) {
            for state in guild.voice_states.iter_mut().filter(|s| s.user_id == user_id) {
                if let Some(m) = new_mute {
                    state.mute = m;
                }
                if let Some(d) = deaf {
                    state.deaf = d;
                }
            }
        }
        self.dirty = true;
        self.request(
            Pending::ServerVoiceMod { guild_id, user_id, prev_mute, prev_deaf },
            RestRequest::SetGuildMemberVoice { guild_id, user_id, mute: new_mute, deaf },
        );
    }

    /// Whether our member holds MANAGE_THREADS (or ADMINISTRATOR, or
    /// owns the guild) — the gate for applying moderated forum tags.
    pub fn can_manage_threads(&self, guild_id: Snowflake) -> bool {
        let Some(me) = self.state.me.as_ref().map(|me| me.id) else { return false };
        let Some(guild) = self.state.guilds.get(&guild_id) else { return false };
        if guild.owner_id == Some(me) {
            return true;
        }
        let Some(member) = guild
            .members
            .iter()
            .find(|member| member.user.as_ref().map(|u| u.id) == Some(me))
        else {
            return false;
        };
        // ADMINISTRATOR (1<<3) or MANAGE_THREADS (1<<11); @everyone implicit.
        guild.roles.iter().any(|role| {
            (role.id == guild_id || member.roles.contains(&role.id))
                && role.permissions & 0x808 != 0
        })
    }

    /// Whether our member holds MOVE_MEMBERS (or ADMINISTRATOR, or
    /// owns the guild) — the gate for moving users between voice
    /// channels.
    pub fn can_move_members(&self, guild_id: Snowflake) -> bool {
        let Some(me) = self.state.me.as_ref().map(|me| me.id) else { return false };
        let Some(guild) = self.state.guilds.get(&guild_id) else { return false };
        if guild.owner_id == Some(me) {
            return true;
        }
        let Some(member) = guild
            .members
            .iter()
            .find(|member| member.user.as_ref().map(|u| u.id) == Some(me))
        else {
            return false;
        };
        // ADMINISTRATOR (1<<3) or MOVE_MEMBERS (1<<24); @everyone implicit.
        guild.roles.iter().any(|role| {
            (role.id == guild_id || member.roles.contains(&role.id))
                && role.permissions & 0x1000008 != 0
        })
    }

    /// Forum tags the user may pick for a post in this channel:
    /// unavailable (archived) tags are hidden, moderated ones too
    /// unless the member may manage threads.
    pub fn forum_visible_tags(&self, channel_id: Snowflake) -> Vec<wcord_core::discord::model::ForumTag> {
        let Some(channel) = self.state.channel(channel_id).cloned() else { return Vec::new() };
        let can_moderate = channel
            .guild_id
            .map(|guild_id| self.can_manage_threads(guild_id))
            .unwrap_or(false);
        channel
            .available_tags
            .into_iter()
            .filter(|tag| tag.available != Some(false) && (can_moderate || !tag.moderated))
            .collect()
    }

    /// Toggle one tag in the forum post being composed.
    pub fn toggle_forum_tag(&mut self, tag_id: Snowflake) {
        if let Some(position) = self.forum_tags.iter().position(|t| *t == tag_id) {
            self.forum_tags.remove(position);
        } else {
            self.forum_tags.push(tag_id);
        }
        self.dirty = true;
    }

    /// Finish a channel drag: reorder within the guild's channel list and
    /// persist the merged global manual order.
    pub fn finish_channel_drag(&mut self, position: Vec2) {
        let Some((channel_id, _)) = self.drag_channel.take() else { return };
        let was_dragging = self.dragging_channel;
        self.dragging_channel = false;
        if !was_dragging {
            return;
        }
        let Some(guild_id) = self.active_guild else { return };
        let is_thread = |id: Snowflake| self.state.channel(id).map(|c| c.is_thread()).unwrap_or(false);
        let target = self
            .hit
            .channel_rows
            .iter()
            .find(|(id, rect)| rect.contains(position) && !is_thread(*id))
            .map(|(id, _)| *id)
            .or_else(|| {
                self.hit
                    .channel_rows
                    .iter()
                    .filter(|(id, _)| !is_thread(*id))
                    .min_by_key(|(_, rect)| ((rect.y + rect.h / 2.0) - position.y).abs() as i64)
                    .map(|(id, _)| *id)
            });
        let Some(target) = target.filter(|t| *t != channel_id) else { return };
        // Cross-category move: remember the target segment's category as a
        // local override, and (when we may manage channels) also move the
        // channel on the server so every client agrees.
        let mut server_move: Option<(Option<Snowflake>, Option<i32>)> = None;
        let mut drag_parent_before: Option<Snowflake> = None;
        {
            let rows = self.ordered_sidebar_rows(guild_id);
            let mut target_parent: Snowflake = 0;
            for row in &rows {
                match row {
                    wcord_core::SidebarRow::Category { id, .. } => target_parent = *id,
                    wcord_core::SidebarRow::Channel { id } if *id == target => break,
                    _ => {}
                }
            }
            let server_parent = self
                .state
                .channel(channel_id)
                .and_then(|c| c.parent_id)
                .unwrap_or(0);
            drag_parent_before = Some(server_parent);
            if target_parent != server_parent {
                // Channels currently displayed under the target category,
                // and a server position that lands before the drop target
                // (midpoint to the previous channel when there is room).
                let mut segment: Vec<Snowflake> = Vec::new();
                let mut cur: Snowflake = 0;
                for row in &rows {
                    match row {
                        wcord_core::SidebarRow::Category { id, .. } => cur = *id,
                        wcord_core::SidebarRow::Channel { id } => {
                            if cur == target_parent && !is_thread(*id) {
                                segment.push(*id);
                            }
                        }
                    }
                }
                let server_pos = |id: Snowflake| {
                    self.state.channel(id).and_then(|c| c.position).unwrap_or(0)
                };
                let new_position = segment.iter().position(|id| *id == target).map(|index| {
                    if index == 0 {
                        server_pos(target)
                    } else {
                        let prev = server_pos(segment[index - 1]);
                        let goal = server_pos(target);
                        if goal - prev >= 2 {
                            prev + (goal - prev) / 2
                        } else {
                            goal
                        }
                    }
                });
                self.config.channel_parents.retain(|(child, _)| *child != channel_id);
                self.config.channel_parents.push((channel_id, target_parent));
                if self.can_manage_channels(guild_id) {
                    // Sent after the local reorder below (the is_thread
                    // closure borrows state until then).
                    server_move = Some((
                        if target_parent == 0 { None } else { Some(target_parent) },
                        new_position,
                    ));
                }
            } else {
                self.config.channel_parents.retain(|(child, _)| *child != channel_id);
            }
        }
        // Current displayed non-thread channels of this guild, flattened.
        let mut flat: Vec<Snowflake> = self
            .ordered_sidebar_rows(guild_id)
            .iter()
            .filter_map(|row| match row {
                wcord_core::SidebarRow::Channel { id } if !is_thread(*id) => Some(*id),
                _ => None,
            })
            .collect();
        if !flat.contains(&channel_id) || !flat.contains(&target) {
            return;
        }
        reorder_guilds(&mut flat, channel_id, target);
        // Merge into the global manual order at the guild's existing slot.
        let first_pos = self.config.channel_order.iter().position(|id| flat.contains(id));
        self.config.channel_order.retain(|id| !flat.contains(id));
        let at = first_pos.unwrap_or(self.config.channel_order.len()).min(self.config.channel_order.len());
        for (i, id) in flat.iter().enumerate() {
            self.config.channel_order.insert(at + i, *id);
        }
        self.save_config();
        if let Some((new_parent, new_position)) = server_move {
            self.request(
                Pending::Server,
                RestRequest::EditChannel {
                    channel_id,
                    name: None,
                    topic: None,
                    rate_limit_per_user: None,
                    permission_overwrites: None,
                    parent_id: Some(new_parent),
                    position: new_position,
                    nsfw: None,
                    user_limit: None,
                },
            );
            log::debug!(
                "channel {channel_id} moved to parent {new_parent:?} at position {new_position:?} (server sync)"
            );
            if let Some(channel) = self.state.channels.get_mut(&channel_id) {
                channel.parent_id = new_parent;
                if let Some(pos) = new_position {
                    channel.position = Some(pos);
                }
            }
        } else if let Some(parent_before) = drag_parent_before {
            // Within-category drag: sync just the dragged channel's
            // position between its new neighbours, when permitted.
            if self.can_manage_channels(guild_id) {
                let rows = self.ordered_sidebar_rows(guild_id);
                let mut segment: Vec<Snowflake> = Vec::new();
                let mut cur: Snowflake = 0;
                for row in &rows {
                    match row {
                        wcord_core::SidebarRow::Category { id, .. } => cur = *id,
                        wcord_core::SidebarRow::Channel { id } if cur == parent_before => {
                            if self
                                .state
                                .channel(*id)
                                .map(|c| !c.is_thread())
                                .unwrap_or(true)
                            {
                                segment.push(*id);
                            }
                        }
                        _ => {}
                    }
                }
                let pos_of = |id: Snowflake| self.state.channel(id).and_then(|c| c.position);
                if let Some(index) = segment.iter().position(|id| *id == channel_id) {
                    let prev = index.checked_sub(1).and_then(|i| pos_of(segment[i]));
                    let next = segment.get(index + 1).and_then(|id| pos_of(*id));
                    if let Some(new_position) = position_between(prev, next) {
                        if Some(new_position) != pos_of(channel_id) {
                            self.request(
                                Pending::Server,
                                RestRequest::EditChannel {
                                    channel_id,
                                    name: None,
                                    topic: None,
                                    rate_limit_per_user: None,
                                    permission_overwrites: None,
                                    parent_id: None,
                                    position: Some(new_position),
                                    nsfw: None,
                                    user_limit: None,
                                },
                            );
                            log::debug!(
                                "channel {channel_id} repositioned to {new_position} within category {parent_before} (server sync)"
                            );
                            if let Some(channel) = self.state.channels.get_mut(&channel_id) {
                                channel.position = Some(new_position);
                            }
                        }
                    }
                }
            }
        }
        self.dirty = true;
    }

    /// Finish a category drag: a plain click (no drag movement) toggles
    /// the category; an actual drag reorders categories and persists.
    pub fn finish_category_drag(&mut self, position: Vec2) {
        let Some((category_id, _)) = self.drag_category.take() else { return };
        let was_dragging = self.dragging_category;
        self.dragging_category = false;
        if !was_dragging {
            self.toggle_category(category_id);
            return;
        }
        let Some(guild_id) = self.active_guild else { return };
        let target = self
            .hit
            .category_rows
            .iter()
            .find(|(_, rect)| rect.contains(position))
            .map(|(id, _)| *id)
            .or_else(|| {
                self.hit
                    .category_rows
                    .iter()
                    .min_by_key(|(_, rect)| ((rect.y + rect.h / 2.0) - position.y).abs() as i64)
                    .map(|(id, _)| *id)
            });
        let Some(target) = target.filter(|t| *t != category_id) else { return };
        let mut flat: Vec<Snowflake> = self
            .ordered_sidebar_rows(guild_id)
            .iter()
            .filter_map(|row| match row {
                wcord_core::SidebarRow::Category { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        if !flat.contains(&category_id) || !flat.contains(&target) {
            return;
        }
        reorder_guilds(&mut flat, category_id, target);
        let first_pos = self.config.category_order.iter().position(|id| flat.contains(id));
        self.config.category_order.retain(|id| !flat.contains(id));
        let at = first_pos.unwrap_or(self.config.category_order.len()).min(self.config.category_order.len());
        for (i, id) in flat.iter().enumerate() {
            self.config.category_order.insert(at + i, *id);
        }
        self.save_config();
        // Sync just the dragged category's position between its new
        // neighbours, when permitted (same policy as channel drags).
        if self.can_manage_channels(guild_id) {
            if let Some(index) = flat.iter().position(|id| *id == category_id) {
                let pos_of = |id: Snowflake| self.state.channel(id).and_then(|c| c.position);
                let prev = index.checked_sub(1).and_then(|i| pos_of(flat[i]));
                let next = flat.get(index + 1).and_then(|id| pos_of(*id));
                if let Some(new_position) = position_between(prev, next) {
                    if Some(new_position) != pos_of(category_id) {
                        self.request(
                            Pending::Server,
                            RestRequest::EditChannel {
                                channel_id: category_id,
                                name: None,
                                topic: None,
                                rate_limit_per_user: None,
                                permission_overwrites: None,
                                parent_id: None,
                                position: Some(new_position),
                                nsfw: None,
                                user_limit: None,
                            },
                        );
                        log::debug!(
                            "category {category_id} repositioned to {new_position} (server sync)"
                        );
                        if let Some(channel) = self.state.channels.get_mut(&category_id) {
                            channel.position = Some(new_position);
                        }
                    }
                }
            }
        }
        self.dirty = true;
    }

    /// Finish a folder drag: a plain click toggles the folder; a drag
    /// moves all its members together to the target rail slot.
    pub fn finish_folder_drag(&mut self, position: Vec2) {
        let Some((index, _)) = self.drag_folder.take() else { return };
        let was_dragging = self.dragging_folder;
        self.dragging_folder = false;
        if !was_dragging {
            self.toggle_server_folder(index);
            return;
        }
        let Some(folder) = self.config.server_folders.get(index).cloned() else { return };
        // Nearest other rail entry (guild icon or folder icon) by center Y.
        let mut best: Option<(f32, Snowflake)> = None;
        for (id, rect) in &self.hit.guild_buttons {
            if let Some(id) = id {
                if !folder.guild_ids.contains(id) {
                    let d = (rect.y + rect.h / 2.0 - position.y).abs();
                    if best.as_ref().map(|(bd, _)| d < *bd).unwrap_or(true) {
                        best = Some((d, *id));
                    }
                }
            }
        }
        for (fidx, rect) in &self.hit.folder_buttons {
            if *fidx != index {
                if let Some(first) = self.config.server_folders[*fidx].guild_ids.first() {
                    let d = (rect.y + rect.h / 2.0 - position.y).abs();
                    if best.as_ref().map(|(bd, _)| d < *bd).unwrap_or(true) {
                        best = Some((d, *first));
                    }
                }
            }
        }
        let Some((_, target)) = best else { return };
        let members = &folder.guild_ids;
        self.state.guild_order.retain(|id| !members.contains(id));
        let at = self
            .state
            .guild_order
            .iter()
            .position(|id| *id == target)
            .unwrap_or(self.state.guild_order.len());
        for (i, id) in members.iter().enumerate() {
            self.state.guild_order.insert(at + i, *id);
        }
        self.config.guild_order = self.state.guild_order.clone();
        self.save_config();
        self.dirty = true;
    }

    /// Finish a DM drag: reorder the DM list and persist the full order.
    pub fn finish_dm_drag(&mut self, position: Vec2) {
        let Some((dm_id, _)) = self.drag_dm.take() else { return };
        let was_dragging = self.dragging_dm;
        self.dragging_dm = false;
        if !was_dragging {
            return;
        }
        let target = self
            .hit
            .dm_rows
            .iter()
            .find(|(_, rect)| rect.contains(position))
            .map(|(id, _)| *id)
            .or_else(|| {
                // Nearest row by vertical center when dropped between rows.
                self.hit
                    .dm_rows
                    .iter()
                    .min_by_key(|(_, rect)| ((rect.y + rect.h / 2.0) - position.y).abs() as i64)
                    .map(|(id, _)| *id)
            });
        let Some(target) = target else { return };
        if target == dm_id {
            return;
        }
        let mut order = self.ordered_dms();
        reorder_guilds(&mut order, dm_id, target);
        self.config.dm_order = order;
        self.save_config();
        self.dirty = true;
    }

    /// Finish a guild drag, Discord-style: dropping ON an icon (or folder)
    /// groups it into a folder; dropping between icons reorders (nearest
    /// slot); dropping outside the rail cancels.
    pub fn finish_guild_drag(&mut self, position: Vec2) {
        let Some((guild_id, _)) = self.drag_guild.take() else { return };
        let was_dragging = self.dragging_guild;
        self.dragging_guild = false;
        if !was_dragging {
            return;
        }
        // Onto a folder icon: join it.
        if let Some((fidx, _)) = self.hit.folder_buttons.iter().find(|(_, rect)| rect.contains(position)).cloned() {
            self.move_guild_to_folder(guild_id, fidx);
            self.save_config();
            self.dirty = true;
            return;
        }
        let target = self
            .hit
            .guild_buttons
            .iter()
            .find(|(id, rect)| id.is_some() && rect.contains(position))
            .and_then(|(id, _)| *id);
        if let Some(target) = target.filter(|t| *t != guild_id) {
            // Onto another guild's icon: folder semantics.
            let dragged_folder = self.folder_index_of(guild_id);
            let target_folder = self.folder_index_of(target);
            match (dragged_folder, target_folder) {
                (Some(df), Some(tf)) if df == tf => {
                    // Reorder within the folder.
                    let members = &mut self.config.server_folders[df].guild_ids;
                    reorder_guilds(members, guild_id, target);
                }
                (_, Some(tf)) => self.move_guild_to_folder(guild_id, tf),
                (Some(_), None) => {
                    // Leave the old folder, start a new one with the target.
                    if let Some(old) = self.folder_index_of(guild_id) {
                        self.config.server_folders[old].guild_ids.retain(|id| *id != guild_id);
                    }
                    self.config.server_folders.push(wcord_core::config::ServerFolder {
                        name: String::new(),
                        guild_ids: vec![target, guild_id],
                    });
                }
                (None, None) => {
                    self.config.server_folders.push(wcord_core::config::ServerFolder {
                        name: String::new(),
                        guild_ids: vec![target, guild_id],
                    });
                }
            }
            self.prune_server_folders();
            self.save_config();
            self.dirty = true;
            return;
        }
        // Between icons (inside the rail): reorder to the nearest slot and
        // leave any folder.
        if self.hit.rail_rect.w > 0.0 && self.hit.rail_rect.contains(position) {
            let nearest = self
                .hit
                .guild_buttons
                .iter()
                .filter_map(|(id, rect)| id.map(|g| (g, rect.y + rect.h / 2.0)))
                .min_by_key(|(_, cy)| (cy - position.y).abs() as i64)
                .map(|(g, _)| g);
            if let Some(nearest) = nearest.filter(|n| *n != guild_id) {
                if let Some(old) = self.folder_index_of(guild_id) {
                    self.config.server_folders[old].guild_ids.retain(|id| *id != guild_id);
                    self.prune_server_folders();
                }
                reorder_guilds(&mut self.state.guild_order, guild_id, nearest);
                self.config.guild_order = self.state.guild_order.clone();
                self.save_config();
                self.dirty = true;
            }
        }
    }

    /// Caller of an unanswered incoming call.
    pub fn incoming_caller(&self) -> Option<User> {
        let call = self.call.as_ref()?;
        if self.call_dismissed || self.voice_channel == Some(call.channel_id) {
            return None;
        }
        let me = self.state.me.as_ref()?;
        if call
            .voice_states
            .iter()
            .any(|voice| voice.user.as_ref().map(|user| user.id) == Some(me.id))
        {
            return None;
        }
        call.voice_states
            .iter()
            .find_map(|voice| voice.user.clone().filter(|user| user.id != me.id))
    }

    /// Accept the ringing call by joining its DM voice channel.
    pub fn accept_call(&mut self) {
        let Some(channel_id) = self.call.as_ref().map(|call| call.channel_id) else { return };
        self.call_dismissed = false;
        self.join_voice(channel_id);
        self.sync_ringtone();
    }

    /// Dismiss a ringing call locally (there is no server-side decline API).
    pub fn decline_call(&mut self) {
        self.call_dismissed = true;
        self.sync_ringtone();
        self.dirty = true;
    }

    /// Start a call in a DM channel.
    pub fn start_dm_call(&mut self, channel_id: Snowflake) {
        self.call_dismissed = false;
        self.join_voice(channel_id);
    }

    /// Leave the call and forget it.
    pub fn hang_up_call(&mut self) {
        self.leave_voice();
        self.call = None;
        self.call_dismissed = false;
        self.dirty = true;
    }

    /// Join a voice channel, or leave it if we are already connected there.
    pub fn join_voice(&mut self, channel_id: Snowflake) {
        if self.voice_channel == Some(channel_id) {
            if self.voice_connected {
                self.leave_voice();
            } else if let Some(channel) = self.state.channel(channel_id) {
                // Still connecting: a repeat click retries instead of
                // silently cancelling the join.
                let guild_id = channel.guild_id;
                self.voice_session_id = None;
                self.voice_server = None;
                self.voice_started = false;
                self.network.voice_state(guild_id, Some(channel_id), self.self_mute, self.self_deaf, None);
                self.status_line = "joining voice...".into();
                self.dirty = true;
            }
            return;
        }
        let Some(channel) = self.state.channel(channel_id) else { return };
        // DM calls have no guild; the same voice gateway serves both.
        let guild_id = channel.guild_id;
        if self.voice_channel.is_some() {
            self.leave_voice();
        }
        self.voice_channel = Some(channel_id);
        self.voice_guild = guild_id;
        self.voice_session_id = None;
        self.voice_server = None;
        self.voice_started = false;
        self.network.voice_state(guild_id, Some(channel_id), self.self_mute, self.self_deaf, None);
        self.apply_voice_mode();
        log::debug!("join_voice: requested channel {channel_id} (guild {guild_id:?})");
        self.status_line = "joining voice...".into();
        self.dirty = true;
    }

    /// Toggle our stage request-to-speak in the joined channel.
    pub fn toggle_request_speak(&mut self) {
        if !self.voice_connected {
            return;
        }
        self.requesting_speak = !self.requesting_speak;
        let request = if self.requesting_speak {
            Some(Some(wcord_core::discord::gateway::iso8601_now()))
        } else {
            Some(None)
        };
        self.network.voice_state(
            self.voice_guild,
            self.voice_channel,
            self.self_mute,
            self.self_deaf,
            request,
        );
        self.dirty = true;
    }

    /// Create an invite for the guild's first text-like channel and
    /// copy the link to the clipboard when it arrives.
    pub fn invite_people(&mut self, guild_id: Snowflake) {
        use wcord_core::discord::model::{CHANNEL_ANNOUNCEMENT, CHANNEL_FORUM, CHANNEL_TEXT};
        let target = self
            .state
            .guild_channels(guild_id)
            .into_iter()
            .find(|channel_id| {
                self.state
                    .channel(*channel_id)
                    .map(|c| matches!(c.kind, CHANNEL_TEXT | CHANNEL_ANNOUNCEMENT | CHANNEL_FORUM))
                    .unwrap_or(false)
            });
        let Some(channel_id) = target else {
            self.toast_text("no text channel to invite to");
            return;
        };
        self.request(Pending::InvitePeopleCopy, RestRequest::CreateInvite { channel_id });
    }

    /// Leave a guild (or delete it when we own it), applied locally
    /// right away; the gateway echo confirms.
    pub fn leave_guild(&mut self, guild_id: Snowflake) {
        let Some(guild) = self.state.guilds.get(&guild_id) else { return };
        let name = guild.name.clone();
        let is_owner = guild.owner_id.is_some() && self.state.me.as_ref().map(|me| me.id) == guild.owner_id;
        if is_owner {
            self.request(Pending::Server, RestRequest::DeleteGuild { guild_id });
            self.toast_text(format!("deleting {name}"));
        } else {
            self.request(Pending::Server, RestRequest::LeaveGuild { guild_id });
            self.toast_text(format!("leaving {name}"));
        }
        if self.voice_guild == Some(guild_id) {
            self.leave_voice();
        }
        if self.active_guild == Some(guild_id) {
            self.active_guild = None;
            self.active_channel = None;
        }
        self.state
            .apply(&wcord_core::discord::gateway::GatewayEvent::GuildDelete { id: guild_id, unavailable: false });
        self.config.last_guild = None;
        self.save_config();
        self.dirty = true;
    }

    pub fn leave_voice(&mut self) {
        let was_call = self
            .voice_channel
            .map(|id| self.state.channel(id).map(|channel| channel.is_dm()).unwrap_or(false))
            .unwrap_or(false);
        if self.voice_channel.is_some() {
            self.network.voice_state(self.voice_guild, None, self.self_mute, self.self_deaf, None);
        }
        if was_call {
            self.call = None;
            self.call_dismissed = false;
        }
        self.voice_channel = None;
        self.voice_guild = None;
        self.voice_session_id = None;
        self.requesting_speak = false;
        self.voice_server = None;
        self.voice_started = false;
        self.voice_connected = false;
        self.soundboard_picker = None;
        self.network.voice_disconnect();
        self.sync_ringtone();
        self.dirty = true;
    }

    /// Users connected to a voice channel as
    /// (user id, display name, initials, self mute, self deaf).
    /// Whether a user is speaking right now (the ring in the UI).
    pub fn is_speaking(&self, user_id: Snowflake) -> bool {
        self.speaking
            .get(&user_id)
            .map(|at| at.elapsed() < Duration::from_secs(2))
            .unwrap_or(false)
    }

    /// Whether a user is currently broadcasting a stream (go-live or
    /// screenshare) anywhere we know about.
    pub fn is_streaming(&self, user_id: Snowflake) -> bool {
        self.streams.values().any(|stream| stream.owner_id() == Some(user_id))
    }

    pub fn voice_participants(&self, channel_id: Snowflake) -> Vec<(Snowflake, String, String, bool, bool)> {
        let mut out: Vec<(Snowflake, String, String, bool, bool)> = Vec::new();
        let mut add = |user_id: Snowflake, mute: bool, deaf: bool| {
            if out.iter().any(|(id, ..)| *id == user_id) {
                return;
            }
            let user = self.state.user(user_id);
            let name = user.map(|u| u.display_name().to_string()).unwrap_or_else(|| user_id.to_string());
            let initials = user.map(|u| u.initials()).unwrap_or_else(|| "?".into());
            out.push((user_id, name, initials, mute, deaf));
        };
        if let Some(guild_id) = self.state.channel(channel_id).and_then(|channel| channel.guild_id) {
            if let Some(guild) = self.state.guilds.get(&guild_id) {
                for voice in &guild.voice_states {
                    if voice.channel_id == Some(channel_id) {
                        add(voice.user_id, voice.self_mute || voice.mute, voice.self_deaf || voice.deaf);
                    }
                }
            }
        } else if let Some(call) = &self.call {
            if call.channel_id == channel_id {
                for voice in &call.voice_states {
                    if let Some(user) = &voice.user {
                        add(user.id, voice.self_mute, voice.self_deaf);
                    }
                }
            }
        }
        if self.voice_channel == Some(channel_id) {
            if let Some(me) = &self.state.me {
                add(me.id, self.self_mute, self.self_deaf);
            }
        }
        out
    }

    /// Debug aid: join the `WCORD_AUTOJOIN_VOICE` channel once it is known.
    fn maybe_autojoin_voice(&mut self) {
        if let Some(channel) = self.autojoin_voice {
            log::debug!("autojoin: {} known: {}", channel, self.state.channel(channel).is_some());
            if self.state.channel(channel).is_some() && self.voice_channel.is_none() {
                self.autojoin_voice = None;
                self.join_voice(channel);
            }
        }
    }

    pub fn toggle_mute(&mut self) {
        self.self_mute = !self.self_mute;
        if self.self_mute {
            self.self_deaf = false;
        }
        self.sync_voice_flags();
    }

    /// Start or stop sharing the screen over the current voice connection.
    /// Starting opens the source chooser.
    pub fn toggle_screen_share(&mut self) {
        if self.screen_sharing {
            self.screen_sharing = false;
            self.clear_local_preview();
            self.network.stop_screen_share();
            self.status_line = "screen share stopped".into();
        } else if self.screen_picker.is_some() {
            self.screen_picker = None;
        } else {
            self.screen_picker = Some(crate::screen_pick::list_sources());
        }
        self.dirty = true;
    }

    /// Drop the local preview tile (our own published video).
    fn clear_local_preview(&mut self) {
        if let Some(me) = &self.state.me {
            let id = me.id;
            self.voice_video.remove(&id);
        }
    }

    /// Publish or stop the local camera. Starting it replaces any
    /// screen share (one video publish slot in our voice worker).
    pub fn toggle_camera(&mut self) {
        if self.camera_on {
            self.camera_on = false;
            self.clear_local_preview();
            self.network.stop_screen_share();
            self.status_line = "camera off".into();
        } else {
            if self.cameras.is_empty() {
                self.refresh_devices();
            }
            let device = self.config.camera.clone().or_else(|| self.cameras.first().cloned());
            match device {
                Some(device) => {
                    self.camera_on = true;
                    self.screen_sharing = false;
                    self.network.start_camera(device, 30, self.config.camera_height);
                    self.status_line = "camera starting...".into();
                }
                None => {
                    self.toast_text("no camera found");
                }
            }
        }
        self.dirty = true;
    }

    /// Share through the desktop portal's system screen picker (PipeWire).
    pub fn start_portal_screen_share(&mut self) {
        self.screen_picker = None;
        self.camera_on = false;
        self.screen_sharing = true;
        self.network.start_screen_share_portal(self.config.share_fps);
        self.status_line = "choose a screen in the system dialog".into();
        self.dirty = true;
    }

    /// Start sharing one capture rectangle (or the whole viewport).
    pub fn start_screen_share(&mut self, source: Option<crate::screen_pick::ScreenSource>) {
        self.screen_picker = None;
        self.camera_on = false;
        self.screen_sharing = true;
        let (x, y, width, height) = match source {
            Some(source) => (
                source.x.max(0) as i32,
                source.y.max(0) as i32,
                source.width as u32,
                source.height as u32,
            ),
            None => (0, 0, self.viewport.0.max(320.0) as u32, self.viewport.1.max(240.0) as u32),
        };
        self.network.start_screen_share(x, y, width, height, self.config.share_fps);
        self.status_line = "sharing screen".into();
        self.dirty = true;
    }

    pub fn toggle_deafen(&mut self) {
        self.self_deaf = !self.self_deaf;
        // Deafening implies being muted, like in Discord.
        if self.self_deaf {
            self.self_mute = true;
        }
        self.sync_voice_flags();
    }

    fn sync_voice_flags(&mut self) {
        if let Some(channel) = self.voice_channel {
            self.network.voice_state(self.voice_guild, Some(channel), self.self_mute, self.self_deaf, None);
        }
        // Deafened means we send nothing either.
        self.network.voice_set_mute(self.self_mute || self.self_deaf);
        self.network.set_deafened(self.self_deaf);
        self.dirty = true;
    }

    /// Start the voice worker once the session id and server token are known.
    fn try_start_voice(&mut self) {
        if self.voice_started {
            return;
        }
        let (Some(session), Some((endpoint, token)), Some(me)) = (
            self.voice_session_id.clone(),
            self.voice_server.clone(),
            self.state.me.clone(),
        ) else {
            return;
        };
        if endpoint.is_empty() {
            return;
        }
        self.voice_started = true;
        self.network
            .voice_connect(
                self.voice_guild,
                self.voice_channel,
                me.id,
                &session,
                &endpoint,
                &token,
                self.config.audio_output.clone(),
                self.config.audio_input.clone(),
            );
        // Replay remembered per-user volumes into the new session.
        for (user_id, volume) in &self.user_volumes {
            self.network.set_user_volume(*user_id, *volume);
        }
        self.network.set_deafened(self.self_deaf);
    }

    /// Apply one event from the voice worker.
    pub fn handle_voice(&mut self, event: VoiceEvent) {
        match event {
            VoiceEvent::Connecting => self.status_line = "voice: connecting...".into(),
            VoiceEvent::Connected { ssrc } => {
                self.voice_connected = true;
                self.status_line = "voice connected".into();
                log::debug!("app: voice connected (ssrc {ssrc})");
                // Mode commands sent before the session existed are
                // dropped by the voice worker; replay them now.
                self.apply_voice_mode();
            }
            VoiceEvent::Receiving { .. } => self.voice_connected = true,
            VoiceEvent::Speaking { user_id, speaking } => {
                // Speaking events are edge-triggered; drop stale entries too.
                self.speaking.retain(|_, at| at.elapsed() < Duration::from_secs(2));
                if speaking {
                    self.speaking.insert(user_id, Instant::now());
                } else {
                    self.speaking.remove(&user_id);
                }
            }
            VoiceEvent::VideoSent { .. } => {}
            VoiceEvent::VideoWaiting { .. } => {
                if self.screen_sharing {
                    self.status_line = "screen share: waiting for encryption keys".into();
                }
            }
            VoiceEvent::VideoFrame { user_id, ssrc, frame } => {
                self.voice_connected = true;
                let texture_id = crate::media::url_id(&format!("voice-video:{ssrc}"));
                self.voice_video.insert(user_id, VoiceVideo { ssrc, frame, texture_id });
            }
            VoiceEvent::LocalVideoFrame { frame } => {
                if let Some(me) = &self.state.me {
                    let id = me.id;
                    let texture_id = crate::media::url_id("voice-video:local");
                    self.voice_video.insert(id, VoiceVideo { ssrc: 0, frame, texture_id });
                }
            }
            VoiceEvent::Disconnected => {
                self.voice_connected = false;
                self.screen_sharing = false;
                self.camera_on = false;
                self.soundboard_picker = None;
                self.clear_local_preview();
                self.voice_channel = None;
                self.voice_guild = None;
                self.voice_session_id = None;
                self.voice_server = None;
                self.voice_started = false;
                self.status_line = "voice disconnected".into();
            }
            VoiceEvent::ShareError(error) => {
                // Share/camera failed but the voice call itself is still up:
                // clear only the share state, never disconnect the call.
                self.screen_sharing = false;
                self.camera_on = false;
                self.clear_local_preview();
                self.toast_text(format!("voice: {error}"));
            }
            VoiceEvent::Error(error) => {
                self.voice_connected = false;
                self.screen_sharing = false;
                self.camera_on = false;
                self.soundboard_picker = None;
                self.clear_local_preview();
                self.voice_channel = None;
                self.voice_guild = None;
                self.voice_session_id = None;
                self.voice_server = None;
                self.voice_started = false;
                self.toast_text(format!("voice: {error}"));
            }
        }
        self.dirty = true;
    }

    /// Open the GIF picker and load trending GIFs.
    pub fn open_gif_picker(&mut self) {
        self.gif_picker = Some(GifPicker { loading: true, ..Default::default() });
        self.request(Pending::Gifs, RestRequest::SearchGifs { query: String::new() });
        self.dirty = true;
    }

    /// The GIFs currently shown (saved tab or search results).
    pub fn gif_shown(&self) -> Vec<GifResult> {
        match &self.gif_picker {
            Some(picker) if picker.saved => self.config.saved_gifs.clone(),
            Some(picker) => picker.results.clone(),
            None => Vec::new(),
        }
    }

    /// Move the GIF picker's keyboard cursor over the grid (3 columns).
    pub fn gif_move_selection(&mut self, dx: isize, dy: isize) {
        let len = self.gif_shown().len();
        let Some(picker) = &mut self.gif_picker else { return };
        if len == 0 {
            return;
        }
        picker.nav_active = true;
        let cols = 3isize;
        let cur = picker.selected as isize;
        let row = cur.div_euclid(cols);
        let col = cur.rem_euclid(cols);
        let new_row = (row + dy).clamp(0, ((len as isize - 1).div_euclid(cols)).max(0));
        let new_col = (col + dx).clamp(0, cols - 1);
        let next = (new_row * cols + new_col).min(len as isize - 1).max(0);
        picker.selected = next as usize;
        // Keep the selected cell scrolled into view (cell 78 + gap 6).
        let top = picker.selected / 3 * 84;
        if (top as f32) < picker.scroll {
            picker.scroll = top as f32;
        } else if (top as f32) + 78.0 > picker.scroll + 200.0 {
            picker.scroll = (top as f32) + 78.0 - 200.0;
        }
    }

    /// URL of the keyboard-selected GIF, if any.
    pub fn gif_chosen_url(&self) -> Option<String> {
        let picker = self.gif_picker.as_ref()?;
        if !picker.nav_active {
            return None;
        }
        self.gif_shown().get(picker.selected).map(|gif| gif.media_url().to_string())
    }

    /// Re-run the GIF search with the current query.
    pub fn search_gifs(&mut self) {
        let Some(query) = self.gif_picker.as_ref().map(|picker| picker.query.text.clone()) else { return };
        if let Some(picker) = &mut self.gif_picker {
            picker.loading = true;
        }
        self.request(Pending::Gifs, RestRequest::SearchGifs { query });
        self.dirty = true;
    }

    /// Add or remove a GIF in the locally saved list.
    pub fn toggle_saved_gif(&mut self, gif: GifResult) {
        let saved = toggle_gif(&mut self.config.saved_gifs, gif);
        self.toast_text(if saved { "GIF saved" } else { "GIF removed from saved" });
        self.save_config();
        self.dirty = true;
    }

    /// Send a GIF URL as a message.
    pub fn send_gif(&mut self, url: String) {
        if let Some(channel) = self.active_channel {
            self.send_plain(channel, url);
        }
        self.gif_picker = None;
        self.dirty = true;
    }

    /// Add or remove the account's reaction with `emoji` on a message.
    pub fn react_to(&mut self, channel_id: Snowflake, message_id: Snowflake, emoji: String) {
        let me = self
            .state
            .messages(channel_id)
            .find(|m| m.id == message_id)
            .map(|m| m.reactions.iter().any(|r| r.emoji.api_name() == emoji && r.me))
            .unwrap_or(false);
        let request = if me {
            RestRequest::RemoveReaction { channel_id, message_id, emoji }
        } else {
            RestRequest::AddReaction { channel_id, message_id, emoji }
        };
        self.request(Pending::Reaction, request);
    }

    /// Start a thread on a message. Discord requires a name, so the first line
    /// of the message is used and trimmed to a sane length.
    pub fn create_thread(&mut self, channel_id: Snowflake, message_id: Snowflake) {
        let name = self
            .state
            .messages(channel_id)
            .find(|m| m.id == message_id)
            .map(|m| m.content.replace('\n', " "))
            .unwrap_or_default();
        let name: String = name.trim().chars().take(64).collect();
        let name = if name.is_empty() { "Thread".to_string() } else { name };
        self.request(
            Pending::CreateThread { channel_id, message_id },
            RestRequest::CreateThreadFromMessage { channel_id, message_id, name },
        );
    }

    // ---------------------------------------------------------------- search

    pub fn open_search(&mut self) {
        self.search_open = true;
        self.search.clear();
        self.search_results.clear();
        self.search_selected = 0;
        self.refresh_search();
        self.dirty = true;
    }

    pub fn close_search(&mut self) {
        self.search_open = false;
        self.dirty = true;
    }

    /// Parse Discord search syntax: `from:@user`, `in:#channel`,
    /// `has:attachment|link|embed`, `before:YYYY-MM-DD`,
    /// `after:YYYY-MM-DD`; everything else is free text (ANDed).
    /// Unresolvable filters fall back to free text tokens.
    pub fn parse_search_query(&self, raw: &str) -> ParsedSearch {
        let mut parsed = ParsedSearch::default();
        let mut text_tokens: Vec<String> = Vec::new();
        for token in raw.split_whitespace() {
            let Some((key, value)) = token.split_once(':') else {
                text_tokens.push(token.to_string());
                continue;
            };
            match key.to_ascii_lowercase().as_str() {
                "from" => {
                    let name = value.trim_start_matches('@').to_ascii_lowercase();
                    if name == "everyone" || name == "here" {
                        continue;
                    }
                    let found = self
                        .state
                        .users
                        .values()
                        .find(|u| u.username.to_ascii_lowercase() == name || u.display_name().to_ascii_lowercase() == name)
                        .or_else(|| self.state.users.values().find(|u| u.username.to_ascii_lowercase().contains(&name)));
                    match found {
                        Some(user) => parsed.author_id = Some(user.id),
                        None => text_tokens.push(token.to_string()),
                    }
                }
                "in" => {
                    let name = value.trim_start_matches('#').to_ascii_lowercase();
                    let found = self
                        .state
                        .channels
                        .values()
                        .find(|c| c.name.as_deref().map(|n| n.eq_ignore_ascii_case(&name)).unwrap_or(false));
                    match found {
                        Some(channel) => parsed.channel_id = Some(channel.id),
                        None => text_tokens.push(token.to_string()),
                    }
                }
                "has" => {
                    let has = value.to_ascii_lowercase();
                    if matches!(has.as_str(), "attachment" | "link" | "embed" | "video" | "image" | "audio" | "file") {
                        parsed.has = Some(has);
                    } else {
                        text_tokens.push(token.to_string());
                    }
                }
                "before" | "after" => {
                    let valid_date = value.len() == 10
                        && value.chars().enumerate().all(|(i, c)| if i == 4 || i == 7 { c == '-' } else { c.is_ascii_digit() });
                    if valid_date {
                        if key.eq_ignore_ascii_case("before") {
                            parsed.before = Some(value.to_string());
                        } else {
                            parsed.after = Some(value.to_string());
                        }
                    } else {
                        text_tokens.push(token.to_string());
                    }
                }
                _ => text_tokens.push(token.to_string()),
            }
        }
        parsed.text = text_tokens.join(" ");
        parsed
    }

    /// Server-search scope for a parsed query: an explicit `in:` wins,
    /// then the active guild, then the active DM channel.
    fn search_server_scope(&self, parsed: &ParsedSearch) -> Option<(Option<Snowflake>, Option<Snowflake>)> {
        if let Some(channel_id) = parsed.channel_id {
            return Some((None, Some(channel_id)));
        }
        if let Some(guild_id) = self.active_guild {
            return Some((Some(guild_id), None));
        }
        let active = self.active_channel?;
        if self.state.channel(active).map(|c| c.is_dm()).unwrap_or(false) {
            return Some((None, Some(active)));
        }
        None
    }

    /// Whether the parsed query has anything to search for.
    fn search_has_filter(parsed: &ParsedSearch) -> bool {
        !parsed.text.trim().is_empty()
            || parsed.author_id.is_some()
            || parsed.channel_id.is_some()
            || parsed.has.is_some()
            || parsed.before.is_some()
            || parsed.after.is_some()
    }

    /// Re-run the query: instant local results over the cached history
    /// now, plus a debounced server search that replaces them when it
    /// lands (bounded: 40 shown).
    pub fn refresh_search(&mut self) {
        let raw = self.search.text.clone();
        let parsed = self.parse_search_query(&raw);
        self.search_results.clear();
        self.search_selected = 0;
        self.search_pending = None;
        if !Self::search_has_filter(&parsed) {
            return;
        }
        let needle = parsed.text.to_ascii_lowercase();
        let mut hits = Vec::new();
        'channels: for (channel_id, queue) in &self.state.messages {
            if let Some(want) = parsed.channel_id {
                if *channel_id != want {
                    continue;
                }
            }
            let channel = self.state.channel_name(*channel_id);
            for message in queue.iter().rev() {
                if let Some(author) = parsed.author_id {
                    if message.author.id != author {
                        continue;
                    }
                }
                if let Some(before) = &parsed.before {
                    if message.timestamp.as_str() >= before.as_str() {
                        continue;
                    }
                }
                if let Some(after) = &parsed.after {
                    if message.timestamp.as_str() < after.as_str() {
                        continue;
                    }
                }
                if let Some(has) = &parsed.has {
                    let ok = match has.as_str() {
                        "attachment" | "file" => !message.attachments.is_empty(),
                        "link" => message.content.contains("http"),
                        "embed" => !message.embeds.is_empty(),
                        "video" => message.attachments.iter().any(|a| a.content_type.as_deref().map(|ct| ct.starts_with("video/")).unwrap_or(false)),
                        "audio" => message.attachments.iter().any(|a| a.content_type.as_deref().map(|ct| ct.starts_with("audio/")).unwrap_or(false)),
                        "image" => message.attachments.iter().any(|a| a.content_type.as_deref().map(|ct| ct.starts_with("image/")).unwrap_or(false)),
                        _ => true,
                    };
                    if !ok {
                        continue;
                    }
                }
                if !needle.is_empty() {
                    let haystack = format!(
                        "{} {}",
                        message.author.display_name(),
                        message.content
                    )
                    .to_lowercase();
                    if !haystack.contains(&needle) {
                        continue;
                    }
                }
                let snippet: String =
                    message.content.replace('\n', " ").chars().take(110).collect();
                hits.push(SearchHit {
                    channel_id: *channel_id,
                    message_id: message.id,
                    channel: channel.clone(),
                    author: message.author.display_name().to_string(),
                    snippet,
                    timestamp: message_time(&message.timestamp),
                });
                if hits.len() >= 200 {
                    break 'channels;
                }
            }
        }
        hits.sort_by(|a, b| b.message_id.cmp(&a.message_id));
        hits.truncate(40);
        self.search_results = hits;
        // Queue the authoritative server search behind the typing pause.
        if self.search_server_scope(&parsed).is_some() {
            self.search_pending = Some((raw, Instant::now() + Duration::from_millis(400)));
            self.dirty = true;
        }
    }

    /// Fire the debounced server search for `raw` (called from the
    /// app tick once the typing pause elapses).
    fn fire_server_search(&mut self, raw: String) {
        let parsed = self.parse_search_query(&raw);
        let Some((guild_id, channel_id)) = self.search_server_scope(&parsed) else { return };
        if !Self::search_has_filter(&parsed) {
            return;
        }
        log::debug!("search server: {raw:?} guild={guild_id:?} channel={channel_id:?}");
        self.request(
            Pending::Search { query: raw },
            RestRequest::SearchMessages {
                guild_id,
                channel_id,
                content: parsed.text.clone(),
                author_id: parsed.author_id,
                has: parsed.has.clone(),
                before: parsed.before.clone(),
                after: parsed.after.clone(),
            },
        );
        self.dirty = true;
    }

    pub fn activate_search_result(&mut self, index: usize) {
        let Some(hit) = self.search_results.get(index).cloned() else { return };
        self.search_open = false;
        self.jump_to_message(hit.channel_id, hit.message_id);
    }

    pub fn move_search_selection(&mut self, delta: i32) {
        if self.search_results.is_empty() {
            return;
        }
        let len = self.search_results.len() as i32;
        self.search_selected = ((self.search_selected as i32 + delta).clamp(0, len - 1)) as usize;
    }

    // ------------------------------------------------------------- plugins

    fn message_view(&self, message: &Message) -> MessageView {
        let guild_id = self.state.channel(message.channel_id).and_then(|c| c.guild_id);
        let is_mention = message.mentions.iter().any(|u| self.state.me.as_ref().map(|me| me.id == u.id).unwrap_or(false));
        MessageView {
            id: message.id,
            channel_id: message.channel_id,
            guild_id,
            author_id: message.author.id,
            author: message.author.display_name().to_string(),
            content: message.content.clone(),
            is_mention,
        }
    }

    fn channel_view(&self, channel_id: Snowflake) -> ChannelView {
        ChannelView {
            id: channel_id,
            guild_id: self.state.channel(channel_id).and_then(|c| c.guild_id),
            name: self.state.channel_name(channel_id),
        }
    }

    pub fn dispatch_plugins(&mut self, event: PluginEvent) {
        let effects = self.plugins.dispatch(&event);
        self.handle_effects(effects);
    }

    pub fn handle_effects(&mut self, effects: Vec<PluginEffect>) {
        for effect in effects {
            match effect {
                PluginEffect::ThemeVariable { name, value } => {
                    if let Some(color) = theme::parse_color(&value) {
                        self.plugin_theme_vars.insert(name.clone(), color);
                        self.theme.set_token(&name, color);
                    }
                }
                PluginEffect::HighlightMessage { channel_id, message_id, color } => {
                    self.message_highlights.insert((channel_id, message_id), color);
                }
                PluginEffect::ReplaceMessage { channel_id, message_id, text } => {
                    self.message_overrides.insert((channel_id, message_id), text);
                }
                PluginEffect::AppendComposer(text) => {
                    self.composer.insert(&text);
                    self.composer_focused = true;
                }
                PluginEffect::SendMessage { channel_id, content } => {
                    self.send_plain(channel_id, content);
                }
                PluginEffect::Toast(text) => self.toast_text(text),
            }
        }
    }

    pub fn toggle_plugin(&mut self, id: &str) {
        let enabled = self.plugins.set_enabled(id, !self.plugins.is_enabled(id));
        if enabled {
            self.config.disabled_plugins.retain(|p| p != id);
        } else if !self.config.disabled_plugins.iter().any(|p| p == id) {
            self.config.disabled_plugins.push(id.to_string());
        }
        self.save_config();
        self.dirty = true;
    }

    pub fn reload_plugins(&mut self) {
        let (manager, errors) = PluginManager::load_dir(&plugins_dir(), &self.config.disabled_plugins);
        self.plugins = manager;
        for error in errors {
            self.toast_text(format!("plugin: {error}"));
        }
        let effects = self.plugins.dispatch(&PluginEvent::Start);
        self.handle_effects(effects);
        self.toast_text("plugins reloaded");
        self.dirty = true;
    }

    // ---------------------------------------------------------------- tick

    pub fn tick(&mut self) {
        let now = Instant::now();
        self.state.prune_typing(now);
        if let Some(toast) = &self.toast {
            if toast.until <= now {
                self.toast = None;
                self.dirty = true;
            }
        }
        if self.plugins.any_wants_tick() && now >= self.plugin_tick_at {
            self.plugin_tick_at = now + Duration::from_secs(1);
            self.dispatch_plugins(PluginEvent::Tick);
            self.dirty = true;
        }
        if self
            .autocomplete_pending
            .as_ref()
            .map(|pending| pending.due <= now)
            .unwrap_or(false)
        {
            let req = self.autocomplete_pending.take().expect("checked above");
            let nonce = make_nonce(self.next_request_id);
            self.next_request_id += 1;
            self.autocomplete_nonce = nonce.clone();
            self.autocomplete_last_key = req.key.clone();
            let payload = wcord_core::discord::rest::slash_autocomplete_body(
                req.channel_id,
                req.guild_id,
                &nonce,
                &self.state.gateway_session_id.clone(),
                &req.command,
                req.options,
            );
            log::debug!("slash autocomplete /{}: {}", req.command.name, payload);
            self.request(
                Pending::Autocomplete,
                RestRequest::RunApplicationCommand { payload, files: Vec::new() },
            );
            self.dirty = true;
        }
        if self
            .search_pending
            .as_ref()
            .map(|(_, due)| *due <= now)
            .unwrap_or(false)
        {
            let (raw, _) = self.search_pending.take().expect("checked above");
            self.fire_server_search(raw);
        }
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        let typing = self.state.typing.values().flatten().map(|t| t.until).min();
        let toast = self.toast.as_ref().map(|t| t.until);
        let tick = if self.plugins.any_wants_tick() { Some(self.plugin_tick_at) } else { None };
        let autocomplete = self.autocomplete_pending.as_ref().map(|pending| pending.due);
        let search = self.search_pending.as_ref().map(|(_, due)| *due);
        [typing, toast, tick, autocomplete, search].into_iter().flatten().min()
    }

    // -------------------------------------------------------------- helpers

    pub fn channel_title(&self) -> String {
        match self.active_channel {
            Some(id) => {
                let name = self.state.channel_name(id);
                match self.state.channel(id) {
                    Some(channel) if channel.is_dm() || channel.is_voice_like() => {
                        display_text(&name)
                    }
                    _ => format!("# {}", display_text(&name)),
                }
            }
            None => "wcord".into(),
        }
    }

    pub fn channel_topic(&self) -> Option<String> {
        self.active_channel
            .and_then(|id| self.state.channel(id))
            .and_then(|c| c.topic.clone())
            .filter(|t| !t.is_empty())
    }

    pub fn me_tag(&self) -> String {
        self.state.me.as_ref().map(|u| u.tag()).unwrap_or_else(|| "not logged in".into())
    }

    pub fn plugin_count(&self) -> usize {
        self.plugins.enabled_count()
    }

    pub fn command_dir(&self) -> PathBuf {
        config_dir()
    }
}

/// Add `gif` to `list` or remove it when already present. Returns whether it
/// is saved afterwards.
/// Fire-and-forget desktop notification (skipped when
/// `WCORD_NO_NOTIFY` is set, e.g. in tests).
pub fn desktop_notify(title: &str, body: &str) {
    if std::env::var_os("WCORD_NO_NOTIFY").is_some() {
        return;
    }
    let _ = std::process::Command::new("notify-send")
        .arg(title)
        .arg(body)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// Only plain http(s) URLs may be handed to the system browser.
/// Parse a Discord message link
/// (`https://discord.com/channels/{guild|@me}/{channel}/{message}`)
/// into (guild, channel, message); guild is None for DM links.
pub fn message_link_target(url: &str) -> Option<(Option<Snowflake>, Snowflake, Snowflake)> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let mut segments = rest.split('/');
    let host = segments.next()?;
    if !host.contains("discord") {
        return None;
    }
    if segments.next()? != "channels" {
        return None;
    }
    let guild_raw = segments.next()?;
    let channel: Snowflake = segments.next()?.parse().ok()?;
    let message: Snowflake = segments.next()?.parse().ok()?;
    if channel == 0 || message == 0 {
        return None;
    }
    let guild = if guild_raw == "@me" {
        None
    } else {
        Some(guild_raw.parse().ok()?)
    };
    Some((guild, channel, message))
}

pub fn is_openable_url(url: &str) -> bool {
    (url.starts_with("http://") || url.starts_with("https://"))
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

pub fn toggle_gif(list: &mut Vec<GifResult>, gif: GifResult) -> bool {
    if let Some(index) = list.iter().position(|saved| saved.media_url() == gif.media_url()) {
        list.remove(index);
        false
    } else {
        list.push(gif);
        true
    }
}

/// Move `guild_id` to `target`'s slot. Dropping downward lands after the
/// target, dropping upward lands before it, like dragging icons.
/// Server sort position between two neighbours: the midpoint when there
/// is room, the next neighbour's position on a tie (Discord breaks ties
/// by id; our local manual order stays authoritative either way), or one
/// step past the previous channel at the end of the segment.
pub fn position_between(prev: Option<i32>, next: Option<i32>) -> Option<i32> {
    match (prev, next) {
        (Some(p), Some(n)) => Some(if n - p >= 2 { p + (n - p) / 2 } else { n }),
        (Some(p), None) => Some(p + 1024),
        (None, Some(n)) => Some(n),
        (None, None) => None,
    }
}

pub fn reorder_guilds(order: &mut Vec<Snowflake>, guild_id: Snowflake, target: Snowflake) {
    let Some(from) = order.iter().position(|id| *id == guild_id) else { return };
    let Some(target_index) = order.iter().position(|id| *id == target) else { return };
    if from == target_index {
        return;
    }
    let moved = order.remove(from);
    // target_index was measured before the removal: it is exactly the slot
    // that gives the direction-aware result described above.
    order.insert(target_index.min(order.len()), moved);
}

/// The invite code if `url` is a Discord invite link
/// (`discord.gg/{code}` or `discord.com/invite/{code}`), else None.
pub fn invite_link_code(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let mut segments = rest.split('/');
    let host = segments.next()?;
    let path: Vec<&str> = segments.filter(|s| !s.is_empty()).collect();
    if host == "discord.gg" || host.ends_with(".discord.gg") {
        if path.len() == 1 {
            let code = invite_code(path[0]);
            return (!code.is_empty()).then_some(code);
        }
        return None;
    }
    if host.contains("discord") && path.first() == Some(&"invite") && path.len() == 2 {
        let code = invite_code(path[1]);
        return (!code.is_empty()).then_some(code);
    }
    None
}

/// Extract the invite code from a link (`discord.gg/x`, `discord.com/invite/x`)
/// or a bare code.
pub fn invite_code(input: &str) -> String {
    let trimmed = input.trim().trim_end_matches('/');
    let last = trimmed.rsplit('/').next().unwrap_or(trimmed);
    last.split(['?', '#']).next().unwrap_or(last).trim().to_string()
}

/// A Discord-style message nonce: a snowflake-shaped numeric string
/// (millisecond timestamp in the high bits, mixed counter/time in the low
/// 22 bits), like the official client's nonce generator produces.
///
/// The previous `"<millis>-<counter>"` form was a glaring automation
/// fingerprint — sequential, non-numeric — and Discord's anti-spam deleted
/// messages sent with it. Numeric snowflakes also make server-side nonce
/// de-duplication work when a send is retried after a 5xx.
/// Toggle an id's membership in a persisted id list (mute lists).
fn toggle_id(list: &mut Vec<Snowflake>, id: Snowflake) {
    if let Some(position) = list.iter().position(|existing| *existing == id) {
        list.remove(position);
    } else {
        list.push(id);
    }
}

/// Split slash-command arguments on whitespace, keeping double-quoted
/// runs together (quotes stripped, `\"` and `\\` escape inside).
pub fn slash_tokens(args: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut started = false;
    for ch in args.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            started = true;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => {
                in_quotes = !in_quotes;
                started = true;
            }
            ch if ch.is_whitespace() && !in_quotes => {
                if started {
                    tokens.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            ch => {
                current.push(ch);
                started = true;
            }
        }
    }
    if started {
        tokens.push(current);
    }
    tokens
}

/// Parse a `<@123>`, `<@!123>`, `<@&123>` or `<#123>` style token by prefix.
fn mention_id(token: &str, prefix: &str) -> Option<Snowflake> {
    token
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix('>'))
        .and_then(|digits| digits.trim_start_matches('!').parse().ok())
        .filter(|id| *id != 0)
}

/// How many attachment options a command definition declares (any depth).
pub fn count_attachment_options(options: &[CommandOption]) -> usize {
    options
        .iter()
        .map(|option| {
            usize::from(option.raw_type == 11) + count_attachment_options(&option.options)
        })
        .sum()
}

pub fn make_nonce(counter: u64) -> String {
    let millis = now_millis();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    // splitmix64 finalizer over counter^nanos: random-looking low bits.
    let mut z = counter.wrapping_add(nanos).wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    let candidate = (millis << 22) | (z & 0x3F_FFFF);
    // Monotonic issuance: never reuse a value within the process, even for
    // many sends inside one millisecond (random low bits would collide).
    static LAST_NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    use std::sync::atomic::Ordering;
    let mut last = LAST_NONCE.load(Ordering::Relaxed);
    loop {
        let next = candidate.max(last + 1);
        match LAST_NONCE.compare_exchange_weak(last, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next.to_string(),
            Err(actual) => last = actual,
        }
    }
}

pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
