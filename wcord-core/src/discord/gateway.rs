//! Discord gateway (v10) client.
//!
//! One background thread owns the WebSocket. It identifies/resumes, sends
//! heartbeats, handles reconnects and forwards compact events to the UI.
//! Compression is intentionally not negotiated: it saves a few KB/s of
//! bandwidth but costs CPU and memory, and wcord optimises for the latter.

use crate::discord::model::*;
use log::{debug, warn};
use serde_json::{json, Value};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message as WsMessage, WebSocket};

pub const DEFAULT_GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=10&encoding=json";

/// Intents a normal user client needs, minus the privileged ones. Without an
/// explicit intents field the gateway may not send guild events at all, which
/// left the client with DMs only. `GUILDS` is the important bit here.
pub const DEFAULT_USER_INTENTS: u64 = (1 << 0)   // GUILDS
    | (1 << 3)                                    // GUILD_EMOJIS_AND_STICKERS
    | (1 << 8)                                    // GUILD_PRESENCES (without it every status reads offline)
    | (1 << 7)                                    // GUILD_VOICE_STATES
    | (1 << 9)                                    // GUILD_MESSAGES
    | (1 << 10)                                   // GUILD_MESSAGE_REACTIONS
    | (1 << 11)                                   // GUILD_MESSAGE_TYPING
    | (1 << 12)                                   // DIRECT_MESSAGES
    | (1 << 13)                                   // DIRECT_MESSAGE_REACTIONS
    | (1 << 14);                                  // DIRECT_MESSAGE_TYPING

/// Discord closes the socket with these codes when retrying is pointless.
fn is_fatal_close(code: u16) -> bool {
    matches!(code, 4004 | 4010 | 4011 | 4012 | 4013 | 4014)
}

fn is_clear_session_close(code: u16) -> bool {
    // 4003 (not authenticated): the session is dead or was never established;
    // resuming it loops forever, so drop it and identify fresh.
    matches!(code, 4003 | 4007 | 4009)
}

fn close_reason(code: u16) -> &'static str {
    match code {
        4000 => "unknown error",
        4001 => "unknown opcode",
        4002 => "decode error",
        4003 => "not authenticated",
        4004 => "authentication failed - check your token",
        4005 => "already authenticated",
        4007 => "invalid sequence",
        4008 => "rate limited",
        4009 => "session timed out",
        4010 => "invalid shard",
        4011 => "sharding required",
        4012 => "invalid API version",
        4013 => "invalid intents",
        4014 => "disallowed intents",
        _ => "gateway closed",
    }
}

#[derive(Debug, Clone)]
pub enum GatewayCommand {
    /// Connect (or reconnect) with this token.
    Start { token: String, status: String },
    /// Change the presence of the current session.
    Presence { status: String },
    /// Change presence including a custom status text (activity type 4).
    PresenceCustom { status: String, custom_status: String },
    /// Join (or leave, with channel_id None) a voice channel.
    VoiceState { guild_id: Option<Snowflake>, channel_id: Option<Snowflake>, self_mute: bool, self_deaf: bool, request_to_speak: Option<Option<String>> },
    /// Start a Go Live stream in a voice channel (op 18).
    StreamCreate { guild_id: Option<Snowflake>, channel_id: Snowflake },
    /// Stop a Go Live stream (op 19).
    StreamDelete { stream_key: String },
    /// Watch a Go Live stream (op 20).
    StreamWatch { stream_key: String },
    /// Disconnect the current session and stay idle (a later Start
    /// reconnects). Unlike `Shutdown` this keeps the gateway thread alive.
    Stop,
    /// Terminate the gateway thread.
    Shutdown,
}

/// Everything the UI needs to know from the gateway.
#[derive(Debug, Clone)]
pub enum GatewayEvent {
    Connecting,
    Connected,
    Hello { heartbeat_interval_ms: u64 },
    Ready(Box<Ready>),
    Resumed,
    GuildCreate(Box<Guild>),
    GuildUpdate(Box<Guild>),
    GuildDelete { id: Snowflake, unavailable: bool },
    ChannelCreate(Box<Channel>),
    ChannelUpdate(Box<Channel>),
    ChannelDelete(Box<Channel>),
    MessageCreate(Box<Message>),
    MessageUpdate(Box<MessageUpdate>),
    MessageDelete { id: Snowflake, channel_id: Snowflake },
    MessageDeleteBulk { ids: Vec<Snowflake>, channel_id: Snowflake },
    GuildEmojisUpdate { guild_id: Snowflake, emojis: Vec<GuildEmoji> },
    AutoModRuleCreate(Box<AutoModRule>),
    AutoModRuleUpdate(Box<AutoModRule>),
    AutoModRuleDelete { guild_id: Snowflake, rule_id: Snowflake },
    GuildStickersUpdate { guild_id: Snowflake, stickers: Vec<Sticker> },
    UserUpdate(Box<User>),
    ChannelPinsUpdate { channel_id: Snowflake },
    InviteCreate(Box<Invite>),
    InviteDelete { channel_id: Snowflake, code: String },
    GuildScheduledEventCreate(Box<GuildScheduledEvent>),
    GuildScheduledEventUpdate(Box<GuildScheduledEvent>),
    GuildScheduledEventDelete { guild_id: Snowflake, id: Snowflake },
    GuildScheduledEventUserAdd { guild_id: Snowflake, event_id: Snowflake, user_id: Snowflake },
    GuildScheduledEventUserRemove { guild_id: Snowflake, event_id: Snowflake, user_id: Snowflake },
    MessageAck { id: Snowflake, channel_id: Snowflake },
    ReactionAdd { channel_id: Snowflake, message_id: Snowflake, user_id: Snowflake, emoji: ReactionEmoji },
    ReactionRemove { channel_id: Snowflake, message_id: Snowflake, user_id: Snowflake, emoji: ReactionEmoji },
    ReactionRemoveAll { channel_id: Snowflake, message_id: Snowflake },
    ReactionRemoveEmoji { channel_id: Snowflake, message_id: Snowflake, emoji: ReactionEmoji },
    TypingStart { channel_id: Snowflake, user_id: Snowflake },
    /// Answer to one of our type-4 autocomplete interactions, correlated
    /// by the nonce we sent with it.
    AutocompleteResult { nonce: Option<String>, choices: Vec<CommandOptionChoice> },
    /// A bot opened a modal dialog in response to our interaction.
    ModalOpen(Box<ModalOpen>),
    PresenceUpdate { guild_id: Option<Snowflake>, presence: Presence },
    SoundboardSoundsUpdate { guild_id: Snowflake, sounds: Vec<SoundboardSound> },
    GuildRoleCreate { guild_id: Snowflake, role: Role },
    GuildRoleUpdate { guild_id: Snowflake, role: Role },
    GuildRoleDelete { guild_id: Snowflake, role_id: Snowflake },
    GuildMemberAdd { guild_id: Snowflake, member: Member },
    GuildMemberRemove { guild_id: Snowflake, user: User },
    GuildMemberUpdate { guild_id: Snowflake, member: Member },
    RelationshipAdd(Box<Relationship>),
    RelationshipRemove { user_id: Snowflake },
    CallCreate(Box<Call>),
    CallUpdate(Box<Call>),
    CallDelete { channel_id: Snowflake },
    StreamCreate(Box<Stream>),
    StreamUpdate(Box<Stream>),
    StreamServerUpdate { stream_key: String, endpoint: String, token: String },
    StreamDelete { stream_key: String },
    ReadySupplemental { guilds: Vec<SupplementalGuild> },
    VoiceState(Box<VoiceState>),
    VoiceServerUpdate { guild_id: Option<Snowflake>, token: String, endpoint: Option<String> },
    InvalidSession { resumable: bool },
    Closed { code: Option<u16>, reason: String },
    Fatal { code: Option<u16>, reason: String },
    Reconnecting { attempt: u32, delay_ms: u64, reason: String },
    HeartbeatAck,
}

