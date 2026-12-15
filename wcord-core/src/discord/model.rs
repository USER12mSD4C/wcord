//! Discord data model (the subset of objects wcord needs).
//!
//! Only fields that are useful for a fast, low-memory text client are kept.
//! Everything unknown is ignored by serde, which is exactly what we want:
//! Discord adds fields all the time.

use serde::{Deserialize, Serialize};

pub type Snowflake = u64;

/// Discord sends permission bitfields as decimal strings.
pub mod permission_bits {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn deserialize<'de, D>(deserializer: D) -> Result<u64, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Option::<serde_json::Value>::deserialize(deserializer)?;
        Ok(match raw {
            Some(serde_json::Value::String(text)) => text.parse().unwrap_or(0),
            Some(serde_json::Value::Number(number)) => number.as_u64().unwrap_or(0),
            _ => 0,
        })
    }

    pub fn serialize<S>(value: &u64, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&value.to_string())
    }
}

/// Discord sends snowflakes as strings. Keep them as u64 in memory (8 bytes)
/// and convert at the (de)serialization boundary.
pub mod snowflake {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn deserialize<'de, D>(deserializer: D) -> Result<u64, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(serde::de::Error::custom)
    }

    pub fn serialize<S>(value: &u64, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&value.to_string())
    }

    pub mod option {
        use serde::{Deserialize, Deserializer, Serializer};

        pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
        where
            D: Deserializer<'de>,
        {
            let raw = Option::<String>::deserialize(deserializer)?;
            match raw {
                None => Ok(None),
                Some(raw) => raw.parse().map(Some).map_err(serde::de::Error::custom),
            }
        }

        pub fn serialize<S>(value: &Option<u64>, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            match value {
                None => serializer.serialize_none(),
                Some(value) => serializer.serialize_str(&value.to_string()),
            }
        }
    }

    pub mod vec {
        use serde::{Deserialize, Deserializer, Serializer};

        pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<u64>, D::Error>
        where
            D: Deserializer<'de>,
        {
            let raw = Vec::<String>::deserialize(deserializer)?;
            raw.into_iter()
                .map(|s| s.parse().map_err(serde::de::Error::custom))
                .collect()
        }

        pub fn serialize<S>(value: &[u64], serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            use serde::Serialize;
            let raw: Vec<String> = value.iter().map(|v| v.to_string()).collect();
            raw.serialize(serializer)
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct User {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub global_name: Option<String>,
    #[serde(default)]
    pub discriminator: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub bot: bool,
    /// Only populated on the own-user payload (`/users/@me`, Ready).
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub mfa_enabled: bool,
    #[serde(default)]
    pub verified: bool,
}

impl User {
    pub fn display_name(&self) -> &str {
        self.global_name.as_deref().unwrap_or(&self.username)
    }

    pub fn tag(&self) -> String {
        match &self.discriminator {
            Some(d) if d != "0" => format!("{}#{}", self.username, d),
            _ => self.username.clone(),
        }
    }

    pub fn initials(&self) -> String {
        let name = self.display_name();
        let mut out = String::new();
        for word in name.split_whitespace().take(2) {
            if let Some(c) = word.chars().next() {
                out.push(c.to_ascii_uppercase());
            }
        }
        if out.is_empty() {
            out.push('?');
        }
        out
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Role {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: u32,
    #[serde(default)]
    pub position: i32,
    #[serde(default)]
    pub hoist: bool,
    #[serde(default)]
    pub managed: bool,
    #[serde(default)]
    pub mentionable: bool,
    #[serde(default, with = "permission_bits")]
    pub permissions: u64,
    /// Role icon hash (CDN: role-icons/{role_id}/{icon}.png).
    #[serde(default)]
    pub icon: Option<String>,
}

/// VIEW_AUDIT_LOG and friends live above this, SEND_MESSAGES is bit 11.
pub const PERM_ADMINISTRATOR: u64 = 1 << 3;
pub const PERM_MANAGE_CHANNELS: u64 = 1 << 4;
pub const PERM_MANAGE_MESSAGES: u64 = 1 << 13;
pub const PERM_SEND_MESSAGES: u64 = 1 << 11;
pub const PERM_KICK_MEMBERS: u64 = 1 << 1;
pub const PERM_BAN_MEMBERS: u64 = 1 << 2;
pub const PERM_MANAGE_GUILD: u64 = 1 << 5;
pub const PERM_VIEW_CHANNEL: u64 = 1 << 10;
pub const PERM_MENTION_EVERYONE: u64 = 1 << 17;
pub const PERM_CONNECT: u64 = 1 << 20;
pub const PERM_SPEAK_MEMBERS: u64 = 1 << 21;
pub const PERM_MUTE_MEMBERS: u64 = 1 << 22;
pub const PERM_CHANGE_NICKNAME: u64 = 1 << 26;
pub const PERM_MANAGE_NICKNAMES: u64 = 1 << 27;
pub const PERM_MANAGE_ROLES: u64 = 1 << 28;
pub const PERM_SEND_MESSAGES_IN_THREADS: u64 = 1 << 38;

/// A channel or category permission overwrite.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct PermissionOverwrite {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    /// 0 = role, 1 = member.
    #[serde(default, rename = "type")]
    pub kind: u8,
    #[serde(default, with = "permission_bits")]
    pub allow: u64,
    #[serde(default, with = "permission_bits")]
    pub deny: u64,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Member {
    #[serde(default)]
    pub user: Option<User>,
    #[serde(default)]
    pub nick: Option<String>,
    #[serde(default, with = "snowflake::vec")]
    pub roles: Vec<Snowflake>,
    #[serde(default)]
    pub joined_at: Option<String>,
    /// Timeout expiry (ISO timestamp) while the member is timed out.
    #[serde(default)]
    pub communication_disabled_until: Option<String>,
}

impl Member {
    pub fn display_name(&self) -> &str {
        self.nick
            .as_deref()
            .or_else(|| self.user.as_ref().map(|u| u.display_name()))
            .unwrap_or("unknown")
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Activity {
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "type")]
    pub kind: u8,
    /// Custom-status text (activity type 4) and similar free text.
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub details: Option<String>,
    #[serde(default)]
    pub timestamps: Option<ActivityTimestamps>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ActivityTimestamps {
    /// Unix epoch milliseconds.
    #[serde(default)]
    pub start: Option<u64>,
    #[serde(default)]
    pub end: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Presence {
    #[serde(default)]
    pub user: Option<User>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub activities: Vec<Activity>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Guild {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub banner: Option<String>,
    #[serde(default, with = "snowflake::option")]
    pub owner_id: Option<Snowflake>,
    #[serde(default)]
    pub channels: Vec<Channel>,
    #[serde(default)]
    pub members: Vec<Member>,
    #[serde(default)]
    pub roles: Vec<Role>,
    #[serde(default)]
    pub presences: Vec<Presence>,
    #[serde(default)]
    pub voice_states: Vec<VoiceState>,
    #[serde(default)]
    pub threads: Vec<Channel>,
    #[serde(default)]
    pub stickers: Vec<Sticker>,
    #[serde(default)]
    pub emojis: Vec<GuildEmoji>,
    #[serde(default)]
    pub soundboard_sounds: Vec<SoundboardSound>,
    #[serde(default)]
    pub scheduled_events: Vec<GuildScheduledEvent>,
    #[serde(default)]
    pub unavailable: bool,
    /// 0 none, 1 low, 2 medium, 3 high, 4 very high.
    #[serde(default)]
    pub verification_level: u8,
    /// 0 scan nothing, 1 members without media, 2 all members.
    #[serde(default)]
    pub explicit_content_filter: u8,
    /// 0 all messages, 1 mentions only.
    #[serde(default)]
    pub default_message_notifications: u8,
    /// Server boost level: 0 none, 1 tier 1, 2 tier 2, 3 tier 3.
    #[serde(default)]
    pub premium_tier: u8,
    /// Current boost count.
    #[serde(default)]
    pub premium_subscription_count: u32,
}

/// A guild scheduled event (stage/voice/text happening at a time).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct GuildScheduledEvent {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default, with = "snowflake::option")]
    pub guild_id: Option<Snowflake>,
    #[serde(default, with = "snowflake::option")]
    pub channel_id: Option<Snowflake>,
    #[serde(default, with = "snowflake::option")]
    pub creator_id: Option<Snowflake>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub scheduled_start_time: String,
    #[serde(default)]
    pub scheduled_end_time: Option<String>,
    /// 1 = GS Guild event (public), 2 = GS Guild-only.
    #[serde(default)]
    pub privacy_level: u8,
    /// 1 scheduled, 2 active, 3 completed, 4 canceled.
    #[serde(default)]
    pub status: u8,
    /// 1 stage, 2 voice, 3 external.
    #[serde(default)]
    pub entity_type: u8,
    #[serde(default, with = "snowflake::option")]
    pub entity_id: Option<Snowflake>,
    #[serde(default)]
    pub entity_metadata: Option<ScheduledEventEntityMetadata>,
    #[serde(default)]
    pub user_count: Option<u32>,
    #[serde(default)]
    pub image: Option<String>,
}

/// An active stage instance in a stage channel.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct StageInstance {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default, with = "snowflake::option")]
    pub channel_id: Option<Snowflake>,
    #[serde(default, with = "snowflake::option")]
    pub guild_id: Option<Snowflake>,
    #[serde(default)]
    pub topic: Option<String>,
    #[serde(default)]
    pub send_notification_to_all: bool,
    #[serde(default)]
    pub privacy_level: Option<u8>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ScheduledEventEntityMetadata {
    #[serde(default)]
    pub location: Option<String>,
}

impl Guild {
    pub fn initials(&self) -> String {
        let mut out = String::new();
        for word in self.name.split_whitespace().take(2) {
            if let Some(c) = word.chars().next() {
                out.push(c.to_ascii_uppercase());
            }
        }
        if out.is_empty() {
            out.push('?');
        }
        out
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ThreadMetadata {
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub auto_archive_duration: u32,
    /// When the thread was archived; the archived-list pagination cursor.
    #[serde(default)]
    pub archive_timestamp: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Channel {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default, rename = "type")]
    pub kind: u8,
    #[serde(default, with = "snowflake::option")]
    pub guild_id: Option<Snowflake>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub topic: Option<String>,
    #[serde(default)]
    pub position: Option<i32>,
    #[serde(default, with = "snowflake::option")]
    pub parent_id: Option<Snowflake>,
    #[serde(default)]
    pub recipients: Vec<User>,
    #[serde(default, with = "snowflake::option")]
    pub last_message_id: Option<Snowflake>,
    #[serde(default)]
    pub nsfw: bool,
    /// Slowmode delay in seconds (0 = off).
    #[serde(default)]
    pub rate_limit_per_user: u32,
    /// Voice user limit (0 = unlimited).
    #[serde(default)]
    pub user_limit: u32,
    /// Voice bitrate in bits/sec.
    #[serde(default)]
    pub bitrate: u32,
    #[serde(default)]
    pub thread_metadata: Option<ThreadMetadata>,
    #[serde(default)]
    pub member_count: Option<u32>,
    #[serde(default)]
    pub message_count: Option<u32>,
    #[serde(default, with = "snowflake::option")]
    pub owner_id: Option<Snowflake>,
    /// Group DM icon hash.
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub permission_overwrites: Vec<PermissionOverwrite>,
    /// Forum channels (15) only: tags applicable to posts.
    #[serde(default)]
    pub available_tags: Vec<ForumTag>,
    /// Forum threads only: tags applied to this post.
    #[serde(default, with = "snowflake::vec")]
    pub applied_tags: Vec<Snowflake>,
}

/// A tag that can be applied to a forum post.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ForumTag {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default)]
    pub name: String,
    /// Moderated tags can only be applied by members with
    /// MANAGE_THREADS (or ADMINISTRATOR / the guild owner).
    #[serde(default)]
    pub moderated: bool,
    #[serde(default, with = "snowflake::option")]
    pub emoji_id: Option<Snowflake>,
    #[serde(default)]
    pub emoji_name: Option<String>,
    /// False when the tag can no longer be applied (archived).
    #[serde(default)]
    pub available: Option<bool>,
}

pub const CHANNEL_TEXT: u8 = 0;
pub const CHANNEL_DM: u8 = 1;
pub const CHANNEL_VOICE: u8 = 2;
pub const CHANNEL_GROUP_DM: u8 = 3;
pub const CHANNEL_CATEGORY: u8 = 4;
pub const CHANNEL_ANNOUNCEMENT: u8 = 5;
pub const CHANNEL_STORE: u8 = 6;
pub const CHANNEL_THREAD: u8 = 11;
pub const CHANNEL_FORUM: u8 = 15;
pub const CHANNEL_STAGE: u8 = 13;

impl Channel {
    pub fn is_dm(&self) -> bool {
        matches!(self.kind, CHANNEL_DM | CHANNEL_GROUP_DM)
    }

    /// Voice channels and stage channels: joinable, no message history.
    pub fn is_voice_like(&self) -> bool {
        matches!(self.kind, CHANNEL_VOICE | CHANNEL_STAGE)
    }

    pub fn is_thread(&self) -> bool {
        matches!(self.kind, 10 | 11 | 12)
    }

    pub fn is_text_like(&self) -> bool {
        matches!(
            self.kind,
            CHANNEL_TEXT | CHANNEL_ANNOUNCEMENT | CHANNEL_THREAD | CHANNEL_FORUM
        ) || self.is_dm()
            || self.is_thread()
    }

    /// Name shown in the sidebar / header. DMs have no `name`, so derive one
    /// from the recipients.
    pub fn display_name(&self, me: Option<&User>) -> String {
        if let Some(name) = &self.name {
            return name.clone();
        }
        match self.kind {
            CHANNEL_DM => {
                let other = self
                    .recipients
                    .iter()
                    .find(|u| me.map(|me| me.id != u.id).unwrap_or(true))
                    .or_else(|| self.recipients.first());
                other.map(|u| u.display_name().to_string()).unwrap_or_else(|| "Direct Message".into())
            }
            CHANNEL_GROUP_DM => {
                let names: Vec<&str> = self
                    .recipients
                    .iter()
                    .filter(|u| me.map(|me| me.id != u.id).unwrap_or(true))
                    .map(|u| u.display_name())
                    .collect();
                if names.is_empty() {
                    "Group DM".into()
                } else {
                    names.join(", ")
                }
            }
            _ => "unknown-channel".into(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Attachment {
    #[serde(default, with = "snowflake")]
    pub id: Snowflake,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Embed {
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub image: Option<EmbedMedia>,
    #[serde(default)]
    pub thumbnail: Option<EmbedMedia>,
    #[serde(default)]
    pub video: Option<EmbedMedia>,
    #[serde(default)]
    pub color: Option<u32>,
    #[serde(default)]
    pub author: Option<EmbedAuthor>,
    #[serde(default)]
    pub footer: Option<EmbedFooter>,
    #[serde(default)]
    pub fields: Vec<EmbedField>,
    #[serde(default)]
    pub provider: Option<EmbedProvider>,
    /// Component embeds (type "components"): a single container whose
    /// children make up the whole card.
    #[serde(default)]
    pub components: Vec<MessageComponentRow>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct EmbedAuthor {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub icon_url: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct EmbedFooter {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub icon_url: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct EmbedField {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub inline: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct EmbedProvider {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

/// One media field of an embed (image, thumbnail or video).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct EmbedMedia {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub proxy_url: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct MessageReference {
    /// Reference kind: 0 = reply (coupled `referenced_message`),
    /// 1 = forward (coupled `message_snapshots`).
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<u8>,
    #[serde(default, with = "snowflake::option")]
    pub message_id: Option<Snowflake>,
    #[serde(default, with = "snowflake::option")]
    pub channel_id: Option<Snowflake>,
    #[serde(default, with = "snowflake::option")]
    pub guild_id: Option<Snowflake>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ReactionEmoji {
    #[serde(default, with = "snowflake::option")]
    pub id: Option<Snowflake>,
    #[serde(default)]
    pub name: Option<String>,
}

impl ReactionEmoji {
    /// Stable identity: custom emoji by id, unicode emoji by name.
    pub fn key(&self) -> String {
        match self.id {
            Some(id) => format!("{}:{id}", self.name.clone().unwrap_or_default()),
            None => self.name.clone().unwrap_or_default(),
        }
    }

    /// The value Discord's reaction endpoints expect.
    pub fn api_name(&self) -> String {
        match self.id {
            Some(id) => format!("{}:{id}", self.name.clone().unwrap_or_default()),
            None => self.name.clone().unwrap_or_default(),
        }
    }
}

pub const RELATIONSHIP_FRIEND: u8 = 1;
pub const RELATIONSHIP_BLOCKED: u8 = 2;
pub const RELATIONSHIP_INCOMING: u8 = 3;
pub const RELATIONSHIP_OUTGOING: u8 = 4;

/// One entry of the account's relationship list (friends, pending, blocked).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Relationship {
    /// Same as `user.id`.
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default, rename = "type")]
    pub kind: u8,
    #[serde(default)]
    pub user: User,
    #[serde(default)]
    pub nickname: Option<String>,
    /// Private note about this user, visible only to us.
    #[serde(default)]
    pub note: Option<String>,
}

/// `GET /users/{id}/profile` payload.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UserProfile {
    #[serde(default)]
    pub user: User,
    #[serde(default)]
    pub user_profile: Option<ProfileDetails>,
    #[serde(default)]
    pub mutual_guilds: Vec<MutualGuild>,
    #[serde(default)]
    pub guild_member: Option<Member>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfileDetails {
    #[serde(default)]
    pub bio: Option<String>,
    #[serde(default)]
    pub banner: Option<String>,
    #[serde(default)]
    pub accent_color: Option<u32>,
    #[serde(default)]
    pub pronouns: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MutualGuild {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default)]
    pub nick: Option<String>,
}

/// VOICE_STATE_UPDATE payload (only the fields a client needs).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct VoiceState {
    #[serde(default, with = "snowflake::option")]
    pub guild_id: Option<Snowflake>,
    #[serde(default, with = "snowflake::option")]
    pub channel_id: Option<Snowflake>,
    #[serde(default, with = "snowflake")]
    pub user_id: Snowflake,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub self_mute: bool,
    #[serde(default)]
    pub self_deaf: bool,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub deaf: bool,
    /// Stage channels: true while the user is in the audience (not a speaker).
    #[serde(default)]
    pub suppress: bool,
    /// Stage channels: when the user requested to speak (ISO8601), if requested.
    #[serde(default)]
    pub request_to_speak_timestamp: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Reaction {
    #[serde(default)]
    pub count: u32,
    #[serde(default)]
    pub me: bool,
    #[serde(default)]
    pub emoji: ReactionEmoji,
}

/// A Go Live stream, from STREAM_CREATE / STREAM_UPDATE.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Stream {
    #[serde(default)]
    pub stream_key: String,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default, with = "snowflake::vec")]
    pub viewer_ids: Vec<Snowflake>,
    #[serde(default, with = "snowflake::option")]
    pub rtc_server_id: Option<Snowflake>,
    #[serde(default, with = "snowflake::option")]
    pub rtc_channel_id: Option<Snowflake>,
    #[serde(default)]
    pub paused: bool,
    /// Set by STREAM_SERVER_UPDATE.
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
}

impl Stream {
    /// The guild this stream belongs to, parsed from the stream key
    /// (`guild:<guild>:<channel>:<owner>`; call streams have no guild).
    pub fn guild_id(&self) -> Option<Snowflake> {
        let mut parts = self.stream_key.split(':');
        match parts.next() {
            Some("guild") => parts.next().and_then(|id| id.parse().ok()),
            _ => None,
        }
    }

    /// The voice channel the stream runs in.
    pub fn channel_id(&self) -> Option<Snowflake> {
        let parts: Vec<&str> = self.stream_key.split(':').collect();
        match parts.first() {
            Some(&"guild") => parts.get(2).and_then(|id| id.parse().ok()),
            Some(&"call") => parts.get(1).and_then(|id| id.parse().ok()),
            _ => None,
        }
    }

    /// The user broadcasting the stream.
    pub fn owner_id(&self) -> Option<Snowflake> {
        self.stream_key.split(':').next_back().and_then(|id| id.parse().ok())
    }
}

/// A private (DM) voice call, from CALL_CREATE / CALL_UPDATE.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Call {
    #[serde(with = "snowflake")]
    pub channel_id: Snowflake,
    #[serde(default)]
    pub ringable: bool,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub voice_states: Vec<CallVoiceState>,
    #[serde(default)]
    pub unavailable: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct CallVoiceState {
    #[serde(default)]
    pub user: Option<User>,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub self_mute: bool,
    #[serde(default)]
    pub self_deaf: bool,
}

/// A resolved Discord invite.
/// One audit-log entry in a guild.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AuditLogEntry {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default, with = "snowflake::option")]
    pub target_id: Option<Snowflake>,
    #[serde(rename = "action_type", default)]
    pub action_type: u32,
    #[serde(default, with = "snowflake::option")]
    pub user_id: Option<Snowflake>,
    #[serde(default)]
    pub changes: Vec<AuditLogChange>,
}

/// One field change inside an audit-log entry (values kept raw; the
/// UI stringifies scalars and summarizes arrays).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AuditLogChange {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub old_value: Option<serde_json::Value>,
    #[serde(default)]
    pub new_value: Option<serde_json::Value>,
}

/// One guild ban-list entry.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct GuildBan {
    #[serde(default)]
    pub user: User,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Invite {
    #[serde(default)]
    pub code: String,
    #[serde(default, rename = "type")]
    pub kind: u8,
    #[serde(default)]
    pub guild: Option<InviteGuild>,
    #[serde(default)]
    pub channel: Option<InviteChannel>,
    #[serde(default)]
    pub approximate_member_count: Option<u64>,
    #[serde(default)]
    pub approximate_presence_count: Option<u64>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub uses: u32,
    #[serde(default)]
    pub max_uses: u32,
}

/// Partial guild inside an invite preview.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct InviteGuild {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub splash: Option<String>,
    #[serde(default)]
    pub banner: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct InviteChannel {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "type")]
    pub kind: u8,
}

/// One entry of the public server directory.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct DiscoverableGuild {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub splash: Option<String>,
    #[serde(default)]
    pub banner: Option<String>,
    #[serde(default)]
    pub approximate_member_count: Option<u64>,
    #[serde(default)]
    pub approximate_presence_count: Option<u64>,
}

/// One result from Discord's GIF proxy.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct GifResult {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    /// Animated GIF URL; also what is sent as the message content.
    #[serde(default)]
    pub src: String,
    /// Tenor page URL when the payload carries one (ignored for display;
    /// used only as a fallback when `src` is absent). A serde alias would
    /// error on payloads containing both keys, so this stays separate.
    #[serde(default, rename = "url")]
    pub page_url: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
}

impl GifResult {
    /// Direct media URL to display/send, falling back to the page URL
    /// field when the payload carried no `src`.
    pub fn media_url(&self) -> &str {
        if self.src.is_empty() {
            &self.page_url
        } else {
            &self.src
        }
    }
}

/// A custom guild emoji.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct GuildEmoji {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub animated: bool,
    /// False when locked behind a boost level or role (None = available).
    #[serde(default)]
    pub available: Option<bool>,
}

/// One webhook (incoming by default). `token` is only present on
/// creation responses and for webhooks owned by our own application.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Webhook {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default, with = "snowflake::option")]
    pub guild_id: Option<Snowflake>,
    #[serde(default, with = "snowflake::option")]
    pub channel_id: Option<Snowflake>,
    #[serde(default)]
    pub user: Option<Box<User>>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
    /// 1 incoming, 2 channel following, 3 GitHub, 4 Bluesky.
    #[serde(default)]
    pub r#type: u8,
}

/// One auto-moderation rule.
/// Trigger types: 1 keyword, 3 spam, 4 keyword preset, 5 mention
/// spam, 6 member profile. Action types: 1 block message (custom
/// message), 2 send alert (channel), 3 timeout (duration seconds).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AutoModRule {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default, with = "snowflake::option")]
    pub guild_id: Option<Snowflake>,
    #[serde(default, with = "snowflake::option")]
    pub creator_id: Option<Snowflake>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub trigger_type: u8,
    #[serde(default)]
    pub event_type: u8,
    #[serde(default)]
    pub actions: Vec<AutoModAction>,
    #[serde(default)]
    pub trigger_metadata: Option<AutoModTriggerMetadata>,
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AutoModAction {
    #[serde(rename = "type", default)]
    pub kind: u8,
    #[serde(default)]
    pub metadata: Option<AutoModActionMetadata>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AutoModActionMetadata {
    #[serde(default, with = "snowflake::option")]
    pub channel_id: Option<Snowflake>,
    #[serde(default)]
    pub duration_seconds: Option<u32>,
    #[serde(default)]
    pub custom_message: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AutoModTriggerMetadata {
    #[serde(default)]
    pub keyword_filter: Vec<String>,
    #[serde(default)]
    pub mention_total_limit: Option<u32>,
    #[serde(default)]
    pub presets: Vec<u8>,
}

/// One soundboard sound of a guild.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct SoundboardSound {
    #[serde(with = "snowflake", rename = "sound_id")]
    pub id: Snowflake,
    #[serde(default)]
    pub name: String,
    #[serde(default, with = "snowflake::option")]
    pub emoji_id: Option<Snowflake>,
    #[serde(default)]
    pub emoji_name: Option<String>,
    #[serde(default)]
    pub available: Option<bool>,
}

/// A guild sticker that can be sent.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Sticker {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub tags: Option<String>,
    /// 1 PNG, 2 APNG, 3 Lottie, 4 GIF.
    #[serde(default)]
    pub format_type: u8,
    #[serde(default)]
    pub available: bool,
}

/// One sticker attached to a message.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct StickerItem {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default)]
    pub name: String,
    /// 1 PNG, 2 APNG, 3 Lottie, 4 GIF.
    #[serde(default)]
    pub format_type: u8,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Message {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(with = "snowflake")]
    pub channel_id: Snowflake,
    #[serde(default)]
    pub author: User,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub edited_timestamp: Option<String>,
    #[serde(default)]
    pub referenced_message: Option<Box<Message>>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub embeds: Vec<Embed>,
    #[serde(default)]
    pub sticker_items: Vec<StickerItem>,
    #[serde(default)]
    pub reactions: Vec<Reaction>,
    #[serde(default)]
    pub nonce: Option<serde_json::Value>,
    #[serde(default)]
    pub mentions: Vec<User>,
    #[serde(default)]
    pub message_reference: Option<MessageReference>,
    #[serde(default)]
    pub poll: Option<Poll>,
    /// Owning application for interaction messages (bot components).
    #[serde(default, with = "snowflake::option")]
    pub application_id: Option<Snowflake>,
    #[serde(default)]
    pub flags: u64,
    /// Interactive components (buttons, select menus) bots attach.
    #[serde(default)]
    pub components: Vec<MessageComponentRow>,
    /// Forwarded-message snapshots (message_reference type FORWARD):
    /// immutable copies of the original message's renderable fields.
    #[serde(default)]
    pub message_snapshots: Vec<MessageSnapshot>,
    /// Local-only flag for optimistic messages that have not been confirmed.
    #[serde(skip)]
    pub pending: bool,
}

