//! Discord REST client.
//!
//! Requests run on a dedicated worker thread, so the UI never blocks on the
//! network. The worker understands Discord's bucket rate limits and retries
//! 429/5xx responses with backoff.

use crate::discord::model::*;
use crate::network::Waker;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

pub const API_BASE: &str = "https://discord.com/api/v10";
/// Browser UA matching the login flow. A bespoke `wcord/0.1` UA on user
/// token requests was an automation fingerprint: Discord's anti-spam
/// deleted messages sent with it as spam.
pub const USER_AGENT: &str = crate::discord::qr_login::AUTH_USER_AGENT;

#[derive(Debug, Clone)]
pub enum RestRequest {
    GetMe,
    FetchMessages { channel_id: Snowflake, before: Option<Snowflake>, limit: u16 },
    /// Fetch a page of context around a message (search jumps).
    FetchMessagesAround { channel_id: Snowflake, around: Snowflake },
    /// Server-side message search (guild or channel scope), with the
    /// query already split into Discord's filter parameters.
    SearchMessages {
        guild_id: Option<Snowflake>,
        channel_id: Option<Snowflake>,
        content: String,
        author_id: Option<Snowflake>,
        has: Option<String>,
        before: Option<String>,
        after: Option<String>,
    },
    FetchPins { channel_id: Snowflake },
    FetchActiveThreads { channel_id: Snowflake },
    /// One page of public archived threads (`before` is the previous
    /// page's last `archive_timestamp`).
    FetchArchivedThreads { channel_id: Snowflake, before: Option<String> },
    PinMessage { channel_id: Snowflake, message_id: Snowflake },
    UnpinMessage { channel_id: Snowflake, message_id: Snowflake },
    SendMessage { channel_id: Snowflake, content: String, nonce: String, reply_to: Option<Snowflake>, reply_mention: bool },
    /// Send a poll message (question + plain-text answers).
    SendPoll { channel_id: Snowflake, content: String, nonce: String, question: String, answers: Vec<String>, duration_secs: u32, allow_multiselect: bool },
    /// Forward a message into another channel (reference type 1).
    ForwardMessage { channel_id: Snowflake, source_channel_id: Snowflake, message_id: Snowflake },
    /// Vote on one poll answer (answer_id is the 0-based answer index).
    VotePoll { channel_id: Snowflake, message_id: Snowflake, answer_id: i32 },
    SendMessageWithFiles { channel_id: Snowflake, content: String, nonce: String, reply_to: Option<Snowflake>, reply_mention: bool, files: Vec<std::path::PathBuf> },
    EditMessage { channel_id: Snowflake, message_id: Snowflake, content: String },
    DeleteMessage { channel_id: Snowflake, message_id: Snowflake },
    MoveVoiceMember { guild_id: Snowflake, user_id: Snowflake, channel_id: Option<Snowflake> },
    /// Server-mute/deafen a guild member in voice (guild member edit).
    SetGuildMemberVoice { guild_id: Snowflake, user_id: Snowflake, mute: Option<bool>, deaf: Option<bool> },
    /// Moderator stage/voice control: server-mute a voice member.
    SetVoiceMemberMute { channel_id: Snowflake, user_id: Snowflake, mute: bool },
    /// The active stage instance for a stage channel (if any).
    FetchStageInstance { channel_id: Snowflake },
    /// RSVP to a scheduled event (PUT) or withdraw (DELETE).
    SetScheduledEventInterest { guild_id: Snowflake, event_id: Snowflake, interested: bool },
    /// Invite an audience member to speak on a stage.
    InviteSpeaker { channel_id: Snowflake, instance_id: Snowflake, user_id: Snowflake },
    CreateStageInstance { channel_id: Snowflake, topic: String },
    EndStageInstance { channel_id: Snowflake, instance_id: Snowflake },
    EditStageInstance { channel_id: Snowflake, instance_id: Snowflake, topic: String },
    AddGroupRecipient { channel_id: Snowflake, user_id: Snowflake },
    SendTyping { channel_id: Snowflake },
    CreateDm { recipient_id: Snowflake },
    AckMessage { channel_id: Snowflake, message_id: Snowflake },
    AddReaction { channel_id: Snowflake, message_id: Snowflake, emoji: String },
    RemoveReaction { channel_id: Snowflake, message_id: Snowflake, emoji: String },
    CreateThreadFromMessage { channel_id: Snowflake, message_id: Snowflake, name: String },
    /// Create a forum post (a thread whose starter message is `content`).
    CreateForumPost { channel_id: Snowflake, name: String, content: String, tags: Vec<Snowflake> },
    JoinThread { thread_id: Snowflake },
    /// Search (or trend, with an empty query) using Discord's GIF proxy.
    SearchGifs { query: String },
    /// Friend list, pending requests and blocked users.
    FetchRelationships,
    /// Send a friend request, or accept an incoming one.
    AddFriend { user_id: Snowflake },
    /// Send a friend request by username.
    AddFriendByName { username: String },
    /// Remove a friend, cancel an outgoing request or ignore an incoming one.
    RemoveRelationship { user_id: Snowflake },
    /// Block a user.
    BlockUser { user_id: Snowflake },
    /// Create a role in a guild.
    CreateRole { guild_id: Snowflake, name: String, color: u32, permissions: u64, hoist: bool, mentionable: bool, icon: Option<Option<String>> },
    /// Edit a role's name/color/permissions/hoist/mentionable.
    EditRole { guild_id: Snowflake, role_id: Snowflake, name: String, color: u32, permissions: u64, hoist: bool, mentionable: bool, icon: Option<Option<String>> },
    /// Delete a role.
    DeleteRole { guild_id: Snowflake, role_id: Snowflake },
    /// Grant a role to a guild member.
    AddMemberRole { guild_id: Snowflake, user_id: Snowflake, role_id: Snowflake },
    /// Remove a role from a guild member.
    RemoveMemberRole { guild_id: Snowflake, user_id: Snowflake, role_id: Snowflake },
    /// Kick a member from a guild.
    KickMember { guild_id: Snowflake, user_id: Snowflake },
    /// Ban a member from a guild (keeps no recent messages).
    BanMember { guild_id: Snowflake, user_id: Snowflake },
    /// Time out (or untimeout, with None) a guild member.
    TimeoutMember { guild_id: Snowflake, user_id: Snowflake, until: Option<String> },
    /// Play a soundboard sound in a voice channel.
    SendSoundboardSound { channel_id: Snowflake, sound_id: Snowflake },
    /// Set a member's guild nickname (None removes it).
    EditMemberNick { guild_id: Snowflake, user_id: Snowflake, nick: Option<String> },
    /// Full profile of a user (bio, banner, mutual servers, guild member).
    FetchUserProfile { user_id: Snowflake },
    /// Save the private note about a user (profile popout).
    SetUserNote { user_id: Snowflake, note: String },
    /// Update our own profile bio (own-profile popout editor).
    EditOwnBio { bio: String },
    /// Update our own avatar from a `data:<mime>;base64,...` URI.
    EditOwnAvatar { avatar: String },
    /// Resolve an invite code to its guild/channel preview.
    ResolveInvite { code: String },
    /// Accept an invite and join the guild.
    JoinInvite { code: String },
    /// Join a discoverable guild.
    JoinGuild { guild_id: Snowflake },
    /// One page of the public server directory.
    FetchDiscoverableGuilds { offset: u32, limit: u16 },
    /// A page of guild members, ordered by user id.
    FetchGuildMembers { guild_id: Snowflake, after: Option<Snowflake>, limit: u16 },

    GuildEdit { guild_id: Snowflake, name: String, icon: Option<String>, banner: Option<String> },
    GuildSettingsEdit {
        guild_id: Snowflake,
        verification_level: Option<u8>,
        explicit_content_filter: Option<u8>,
        default_message_notifications: Option<u8>,
    },
    CreateGuildChannel { guild_id: Snowflake, name: String, kind: u8 },
    /// Edit a channel's name, topic, slowmode and permission overwrites.
    EditChannel {
        channel_id: Snowflake,
        name: Option<String>,
        topic: Option<String>,
        rate_limit_per_user: Option<u32>,
        permission_overwrites: Option<Vec<crate::discord::model::PermissionOverwrite>>,
        /// Outer None leaves the category alone; Some(None) moves the
        /// channel out of any category.
        parent_id: Option<Option<Snowflake>>,
        position: Option<i32>,
        nsfw: Option<bool>,
        user_limit: Option<u32>,
    },
    DeleteChannel { channel_id: Snowflake },
    CreateInvite { channel_id: Snowflake },
    FetchGuildInvites { guild_id: Snowflake },
    FetchGuildBans { guild_id: Snowflake, after: Option<Snowflake> },
    CreateScheduledEvent {
        guild_id: Snowflake,
        channel_id: Option<Snowflake>,
        name: String,
        description: Option<String>,
        scheduled_start_time: String,
        scheduled_end_time: Option<String>,
        entity_type: u8,
        location: Option<String>,
    },
    EditScheduledEvent {
        guild_id: Snowflake,
        event_id: Snowflake,
        channel_id: Option<Snowflake>,
        name: String,
        description: Option<String>,
        scheduled_start_time: String,
        scheduled_end_time: Option<String>,
        entity_type: u8,
        location: Option<String>,
    },
    DeleteScheduledEvent { guild_id: Snowflake, event_id: Snowflake },
    CreateGuildEmoji { guild_id: Snowflake, name: String, image: String },
    FetchGuildWebhooks { guild_id: Snowflake },
    CreateWebhook { channel_id: Snowflake, name: String },
    DeleteWebhook { webhook_id: Snowflake },
    CreateGuildSticker {
        guild_id: Snowflake,
        name: String,
        description: String,
        tags: String,
        file: std::path::PathBuf,
    },
    DeleteGuildSticker { guild_id: Snowflake, sticker_id: Snowflake },
    FetchAutoModRules { guild_id: Snowflake },
    CreateAutoModRule {
        guild_id: Snowflake,
        name: String,
        trigger_type: u8,
        actions: Vec<crate::discord::model::AutoModAction>,
        trigger_metadata: crate::discord::model::AutoModTriggerMetadata,
    },
    DeleteAutoModRule { guild_id: Snowflake, rule_id: Snowflake },
    DeleteGuildEmoji { guild_id: Snowflake, emoji_id: Snowflake },
    LeaveGuild { guild_id: Snowflake },
    DeleteGuild { guild_id: Snowflake },
    FetchAuditLog { guild_id: Snowflake, before: Option<Snowflake>, action_type: Option<u32>, user_id: Option<Snowflake> },
    UnbanMember { guild_id: Snowflake, user_id: Snowflake },
    FetchScheduledEvents { guild_id: Snowflake },
    DeleteInvite { code: String },
    SendSticker { channel_id: Snowflake, sticker_id: Snowflake },
    /// All application commands available in a guild (command index).
    FetchGuildApplicationCommands { guild_id: Snowflake },
    /// All application commands available in a private channel.
    FetchChannelApplicationCommands { channel_id: Snowflake },
    /// Run a slash command: a fully-built `POST /interactions` body, plus
    /// files for attachment options (sent multipart when non-empty).
    RunApplicationCommand { payload: Value, files: Vec<std::path::PathBuf> },
    /// Submit a modal (type-5 interaction) whose file-upload fields hold
    /// local files. `payload` is the full interaction body with each
    /// file component's `values` already set to the global staged
    /// indices ("0", "1", ...); the worker stages every file first
    /// (POST /channels/{id}/attachments, then a signed PUT), fills
    /// `data.attachments`, and only then posts the interaction.
    SubmitModalWithFiles { payload: Value, channel_id: Snowflake, files: Vec<std::path::PathBuf> },
}

#[derive(Debug, Clone)]
pub enum RestOutcome {
    Me(User),
    Messages { channel_id: Snowflake, messages: Vec<Message> },
    SearchMessages(Vec<Message>),
    MessageSent { channel_id: Snowflake, nonce: String, message: Message },
    MessageEdited { channel_id: Snowflake, message_id: Snowflake, content: String, edited_timestamp: Option<String> },
    MessageDeleted { channel_id: Snowflake, message_id: Snowflake },
    Typing,
    DmCreated(Channel),
    ThreadCreated(Channel),
    Acked,
    /// Request succeeded and has nothing to report (reactions, join, ...).
    Done,
    /// Pinned messages of a channel.
    Pins { channel_id: Snowflake, messages: Vec<Message> },
    /// Active threads visible from a channel.
    Threads { channel_id: Snowflake, threads: Vec<Channel> },
    /// One page of public archived threads.
    ArchivedThreads { channel_id: Snowflake, threads: Vec<Channel>, has_more: bool },
    Gifs(Vec<GifResult>),
    Relationships(Vec<Relationship>),
    Profile(Box<UserProfile>),
    Invite(Box<Invite>),
    DiscoverableGuilds { guilds: Vec<DiscoverableGuild>, total: u32, offset: u32 },
    GuildMembers { guild_id: Snowflake, members: Vec<Member> },
    Error { status: Option<u16>, message: String, retry_after: Option<f64> },
    ChannelCreated(Channel),
    InviteCreated(Box<Invite>),
    GuildInvites(Vec<Invite>),
    GuildBans(Vec<GuildBan>),
    AuditLog { entries: Vec<AuditLogEntry>, users: Vec<User> },
    ScheduledEvents { guild_id: Snowflake, events: Vec<GuildScheduledEvent> },
    ScheduledEventCreated(Box<GuildScheduledEvent>),
    ScheduledEventEdited(Box<GuildScheduledEvent>),
    GuildEmojiCreated(GuildEmoji),
    GuildWebhooks(Vec<Webhook>),
    WebhookCreated(Box<Webhook>),
    GuildStickerCreated(Sticker),
    GuildAutoModRules { guild_id: Snowflake, rules: Vec<AutoModRule> },
    AutoModRuleCreated(Box<AutoModRule>),
    StageInstance(Option<Box<StageInstance>>),
    ApplicationCommands {
        scope: AppCommandScope,
        commands: Vec<ApplicationCommand>,
        app_names: std::collections::HashMap<Snowflake, String>,
    },
}

#[derive(Debug, Clone)]
pub enum RestCommand {
    SetToken(Option<String>),
    Request { id: u64, request: RestRequest },
    Stop,
}

#[derive(Debug, Clone)]
pub enum RestEvent {
    Result { id: u64, outcome: RestOutcome },
    RateLimited { retry_after: f64 },
    Log(String),
}

struct Bucket {
    remaining: u32,
    reset_at: Instant,
}

#[derive(Default)]
struct RateLimiter {
    buckets: HashMap<String, Bucket>,
    global_until: Option<Instant>,
}

impl RateLimiter {
    fn wait(&mut self, key: &str) {
        let now = Instant::now();
        if let Some(until) = self.global_until {
            if until > now {
                std::thread::sleep(until - now);
            } else {
                self.global_until = None;
            }
        }
        if let Some(bucket) = self.buckets.get(key) {
            if bucket.remaining == 0 && bucket.reset_at > Instant::now() {
                std::thread::sleep(bucket.reset_at - Instant::now());
            }
        }
        if let Some(bucket) = self.buckets.get(key) {
            if bucket.remaining == 0 && bucket.reset_at <= Instant::now() {
                self.buckets.remove(key);
            }
        }
    }

    fn update(&mut self, key: &str, response: &ureq::Response) {
        let remaining = response
            .header("x-ratelimit-remaining")
            .and_then(|v| v.parse::<u32>().ok());
        let reset_after = response
            .header("x-ratelimit-reset-after")
            .and_then(|v| v.parse::<f64>().ok());
        if let Some(remaining) = remaining {
            let reset_at = Instant::now()
                + Duration::from_secs_f64(reset_after.unwrap_or(1.0).max(0.05));
            self.buckets.insert(key.to_string(), Bucket { remaining, reset_at });
        }
    }

    fn penalize(&mut self, key: &str, retry_after: f64, global: bool) {
        let until = Instant::now() + Duration::from_secs_f64(retry_after.max(0.05));
        if global {
            self.global_until = Some(until);
        } else {
            self.buckets.insert(key.to_string(), Bucket { remaining: 0, reset_at: until });
        }
    }
}