#[derive(Debug, Clone, Default)]
pub struct SupplementalGuild {
    pub id: Snowflake,
    pub presences: Vec<Presence>,
}

struct Session {
    token: String,
    status: String,
    seq: Option<u64>,
    session_id: Option<String>,
    resume_url: Option<String>,
}

impl Session {
    fn new(token: String, status: String) -> Self {
        Self { token, status, seq: None, session_id: None, resume_url: None }
    }

    fn can_resume(&self) -> bool {
        self.session_id.is_some()
    }

    fn reset(&mut self) {
        self.seq = None;
        self.session_id = None;
        self.resume_url = None;
    }
}

enum RunOutcome {
    /// Socket died; try to resume after a backoff.
    Disconnected { reason: String },
    /// Session is gone: identify again after a backoff.
    InvalidSession { resumable: bool },
    /// Fatal: wait for a new Start command.
    Fatal { code: Option<u16>, reason: String },
    /// UI asked us to stop: drop the session but keep the thread alive.
    Stopped,
    /// UI asked us to quit.
    Shutdown,
}

type Socket = WebSocket<MaybeTlsStream<std::net::TcpStream>>;

/// Current UTC time as an ISO-8601 string (stage speak requests).
pub fn iso8601_now() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    iso8601_from_ms(ms)
}

pub fn iso8601_from_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let rem = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}.{rem:03}Z", tod / 3600, (tod % 3600) / 60, tod % 60)
}

/// Days since 1970-01-01 → (year, month, day), proleptic Gregorian.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Runs the gateway thread until the command channel is closed.
pub fn run_gateway(
    commands: Receiver<GatewayCommand>,
    events: Sender<GatewayEvent>,
    waker: Arc<dyn Fn() + Send + Sync>,
    gateway_url: String,
    intents: Option<u64>,
) {
    let emit = |event: GatewayEvent| {
        let _ = events.send(event);
        waker();
    };
    let mut session: Option<Session> = None;
    let mut attempt: u32 = 0;
    let mut stop_requested = false;

    'outer: loop {
        if stop_requested {
            return;
        }
        // Wait until the UI asks for a connection.
        if session.is_none() {
            match commands.recv() {
                Ok(GatewayCommand::Start { token, status }) => {
                    session = Some(Session::new(token, status));
                    attempt = 0;
                }
                Ok(GatewayCommand::Presence { .. }) | Ok(GatewayCommand::PresenceCustom { .. }) => continue,
                Ok(GatewayCommand::VoiceState { .. }) => continue,
                Ok(GatewayCommand::StreamCreate { .. })
                | Ok(GatewayCommand::StreamDelete { .. })
                | Ok(GatewayCommand::StreamWatch { .. }) => continue,
                Ok(GatewayCommand::Stop) => continue,
                Ok(GatewayCommand::Shutdown) => return,
                Err(_) => return,
            }
        }

        let sess = session.as_mut().unwrap();
        let url = match (&sess.resume_url, sess.can_resume()) {
            (Some(base), true) => ws_url_for(base),
            _ => gateway_url.clone(),
        };

        emit(GatewayEvent::Connecting);
        let connect_result = connect_socket(&url);
        let mut socket = match connect_result {
            Ok(socket) => socket,
            Err(err) => {
                attempt = attempt.saturating_add(1);
                let delay_ms = backoff_ms(attempt);
                emit(GatewayEvent::Reconnecting {
                    attempt,
                    delay_ms,
                    reason: format!("connect failed: {err}"),
                });
                if !sleep_interruptible(Duration::from_millis(delay_ms), &commands, &mut session, &mut stop_requested) {
                    continue;
                }
                continue 'outer;
            }
        };
        emit(GatewayEvent::Connected);
        debug!("gateway: connected (resume: {})", session.as_ref().map(Session::can_resume).unwrap_or(false));

        let mut sess = session.take().unwrap();
        let outcome = run_socket(&mut socket, &mut sess, &commands, &emit, intents);
        let stopped = matches!(outcome, Err(RunOutcome::Stopped) | Err(RunOutcome::Fatal { .. }));
        if !stopped {
            session = Some(sess);
        }
        match outcome {
            Ok(()) => {}
            Err(outcome) => match outcome {
                RunOutcome::Stopped => {
                    session = None;
                    continue 'outer;
                }
                RunOutcome::Shutdown => return,
                RunOutcome::Fatal { code, reason } => {
                    emit(GatewayEvent::Fatal { code, reason });
                    session = None;
                    continue 'outer;
                }
                RunOutcome::InvalidSession { resumable } => {
                    let sess = session.as_mut().unwrap();
                    if !resumable {
                        sess.reset();
                    }
                    emit(GatewayEvent::InvalidSession { resumable });
                    let delay = if resumable { 1_000 } else { 3_000 };
                    if !sleep_interruptible(Duration::from_millis(delay), &commands, &mut session, &mut stop_requested) {
                        continue 'outer;
                    }
                    continue 'outer;
                }
                RunOutcome::Disconnected { reason } => {
                    if session.as_ref().map(Session::can_resume).unwrap_or(false) {
                        attempt = 0;
                    }
                    attempt = attempt.saturating_add(1);
                    let delay_ms = backoff_ms(attempt);
                    debug!("gateway: disconnected: {reason} (attempt {attempt}, {delay_ms}ms)");
                    emit(GatewayEvent::Reconnecting { attempt, delay_ms, reason });
                    if !sleep_interruptible(Duration::from_millis(delay_ms), &commands, &mut session, &mut stop_requested) {
                        continue 'outer;
                    }
                    continue 'outer;
                }
            },
        }
        // run_socket only returns Ok when the socket ended cleanly.
        attempt = attempt.saturating_add(1);
        let delay_ms = backoff_ms(attempt);
        emit(GatewayEvent::Reconnecting { attempt, delay_ms, reason: "socket closed".into() });
        let _ = sleep_interruptible(Duration::from_millis(delay_ms), &commands, &mut session, &mut stop_requested);
    }
}

fn backoff_ms(attempt: u32) -> u64 {
    // 0.5s, 1s, 2s, 4s ... capped at 30s
    (500u64 << attempt.min(6)).min(30_000)
}

/// Sleep, but react to Stop/Start while waiting. Returns whether a session
/// still exists afterwards.
fn sleep_interruptible(
    duration: Duration,
    commands: &Receiver<GatewayCommand>,
    session: &mut Option<Session>,
    stop_requested: &mut bool,
) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return session.is_some();
        }
        let left = deadline - now;
        match commands.recv_timeout(left.min(Duration::from_millis(200))) {
            Ok(GatewayCommand::Stop) => {
                // Keep the thread alive: a later Start reconnects.
                *session = None;
                return false;
            }
            Ok(GatewayCommand::Shutdown) => {
                *session = None;
                *stop_requested = true;
                return false;
            }
            Ok(GatewayCommand::Start { token, status }) => {
                *session = Some(Session::new(token, status));
                return true;
            }
            Ok(GatewayCommand::Presence { status }) => {
                if let Some(sess) = session.as_mut() {
                    sess.status = status;
                }
            }
            Ok(GatewayCommand::PresenceCustom { status, .. }) => {
                if let Some(sess) = session.as_mut() {
                    sess.status = status;
                }
            }
            Ok(GatewayCommand::VoiceState { .. }) => {}
            Ok(GatewayCommand::StreamCreate { .. })
            | Ok(GatewayCommand::StreamDelete { .. })
            | Ok(GatewayCommand::StreamWatch { .. }) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                *session = None;
                return false;
            }
        }
    }
}