/// A forwarded-message snapshot wrapper.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct MessageSnapshot {
    #[serde(default)]
    pub message: SnapshotMessage,
}

/// The minimal message subset carried by a snapshot (author excluded;
/// interactive components arrive artificially disabled).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct SnapshotMessage {
    #[serde(rename = "type", default)]
    pub raw_type: u8,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub edited_timestamp: Option<String>,
    #[serde(default)]
    pub mentions: Vec<User>,
    #[serde(default, with = "snowflake::vec")]
    pub mention_roles: Vec<Snowflake>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub embeds: Vec<Embed>,
    #[serde(default)]
    pub flags: u64,
    #[serde(default)]
    pub sticker_items: Vec<StickerItem>,
    #[serde(default)]
    pub components: Vec<MessageComponentRow>,
}

/// A top-level message component entry: an action row (type 1), a
/// container (type 17, Components V2), or a bare layout component
/// (section 9, text display 10, separator 14, ...).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct MessageComponentRow {
    #[serde(rename = "type", default)]
    pub raw_type: u32,
    #[serde(default)]
    pub components: Vec<MessageComponent>,
    /// Container (17) only: left accent bar color, as 0xRRGGBB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub spoiler: bool,
    /// A bare section (9) as a top-level entry carries its accessory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessory: Option<Box<MessageComponent>>,
    /// A bare separator (14) as a top-level entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divider: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spacing: Option<u32>,
    /// A bare text display (10) as a top-level entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Bare thumbnail (11) / file (13) / gallery (12) top-level entries
    /// carry their media at the row level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<UnfurledMedia>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<UnfurledMedia>,
    /// Gallery (12) item media / collapsible (24) items, kept raw:
    /// both share the `items` key with different element shapes, so
    /// the view parses per row type.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<serde_json::Value>,
}