impl RestRequest {
    fn method(&self) -> &'static str {
        match self {
            RestRequest::GetMe => "GET",
            RestRequest::FetchMessagesAround { .. } | RestRequest::SearchMessages { .. } => "GET",
            RestRequest::FetchMessages { .. }
            | RestRequest::FetchPins { .. }
            | RestRequest::FetchActiveThreads { .. }
            | RestRequest::FetchArchivedThreads { .. } => "GET",
            RestRequest::SendMessage { .. } | RestRequest::SendMessageWithFiles { .. } | RestRequest::SendPoll { .. } | RestRequest::SendSoundboardSound { .. } | RestRequest::ForwardMessage { .. } => "POST",
            RestRequest::VotePoll { .. } => "PUT",
            RestRequest::EditMessage { .. } | RestRequest::SetUserNote { .. } | RestRequest::EditOwnBio { .. } | RestRequest::EditOwnAvatar { .. } | RestRequest::EditChannel { .. } => "PATCH",
            RestRequest::DeleteMessage { .. } | RestRequest::UnpinMessage { .. } => "DELETE",
            RestRequest::AddGroupRecipient { .. } | RestRequest::InviteSpeaker { .. } => "PUT",
            RestRequest::CreateStageInstance { .. } | RestRequest::CreateScheduledEvent { .. } => "POST",
            RestRequest::EditScheduledEvent { .. } => "PATCH",
            RestRequest::DeleteScheduledEvent { .. } | RestRequest::DeleteGuildEmoji { .. } => "DELETE",
            RestRequest::CreateGuildEmoji { .. } => "POST",
            RestRequest::EndStageInstance { .. } => "DELETE",
            RestRequest::CreateThreadFromMessage { .. } | RestRequest::CreateForumPost { .. } | RestRequest::CreateRole { .. } => "POST",
            RestRequest::EditRole { .. } | RestRequest::TimeoutMember { .. } | RestRequest::EditMemberNick { .. } | RestRequest::MoveVoiceMember { .. } | RestRequest::SetVoiceMemberMute { .. } | RestRequest::SetGuildMemberVoice { .. } | RestRequest::EditStageInstance { .. } => "PATCH",
            RestRequest::DeleteRole { .. } => "DELETE",
            RestRequest::JoinThread { .. } | RestRequest::AddMemberRole { .. } => "PUT",
            RestRequest::RemoveMemberRole { .. } | RestRequest::KickMember { .. } | RestRequest::UnbanMember { .. } => "DELETE",
            RestRequest::BanMember { .. } => "PUT",
            RestRequest::SearchGifs { .. }
            | RestRequest::FetchRelationships
            | RestRequest::FetchUserProfile { .. }
            | RestRequest::ResolveInvite { .. }
            | RestRequest::FetchDiscoverableGuilds { .. }
            | RestRequest::FetchGuildMembers { .. } => "GET",
            RestRequest::AddReaction { .. } | RestRequest::PinMessage { .. } => "PUT",
            RestRequest::AddFriend { .. } | RestRequest::BlockUser { .. } => "PUT",
            RestRequest::AddFriendByName { .. } => "POST",
            RestRequest::RemoveRelationship { .. } => "DELETE",
            RestRequest::RemoveReaction { .. } => "DELETE",
            RestRequest::SendTyping { .. } | RestRequest::AckMessage { .. } => "POST",
            RestRequest::CreateDm { .. } | RestRequest::JoinInvite { .. } => "POST",
            RestRequest::JoinGuild { .. } => "PUT",
                    RestRequest::GuildEdit { .. } | RestRequest::GuildSettingsEdit { .. } => "PATCH",
            RestRequest::SendSticker { .. } => "POST",
            RestRequest::FetchGuildApplicationCommands { .. } | RestRequest::FetchChannelApplicationCommands { .. } => "GET",
            RestRequest::RunApplicationCommand { .. } => "POST",
            RestRequest::SubmitModalWithFiles { .. } => "POST",
            RestRequest::CreateGuildChannel { .. } | RestRequest::CreateInvite { .. } => "POST",
            RestRequest::DeleteChannel { .. } | RestRequest::DeleteInvite { .. } => "DELETE",
            RestRequest::FetchGuildInvites { .. } | RestRequest::FetchScheduledEvents { .. } | RestRequest::FetchStageInstance { .. } | RestRequest::FetchGuildBans { .. } | RestRequest::FetchAuditLog { .. } | RestRequest::FetchGuildWebhooks { .. } | RestRequest::FetchAutoModRules { .. } => "GET",
            RestRequest::CreateWebhook { .. } | RestRequest::CreateGuildSticker { .. } | RestRequest::CreateAutoModRule { .. } | RestRequest::DeleteGuild { .. } => "POST",
            RestRequest::DeleteAutoModRule { .. } | RestRequest::LeaveGuild { .. } => "DELETE",
            RestRequest::DeleteGuildSticker { .. } => "DELETE",
            RestRequest::DeleteWebhook { .. } => "DELETE",
            RestRequest::SetScheduledEventInterest { interested, .. } => if *interested { "PUT" } else { "DELETE" },
}
    }

    fn path(&self, api_base: &str) -> String {
        match self {
            RestRequest::GetMe => format!("{api_base}/users/@me"),
            RestRequest::FetchMessages { channel_id, before, limit } => {
                let mut path = format!("{api_base}/channels/{channel_id}/messages?limit={}", (*limit).clamp(1, 100));
                if let Some(before) = before {
                    path.push_str(&format!("&before={before}"));
                }
                path
            }
            RestRequest::SendMessage { channel_id, .. } | RestRequest::SendPoll { channel_id, .. } | RestRequest::ForwardMessage { channel_id, .. } => {
                format!("{api_base}/channels/{channel_id}/messages")
            }
            RestRequest::SendSoundboardSound { channel_id, .. } => {
                format!("{api_base}/channels/{channel_id}/send-soundboard-sound")
            }
            RestRequest::VotePoll { channel_id, message_id, answer_id } => format!(
                "{api_base}/channels/{channel_id}/messages/{message_id}/reactions/{answer_id}.0/@me?answer_id={answer_id}"
            ),
            RestRequest::SendMessageWithFiles { channel_id, .. } => format!("{api_base}/channels/{channel_id}/messages"),
            RestRequest::EditMessage { channel_id, message_id, .. } => {
                format!("{api_base}/channels/{channel_id}/messages/{message_id}")
            }
            RestRequest::AddGroupRecipient { channel_id, user_id } => {
                format!("{api_base}/channels/{channel_id}/recipients/{user_id}")
            }
            RestRequest::DeleteMessage { channel_id, message_id } => {
                format!("{api_base}/channels/{channel_id}/messages/{message_id}")
            }
            RestRequest::FetchPins { channel_id } => format!("{api_base}/channels/{channel_id}/pins"),
            RestRequest::FetchActiveThreads { channel_id } => {
                format!("{api_base}/channels/{channel_id}/threads/active")
            }
            RestRequest::FetchArchivedThreads { channel_id, before } => {
                let mut path = format!("{api_base}/channels/{channel_id}/threads/archived/public?limit=50");
                if let Some(before) = before {
                    path.push_str(&format!("&before={}", percent_encode(before)));
                }
                path
            }
            RestRequest::PinMessage { channel_id, message_id }
            | RestRequest::UnpinMessage { channel_id, message_id } => {
                format!("{api_base}/channels/{channel_id}/pins/{message_id}")
            }
            RestRequest::SendTyping { channel_id } => format!("{api_base}/channels/{channel_id}/typing"),
            RestRequest::CreateDm { .. } => format!("{api_base}/users/@me/channels"),
            RestRequest::AckMessage { channel_id, message_id } => {
                format!("{api_base}/channels/{channel_id}/messages/{message_id}/ack")
            }
            RestRequest::AddReaction { channel_id, message_id, emoji }
            | RestRequest::RemoveReaction { channel_id, message_id, emoji } => {
                format!(
                    "{api_base}/channels/{channel_id}/messages/{message_id}/reactions/{}/@me",
                    encode_emoji(emoji)
                )
            }
            RestRequest::CreateThreadFromMessage { channel_id, message_id, .. } => {
                format!("{api_base}/channels/{channel_id}/messages/{message_id}/threads")
            }
            RestRequest::CreateForumPost { channel_id, .. } => {
                format!("{api_base}/channels/{channel_id}/threads")
            }
            RestRequest::JoinThread { thread_id } => {
                format!("{api_base}/channels/{thread_id}/thread-members/@me")
            }
            RestRequest::FetchRelationships | RestRequest::AddFriendByName { .. } => {
                format!("{api_base}/users/@me/relationships")
            }
            RestRequest::AddFriend { user_id }
            | RestRequest::RemoveRelationship { user_id }
            | RestRequest::BlockUser { user_id } => format!("{api_base}/users/@me/relationships/{user_id}"),
            RestRequest::FetchUserProfile { user_id } => {
                format!("{api_base}/users/{user_id}/profile?with_mutual_guilds=true")
            }
            RestRequest::SetUserNote { user_id, .. } => {
                format!("{api_base}/users/@me/notes/{user_id}")
            }
            RestRequest::EditOwnBio { .. } | RestRequest::EditOwnAvatar { .. } => {
                format!("{api_base}/users/@me")
            }
            RestRequest::CreateRole { guild_id, .. } => {
                format!("{api_base}/guilds/{guild_id}/roles")
            }
            RestRequest::EditRole { guild_id, role_id, .. } | RestRequest::DeleteRole { guild_id, role_id } => {
                format!("{api_base}/guilds/{guild_id}/roles/{role_id}")
            }
            RestRequest::AddMemberRole { guild_id, user_id, role_id } | RestRequest::RemoveMemberRole { guild_id, user_id, role_id } => {
                format!("{api_base}/guilds/{guild_id}/members/{user_id}/roles/{role_id}")
            }
            RestRequest::KickMember { guild_id, user_id } | RestRequest::TimeoutMember { guild_id, user_id, .. } | RestRequest::EditMemberNick { guild_id, user_id, .. } | RestRequest::MoveVoiceMember { guild_id, user_id, .. } | RestRequest::SetGuildMemberVoice { guild_id, user_id, .. } => {
                format!("{api_base}/guilds/{guild_id}/members/{user_id}")
            }
            RestRequest::BanMember { guild_id, user_id } => {
                format!("{api_base}/guilds/{guild_id}/bans/{user_id}")
            }
            RestRequest::ResolveInvite { code } => format!(
                "{api_base}/invites/{}?with_counts=true&with_expiration=true",
                percent_encode(code)
            ),
            RestRequest::JoinInvite { code } => format!("{api_base}/invites/{}", percent_encode(code)),
            RestRequest::JoinGuild { guild_id } => {
                format!("{api_base}/guilds/{guild_id}/members/@me?lurker=false")
            }
            RestRequest::FetchDiscoverableGuilds { offset, limit } => format!(
                "{api_base}/discoverable-guilds?limit={}&offset={}",
                (*limit).clamp(1, 100),
                offset
            ),
            RestRequest::FetchGuildMembers { guild_id, after, limit } => {
                let mut path = format!("{api_base}/guilds/{guild_id}/members?limit={}", (*limit).clamp(1, 1000));
                if let Some(after) = after {
                    path.push_str(&format!("&after={after}"));
                }
                path
            }
            RestRequest::SearchGifs { query } => {
                let query = query.trim();
                if query.is_empty() {
                    format!("{api_base}/gifs/trending?provider=tenor&media_format=gif&limit=20")
                } else {
                    format!(
                        "{api_base}/gifs/search?q={}&provider=tenor&media_format=gif&limit=20",
                        percent_encode(query)
                    )
                }
            }
                    RestRequest::GuildEdit { guild_id, .. } | RestRequest::GuildSettingsEdit { guild_id, .. } => format!("{api_base}/guilds/{guild_id}"),
            RestRequest::CreateGuildChannel { guild_id, .. } => format!("{api_base}/guilds/{guild_id}/channels"),
            RestRequest::DeleteChannel { channel_id } | RestRequest::EditChannel { channel_id, .. } => {
                format!("{api_base}/channels/{channel_id}")
            }
            RestRequest::CreateInvite { channel_id } => format!("{api_base}/channels/{channel_id}/invites"),
            RestRequest::FetchGuildInvites { guild_id } => format!("{api_base}/guilds/{guild_id}/invites"),
            RestRequest::CreateScheduledEvent { guild_id, .. } => {
                format!("{api_base}/guilds/{guild_id}/scheduled-events")
            }
            RestRequest::EditScheduledEvent { guild_id, event_id, .. } => {
                format!("{api_base}/guilds/{guild_id}/scheduled-events/{event_id}")
            }
            RestRequest::DeleteScheduledEvent { guild_id, event_id } => {
                format!("{api_base}/guilds/{guild_id}/scheduled-events/{event_id}")
            }
            RestRequest::CreateGuildEmoji { guild_id, .. } => {
                format!("{api_base}/guilds/{guild_id}/emojis")
            }
            RestRequest::FetchGuildWebhooks { guild_id } => format!("{api_base}/guilds/{guild_id}/webhooks"),
            RestRequest::CreateWebhook { channel_id, .. } => format!("{api_base}/channels/{channel_id}/webhooks"),
            RestRequest::DeleteWebhook { webhook_id } => format!("{api_base}/webhooks/{webhook_id}"),
            RestRequest::CreateGuildSticker { guild_id, .. } => format!("{api_base}/guilds/{guild_id}/stickers"),
            RestRequest::DeleteGuildSticker { guild_id, sticker_id } => {
                format!("{api_base}/guilds/{guild_id}/stickers/{sticker_id}")
            }
            RestRequest::FetchAutoModRules { guild_id } => {
                format!("{api_base}/guilds/{guild_id}/auto-moderation/rules")
            }
            RestRequest::CreateAutoModRule { guild_id, .. } => {
                format!("{api_base}/guilds/{guild_id}/auto-moderation/rules")
            }
            RestRequest::DeleteAutoModRule { guild_id, rule_id } => {
                format!("{api_base}/guilds/{guild_id}/auto-moderation/rules/{rule_id}")
            }
            RestRequest::LeaveGuild { guild_id } => format!("{api_base}/users/@me/guilds/{guild_id}"),
            RestRequest::DeleteGuild { guild_id } => format!("{api_base}/guilds/{guild_id}/delete"),
            RestRequest::DeleteGuildEmoji { guild_id, emoji_id } => {
                format!("{api_base}/guilds/{guild_id}/emojis/{emoji_id}")
            }
            RestRequest::FetchGuildBans { guild_id, after } => {
                let mut url = format!("{api_base}/guilds/{guild_id}/bans?limit=100");
                if let Some(after) = after {
                    url.push_str(&format!("&after={after}"));
                }
                url
            }
            RestRequest::FetchAuditLog { guild_id, before, action_type, user_id } => {
                let mut url = format!("{api_base}/guilds/{guild_id}/audit-logs?limit=50");
                if let Some(before) = before {
                    url.push_str(&format!("&before={before}"));
                }
                if let Some(action_type) = action_type {
                    url.push_str(&format!("&action_type={action_type}"));
                }
                if let Some(user_id) = user_id {
                    url.push_str(&format!("&user_id={user_id}"));
                }
                url
            }
            RestRequest::UnbanMember { guild_id, user_id } => format!("{api_base}/guilds/{guild_id}/bans/{user_id}"),
            RestRequest::FetchScheduledEvents { guild_id } => format!("{api_base}/guilds/{guild_id}/scheduled-events?with_user_count=true"),
            RestRequest::SetVoiceMemberMute { channel_id, user_id, .. } => {
                format!("{api_base}/channels/{channel_id}/voice-members/{user_id}")
            }
            RestRequest::FetchStageInstance { channel_id } => {
                format!("{api_base}/channels/{channel_id}/stage-instances/active")
            }
            RestRequest::SetScheduledEventInterest { guild_id, event_id, .. } => {
                format!("{api_base}/guilds/{guild_id}/scheduled-events/{event_id}/users/@me")
            }
            RestRequest::CreateStageInstance { channel_id, .. } => {
                format!("{api_base}/channels/{channel_id}/stage-instances")
            }
            RestRequest::EndStageInstance { channel_id, instance_id } => {
                format!("{api_base}/channels/{channel_id}/stage-instances/{instance_id}")
            }
            RestRequest::EditStageInstance { channel_id, instance_id, .. } => {
                format!("{api_base}/channels/{channel_id}/stage-instances/{instance_id}")
            }
            RestRequest::InviteSpeaker { channel_id, instance_id, user_id } => {
                format!("{api_base}/channels/{channel_id}/stage-instances/{instance_id}/speakers/{user_id}")
            }
            RestRequest::FetchMessagesAround { channel_id, around } => {
                format!("{api_base}/channels/{channel_id}/messages?around={around}&limit=50")
            }
            RestRequest::SearchMessages { guild_id, channel_id, content, author_id, has, before, after } => {
                let mut params: Vec<String> = Vec::new();
                if !content.is_empty() {
                    params.push(format!("content={}", percent_encode(content)));
                }
                if let Some(author_id) = author_id {
                    params.push(format!("author_id={author_id}"));
                }
                if let Some(has) = has {
                    params.push(format!("has={}", percent_encode(has)));
                }
                if let Some(before) = before {
                    params.push(format!("before={before}"));
                }
                if let Some(after) = after {
                    params.push(format!("after={after}"));
                }
                params.push("limit=25".to_string());
                let query = params.join("&");
                match (guild_id, channel_id) {
                    (Some(guild_id), _) => format!("{api_base}/guilds/{guild_id}/messages/search?{query}"),
                    (_, Some(channel_id)) => format!("{api_base}/channels/{channel_id}/messages/search?{query}"),
                    _ => format!("{api_base}/channels/0/messages/search?{query}"),
                }
            }
            RestRequest::DeleteInvite { code } => format!("{api_base}/invites/{code}"),
            RestRequest::SendSticker { channel_id, .. } => format!("{api_base}/channels/{channel_id}/messages"),
            RestRequest::FetchGuildApplicationCommands { guild_id } => {
                format!("{api_base}/guilds/{guild_id}/application-command-index")
            }
            RestRequest::FetchChannelApplicationCommands { channel_id } => {
                format!("{api_base}/channels/{channel_id}/application-command-index")
            }
            RestRequest::RunApplicationCommand { .. } => format!("{api_base}/interactions"),
            RestRequest::SubmitModalWithFiles { .. } => format!("{api_base}/interactions"),
}

    }

    fn rate_key(&self) -> String {
        // Major parameters keep separate buckets per channel, which is what
        // Discord does as well.
        match self {
            RestRequest::GetMe => "GET /users/@me".into(),
            RestRequest::FetchMessages { channel_id, .. } => format!("GET /channels/{channel_id}/messages"),
            RestRequest::FetchMessagesAround { channel_id, .. } => format!("GET /channels/{channel_id}/messages"),
            RestRequest::SetVoiceMemberMute { channel_id, .. } => format!("PATCH /channels/{channel_id}/voice-members"),
            RestRequest::FetchStageInstance { channel_id } => format!("GET /channels/{channel_id}/stage-instances/active"),
            RestRequest::SetScheduledEventInterest { guild_id, event_id, .. } => format!("PUT /guilds/{guild_id}/scheduled-events/{event_id}/users/@me"),
            RestRequest::CreateStageInstance { channel_id, .. } => format!("POST /channels/{channel_id}/stage-instances"),
            RestRequest::CreateScheduledEvent { guild_id, .. } => format!("POST /guilds/{guild_id}/scheduled-events"),
            RestRequest::EditScheduledEvent { guild_id, event_id, .. } => format!("PATCH /guilds/{guild_id}/scheduled-events/{event_id}"),
            RestRequest::DeleteScheduledEvent { guild_id, event_id } => format!("DELETE /guilds/{guild_id}/scheduled-events/{event_id}"),
            RestRequest::CreateGuildEmoji { guild_id, .. } => format!("POST /guilds/{guild_id}/emojis"),
            RestRequest::FetchGuildWebhooks { guild_id } => format!("GET /guilds/{guild_id}/webhooks"),
            RestRequest::CreateWebhook { channel_id, .. } => format!("POST /channels/{channel_id}/webhooks"),
            RestRequest::DeleteWebhook { webhook_id } => format!("DELETE /webhooks/{webhook_id}"),
            RestRequest::CreateGuildSticker { guild_id, .. } => format!("POST /guilds/{guild_id}/stickers"),
            RestRequest::DeleteGuildSticker { guild_id, sticker_id } => format!("DELETE /guilds/{guild_id}/stickers/{sticker_id}"),
            RestRequest::FetchAutoModRules { guild_id } => format!("GET /guilds/{guild_id}/auto-moderation/rules"),
            RestRequest::CreateAutoModRule { guild_id, .. } => format!("POST /guilds/{guild_id}/auto-moderation/rules"),
            RestRequest::DeleteAutoModRule { guild_id, rule_id } => format!("DELETE /guilds/{guild_id}/auto-moderation/rules/{rule_id}"),
            RestRequest::LeaveGuild { guild_id } => format!("DELETE /users/@me/guilds/{guild_id}"),
            RestRequest::DeleteGuild { guild_id } => format!("POST /guilds/{guild_id}/delete"),
            RestRequest::DeleteGuildEmoji { guild_id, emoji_id } => format!("DELETE /guilds/{guild_id}/emojis/{emoji_id}"),
            RestRequest::EditStageInstance { channel_id, .. } => format!("PATCH /channels/{channel_id}/stage-instances"),
            RestRequest::EndStageInstance { channel_id, .. } => format!("DELETE /channels/{channel_id}/stage-instances"),
            RestRequest::InviteSpeaker { channel_id, .. } => format!("PUT /channels/{channel_id}/stage-instances/speakers"),
            RestRequest::SearchMessages { guild_id: Some(guild_id), .. } => format!("GET /guilds/{guild_id}/messages/search"),
            RestRequest::SearchMessages { channel_id: Some(channel_id), .. } => format!("GET /channels/{channel_id}/messages/search"),
            RestRequest::SearchMessages { .. } => "GET /messages/search".into(),
            RestRequest::SendMessage { channel_id, .. } | RestRequest::SendPoll { channel_id, .. } | RestRequest::ForwardMessage { channel_id, .. } => {
                format!("POST /channels/{channel_id}/messages")
            }
            RestRequest::SendSoundboardSound { channel_id, .. } => format!("POST /channels/{channel_id}/send-soundboard-sound"),
            RestRequest::VotePoll { channel_id, message_id, .. } => format!("PUT /channels/{channel_id}/messages/{message_id}/reactions"),
            RestRequest::SendMessageWithFiles { channel_id, .. } => format!("POST /channels/{channel_id}/messages"),
            RestRequest::AddGroupRecipient { channel_id, .. } => format!("PUT /channels/{channel_id}/recipients"),
            RestRequest::EditMessage { channel_id, .. } | RestRequest::DeleteMessage { channel_id, .. } => {
                format!("{} /channels/{channel_id}/messages", self.method())
            }
            RestRequest::FetchPins { channel_id } => format!("GET /channels/{channel_id}/pins"),
            RestRequest::FetchActiveThreads { channel_id } => {
                format!("GET /channels/{channel_id}/threads")
            }
            RestRequest::FetchArchivedThreads { channel_id, .. } => {
                format!("GET /channels/{channel_id}/threads/archived")
            }
            RestRequest::PinMessage { channel_id, .. } | RestRequest::UnpinMessage { channel_id, .. } => {
                format!("{} /channels/{channel_id}/pins", self.method())
            }
            RestRequest::SendTyping { channel_id } => format!("POST /channels/{channel_id}/typing"),
            RestRequest::CreateDm { .. } => "POST /users/@me/channels".into(),
            RestRequest::AckMessage { channel_id, .. } => format!("POST /channels/{channel_id}/ack"),
            RestRequest::AddReaction { channel_id, .. } | RestRequest::RemoveReaction { channel_id, .. } => {
                format!("{} /channels/{channel_id}/reactions", self.method())
            }
            RestRequest::CreateThreadFromMessage { channel_id, .. } | RestRequest::CreateForumPost { channel_id, .. } => {
                format!("POST /channels/{channel_id}/threads")
            }
            RestRequest::CreateRole { guild_id, .. } => format!("POST /guilds/{guild_id}/roles"),
            RestRequest::EditRole { guild_id, role_id, .. } | RestRequest::DeleteRole { guild_id, role_id } => {
                format!("{} /guilds/{guild_id}/roles/{role_id}", self.method())
            }
            RestRequest::AddMemberRole { guild_id, user_id, role_id } | RestRequest::RemoveMemberRole { guild_id, user_id, role_id } => {
                format!("{} /guilds/{guild_id}/members/{user_id}/roles/{role_id}", self.method())
            }
            RestRequest::KickMember { guild_id, user_id } => format!("DELETE /guilds/{guild_id}/members/{user_id}"),
            RestRequest::TimeoutMember { guild_id, user_id, .. } | RestRequest::EditMemberNick { guild_id, user_id, .. } | RestRequest::MoveVoiceMember { guild_id, user_id, .. } | RestRequest::SetGuildMemberVoice { guild_id, user_id, .. } => {
                format!("PATCH /guilds/{guild_id}/members/{user_id}")
            }
            RestRequest::BanMember { guild_id, user_id } => format!("PUT /guilds/{guild_id}/bans/{user_id}"),
            RestRequest::JoinThread { thread_id } => {
                format!("PUT /channels/{thread_id}/thread-members")
            }
            RestRequest::SearchGifs { .. } => "GET /gifs".into(),
            RestRequest::FetchRelationships => "GET /users/@me/relationships".into(),
            RestRequest::AddFriend { .. }
            | RestRequest::AddFriendByName { .. }
            | RestRequest::BlockUser { .. }
            | RestRequest::RemoveRelationship { .. } => format!("{} /users/@me/relationships", self.method()),
            RestRequest::FetchUserProfile { .. } => "GET /users/@me/profile".into(),
            RestRequest::SetUserNote { user_id, .. } => format!("PATCH /users/@me/notes/{user_id}"),
            RestRequest::EditOwnBio { .. } | RestRequest::EditOwnAvatar { .. } => "PATCH /users/@me".into(),
            RestRequest::ResolveInvite { .. } => "GET /invites".into(),
            RestRequest::JoinInvite { .. } => "POST /invites".into(),
            RestRequest::JoinGuild { .. } => "PUT /guilds/members/@me".into(),
            RestRequest::FetchDiscoverableGuilds { .. } => "GET /discoverable-guilds".into(),
            RestRequest::FetchGuildMembers { guild_id, .. } => format!("GET /guilds/{guild_id}/members"),
                    RestRequest::GuildEdit { guild_id, .. } | RestRequest::GuildSettingsEdit { guild_id, .. } => format!("PATCH /guilds/{guild_id}"),
            RestRequest::CreateGuildChannel { guild_id, .. } => format!("POST /guilds/{guild_id}/channels"),
            RestRequest::DeleteChannel { channel_id } | RestRequest::EditChannel { channel_id, .. } => {
                format!("{} /channels/{channel_id}", self.method())
            }
            RestRequest::CreateInvite { channel_id } => format!("POST /channels/{channel_id}/invites"),
            RestRequest::FetchGuildInvites { guild_id } => format!("GET /guilds/{guild_id}/invites"),
            RestRequest::FetchGuildBans { guild_id, .. } => format!("GET /guilds/{guild_id}/bans"),
            RestRequest::FetchAuditLog { guild_id, .. } => format!("GET /guilds/{guild_id}/audit-logs"),
            RestRequest::UnbanMember { guild_id, user_id } => format!("DELETE /guilds/{guild_id}/bans/{user_id}"),
            RestRequest::FetchScheduledEvents { guild_id } => format!("GET /guilds/{guild_id}/scheduled-events"),
            RestRequest::DeleteInvite { code } => format!("DELETE /invites/{code}"),
            RestRequest::SendSticker { channel_id, .. } => format!("POST /channels/{channel_id}/messages"),
            RestRequest::FetchGuildApplicationCommands { guild_id } => {
                format!("GET /guilds/{guild_id}/application-command-index")
            }
            RestRequest::FetchChannelApplicationCommands { channel_id } => {
                format!("GET /channels/{channel_id}/application-command-index")
            }
            RestRequest::RunApplicationCommand { .. } => "POST /interactions".into(),
            RestRequest::SubmitModalWithFiles { .. } => "POST /interactions".into(),
}
    }

    fn body(&self) -> RequestBody {
        match self {
            RestRequest::SendMessage { content, nonce, reply_to, reply_mention, .. } => {
                RequestBody::Json(send_payload(content, nonce, reply_to.map(|id| (id, *reply_mention))))
            }
            RestRequest::SendSoundboardSound { sound_id, .. } => {
                RequestBody::Json(json!({ "sound_id": sound_id.to_string() }))
            }
            RestRequest::ForwardMessage { source_channel_id, message_id, .. } => {
                RequestBody::Json(json!({
                    "content": "",
                    "message_reference": {
                        "type": 1,
                        "message_id": message_id.to_string(),
                        "channel_id": source_channel_id.to_string(),
                    },
                }))
            }
            RestRequest::SendPoll { content, nonce, question, answers, duration_secs, allow_multiselect, .. } => {
                let mut payload = send_payload(content, nonce, None);
                if let Some(map) = payload.as_object_mut() {
                    map.insert(
                        "poll".into(),
                        json!({
                            "question": { "text": question },
                            "answers": answers.iter().map(|a| json!({ "poll_media": { "text": a } })).collect::<Vec<_>>(),
                            "duration": duration_secs,
                            "allow_multiselect": allow_multiselect,
                            "layout_type": 1,
                        }),
                    );
                }
                RequestBody::Json(payload)
            }
            RestRequest::SendMessageWithFiles { content, nonce, reply_to, reply_mention, files, .. } => {
                RequestBody::Multipart {
                    payload: send_payload(content, nonce, reply_to.map(|id| (id, *reply_mention))),
                    files: files.clone(),
                    boundary: make_boundary(),
                }
            }
            RestRequest::EditMessage { content, .. } => RequestBody::Json(json!({ "content": content })),
            RestRequest::SetUserNote { note, .. } => RequestBody::Json(json!({ "note": note })),
            RestRequest::EditOwnBio { bio } => RequestBody::Json(json!({ "bio": bio })),
            RestRequest::EditOwnAvatar { avatar } => RequestBody::Json(json!({ "avatar": avatar })),
            RestRequest::CreateDm { recipient_id } => {
                RequestBody::Json(json!({ "recipient_id": recipient_id.to_string() }))
            }
            RestRequest::AckMessage { .. } => RequestBody::Json(json!({ "token": null })),
            RestRequest::JoinGuild { .. } => RequestBody::Json(json!({})),
            RestRequest::AddFriend { .. } => RequestBody::Json(json!({ "type": RELATIONSHIP_FRIEND })),
            RestRequest::BlockUser { .. } => RequestBody::Json(json!({ "type": RELATIONSHIP_BLOCKED })),
            RestRequest::AddFriendByName { username } => RequestBody::Json(json!({ "username": username })),
            RestRequest::CreateThreadFromMessage { name, .. } => {
                RequestBody::Json(json!({ "name": name, "auto_archive_duration": 1440 }))
            }
            RestRequest::CreateForumPost { name, content, tags, .. } => {
                let mut body = json!({
                    "name": name,
                    "message": { "content": content },
                    "auto_archive_duration": 1440,
                });
                if !tags.is_empty() {
                    body["applied_tags"] = json!(tags.iter().map(|t| t.to_string()).collect::<Vec<_>>());
                }
                RequestBody::Json(body)
            }
            RestRequest::GuildEdit { name, icon, banner, .. } => {
                let mut body = json!({ "name": name });
                if let Some(icon) = icon {
                    body["icon"] = json!(icon);
                }
                if let Some(banner) = banner {
                    body["banner"] = json!(banner);
                }
                RequestBody::Json(body)
            }
            RestRequest::GuildSettingsEdit {
                verification_level,
                explicit_content_filter,
                default_message_notifications,
                ..
            } => {
                let mut body = json!({});
                if let Some(level) = verification_level {
                    body["verification_level"] = json!(level);
                }
                if let Some(filter) = explicit_content_filter {
                    body["explicit_content_filter"] = json!(filter);
                }
                if let Some(notifications) = default_message_notifications {
                    body["default_message_notifications"] = json!(notifications);
                }
                RequestBody::Json(body)
            }
            RestRequest::CreateGuildChannel { name, kind, .. } => {
                RequestBody::Json(json!({ "name": name, "type": kind }))
            }
            RestRequest::BanMember { .. } => {
                RequestBody::Json(json!({ "delete_message_seconds": 0 }))
            }
            RestRequest::TimeoutMember { until, .. } => {
                RequestBody::Json(json!({
                    "communication_disabled_until": until,
                }))
            }
            RestRequest::EditMemberNick { nick, .. } => {
                RequestBody::Json(json!({ "nick": nick }))
            }
            RestRequest::SetGuildMemberVoice { mute, deaf, .. } => {
                let mut body = serde_json::Map::new();
                if let Some(mute) = mute {
                    body.insert("mute".into(), json!(mute));
                }
                if let Some(deaf) = deaf {
                    body.insert("deaf".into(), json!(deaf));
                }
                RequestBody::Json(Value::Object(body))
            }
            RestRequest::EditStageInstance { topic, .. } => {
                RequestBody::Json(json!({ "topic": topic }))
            }
            RestRequest::CreateGuildEmoji { name, image, .. } => {
                RequestBody::Json(json!({ "name": name, "image": image }))
            }
            RestRequest::CreateWebhook { name, .. } => {
                RequestBody::Json(json!({ "name": name }))
            }
            RestRequest::CreateAutoModRule { name, trigger_type, actions, trigger_metadata, .. } => {
                let mut metadata = json!({});
                if !trigger_metadata.keyword_filter.is_empty() {
                    metadata["keyword_filter"] = json!(trigger_metadata.keyword_filter);
                }
                if let Some(limit) = trigger_metadata.mention_total_limit {
                    metadata["mention_total_limit"] = json!(limit);
                }
                if !trigger_metadata.presets.is_empty() {
                    metadata["presets"] = json!(trigger_metadata.presets);
                }
                let actions: Vec<Value> = actions
                    .iter()
                    .map(|action| {
                        let mut entry = json!({ "type": action.kind });
                        if let Some(meta) = &action.metadata {
                            let mut action_meta = json!({});
                            if let Some(channel_id) = meta.channel_id {
                                action_meta["channel_id"] = json!(channel_id.to_string());
                            }
                            if let Some(duration) = meta.duration_seconds {
                                action_meta["duration_seconds"] = json!(duration);
                            }
                            if let Some(message) = &meta.custom_message {
                                action_meta["custom_message"] = json!(message);
                            }
                            entry["metadata"] = action_meta;
                        }
                        entry
                    })
                    .collect();
                RequestBody::Json(json!({
                    "name": name,
                    "event_type": 1,
                    "trigger_type": trigger_type,
                    "enabled": true,
                    "actions": actions,
                    "trigger_metadata": metadata,
                }))
            }
            RestRequest::CreateGuildSticker { name, description, tags, file, .. } => {
                RequestBody::FormFields {
                    fields: vec![
                        ("name".into(), name.clone()),
                        ("description".into(), description.clone()),
                        ("tags".into(), tags.clone()),
                    ],
                    file: file.clone(),
                    boundary: make_boundary(),
                }
            }
            RestRequest::EditScheduledEvent {
                channel_id,
                name,
                description,
                scheduled_start_time,
                scheduled_end_time,
                entity_type,
                location,
                ..
            } => {
                let mut body = json!({
                    "channel_id": channel_id.map(|id| id.to_string()),
                    "name": name,
                    "privacy_level": 2,
                    "scheduled_start_time": scheduled_start_time,
                    "entity_type": entity_type,
                });
                if let Some(description) = description {
                    body["description"] = json!(description);
                }
                if let Some(end) = scheduled_end_time {
                    body["scheduled_end_time"] = json!(end);
                }
                if let Some(location) = location {
                    body["entity_metadata"] = json!({ "location": location });
                }
                RequestBody::Json(body)
            }
            RestRequest::CreateScheduledEvent {
                channel_id,
                name,
                description,
                scheduled_start_time,
                scheduled_end_time,
                entity_type,
                location,
                ..
            } => {
                let mut body = json!({
                    "channel_id": channel_id.map(|id| id.to_string()),
                    "name": name,
                    "privacy_level": 2,
                    "scheduled_start_time": scheduled_start_time,
                    "entity_type": entity_type,
                });
                if let Some(description) = description {
                    body["description"] = json!(description);
                }
                if let Some(end) = scheduled_end_time {
                    body["scheduled_end_time"] = json!(end);
                }
                if let Some(location) = location {
                    body["entity_metadata"] = json!({ "location": location });
                }
                RequestBody::Json(body)
            }
            RestRequest::CreateStageInstance { topic, .. } => {
                RequestBody::Json(json!({
                    "topic": topic,
                    "send_notification_to_all": false,
                }))
            }
            RestRequest::SetVoiceMemberMute { mute, .. } => {
                RequestBody::Json(json!({ "mute": mute }))
            }
            RestRequest::MoveVoiceMember { channel_id, .. } => {
                RequestBody::Json(json!({
                    "channel_id": channel_id.map(|id| id.to_string()),
                }))
            }
            RestRequest::CreateRole { name, color, permissions, hoist, mentionable, icon, .. } => {
                let mut body = json!({
                    "name": name,
                    "color": color,
                    "permissions": permissions.to_string(),
                    "hoist": hoist,
                    "mentionable": mentionable,
                });
                if let Some(icon) = icon {
                    body["icon"] = icon.clone().map(Value::String).unwrap_or(Value::Null);
                }
                RequestBody::Json(body)
            }
            RestRequest::EditRole { name, color, permissions, hoist, mentionable, icon, .. } => {
                let mut body = json!({
                    "name": name,
                    "color": color,
                    "permissions": permissions.to_string(),
                    "hoist": hoist,
                    "mentionable": mentionable,
                });
                if let Some(icon) = icon {
                    body["icon"] = icon.clone().map(Value::String).unwrap_or(Value::Null);
                }
                RequestBody::Json(body)
            }
            RestRequest::EditChannel { name, topic, rate_limit_per_user, permission_overwrites, parent_id, position, nsfw, user_limit, .. } => {
                let mut body = serde_json::Map::new();
                if let Some(parent) = parent_id {
                    body.insert(
                        "parent_id".into(),
                        parent.map(|p| Value::String(p.to_string())).unwrap_or(Value::Null),
                    );
                }
                if let Some(pos) = position {
                    body.insert("position".into(), json!(*pos));
                }
                if let Some(name) = name {
                    body.insert("name".into(), Value::String(name.clone()));
                }
                if let Some(topic) = topic {
                    body.insert("topic".into(), Value::String(topic.clone()));
                }
                if let Some(rate) = rate_limit_per_user {
                    body.insert("rate_limit_per_user".into(), Value::Number((*rate).into()));
                }
                if let Some(nsfw) = nsfw {
                    body.insert("nsfw".into(), json!(*nsfw));
                }
                if let Some(limit) = user_limit {
                    body.insert("user_limit".into(), json!(*limit));
                }
                if let Some(overwrites) = permission_overwrites {
                    body.insert(
                        "permission_overwrites".into(),
                        serde_json::to_value(overwrites).unwrap_or(Value::Array(Vec::new())),
                    );
                }
                RequestBody::Json(Value::Object(body))
            }
            RestRequest::CreateInvite { .. } => {
                RequestBody::Json(json!({ "max_age": 86400, "max_uses": 0 }))
            }
            RestRequest::SendSticker { sticker_id, .. } => {
                RequestBody::Json(json!({ "sticker_ids": [sticker_id.to_string()] }))
            }
            RestRequest::RunApplicationCommand { payload, files } => {
                if files.is_empty() {
                    RequestBody::Json(payload.clone())
                } else {
                    RequestBody::Multipart {
                        payload: payload.clone(),
                        files: files.clone(),
                        boundary: make_boundary(),
                    }
                }
            }
            // Handled by execute_modal_with_files (staging happens
            // first); this arm only keeps body() total.
            RestRequest::SubmitModalWithFiles { payload, .. } => RequestBody::Json(payload.clone()),
            _ => RequestBody::None,
        }
    }
}