fn connect_socket(url: &str) -> Result<Socket, String> {
    let (socket, _response) =
        tungstenite::connect(url).map_err(|e| format!("websocket connect: {e}"))?;
    match socket.get_ref() {
        MaybeTlsStream::Plain(tcp) => {
            let _ = tcp.set_read_timeout(Some(Duration::from_millis(250)));
        }
        MaybeTlsStream::Rustls(tls) => {
            let _ = tls.sock.set_read_timeout(Some(Duration::from_millis(250)));
        }
        _ => {}
    }
    Ok(socket)
}

fn ws_url_for(base: &str) -> String {
    if base.contains('?') {
        base.to_string()
    } else {
        format!("{}/?v=10&encoding=json", base.trim_end_matches('/'))
    }
}

fn send_json(socket: &mut Socket, value: &Value) -> Result<(), String> {
    let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
    socket.send(WsMessage::Text(text.into())).map_err(|e| e.to_string())
}

fn identify_payload(session: &Session, intents: Option<u64>) -> Value {
    let mut d = json!({
        "token": session.token,
        "properties": {
            "os": std::env::consts::OS,
            "browser": "Chrome",
            "device": ""
        },
        "compress": false,
        "presence": {
            "status": session.status,
            "since": 0,
            "activities": [],
            "afk": false
        }
    });
    if let Some(intents) = intents {
        d["intents"] = json!(intents);
    }
    json!({ "op": 2, "d": d })
}

fn resume_payload(session: &Session) -> Value {
    json!({
        "op": 6,
        "d": {
            "token": session.token,
            "session_id": session.session_id.clone().unwrap_or_default(),
            "seq": session.seq.unwrap_or(0)
        }
    })
}

fn heartbeat_payload(session: &Session) -> Value {
    match session.seq {
        Some(seq) => json!({ "op": 1, "d": seq }),
        None => json!({ "op": 1, "d": null }),
    }
}

fn presence_payload(status: &str) -> Value {
    presence_payload_custom(status, "")
}

fn presence_payload_custom(status: &str, custom_status: &str) -> Value {
    let activities = if custom_status.is_empty() {
        json!([])
    } else {
        json!([{ "id": "custom", "type": 4, "name": "Custom Status", "state": custom_status }])
    };
    json!({
        "op": 3,
        "d": { "since": 0, "activities": activities, "status": status, "afk": false }
    })
}

/// Send one queued UI command on an authenticated socket. Presence,
/// voice-state and stream commands are only valid after READY/RESUMED;
/// sending them earlier gets the socket closed with 4003.
fn send_command_payload(socket: &mut Socket, cmd: &GatewayCommand) {
    match cmd {
        GatewayCommand::Presence { status } => {
            let _ = send_json(socket, &presence_payload(status));
        }
        GatewayCommand::PresenceCustom { status, custom_status } => {
            let _ = send_json(socket, &presence_payload_custom(status, custom_status));
        }
        GatewayCommand::StreamCreate { guild_id, channel_id } => {
            let d = json!({
                "type": if guild_id.is_some() { "guild" } else { "call" },
                "guild_id": guild_id.map(|id| id.to_string()),
                "channel_id": channel_id.to_string(),
                "preferred_region": null,
                "paused": false,
            });
            let _ = send_json(socket, &json!({ "op": 18, "d": d }));
        }
        GatewayCommand::StreamDelete { stream_key } => {
            let _ = send_json(socket, &json!({ "op": 19, "d": { "stream_key": stream_key } }));
        }
        GatewayCommand::StreamWatch { stream_key } => {
            let _ = send_json(socket, &json!({ "op": 20, "d": { "stream_key": stream_key } }));
        }
        GatewayCommand::VoiceState { guild_id, channel_id, self_mute, self_deaf, request_to_speak } => {
            let mut d = json!({
                "guild_id": guild_id.map(|id| id.to_string()),
                "channel_id": channel_id.map(|id| id.to_string()),
                "self_mute": self_mute,
                "self_deaf": self_deaf,
            });
            if let Some(timestamp) = request_to_speak {
                d["request_to_speak_timestamp"] = json!(timestamp);
            }
            let _ = send_json(socket, &json!({ "op": 4, "d": d }));
        }
        _ => {}
    }
}

