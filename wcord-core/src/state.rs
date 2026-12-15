//! In-memory client state.
//!
//! Built for a small footprint: every cache is bounded (messages per channel,
//! users, typing entries) and unknown payload fields are dropped at parse
//! time. Applying events is O(1) except for sidebar/member sorting, which is
//! only done on demand.

use crate::discord::gateway::GatewayEvent;
use crate::discord::model::*;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

pub const TYPING_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    Offline,
    Connecting,
    Online,
    Reconnecting,
    Fatal,
}

impl Connection {
    pub fn label(self) -> &'static str {
        match self {
            Connection::Offline => "offline",
            Connection::Connecting => "connecting",
            Connection::Online => "online",
            Connection::Reconnecting => "reconnecting",
            Connection::Fatal => "error",
        }
    }
}

#[derive(Debug, Clone)]
pub struct TypingUser {
    pub user_id: Snowflake,
    pub until: Instant,
}

#[derive(Debug, Clone)]
pub struct MemberRow {
    pub user_id: Snowflake,
    pub name: String,
    pub status: String,
    pub color: u32,
    pub bot: bool,
    pub timed_out: bool,
}

#[derive(Debug, Clone)]
pub enum SidebarRow {
    Category { id: Snowflake, name: String },
    Channel { id: Snowflake },
}

pub struct ClientState {
    pub me: Option<User>,
    pub guilds: HashMap<Snowflake, Guild>,
    pub guild_order: Vec<Snowflake>,
    pub channels: HashMap<Snowflake, Channel>,
    pub private_channels: Vec<Snowflake>,
    pub messages: HashMap<Snowflake, VecDeque<Message>>,
    pub users: HashMap<Snowflake, User>,
    /// (guild id, user id) -> presence
    pub presences: HashMap<(Snowflake, Snowflake), Presence>,
    pub unread: HashMap<Snowflake, u32>,
    pub mentions: HashMap<Snowflake, u32>,
    pub last_read: HashMap<Snowflake, Snowflake>,
    pub typing: HashMap<Snowflake, Vec<TypingUser>>,
    pub connection: Connection,
    pub connection_note: String,
    pub max_messages_per_channel: usize,
    pub max_users: usize,
    pub gateway_ready: bool,
    /// Gateway session id from READY, sent with slash-command interactions.
    pub gateway_session_id: String,
    /// Scheduled events per guild, kept sorted by start time on read.
    pub scheduled_events: HashMap<Snowflake, Vec<GuildScheduledEvent>>,
    /// Auto-moderation rules per guild.
    pub automod_rules: HashMap<Snowflake, Vec<AutoModRule>>,
    /// Events we RSVP'd to (tracked from our own user add/remove echoes).
    pub subscribed_events: std::collections::HashSet<Snowflake>,
}

impl ClientState {
    pub fn new(max_messages_per_channel: usize) -> Self {
        Self {
            me: None,
            guilds: HashMap::new(),
            guild_order: Vec::new(),
            channels: HashMap::new(),
            private_channels: Vec::new(),
            messages: HashMap::new(),
            users: HashMap::new(),
            presences: HashMap::new(),
            unread: HashMap::new(),
            mentions: HashMap::new(),
            last_read: HashMap::new(),
            typing: HashMap::new(),
            connection: Connection::Offline,
            connection_note: String::new(),
            max_messages_per_channel: max_messages_per_channel.max(20),
            max_users: 8192,
            gateway_ready: false,
            gateway_session_id: String::new(),
            scheduled_events: HashMap::new(),
            subscribed_events: std::collections::HashSet::new(),
            automod_rules: HashMap::new(),
        }
    }

    // ---------------------------------------------------------------- users

    fn remember_user(&mut self, user: &User) {
        if user.id == 0 {
            return;
        }
        if self.users.len() >= self.max_users && !self.users.contains_key(&user.id) {
            // Rare overflow: drop the cache. Guild/member data still holds
            // names and the cache repopulates itself as events arrive.
            self.users.clear();
        }
        self.users.insert(user.id, user.clone());
    }

    pub fn user_name(&self, user_id: Snowflake) -> String {
        self.users
            .get(&user_id)
            .map(|u| u.display_name().to_string())
            .unwrap_or_else(|| "unknown".into())
    }

    pub fn user(&self, user_id: Snowflake) -> Option<&User> {
        self.users.get(&user_id)
    }

    // ------------------------------------------------------------- channels

    pub fn channel(&self, channel_id: Snowflake) -> Option<&Channel> {
        self.channels.get(&channel_id)
    }

    pub fn channel_name(&self, channel_id: Snowflake) -> String {
        self.channels
            .get(&channel_id)
            .map(|c| c.display_name(self.me.as_ref()))
            .unwrap_or_else(|| "unknown-channel".into())
    }

    /// Sorted sidebar rows for a guild: categories with their text channels.
    pub fn guild_sidebar(&self, guild_id: Snowflake) -> Vec<SidebarRow> {
        let Some(guild) = self.guilds.get(&guild_id) else { return Vec::new() };
        let mut categories: Vec<&Channel> = guild
            .channels
            .iter()
            .filter(|c| c.kind == CHANNEL_CATEGORY)
            .collect();
        categories.sort_by_key(|c| (c.position.unwrap_or(0), c.id));

        let mut orphans: Vec<&Channel> = guild
            .channels
            .iter()
            .filter(|c| (c.is_text_like() || c.is_voice_like()) && c.kind != CHANNEL_DM && c.kind != CHANNEL_GROUP_DM)
            .filter(|c| c.parent_id.is_none_or(|p| !self.channels.contains_key(&p)))
            .collect();
        orphans.sort_by_key(|c| (c.position.unwrap_or(0), c.id));

        let mut rows = Vec::with_capacity(guild.channels.len());
        for channel in orphans {
            rows.push(SidebarRow::Channel { id: channel.id });
            self.push_threads(&mut rows, channel.id);
        }
        for category in categories {
            rows.push(SidebarRow::Category {
                id: category.id,
                name: category.name.clone().unwrap_or_else(|| "category".into()),
            });
            let mut children: Vec<&Channel> = guild
                .channels
                .iter()
                .filter(|c| c.parent_id == Some(category.id) && (c.is_text_like() || c.is_voice_like()) && !c.is_thread())
                .collect();
            children.sort_by_key(|c| (c.position.unwrap_or(0), c.id));
            for channel in children {
                rows.push(SidebarRow::Channel { id: channel.id });
                self.push_threads(&mut rows, channel.id);
            }
        }
        rows
    }

    /// Active threads of a channel, newest activity first.
    fn push_threads(&self, rows: &mut Vec<SidebarRow>, parent_id: Snowflake) {
        let mut threads: Vec<&Channel> = self
            .channels
            .values()
            .filter(|c| {
                c.is_thread()
                    && c.parent_id == Some(parent_id)
                    && !c.thread_metadata.as_ref().map(|m| m.archived).unwrap_or(false)
            })
            .collect();
        threads.sort_by_key(|c| std::cmp::Reverse(c.last_message_id.unwrap_or(c.id)));
        // Sidebar guard against channels with hundreds of threads; the
        // threads browser (active + paginated archived) lists them all.
        for thread in threads.into_iter().take(50) {
            rows.push(SidebarRow::Channel { id: thread.id });
        }
    }

    /// Posts of a forum channel (its threads), newest activity first.
    /// Archived posts are excluded, like Discord's default view.
    pub fn forum_posts(&self, forum_id: Snowflake) -> Vec<&Channel> {
        let mut posts: Vec<&Channel> = self
            .channels
            .values()
            .filter(|c| {
                c.is_thread()
                    && c.parent_id == Some(forum_id)
                    && !c.thread_metadata.as_ref().map(|m| m.archived).unwrap_or(false)
            })
            .collect();
        posts.sort_by_key(|c| std::cmp::Reverse(c.last_message_id.unwrap_or(c.id)));
        posts
    }

    /// Active (non-archived) threads of a channel known to the gateway
    /// state, newest activity first. Lets the threads browser render
    /// instantly (and survive the deprecated active-threads REST route
    /// failing) from THREAD_LIST_SYNC / guild-create data.
    pub fn active_threads_for(&self, parent_id: Snowflake) -> Vec<Channel> {
        let mut threads: Vec<Channel> = self
            .channels
            .values()
            .filter(|c| {
                c.is_thread()
                    && c.parent_id == Some(parent_id)
                    && !c.thread_metadata.as_ref().map(|m| m.archived).unwrap_or(false)
            })
            .cloned()
            .collect();
        threads.sort_by_key(|c| std::cmp::Reverse(c.last_message_id.unwrap_or(c.id)));
        threads
    }

    /// Forget a DM entirely (the "Close DM" action): it disappears
    /// from the sidebar until the other person messages again.
    pub fn remove_dm(&mut self, channel_id: Snowflake) {
        self.channels.remove(&channel_id);
        self.messages.remove(&channel_id);
        self.private_channels.retain(|id| *id != channel_id);
        self.unread.remove(&channel_id);
        self.mentions.remove(&channel_id);
        self.last_read.remove(&channel_id);
        self.typing.remove(&channel_id);
    }