/// One item in a collapsible (24): a labelled, optionally initially
/// expanded group of child components.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct CollapsibleItem {
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub expanded: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<MessageComponent>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// A media reference in a Components V2 thumbnail/gallery/file item.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct UnfurledMedia {
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
}

/// One component on a message: a button (2), a select menu (3-8), or a
/// Components V2 layout piece (section 9, text display 10, thumbnail
/// 11, gallery 12, file 13, separator 14, container 17).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct MessageComponent {
    #[serde(rename = "type", default)]
    pub raw_type: u32,
    #[serde(default)]
    pub custom_id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub style: u32,
    #[serde(default)]
    pub emoji: Option<ReactionEmoji>,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<SelectOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_values: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_values: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_values: Vec<SelectDefaultValue>,
    /// Text display (10) markdown content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Section (9) text-display children.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<MessageComponent>,
    /// Section (9) accessory: a button or a thumbnail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessory: Option<Box<MessageComponent>>,
    /// Thumbnail (11) media.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<UnfurledMedia>,
    /// File (13) media.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<UnfurledMedia>,
    /// Gallery (12) items.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<UnfurledMedia>,
    /// Thumbnail/file description (alt text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub spoiler: bool,
    /// Separator (14): whether a line is drawn, and the spacing size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divider: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spacing: Option<u32>,
    /// Container (17) when nested as a component.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<u32>,
    /// Overflow menu (25) item groups.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<OverflowMenuGroup>,
}