/// Runs one websocket session. `session` is a clone so that partially
/// received data (sequence, session id) can be written back even on failure.
fn run_socket(
    socket: &mut Socket,
    session: &mut Session,
    commands: &Receiver<GatewayCommand>,
    emit: &dyn Fn(GatewayEvent),
    intents: Option<u64>,
) -> Result<(), RunOutcome> {
    // --- Hello -----------------------------------------------------------
    let hello = loop {
        match socket.read() {
            Ok(WsMessage::Text(text)) => {
                let payload: GatewayPayload = serde_json::from_str(&text)
                    .map_err(|e| RunOutcome::Disconnected { reason: e.to_string() })?;
                if payload.op == 10 {
                    break payload;
                }
            }
            Ok(WsMessage::Close(frame)) => {
                return Err(close_outcome(frame.map(|f| u16::from(f.code)), None));
            }
            Ok(_) => continue,
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) =>
            {
                continue
            }
            Err(e) => return Err(RunOutcome::Disconnected { reason: e.to_string() }),
        }
    };

    let interval_ms = hello.d.get("heartbeat_interval").and_then(|v| v.as_u64()).unwrap_or(41_250);
    emit(GatewayEvent::Hello { heartbeat_interval_ms: interval_ms });
    let interval = Duration::from_millis(interval_ms.max(1_000));

    // --- Identify / Resume ------------------------------------------------
    if session.can_resume() {
        send_json(socket, &resume_payload(session))
            .map_err(|reason| RunOutcome::Disconnected { reason })?;
    } else {
        send_json(socket, &identify_payload(session, intents))
            .map_err(|reason| RunOutcome::Disconnected { reason })?;
    }

    let mut acked = true;
    let mut next_heartbeat = Instant::now() + interval;
    // Payloads other than Identify/Resume are only valid once the session
    // is authenticated (READY/RESUMED); sending earlier earns a 4003 close.
    let mut authenticated = false;
    let mut deferred: std::collections::VecDeque<GatewayCommand> = std::collections::VecDeque::new();

    loop {
        // Heartbeat timing.
        if Instant::now() >= next_heartbeat {
            if !acked {
                warn!("gateway heartbeat was not acknowledged; reconnecting");
                return Err(RunOutcome::Disconnected { reason: "heartbeat timeout".into() });
            }
            send_json(socket, &heartbeat_payload(session))
                .map_err(|reason| RunOutcome::Disconnected { reason })?;
            acked = false;
            next_heartbeat = Instant::now() + interval;
        }

        // Commands from the UI.
        loop {
            match commands.try_recv() {
                Ok(GatewayCommand::Stop) => {
                    let _ = socket.close(None);
                    return Err(RunOutcome::Stopped);
                }
                Ok(GatewayCommand::Shutdown) => {
                    let _ = socket.close(None);
                    return Err(RunOutcome::Shutdown);
                }
                Ok(cmd @ (GatewayCommand::Presence { .. } | GatewayCommand::PresenceCustom { .. })) => {
                    if let GatewayCommand::Presence { status } | GatewayCommand::PresenceCustom { status, .. } = &cmd {
                        session.status = status.clone();
                    }
                    if authenticated {
                        send_command_payload(socket, &cmd);
                    } else if deferred.len() < 64 {
                        deferred.push_back(cmd);
                    }
                }
                Ok(cmd @ (GatewayCommand::StreamCreate { .. } | GatewayCommand::StreamDelete { .. } | GatewayCommand::StreamWatch { .. } | GatewayCommand::VoiceState { .. })) => {
                    if authenticated {
                        send_command_payload(socket, &cmd);
                    } else if deferred.len() < 64 {
                        deferred.push_back(cmd);
                    }
                }
                Ok(GatewayCommand::Start { token, status }) => {
                    // Token changed: drop this session and identify again.
                    session.token = token;
                    session.status = status;
                    session.reset();
                    return Err(RunOutcome::Disconnected { reason: "token changed".into() });
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    return Err(RunOutcome::Stopped);
                }
            }
        }

        let message = match socket.read() {
            Ok(message) => message,
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) =>
            {
                continue
            }
            Err(e) => return Err(RunOutcome::Disconnected { reason: e.to_string() }),
        };

        match message {
            WsMessage::Text(text) => {
                let payload: GatewayPayload = match serde_json::from_str(&text) {
                    Ok(payload) => payload,
                    Err(e) => {
                        debug!("gateway: bad payload: {e}");
                        continue;
                    }
                };
                if let Some(seq) = payload.s {
                    session.seq = Some(seq);
                }
                match payload.op {
                    11 => {
                        acked = true;
                        emit(GatewayEvent::HeartbeatAck);
                    }
                    1 => {
                        let _ = send_json(socket, &heartbeat_payload(session));
                        acked = false;
                        next_heartbeat = Instant::now() + interval;
                    }
                    7 => {
                        return Err(RunOutcome::Disconnected { reason: "server requested reconnect".into() });
                    }
                    9 => {
                        let resumable = payload.d.as_bool().unwrap_or(false);
                        return Err(RunOutcome::InvalidSession { resumable });
                    }
                    0 => {
                        let Some(name) = payload.t.as_deref() else { continue };
                        if name == "READY" {
                            debug!("gateway: READY received");
                            if let Some(guilds) = payload.d.get("guilds").and_then(|v| v.as_array()) {
                                let keys: Vec<_> = guilds
                                    .first()
                                    .and_then(|g| g.as_object())
                                    .map(|o| o.keys().take(10).collect())
                                    .unwrap_or_default();
                                debug!("gateway: READY has {} guilds, first keys {:?}", guilds.len(), keys);
                            }
                            let ready: Ready = serde_json::from_value(payload.d)
                                .map_err(|e| RunOutcome::Disconnected { reason: format!("bad READY: {e}") })?;
                            session.session_id = Some(ready.session_id.clone());
                            session.resume_url = ready.resume_gateway_url.clone();
                            emit(GatewayEvent::Ready(Box::new(ready)));
                            authenticated = true;
                            while let Some(cmd) = deferred.pop_front() {
                                send_command_payload(socket, &cmd);
                            }
                        } else if name == "RESUMED" {
                            emit(GatewayEvent::Resumed);
                            authenticated = true;
                            while let Some(cmd) = deferred.pop_front() {
                                send_command_payload(socket, &cmd);
                            }
                        } else {
                            dispatch(name, payload.d, emit);
                        }
                    }
                    _ => {}
                }
            }
            WsMessage::Ping(data) => {
                let _ = socket.send(WsMessage::Pong(data));
            }
            WsMessage::Close(frame) => {
                let code = frame.as_ref().map(|f| u16::from(f.code));
                let reason = frame.as_ref().map(|f| f.reason.to_string()).unwrap_or_default();
                return Err(close_outcome(code, Some(reason)));
            }
            _ => {}
        }
    }
}

fn close_outcome(code: Option<u16>, reason: Option<String>) -> RunOutcome {
    let code = code.unwrap_or(1006);
    let reason = reason
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| close_reason(code).to_string());
    if is_fatal_close(code) {
        RunOutcome::Fatal { code: Some(code), reason }
    } else if is_clear_session_close(code) {
        RunOutcome::InvalidSession { resumable: false }
    } else {
        RunOutcome::Disconnected { reason: format!("{reason} ({code})") }
    }
}