    pub fn dm_channels(&self) -> Vec<Snowflake> {
        let mut ids: Vec<Snowflake> = self
            .private_channels
            .iter()
            .copied()
            .filter(|id| self.channels.contains_key(id))
            .collect();
        ids.sort_by_key(|id| {
            std::cmp::Reverse(self.channels.get(id).and_then(|c| c.last_message_id).unwrap_or(0))
        });
        ids
    }

    pub fn guild_channels(&self, guild_id: Snowflake) -> Vec<Snowflake> {
        let Some(guild) = self.guilds.get(&guild_id) else { return Vec::new() };
        guild.channels.iter().map(|c| c.id).collect()
    }

    // ------------------------------------------------------------- messages

    /// Messages as a single contiguous slice-like iterator (handles the
    /// VecDeque wrap-around).
    pub fn messages(&self, channel_id: Snowflake) -> impl Iterator<Item = &Message> {
        self.messages.get(&channel_id).into_iter().flat_map(|m| m.iter())
    }

    pub fn last_message_id(&self, channel_id: Snowflake) -> Option<Snowflake> {
        self.messages.get(&channel_id).and_then(|m| m.back()).map(|m| m.id)
    }

    fn push_message(&mut self, message: Message) {
        let cap = self.max_messages_per_channel;
        let queue = self.messages.entry(message.channel_id).or_default();
        // Replace an optimistic copy that has the same nonce.
        if let Some(nonce) = message.nonce_key() {
            if let Some(existing) = queue.iter_mut().find(|m| m.pending && m.nonce_key().as_deref() == Some(nonce.as_str())) {
                *existing = message;
                return;
            }
        }
        // The gateway and the REST response can both report the same message.
        if queue.iter().any(|m| m.id == message.id) {
            return;
        }
        if queue.len() >= cap {
            queue.pop_front();
        }
        queue.push_back(message);
    }

    pub fn add_local_message(&mut self, message: Message) {
        self.push_message(message);
    }

    /// Insert older messages (from a REST history fetch) at the front.
    pub fn prepend_messages(&mut self, channel_id: Snowflake, messages: Vec<Message>) {
        let cap = self.max_messages_per_channel.saturating_mul(2);
        let queue = self.messages.entry(channel_id).or_default();
        for message in messages.into_iter().rev() {
            if queue.iter().any(|m| m.id == message.id) {
                continue;
            }
            queue.push_front(message);
        }
        while queue.len() > cap {
            queue.pop_back();
        }
    }

    /// Insert a message confirmed by REST without waiting for the gateway echo.
    pub fn apply_message(&mut self, message: Message) {
        self.push_message(message);
    }

    pub fn edit_message(
        &mut self,
        channel_id: Snowflake,
        message_id: Snowflake,
        content: String,
        edited_timestamp: Option<String>,
    ) {
        if let Some(queue) = self.messages.get_mut(&channel_id) {
            if let Some(message) = queue.iter_mut().find(|m| m.id == message_id) {
                message.content = content;
                message.edited_timestamp = edited_timestamp;
            }
        }
    }

    pub fn insert_private_channel(&mut self, channel: Channel) {
        self.insert_channel(channel);
    }

    pub fn remove_message(&mut self, channel_id: Snowflake, message_id: Snowflake) {
        if let Some(queue) = self.messages.get_mut(&channel_id) {
            queue.retain(|m| m.id != message_id);
        }
    }

    pub fn mark_read(&mut self, channel_id: Snowflake, message_id: Option<Snowflake>) {
        self.unread.remove(&channel_id);
        self.mentions.remove(&channel_id);
        if let Some(message_id) = message_id {
            let entry = self.last_read.entry(channel_id).or_insert(0);
            *entry = (*entry).max(message_id);
        }
        self.typing.remove(&channel_id);
    }

    pub fn unread(&self, channel_id: Snowflake) -> u32 {
        self.unread.get(&channel_id).copied().unwrap_or(0)
    }

    /// Newest message the account has read in this channel, if known.
    pub fn last_read(&self, channel_id: Snowflake) -> Option<Snowflake> {
        self.last_read.get(&channel_id).copied()
    }

    pub fn mentions(&self, channel_id: Snowflake) -> u32 {
        self.mentions.get(&channel_id).copied().unwrap_or(0)
    }

    // --------------------------------------------------------------- typing

    pub fn add_typing(&mut self, channel_id: Snowflake, user_id: Snowflake) {
        let until = Instant::now() + TYPING_TIMEOUT;
        let list = self.typing.entry(channel_id).or_default();
        if let Some(existing) = list.iter_mut().find(|t| t.user_id == user_id) {
            existing.until = until;
        } else {
            list.push(TypingUser { user_id, until });
        }
    }

    pub fn prune_typing(&mut self, now: Instant) {
        self.typing.retain(|_, list| {
            list.retain(|t| t.until > now);
            !list.is_empty()
        });
    }

    pub fn typing_names(&self, channel_id: Snowflake) -> Vec<String> {
        let now = Instant::now();
        self.typing
            .get(&channel_id)
            .map(|list| {
                list.iter()
                    .filter(|t| t.until > now)
                    .filter(|t| self.me.as_ref().map(|me| me.id != t.user_id).unwrap_or(true))
                    .map(|t| self.user_name(t.user_id))
                    .collect()
            })
            .unwrap_or_default()
    }

    // -------------------------------------------------------------- members

    /// First activity name a user is currently broadcasting, if any.
    pub fn activity_of(&self, user_id: Snowflake) -> Option<String> {
        self.presences
            .values()
            .find(|p| p.user.as_ref().map(|u| u.id) == Some(user_id))
            .and_then(|p| p.activities.first())
            .map(|a| a.name.clone())
            .filter(|name| !name.is_empty())
    }

    /// The first rich activity (playing/streaming/listening/watching)
    /// a user is broadcasting, excluding custom-status entries.
    pub fn rich_activity_of(&self, user_id: Snowflake) -> Option<&Activity> {
        self.presences
            .values()
            .find(|p| p.user.as_ref().map(|u| u.id) == Some(user_id))
            .and_then(|p| p.activities.iter().find(|a| a.kind != 4 && !a.name.is_empty()))
    }

    /// Custom status text (activity type 4) currently set by a user.
    pub fn custom_status_of(&self, user_id: Snowflake) -> Option<String> {
        self.presences
            .values()
            .find(|p| p.user.as_ref().map(|u| u.id) == Some(user_id))
            .and_then(|p| p.activities.iter().find(|a| a.kind == 4))
            .and_then(|a| a.state.clone())
            .filter(|s| !s.is_empty())
    }

    /// Best-known status for a user (first guild presence that has one).
    pub fn status_of(&self, user_id: Snowflake) -> String {
        self.presences
            .iter()
            .find(|((_, id), _)| *id == user_id)
            .map(|(_, presence)| presence.status.clone())
            .unwrap_or_else(|| "offline".into())
    }