/// One group of action items in an overflow menu (25).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct OverflowMenuGroup {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<MessageComponent>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct SelectOption {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub emoji: Option<ReactionEmoji>,
    #[serde(default)]
    pub default: bool,
}

/// A bot modal dialog delivered to this client (INTERACTION_MODAL_CREATE,
/// or an INTERACTION_CREATE whose data carries title + components).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ModalOpen {
    #[serde(default, with = "snowflake")]
    pub id: Snowflake,
    #[serde(default, with = "snowflake")]
    pub application_id: Snowflake,
    #[serde(default, with = "snowflake")]
    pub channel_id: Snowflake,
    #[serde(default, with = "snowflake::option")]
    pub guild_id: Option<Snowflake>,
    #[serde(default)]
    pub data: ModalOpenData,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ModalOpenData {
    #[serde(default)]
    pub custom_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub components: Vec<ModalRow>,
}

/// One modal row: an action row (type 1), a label (type 18, its single
/// field in `component`), or a text display (type 10, `content`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ModalRow {
    #[serde(rename = "type", default)]
    pub raw_type: u32,
    #[serde(default)]
    pub label: Option<String>,
    /// Label (18) only: helper text shown under the label.
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub components: Vec<ModalField>,
    #[serde(default)]
    pub component: Option<Box<ModalField>>,
}