fn dispatch(name: &str, d: Value, emit: &dyn Fn(GatewayEvent)) {
    debug!("gateway dispatch: {name}");
    let parsed = match name {
        "GUILD_CREATE" => serde_json::from_value::<Guild>(d).map(|g| GatewayEvent::GuildCreate(Box::new(g))),
        "GUILD_UPDATE" => serde_json::from_value::<Guild>(d).map(|g| GatewayEvent::GuildUpdate(Box::new(g))),
        "GUILD_DELETE" => {
            let id = d.get("id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let unavailable = d.get("unavailable").and_then(|v| v.as_bool()).unwrap_or(false);
            match id {
                Some(id) => {
                    emit(GatewayEvent::GuildDelete { id, unavailable });
                }
                None => {}
            }
            return;
        }
        "CHANNEL_CREATE" => serde_json::from_value::<Channel>(d).map(|c| GatewayEvent::ChannelCreate(Box::new(c))),
        "CHANNEL_UPDATE" => serde_json::from_value::<Channel>(d).map(|c| GatewayEvent::ChannelUpdate(Box::new(c))),
        "CHANNEL_DELETE" => serde_json::from_value::<Channel>(d).map(|c| GatewayEvent::ChannelDelete(Box::new(c))),
        "SOUNDBOARD_SOUNDS_UPDATE" => {
            let guild_id = d.get("guild_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let sounds = d
                .get("soundboard_sounds")
                .and_then(|v| serde_json::from_value::<Vec<SoundboardSound>>(v.clone()).ok());
            if let (Some(guild_id), Some(sounds)) = (guild_id, sounds) {
                emit(GatewayEvent::SoundboardSoundsUpdate { guild_id, sounds });
            }
            return;
        }
        "GUILD_ROLE_CREATE" | "GUILD_ROLE_UPDATE" => {
            let guild_id = d.get("guild_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let role = d.get("role").cloned().and_then(|v| serde_json::from_value::<Role>(v).ok());
            if let (Some(guild_id), Some(role)) = (guild_id, role) {
                emit(if name == "GUILD_ROLE_CREATE" {
                    GatewayEvent::GuildRoleCreate { guild_id, role }
                } else {
                    GatewayEvent::GuildRoleUpdate { guild_id, role }
                });
            }
            return;
        }
        "GUILD_ROLE_DELETE" => {
            let guild_id = d.get("guild_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let role_id = d.get("role_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            if let (Some(guild_id), Some(role_id)) = (guild_id, role_id) {
                emit(GatewayEvent::GuildRoleDelete { guild_id, role_id });
            }
            return;
        }
        "THREAD_CREATE" => serde_json::from_value::<Channel>(d).map(|c| GatewayEvent::ChannelCreate(Box::new(c))),
        "THREAD_UPDATE" => serde_json::from_value::<Channel>(d).map(|c| GatewayEvent::ChannelUpdate(Box::new(c))),
        "THREAD_DELETE" => serde_json::from_value::<Channel>(d).map(|c| GatewayEvent::ChannelDelete(Box::new(c))),
        "THREAD_LIST_SYNC" => {
            if let Some(threads) = d.get("threads").and_then(|v| v.as_array()) {
                for thread in threads {
                    if let Ok(channel) = serde_json::from_value::<Channel>(thread.clone()) {
                        emit(GatewayEvent::ChannelCreate(Box::new(channel)));
                    }
                }
            }
            return;
        }
        "RELATIONSHIP_ADD" => serde_json::from_value::<Relationship>(d)
            .map(|r| GatewayEvent::RelationshipAdd(Box::new(r))),
        "STREAM_CREATE" => serde_json::from_value::<Stream>(d).map(|s| GatewayEvent::StreamCreate(Box::new(s))),
        "STREAM_UPDATE" => serde_json::from_value::<Stream>(d).map(|s| GatewayEvent::StreamUpdate(Box::new(s))),
        "STREAM_SERVER_UPDATE" => {
            let stream_key = d.get("stream_key").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            let endpoint = d.get("endpoint").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            let token = d.get("token").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            emit(GatewayEvent::StreamServerUpdate { stream_key, endpoint, token });
            return;
        }
        "STREAM_DELETE" => {
            let stream_key = d.get("stream_key").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            emit(GatewayEvent::StreamDelete { stream_key });
            return;
        }
        "CALL_CREATE" => serde_json::from_value::<Call>(d).map(|c| GatewayEvent::CallCreate(Box::new(c))),
        "CALL_UPDATE" => serde_json::from_value::<Call>(d).map(|c| GatewayEvent::CallUpdate(Box::new(c))),
        "CALL_DELETE" => {
            let channel_id = d.get("channel_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            if let Some(channel_id) = channel_id {
                emit(GatewayEvent::CallDelete { channel_id });
            }
            return;
        }
        "RELATIONSHIP_REMOVE" => {
            let user_id = d.get("id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            if let Some(user_id) = user_id {
                emit(GatewayEvent::RelationshipRemove { user_id });
            }
            return;
        }
        "MESSAGE_CREATE" => serde_json::from_value::<Message>(d).map(|m| GatewayEvent::MessageCreate(Box::new(m))),
        "MESSAGE_UPDATE" => serde_json::from_value::<MessageUpdate>(d).map(|m| GatewayEvent::MessageUpdate(Box::new(m))),
        "MESSAGE_DELETE" => {
            let id = d.get("id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let channel_id = d.get("channel_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            if let (Some(id), Some(channel_id)) = (id, channel_id) {
                emit(GatewayEvent::MessageDelete { id, channel_id });
            }
            return;
        }
        "MESSAGE_DELETE_BULK" => {
            let channel_id = d.get("channel_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let ids: Vec<Snowflake> = d
                .get("ids")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|v| v.as_str().and_then(|s| s.parse().ok())).collect())
                .unwrap_or_default();
            if let Some(channel_id) = channel_id {
                if !ids.is_empty() {
                    emit(GatewayEvent::MessageDeleteBulk { ids, channel_id });
                }
            }
            return;
        }
        "AUTOMOD_RULE_CREATE" => {
            if let Ok(rule) = serde_json::from_value::<AutoModRule>(d.clone()) {
                emit(GatewayEvent::AutoModRuleCreate(Box::new(rule)));
            }
            return;
        }
        "AUTOMOD_RULE_UPDATE" => {
            if let Ok(rule) = serde_json::from_value::<AutoModRule>(d.clone()) {
                emit(GatewayEvent::AutoModRuleUpdate(Box::new(rule)));
            }
            return;
        }
        "AUTOMOD_RULE_DELETE" => {
            let guild_id = d.get("guild_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let rule_id = d.get("rule_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            if let (Some(guild_id), Some(rule_id)) = (guild_id, rule_id) {
                emit(GatewayEvent::AutoModRuleDelete { guild_id, rule_id });
            }
            return;
        }
        "GUILD_EMOJIS_UPDATE" => {
            let guild_id = d.get("guild_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let emojis = d.get("emojis").cloned().and_then(|v| serde_json::from_value::<Vec<GuildEmoji>>(v).ok());
            if let (Some(guild_id), Some(emojis)) = (guild_id, emojis) {
                emit(GatewayEvent::GuildEmojisUpdate { guild_id, emojis });
            }
            return;
        }
        "GUILD_STICKERS_UPDATE" => {
            let guild_id = d.get("guild_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let stickers = d.get("stickers").cloned().and_then(|v| serde_json::from_value::<Vec<Sticker>>(v).ok());
            if let (Some(guild_id), Some(stickers)) = (guild_id, stickers) {
                emit(GatewayEvent::GuildStickersUpdate { guild_id, stickers });
            }
            return;
        }
        "USER_UPDATE" => {
            if let Ok(user) = serde_json::from_value::<User>(d.clone()) {
                emit(GatewayEvent::UserUpdate(Box::new(user)));
            }
            return;
        }
        "CHANNEL_PINS_UPDATE" => {
            if let Some(channel_id) = d.get("channel_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok()) {
                emit(GatewayEvent::ChannelPinsUpdate { channel_id });
            }
            return;
        }
        "INVITE_CREATE" => {
            if let Ok(invite) = serde_json::from_value::<Invite>(d.clone()) {
                emit(GatewayEvent::InviteCreate(Box::new(invite)));
            }
            return;
        }
        "INVITE_DELETE" => {
            let channel_id = d.get("channel_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let code = d.get("code").and_then(|v| v.as_str()).map(str::to_string);
            if let (Some(channel_id), Some(code)) = (channel_id, code) {
                emit(GatewayEvent::InviteDelete { channel_id, code });
            }
            return;
        }
        "GUILD_SCHEDULED_EVENT_CREATE" => {
            if let Ok(event) = serde_json::from_value::<GuildScheduledEvent>(d.clone()) {
                emit(GatewayEvent::GuildScheduledEventCreate(Box::new(event)));
            }
            return;
        }
        "GUILD_SCHEDULED_EVENT_UPDATE" => {
            if let Ok(event) = serde_json::from_value::<GuildScheduledEvent>(d.clone()) {
                emit(GatewayEvent::GuildScheduledEventUpdate(Box::new(event)));
            }
            return;
        }
        "GUILD_SCHEDULED_EVENT_DELETE" => {
            let guild_id = d.get("guild_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let id = d.get("id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            if let (Some(guild_id), Some(id)) = (guild_id, id) {
                emit(GatewayEvent::GuildScheduledEventDelete { guild_id, id });
            }
            return;
        }
        "GUILD_SCHEDULED_EVENT_USER_ADD" | "GUILD_SCHEDULED_EVENT_USER_REMOVE" => {
            let guild_id = d.get("guild_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let event_id = d.get("guild_scheduled_event_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let user_id = d.get("user_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            if let (Some(guild_id), Some(event_id), Some(user_id)) = (guild_id, event_id, user_id) {
                if name == "GUILD_SCHEDULED_EVENT_USER_ADD" {
                    emit(GatewayEvent::GuildScheduledEventUserAdd { guild_id, event_id, user_id });
                } else {
                    emit(GatewayEvent::GuildScheduledEventUserRemove { guild_id, event_id, user_id });
                }
            }
            return;
        }
        "MESSAGE_ACK" => {
            let id = d.get("message_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let channel_id = d.get("channel_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            if let (Some(id), Some(channel_id)) = (id, channel_id) {
                emit(GatewayEvent::MessageAck { id, channel_id });
            }
            return;
        }
        "MESSAGE_REACTION_ADD" | "MESSAGE_REACTION_REMOVE" => {
            let channel_id = d.get("channel_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let message_id = d.get("message_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let user_id = d.get("user_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let emoji = d.get("emoji").cloned().and_then(|e| serde_json::from_value::<ReactionEmoji>(e).ok());
            if let (Some(channel_id), Some(message_id), Some(user_id), Some(emoji)) = (channel_id, message_id, user_id, emoji) {
                if name == "MESSAGE_REACTION_ADD" {
                    emit(GatewayEvent::ReactionAdd { channel_id, message_id, user_id, emoji });
                } else {
                    emit(GatewayEvent::ReactionRemove { channel_id, message_id, user_id, emoji });
                }
            }
            return;
        }
        "MESSAGE_REACTION_REMOVE_ALL" => {
            let channel_id = d.get("channel_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let message_id = d.get("message_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            if let (Some(channel_id), Some(message_id)) = (channel_id, message_id) {
                emit(GatewayEvent::ReactionRemoveAll { channel_id, message_id });
            }
            return;
        }
        "MESSAGE_REACTION_REMOVE_EMOJI" => {
            let channel_id = d.get("channel_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let message_id = d.get("message_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let emoji = d.get("emoji").cloned().and_then(|e| serde_json::from_value::<ReactionEmoji>(e).ok());
            if let (Some(channel_id), Some(message_id), Some(emoji)) = (channel_id, message_id, emoji) {
                emit(GatewayEvent::ReactionRemoveEmoji { channel_id, message_id, emoji });
            }
            return;
        }
        "INTERACTION_MODAL_CREATE" | "INTERACTION_CREATE" => {
            // User clients receive modal opens as INTERACTION_MODAL_CREATE;
            // some builds surface them as INTERACTION_CREATE carrying
            // title+components. Accept both (the app dedupes by id).
            if name == "INTERACTION_CREATE" {
                let has_modal_data = d
                    .get("data")
                    .map(|data| {
                        data.get("custom_id").and_then(|v| v.as_str()).map(|s| !s.is_empty()).unwrap_or(false)
                            && data.get("components").and_then(|v| v.as_array()).map(|a| !a.is_empty()).unwrap_or(false)
                    })
                    .unwrap_or(false);
                if !has_modal_data {
                    return;
                }
            }
            if let Ok(modal) = serde_json::from_value::<ModalOpen>(d.clone()) {
                emit(GatewayEvent::ModalOpen(Box::new(modal)));
            }
            return;
        }
        "APPLICATION_COMMAND_AUTOCOMPLETE_RESULT" => {
            let choices = d
                .get("choices")
                .cloned()
                .and_then(|v| serde_json::from_value::<Vec<CommandOptionChoice>>(v).ok())
                .unwrap_or_default();
            let nonce = d.get("nonce").and_then(|v| v.as_str()).map(str::to_string);
            emit(GatewayEvent::AutocompleteResult { nonce, choices });
            return;
        }
        "TYPING_START" => {
            let channel_id = d.get("channel_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let user_id = d.get("user_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            if let (Some(channel_id), Some(user_id)) = (channel_id, user_id) {
                emit(GatewayEvent::TypingStart { channel_id, user_id });
            }
            return;
        }
        "VOICE_STATE_UPDATE" => {
            if let Ok(voice) = serde_json::from_value::<VoiceState>(d.clone()) {
                emit(GatewayEvent::VoiceState(Box::new(voice)));
            }
            return;
        }
        "VOICE_SERVER_UPDATE" => {
            let guild_id = d.get("guild_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let token = d.get("token").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            let endpoint = d.get("endpoint").and_then(|v| v.as_str()).map(str::to_string);
            emit(GatewayEvent::VoiceServerUpdate { guild_id, token, endpoint });
            return;
        }
        "PRESENCE_UPDATE" => {
            let guild_id = d.get("guild_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let presence = Presence {
                user: d.get("user").cloned().and_then(|u| serde_json::from_value(u).ok()),
                status: d.get("status").and_then(|v| v.as_str()).unwrap_or("offline").to_string(),
                activities: d
                    .get("activities")
                    .cloned()
                    .and_then(|a| serde_json::from_value(a).ok())
                    .unwrap_or_default(),
            };
            emit(GatewayEvent::PresenceUpdate { guild_id, presence });
            return;
        }
        "GUILD_MEMBER_ADD" | "GUILD_MEMBER_UPDATE" => {
            let guild_id = d.get("guild_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let member = serde_json::from_value::<Member>(d).ok();
            if let (Some(guild_id), Some(member)) = (guild_id, member) {
                if name == "GUILD_MEMBER_ADD" {
                    emit(GatewayEvent::GuildMemberAdd { guild_id, member });
                } else {
                    emit(GatewayEvent::GuildMemberUpdate { guild_id, member });
                }
            }
            return;
        }
        "GUILD_MEMBER_REMOVE" => {
            let guild_id = d.get("guild_id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
            let user = d.get("user").cloned().and_then(|u| serde_json::from_value(u).ok());
            if let (Some(guild_id), Some(user)) = (guild_id, user) {
                emit(GatewayEvent::GuildMemberRemove { guild_id, user });
            }
            return;
        }
        "READY_SUPPLEMENTAL" => {
            let mut guilds = Vec::new();
            if let Some(list) = d.get("guilds").and_then(|v| v.as_array()) {
                for item in list {
                    let id = item.get("id").and_then(|v| v.as_str()).and_then(|s| s.parse().ok());
                    let presences = item
                        .get("presences")
                        .cloned()
                        .and_then(|p| serde_json::from_value(p).ok())
                        .unwrap_or_default();
                    if let Some(id) = id {
                        guilds.push(SupplementalGuild { id, presences });
                    }
                }
            }
            emit(GatewayEvent::ReadySupplemental { guilds });
            return;
        }
        _ => {
            debug!("gateway: unhandled dispatch {name}");
            return;
        }
    };
    match parsed {
        Ok(event) => emit(event),
        Err(e) => warn!("gateway: failed to parse {name}: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fatal_close_codes() {
        assert!(is_fatal_close(4004));
        assert!(is_fatal_close(4014));
        assert!(!is_fatal_close(4009));
        assert!(!is_fatal_close(1006));
    }

    #[test]
    fn default_intents_include_presences() {
        // Without GUILD_PRESENCES Discord sends no presence updates at all
        // and every status dot renders offline/gray.
        assert_ne!(DEFAULT_USER_INTENTS & (1 << 8), 0, "GUILD_PRESENCES must be requested");
        assert_ne!(DEFAULT_USER_INTENTS & (1 << 0), 0, "GUILDS must be requested");
    }

    #[test]
    fn session_clearing_close_codes() {
        assert!(is_clear_session_close(4003));
        assert!(is_clear_session_close(4007));
        assert!(is_clear_session_close(4009));
        assert!(!is_clear_session_close(4008));
        // And 4003 maps to a non-resumable invalid session, not a resume loop.
        assert!(matches!(
            close_outcome(Some(4003), None),
            RunOutcome::InvalidSession { resumable: false }
        ));
    }

    #[test]
    fn identify_has_expected_shape() {
        let session = Session::new("tok".into(), "online".into());
        let payload = identify_payload(&session, None);
        assert_eq!(payload["op"], 2);
        assert_eq!(payload["d"]["token"], "tok");
        assert!(payload["d"].get("intents").is_none());
        assert_eq!(payload["d"]["compress"], false);

        let payload = identify_payload(&session, Some(1 | 512));
        assert_eq!(payload["d"]["intents"], 513);
    }

    #[test]
    fn iso8601_formats_epoch_and_leap_day() {
        assert_eq!(iso8601_from_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso8601_from_ms(1_700_000_000_000), "2023-11-14T22:13:20.000Z");
        assert_eq!(iso8601_from_ms(1_709_208_000_000), "2024-02-29T12:00:00.000Z");
        assert_eq!(iso8601_from_ms(1_709_208_000_123), "2024-02-29T12:00:00.123Z");
    }

    #[test]
    fn resume_uses_seq_and_session() {
        let mut session = Session::new("tok".into(), "online".into());
        session.session_id = Some("abc".into());
        session.seq = Some(42);
        let payload = resume_payload(&session);
        assert_eq!(payload["op"], 6);
        assert_eq!(payload["d"]["seq"], 42);
        assert_eq!(payload["d"]["session_id"], "abc");
    }

    #[test]
    fn dispatches_guild_and_message_events() {
        use std::cell::RefCell;
        let events = RefCell::new(Vec::new());
        let emit = |event| events.borrow_mut().push(event);

        dispatch(
            "GUILD_CREATE",
            json!({"id": "10", "name": "guild", "channels": [{"id": "11", "type": 0, "name": "chat"}]}),
            &emit,
        );
        dispatch(
            "MESSAGE_CREATE",
            json!({"id": "20", "channel_id": "11", "content": "hello", "author": {"id": "1", "username": "a"}}),
            &emit,
        );
        dispatch("MESSAGE_UPDATE", json!({"id": "20", "channel_id": "11", "content": "edited"}), &emit);
        dispatch("MESSAGE_DELETE", json!({"id": "20", "channel_id": "11"}), &emit);

        let events = events.into_inner();
        assert!(matches!(events[0], GatewayEvent::GuildCreate(_)));
        assert!(matches!(events[1], GatewayEvent::MessageCreate(_)));
        assert!(matches!(events[2], GatewayEvent::MessageUpdate(_)));
        assert!(matches!(events[3], GatewayEvent::MessageDelete { .. }));
    }

    #[test]
    fn dispatches_bulk_delete_emoji_user_pins_and_invite_events() {
        use std::cell::RefCell;
        let events = RefCell::new(Vec::new());
        let emit = |event| events.borrow_mut().push(event);

        dispatch("MESSAGE_DELETE_BULK", json!({"ids": ["20", "21"], "channel_id": "11"}), &emit);
        dispatch(
            "GUILD_EMOJIS_UPDATE",
            json!({"guild_id": "10", "emojis": [{"id": "30", "name": "wave"}]}),
            &emit,
        );
        dispatch(
            "GUILD_STICKERS_UPDATE",
            json!({"guild_id": "10", "stickers": [{"id": "40", "name": "hi", "format_type": 3}]}),
            &emit,
        );
        dispatch("USER_UPDATE", json!({"id": "1", "username": "renamed"}), &emit);
        dispatch("CHANNEL_PINS_UPDATE", json!({"channel_id": "11", "last_pin_timestamp": "2026-01-01T00:00:00+00:00"}), &emit);
        dispatch("INVITE_CREATE", json!({"code": "abc", "channel": {"id": "11", "name": "chat", "type": 0}}), &emit);
        dispatch("INVITE_DELETE", json!({"channel_id": "11", "code": "abc"}), &emit);
        // Malformed bulk ids are filtered, not fatal.
        dispatch("MESSAGE_DELETE_BULK", json!({"ids": ["x"], "channel_id": "11"}), &emit);

        let events = events.into_inner();
        assert_eq!(events.len(), 7, "empty bulk delete emits nothing: {events:?}");
        let GatewayEvent::MessageDeleteBulk { ids, channel_id } = &events[0] else { panic!("bulk: {:?}", events[0]) };
        assert_eq!(ids, &vec![20, 21]);
        assert_eq!(*channel_id, 11);
        let GatewayEvent::GuildEmojisUpdate { guild_id, emojis } = &events[1] else { panic!("emojis: {:?}", events[1]) };
        assert_eq!(*guild_id, 10);
        assert_eq!(emojis[0].name, "wave");
        let GatewayEvent::GuildStickersUpdate { guild_id, stickers } = &events[2] else { panic!("stickers: {:?}", events[2]) };
        assert_eq!(*guild_id, 10);
        assert_eq!(stickers[0].name, "hi");
        let GatewayEvent::UserUpdate(user) = &events[3] else { panic!("user: {:?}", events[3]) };
        assert_eq!(user.username, "renamed");
        assert!(matches!(events[4], GatewayEvent::ChannelPinsUpdate { channel_id: 11 }));
        assert!(matches!(&events[5], GatewayEvent::InviteCreate(invite) if invite.code == "abc"));
        assert!(matches!(&events[6], GatewayEvent::InviteDelete { channel_id: 11, code } if code == "abc"));
    }

    #[test]
    fn dispatches_scheduled_event_lifecycle() {
        use std::cell::RefCell;
        let events = RefCell::new(Vec::new());
        let emit = |event| events.borrow_mut().push(event);
        dispatch(
            "GUILD_SCHEDULED_EVENT_CREATE",
            json!({"id": "50", "guild_id": "10", "channel_id": "11", "name": "Party", "scheduled_start_time": "2026-12-20T18:00:00+00:00", "privacy_level": 2, "status": 1, "entity_type": 2}),
            &emit,
        );
        dispatch("GUILD_SCHEDULED_EVENT_USER_ADD", json!({"guild_id": "10", "guild_scheduled_event_id": "50", "user_id": "1"}), &emit);
        dispatch("GUILD_SCHEDULED_EVENT_USER_REMOVE", json!({"guild_id": "10", "guild_scheduled_event_id": "50", "user_id": "1"}), &emit);
        dispatch("GUILD_SCHEDULED_EVENT_DELETE", json!({"id": "50", "guild_id": "10"}), &emit);
        let events = events.into_inner();
        assert_eq!(events.len(), 4);
        assert!(matches!(&events[0], GatewayEvent::GuildScheduledEventCreate(e) if e.name == "Party" && e.entity_type == 2));
        assert!(matches!(events[1], GatewayEvent::GuildScheduledEventUserAdd { guild_id: 10, event_id: 50, user_id: 1 }));
        assert!(matches!(events[2], GatewayEvent::GuildScheduledEventUserRemove { guild_id: 10, event_id: 50, user_id: 1 }));
        assert!(matches!(events[3], GatewayEvent::GuildScheduledEventDelete { guild_id: 10, id: 50 }));
    }

    #[test]
    fn dispatches_autocomplete_results_with_nonce_and_choices() {
        use std::cell::RefCell;
        let events = RefCell::new(Vec::new());
        let emit = |event| events.borrow_mut().push(event);
        dispatch(
            "APPLICATION_COMMAND_AUTOCOMPLETE_RESULT",
            json!({
                "nonce": "12345",
                "choices": [
                    {"name": "Apple", "value": "apple"},
                    {"name": "Level 3", "value": 3},
                ]
            }),
            &emit,
        );
        let events = events.into_inner();
        assert_eq!(events.len(), 1);
        let GatewayEvent::AutocompleteResult { nonce, choices } = &events[0] else {
            panic!("expected autocomplete result, got {:?}", events[0]);
        };
        assert_eq!(nonce.as_deref(), Some("12345"));
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0].name, "Apple");
        assert_eq!(choices[0].value, json!("apple"));
        assert_eq!(choices[1].value, json!(3));
    }

    #[test]
    fn thread_list_sync_emits_channel_creates() {
        use std::cell::RefCell;
        let events = RefCell::new(Vec::new());
        let emit = |event| events.borrow_mut().push(event);
        dispatch(
            "THREAD_LIST_SYNC",
            json!({
                "guild_id": "10",
                "channel_ids": ["11"],
                "threads": [
                    {"id": "30", "type": 11, "name": "t", "guild_id": "10", "parent_id": "11"}
                ]
            }),
            &emit,
        );
        let events = events.into_inner();
        assert_eq!(events.len(), 1);
        assert!(
            matches!(&events[0], GatewayEvent::ChannelCreate(channel) if channel.id == 30),
            "thread list sync surfaces as channel creates: {:?}",
            events[0]
        );
    }

    #[test]
    fn modal_create_events_surface_as_modal_open() {
        use std::cell::RefCell;
        let events = RefCell::new(Vec::new());
        let emit = |event| events.borrow_mut().push(event);
        let payload = json!({
            "id": "900", "application_id": "9", "type": 9,
            "channel_id": "2", "guild_id": "1",
            "data": {
                "custom_id": "survey",
                "title": "Quick survey",
                "components": [
                    {"type": 1, "components": [
                        {"type": 4, "custom_id": "name", "label": "Your name", "style": 1, "required": true, "placeholder": "Ada"}
                    ]},
                    {"type": 18, "label": "Favorite color", "component":
                        {"type": 4, "custom_id": "color", "style": 2, "required": false, "value": "blue"}}
                ]
            }
        });
        dispatch("INTERACTION_MODAL_CREATE", payload.clone(), &emit);
        dispatch("INTERACTION_CREATE", payload, &emit);
        // A plain interaction-create without modal data is ignored.
        dispatch("INTERACTION_CREATE", json!({"id": "901", "type": 3, "data": {"custom_id": "x"}}), &emit);
        let events = events.into_inner();
        assert_eq!(events.len(), 2, "both modal spellings surface, plain create ignored");
        let GatewayEvent::ModalOpen(modal) = &events[0] else { panic!("expected modal open") };
        assert_eq!(modal.id, 900);
        assert_eq!(modal.application_id, 9);
        assert_eq!(modal.data.title, "Quick survey");
        assert_eq!(modal.data.components.len(), 2);
        assert_eq!(modal.data.components[0].components[0].custom_id, "name");
        assert_eq!(modal.data.components[1].component.as_ref().unwrap().value.as_deref(), Some("blue"));
    }

    #[test]
    fn presence_payload_carries_custom_status() {
        let plain = presence_payload("dnd");
        assert_eq!(plain["d"]["status"], "dnd");
        assert_eq!(plain["d"]["activities"].as_array().unwrap().len(), 0);
        let custom = presence_payload_custom("idle", "shipping wcord");
        assert_eq!(custom["op"], 3);
        let activities = custom["d"]["activities"].as_array().unwrap();
        assert_eq!(activities.len(), 1);
        assert_eq!(activities[0]["type"], 4);
        assert_eq!(activities[0]["state"], "shipping wcord");
    }

    #[test]
    fn dispatches_role_events() {
        use std::cell::RefCell;
        let events = RefCell::new(Vec::new());
        let emit = |event| events.borrow_mut().push(event);
        dispatch(
            "GUILD_ROLE_CREATE",
            json!({"guild_id": "10", "role": {"id": "13", "name": "mods", "color": 3447003, "position": 3, "permissions": "8"}}),
            &emit,
        );
        dispatch(
            "GUILD_ROLE_UPDATE",
            json!({"guild_id": "10", "role": {"id": "13", "name": "moderators", "color": 3447003, "position": 4, "permissions": "16"}}),
            &emit,
        );
        dispatch("GUILD_ROLE_DELETE", json!({"guild_id": "10", "role_id": "13"}), &emit);
        let events = events.into_inner();
        assert!(matches!(events[0], GatewayEvent::GuildRoleCreate { guild_id: 10, .. }));
        match &events[1] {
            GatewayEvent::GuildRoleUpdate { guild_id: 10, role } => {
                assert_eq!(role.name, "moderators");
                assert_eq!(role.permissions, 16);
            }
            other => panic!("expected role update, got {other:?}"),
        }
        assert!(matches!(events[2], GatewayEvent::GuildRoleDelete { guild_id: 10, role_id: 13 }));
    }

    #[test]
    fn dispatches_stream_events() {
        use std::cell::RefCell;
        let events = RefCell::new(Vec::new());
        let emit = |event| events.borrow_mut().push(event);
        dispatch(
            "STREAM_CREATE",
            json!({
                "stream_key": "guild:1:2", "region": "us-west", "viewer_ids": ["5"],
                "rtc_server_id": "3", "rtc_channel_id": "4", "paused": false
            }),
            &emit,
        );
        dispatch(
            "STREAM_SERVER_UPDATE",
            json!({"stream_key": "guild:1:2", "endpoint": "x:443", "token": "t"}),
            &emit,
        );
        dispatch("STREAM_DELETE", json!({"stream_key": "guild:1:2"}), &emit);

        let events = events.into_inner();
        match &events[0] {
            GatewayEvent::StreamCreate(stream) => {
                assert_eq!(stream.stream_key, "guild:1:2");
                assert_eq!(stream.viewer_ids, vec![5]);
                assert_eq!(stream.rtc_server_id, Some(3));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(events[1], GatewayEvent::StreamServerUpdate { .. }));
        assert!(matches!(events[2], GatewayEvent::StreamDelete { .. }));
    }

    #[test]
    fn stop_keeps_the_gateway_thread_alive_for_a_later_start() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut session = Some(Session::new("old".into(), "online".into()));
        let mut stop_requested = false;
        tx.send(GatewayCommand::Stop).unwrap();
        tx.send(GatewayCommand::Start { token: "new".into(), status: "idle".into() }).unwrap();
        // Stop drops the session but does not request a shutdown.
        assert!(!sleep_interruptible(Duration::from_millis(500), &rx, &mut session, &mut stop_requested));
        assert!(session.is_none());
        assert!(!stop_requested);
        // The queued Start is picked up next and reconnects.
        assert!(sleep_interruptible(Duration::from_millis(500), &rx, &mut session, &mut stop_requested));
        assert_eq!(session.as_ref().map(|s| s.token.as_str()), Some("new"));
        // Shutdown is the only command that ends the thread.
        tx.send(GatewayCommand::Shutdown).unwrap();
        assert!(!sleep_interruptible(Duration::from_millis(500), &rx, &mut session, &mut stop_requested));
        assert!(stop_requested);
    }

    #[test]
    fn ws_url_is_normalised() {
        assert_eq!(ws_url_for("wss://x"), "wss://x/?v=10&encoding=json");
        assert_eq!(ws_url_for("wss://x/?v=10"), "wss://x/?v=10");
    }
}