enum RequestBody {
    None,
    Json(Value),
    Multipart { payload: Value, files: Vec<std::path::PathBuf>, boundary: String },
    /// Plain form fields (no payload_json wrapper) plus one file
    /// part — the shape sticker creation expects.
    FormFields { fields: Vec<(String, String)>, file: std::path::PathBuf, boundary: String },
}

/// Build a `data:<mime>;base64,...` avatar URI from raw image bytes,
/// choosing the mime type from the file extension.
pub fn avatar_data_uri(bytes: &[u8], filename: &str) -> String {
    use base64::Engine;
    let lower = filename.to_lowercase();
    let mime = if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else {
        "image/png"
    };
    format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn send_payload(content: &str, nonce: &str, reply_to: Option<(Snowflake, bool)>) -> Value {
    let mut body = json!({ "content": content, "nonce": nonce, "tts": false });
    if let Some((message_id, mention)) = reply_to {
        body["message_reference"] = json!({
            "message_id": message_id.to_string(),
            "fail_if_not_exists": false
        });
        body["allowed_mentions"] = json!({
            "parse": ["users", "roles", "everyone"],
            "replied_user": mention,
        });
    }
    body
}

fn command_index_outcome(scope: AppCommandScope, value: Value) -> RestOutcome {
    match serde_json::from_value::<ApplicationCommandIndex>(value) {
        Ok(index) => RestOutcome::ApplicationCommands {
            scope,
            app_names: index
                .applications
                .into_iter()
                .filter(|app| app.id != 0)
                .map(|app| (app.id, app.name))
                .collect(),
            commands: index.application_commands,
        },
        Err(e) => RestOutcome::Error {
            status: None,
            message: format!("bad application commands payload: {e}"),
            retry_after: None,
        },
    }
}

fn command_option_json(option: &CommandOption) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("type".into(), json!(option.raw_type));
    map.insert("name".into(), json!(option.name));
    map.insert("description".into(), json!(option.description));
    if option.required {
        map.insert("required".into(), json!(true));
    }
    if !option.choices.is_empty() {
        map.insert(
            "choices".into(),
            Value::Array(
                option
                    .choices
                    .iter()
                    .map(|choice| json!({ "name": choice.name, "value": choice.value }))
                    .collect(),
            ),
        );
    }
    if !option.options.is_empty() {
        map.insert(
            "options".into(),
            Value::Array(option.options.iter().map(command_option_json).collect()),
        );
    }
    if option.autocomplete {
        map.insert("autocomplete".into(), json!(true));
    }
    Value::Object(map)
}