/// One modal input field. Types: 3 string select, 4 text input, 5-8
/// entity selects, 19 file upload, 21 radio group, 22 checkbox group,
/// 23 checkbox. Unsupported types are echoed back with their defaults;
/// file upload (19) is staged separately (see the REST worker).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ModalField {
    #[serde(rename = "type", default)]
    pub raw_type: u32,
    #[serde(default)]
    pub custom_id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub style: u32,
    /// `None` when the bot omitted it; the API default is `true` for
    /// radio/checkbox groups and file upload, `false` elsewhere. The UI
    /// resolves the effective value per type.
    #[serde(default)]
    pub required: Option<bool>,
    /// The component's `default`: a bool for checkbox (23), a 24-bit
    /// RGB number (or null) for color picker (28).
    #[serde(default, rename = "default")]
    pub default_value: Option<serde_json::Value>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub min_length: Option<u32>,
    #[serde(default)]
    pub max_length: Option<u32>,
    #[serde(default)]
    pub values: Vec<serde_json::Value>,
    #[serde(default)]
    pub options: Vec<SelectOption>,
    #[serde(default)]
    pub min_values: Option<u32>,
    #[serde(default)]
    pub max_values: Option<u32>,
    /// File upload (19) only: accepted categories (`image`, `video`,
    /// `audio`) or dot-prefixed extensions (`.pdf`).
    #[serde(default)]
    pub file_types: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct SelectDefaultValue {
    #[serde(default, with = "snowflake::option")]
    pub id: Option<Snowflake>,
    #[serde(default)]
    pub kind: String,
}