    pub fn member_rows(&self, guild_id: Snowflake) -> Vec<MemberRow> {
        let Some(guild) = self.guilds.get(&guild_id) else { return Vec::new() };
        let mut rows: Vec<MemberRow> = guild
            .members
            .iter()
            .filter_map(|member| {
                let user = member.user.as_ref()?;
                let status = self
                    .presences
                    .get(&(guild_id, user.id))
                    .or_else(|| self.presences.get(&(0, user.id)))
                    .map(|p| p.status.as_str())
                    .unwrap_or("offline")
                    .to_string();
                let color = self.member_color(guild, member);
                Some(MemberRow {
                    user_id: user.id,
                    name: member.display_name().to_string(),
                    status,
                    color,
                    bot: user.bot,
                    timed_out: member.communication_disabled_until.is_some(),
                })
            })
            .collect();
        rows.sort_by(|a, b| {
            status_rank(&a.status)
                .cmp(&status_rank(&b.status))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        rows
    }

    fn member_color(&self, guild: &Guild, member: &Member) -> u32 {
        member
            .roles
            .iter()
            .filter_map(|role_id| guild.roles.iter().find(|r| r.id == *role_id))
            .filter(|r| r.color != 0)
            .max_by_key(|r| r.position)
            .map(|r| r.color)
            .unwrap_or(0)
    }

    /// Highest colored role of a guild member, or 0.
    pub fn role_color_for(&self, guild_id: Snowflake, user_id: Snowflake) -> u32 {
        let Some(guild) = self.guilds.get(&guild_id) else { return 0 };
        let Some(member) = guild.members.iter().find(|m| m.user.as_ref().map(|u| u.id) == Some(user_id)) else {
            return 0;
        };
        self.member_color(guild, member)
    }

    /// Display identity of a guild member as shown next to their
    /// messages: (nickname or username, highest colored role or 0).
    /// `None` when the member is not loaded for this guild (yet).
    pub fn member_identity(&self, guild_id: Snowflake, user_id: Snowflake) -> Option<(String, u32)> {
        let guild = self.guilds.get(&guild_id)?;
        let member = guild.members.iter().find(|m| m.user.as_ref().map(|u| u.id) == Some(user_id))?;
        Some((member.display_name().to_string(), self.member_color(guild, member)))
    }

    /// Guild a channel belongs to, following thread -> parent links.
    pub fn guild_id_for_channel(&self, channel_id: Snowflake) -> Option<Snowflake> {
        let mut channel = self.channels.get(&channel_id)?;
        for _ in 0..4 {
            if let Some(guild_id) = channel.guild_id {
                return Some(guild_id);
            }
            channel = self.channels.get(&channel.parent_id?)?;
        }
        None
    }

    /// Effective permissions for a user in a channel, following Discord's
    /// role -> overwrite calculation.
    pub fn permissions_for(&self, channel_id: Snowflake, user_id: Snowflake) -> u64 {
        let Some(channel) = self.channels.get(&channel_id) else { return 0 };
        let Some(guild_id) = channel.guild_id else {
            // DMs and group DMs have no permission system.
            return u64::MAX;
        };
        let Some(guild) = self.guilds.get(&guild_id) else { return 0 };
        if guild.owner_id == Some(user_id) {
            return u64::MAX;
        }
        let member = guild
            .members
            .iter()
            .find(|member| member.user.as_ref().map(|user| user.id) == Some(user_id));
        let mut permissions = guild
            .roles
            .iter()
            .find(|role| role.id == guild_id)
            .map(|role| role.permissions)
            .unwrap_or(0);
        if let Some(member) = member {
            for role_id in &member.roles {
                if let Some(role) = guild.roles.iter().find(|role| role.id == *role_id) {
                    permissions |= role.permissions;
                }
            }
        }
        if permissions & PERM_ADMINISTRATOR != 0 {
            return u64::MAX;
        }

        // Threads inherit their parent's permissions, then their own.
        if let Some(parent) = channel.parent_id {
            if self.channels.get(&parent).map(|c| c.is_thread()).unwrap_or(false) {
                permissions = self.permissions_for(parent, user_id);
            }
        }
        let apply = |permissions: &mut u64, allow: u64, deny: u64| {
            *permissions &= !deny;
            *permissions |= allow;
        };
        for overwrite in &channel.permission_overwrites {
            let matches = overwrite.kind == 0
                && (overwrite.id == guild_id
                    || member.map(|m| m.roles.contains(&overwrite.id)).unwrap_or(false));
            if matches {
                apply(&mut permissions, overwrite.allow, overwrite.deny);
            }
        }
        for overwrite in &channel.permission_overwrites {
            if overwrite.kind == 1 && overwrite.id == user_id {
                apply(&mut permissions, overwrite.allow, overwrite.deny);
            }
        }
        // Categories also apply to their children.
        if let Some(parent) = channel.parent_id {
            if let Some(category) = self.channels.get(&parent) {
                if !category.is_thread() {
                    for overwrite in &category.permission_overwrites {
                        let matches = overwrite.kind == 0
                            && (overwrite.id == guild_id
                                || member.map(|m| m.roles.contains(&overwrite.id)).unwrap_or(false));
                        if matches {
                            apply(&mut permissions, overwrite.allow, overwrite.deny);
                        }
                    }
                    for overwrite in &category.permission_overwrites {
                        if overwrite.kind == 1 && overwrite.id == user_id {
                            apply(&mut permissions, overwrite.allow, overwrite.deny);
                        }
                    }
                }
            }
        }
        permissions
    }

    /// Whether the user may post in this channel.
    pub fn can_send_messages(&self, channel_id: Snowflake, user_id: Snowflake) -> bool {
        let Some(channel) = self.channels.get(&channel_id) else { return true };
        let permissions = self.permissions_for(channel_id, user_id);
        if permissions == u64::MAX {
            return true;
        }
        let needed = if channel.is_thread() {
            PERM_SEND_MESSAGES | PERM_SEND_MESSAGES_IN_THREADS
        } else {
            PERM_SEND_MESSAGES
        };
        permissions & needed == needed
    }

    /// Merge a page of members fetched over REST into a guild.
    pub fn merge_members(&mut self, guild_id: Snowflake, members: Vec<Member>) {
        for member in &members {
            if let Some(user) = &member.user {
                self.remember_user(user);
            }
        }
        let Some(guild) = self.guilds.get_mut(&guild_id) else { return };
        for member in members {
            let Some(user_id) = member.user.as_ref().map(|user| user.id) else { continue };
            if let Some(existing) = guild
                .members
                .iter_mut()
                .find(|existing| existing.user.as_ref().map(|u| u.id) == Some(user_id))
            {
                *existing = member;
            } else {
                guild.members.push(member);
            }
        }
    }

    /// Merge one guild (from READY, GUILD_CREATE or a lazy load).
    fn merge_guild(&mut self, guild: &Guild) {
        // The sidebar reads guild.channels directly, so drop Discord's
        // internal "__hidden__" entries here as well as in insert_channel.
        let mut guild = guild.clone();
        guild.channels.retain(|channel| !is_hidden_channel(&channel.name));
        guild.threads.retain(|channel| !is_hidden_channel(&channel.name));
        let guild = &guild;
        // Channel objects nested in a guild payload omit `guild_id`; fill it
        // in so voice joins, permissions and navigation know their guild.
        for channel in &guild.channels {
            let mut channel = channel.clone();
            channel.guild_id = channel.guild_id.or(Some(guild.id));
            self.insert_channel(channel);
        }
        for thread in &guild.threads {
            let mut thread = thread.clone();
            thread.guild_id = thread.guild_id.or(Some(guild.id));
            self.insert_channel(thread);
        }
        for member in &guild.members {
            if let Some(user) = &member.user {
                self.remember_user(user);
            }
        }
        for presence in &guild.presences {
            if let Some(user) = &presence.user {
                self.remember_user(user);
                self.presences.insert((guild.id, user.id), presence.clone());
            }
        }
        if !self.guilds.contains_key(&guild.id) {
            self.guild_order.push(guild.id);
        }
        if !guild.scheduled_events.is_empty() {
            self.scheduled_events.insert(guild.id, guild.scheduled_events.clone());
        }
        self.guilds.insert(guild.id, guild.clone());
    }

    /// Replace the cached scheduled events for a guild (REST fetch).
    pub fn set_scheduled_events(&mut self, guild_id: Snowflake, events: Vec<GuildScheduledEvent>) {
        self.scheduled_events.insert(guild_id, events);
    }

    /// A guild's scheduled events sorted by start time (ISO strings
    /// sort lexicographically).
    pub fn scheduled_events_for(&self, guild_id: Snowflake) -> Vec<&GuildScheduledEvent> {
        let mut events: Vec<&GuildScheduledEvent> = self
            .scheduled_events
            .get(&guild_id)
            .map(|v| v.iter().collect())
            .unwrap_or_default();
        events.sort_by(|a, b| a.scheduled_start_time.cmp(&b.scheduled_start_time));
        events
    }

    // --------------------------------------------------------------- events

    pub fn apply(&mut self, event: &GatewayEvent) {
        match event {
            GatewayEvent::Connecting => {
                self.connection = Connection::Connecting;
            }
            GatewayEvent::Connected => {
                self.connection_note.clear();
            }
            GatewayEvent::Hello { .. } | GatewayEvent::HeartbeatAck => {}
            GatewayEvent::Ready(ready) => {
                // A fresh READY means a fresh session: drop stale state.
                self.guilds.clear();
                self.guild_order.clear();
                self.channels.clear();
                self.private_channels.clear();
                self.messages.clear();
                self.presences.clear();
                self.unread.clear();
                self.mentions.clear();
                self.last_read.clear();
                self.typing.clear();
                self.me = Some(ready.user.clone());
                self.remember_user(&ready.user);
                for channel in &ready.private_channels {
                    // `insert_channel` registers DMs in `private_channels`
                    // itself; pushing here too duplicated every DM.
                    self.insert_channel(channel.clone());
                }
                for read in &ready.read_state {
                    if let Some(last) = read.last_message_id {
                        self.last_read.insert(read.id, last);
                    }
                    if read.mention_count > 0 {
                        self.mentions.insert(read.id, read.mention_count as u32);
                    }
                }
                // Discord sends the guild list in READY for user accounts;
                // GUILD_CREATE may never follow.
                for guild in &ready.guilds {
                    self.merge_guild(guild);
                }
                self.connection = Connection::Online;
                self.connection_note.clear();
                self.gateway_ready = true;
                self.gateway_session_id = ready.session_id.clone();
            }
            GatewayEvent::Resumed => {
                self.connection = Connection::Online;
                self.connection_note.clear();
            }
            GatewayEvent::GuildCreate(guild) => {
                self.merge_guild(guild);
            }
            GatewayEvent::GuildUpdate(guild) => {
                if let Some(existing) = self.guilds.get_mut(&guild.id) {
                    if !guild.name.is_empty() {
                        existing.name = guild.name.clone();
                    }
                    if guild.icon.is_some() {
                        existing.icon = guild.icon.clone();
                    }
                    if !guild.emojis.is_empty() {
                        existing.emojis = guild.emojis.clone();
                    }
                    if !guild.stickers.is_empty() {
                        existing.stickers = guild.stickers.clone();
                    }
                    if !guild.soundboard_sounds.is_empty() {
                        existing.soundboard_sounds = guild.soundboard_sounds.clone();
                    }
                    if !guild.scheduled_events.is_empty() {
                        existing.scheduled_events = guild.scheduled_events.clone();
                        self.scheduled_events.insert(guild.id, guild.scheduled_events.clone());
                    }
                    existing.unavailable = guild.unavailable;
                } else {
                    self.guild_order.push(guild.id);
                    self.guilds.insert(guild.id, (**guild).clone());
                }
            }
            GatewayEvent::GuildDelete { id, unavailable } => {
                if *unavailable {
                    if let Some(guild) = self.guilds.get_mut(id) {
                        guild.unavailable = true;
                    }
                } else if let Some(guild) = self.guilds.remove(id) {
                    self.guild_order.retain(|g| g != id);
                    for channel in &guild.channels {
                        self.channels.remove(&channel.id);
                        self.messages.remove(&channel.id);
                    }
                }
            }
            GatewayEvent::ChannelCreate(channel) => {
                self.insert_channel((**channel).clone());
            }
            GatewayEvent::ChannelUpdate(channel) => {
                self.insert_channel((**channel).clone());
            }
            GatewayEvent::ChannelDelete(channel) => {
                self.channels.remove(&channel.id);
                self.messages.remove(&channel.id);
                if let Some(guild_id) = channel.guild_id {
                    if let Some(guild) = self.guilds.get_mut(&guild_id) {
                        guild.channels.retain(|c| c.id != channel.id);
                    }
                }
                self.private_channels.retain(|id| *id != channel.id);
            }
            GatewayEvent::MessageCreate(message) => {
                self.remember_user(&message.author);
                for mention in &message.mentions {
                    self.remember_user(mention);
                }
                let is_me = self.me.as_ref().map(|me| me.id == message.author.id).unwrap_or(false);
                let channel_id = message.channel_id;
                let mentioned = message.mentions.iter().any(|u| self.me.as_ref().map(|me| me.id == u.id).unwrap_or(false));
                self.push_message((**message).clone());
                if let Some(channel) = self.channels.get_mut(&channel_id) {
                    channel.last_message_id = Some(message.id);
                }
                if !is_me {
                    *self.unread.entry(channel_id).or_insert(0) += 1;
                    if mentioned {
                        *self.mentions.entry(channel_id).or_insert(0) += 1;
                    }
                }
            }
            GatewayEvent::MessageUpdate(update) => {
                if let Some(queue) = self.messages.get_mut(&update.channel_id) {
                    if let Some(message) = queue.iter_mut().find(|m| m.id == update.id) {
                        if let Some(content) = &update.content {
                            message.content = content.clone();
                        }
                        if let Some(embeds) = &update.embeds {
                            message.embeds = embeds.clone();
                        }
                        if let Some(poll) = &update.poll {
                            message.poll = Some(poll.clone());
                        }
                        if update.edited_timestamp.is_some() {
                            message.edited_timestamp = update.edited_timestamp.clone();
                        }
                    }
                }
            }
            GatewayEvent::MessageDelete { id, channel_id } => {
                self.remove_message(*channel_id, *id);
            }
            GatewayEvent::MessageDeleteBulk { ids, channel_id } => {
                for id in ids {
                    self.remove_message(*channel_id, *id);
                }
            }
            GatewayEvent::AutoModRuleCreate(rule) | GatewayEvent::AutoModRuleUpdate(rule) => {
                if let Some(guild_id) = rule.guild_id {
                    let list = self.automod_rules.entry(guild_id).or_default();
                    match list.iter().position(|r| r.id == rule.id) {
                        Some(index) => list[index] = (**rule).clone(),
                        None => list.push((**rule).clone()),
                    }
                }
            }
            GatewayEvent::AutoModRuleDelete { guild_id, rule_id } => {
                if let Some(list) = self.automod_rules.get_mut(guild_id) {
                    list.retain(|r| r.id != *rule_id);
                }
            }
            GatewayEvent::GuildEmojisUpdate { guild_id, emojis } => {
                if let Some(guild) = self.guilds.get_mut(guild_id) {
                    guild.emojis = emojis.clone();
                }
            }
            GatewayEvent::GuildStickersUpdate { guild_id, stickers } => {
                if let Some(guild) = self.guilds.get_mut(guild_id) {
                    guild.stickers = stickers.clone();
                }
            }
            GatewayEvent::GuildScheduledEventCreate(event) => {
                let guild_id = event.guild_id.unwrap_or(0);
                if guild_id != 0 {
                    let list = self.scheduled_events.entry(guild_id).or_default();
                    if let Some(existing) = list.iter_mut().find(|e| e.id == event.id) {
                        *existing = (**event).clone();
                    } else {
                        list.push((**event).clone());
                    }
                }
            }
            GatewayEvent::GuildScheduledEventUpdate(event) => {
                let guild_id = event.guild_id.unwrap_or(0);
                if guild_id != 0 {
                    let list = self.scheduled_events.entry(guild_id).or_default();
                    if let Some(existing) = list.iter_mut().find(|e| e.id == event.id) {
                        *existing = (**event).clone();
                    } else {
                        list.push((**event).clone());
                    }
                }
            }
            GatewayEvent::GuildScheduledEventDelete { guild_id, id } => {
                if let Some(list) = self.scheduled_events.get_mut(guild_id) {
                    list.retain(|e| e.id != *id);
                }
            }
            GatewayEvent::GuildScheduledEventUserAdd { guild_id, event_id, user_id } => {
                if self.me.as_ref().map(|me| me.id) == Some(*user_id) {
                    self.subscribed_events.insert(*event_id);
                }
                if let Some(event) = self
                    .scheduled_events
                    .get_mut(guild_id)
                    .and_then(|list| list.iter_mut().find(|e| e.id == *event_id))
                {
                    event.user_count = Some(event.user_count.unwrap_or(0) + 1);
                }
            }
            GatewayEvent::GuildScheduledEventUserRemove { guild_id, event_id, user_id } => {
                if self.me.as_ref().map(|me| me.id) == Some(*user_id) {
                    self.subscribed_events.remove(event_id);
                }
                if let Some(event) = self
                    .scheduled_events
                    .get_mut(guild_id)
                    .and_then(|list| list.iter_mut().find(|e| e.id == *event_id))
                {
                    event.user_count = Some(event.user_count.unwrap_or(0).saturating_sub(1));
                }
            }
            GatewayEvent::UserUpdate(user) => {
                // USER_UPDATE payloads are partial: only fields that
                // are present (non-default here) overwrite.
                fn merge(target: &mut User, user: &User) {
                    if !user.username.is_empty() {
                        target.username = user.username.clone();
                    }
                    if user.global_name.is_some() {
                        target.global_name = user.global_name.clone();
                    }
                    if user.avatar.is_some() {
                        target.avatar = user.avatar.clone();
                    }
                    if user.discriminator.is_some() {
                        target.discriminator = user.discriminator.clone();
                    }
                    if user.bot {
                        target.bot = true;
                    }
                }
                if let Some(me) = &mut self.me {
                    if me.id == user.id {
                        merge(me, user);
                    }
                }
                if let Some(existing) = self.users.get_mut(&user.id) {
                    merge(existing, user);
                }
            }
            GatewayEvent::MessageAck { id, channel_id } => {
                self.mark_read(*channel_id, Some(*id));
            }
            // Pins are fetched on demand and invites live in the
            // settings UI; both refresh from their app-level handlers.
            GatewayEvent::ChannelPinsUpdate { .. }
            | GatewayEvent::InviteCreate(_)
            | GatewayEvent::InviteDelete { .. } => {}
            GatewayEvent::ReactionAdd { channel_id, message_id, user_id, emoji } => {
                let by_me = self.me.as_ref().map(|m| m.id == *user_id).unwrap_or(false);
                self.update_reaction(*channel_id, *message_id, emoji, 1, by_me);
            }
            GatewayEvent::ReactionRemove { channel_id, message_id, user_id, emoji } => {
                let by_me = self.me.as_ref().map(|m| m.id == *user_id).unwrap_or(false);
                self.update_reaction(*channel_id, *message_id, emoji, -1, by_me);
            }
            GatewayEvent::ReactionRemoveAll { channel_id, message_id } => {
                if let Some(queue) = self.messages.get_mut(channel_id) {
                    if let Some(message) = queue.iter_mut().find(|m| m.id == *message_id) {
                        message.reactions.clear();
                    }
                }
            }
            GatewayEvent::ReactionRemoveEmoji { channel_id, message_id, emoji } => {
                if let Some(queue) = self.messages.get_mut(channel_id) {
                    if let Some(message) = queue.iter_mut().find(|m| m.id == *message_id) {
                        let key = emoji.key();
                        message.reactions.retain(|r| r.emoji.key() != key);
                    }
                }
            }
            GatewayEvent::TypingStart { channel_id, user_id } => {
                self.add_typing(*channel_id, *user_id);
            }
            GatewayEvent::PresenceUpdate { guild_id, presence } => {
                if let Some(user) = &presence.user {
                    self.remember_user(user);
                    // Guild-less updates (DM partners, friends outside
                    // shared servers) are keyed under guild 0; lookups
                    // by user scan all keys.
                    let key_guild = guild_id.unwrap_or(0);
                    self.presences.insert((key_guild, user.id), presence.clone());
                }
            }
            GatewayEvent::SoundboardSoundsUpdate { guild_id, sounds } => {
                if let Some(guild) = self.guilds.get_mut(guild_id) {
                    guild.soundboard_sounds = sounds.clone();
                }
            }
            GatewayEvent::GuildRoleCreate { guild_id, role } | GatewayEvent::GuildRoleUpdate { guild_id, role } => {
                if let Some(guild) = self.guilds.get_mut(guild_id) {
                    if let Some(existing) = guild.roles.iter_mut().find(|r| r.id == role.id) {
                        *existing = role.clone();
                    } else {
                        guild.roles.push(role.clone());
                    }
                }
            }
            GatewayEvent::GuildRoleDelete { guild_id, role_id } => {
                if let Some(guild) = self.guilds.get_mut(guild_id) {
                    guild.roles.retain(|r| r.id != *role_id);
                }
            }
            GatewayEvent::GuildMemberAdd { guild_id, member } => {
                if let Some(user) = &member.user {
                    self.remember_user(user);
                    if let Some(guild) = self.guilds.get_mut(guild_id) {
                        guild.members.retain(|m| m.user.as_ref().map(|u| u.id) != Some(user.id));
                        guild.members.push(member.clone());
                    }
                }
            }
            GatewayEvent::GuildMemberUpdate { guild_id, member } => {
                if let Some(user) = &member.user {
                    self.remember_user(user);
                    if let Some(guild) = self.guilds.get_mut(guild_id) {
                        if let Some(existing) = guild
                            .members
                            .iter_mut()
                            .find(|m| m.user.as_ref().map(|u| u.id) == Some(user.id))
                        {
                            *existing = member.clone();
                        } else {
                            guild.members.push(member.clone());
                        }
                    }
                }
            }
            GatewayEvent::GuildMemberRemove { guild_id, user } => {
                if let Some(guild) = self.guilds.get_mut(guild_id) {
                    guild.members.retain(|m| m.user.as_ref().map(|u| u.id) != Some(user.id));
                    self.presences.remove(&(*guild_id, user.id));
                }
            }
            // Voice state is tracked by the UI, not the message state.
            GatewayEvent::VoiceServerUpdate { .. }
            | GatewayEvent::RelationshipAdd(_)
            | GatewayEvent::RelationshipRemove { .. }
            | GatewayEvent::CallCreate(_)
            | GatewayEvent::CallUpdate(_)
            | GatewayEvent::CallDelete { .. }
            | GatewayEvent::StreamCreate(_)
            | GatewayEvent::StreamUpdate(_)
            | GatewayEvent::StreamServerUpdate { .. }
            | GatewayEvent::AutocompleteResult { .. }
            | GatewayEvent::ModalOpen(_)
            | GatewayEvent::StreamDelete { .. } => {}
            GatewayEvent::VoiceState(voice) => {
                if let Some(guild_id) = voice.guild_id {
                    if let Some(guild) = self.guilds.get_mut(&guild_id) {
                        guild.voice_states.retain(|state| state.user_id != voice.user_id);
                        if voice.channel_id.is_some() {
                            guild.voice_states.push((**voice).clone());
                        }
                    }
                }
            }
            GatewayEvent::ReadySupplemental { guilds } => {
                for guild in guilds {
                    for presence in &guild.presences {
                        if let Some(user) = &presence.user {
                            self.remember_user(user);
                            self.presences.insert((guild.id, user.id), presence.clone());
                        }
                    }
                }
            }
            GatewayEvent::InvalidSession { resumable } => {
                self.connection = Connection::Reconnecting;
                self.connection_note = if *resumable {
                    "session invalid, resuming…".into()
                } else {
                    "session expired, logging in again…".into()
                };
            }
            GatewayEvent::Closed { code, reason } => {
                self.connection = Connection::Reconnecting;
                self.connection_note = match code {
                    Some(code) => format!("{reason} ({code})"),
                    None => reason.clone(),
                };
            }
            GatewayEvent::Fatal { code, reason } => {
                self.connection = Connection::Fatal;
                self.connection_note = match code {
                    Some(code) => format!("{reason} ({code})"),
                    None => reason.clone(),
                };
            }
            GatewayEvent::Reconnecting { attempt, delay_ms, reason } => {
                self.connection = Connection::Reconnecting;
                self.connection_note = format!("{reason} - retry {attempt} in {}s", delay_ms / 1000);
            }
        }
    }

    fn update_reaction(
        &mut self,
        channel_id: Snowflake,
        message_id: Snowflake,
        emoji: &ReactionEmoji,
        delta: i32,
        by_me: bool,
    ) {
        let Some(queue) = self.messages.get_mut(&channel_id) else { return };
        let Some(message) = queue.iter_mut().find(|m| m.id == message_id) else { return };
        let key = emoji.key();
        let existing = message.reactions.iter().position(|r| r.emoji.key() == key);
        match (delta > 0, existing) {
            (true, Some(index)) => {
                let reaction = &mut message.reactions[index];
                reaction.count += 1;
                if by_me {
                    reaction.me = true;
                }
            }
            (true, None) => message.reactions.push(Reaction {
                count: 1,
                me: by_me,
                emoji: emoji.clone(),
            }),
            (false, Some(index)) => {
                let reaction = &mut message.reactions[index];
                reaction.count = reaction.count.saturating_sub(1);
                if by_me {
                    reaction.me = false;
                }
                if reaction.count == 0 {
                    message.reactions.remove(index);
                }
            }
            (false, None) => {}
        }
    }

    pub fn insert_channel(&mut self, channel: Channel) {
        // Discord's internal "__hidden__" channels are not user-facing.
        if is_hidden_channel(&channel.name) {
            return;
        }
        let guild_id = channel.guild_id;
        let channel_id = channel.id;
        let kind = channel.kind;
        for recipient in &channel.recipients {
            self.remember_user(recipient);
        }
        self.channels.insert(channel_id, channel.clone());
        if let Some(guild_id) = guild_id {
            if let Some(guild) = self.guilds.get_mut(&guild_id) {
                if channel.is_thread() {
                    // Threads live in the global channel map and are nested
                    // under their parent in the sidebar.
                } else if let Some(existing) = guild.channels.iter_mut().find(|c| c.id == channel_id) {
                    *existing = channel;
                } else {
                    guild.channels.push(channel);
                }
            }
        } else if kind == CHANNEL_DM || kind == CHANNEL_GROUP_DM {
            if !self.private_channels.contains(&channel_id) {
                self.private_channels.push(channel_id);
            }
        }
    }
}

/// Discord's internal channels are named "__hidden__", "___hidden___" and
/// similar underscore-wrapped variants.
fn is_hidden_channel(name: &Option<String>) -> bool {
    name.as_deref()
        .map(|name| {
            name.trim()
                .trim_matches('_')
                .to_ascii_lowercase()
                .starts_with("hidden")
        })
        .unwrap_or(false)
}

fn status_rank(status: &str) -> u8 {
    match status {
        "online" => 0,
        "idle" => 1,
        "dnd" => 2,
        _ => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ready() -> Ready {
        serde_json::from_value(json!({
            "user": {"id": "1", "username": "me"},
            "session_id": "s",
            "private_channels": [],
            "read_state": []
        }))
        .unwrap()
    }

    #[test]
    fn bulk_delete_emoji_update_and_partial_user_update_apply() {
        let mut state = ClientState::new(100);
        state.apply(&GatewayEvent::Ready(Box::new(ready())));
        let guild: Guild = serde_json::from_value(json!({
            "id": "10",
            "name": "G",
            "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10"}],
            "emojis": [{"id": "30", "name": "old"}]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        for id in [20u64, 21, 22] {
            let message: Message = serde_json::from_value(json!({
                "id": id.to_string(), "channel_id": "11", "content": "x",
                "author": {"id": "1", "username": "me"},
                "timestamp": "2026-01-01T00:00:00+00:00"
            }))
            .unwrap();
            state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
        }
        assert_eq!(state.messages(11).count(), 3);

        state.apply(&GatewayEvent::MessageDeleteBulk { ids: vec![20, 22], channel_id: 11 });
        let remaining: Vec<u64> = state.messages(11).map(|m| m.id).collect();
        assert_eq!(remaining, vec![21], "bulk delete removes exactly the listed ids");

        state.apply(&GatewayEvent::GuildEmojisUpdate {
            guild_id: 10,
            emojis: vec![GuildEmoji { id: 31, name: "new".into(), animated: false, available: None }],
        });
        let guild = state.guilds.get(&10).unwrap();
        assert_eq!(guild.emojis.len(), 1);
        assert_eq!(guild.emojis[0].name, "new");

        // A partial USER_UPDATE (username only) must not wipe the
        // avatar that the payload omitted.
        state.me.as_mut().unwrap().avatar = Some("ava123".into());
        let partial: User = serde_json::from_value(json!({"id": "1", "username": "renamed"})).unwrap();
        state.apply(&GatewayEvent::UserUpdate(Box::new(partial)));
        let me = state.me.as_ref().unwrap();
        assert_eq!(me.username, "renamed");
        assert_eq!(me.avatar.as_deref(), Some("ava123"), "omitted avatar survives a partial update");
    }

    #[test]
    fn scheduled_events_lifecycle_and_sorting() {
        let mut state = ClientState::new(100);
        let guild: Guild = serde_json::from_value(json!({
            "id": "10",
            "name": "G",
            "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10"}]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));

        let later: GuildScheduledEvent = serde_json::from_value(json!({
            "id": "51", "guild_id": "10", "channel_id": "11", "name": "Later",
            "scheduled_start_time": "2026-12-21T18:00:00+00:00", "status": 1, "entity_type": 2, "user_count": 3
        }))
        .unwrap();
        let sooner: GuildScheduledEvent = serde_json::from_value(json!({
            "id": "50", "guild_id": "10", "channel_id": "11", "name": "Sooner",
            "scheduled_start_time": "2026-12-20T18:00:00+00:00", "status": 1, "entity_type": 2
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildScheduledEventCreate(Box::new(later)));
        state.apply(&GatewayEvent::GuildScheduledEventCreate(Box::new(sooner.clone())));
        let ordered: Vec<u64> = state.scheduled_events_for(10).iter().map(|e| e.id).collect();
        assert_eq!(ordered, vec![50, 51], "sorted by start time");

        state.apply(&GatewayEvent::GuildScheduledEventUserAdd { guild_id: 10, event_id: 51, user_id: 7 });
        assert_eq!(state.scheduled_events_for(10)[1].user_count, Some(4));
        state.apply(&GatewayEvent::GuildScheduledEventUserRemove { guild_id: 10, event_id: 51, user_id: 7 });
        assert_eq!(state.scheduled_events_for(10)[1].user_count, Some(3));

        // Update replaces in place; delete removes.
        let mut renamed = sooner.clone();
        renamed.name = "Sooner (rescheduled)".into();
        state.apply(&GatewayEvent::GuildScheduledEventUpdate(Box::new(renamed)));
        assert_eq!(state.scheduled_events_for(10).len(), 2);
        assert_eq!(state.scheduled_events_for(10)[0].name, "Sooner (rescheduled)");
        state.apply(&GatewayEvent::GuildScheduledEventDelete { guild_id: 10, id: 50 });
        assert_eq!(state.scheduled_events_for(10).len(), 1);

        // Our own RSVP echoes track subscription state.
        state.me = Some(serde_json::from_value(json!({"id": "1", "username": "me"})).unwrap());
        state.apply(&GatewayEvent::GuildScheduledEventUserAdd { guild_id: 10, event_id: 51, user_id: 1 });
        assert!(state.subscribed_events.contains(&51));
        state.apply(&GatewayEvent::GuildScheduledEventUserRemove { guild_id: 10, event_id: 51, user_id: 1 });
        assert!(!state.subscribed_events.contains(&51));

        // Events arriving inside a guild payload seed the list.
        let guild2: Guild = serde_json::from_value(json!({
            "id": "20", "name": "H",
            "channels": [],
            "scheduled_events": [{"id": "60", "guild_id": "20", "name": "Seeded", "scheduled_start_time": "2026-12-25T00:00:00+00:00", "status": 1, "entity_type": 3}]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild2)));
        assert_eq!(state.scheduled_events_for(20).len(), 1);
    }

    #[test]
    fn ready_sets_me_and_connection() {
        let mut state = ClientState::new(100);
        state.apply(&GatewayEvent::Ready(Box::new(ready())));
        assert_eq!(state.me.as_ref().unwrap().id, 1);
        assert_eq!(state.connection, Connection::Online);
    }

    #[test]
    fn ready_loads_guilds_and_their_channels() {
        let mut state = ClientState::new(100);
        let ready: Ready = serde_json::from_value(json!({
            "user": {"id": "1", "username": "me"},
            "session_id": "s",
            "private_channels": [],
            "read_state": [],
            "guilds": [{
                "id": "10",
                "name": "Test Guild",
                "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10"}]
            }]
        }))
        .unwrap();
        state.apply(&GatewayEvent::Ready(Box::new(ready)));
        assert_eq!(state.guild_order, vec![10]);
        assert_eq!(state.guilds.get(&10).unwrap().name, "Test Guild");
        assert!(state.channel(11).is_some());
    }

    #[test]
    fn last_read_tracks_ready_and_acks() {
        let mut state = ClientState::new(100);
        let ready: Ready = serde_json::from_value(json!({
            "user": {"id": "1", "username": "me"},
            "session_id": "s",
            "private_channels": [],
            "read_state": [{"id": "11", "last_message_id": "20", "mention_count": 0}]
        }))
        .unwrap();
        state.apply(&GatewayEvent::Ready(Box::new(ready)));
        assert_eq!(state.last_read(11), Some(20));
        assert_eq!(state.last_read(99), None);
        state.mark_read(11, Some(15));
        assert_eq!(state.last_read(11), Some(20), "older acks never move it backwards");
        state.mark_read(11, Some(25));
        assert_eq!(state.last_read(11), Some(25));
    }

    #[test]
    fn stage_channels_are_voice_like_and_listed() {
        let mut state = ClientState::new(100);
        let guild: Guild = serde_json::from_value(json!({
            "id": "10",
            "name": "G",
            "channels": [
                {"id": "20", "type": 4, "name": "cat", "guild_id": "10", "position": 0},
                {"id": "21", "type": 0, "name": "text", "guild_id": "10", "parent_id": "20", "position": 0},
                {"id": "22", "type": 13, "name": "stage", "guild_id": "10", "parent_id": "20", "position": 1},
                {"id": "23", "type": 15, "name": "forum", "guild_id": "10", "parent_id": "20", "position": 2}
            ]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        assert!(state.channel(22).unwrap().is_voice_like());
        assert!(!state.channel(21).unwrap().is_voice_like());
        assert!(!state.channel(23).unwrap().is_voice_like());
        let listed: Vec<u64> = state
            .guild_sidebar(10)
            .iter()
            .filter_map(|row| match row {
                SidebarRow::Channel { id } => Some(*id),
                SidebarRow::Category { .. } => None,
            })
            .collect();
        assert_eq!(listed, vec![21, 22, 23], "stage and forum channels list like text channels");
    }

    #[test]
    fn forum_posts_sorted_and_unarchived() {
        let mut state = ClientState::new(100);
        let guild: Guild = serde_json::from_value(json!({
            "id": "10",
            "name": "G",
            "channels": [
                {"id": "20", "type": 15, "name": "help", "guild_id": "10"},
                {"id": "21", "type": 11, "name": "older post", "guild_id": "10", "parent_id": "20", "last_message_id": "100", "thread_metadata": {"archived": false, "locked": false, "auto_archive_duration": 60}},
                {"id": "22", "type": 11, "name": "newer post", "guild_id": "10", "parent_id": "20", "last_message_id": "300", "thread_metadata": {"archived": false, "locked": true, "auto_archive_duration": 60}},
                {"id": "23", "type": 11, "name": "archived post", "guild_id": "10", "parent_id": "20", "last_message_id": "400", "thread_metadata": {"archived": true, "locked": false, "auto_archive_duration": 60}},
                {"id": "24", "type": 11, "name": "other forum post", "guild_id": "10", "parent_id": "99", "last_message_id": "500"}
            ]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        let posts: Vec<u64> = state.forum_posts(20).iter().map(|c| c.id).collect();
        assert_eq!(posts, vec![22, 21]);
    }

    #[test]
    fn remove_dm_forgets_the_conversation() {
        let mut state = ClientState::new(100);
        let dm: Channel = serde_json::from_value(json!({
            "id": "30", "type": 1, "recipients": [{"id": "2", "username": "bob"}]
        }))
        .unwrap();
        state.insert_channel(dm);
        let message: Message = serde_json::from_value(json!({
            "id": "40", "channel_id": "30", "content": "ping",
            "author": {"id": "2", "username": "bob"},
            "timestamp": "2026-12-08T15:52:20.123000+00:00"
        }))
        .unwrap();
        state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
        assert_eq!(state.unread(30), 1);
        state.remove_dm(30);
        assert!(state.channel(30).is_none());
        assert!(state.dm_channels().is_empty());
        assert_eq!(state.unread(30), 0);
        assert_eq!(state.last_read(30), None);
    }

    #[test]
    fn role_events_update_guild_roles() {
        let mut state = ClientState::new(100);
        let guild: Guild = serde_json::from_value(json!({
            "id": "10", "name": "G", "channels": [],
            "roles": [{"id": "10", "name": "@everyone", "position": 0, "permissions": "1048576"}]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        let role: crate::discord::model::Role = serde_json::from_value(json!({
            "id": "13", "name": "mods", "color": 3447003, "position": 3, "permissions": "8"
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildRoleCreate { guild_id: 10, role: role.clone() });
        assert_eq!(state.guilds.get(&10).unwrap().roles.len(), 2);
        let mut updated = role.clone();
        updated.name = "moderators".into();
        state.apply(&GatewayEvent::GuildRoleUpdate { guild_id: 10, role: updated });
        let roles = &state.guilds.get(&10).unwrap().roles;
        assert_eq!(roles.len(), 2);
        assert_eq!(roles.iter().find(|r| r.id == 13).unwrap().name, "moderators");
        state.apply(&GatewayEvent::GuildRoleDelete { guild_id: 10, role_id: 13 });
        assert_eq!(state.guilds.get(&10).unwrap().roles.len(), 1);
    }

    #[test]
    fn custom_status_of_reads_type4_activity() {
        let mut state = ClientState::new(100);
        let presence: Presence = serde_json::from_value(json!({
            "user": {"id": "5", "username": "alice"},
            "status": "online",
            "activities": [
                {"name": "Custom Status", "type": 4, "state": "shipping wcord"},
                {"name": "Rocket League", "type": 0}
            ]
        }))
        .unwrap();
        state.apply(&GatewayEvent::PresenceUpdate { guild_id: None, presence });
        assert_eq!(state.custom_status_of(5).as_deref(), Some("shipping wcord"));
        assert_eq!(state.custom_status_of(99), None);
    }

    #[test]
    fn member_rows_flag_timed_out_members() {
        let mut state = ClientState::new(100);
        let guild: Guild = serde_json::from_value(json!({
            "id": "10",
            "name": "G",
            "channels": [],
            "members": [
                {"user": {"id": "2", "username": "bob"}, "communication_disabled_until": "2999-01-01T00:00:00.000000+00:00"},
                {"user": {"id": "3", "username": "carol"}}
            ]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        let rows = state.member_rows(10);
        assert!(rows.iter().find(|r| r.user_id == 2).unwrap().timed_out);
        assert!(!rows.iter().find(|r| r.user_id == 3).unwrap().timed_out);
    }

    #[test]
    fn activity_of_reads_presences() {
        let mut state = ClientState::new(100);
        let presence: Presence = serde_json::from_value(json!({
            "user": {"id": "5", "username": "alice"},
            "status": "online",
            "activities": [
                {"name": "Custom!", "type": 4, "state": "vibing"},
                {"name": "Rocket League", "type": 0, "details": "Ranked Duel 2v2", "state": "In match", "timestamps": {"start": 1700000000000u64}}
            ]
        }))
        .unwrap();
        state.apply(&GatewayEvent::PresenceUpdate { guild_id: None, presence });
        assert_eq!(state.activity_of(5).as_deref(), Some("Custom!"));
        assert_eq!(state.custom_status_of(5).as_deref(), Some("vibing"));
        let rich = state.rich_activity_of(5).expect("rich activity skips custom status");
        assert_eq!(rich.name, "Rocket League");
        assert_eq!(rich.details.as_deref(), Some("Ranked Duel 2v2"));
        assert_eq!(rich.timestamps.as_ref().and_then(|t| t.start), Some(1700000000000));
        assert_eq!(state.activity_of(99), None);
        assert_eq!(state.status_of(5), "online");
    }

    #[test]
    fn member_identity_prefers_nick_and_highest_colored_role() {
        let mut state = ClientState::new(100);
        let guild: Guild = serde_json::from_value(json!({
            "id": "10",
            "name": "G",
            "channels": [
                {"id": "11", "type": 0, "name": "general", "guild_id": "10"},
                {"id": "12", "type": 11, "name": "thread", "parent_id": "11"}
            ],
            "members": [
                {"user": {"id": "5", "username": "alice"}, "nick": "Ally", "roles": ["13", "14", "15"]},
                {"user": {"id": "6", "username": "bob"}, "roles": []}
            ],
            "roles": [
                {"id": "10", "name": "@everyone", "color": 0, "position": 0},
                {"id": "13", "name": "red", "color": 0xFF0000, "position": 3},
                {"id": "14", "name": "cyan", "color": 0x00E5FF, "position": 9},
                {"id": "15", "name": "plain", "color": 0, "position": 20}
            ]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        // Nickname wins over username; the highest *colored* role wins
        // (the colorless higher role must not shadow it).
        assert_eq!(state.member_identity(10, 5), Some(("Ally".into(), 0x00E5FF)));
        assert_eq!(state.member_identity(10, 6), Some(("bob".into(), 0)));
        assert_eq!(state.member_identity(10, 99), None);
        assert_eq!(state.role_color_for(10, 5), 0x00E5FF);
        // Threads resolve to their parent's guild.
        assert_eq!(state.guild_id_for_channel(12), Some(10));
        assert_eq!(state.guild_id_for_channel(11), Some(10));
        assert_eq!(state.guild_id_for_channel(999), None);
    }

    #[test]
    fn voice_states_track_joins_and_leaves() {
        let mut state = ClientState::new(100);
        let guild: Guild = serde_json::from_value(json!({
            "id": "10", "name": "G", "channels": [{"id": "12", "type": 2, "name": "Voice"}]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        let voice: VoiceState = serde_json::from_value(json!({
            "guild_id": "10", "channel_id": "12", "user_id": "5", "session_id": "s"
        }))
        .unwrap();
        state.apply(&GatewayEvent::VoiceState(Box::new(voice.clone())));
        assert_eq!(state.guilds.get(&10).unwrap().voice_states.len(), 1);
        // Rejoining the same channel does not duplicate, leaving removes.
        state.apply(&GatewayEvent::VoiceState(Box::new(voice)));
        assert_eq!(state.guilds.get(&10).unwrap().voice_states.len(), 1);
        let left: VoiceState = serde_json::from_value(json!({
            "guild_id": "10", "channel_id": null, "user_id": "5", "session_id": "s"
        }))
        .unwrap();
        state.apply(&GatewayEvent::VoiceState(Box::new(left)));
        assert!(state.guilds.get(&10).unwrap().voice_states.is_empty());
    }

    #[test]
    fn guild_channels_get_their_guild_id() {
        // Discord omits guild_id on channels nested in a guild payload; it
        // must be filled in or voice joins are sent with a null guild.
        let mut state = ClientState::new(100);
        let guild: Guild = serde_json::from_value(json!({
            "id": "10",
            "name": "Test Guild",
            "channels": [{"id": "12", "type": 2, "name": "Voice"}],
            "threads": [{"id": "13", "type": 11, "name": "thread", "parent_id": "12"}]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        assert_eq!(state.channel(12).unwrap().guild_id, Some(10));
        assert_eq!(state.channel(13).unwrap().guild_id, Some(10));
    }

    #[test]
    fn ready_does_not_duplicate_private_channels() {
        let mut state = ClientState::new(100);
        let ready: Ready = serde_json::from_value(json!({
            "user": {"id": "1", "username": "me"},
            "session_id": "s",
            "private_channels": [
                {"id": "7", "type": 1, "recipients": [{"id": "2", "username": "bob"}]}
            ],
            "read_state": []
        }))
        .unwrap();
        state.apply(&GatewayEvent::Ready(Box::new(ready)));
        assert_eq!(state.dm_channels(), vec![7]);
    }

    #[test]
    fn hidden_channels_are_not_inserted() {
        let mut state = ClientState::new(100);
        let channel: Channel = serde_json::from_value(json!({
            "id": "5", "type": 0, "name": "__hidden__", "guild_id": "10"
        }))
        .unwrap();
        state.apply(&GatewayEvent::ChannelCreate(Box::new(channel)));
        assert!(state.channel(5).is_none());

        // The guild object keeps its own channel list; it must be filtered
        // too or the sidebar still shows the hidden entry.
        let guild: Guild = serde_json::from_value(json!({
            "id": "10",
            "name": "G",
            "channels": [
                {"id": "6", "type": 0, "name": "___HIDDEN___", "guild_id": "10"},
                {"id": "7", "type": 4, "name": "__hidden__", "guild_id": "10"},
                {"id": "8", "type": 0, "name": "visible", "guild_id": "10"}
            ]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        let names: Vec<_> = state.guilds[&10]
            .channels
            .iter()
            .filter_map(|channel| channel.name.clone())
            .collect();
        assert_eq!(names, vec!["visible".to_string()]);
        assert!(state.channel(6).is_none() && state.channel(7).is_none());
    }

    #[test]
    fn send_permissions_follow_roles_and_overwrites() {
        let mut state = ClientState::new(100);
        let guild: Guild = serde_json::from_value(json!({
            "id": "10",
            "name": "G",
            "owner_id": "1",
            "roles": [
                {"id": "10", "name": "@everyone", "permissions": "2048"},
                {"id": "20", "name": "muted", "permissions": "0"}
            ],
            "channels": [
                {"id": "11", "type": 0, "name": "open", "guild_id": "10"},
                {"id": "12", "type": 0, "name": "locked", "guild_id": "10",
                 "permission_overwrites": [{"id": "10", "type": 0, "allow": "0", "deny": "2048"}]},
                {"id": "13", "type": 0, "name": "admin-only", "guild_id": "10",
                 "permission_overwrites": [{"id": "10", "type": 0, "allow": "0", "deny": "2048"}]}
            ],
            "members": [
                {"user": {"id": "2", "username": "member"}, "roles": ["20"]},
                {"user": {"id": "3", "username": "admin"}, "roles": ["30"]},
                {"user": {"id": "1", "username": "owner"}}
            ]
        }))
        .unwrap();
        let mut guild = guild;
        guild.roles.push(Role { id: 30, name: "admin".into(), permissions: PERM_ADMINISTRATOR, ..Default::default() });
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));

        // @everyone grants SEND_MESSAGES; the muted role does not remove it.
        assert!(state.can_send_messages(11, 2));
        // An explicit @everyone deny wins.
        assert!(!state.can_send_messages(12, 2));
        // Administrator bypasses overwrites, and the owner bypasses everything.
        assert!(state.can_send_messages(13, 3));
        assert!(state.can_send_messages(13, 1));
    }

    #[test]
    fn messages_are_capped() {
        let mut state = ClientState::new(20);
        for id in 1..=100u64 {
            let message: Message = serde_json::from_value(json!({
                "id": id.to_string(),
                "channel_id": "7",
                "content": "x"
            }))
            .unwrap();
            state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
        }
        assert_eq!(state.messages(7).count(), 20);
        assert_eq!(state.messages(7).last().unwrap().id, 100);
    }

    #[test]
    fn pending_message_is_replaced_by_nonce() {
        let mut state = ClientState::new(100);
        let mut local: Message = serde_json::from_value(json!({
            "id": "1",
            "channel_id": "7",
            "content": "hello"
        }))
        .unwrap();
        local.pending = true;
        local.nonce = Some(json!("abc"));
        state.add_local_message(local);

        let confirmed: Message = serde_json::from_value(json!({
            "id": "2",
            "channel_id": "7",
            "content": "hello",
            "nonce": "abc"
        }))
        .unwrap();
        state.apply(&GatewayEvent::MessageCreate(Box::new(confirmed)));
        assert_eq!(state.messages(7).count(), 1);
        assert_eq!(state.messages(7).next().unwrap().id, 2);
        assert!(!state.messages(7).next().unwrap().pending);
    }

    #[test]
    fn guild_sidebar_groups_channels_under_categories() {
        let mut state = ClientState::new(100);
        let guild: Guild = serde_json::from_value(json!({
            "id": "10",
            "name": "G",
            "channels": [
                {"id": "11", "type": 4, "name": "General", "position": 1},
                {"id": "12", "type": 0, "name": "chat", "parent_id": "11", "position": 2},
                {"id": "13", "type": 0, "name": "random", "parent_id": "11", "position": 1},
                {"id": "14", "type": 2, "name": "voice", "parent_id": "11", "position": 3}
            ]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        let rows = state.guild_sidebar(10);
        let ids: Vec<String> = rows
            .iter()
            .map(|row| match row {
                SidebarRow::Category { id, .. } => format!("cat:{id}"),
                SidebarRow::Channel { id } => format!("chan:{id}"),
            })
            .collect();
        // Voice channels are listed too (they can be joined).
        assert_eq!(ids, vec!["cat:11", "chan:13", "chan:12", "chan:14"]);
    }

    #[test]
    fn threads_are_nested_under_their_parent_channel() {
        let mut state = ClientState::new(100);
        let guild: Guild = serde_json::from_value(json!({
            "id": "10",
            "name": "G",
            "channels": [
                {"id": "12", "type": 0, "name": "chat"}
            ],
            "threads": [
                {"id": "21", "type": 11, "name": "older", "guild_id": "10", "parent_id": "12", "last_message_id": "100"},
                {"id": "22", "type": 11, "name": "newest", "guild_id": "10", "parent_id": "12", "last_message_id": "200"}
            ]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        let ids: Vec<String> = state
            .guild_sidebar(10)
            .iter()
            .map(|row| match row {
                SidebarRow::Category { id, .. } => format!("cat:{id}"),
                SidebarRow::Channel { id } => format!("chan:{id}"),
            })
            .collect();
        assert_eq!(ids, vec!["chan:12", "chan:22", "chan:21"]);
        assert!(state.channel(22).unwrap().is_thread());
        // Threads must not leak into the parent's channel list.
        assert_eq!(state.guilds.get(&10).unwrap().channels.len(), 1);
    }

    #[test]
    fn sidebar_lists_up_to_fifty_threads_per_channel() {
        let mut state = ClientState::new(100);
        let threads: Vec<serde_json::Value> = (0..55u64)
            .map(|i| {
                json!({
                    "id": (1000 + i).to_string(), "type": 11, "name": format!("t{i}"),
                    "guild_id": "10", "parent_id": "12",
                    "last_message_id": (2000 + i).to_string()
                })
            })
            .collect();
        let guild: Guild = serde_json::from_value(json!({
            "id": "10", "name": "G",
            "channels": [{"id": "12", "type": 0, "name": "chat"}],
            "threads": threads
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        let thread_rows = state
            .guild_sidebar(10)
            .iter()
            .filter(|row| matches!(row, SidebarRow::Channel { id } if *id != 12))
            .count();
        assert_eq!(thread_rows, 50, "sidebar caps threads per channel at 50");
    }

    #[test]
    fn active_threads_for_lists_only_open_threads_newest_first() {
        let mut state = ClientState::new(100);
        let guild: Guild = serde_json::from_value(json!({
            "id": "10", "name": "G",
            "channels": [{"id": "12", "type": 0, "name": "chat"}],
            "threads": [
                {"id": "21", "type": 11, "name": "older", "guild_id": "10", "parent_id": "12", "last_message_id": "100"},
                {"id": "22", "type": 11, "name": "newest", "guild_id": "10", "parent_id": "12", "last_message_id": "300"},
                {"id": "23", "type": 11, "name": "archived", "guild_id": "10", "parent_id": "12", "last_message_id": "400",
                 "thread_metadata": {"archived": true, "locked": false, "auto_archive_duration": 60}},
                {"id": "24", "type": 11, "name": "elsewhere", "guild_id": "10", "parent_id": "99", "last_message_id": "500"}
            ]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        let ids: Vec<Snowflake> = state.active_threads_for(12).iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![22, 21], "archived and other-parent threads excluded, newest first");
        assert!(state.active_threads_for(99)[0].id == 24);
    }

    #[test]
    fn thread_create_event_updates_existing_thread() {
        let mut state = ClientState::new(100);
        let guild: Guild = serde_json::from_value(json!({
            "id": "10",
            "name": "G",
            "channels": [{"id": "12", "type": 0, "name": "chat"}]
        }))
        .unwrap();
        state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        let thread: Channel = serde_json::from_value(json!({
            "id": "31", "type": 11, "name": "fresh", "guild_id": "10", "parent_id": "12"
        }))
        .unwrap();
        state.apply(&GatewayEvent::ChannelCreate(Box::new(thread.clone())));
        state.apply(&GatewayEvent::ChannelCreate(Box::new(thread)));
        assert_eq!(state.channel_name(31), "fresh");
        assert_eq!(state.guild_sidebar(10).len(), 2);
        assert_eq!(state.guilds.get(&10).unwrap().channels.len(), 1);
    }

    #[test]
    fn typing_expires() {
        let mut state = ClientState::new(100);
        state.add_typing(5, 6);
        assert_eq!(state.typing_names(5).len(), 1);
        state.prune_typing(Instant::now() + TYPING_TIMEOUT + Duration::from_secs(1));
        assert!(state.typing_names(5).is_empty());
    }

    #[test]
    fn reactions_are_added_and_removed() {
        let mut state = ClientState::new(100);
        state.me = Some(User { id: 1, username: "me".into(), ..User::default() });
        let message: Message = serde_json::from_value(json!({
            "id": "10",
            "channel_id": "7",
            "content": "x",
            "reactions": [{"count": 2, "me": false, "emoji": {"name": "thumbsup"}}]
        }))
        .unwrap();
        state.apply(&GatewayEvent::MessageCreate(Box::new(message)));

        let emoji = ReactionEmoji { id: None, name: Some("thumbsup".into()) };
        state.apply(&GatewayEvent::ReactionAdd {
            channel_id: 7,
            message_id: 10,
            user_id: 1,
            emoji: emoji.clone(),
        });
        let reaction = &state.messages(7).next().unwrap().reactions[0];
        assert_eq!(reaction.count, 3);
        assert!(reaction.me);

        state.apply(&GatewayEvent::ReactionRemove {
            channel_id: 7,
            message_id: 10,
            user_id: 1,
            emoji,
        });
        let reaction = &state.messages(7).next().unwrap().reactions[0];
        assert_eq!(reaction.count, 2);
        assert!(!reaction.me);

        state.apply(&GatewayEvent::ReactionRemoveAll { channel_id: 7, message_id: 10 });
        assert!(state.messages(7).next().unwrap().reactions.is_empty());
    }
}