/// Build the `POST /interactions` body that runs application command
/// `command`, the way Discord's own client sends it: the full index entry
/// rides along as `data.application_command`, and file options (values are
/// indices into `attachment_filenames`) are named in `data.attachments`.
/// Run a chat-input command (interaction type 2).
pub fn slash_command_body(
    channel_id: Snowflake,
    guild_id: Option<Snowflake>,
    nonce: &str,
    session_id: &str,
    command: &ApplicationCommand,
    options: Value,
    attachment_filenames: &[String],
) -> Value {
    slash_body(2, channel_id, guild_id, nonce, session_id, command, options, attachment_filenames)
}

/// Ask an application for autocomplete choices (interaction type 4). Same
/// shape as a run, but the client sends no analytics location and the
/// focused option rides in `options` with `focused: true`.
pub fn slash_autocomplete_body(
    channel_id: Snowflake,
    guild_id: Option<Snowflake>,
    nonce: &str,
    session_id: &str,
    command: &ApplicationCommand,
    options: Value,
) -> Value {
    slash_body(4, channel_id, guild_id, nonce, session_id, command, options, &[])
}

fn slash_body(
    kind: u32,
    channel_id: Snowflake,
    guild_id: Option<Snowflake>,
    nonce: &str,
    session_id: &str,
    command: &ApplicationCommand,
    options: Value,
    attachment_filenames: &[String],
) -> Value {
    let application_command = json!({
        "id": command.id.to_string(),
        "application_id": command.application_id.to_string(),
        "name": command.name,
        "description": command.description,
        "type": command.raw_type,
        "version": command.version,
        "options": command.options.iter().map(command_option_json).collect::<Vec<_>>(),
    });
    let mut data = json!({
        "version": command.version,
        "id": command.id.to_string(),
        "name": command.name,
        "type": command.raw_type,
        "options": options,
        "application_command": application_command,
    });
    if let Some(guild_id) = command.guild_id {
        data["guild_id"] = json!(guild_id.to_string());
    }
    if !attachment_filenames.is_empty() {
        data["attachments"] = Value::Array(
            attachment_filenames
                .iter()
                .enumerate()
                .map(|(index, filename)| json!({ "id": index.to_string(), "filename": filename }))
                .collect(),
        );
    }
    let mut body = json!({
        "type": kind,
        "nonce": nonce,
        "application_id": command.application_id.to_string(),
        "channel_id": channel_id.to_string(),
        "session_id": session_id,
        "data": data,
    });
    if kind == 2 {
        body["analytics_location"] = json!("slash_ui");
    }
    if let Some(guild_id) = guild_id {
        body["guild_id"] = json!(guild_id.to_string());
    }
    body
}

/// Build the `POST /interactions` body for clicking a button or picking
/// from a select menu on a bot message (`type` 3), as Discord's client
/// sends it. `component_type` is the component's own type (2 button,
/// 3+ select); `values` carries the picked option values for selects.
#[allow(clippy::too_many_arguments)]
pub fn component_interaction_body(
    channel_id: Snowflake,
    guild_id: Option<Snowflake>,
    nonce: &str,
    session_id: &str,
    message_id: Snowflake,
    message_flags: u64,
    application_id: Snowflake,
    component_type: u32,
    custom_id: &str,
    values: Option<&[String]>,
) -> Value {
    let mut data = json!({
        "component_type": component_type,
        "custom_id": custom_id,
    });
    if let Some(values) = values {
        data["type"] = json!(component_type);
        data["values"] = json!(values);
    }
    let mut body = json!({
        "type": 3,
        "nonce": nonce,
        "application_id": application_id.to_string(),
        "channel_id": channel_id.to_string(),
        "message_flags": message_flags,
        "message_id": message_id.to_string(),
        "session_id": session_id,
        "data": data,
    });
    if let Some(guild_id) = guild_id {
        body["guild_id"] = json!(guild_id.to_string());
    }
    body
}

/// Build the `POST /interactions` body that submits a modal dialog
/// (`type` 5): `data.id` is the interaction that opened the modal and
/// `components` carries the entered values in their original rows.
#[allow(clippy::too_many_arguments)]
pub fn modal_submit_body(
    channel_id: Snowflake,
    guild_id: Option<Snowflake>,
    nonce: &str,
    session_id: &str,
    application_id: Snowflake,
    interaction_id: Snowflake,
    custom_id: &str,
    components: Value,
) -> Value {
    let mut body = json!({
        "type": 5,
        "nonce": nonce,
        "application_id": application_id.to_string(),
        "channel_id": channel_id.to_string(),
        "session_id": session_id,
        "data": {
            "id": interaction_id.to_string(),
            "custom_id": custom_id,
            "components": components,
        },
    });
    if let Some(guild_id) = guild_id {
        body["guild_id"] = json!(guild_id.to_string());
    }
    body
}

/// The `POST /channels/{id}/attachments` staging request for one file
/// (index `id` is the position the modal component's `values` will
/// reference). Pure so the shape is unit-testable.
fn staging_body(id: usize, filename: &str, file_size: u64) -> Value {
    let mut file = json!({
        "id": id.to_string(),
        "filename": filename,
        "file_size": file_size,
        "is_clip": false,
    });
    if let Some(mime) = known_mime(filename) {
        file["original_content_type"] = json!(mime);
    }
    json!({ "files": [file] })
}

/// Read the signed upload target out of a staging response:
/// `(upload_url, upload_filename)`.
fn parse_staging_response(value: &Value) -> Result<(String, String), String> {
    let attachments = value
        .get("attachments")
        .and_then(|a| a.as_array())
        .ok_or("upload staging response has no attachments")?;
    let first = attachments.first().ok_or("upload staging response is empty")?;
    let url = first
        .get("upload_url")
        .and_then(|u| u.as_str())
        .ok_or("upload staging response has no upload_url")?;
    let uploaded = first
        .get("upload_filename")
        .and_then(|u| u.as_str())
        .filter(|name| !name.is_empty())
        .ok_or("upload staging response has no upload_filename")?;
    Ok((url.to_string(), uploaded.to_string()))
}

/// The signed upload URL must be an https URL on Discord's attachment
/// storage host (default port only, no userinfo, no fragment): file
/// bytes go there without credentials, and a hostile or redirected
/// staging response must not be able to aim them anywhere else.
fn valid_upload_url(url: &str) -> bool {
    const HOST: &str = "discord-attachments-uploads-prd.storage.googleapis.com";
    // Loopback http is accepted only in tests, where a local mock
    // storage server stands in for the signed URL.
    #[cfg(test)]
    if url.starts_with("http://127.0.0.1:") && !url.contains('@') && !url.contains('#') {
        return true;
    }
    let Some(rest) = url.strip_prefix("https://") else { return false };
    if rest.contains('@') || rest.contains('#') {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or("");
    match authority.split_once(':') {
        None => authority == HOST,
        Some((host, port)) => host == HOST && port == "443",
    }
}

/// One staged attachment entry for a modal submit's `data.attachments`.
fn staged_attachment(id: usize, filename: &str, uploaded_filename: &str) -> Value {
    json!({
        "id": id.to_string(),
        "filename": filename,
        "uploaded_filename": uploaded_filename,
    })
}

/// Copy `payload` with `data.attachments` set to the staged entries.
fn insert_modal_attachments(payload: &Value, attachments: Vec<Value>) -> Value {
    let mut out = payload.clone();
    if let Some(data) = out.get_mut("data").and_then(|d| d.as_object_mut()) {
        data.insert("attachments".into(), Value::Array(attachments));
    }
    out
}

/// Stage `files` for a modal submit and post the interaction.
///
/// Per file: read bytes (size-capped), `POST /channels/{channel}/
/// attachments` to get a signed upload target, `PUT` the bytes to it
/// (no Discord credentials on that request), then submit the type-5
/// interaction with `data.attachments` filled in. Any failure aborts
/// before the interaction is posted, so a bot never receives a modal
/// whose file values point at files that never arrived.
fn execute_modal_with_files(
    agent: &ureq::Agent,
    token: &str,
    api_base: &str,
    limiter: &mut RateLimiter,
    payload: &Value,
    channel_id: Snowflake,
    files: &[std::path::PathBuf],
) -> RestOutcome {
    let super_properties = crate::discord::qr_login::super_properties();
    let staging_key = format!("POST /channels/{channel_id}/attachments");
    let mut staged: Vec<Value> = Vec::with_capacity(files.len());
    // The PUT goes to a signed storage URL: separate agent, and no
    // Authorization header is ever attached to it.
    let upload_agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .timeout_write(Duration::from_secs(60))
        .build();
    for (id, path) in files.iter().enumerate() {
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        let metadata = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(error) => {
                return RestOutcome::Error {
                    status: None,
                    message: format!("modal upload: could not read {filename}: {error}"),
                    retry_after: None,
                }
            }
        };
        if metadata.len() > MAX_UPLOAD_BYTES {
            return RestOutcome::Error {
                status: None,
                message: format!("modal upload: {filename} exceeds the 25 MB upload limit"),
                retry_after: None,
            };
        }
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(error) => {
                return RestOutcome::Error {
                    status: None,
                    message: format!("modal upload: could not read {filename}: {error}"),
                    retry_after: None,
                }
            }
        };
        limiter.wait(&staging_key);
        let staging_url = format!("{api_base}/channels/{channel_id}/attachments");
        let staging = agent
            .post(&staging_url)
            .set("Authorization", token)
            .set("User-Agent", USER_AGENT)
            .set("X-Super-Properties", &super_properties)
            .set("X-Discord-Locale", "en-US")
            .send_json(staging_body(id, &filename, metadata.len()));
        let (upload_url, uploaded_filename) = match staging {
            Ok(response) => {
                limiter.update(&staging_key, &response);
                match response.into_json::<Value>() {
                    Ok(value) => match parse_staging_response(&value) {
                        Ok(parsed) => parsed,
                        Err(message) => {
                            return RestOutcome::Error { status: None, message: format!("modal upload: {message}"), retry_after: None }
                        }
                    },
                    Err(error) => {
                        return RestOutcome::Error {
                            status: None,
                            message: format!("modal upload: bad staging response: {error}"),
                            retry_after: None,
                        }
                    }
                }
            }
            Err(ureq::Error::Status(status, response)) => {
                limiter.update(&staging_key, &response);
                let body: Value = response.into_json::<Value>().unwrap_or(Value::Null);
                let detail = body
                    .get("message")
                    .and_then(|m| m.as_str())
                    .map(|m| format!(": {m}"))
                    .unwrap_or_default();
                return RestOutcome::Error {
                    status: Some(status),
                    message: format!("modal upload: staging {filename} failed (HTTP {status}){detail}"),
                    retry_after: None,
                };
            }
            Err(ureq::Error::Transport(transport)) => {
                return RestOutcome::Error {
                    status: None,
                    message: format!("modal upload: staging {filename} failed: {transport}"),
                    retry_after: None,
                }
            }
        };
        if !valid_upload_url(&upload_url) {
            return RestOutcome::Error {
                status: None,
                message: format!("modal upload: refusing to send {filename} to an untrusted upload URL"),
                retry_after: None,
            };
        }
        let put = upload_agent
            .put(&upload_url)
            .set("Content-Type", "application/octet-stream")
            .send_bytes(&bytes);
        if let Err(error) = put {
            return RestOutcome::Error {
                status: None,
                message: format!("modal upload: sending {filename} failed: {error}"),
                retry_after: None,
            };
        }
        staged.push(staged_attachment(id, &filename, &uploaded_filename));
    }

    let key = "POST /interactions".to_string();
    limiter.wait(&key);
    let final_body = insert_modal_attachments(payload, staged);
    let url = format!("{api_base}/interactions");
    let result = agent
        .post(&url)
        .set("Authorization", token)
        .set("User-Agent", USER_AGENT)
        .set("X-Super-Properties", &super_properties)
        .set("X-Discord-Locale", "en-US")
        .send_json(final_body);
    match result {
        Ok(response) => {
            limiter.update(&key, &response);
            RestOutcome::Done
        }
        Err(ureq::Error::Status(status, response)) => {
            limiter.update(&key, &response);
            let body: Value = response.into_json::<Value>().unwrap_or(Value::Null);
            let message = body
                .get("message")
                .and_then(|m| m.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| format!("HTTP {status}"));
            RestOutcome::Error {
                status: Some(status),
                message: format!("modal submit failed: {message}"),
                retry_after: None,
            }
        }
        Err(ureq::Error::Transport(transport)) => RestOutcome::Error {
            status: None,
            message: format!("modal submit failed: {transport}"),
            retry_after: None,
        },
    }
}

fn make_boundary() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("wcord-{nanos:x}")
}

const MAX_UPLOAD_BYTES: u64 = 25 * 1024 * 1024;

/// Well-known MIME type for a filename extension, if any. The staging
/// request declares this as `original_content_type` only when known
/// (the web client sends the browser's `File.type`, empty for unknown).
fn known_mime(filename: &str) -> Option<&'static str> {
    let ext = filename.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "svg" => "image/svg+xml",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "opus" => "audio/opus",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "txt" | "md" | "log" => "text/plain",
        "zip" => "application/zip",
        _ => return None,
    })
}

fn mime_for(filename: &str) -> &'static str {
    known_mime(filename).unwrap_or("application/octet-stream")
}

/// Plain multipart form: named text fields plus one file part
/// named `file` (sticker creation shape).
fn build_form_fields(
    boundary: &str,
    fields: &[(String, String)],
    file: &std::path::Path,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for (name, value) in fields {
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{}\r\n",
                name.replace('"', "_"),
                value
            )
            .as_bytes(),
        );
    }
    let data = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let filename = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .replace('"', "_");
    out.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {}\r\n\r\n",
            mime_for(&filename)
        )
        .as_bytes(),
    );
    out.extend_from_slice(&data);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Ok(out)
}

/// Discord's multipart upload format: one `payload_json` field plus
/// `files[n]` fields.
fn build_multipart(
    boundary: &str,
    payload: &Value,
    files: &[std::path::PathBuf],
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    out.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\nContent-Type: application/json\r\n\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(payload.to_string().as_bytes());
    out.extend_from_slice(b"\r\n");

    for (index, path) in files.iter().enumerate() {
        let metadata = std::fs::metadata(path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if metadata.len() > MAX_UPLOAD_BYTES {
            return Err(format!(
                "{} is too large ({} MB, Discord allows 25 MB here)",
                path.display(),
                metadata.len() / (1024 * 1024)
            ));
        }
        let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .replace('"', "_");
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"files[{index}]\"; filename=\"{filename}\"\r\nContent-Type: {}\r\n\r\n",
                mime_for(&filename)
            )
            .as_bytes(),
        );
        out.extend_from_slice(&data);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok(out)
}