impl Message {
    pub fn nonce_key(&self) -> Option<String> {
        self.nonce.as_ref().map(|n| match n {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        })
    }
}

/// A poll attached to a message.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Poll {
    #[serde(default)]
    pub question: PollQuestion,
    #[serde(default)]
    pub answers: Vec<PollAnswer>,
    #[serde(default)]
    pub expiry: Option<String>,
    #[serde(default)]
    pub allow_multiselect: bool,
    #[serde(default)]
    pub layout_type: u32,
    #[serde(default)]
    pub results: Option<PollResults>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct PollQuestion {
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct PollAnswer {
    #[serde(default)]
    pub answer_id: i32,
    #[serde(default)]
    pub poll_media: PollMedia,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct PollMedia {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub emoji: Option<ReactionEmoji>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct PollResults {
    #[serde(default)]
    pub is_finalized: bool,
    #[serde(default)]
    pub answer_counts: Vec<PollAnswerCount>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct PollAnswerCount {
    #[serde(default)]
    pub id: i32,
    #[serde(default)]
    pub count: u32,
    #[serde(default)]
    pub me_voted: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MessageUpdate {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(with = "snowflake")]
    pub channel_id: Snowflake,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub embeds: Option<Vec<Embed>>,
    #[serde(default)]
    pub edited_timestamp: Option<String>,
    #[serde(default)]
    pub poll: Option<Poll>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UnavailableGuild {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default)]
    pub unavailable: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ReadState {
    #[serde(with = "snowflake")]
    pub id: Snowflake,
    #[serde(default, with = "snowflake::option")]
    pub last_message_id: Option<Snowflake>,
    #[serde(default)]
    pub mention_count: i64,
}

/// Which command index a fetch belongs to: a guild's (all applications
/// installed there) or a private channel's (bot DM / group DM).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppCommandScope {
    Guild(Snowflake),
    Channel(Snowflake),
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CommandIndexApplication {
    #[serde(default, with = "snowflake")]
    pub id: Snowflake,
    #[serde(default)]
    pub name: String,
}

/// One application (slash) command from a command index. `raw_type` is the
/// command type: 1 chat-input, 2 user, 3 message, 4 primary entry point.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ApplicationCommand {
    #[serde(default, with = "snowflake")]
    pub id: Snowflake,
    #[serde(default, with = "snowflake")]
    pub application_id: Snowflake,
    #[serde(default, with = "snowflake::option")]
    pub guild_id: Option<Snowflake>,
    #[serde(rename = "type", default = "default_command_type")]
    pub raw_type: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub options: Vec<CommandOption>,
    #[serde(default)]
    pub nsfw: bool,
}

fn default_command_type() -> u32 {
    1
}

/// One slash-command parameter (or subcommand/group when `raw_type` is 1/2).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CommandOption {
    #[serde(rename = "type", default)]
    pub raw_type: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub choices: Vec<CommandOptionChoice>,
    #[serde(default)]
    pub options: Vec<CommandOption>,
    #[serde(default)]
    pub autocomplete: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CommandOptionChoice {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub value: serde_json::Value,
}

/// Response of the application-command-index endpoints.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ApplicationCommandIndex {
    #[serde(default)]
    pub applications: Vec<CommandIndexApplication>,
    #[serde(default)]
    pub application_commands: Vec<ApplicationCommand>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Ready {
    pub user: User,
    /// Full guild objects (Discord sends the user's guilds in READY).
    #[serde(default)]
    pub guilds: Vec<Guild>,
    #[serde(default)]
    pub private_channels: Vec<Channel>,
    #[serde(default)]
    pub read_state: Vec<ReadState>,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub resume_gateway_url: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GatewayPayload {
    #[serde(default)]
    pub op: u8,
    #[serde(default)]
    pub d: serde_json::Value,
    #[serde(default)]
    pub s: Option<u64>,
    #[serde(default)]
    pub t: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gif_result_src_falls_back_to_url_key() {
        // Normal shape: src is the direct media URL, url is the page.
        let gif: GifResult = serde_json::from_str(
            r#"{"id":"1","title":"cat","src":"https://media.tenor.com/x/cat.gif","url":"https://tenor.com/view/cat","width":480,"height":270}"#,
        )
        .unwrap();
        assert_eq!(gif.media_url(), "https://media.tenor.com/x/cat.gif");
        assert_eq!((gif.width, gif.height), (480, 270));
        // Fallback shape: only url carries the direct link.
        let gif: GifResult = serde_json::from_str(r#"{"id":"2","url":"https://media.tenor.com/y/dog.gif"}"#).unwrap();
        assert_eq!(gif.media_url(), "https://media.tenor.com/y/dog.gif");
    }

    #[test]
    fn components_v2_container_parses() {
        // A Components V2 bot message: one container holding a text
        // display, a section with a link-button accessory, a separator,
        // a gallery, a file, and an action row.
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "1", "channel_id": "2", "content": "", "flags": 32768,
            "author": {"id": "9", "username": "deploybot", "bot": true},
            "timestamp": "2026-12-13T12:00:00+00:00",
            "components": [
                {"type": 17, "accent_color": 5759239, "components": [
                    {"type": 10, "content": "**Build passed**"},
                    {"type": 9, "components": [{"type": 10, "content": "Notes"}],
                     "accessory": {"type": 2, "style": 5, "label": "Notes", "url": "https://example.com"}},
                    {"type": 14, "divider": true, "spacing": 2},
                    {"type": 12, "items": [{"url": "https://cdn.example/a.png", "width": 800, "height": 400}]},
                    {"type": 13, "file": {"url": "https://cdn.example/report.pdf", "filename": "report.pdf", "content_type": "application/pdf"}},
                    {"type": 1, "components": [{"type": 2, "style": 1, "label": "Approve", "custom_id": "ok"}]}
                ]}
            ]
        }))
        .unwrap();
        assert_eq!(message.components.len(), 1);
        let container = &message.components[0];
        assert_eq!(container.raw_type, 17);
        assert_eq!(container.accent_color, Some(5759239));
        assert_eq!(container.components.len(), 6);
        assert_eq!(container.components[0].raw_type, 10);
        assert_eq!(container.components[0].content.as_deref(), Some("**Build passed**"));
        let section = &container.components[1];
        assert_eq!(section.raw_type, 9);
        assert_eq!(section.components[0].content.as_deref(), Some("Notes"));
        let accessory = section.accessory.as_ref().expect("section accessory");
        assert_eq!(accessory.raw_type, 2);
        assert_eq!(accessory.url.as_deref(), Some("https://example.com"));
        let separator = &container.components[2];
        assert_eq!(separator.divider, Some(true));
        assert_eq!(separator.spacing, Some(2));
        let gallery = &container.components[3];
        assert_eq!(gallery.items.len(), 1);
        assert_eq!(gallery.items[0].width, Some(800));
        let file = &container.components[4];
        assert_eq!(file.file.as_ref().unwrap().filename.as_deref(), Some("report.pdf"));
        let row = &container.components[5];
        assert_eq!(row.raw_type, 1);
        assert_eq!(row.components[0].label.as_deref(), Some("Approve"));
    }

    #[test]
    fn message_snapshot_parses() {
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "5", "channel_id": "2", "content": "my take",
            "author": {"id": "7", "username": "me"},
            "timestamp": "2026-12-13T12:00:00+00:00", "flags": 16384,
            "message_reference": {"type": 1, "message_id": "99", "channel_id": "3", "guild_id": "4"},
            "message_snapshots": [
                {"message": {
                    "type": 0, "content": "original words",
                    "timestamp": "2026-12-12T10:00:00+00:00", "edited_timestamp": null,
                    "mentions": [], "mention_roles": ["42"],
                    "attachments": [{"id": "8", "filename": "a.txt", "size": 3, "url": "https://cdn.example/a.txt"}],
                    "embeds": [{"title": "Orig embed"}],
                    "flags": 0, "components": []
                }}
            ]
        }))
        .unwrap();
        assert_eq!(message.message_snapshots.len(), 1);
        let snap = &message.message_snapshots[0].message;
        assert_eq!(snap.content, "original words");
        assert_eq!(snap.mention_roles, vec![42]);
        assert_eq!(snap.attachments[0].filename, "a.txt");
        assert_eq!(snap.embeds[0].title.as_deref(), Some("Orig embed"));
        assert_eq!(message.message_reference.as_ref().unwrap().kind, Some(1));
    }

    #[test]
    fn component_embed_parses() {
        let embed: Embed = serde_json::from_value(serde_json::json!({
            "type": "components", "color": 3447003,
            "components": [
                {"type": 17, "accent_color": 3447003, "components": [
                    {"type": 10, "content": "A link preview"},
                    {"type": 9, "components": [{"type": 10, "content": "Section text"}],
                     "accessory": {"type": 2, "style": 5, "label": "Open", "url": "https://example.com"}}
                ]}
            ]
        }))
        .unwrap();
        assert_eq!(embed.kind.as_deref(), Some("components"));
        assert_eq!(embed.components.len(), 1);
        assert_eq!(embed.components[0].raw_type, 17);
        assert_eq!(embed.components[0].components.len(), 2);
        let section = &embed.components[0].components[1];
        assert_eq!(section.accessory.as_ref().unwrap().url.as_deref(), Some("https://example.com"));
    }

    #[test]
    fn overflow_menu_parses() {
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "1", "channel_id": "2", "content": "", "flags": 32768,
            "author": {"id": "9", "username": "bot"},
            "timestamp": "2026-12-13T12:00:00+00:00",
            "components": [
                {"type": 1, "components": [
                    {"type": 25, "groups": [
                        {"label": "Actions", "components": [
                            {"type": 26, "label": "Do thing", "custom_id": "act", "style": 1},
                            {"type": 26, "label": "Delete", "custom_id": "del", "style": 2, "description": "irreversible"},
                            {"type": 26, "label": "Site", "url": "https://example.com", "style": 3}
                        ]},
                        {"components": [{"type": 26, "label": "More", "custom_id": "more"}]}
                    ]}
                ]}
            ]
        }))
        .unwrap();
        let overflow = &message.components[0].components[0];
        assert_eq!(overflow.raw_type, 25);
        assert_eq!(overflow.groups.len(), 2);
        assert_eq!(overflow.groups[0].label.as_deref(), Some("Actions"));
        assert_eq!(overflow.groups[0].components.len(), 3);
        assert_eq!(overflow.groups[0].components[1].description.as_deref(), Some("irreversible"));
        assert_eq!(overflow.groups[0].components[2].url.as_deref(), Some("https://example.com"));
        assert_eq!(overflow.groups[1].components[0].label.as_deref(), Some("More"));
    }

    #[test]
    fn collapsible_component_parses() {
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "1", "channel_id": "2", "content": "", "flags": 32768,
            "author": {"id": "9", "username": "bot"},
            "timestamp": "2026-12-13T12:00:00+00:00",
            "components": [
                {"type": 24, "items": [
                    {"label": "Details", "description": "more info", "expanded": true,
                     "components": [{"type": 10, "content": "treasure"}]},
                    {"label": "Closed", "components": [{"type": 10, "content": "shut"}]}
                ]}
            ]
        }))
        .unwrap();
        let row = &message.components[0];
        assert_eq!(row.raw_type, 24);
        // Row items stay raw (gallery shares the key); the view parses
        // them as collapsible items for type-24 rows.
        let items: Vec<CollapsibleItem> =
            serde_json::from_value(serde_json::Value::Array(row.items.clone())).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].label, "Details");
        assert_eq!(items[0].description.as_deref(), Some("more info"));
        assert!(items[0].expanded);
        assert!(!items[1].expanded, "expanded defaults to false");
        assert_eq!(items[0].components[0].content.as_deref(), Some("treasure"));
    }

    #[test]
    fn legacy_action_rows_still_parse() {
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "1", "channel_id": "2", "content": "hi",
            "author": {"id": "9", "username": "bot"},
            "timestamp": "2026-12-13T12:00:00+00:00",
            "components": [
                {"type": 1, "components": [
                    {"type": 2, "style": 2, "label": "Click", "custom_id": "c1"},
                    {"type": 3, "custom_id": "s1", "placeholder": "Pick",
                     "options": [{"label": "One", "value": "one", "default": true}]}
                ]}
            ]
        }))
        .unwrap();
        let row = &message.components[0];
        assert_eq!(row.raw_type, 1);
        assert_eq!(row.components.len(), 2);
        assert_eq!(row.components[1].options[0].value, "one");
        assert!(row.components[1].options[0].default);
    }

    #[test]
    fn snowflake_is_parsed_from_string() {
        let user: User = serde_json::from_str(r#"{"id":"123456789012345678","username":"a"}"#).unwrap();
        assert_eq!(user.id, 123456789012345678);
    }

    #[test]
    fn stream_guild_comes_from_the_stream_key() {
        let guild = Stream { stream_key: "guild:10:11:12".into(), ..Default::default() };
        assert_eq!(guild.guild_id(), Some(10));
        let call = Stream { stream_key: "call:30:12".into(), ..Default::default() };
        assert_eq!(call.guild_id(), None);
        assert_eq!(guild.channel_id(), Some(11));
        assert_eq!(guild.owner_id(), Some(12));
        assert_eq!(call.channel_id(), Some(30));
        assert_eq!(call.owner_id(), Some(12));
    }

    #[test]
    fn rich_embed_fields_parse() {
        let embed: Embed = serde_json::from_str(
            r#"{"type":"rich","title":"T","color":3447003,
                "author":{"name":"GitHub","url":"https://github.com"},
                "provider":{"name":"Example"},
                "footer":{"text":"today","icon_url":"https://x/f.png"},
                "fields":[{"name":"Version","value":"2.0","inline":true},{"name":"Size","value":"4 MB"}],
                "image":{"url":"https://x/i.png","width":800,"height":400}}"#,
        )
        .unwrap();
        assert_eq!(embed.color, Some(3447003));
        assert_eq!(embed.author.unwrap().name, "GitHub");
        assert_eq!(embed.provider.unwrap().name.as_deref(), Some("Example"));
        assert_eq!(embed.fields.len(), 2);
        assert!(embed.fields[0].inline);
        assert!(!embed.fields[1].inline);
        assert_eq!(embed.footer.unwrap().text, "today");
        assert_eq!(embed.image.unwrap().width, Some(800));
    }

    #[test]
    fn channel_slowmode_parses() {
        let channel: Channel =
            serde_json::from_str(r#"{"id":"1","type":0,"guild_id":"9","rate_limit_per_user":30}"#).unwrap();
        assert_eq!(channel.rate_limit_per_user, 30);
        let plain: Channel = serde_json::from_str(r#"{"id":"1","type":0}"#).unwrap();
        assert_eq!(plain.rate_limit_per_user, 0);
    }

    #[test]
    fn guild_emojis_parse() {
        let guild: Guild = serde_json::from_str(
            r#"{"id":"10","name":"G","emojis":[
                {"id":"123","name":"party_wizard","animated":true},
                {"id":"124","name":"cat"},
                {"id":"125","name":"locked","available":false}
            ]}"#,
        )
        .unwrap();
        assert_eq!(guild.emojis.len(), 3);
        assert!(guild.emojis[0].animated);
        assert_eq!(guild.emojis[1].available, None);
        assert_eq!(guild.emojis[2].available, Some(false));
    }

    #[test]
    fn missing_optional_fields_are_tolerated() {
        let msg: Message =
            serde_json::from_str(r#"{"id":"1","channel_id":"2","content":"hi"}"#).unwrap();
        assert_eq!(msg.channel_id, 2);
        assert_eq!(msg.content, "hi");
        assert!(!msg.pending);
    }
}