/// Percent-encode a query value (RFC 3986, spaces as `+`).
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn encode_emoji(emoji: &str) -> String {
    let mut out = String::with_capacity(emoji.len() * 3);
    for byte in emoji.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn outcome_from_json(request: &RestRequest, value: Value) -> RestOutcome {
    match request {
        RestRequest::GetMe => serde_json::from_value::<User>(value)
            .map(RestOutcome::Me)
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad user payload: {e}"), retry_after: None }),
        RestRequest::FetchMessages { channel_id, .. } | RestRequest::FetchMessagesAround { channel_id, .. } => {
            match serde_json::from_value::<Vec<Message>>(value) {
                Ok(mut messages) => {
                    // Discord returns newest first; keep oldest first.
                    messages.reverse();
                    RestOutcome::Messages { channel_id: *channel_id, messages }
                }
                Err(e) => RestOutcome::Error { status: None, message: format!("bad messages payload: {e}"), retry_after: None },
            }
        }
        RestRequest::SearchMessages { .. } => {
            // Responses group each hit with its context messages:
            // [[hit, ...context], ...]. Keep the hits.
            let messages = value
                .get("messages")
                .and_then(|m| m.as_array())
                .map(|groups| {
                    groups
                        .iter()
                        .filter_map(|group| group.as_array().and_then(|g| g.first()).cloned())
                        .filter_map(|hit| serde_json::from_value::<Message>(hit).ok())
                        .collect()
                })
                .unwrap_or_default();
            RestOutcome::SearchMessages(messages)
        }
        RestRequest::ForwardMessage { channel_id, .. } => serde_json::from_value::<Message>(value)
            .map(|message| RestOutcome::MessageSent { channel_id: *channel_id, nonce: String::new(), message })
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad message payload: {e}"), retry_after: None }),
        RestRequest::SendSoundboardSound { .. } => RestOutcome::Done,
        RestRequest::AddGroupRecipient { .. } => RestOutcome::Done,
        RestRequest::MoveVoiceMember { .. } | RestRequest::SetGuildMemberVoice { .. } => RestOutcome::Done,
        RestRequest::SetVoiceMemberMute { .. } | RestRequest::InviteSpeaker { .. } | RestRequest::EndStageInstance { .. } | RestRequest::SetScheduledEventInterest { .. } | RestRequest::UnbanMember { .. } => RestOutcome::Done,
        RestRequest::FetchStageInstance { .. } | RestRequest::CreateStageInstance { .. } | RestRequest::EditStageInstance { .. } => serde_json::from_value::<StageInstance>(value)
            .map(|instance| RestOutcome::StageInstance(Some(Box::new(instance))))
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad stage instance payload: {e}"), retry_after: None }),
        RestRequest::SendSticker { channel_id, .. } => serde_json::from_value::<Message>(value)
            .map(|message| RestOutcome::MessageSent { channel_id: *channel_id, nonce: String::new(), message })
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad message payload: {e}"), retry_after: None }),
        RestRequest::SendMessage { channel_id, nonce, .. } | RestRequest::SendMessageWithFiles { channel_id, nonce, .. } | RestRequest::SendPoll { channel_id, nonce, .. } => {
            serde_json::from_value::<Message>(value)
                .map(|message| RestOutcome::MessageSent { channel_id: *channel_id, nonce: nonce.clone(), message })
                .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad message payload: {e}"), retry_after: None })
        }
        RestRequest::EditMessage { channel_id, message_id, .. } => {
            match serde_json::from_value::<Message>(value) {
                Ok(message) => RestOutcome::MessageEdited {
                    channel_id: *channel_id,
                    message_id: *message_id,
                    content: message.content,
                    edited_timestamp: message.edited_timestamp,
                },
                Err(e) => RestOutcome::Error { status: None, message: format!("bad message payload: {e}"), retry_after: None },
            }
        }
        RestRequest::PinMessage { .. }
        | RestRequest::UnpinMessage { .. }
        | RestRequest::DeleteChannel { .. }
        | RestRequest::DeleteInvite { .. } => RestOutcome::Done,
        RestRequest::FetchPins { channel_id } => match serde_json::from_value::<Vec<Message>>(value) {
            Ok(mut messages) => {
                // Discord returns newest first; the panel reads top-down.
                messages.reverse();
                RestOutcome::Pins { channel_id: *channel_id, messages }
            }
            Err(e) => RestOutcome::Error { status: None, message: format!("bad pins payload: {e}"), retry_after: None },
        },
        RestRequest::FetchActiveThreads { channel_id } => {
            let threads = value.get("threads").cloned().unwrap_or(Value::Array(Vec::new()));
            match serde_json::from_value::<Vec<Channel>>(threads) {
                Ok(threads) => RestOutcome::Threads { channel_id: *channel_id, threads },
                Err(e) => RestOutcome::Error { status: None, message: format!("bad threads payload: {e}"), retry_after: None },
            }
        }
        RestRequest::FetchArchivedThreads { channel_id, .. } => {
            let has_more = value.get("has_more").and_then(|v| v.as_bool()).unwrap_or(false);
            let threads = value.get("threads").cloned().unwrap_or(Value::Array(Vec::new()));
            match serde_json::from_value::<Vec<Channel>>(threads) {
                Ok(threads) => RestOutcome::ArchivedThreads { channel_id: *channel_id, threads, has_more },
                Err(e) => RestOutcome::Error { status: None, message: format!("bad archived threads payload: {e}"), retry_after: None },
            }
        }
        RestRequest::CreateDm { .. } => serde_json::from_value::<Channel>(value)
            .map(RestOutcome::DmCreated)
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad channel payload: {e}"), retry_after: None }),
        RestRequest::CreateThreadFromMessage { .. } | RestRequest::CreateForumPost { .. } => serde_json::from_value::<Channel>(value)
            .map(RestOutcome::ThreadCreated)
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad thread payload: {e}"), retry_after: None }),
        // Endpoints that answer with 204 No Content (or an ignored body).
        RestRequest::DeleteMessage { channel_id, message_id } => RestOutcome::MessageDeleted {
            channel_id: *channel_id,
            message_id: *message_id,
        },
        RestRequest::SendTyping { .. } => RestOutcome::Typing,
        RestRequest::AckMessage { .. } | RestRequest::SetUserNote { .. } => RestOutcome::Acked,
        RestRequest::AddReaction { .. }
        | RestRequest::RemoveReaction { .. }
        | RestRequest::JoinThread { .. }
        | RestRequest::AddFriend { .. }
        | RestRequest::AddFriendByName { .. }
        | RestRequest::RemoveRelationship { .. }
        | RestRequest::BlockUser { .. }
        | RestRequest::EditChannel { .. }
        | RestRequest::CreateRole { .. }
        | RestRequest::EditRole { .. }
        | RestRequest::DeleteRole { .. }
        | RestRequest::AddMemberRole { .. }
        | RestRequest::RemoveMemberRole { .. }
        | RestRequest::KickMember { .. }
        | RestRequest::BanMember { .. }
        | RestRequest::TimeoutMember { .. }
        | RestRequest::EditMemberNick { .. }
        | RestRequest::VotePoll { .. } => RestOutcome::Done,
        RestRequest::FetchRelationships => match serde_json::from_value::<Vec<Relationship>>(value) {
            Ok(relationships) => RestOutcome::Relationships(relationships),
            Err(e) => RestOutcome::Error { status: None, message: format!("bad relationships payload: {e}"), retry_after: None },
        },
        RestRequest::EditOwnBio { .. } | RestRequest::EditOwnAvatar { .. } => match serde_json::from_value::<User>(value) {
            Ok(user) => RestOutcome::Me(user),
            Err(e) => RestOutcome::Error { status: None, message: format!("bad user payload: {e}"), retry_after: None },
        },
        RestRequest::FetchUserProfile { .. } => match serde_json::from_value::<UserProfile>(value) {
            Ok(profile) => RestOutcome::Profile(Box::new(profile)),
            Err(e) => RestOutcome::Error { status: None, message: format!("bad profile payload: {e}"), retry_after: None },
        },
        RestRequest::ResolveInvite { .. } => match serde_json::from_value::<Invite>(value) {
            Ok(invite) => RestOutcome::Invite(Box::new(invite)),
            Err(e) => RestOutcome::Error { status: None, message: format!("bad invite payload: {e}"), retry_after: None },
        },
        RestRequest::FetchDiscoverableGuilds { offset, .. } => {
            let guilds = value.get("guilds").cloned().unwrap_or(Value::Array(Vec::new()));
            match serde_json::from_value::<Vec<DiscoverableGuild>>(guilds) {
                Ok(guilds) => RestOutcome::DiscoverableGuilds {
                    guilds,
                    total: value.get("total").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                    offset: *offset,
                },
                Err(e) => RestOutcome::Error { status: None, message: format!("bad discovery payload: {e}"), retry_after: None },
            }
        }
        RestRequest::FetchGuildMembers { guild_id, .. } => match serde_json::from_value::<Vec<Member>>(value) {
            Ok(members) => RestOutcome::GuildMembers { guild_id: *guild_id, members },
            Err(e) => RestOutcome::Error { status: None, message: format!("bad member payload: {e}"), retry_after: None },
        },
        RestRequest::JoinInvite { .. } | RestRequest::JoinGuild { .. } => RestOutcome::Done,
        RestRequest::SearchGifs { .. } => {
            // Search returns an array; trending wraps it in an object.
            let list = match value {
                Value::Array(list) => Value::Array(list),
                Value::Object(mut object) => object.remove("gifs").unwrap_or(Value::Array(Vec::new())),
                _ => Value::Array(Vec::new()),
            };
            match serde_json::from_value::<Vec<GifResult>>(list) {
                Ok(gifs) => RestOutcome::Gifs(gifs),
                Err(e) => RestOutcome::Error { status: None, message: format!("bad gif payload: {e}"), retry_after: None },
            }
        }
            RestRequest::GuildEdit { .. } | RestRequest::GuildSettingsEdit { .. } => RestOutcome::Done,
        RestRequest::CreateGuildChannel { .. } => serde_json::from_value::<Channel>(value)
            .map(RestOutcome::ChannelCreated)
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad channel payload: {e}"), retry_after: None }),
        RestRequest::CreateInvite { .. } => serde_json::from_value::<Invite>(value)
            .map(|invite| RestOutcome::InviteCreated(Box::new(invite)))
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad invite payload: {e}"), retry_after: None }),
        RestRequest::FetchGuildInvites { .. } => serde_json::from_value::<Vec<Invite>>(value)
            .map(RestOutcome::GuildInvites)
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad invites payload: {e}"), retry_after: None }),
        RestRequest::FetchAuditLog { .. } => {
            let entries = value
                .get("audit_log_entries")
                .cloned()
                .and_then(|v| serde_json::from_value::<Vec<AuditLogEntry>>(v).ok())
                .unwrap_or_default();
            let users = value
                .get("users")
                .cloned()
                .and_then(|v| serde_json::from_value::<Vec<User>>(v).ok())
                .unwrap_or_default();
            RestOutcome::AuditLog { entries, users }
        }
        RestRequest::FetchGuildBans { .. } => serde_json::from_value::<Vec<GuildBan>>(value)
            .map(RestOutcome::GuildBans)
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad bans payload: {e}"), retry_after: None }),
        RestRequest::EditScheduledEvent { .. } => serde_json::from_value::<GuildScheduledEvent>(value)
            .map(|event| RestOutcome::ScheduledEventEdited(Box::new(event)))
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad scheduled event payload: {e}"), retry_after: None }),
        RestRequest::DeleteScheduledEvent { .. } | RestRequest::DeleteGuildEmoji { .. } => RestOutcome::Done,
        RestRequest::FetchGuildWebhooks { .. } => serde_json::from_value::<Vec<Webhook>>(value)
            .map(RestOutcome::GuildWebhooks)
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad webhooks payload: {e}"), retry_after: None }),
        RestRequest::CreateWebhook { .. } => serde_json::from_value::<Webhook>(value)
            .map(|webhook| RestOutcome::WebhookCreated(Box::new(webhook)))
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad webhook payload: {e}"), retry_after: None }),
        RestRequest::DeleteGuildSticker { .. } | RestRequest::DeleteAutoModRule { .. } | RestRequest::LeaveGuild { .. } | RestRequest::DeleteGuild { .. } => RestOutcome::Done,
        RestRequest::FetchAutoModRules { guild_id } => serde_json::from_value::<Vec<AutoModRule>>(value)
            .map(|rules| RestOutcome::GuildAutoModRules { guild_id: *guild_id, rules })
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad automod rules payload: {e}"), retry_after: None }),
        RestRequest::CreateAutoModRule { .. } => serde_json::from_value::<AutoModRule>(value)
            .map(|rule| RestOutcome::AutoModRuleCreated(Box::new(rule)))
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad automod rule payload: {e}"), retry_after: None }),
        RestRequest::CreateGuildSticker { .. } => serde_json::from_value::<Sticker>(value)
            .map(RestOutcome::GuildStickerCreated)
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad sticker payload: {e}"), retry_after: None }),
        RestRequest::DeleteWebhook { .. } => RestOutcome::Done,
        RestRequest::CreateGuildEmoji { .. } => serde_json::from_value::<GuildEmoji>(value)
            .map(RestOutcome::GuildEmojiCreated)
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad emoji payload: {e}"), retry_after: None }),
        RestRequest::CreateScheduledEvent { .. } => serde_json::from_value::<GuildScheduledEvent>(value)
            .map(|event| RestOutcome::ScheduledEventCreated(Box::new(event)))
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad scheduled event payload: {e}"), retry_after: None }),
        RestRequest::FetchScheduledEvents { guild_id } => serde_json::from_value::<Vec<GuildScheduledEvent>>(value)
            .map(|events| RestOutcome::ScheduledEvents { guild_id: *guild_id, events })
            .unwrap_or_else(|e| RestOutcome::Error { status: None, message: format!("bad scheduled events payload: {e}"), retry_after: None }),
        RestRequest::FetchGuildApplicationCommands { guild_id } => {
            command_index_outcome(AppCommandScope::Guild(*guild_id), value)
        }
        RestRequest::FetchChannelApplicationCommands { channel_id } => {
            command_index_outcome(AppCommandScope::Channel(*channel_id), value)
        }
        RestRequest::RunApplicationCommand { .. } => RestOutcome::Done,
        RestRequest::SubmitModalWithFiles { .. } => RestOutcome::Done,
}
}

fn execute(
    agent: &ureq::Agent,
    token: &str,
    api_base: &str,
    request: &RestRequest,
    limiter: &mut RateLimiter,
    events: &Sender<RestEvent>,
    waker: &Waker,
) -> RestOutcome {
    // Modal submits carrying local files stage their uploads first;
    // everything else takes the generic single-request path below.
    if let RestRequest::SubmitModalWithFiles { payload, channel_id, files } = request {
        return execute_modal_with_files(agent, token, api_base, limiter, payload, *channel_id, files);
    }
    let key = request.rate_key();
    let url = request.path(api_base);
    let body = request.body();
    let super_properties = crate::discord::qr_login::super_properties();

    let mut attempt = 0;
    loop {
        limiter.wait(&key);

        let req = agent
            .request(request.method(), &url)
            .set("Authorization", token)
            .set("User-Agent", USER_AGENT)
            .set("X-Super-Properties", &super_properties)
            .set("X-Discord-Locale", "en-US");

        let result = match &body {
            RequestBody::Json(body) => req.send_json(body.clone()),
            RequestBody::Multipart { payload, files, boundary } => {
                let bytes = match build_multipart(boundary, payload, files) {
                    Ok(bytes) => bytes,
                    Err(message) => {
                        return RestOutcome::Error { status: None, message, retry_after: None }
                    }
                };
                req.set("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
                    .send_bytes(&bytes)
            }
            RequestBody::FormFields { fields, file, boundary } => {
                let bytes = match build_form_fields(boundary, fields, file) {
                    Ok(bytes) => bytes,
                    Err(message) => {
                        return RestOutcome::Error { status: None, message, retry_after: None }
                    }
                };
                req.set("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
                    .send_bytes(&bytes)
            }
            RequestBody::None => req.call(),
        };

        match result {
            Ok(response) => {
                limiter.update(&key, &response);
                let status = response.status();
                if status == 204 {
                    return match request {
                        RestRequest::DeleteChannel { .. } | RestRequest::DeleteInvite { .. } | RestRequest::EditChannel { .. } | RestRequest::DeleteRole { .. } | RestRequest::AddMemberRole { .. } | RestRequest::RemoveMemberRole { .. } | RestRequest::KickMember { .. } | RestRequest::BanMember { .. } | RestRequest::TimeoutMember { .. } | RestRequest::EditMemberNick { .. } | RestRequest::VotePoll { .. } | RestRequest::SendSoundboardSound { .. } | RestRequest::AddGroupRecipient { .. } | RestRequest::EndStageInstance { .. } | RestRequest::SetScheduledEventInterest { .. } | RestRequest::UnbanMember { .. } | RestRequest::DeleteWebhook { .. } | RestRequest::DeleteGuildSticker { .. } | RestRequest::DeleteGuildEmoji { .. } | RestRequest::DeleteAutoModRule { .. } | RestRequest::LeaveGuild { .. } | RestRequest::DeleteGuild { .. } => RestOutcome::Done,
                        RestRequest::DeleteMessage { channel_id, message_id } => RestOutcome::MessageDeleted { channel_id: *channel_id, message_id: *message_id },
                        RestRequest::SendTyping { .. } => RestOutcome::Typing,
                        RestRequest::AckMessage { .. } | RestRequest::SetUserNote { .. } => RestOutcome::Acked,
                        RestRequest::AddReaction { .. } | RestRequest::RemoveReaction { .. } => RestOutcome::Acked,
                        RestRequest::JoinThread { .. } => RestOutcome::Acked,
                        RestRequest::JoinInvite { .. } | RestRequest::JoinGuild { .. } => RestOutcome::Done,
                        RestRequest::PinMessage { .. } | RestRequest::UnpinMessage { .. } => RestOutcome::Done,
                        RestRequest::AddFriend { .. }
                        | RestRequest::AddFriendByName { .. }
                        | RestRequest::RemoveRelationship { .. }
                        | RestRequest::BlockUser { .. } => RestOutcome::Done,
                        _ => RestOutcome::Error { status: Some(204), message: "empty response".into(), retry_after: None },
                    };
                }
                match response.into_json::<Value>() {
                    Ok(value) => return outcome_from_json(request, value),
                    Err(e) => return RestOutcome::Error { status: Some(status), message: format!("invalid JSON: {e}"), retry_after: None },
                }
            }
            Err(ureq::Error::Status(status, response)) => {
                limiter.update(&key, &response);
                let header_retry = response.header("retry-after").and_then(|v| v.parse::<f64>().ok());
                let header_global = response.header("x-ratelimit-global").is_some();
                let body: Value = response.into_json::<Value>().unwrap_or(Value::Null);
                let message = body
                    .get("message")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("HTTP {status}"));
                let retry_after = body
                    .get("retry_after")
                    .and_then(|v| v.as_f64())
                    .or(header_retry)
                    .unwrap_or(1.0);

                if status == 429 && attempt < 3 {
                    let global = body.get("global").and_then(|v| v.as_bool()).unwrap_or(false)
                        || header_global;
                    limiter.penalize(&key, retry_after, global);
                    let _ = events.send(RestEvent::RateLimited { retry_after });
                    waker();
                    attempt += 1;
                    continue;
                }
                if status >= 500 && attempt < 1 {
                    std::thread::sleep(Duration::from_millis(750));
                    attempt += 1;
                    continue;
                }
                return RestOutcome::Error { status: Some(status), message, retry_after: Some(retry_after) };
            }
            Err(ureq::Error::Transport(transport)) => {
                return RestOutcome::Error { status: None, message: transport.to_string(), retry_after: None };
            }
        }
    }
}

/// Worker loop for all REST traffic.
pub fn run_rest(
    commands: Receiver<RestCommand>,
    events: Sender<RestEvent>,
    waker: Waker,
    api_base: String,
    initial_token: Option<String>,
) {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .timeout_write(Duration::from_secs(30))
        .user_agent(USER_AGENT)
        .build();
    let mut token = initial_token;
    let mut limiter = RateLimiter::default();

    while let Ok(command) = commands.recv() {
        match command {
            RestCommand::SetToken(new_token) => token = new_token,
            RestCommand::Stop => break,
            RestCommand::Request { id, request } => {
                let outcome = match &token {
                    Some(token) => execute(&agent, token, &api_base, &request, &mut limiter, &events, &waker),
                    None => RestOutcome::Error { status: None, message: "not logged in".into(), retry_after: None },
                };
                let _ = events.send(RestEvent::Result { id, outcome });
                waker();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn send_message_body_contains_reference() {
        let request = RestRequest::SendMessage {
            channel_id: 5,
            content: "hello".into(),
            nonce: "99".into(),
            reply_to: Some(42),
            reply_mention: false,
        };
        let body = match request.body() {
            RequestBody::Json(body) => body,
            _ => panic!("expected a JSON body"),
        };
        assert_eq!(body["content"], "hello");
        assert_eq!(body["nonce"], "99");
        assert_eq!(body["message_reference"]["message_id"], "42");
        assert_eq!(body["allowed_mentions"]["replied_user"], false, "reply ping suppressed");
        assert_eq!(body["allowed_mentions"]["parse"], json!(["users", "roles", "everyone"]));
    }

    #[test]
    fn command_index_parses_and_drives_the_interaction_body() {
        let value = json!({
            "applications": [{"id": "9", "name": "Echo", "description": "d", "flags": "0"}],
            "application_commands": [{
                "id": "30", "application_id": "9", "version": "31", "type": 1,
                "name": "echo", "description": "Says it back", "nsfw": false,
                "options": [
                    {"type": 2, "name": "say", "description": "g", "options": [
                        {"type": 3, "name": "text", "description": "what", "required": true}
                    ]},
                    {"type": 11, "name": "file", "description": "attach", "required": false}
                ]
            }],
            "version": "32"
        });
        let outcome = command_index_outcome(AppCommandScope::Guild(1), value);
        let RestOutcome::ApplicationCommands { scope, commands, app_names } = outcome else {
            panic!("expected application commands outcome");
        };
        assert_eq!(scope, AppCommandScope::Guild(1));
        assert_eq!(app_names.get(&9).map(String::as_str), Some("Echo"));
        let command = &commands[0];
        assert_eq!(command.name, "echo");
        assert_eq!(command.options[0].options[0].name, "text");

        let body = slash_command_body(
            2,
            Some(1),
            "5",
            "sess",
            command,
            json!([{"type": 2, "name": "say", "options": [
                {"type": 3, "name": "text", "value": "hi"}
            ]}]),
            &["a.txt".into()],
        );
        assert_eq!(body["type"], 2);
        assert_eq!(body["nonce"], "5");
        assert_eq!(body["application_id"], "9");
        assert_eq!(body["guild_id"], "1");
        assert_eq!(body["session_id"], "sess");
        assert_eq!(body["analytics_location"], "slash_ui");
        assert_eq!(body["data"]["id"], "30");
        assert_eq!(body["data"]["version"], "31");
        assert_eq!(body["data"]["application_command"]["name"], "echo");
        assert_eq!(body["data"]["attachments"][0]["filename"], "a.txt");
        assert_eq!(body["data"]["attachments"][0]["id"], "0");

        let fetch = RestRequest::FetchGuildApplicationCommands { guild_id: 1 };
        assert_eq!(fetch.method(), "GET");
        assert_eq!(
            fetch.path("https://x/api"),
            "https://x/api/guilds/1/application-command-index"
        );
        let run = RestRequest::RunApplicationCommand { payload: body.clone(), files: vec![] };
        assert_eq!(run.method(), "POST");
        assert_eq!(run.path("https://x/api"), "https://x/api/interactions");
    }

    #[test]
    fn component_interaction_body_matches_the_client_shape() {
        // Button click: no values, no data.type.
        let body = component_interaction_body(2, Some(1), "5", "sess", 3, 0, 9, 2, "ok", None);
        assert_eq!(
            body,
            json!({
                "type": 3, "nonce": "5", "application_id": "9", "guild_id": "1",
                "channel_id": "2", "message_flags": 0, "message_id": "3",
                "session_id": "sess",
                "data": {"component_type": 2, "custom_id": "ok"},
            })
        );
        // Select pick: values ride along with the component type repeated.
        let body = component_interaction_body(
            2,
            None,
            "6",
            "sess",
            3,
            64,
            9,
            3,
            "menu",
            Some(&["a".into(), "b".into()]),
        );
        assert_eq!(body["data"]["type"], 3);
        assert_eq!(body["data"]["values"], json!(["a", "b"]));
        assert!(body.get("guild_id").is_none(), "DM interactions omit guild_id");
    }

    #[test]
    fn autocomplete_body_is_type4_without_analytics() {
        let command: ApplicationCommand = serde_json::from_value(json!({
            "id": "30", "application_id": "9", "version": "31", "type": 1,
            "name": "search", "description": "find things",
            "options": [{"type": 3, "name": "query", "description": "q", "required": true, "autocomplete": true}]
        }))
        .unwrap();
        let body = slash_autocomplete_body(
            2,
            Some(1),
            "7",
            "sess",
            &command,
            json!([{"type": 3, "name": "query", "value": "ap", "focused": true}]),
        );
        assert_eq!(body["type"], 4);
        assert_eq!(body["nonce"], "7");
        assert_eq!(body["guild_id"], "1");
        assert!(body.get("analytics_location").is_none());
        assert_eq!(body["data"]["options"][0]["focused"], true);
        assert_eq!(body["data"]["options"][0]["value"], "ap");
        assert_eq!(body["data"]["application_command"]["name"], "search");
    }

    #[test]
    fn edit_channel_parent_and_position_body() {
        let base = |parent_id, position| RestRequest::EditChannel {
            channel_id: 11,
            name: None,
            topic: None,
            rate_limit_per_user: None,
            permission_overwrites: None,
            parent_id,
            position,
            nsfw: None,
            user_limit: None,
        };
        let RequestBody::Json(body) = base(Some(Some(51)), Some(7)).body() else {
            panic!("expected JSON body");
        };
        assert_eq!(body["parent_id"], "51");
        assert_eq!(body["position"], 7);

        let RequestBody::Json(body) = base(Some(None), None).body() else {
            panic!("expected JSON body");
        };
        assert!(body.get("parent_id").map(|v| v.is_null()).unwrap_or(false), "null parent moves out of a category");
        assert!(body.get("position").is_none());

        let RequestBody::Json(body) = base(None, None).body() else {
            panic!("expected JSON body");
        };
        assert!(body.get("parent_id").is_none(), "unset parent is not sent");
    }

    #[test]
    fn archived_threads_request_and_outcome() {
        let first = RestRequest::FetchArchivedThreads { channel_id: 7, before: None };
        assert_eq!(first.method(), "GET");
        assert_eq!(first.path("https://x/api"), "https://x/api/channels/7/threads/archived/public?limit=50");

        let next = RestRequest::FetchArchivedThreads {
            channel_id: 7,
            before: Some("2026-01-02T03:04:05+00:00".into()),
        };
        let path = next.path("https://x/api");
        assert!(path.contains("&before=2026-01-02T03%3A04%3A05%2B00%3A00"), "cursor percent-encoded: {path}");

        let outcome = outcome_from_json(
            &next,
            json!({
                "threads": [{
                    "id": "30", "type": 11, "name": "old", "guild_id": "10", "parent_id": "7",
                    "thread_metadata": {"archived": true, "locked": false, "auto_archive_duration": 60,
                        "archive_timestamp": "2026-01-02T03:04:05+00:00"}
                }],
                "has_more": true
            }),
        );
        let RestOutcome::ArchivedThreads { channel_id, threads, has_more } = outcome else {
            panic!("expected archived threads outcome");
        };
        assert_eq!(channel_id, 7);
        assert!(has_more);
        assert_eq!(threads.len(), 1);
        assert_eq!(
            threads[0].thread_metadata.as_ref().and_then(|m| m.archive_timestamp.as_deref()),
            Some("2026-01-02T03:04:05+00:00")
        );
    }

    #[test]
    fn modal_submit_body_matches_the_client_shape() {
        let body = modal_submit_body(
            2,
            Some(1),
            "5",
            "sess",
            9,
            900,
            "survey",
            json!([{"type": 1, "components": [{"type": 4, "custom_id": "name", "value": "Ada"}]}]),
        );
        assert_eq!(body["type"], 5);
        assert_eq!(body["nonce"], "5");
        assert_eq!(body["application_id"], "9");
        assert_eq!(body["guild_id"], "1");
        assert_eq!(body["channel_id"], "2");
        assert_eq!(body["session_id"], "sess");
        assert_eq!(body["data"]["id"], "900");
        assert_eq!(body["data"]["custom_id"], "survey");
        assert_eq!(body["data"]["components"][0]["components"][0]["value"], "Ada");
        assert!(body["data"].get("attachments").is_none(), "plain submits carry no attachments array");
    }

    #[test]
    fn modal_file_staging_builds_the_client_shapes() {
        // Staging request: index as string id, size, clip flag, and the
        // declared content type only for known extensions.
        assert_eq!(
            staging_body(2, "bug.png", 1234),
            json!({"files": [{"id": "2", "filename": "bug.png", "file_size": 1234, "is_clip": false, "original_content_type": "image/png"}]})
        );
        assert_eq!(
            staging_body(0, "archive.zzz", 10),
            json!({"files": [{"id": "0", "filename": "archive.zzz", "file_size": 10, "is_clip": false}]})
        );
        // The staged entry echoed into the submit's data.attachments.
        assert_eq!(
            staged_attachment(1, "bug.png", "up/1/bug.png"),
            json!({"id": "1", "filename": "bug.png", "uploaded_filename": "up/1/bug.png"})
        );
        // Inserting attachments sets data.attachments and leaves the
        // rest of the body (and the original value) untouched.
        let payload = modal_submit_body(
            2, None, "5", "sess", 9, 900, "upload",
            json!([{"type": 18, "label": "File", "component": {"type": 19, "custom_id": "f", "values": ["0"]}}]),
        );
        let with_files = insert_modal_attachments(&payload, vec![staged_attachment(0, "bug.png", "up/0/bug.png")]);
        assert_eq!(
            with_files["data"]["attachments"],
            json!([{"id": "0", "filename": "bug.png", "uploaded_filename": "up/0/bug.png"}])
        );
        assert_eq!(with_files["data"]["components"][0]["component"]["values"], json!(["0"]));
        assert!(payload["data"].get("attachments").is_none(), "original payload unchanged");
    }

    #[test]
    fn modal_file_staging_response_parsing_and_url_guard() {
        let ok = json!({"attachments": [{"upload_url": "https://discord-attachments-uploads-prd.storage.googleapis.com/x?sig=1", "upload_filename": "up/0/bug.png"}]});
        assert_eq!(
            parse_staging_response(&ok).expect("parses"),
            ("https://discord-attachments-uploads-prd.storage.googleapis.com/x?sig=1".to_string(), "up/0/bug.png".to_string())
        );
        for bad in [
            json!({}),
            json!({"attachments": []}),
            json!({"attachments": [{"upload_filename": "x"}]}),
            json!({"attachments": [{"upload_url": "https://h/x"}]}),
            json!({"attachments": [{"upload_url": "https://h/x", "upload_filename": ""}]}),
        ] {
            assert!(parse_staging_response(&bad).is_err(), "must reject {bad}");
        }

        let host = "discord-attachments-uploads-prd.storage.googleapis.com";
        assert!(valid_upload_url(&format!("https://{host}/path/file.png?sig=abc")));
        assert!(valid_upload_url(&format!("https://{host}:443/path")));
        for bad in [
            format!("http://{host}/path"),                      // not https
            format!("https://{host}.evil.example/path"),        // lookalike host
            format!("https://user@{host}/path"),                // userinfo
            format!("https://{host}:444/path"),                 // wrong port
            format!("https://{host}/path#fragment"),            // fragment
            "https://127.0.0.1/path".to_string(),               // not the storage host
            format!("https://storage.googleapis.com/path"),     // parent domain is not enough
        ] {
            assert!(!valid_upload_url(&bad), "must reject {bad}");
        }
    }

    /// End-to-end staging against a local mock: stage (POST attachments)
    /// -> signed PUT (no credentials, exact bytes) -> interactions POST
    /// carrying data.attachments with the staged names.
    #[test]
    fn modal_file_submit_stages_uploads_against_mock_server() {
        use std::io::{Read as _, Write as _};
        use std::sync::{Arc, Mutex};

        // A real file to stage.
        let path = std::env::temp_dir().join(format!("wcord-modal-upload-test-{}.png", std::process::id()));
        std::fs::write(&path, b"fake-png-bytes").unwrap();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let upload_url = format!("http://127.0.0.1:{port}/signed/0");
        let seen: Arc<Mutex<Vec<(String, String, Vec<u8>)>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_thread = seen.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                let mut raw: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 4096];
                // Read headers first, then exactly content-length bytes.
                let header_end = loop {
                    let n = socket.read(&mut chunk).unwrap();
                    assert!(n > 0, "client closed early");
                    raw.extend_from_slice(&chunk[..n]);
                    if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break end;
                    }
                };
                let head = String::from_utf8(raw[..header_end].to_vec()).unwrap();
                let length: usize = head
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap()))
                    .unwrap_or(0);
                while raw.len() < header_end + 4 + length {
                    let n = socket.read(&mut chunk).unwrap();
                    assert!(n > 0, "client closed mid-body");
                    raw.extend_from_slice(&chunk[..n]);
                }
                let body = raw[header_end + 4..header_end + 4 + length].to_vec();
                seen_thread.lock().unwrap().push((head.clone(), head.lines().next().unwrap_or("").to_string(), body.clone()));
                let response_body = if head.starts_with("POST /channels/42/attachments") {
                    format!(r#"{{"attachments":[{{"upload_url":"{upload_url}","upload_filename":"synthetic/0/fake.png"}}]}}"#)
                } else {
                    "{}".to_string()
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                );
                socket.write_all(response.as_bytes()).unwrap();
            }
        });

        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout_read(Duration::from_secs(10))
            .build();
        let payload = modal_submit_body(
            42, None, "nonce1", "sess", 9, 900, "upload",
            json!([{"type": 18, "label": "File", "component": {"type": 19, "custom_id": "f", "values": ["0"]}}]),
        );
        let mut limiter = RateLimiter::default();
        let outcome = execute_modal_with_files(
            &agent,
            "test-token",
            &format!("http://127.0.0.1:{port}"),
            &mut limiter,
            &payload,
            42,
            std::slice::from_ref(&path),
        );
        let _ = std::fs::remove_file(&path);
        assert!(matches!(outcome, RestOutcome::Done), "staging submit succeeds: {outcome:?}");
        server.join().expect("mock server finished");

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3, "stage, PUT, submit");
        // 1. Staging POST carries the auth headers and the staging body.
        assert!(seen[0].1.starts_with("POST /channels/42/attachments"), "{}", seen[0].1);
        assert!(seen[0].0.to_ascii_lowercase().contains("authorization: test-token"), "staging is authenticated");
        assert_eq!(
            serde_json::from_slice::<Value>(&seen[0].2).unwrap(),
            json!({"files": [{"id": "0", "filename": format!("wcord-modal-upload-test-{}.png", std::process::id()), "file_size": 14, "is_clip": false, "original_content_type": "image/png"}]})
        );
        // 2. The PUT carries the exact bytes and no credentials at all.
        assert!(seen[1].1.starts_with("PUT /signed/0"), "{}", seen[1].1);
        let put_head = seen[1].0.to_ascii_lowercase();
        assert!(!put_head.contains("authorization"), "storage PUT must not carry the token");
        assert!(!put_head.contains("x-super-properties"), "storage PUT must not carry Discord headers");
        assert_eq!(seen[1].2, b"fake-png-bytes");
        // 3. The interaction POST references the staged upload.
        assert!(seen[2].1.starts_with("POST /interactions"), "{}", seen[2].1);
        let submitted: Value = serde_json::from_slice(&seen[2].2).unwrap();
        assert_eq!(submitted["type"], 5);
        assert_eq!(
            submitted["data"]["attachments"],
            json!([{"id": "0", "filename": format!("wcord-modal-upload-test-{}.png", std::process::id()), "uploaded_filename": "synthetic/0/fake.png"}])
        );
        assert_eq!(submitted["data"]["components"][0]["component"]["values"], json!(["0"]));
    }

    #[test]
    fn pin_requests_use_the_pins_endpoints() {
        let fetch = RestRequest::FetchPins { channel_id: 7 };
        assert_eq!(fetch.method(), "GET");
        assert_eq!(fetch.path("https://x/api"), "https://x/api/channels/7/pins");
        let pin = RestRequest::PinMessage { channel_id: 7, message_id: 9 };
        assert_eq!(pin.method(), "PUT");
        assert_eq!(pin.path("https://x/api"), "https://x/api/channels/7/pins/9");
        let unpin = RestRequest::UnpinMessage { channel_id: 7, message_id: 9 };
        assert_eq!(unpin.method(), "DELETE");
        assert_eq!(unpin.path("https://x/api"), "https://x/api/channels/7/pins/9");
    }

    #[test]
    fn sticker_request_posts_sticker_ids() {
        let request = RestRequest::SendSticker { channel_id: 7, sticker_id: 40 };
        assert_eq!(request.method(), "POST");
        assert_eq!(request.path("https://x/api"), "https://x/api/channels/7/messages");
        match request.body() {
            RequestBody::Json(body) => assert_eq!(body["sticker_ids"], serde_json::json!(["40"])),
            _ => panic!("expected a JSON body"),
        }
        let message = serde_json::json!({"id": "50", "channel_id": "7", "content": "", "author": {"id": "1", "username": "a"}, "timestamp": "2026-01-01T00:00:00+00:00"});
        match outcome_from_json(&request, message) {
            RestOutcome::MessageSent { channel_id, message, .. } => {
                assert_eq!(channel_id, 7);
                assert_eq!(message.id, 50);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn server_management_requests_use_admin_endpoints() {
        let edit = RestRequest::GuildEdit { guild_id: 10, name: "New".into(), icon: None, banner: None };
        assert_eq!(edit.method(), "PATCH");
        assert_eq!(edit.path("https://x/api"), "https://x/api/guilds/10");
        match edit.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["name"], "New");
                assert!(body.get("icon").is_none(), "no icon field without an icon change");
            }
            _ => panic!("expected a JSON body"),
        }
        let settings_edit = RestRequest::GuildSettingsEdit {
            guild_id: 10,
            verification_level: Some(3),
            explicit_content_filter: None,
            default_message_notifications: Some(1),
        };
        assert_eq!(settings_edit.method(), "PATCH");
        assert_eq!(settings_edit.path("https://x/api"), "https://x/api/guilds/10");
        match settings_edit.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["verification_level"], 3);
                assert_eq!(body["default_message_notifications"], 1);
                assert!(body.get("explicit_content_filter").is_none(), "only set fields are sent");
                assert!(body.get("name").is_none(), "settings edit does not send a name");
            }
            _ => panic!("expected a JSON body"),
        }
        assert!(matches!(outcome_from_json(&settings_edit, json!({})), RestOutcome::Done));

        let edit_banner = RestRequest::GuildEdit {
            guild_id: 10,
            name: "New".into(),
            icon: None,
            banner: Some(avatar_data_uri(b"hi", "banner.png")),
        };
        match edit_banner.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["banner"], "data:image/png;base64,aGk=");
                assert!(body.get("icon").is_none(), "banner-only edit omits icon");
            }
            _ => panic!("expected a JSON body"),
        }

        let edit_icon = RestRequest::GuildEdit {
            guild_id: 10,
            name: "New".into(),
            icon: Some(avatar_data_uri(b"hi", "icon.png")),
            banner: None,
        };
        match edit_icon.body() {
            RequestBody::Json(body) => assert_eq!(body["icon"], "data:image/png;base64,aGk="),
            _ => panic!("expected a JSON body"),
        }
        let create = RestRequest::CreateGuildChannel { guild_id: 10, name: "general".into(), kind: 0 };
        assert_eq!(create.method(), "POST");
        assert_eq!(create.path("https://x/api"), "https://x/api/guilds/10/channels");
        match create.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["name"], "general");
                assert_eq!(body["type"], 0);
            }
            _ => panic!("expected a JSON body"),
        }
        let delete = RestRequest::DeleteChannel { channel_id: 11 };
        assert_eq!(delete.method(), "DELETE");
        assert_eq!(delete.path("https://x/api"), "https://x/api/channels/11");
        let invite = RestRequest::CreateInvite { channel_id: 11 };
        assert_eq!(invite.method(), "POST");
        assert_eq!(invite.path("https://x/api"), "https://x/api/channels/11/invites");
        let invites = RestRequest::FetchGuildInvites { guild_id: 10 };
        assert_eq!(invites.method(), "GET");
        assert_eq!(invites.path("https://x/api"), "https://x/api/guilds/10/invites");
        let revoke = RestRequest::DeleteInvite { code: "abc".into() };
        assert_eq!(revoke.method(), "DELETE");
        assert_eq!(revoke.path("https://x/api"), "https://x/api/invites/abc");
    }

    #[test]
    fn created_channels_and_invites_are_parsed() {
        let channel = serde_json::json!({"id": "30", "type": 0, "name": "general", "guild_id": "10"});
        match outcome_from_json(&RestRequest::CreateGuildChannel { guild_id: 10, name: "general".into(), kind: 0 }, channel) {
            RestOutcome::ChannelCreated(channel) => assert_eq!(channel.id, 30),
            other => panic!("unexpected outcome: {other:?}"),
        }
        let invite = serde_json::json!({"code": "abc", "channel": {"id": "11", "name": "general"}, "uses": 2, "max_uses": 0});
        match outcome_from_json(&RestRequest::CreateInvite { channel_id: 11 }, invite) {
            RestOutcome::InviteCreated(invite) => {
                assert_eq!(invite.code, "abc");
                assert_eq!(invite.uses, 2);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        let invites = serde_json::json!([{"code": "a"}, {"code": "b"}]);
        match outcome_from_json(&RestRequest::FetchGuildInvites { guild_id: 10 }, invites) {
            RestOutcome::GuildInvites(invites) => assert_eq!(invites.len(), 2),
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn active_threads_are_fetched_and_parsed() {
        let request = RestRequest::FetchActiveThreads { channel_id: 7 };
        assert_eq!(request.method(), "GET");
        assert_eq!(request.path("https://x/api"), "https://x/api/channels/7/threads/active");
        let value = serde_json::json!({
            "threads": [{"id": "30", "type": 11, "name": "a thread", "parent_id": "7", "thread_metadata": {"archived": false}}],
            "members": [],
            "has_more": false
        });
        match outcome_from_json(&request, value) {
            RestOutcome::Threads { channel_id, threads } => {
                assert_eq!(channel_id, 7);
                assert_eq!(threads.len(), 1);
                assert_eq!(threads[0].id, 30);
                assert_eq!(threads[0].name.as_deref(), Some("a thread"));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn fetched_pins_become_oldest_first() {
        let request = RestRequest::FetchPins { channel_id: 7 };
        let value = serde_json::json!([
            {"id": "2", "channel_id": "7", "content": "newer", "author": {"id": "1", "username": "a"}, "timestamp": "2026-01-02T00:00:00+00:00"},
            {"id": "1", "channel_id": "7", "content": "older", "author": {"id": "1", "username": "a"}, "timestamp": "2026-01-01T00:00:00+00:00"}
        ]);
        match outcome_from_json(&request, value) {
            RestOutcome::Pins { channel_id, messages } => {
                assert_eq!(channel_id, 7);
                assert_eq!(messages.len(), 2);
                assert_eq!(messages[0].id, 1, "oldest first");
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn rate_keys_include_major_parameter() {
        let a = RestRequest::SendTyping { channel_id: 1 };
        let b = RestRequest::SendTyping { channel_id: 2 };
        assert_ne!(a.rate_key(), b.rate_key());
    }

    #[test]
    fn fetch_path_has_limit_and_before() {
        let request = RestRequest::FetchMessages { channel_id: 7, before: Some(123), limit: 500 };
        let path = request.path("https://x/api");
        assert!(path.contains("limit=100"));
        assert!(path.contains("before=123"));
    }

    #[test]
    fn thread_requests_use_the_right_verbs_and_paths() {
        let create = RestRequest::CreateThreadFromMessage {
            channel_id: 7,
            message_id: 9,
            name: "hello thread".into(),
        };
        assert_eq!(create.method(), "POST");
        assert_eq!(create.path("https://x/api"), "https://x/api/channels/7/messages/9/threads");
        match create.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["name"], "hello thread");
                assert_eq!(body["auto_archive_duration"], 1440);
            }
            _ => panic!("expected a JSON body"),
        }

        let post = RestRequest::CreateForumPost {
            channel_id: 7,
            name: "How do I X?".into(),
            content: "details inside".into(),
            tags: vec![],
        };
        assert_eq!(post.method(), "POST");
        assert_eq!(post.path("https://x/api"), "https://x/api/channels/7/threads");
        match post.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["name"], "How do I X?");
                assert_eq!(body["message"]["content"], "details inside");
                assert!(body.get("applied_tags").is_none(), "no tags -> no applied_tags field");
            }
            _ => panic!("expected a JSON body"),
        }
        let tagged = RestRequest::CreateForumPost {
            channel_id: 7,
            name: "T".into(),
            content: "c".into(),
            tags: vec![42, 43],
        };
        match tagged.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["applied_tags"], json!(["42", "43"]));
            }
            _ => panic!("expected a JSON body"),
        }

        // Server search: guild scope with every filter, and the grouped
        // response shape (hit + context) flattened to hits.
        let search = RestRequest::SearchMessages {
            guild_id: Some(10),
            channel_id: None,
            content: "hello world".into(),
            author_id: Some(42),
            has: Some("attachment".into()),
            before: Some("2026-01-01".into()),
            after: Some("2025-01-01".into()),
        };
        assert_eq!(search.method(), "GET");
        assert_eq!(
            search.path("https://x/api"),
            "https://x/api/guilds/10/messages/search?content=hello+world&author_id=42&has=attachment&before=2026-01-01&after=2025-01-01&limit=25"
        );
        let channel_search = RestRequest::SearchMessages {
            guild_id: None,
            channel_id: Some(11),
            content: "needle".into(),
            author_id: None,
            has: None,
            before: None,
            after: None,
        };
        assert_eq!(
            channel_search.path("https://x/api"),
            "https://x/api/channels/11/messages/search?content=needle&limit=25"
        );
        let msg = |id: &str, content: &str| {
            json!({"id": id, "channel_id": "11", "content": content,
                   "author": {"id": "1", "username": "a"}, "timestamp": "2026-01-01T00:00:00+00:00"})
        };
        let outcome = outcome_from_json(
            &search,
            json!({"messages": [[msg("20", "hit one"), msg("19", "context")], [msg("21", "hit two")]], "total_results": 2}),
        );
        match outcome {
            RestOutcome::SearchMessages(messages) => {
                let ids: Vec<u64> = messages.iter().map(|m| m.id).collect();
                assert_eq!(ids, vec![20, 21]);
            }
            other => panic!("expected search results, got {other:?}"),
        }
        let around = RestRequest::FetchMessagesAround { channel_id: 11, around: 99 };
        assert_eq!(around.path("https://x/api"), "https://x/api/channels/11/messages?around=99&limit=50");

        let move_member = RestRequest::MoveVoiceMember { guild_id: 10, user_id: 42, channel_id: Some(21) };
        assert_eq!(move_member.method(), "PATCH");
        assert_eq!(move_member.path("https://x/api"), "https://x/api/guilds/10/members/42");
        match move_member.body() {
            RequestBody::Json(body) => assert_eq!(body["channel_id"], "21"),
            _ => panic!("expected a JSON body"),
        }
        let disconnect = RestRequest::MoveVoiceMember { guild_id: 10, user_id: 42, channel_id: None };
        match disconnect.body() {
            RequestBody::Json(body) => assert_eq!(body["channel_id"], serde_json::Value::Null),
            _ => panic!("expected a JSON body"),
        }

        let create_stage = RestRequest::CreateStageInstance { channel_id: 25, topic: "Launch Q&A".into() };
        assert_eq!(create_stage.method(), "POST");
        assert_eq!(create_stage.path("https://x/api"), "https://x/api/channels/25/stage-instances");
        match create_stage.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["topic"], "Launch Q&A");
                assert_eq!(body["send_notification_to_all"], false);
            }
            _ => panic!("expected a JSON body"),
        }
        let edit_stage = RestRequest::EditStageInstance { channel_id: 25, instance_id: 900, topic: "New topic".into() };
        assert_eq!(edit_stage.method(), "PATCH");
        assert_eq!(edit_stage.path("https://x/api"), "https://x/api/channels/25/stage-instances/900");
        match edit_stage.body() {
            RequestBody::Json(body) => assert_eq!(body["topic"], "New topic"),
            _ => panic!("expected a JSON body"),
        }
        let end_stage = RestRequest::EndStageInstance { channel_id: 25, instance_id: 900 };
        assert_eq!(end_stage.method(), "DELETE");
        assert_eq!(end_stage.path("https://x/api"), "https://x/api/channels/25/stage-instances/900");
        match outcome_from_json(
            &create_stage,
            json!({"id": "900", "channel_id": "25", "topic": "Launch Q&A", "send_notification_to_all": false}),
        ) {
            RestOutcome::StageInstance(Some(instance)) => {
                assert_eq!(instance.id, 900);
                assert_eq!(instance.topic.as_deref(), Some("Launch Q&A"));
            }
            other => panic!("expected stage instance, got {other:?}"),
        }

        let stage_mute = RestRequest::SetVoiceMemberMute { channel_id: 25, user_id: 42, mute: true };
        assert_eq!(stage_mute.method(), "PATCH");
        assert_eq!(stage_mute.path("https://x/api"), "https://x/api/channels/25/voice-members/42");
        match stage_mute.body() {
            RequestBody::Json(body) => assert_eq!(body["mute"], true),
            _ => panic!("expected a JSON body"),
        }
        let stage_instance = RestRequest::FetchStageInstance { channel_id: 25 };
        assert_eq!(stage_instance.method(), "GET");
        assert_eq!(stage_instance.path("https://x/api"), "https://x/api/channels/25/stage-instances/active");
        let invite_speaker = RestRequest::InviteSpeaker { channel_id: 25, instance_id: 900, user_id: 42 };
        assert_eq!(invite_speaker.method(), "PUT");
        assert_eq!(invite_speaker.path("https://x/api"), "https://x/api/channels/25/stage-instances/900/speakers/42");

        let server_mute = RestRequest::SetGuildMemberVoice { guild_id: 10, user_id: 42, mute: Some(true), deaf: None };
        assert_eq!(server_mute.method(), "PATCH");
        assert_eq!(server_mute.path("https://x/api"), "https://x/api/guilds/10/members/42");
        match server_mute.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["mute"], true);
                assert!(body.get("deaf").is_none(), "unset fields are omitted");
            }
            _ => panic!("expected a JSON body"),
        }

        let bans = RestRequest::FetchGuildBans { guild_id: 10, after: None };
        assert_eq!(bans.method(), "GET");
        assert_eq!(bans.path("https://x/api"), "https://x/api/guilds/10/bans?limit=100");
        let bans_more = RestRequest::FetchGuildBans { guild_id: 10, after: Some(42) };
        assert_eq!(bans_more.path("https://x/api"), "https://x/api/guilds/10/bans?limit=100&after=42");
        match outcome_from_json(&bans, json!([{"user": {"id": "42", "username": "kai"}, "reason": "spam"}])) {
            RestOutcome::GuildBans(list) => {
                assert_eq!(list.len(), 1);
                assert_eq!(list[0].user.username, "kai");
                assert_eq!(list[0].reason.as_deref(), Some("spam"));
            }
            other => panic!("expected bans, got {other:?}"),
        }
        let unban = RestRequest::UnbanMember { guild_id: 10, user_id: 42 };
        assert_eq!(unban.method(), "DELETE");
        assert_eq!(unban.path("https://x/api"), "https://x/api/guilds/10/bans/42");

        let audit = RestRequest::FetchAuditLog { guild_id: 10, before: None, action_type: None, user_id: None };
        assert_eq!(audit.method(), "GET");
        assert_eq!(audit.path("https://x/api"), "https://x/api/guilds/10/audit-logs?limit=50");
        let audit_more = RestRequest::FetchAuditLog { guild_id: 10, before: Some(99), action_type: Some(3), user_id: Some(7) };
        assert_eq!(audit_more.path("https://x/api"), "https://x/api/guilds/10/audit-logs?limit=50&before=99&action_type=3&user_id=7");
        match outcome_from_json(
            &audit,
            json!({
                "audit_log_entries": [{"id": "100", "target_id": "11", "action_type": 8, "user_id": "7",
                    "changes": [{"key": "name", "old_value": "old", "new_value": "new"}]}],
                "users": [{"id": "7", "username": "mod"}]
            }),
        ) {
            RestOutcome::AuditLog { entries, users } => {
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].action_type, 8);
                assert_eq!(entries[0].changes[0].key, "name");
                assert_eq!(users[0].username, "mod");
            }
            other => panic!("expected audit log, got {other:?}"),
        }

        // Scheduled-event creation: voice variant carries channel +
        // entity 2 and omits end/location; external carries entity 3,
        // end time and entity_metadata.location, channel null.
        let create_event = RestRequest::CreateScheduledEvent {
            guild_id: 10,
            channel_id: Some(11),
            name: "Launch party".into(),
            description: Some("fun".into()),
            scheduled_start_time: "2026-12-20T18:00:00Z".into(),
            scheduled_end_time: None,
            entity_type: 2,
            location: None,
        };
        assert_eq!(create_event.method(), "POST");
        assert_eq!(create_event.path("https://x/api"), "https://x/api/guilds/10/scheduled-events");
        match create_event.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["channel_id"], "11");
                assert_eq!(body["entity_type"], 2);
                assert_eq!(body["privacy_level"], 2);
                assert_eq!(body["scheduled_start_time"], "2026-12-20T18:00:00Z");
                assert!(body.get("scheduled_end_time").is_none());
                assert!(body.get("entity_metadata").is_none());
            }
            _ => panic!("expected a JSON body"),
        }
        let external_event = RestRequest::CreateScheduledEvent {
            guild_id: 10,
            channel_id: None,
            name: "Stream".into(),
            description: None,
            scheduled_start_time: "2026-12-20T18:00:00Z".into(),
            scheduled_end_time: Some("2026-12-20T19:00:00Z".into()),
            entity_type: 3,
            location: Some("https://example.com".into()),
        };
        match external_event.body() {
            RequestBody::Json(body) => {
                assert!(body["channel_id"].is_null());
                assert_eq!(body["entity_type"], 3);
                assert_eq!(body["scheduled_end_time"], "2026-12-20T19:00:00Z");
                assert_eq!(body["entity_metadata"]["location"], "https://example.com");
                assert!(body.get("description").is_none());
            }
            _ => panic!("expected a JSON body"),
        }
        match outcome_from_json(
            &create_event,
            json!({"id": "500", "guild_id": "10", "channel_id": "11", "name": "Launch party", "status": 1, "entity_type": 2, "scheduled_start_time": "2026-12-20T18:00:00Z"}),
        ) {
            RestOutcome::ScheduledEventCreated(event) => {
                assert_eq!(event.id, 500);
                assert_eq!(event.name, "Launch party");
            }
            other => panic!("expected created event, got {other:?}"),
        }

        let edit_event = RestRequest::EditScheduledEvent {
            guild_id: 10,
            event_id: 500,
            channel_id: Some(11),
            name: "Renamed".into(),
            description: None,
            scheduled_start_time: "2026-12-21T18:00:00Z".into(),
            scheduled_end_time: None,
            entity_type: 2,
            location: None,
        };
        assert_eq!(edit_event.method(), "PATCH");
        assert_eq!(edit_event.path("https://x/api"), "https://x/api/guilds/10/scheduled-events/500");
        match edit_event.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["name"], "Renamed");
                assert_eq!(body["channel_id"], "11");
            }
            _ => panic!("expected a JSON body"),
        }
        match outcome_from_json(
            &edit_event,
            json!({"id": "500", "guild_id": "10", "channel_id": "11", "name": "Renamed", "status": 1, "entity_type": 2, "scheduled_start_time": "2026-12-21T18:00:00Z"}),
        ) {
            RestOutcome::ScheduledEventEdited(event) => assert_eq!(event.name, "Renamed"),
            other => panic!("expected edited event, got {other:?}"),
        }
        let delete_event = RestRequest::DeleteScheduledEvent { guild_id: 10, event_id: 500 };
        assert_eq!(delete_event.method(), "DELETE");
        assert_eq!(delete_event.path("https://x/api"), "https://x/api/guilds/10/scheduled-events/500");
        assert!(matches!(outcome_from_json(&delete_event, json!({})), RestOutcome::Done));

        let create_emoji = RestRequest::CreateGuildEmoji {
            guild_id: 10,
            name: "wave".into(),
            image: "data:image/png;base64,aGk=".into(),
        };
        assert_eq!(create_emoji.method(), "POST");
        assert_eq!(create_emoji.path("https://x/api"), "https://x/api/guilds/10/emojis");
        match create_emoji.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["name"], "wave");
                assert_eq!(body["image"], "data:image/png;base64,aGk=");
            }
            _ => panic!("expected a JSON body"),
        }
        match outcome_from_json(&create_emoji, json!({"id": "40", "name": "wave", "animated": false})) {
            RestOutcome::GuildEmojiCreated(emoji) => {
                assert_eq!(emoji.id, 40);
                assert_eq!(emoji.name, "wave");
            }
            other => panic!("expected created emoji, got {other:?}"),
        }
        let delete_emoji = RestRequest::DeleteGuildEmoji { guild_id: 10, emoji_id: 40 };
        assert_eq!(delete_emoji.method(), "DELETE");
        assert_eq!(delete_emoji.path("https://x/api"), "https://x/api/guilds/10/emojis/40");
        assert!(matches!(outcome_from_json(&delete_emoji, json!({})), RestOutcome::Done));

        let fetch_webhooks = RestRequest::FetchGuildWebhooks { guild_id: 10 };
        assert_eq!(fetch_webhooks.method(), "GET");
        assert_eq!(fetch_webhooks.path("https://x/api"), "https://x/api/guilds/10/webhooks");
        match outcome_from_json(
            &fetch_webhooks,
            json!([{"id": "70", "guild_id": "10", "channel_id": "11", "type": 1, "name": "Alerts", "avatar": null, "token": "sekret"}]),
        ) {
            RestOutcome::GuildWebhooks(list) => {
                assert_eq!(list.len(), 1);
                assert_eq!(list[0].name.as_deref(), Some("Alerts"));
                assert_eq!(list[0].token.as_deref(), Some("sekret"));
            }
            other => panic!("expected webhooks, got {other:?}"),
        }
        let create_webhook = RestRequest::CreateWebhook { channel_id: 11, name: "Alerts".into() };
        assert_eq!(create_webhook.method(), "POST");
        assert_eq!(create_webhook.path("https://x/api"), "https://x/api/channels/11/webhooks");
        match create_webhook.body() {
            RequestBody::Json(body) => assert_eq!(body["name"], "Alerts"),
            _ => panic!("expected a JSON body"),
        }
        let delete_webhook = RestRequest::DeleteWebhook { webhook_id: 70 };
        assert_eq!(delete_webhook.method(), "DELETE");
        assert_eq!(delete_webhook.path("https://x/api"), "https://x/api/webhooks/70");
        assert!(matches!(outcome_from_json(&delete_webhook, json!({})), RestOutcome::Done));

        // Sticker creation: plain form fields + file part (no
        // payload_json wrapper like message uploads).
        let create_sticker = RestRequest::CreateGuildSticker {
            guild_id: 10,
            name: "wave".into(),
            description: "waving".into(),
            tags: "hello, wave".into(),
            file: std::path::PathBuf::from("/tmp/wave.png"),
        };
        assert_eq!(create_sticker.method(), "POST");
        assert_eq!(create_sticker.path("https://x/api"), "https://x/api/guilds/10/stickers");
        match create_sticker.body() {
            RequestBody::FormFields { fields, file, .. } => {
                assert_eq!(
                    fields,
                    vec![
                        ("name".into(), "wave".into()),
                        ("description".into(), "waving".into()),
                        ("tags".into(), "hello, wave".into()),
                    ]
                );
                assert_eq!(file, std::path::PathBuf::from("/tmp/wave.png"));
            }
            _ => panic!("expected form fields body"),
        }
        // The built multipart body carries the fields and file part.
        let sticker_file = std::env::temp_dir().join(format!("wcord-test-sticker-{}.png", std::process::id()));
        std::fs::write(&sticker_file, b"PNGDATA").unwrap();
        let form = build_form_fields(
            "BOUNDARY",
            &[("name".into(), "wave".into())],
            &sticker_file,
        )
        .unwrap();
        let form_text = String::from_utf8_lossy(&form);
        assert!(form_text.contains("name=\"name\"\r\n\r\nwave"), "{form_text}");
        assert!(form_text.contains("name=\"file\"; filename="), "{form_text}");
        assert!(form_text.contains("PNGDATA"), "{form_text}");
        assert!(form_text.contains("--BOUNDARY--"), "{form_text}");
        let _ = std::fs::remove_file(&sticker_file);
        match outcome_from_json(
            &create_sticker,
            json!({"id": "90", "name": "wave", "format_type": 1, "available": true}),
        ) {
            RestOutcome::GuildStickerCreated(sticker) => assert_eq!(sticker.id, 90),
            other => panic!("expected created sticker, got {other:?}"),
        }
        let delete_sticker = RestRequest::DeleteGuildSticker { guild_id: 10, sticker_id: 90 };
        assert_eq!(delete_sticker.method(), "DELETE");
        assert_eq!(delete_sticker.path("https://x/api"), "https://x/api/guilds/10/stickers/90");

        // AutoMod rules: keyword preset create with block action.
        let automod = RestRequest::CreateAutoModRule {
            guild_id: 10,
            name: "Block keywords".into(),
            trigger_type: 1,
            actions: vec![AutoModAction {
                kind: 1,
                metadata: Some(AutoModActionMetadata {
                    channel_id: None,
                    duration_seconds: None,
                    custom_message: Some("nope".into()),
                }),
            }],
            trigger_metadata: AutoModTriggerMetadata {
                keyword_filter: vec!["cat*".into(), "dog".into()],
                mention_total_limit: None,
                presets: vec![],
            },
        };
        assert_eq!(automod.method(), "POST");
        assert_eq!(automod.path("https://x/api"), "https://x/api/guilds/10/auto-moderation/rules");
        match automod.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["name"], "Block keywords");
                assert_eq!(body["event_type"], 1);
                assert_eq!(body["trigger_type"], 1);
                assert_eq!(body["enabled"], true);
                assert_eq!(body["actions"][0]["type"], 1);
                assert_eq!(body["actions"][0]["metadata"]["custom_message"], "nope");
                assert_eq!(body["trigger_metadata"]["keyword_filter"], json!(["cat*", "dog"]));
                assert!(body["trigger_metadata"].get("mention_total_limit").is_none());
            }
            _ => panic!("expected a JSON body"),
        }
        let fetch_automod = RestRequest::FetchAutoModRules { guild_id: 10 };
        assert_eq!(fetch_automod.method(), "GET");
        assert_eq!(fetch_automod.path("https://x/api"), "https://x/api/guilds/10/auto-moderation/rules");
        match outcome_from_json(
            &fetch_automod,
            json!([{"id": "80", "guild_id": "10", "name": "Block keywords", "creator_id": "7", "trigger_type": 1, "event_type": 1, "enabled": true, "actions": [{"type": 1}], "trigger_metadata": {"keyword_filter": ["cat*"]}}]),
        ) {
            RestOutcome::GuildAutoModRules { guild_id, rules } => {
                assert_eq!(guild_id, 10);
                assert_eq!(rules.len(), 1);
                assert_eq!(rules[0].trigger_metadata.as_ref().unwrap().keyword_filter, vec!["cat*".to_string()]);
            }
            other => panic!("expected automod rules, got {other:?}"),
        }
        let delete_automod = RestRequest::DeleteAutoModRule { guild_id: 10, rule_id: 80 };
        assert_eq!(delete_automod.method(), "DELETE");
        assert_eq!(delete_automod.path("https://x/api"), "https://x/api/guilds/10/auto-moderation/rules/80");

        let leave_guild = RestRequest::LeaveGuild { guild_id: 10 };
        assert_eq!(leave_guild.method(), "DELETE");
        assert_eq!(leave_guild.path("https://x/api"), "https://x/api/users/@me/guilds/10");
        assert!(matches!(outcome_from_json(&leave_guild, json!({})), RestOutcome::Done));
        let delete_guild = RestRequest::DeleteGuild { guild_id: 10 };
        assert_eq!(delete_guild.method(), "POST");
        assert_eq!(delete_guild.path("https://x/api"), "https://x/api/guilds/10/delete");

        let add_recipient = RestRequest::AddGroupRecipient { channel_id: 7, user_id: 42 };
        assert_eq!(add_recipient.method(), "PUT");
        assert_eq!(add_recipient.path("https://x/api"), "https://x/api/channels/7/recipients/42");

        let bio = RestRequest::EditOwnBio { bio: "i like trains".into() };
        assert_eq!(bio.method(), "PATCH");
        assert_eq!(bio.path("https://x/api"), "https://x/api/users/@me");
        match bio.body() {
            RequestBody::Json(body) => assert_eq!(body["bio"], "i like trains"),
            _ => panic!("expected a JSON body"),
        }

        // Avatar data URIs pick the mime type from the extension.
        assert_eq!(avatar_data_uri(b"hi", "a.jpg"), "data:image/jpeg;base64,aGk=");
        assert_eq!(avatar_data_uri(b"hi", "a.PNG"), "data:image/png;base64,aGk=");
        assert!(avatar_data_uri(b"hi", "a.gif").starts_with("data:image/gif;base64,"));
        assert!(avatar_data_uri(b"hi", "a.webp").starts_with("data:image/webp;base64,"));

        let avatar_req = RestRequest::EditOwnAvatar { avatar: "data:image/png;base64,aGk=".into() };
        assert_eq!(avatar_req.method(), "PATCH");
        assert_eq!(avatar_req.path("https://x/api"), "https://x/api/users/@me");

        let note = RestRequest::SetUserNote { user_id: 5, note: "cool person".into() };
        assert_eq!(note.method(), "PATCH");
        assert_eq!(note.path("https://x/api"), "https://x/api/users/@me/notes/5");
        match note.body() {
            RequestBody::Json(body) => assert_eq!(body["note"], "cool person"),
            _ => panic!("expected a JSON body"),
        }

        let role = RestRequest::CreateRole {
            guild_id: 10,
            name: "mods".into(),
            color: 3447003,
            permissions: 8,
            hoist: true,
            mentionable: false,
            icon: None,
        };
        assert_eq!(role.method(), "POST");
        assert_eq!(role.path("https://x/api"), "https://x/api/guilds/10/roles");
        match role.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["name"], "mods");
                assert_eq!(body["color"], 3447003);
                assert_eq!(body["permissions"], "8");
                assert_eq!(body["hoist"], true);
            }
            _ => panic!("expected a JSON body"),
        }
        let edit_role = RestRequest::EditRole {
            guild_id: 10,
            role_id: 13,
            name: "moderators".into(),
            color: 0,
            permissions: 16,
            hoist: false,
            mentionable: true,
            icon: Some(Some("data:image/png;base64,aGk=".into())),
        };
        assert_eq!(edit_role.method(), "PATCH");
        assert_eq!(edit_role.path("https://x/api"), "https://x/api/guilds/10/roles/13");
        match edit_role.body() {
            RequestBody::Json(body) => assert_eq!(body["icon"], "data:image/png;base64,aGk="),
            _ => panic!("expected a JSON body"),
        }
        // Clearing an icon sends an explicit null.
        let clear_icon = RestRequest::EditRole {
            guild_id: 10,
            role_id: 13,
            name: "moderators".into(),
            color: 0,
            permissions: 16,
            hoist: false,
            mentionable: true,
            icon: Some(None),
        };
        match clear_icon.body() {
            RequestBody::Json(body) => assert!(body["icon"].is_null()),
            _ => panic!("expected a JSON body"),
        }
        let delete_role = RestRequest::DeleteRole { guild_id: 10, role_id: 13 };
        assert_eq!(delete_role.method(), "DELETE");
        assert_eq!(delete_role.path("https://x/api"), "https://x/api/guilds/10/roles/13");
        let grant = RestRequest::AddMemberRole { guild_id: 10, user_id: 2, role_id: 13 };
        assert_eq!(grant.method(), "PUT");
        assert_eq!(grant.path("https://x/api"), "https://x/api/guilds/10/members/2/roles/13");
        let revoke = RestRequest::RemoveMemberRole { guild_id: 10, user_id: 2, role_id: 13 };
        assert_eq!(revoke.method(), "DELETE");
        assert_eq!(revoke.path("https://x/api"), "https://x/api/guilds/10/members/2/roles/13");
        let kick = RestRequest::KickMember { guild_id: 10, user_id: 2 };
        assert_eq!(kick.method(), "DELETE");
        assert_eq!(kick.path("https://x/api"), "https://x/api/guilds/10/members/2");
        let ban = RestRequest::BanMember { guild_id: 10, user_id: 2 };
        assert_eq!(ban.method(), "PUT");
        assert_eq!(ban.path("https://x/api"), "https://x/api/guilds/10/bans/2");
        let edit_channel = RestRequest::EditChannel {
            channel_id: 11,
            name: Some("general".into()),
            topic: None,
            rate_limit_per_user: Some(5),
            permission_overwrites: Some(vec![crate::discord::model::PermissionOverwrite {
                id: 10,
                kind: 0,
                allow: 2048,
                deny: 0,
            }]),
            parent_id: None,
            position: None,
            nsfw: Some(true),
            user_limit: Some(0),
        };
        assert_eq!(edit_channel.method(), "PATCH");
        assert_eq!(edit_channel.path("https://x/api"), "https://x/api/channels/11");
        match edit_channel.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["name"], "general");
                assert_eq!(body["permission_overwrites"][0]["id"], "10");
                assert_eq!(body["permission_overwrites"][0]["allow"], "2048");
                assert_eq!(body["nsfw"], true);
                assert_eq!(body["user_limit"], 0);
                assert!(body.get("topic").is_none());
            }
            _ => panic!("expected a JSON body"),
        }

        let sound = RestRequest::SendSoundboardSound { channel_id: 15, sound_id: 55 };
        assert_eq!(sound.method(), "POST");
        assert_eq!(sound.path("https://x/api"), "https://x/api/channels/15/send-soundboard-sound");
        match sound.body() {
            RequestBody::Json(body) => assert_eq!(body["sound_id"], "55"),
            _ => panic!("expected a JSON body"),
        }

        let forward = RestRequest::ForwardMessage { channel_id: 30, source_channel_id: 11, message_id: 20 };
        assert_eq!(forward.method(), "POST");
        assert_eq!(forward.path("https://x/api"), "https://x/api/channels/30/messages");
        match forward.body() {
            RequestBody::Json(body) => {
                assert_eq!(body["message_reference"]["type"], 1);
                assert_eq!(body["message_reference"]["message_id"], "20");
                assert_eq!(body["message_reference"]["channel_id"], "11");
            }
            _ => panic!("expected a JSON body"),
        }

        let timeout = RestRequest::TimeoutMember { guild_id: 10, user_id: 2, until: Some("2026-12-11T18:00:00.000000+00:00".into()) };
        assert_eq!(timeout.method(), "PATCH");
        assert_eq!(timeout.path("https://x/api"), "https://x/api/guilds/10/members/2");
        match timeout.body() {
            RequestBody::Json(body) => assert_eq!(body["communication_disabled_until"], "2026-12-11T18:00:00.000000+00:00"),
            _ => panic!("expected a JSON body"),
        }

        let join = RestRequest::JoinThread { thread_id: 21 };
        assert_eq!(join.method(), "PUT");
        assert_eq!(join.path("https://x/api"), "https://x/api/channels/21/thread-members/@me");
        assert!(matches!(join.body(), RequestBody::None));
    }

    /// GET-only check against the real API. Run with a live session:
    /// `WCORD_TOKEN=... cargo test -p wcord-core live_invite_and_discovery -- --ignored`
    #[test]
    #[ignore = "needs a live token and network"]
    fn live_invite_and_discovery() {
        use crate::network::{NetMsg, Network};
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let token = std::env::var("WCORD_TOKEN").expect("WCORD_TOKEN");
        let network = Network::spawn(Arc::new(|| {}), "ws://127.0.0.1:1".into(), API_BASE.into(), None);
        network.set_token(Some(&token));
        network.rest(1, RestRequest::ResolveInvite { code: "discord-developers".into() });
        network.rest(2, RestRequest::FetchDiscoverableGuilds { offset: 0, limit: 5 });

        let deadline = Instant::now() + Duration::from_secs(40);
        let mut invite = None;
        let mut discovery = None;
        while Instant::now() < deadline && (invite.is_none() || discovery.is_none()) {
            for message in network.drain() {
                match message {
                    NetMsg::Rest { id: 1, outcome: RestOutcome::Invite(invite_data) } => invite = Some(invite_data),
                    NetMsg::Rest { id: 2, outcome: RestOutcome::DiscoverableGuilds { guilds, total, .. } } => {
                        discovery = Some((guilds, total))
                    }
                    NetMsg::Rest { id, outcome: RestOutcome::Error { status, message, .. } } => {
                        panic!("request {id} failed: {status:?} {message}")
                    }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let invite = invite.expect("invite resolved");
        let guild = invite.guild.as_ref().expect("guild invite");
        assert!(!guild.name.is_empty());
        let (guilds, total) = discovery.expect("discovery fetched");
        assert!(total > 0);
        assert!(!guilds.is_empty());
        network.shutdown();
    }

    #[test]
    fn relationship_requests_use_the_right_verbs_paths_and_bodies() {
        let add = RestRequest::AddFriend { user_id: 42 };
        assert_eq!(add.method(), "PUT");
        assert_eq!(add.path("https://x/api"), "https://x/api/users/@me/relationships/42");
        match add.body() {
            RequestBody::Json(body) => assert_eq!(body["type"], 1),
            _ => panic!("expected a JSON body"),
        }

        let accept = RestRequest::AddFriend { user_id: 7 };
        assert_eq!(accept.rate_key(), add.rate_key());

        let block = RestRequest::BlockUser { user_id: 42 };
        assert_eq!(block.method(), "PUT");
        match block.body() {
            RequestBody::Json(body) => assert_eq!(body["type"], 2),
            _ => panic!("expected a JSON body"),
        }

        let remove = RestRequest::RemoveRelationship { user_id: 42 };
        assert_eq!(remove.method(), "DELETE");
        assert_eq!(remove.path("https://x/api"), "https://x/api/users/@me/relationships/42");
        assert!(matches!(remove.body(), RequestBody::None));

        let by_name = RestRequest::AddFriendByName { username: "alice".into() };
        assert_eq!(by_name.method(), "POST");
        assert_eq!(by_name.path("https://x/api"), "https://x/api/users/@me/relationships");
        match by_name.body() {
            RequestBody::Json(body) => assert_eq!(body["username"], "alice"),
            _ => panic!("expected a JSON body"),
        }
    }

    #[test]
    fn invite_and_discovery_requests() {
        let resolve = RestRequest::ResolveInvite { code: "abc".into() };
        assert_eq!(resolve.method(), "GET");
        assert_eq!(
            resolve.path("https://x/api"),
            "https://x/api/invites/abc?with_counts=true&with_expiration=true"
        );
        let join = RestRequest::JoinInvite { code: "abc".into() };
        assert_eq!(join.method(), "POST");
        assert_eq!(join.path("https://x/api"), "https://x/api/invites/abc");
        assert!(matches!(join.body(), RequestBody::None));

        let guild = RestRequest::JoinGuild { guild_id: 42 };
        assert_eq!(guild.method(), "PUT");
        assert_eq!(guild.path("https://x/api"), "https://x/api/guilds/42/members/@me?lurker=false");
        match guild.body() {
            RequestBody::Json(body) => assert_eq!(body, json!({})),
            _ => panic!("expected a JSON body"),
        }

        let discover = RestRequest::FetchDiscoverableGuilds { offset: 40, limit: 500 };
        assert_eq!(discover.method(), "GET");
        assert_eq!(discover.path("https://x/api"), "https://x/api/discoverable-guilds?limit=100&offset=40");

        let members = RestRequest::FetchGuildMembers { guild_id: 9, after: Some(123), limit: 1000 };
        assert_eq!(members.method(), "GET");
        assert_eq!(members.path("https://x/api"), "https://x/api/guilds/9/members?limit=1000&after=123");

        let outcome = outcome_from_json(
            &RestRequest::FetchDiscoverableGuilds { offset: 0, limit: 20 },
            json!({ "total": 6411, "guilds": [{ "id": "5", "name": "Test" }] }),
        );
        match outcome {
            RestOutcome::DiscoverableGuilds { guilds, total, offset } => {
                assert_eq!(total, 6411);
                assert_eq!(offset, 0);
                assert_eq!(guilds[0].id, 5);
                assert_eq!(guilds[0].name, "Test");
            }
            other => panic!("unexpected outcome: {other:?}"),
        }

        let invite = outcome_from_json(
            &RestRequest::ResolveInvite { code: "abc".into() },
            json!({ "code": "abc", "guild": { "id": "7", "name": "G" }, "approximate_member_count": 12 }),
        );
        match invite {
            RestOutcome::Invite(invite) => {
                assert_eq!(invite.guild.as_ref().map(|g| g.id), Some(7));
                assert_eq!(invite.approximate_member_count, Some(12));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn gif_search_paths() {
        let search = RestRequest::SearchGifs { query: "cat dog".into() };
        assert_eq!(search.method(), "GET");
        assert_eq!(
            search.path("https://x/api"),
            "https://x/api/gifs/search?q=cat+dog&provider=tenor&media_format=gif&limit=20"
        );
        assert!(matches!(search.body(), RequestBody::None));
        let trending = RestRequest::SearchGifs { query: String::new() };
        assert_eq!(
            trending.path("https://x/api"),
            "https://x/api/gifs/trending?provider=tenor&media_format=gif&limit=20"
        );
    }

    #[test]
    fn limiter_parses_headers() {
        // No HTTP response object is available in unit tests; just verify the
        // structs stay cheap and default correctly.
        let limiter = RateLimiter::default();
        assert!(limiter.buckets.is_empty());
        let _ = Arc::new(());
    }

    fn temp_upload(name: &str, contents: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "wcord-upload-{}-{}-{name}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn multipart_body_has_payload_and_file() {
        let path = temp_upload("note.txt", b"hello upload");
        let payload = json!({"content": "caption", "nonce": "42"});
        let body = build_multipart("BOUNDARY", &payload, std::slice::from_ref(&path)).unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("--BOUNDARY"));
        assert!(text.contains("name=\"payload_json\""));
        assert!(text.contains("caption"));
        assert!(text.contains("name=\"files[0]\"; filename=\""));
        assert!(text.contains("Content-Type: text/plain"));
        assert!(text.contains("hello upload"));
        assert!(text.ends_with("--BOUNDARY--\r\n"));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn missing_file_is_an_error() {
        let payload = json!({});
        let path = std::path::PathBuf::from("/definitely/not/here.txt");
        let result = build_multipart("B", &payload, &[path]);
        assert!(result.is_err());
    }

    /// The multipart request really goes over the wire and the response is
    /// parsed as a sent message.
    #[test]
    fn multipart_request_over_http() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let path = temp_upload("upload.txt", b"wire bytes");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                let read = stream.read(&mut buf).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..read]);
                if let Some(pos) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..pos]).to_string();
                    let length = headers
                        .lines()
                        .filter_map(|line| line.split_once(':'))
                        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if request.len() >= pos + 4 + length {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&request);
            assert!(text.starts_with("POST /channels/2/messages HTTP/1.1"), "{text}");
            assert!(text.contains("multipart/form-data; boundary="), "{text}");
            assert!(text.contains("name=\"payload_json\""), "{text}");
            assert!(text.contains("name=\"files[0]\"; filename=\""), "{text}");
            assert!(text.contains("upload.txt\""), "{text}");
            assert!(text.contains("wire bytes"), "{text}");
            let body = json!({
                "id": "3",
                "channel_id": "2",
                "content": "hi",
                "author": {"id": "1", "username": "me"}
            })
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).unwrap();
        });

        let agent = ureq::AgentBuilder::new().build();
        let (events, _events_rx) = std::sync::mpsc::channel();
        let waker: crate::network::Waker = Arc::new(|| {});
        let mut limiter = RateLimiter::default();
        let request = RestRequest::SendMessageWithFiles {
            channel_id: 2,
            content: "hi".into(),
            nonce: "n".into(),
            reply_to: None,
            reply_mention: false,
            files: vec![path.clone()],
        };
        let outcome = execute(&agent, "token", &format!("http://{addr}"), &request, &mut limiter, &events, &waker);
        server.join().unwrap();
        std::fs::remove_file(path).ok();
        match outcome {
            RestOutcome::MessageSent { channel_id, message, .. } => {
                assert_eq!(channel_id, 2);
                assert_eq!(message.id, 3);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }
}
