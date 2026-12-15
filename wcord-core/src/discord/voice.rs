//! Voice connections: the voice gateway handshake, UDP discovery and RTP
//! audio playback.
//!
//! Flow (same as the official client):
//! 1. The main gateway receives `VOICE_SERVER_UPDATE` (endpoint + token) and
//!    `VOICE_STATE_UPDATE` (our session id) after we send op 4.
//! 2. We open a voice websocket, identify, receive `ready` (ssrc/ip/port).
//! 3. UDP IP discovery, then `select protocol`; the server answers with the
//!    encryption mode and secret key.
//! 4. RTP audio packets arrive on the UDP socket; they are decrypted with
//!    AES-256-GCM, decoded with libopus and played through PulseAudio.
//!
//! Opus and PulseAudio are called through small handwritten FFI bindings:
//! both libraries are part of a normal Linux desktop, so no extra crates are
//! needed.

use crate::discord::model::Snowflake;
use crate::network::Waker;
use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use log::debug;
use serde_json::{json, Value};
use std::net::{SocketAddr, UdpSocket};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use crate::rtp_video::H264Payloader;
use crate::video_rx::{VideoCodec, VideoReceiver};
use crate::pipewire::{Pipewire, StreamDirection, VideoFormat};
use crate::video_tx::{v4l2_input, x11_input, H264Encoder};
use std::io::Write;
use std::os::fd::AsRawFd;
use davey::{Codec, DaveSession, MediaType, ProposalsOperationType};

/// The MLS session is used by the voice loop (handshake, receive) and the
/// microphone thread (encrypt), so it lives behind a mutex.
type SharedDave = std::sync::Arc<std::sync::Mutex<Option<DaveSession>>>;
use tungstenite::{Message as WsMessage, WebSocket};

/// Voice gateway version used by the official client.
pub const VOICE_GATEWAY_VERSION: u8 = 4;

#[derive(Debug, Clone)]
pub enum VoiceCommand {
    /// Join a voice connection.
    Connect {
        guild_id: Option<Snowflake>,
        channel_id: Option<Snowflake>,
        user_id: Snowflake,
        session_id: String,
        /// Voice server host from `VOICE_SERVER_UPDATE`.
        endpoint: String,
        /// Voice token from `VOICE_SERVER_UPDATE`.
        token: String,
        /// PulseAudio sink name for playback; None is the system default.
        audio_output: Option<String>,
        /// PulseAudio source name for the microphone; None is the default.
        audio_input: Option<String>,
    },
    /// Join a Go Live stream's media connection (viewer or broadcaster).
    /// The stream server comes from `STREAM_SERVER_UPDATE`.
    StreamConnect {
        stream_key: String,
        guild_id: Option<Snowflake>,
        channel_id: Snowflake,
        user_id: Snowflake,
        session_id: String,
        endpoint: String,
        token: String,
    },
    /// Start sharing a screen region (capture, H264 encode, RTP send).
    StartScreenShare { x: i32, y: i32, width: u32, height: u32, fps: u32 },
    /// Start sharing through the desktop portal's screen picker (PipeWire).
    StartScreenSharePortal { fps: u32 },
    /// Publish a V4L2 camera as the video track (replaces any share).
    StartCamera { device: String, fps: u32, height: u32 },
    /// Stop sharing the screen (or the camera: one publish slot).
    StopScreenShare,
    /// Mute or unmute the microphone.
    SetMute { muted: bool },
    /// Deafen locally: incoming audio is not played while true.
    SetDeafened { deafened: bool },
    /// Push-to-talk gate: mic audio only flows while true (and the
    /// speaking flag broadcast to the server follows it).
    SetPtt { transmitting: bool },
    /// Voice-activity gate: Some(threshold 0..=1) only transmits
    /// frames louder than the threshold; None disables the gate.
    SetActivation { threshold: Option<f32> },
    /// RNNoise microphone noise suppression on/off.
    SetNoiseSuppression { enabled: bool },
    /// Automatic gain control on/off.
    SetAgc { enabled: bool },
    /// Per-user playback volume multiplier (1.0 = unchanged, 0..=2).
    SetUserVolume { user_id: Snowflake, volume: f32 },
    /// Leave the current connection.
    Disconnect,
    /// Stop the worker.
    Stop,
}

#[derive(Debug, Clone)]
pub enum VoiceEvent {
    Connecting,
    /// Voice websocket is up and audio can arrive.
    Connected { ssrc: u32 },
    /// First decrypted audio frame arrived.
    Receiving { ssrc: u32 },
    /// A user started or stopped speaking (voice activity).
    Speaking { user_id: u64, speaking: bool },
    /// A decoded video frame from a voice/call participant.
    VideoFrame { user_id: u64, ssrc: u32, frame: crate::video::VideoFrame },
    /// A decoded preview frame of our own published video (camera or
    /// screen share), looped back locally for the self tile.
    LocalVideoFrame { frame: crate::video::VideoFrame },
    /// Encrypted video packets were sent for the active screen share.
    VideoSent { packets: u64 },
    /// Video frames were dropped because DAVE keys are not ready yet.
    VideoWaiting { dropped: u64 },
    Disconnected,
    Error(String),
    /// A non-fatal share/camera failure: the voice call itself stays up.
    ShareError(String),
}

enum SessionEnd {
    Disconnected,
    Stopped,
    Error(String),
}

type Socket = WebSocket<MaybeTlsStream<std::net::TcpStream>>;

/// DAVE protocol tracing, enabled with `WCORD_VOICE_TRACE=1`.
fn dave_trace(args: std::fmt::Arguments) {
    if std::env::var_os("WCORD_VOICE_TRACE").is_some() {
        eprintln!("voice trace: {args}");
    }
}

/// Worker loop. Runs until the command channel closes.
pub fn run_voice(commands: Receiver<VoiceCommand>, events: Sender<VoiceEvent>, waker: Waker) {
    while let Ok(command) = commands.recv() {
        let VoiceCommand::Connect {
            guild_id,
            channel_id,
            user_id,
            session_id,
            endpoint,
            token,
            audio_output,
            audio_input,
        } = command
        else {
            if matches!(command, VoiceCommand::Stop) {
                return;
            }
            continue;
        };
        let emit = |event: VoiceEvent| {
            let _ = events.send(event);
            waker();
        };
        emit(VoiceEvent::Connecting);
        match voice_session(
            &commands,
            &emit,
            events.clone(),
            guild_id,
            channel_id,
            user_id,
            &session_id,
            &endpoint,
            &token,
            None,
            audio_output.as_deref(),
            audio_input.as_deref(),
        ) {
            SessionEnd::Disconnected => emit(VoiceEvent::Disconnected),
            SessionEnd::Error(error) => emit(VoiceEvent::Error(error)),
            SessionEnd::Stopped => return,
        }
    }
}

/// Stream media worker: one connection per Go Live stream. Uses the same
/// RTC session code as voice, but identifies with video stream parameters and
/// never opens the microphone.
pub fn run_stream(commands: Receiver<VoiceCommand>, events: Sender<VoiceEvent>, waker: Waker) {
    while let Ok(command) = commands.recv() {
        let VoiceCommand::StreamConnect { guild_id, channel_id, user_id, session_id, endpoint, token, .. } = command else {
            if matches!(command, VoiceCommand::Stop) {
                return;
            }
            continue;
        };
        let emit = |event: VoiceEvent| {
            let _ = events.send(event);
            waker();
        };
        emit(VoiceEvent::Connecting);
        // The official client asks for one screen track (rid "100"); the
        // server assigns its SSRC in the session description.
        let streams = json!([{ "type": "screen", "rid": "100", "quality": 100 }]);
        match voice_session(
            &commands,
            &emit,
            events.clone(),
            guild_id,
            Some(channel_id),
            user_id,
            &session_id,
            &endpoint,
            &token,
            Some(streams),
            None,
            None,
        ) {
            SessionEnd::Disconnected => emit(VoiceEvent::Disconnected),
            SessionEnd::Error(error) => emit(VoiceEvent::Error(error)),
            SessionEnd::Stopped => return,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn voice_session(
    commands: &Receiver<VoiceCommand>,
    emit: &dyn Fn(VoiceEvent),
    event_tx: Sender<VoiceEvent>,
    guild_id: Option<Snowflake>,
    channel_id: Option<Snowflake>,
    user_id: Snowflake,
    session_id: &str,
    endpoint: &str,
    token: &str,
    streams: Option<Value>,
    audio_output: Option<&str>,
    audio_input: Option<&str>,
) -> SessionEnd {
    let url = voice_ws_url(endpoint);
    let mut socket = match connect_socket(&url) {
        Ok(socket) => socket,
        Err(error) => return SessionEnd::Error(error),
    };

    let mut heartbeat_interval: Option<Duration> = None;
    let mut next_heartbeat = Instant::now();
    let mut heartbeat_nonce: u64 = 0;
    let mut udp: Option<UdpSocket> = None;
    let mut secret_key: Option<[u8; 32]> = None;
    let mut ssrc = 0u32;
    let mut sink: Option<AudioSink> = None;
    let mut receiving = false;
    let mut server_addr: Option<SocketAddr> = None;
    let muted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ptt_gate = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let activation_on = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let activation_threshold = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0.5f32.to_bits()));
    let noise_suppression = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let agc_on = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut deafened = false;
    let mut _microphone: Option<MicSender> = None;
    // DAVE (E2EE) state: the MLS session, the negotiated protocol version
    // and the external sender package needed to (re)create it.
    let dave: SharedDave = std::sync::Arc::new(std::sync::Mutex::new(None));
    let mut dave_version: u16 = 0;
    let mut external_sender: Option<Vec<u8>> = None;
    // Speaking events tell us which user owns an RTP SSRC.
    let mut ssrc_users: std::collections::HashMap<u32, u64> = std::collections::HashMap::new();
    // Per-user playback volume multipliers set from the UI.
    let mut user_volumes: std::collections::HashMap<u64, f32> = std::collections::HashMap::new();
    // Video tracks: codec from the session description, one receiver per SSRC.
    let mut video_codec: Option<VideoCodec> = None;
    let mut video_receivers: std::collections::HashMap<u32, VideoReceiver> = std::collections::HashMap::new();
    // Outgoing screen share: encoder process + sending thread.
    let mut screen_share: Option<VideoSender> = None;
    // A portal picker runs in its own thread; this receives the chosen stream.
    let mut portal_request: Option<std::sync::mpsc::Receiver<Result<crate::portal::ScreenCastStream, String>>> = None;
    let mut portal_fps: u32 = 30;

    loop {
        // Report outgoing video traffic to the UI (and live tests).
        if let Some(share) = &screen_share {
            let packets = share.sent.swap(0, std::sync::atomic::Ordering::Relaxed);
            if packets > 0 {
                emit(VoiceEvent::VideoSent { packets });
            }
            let dropped = share.dropped.swap(0, std::sync::atomic::Ordering::Relaxed);
            if dropped > 0 {
                emit(VoiceEvent::VideoWaiting { dropped });
            }
        }

        // The portal picker may have finished (or been cancelled).
        let mut pending_encoder: Option<(H264Encoder, u32, u32, u32, &'static str)> = None;
        if let Some(receiver) = portal_request.take() {
            match receiver.try_recv() {
                Ok(Ok(cast)) => {
                    let (width, height) = (cast.width, cast.height);
                    log::info!(
                        "voice: portal picked node {} at {width}x{height}",
                        cast.node_id
                    );
                    match pipewire_encoder(cast, portal_fps, event_tx.clone()) {
                        Ok(encoder) => pending_encoder = Some((encoder, width, height, portal_fps, "screen")),
                        Err(error) => {
                            log::warn!("voice: screen share: {error}");
                            emit(VoiceEvent::ShareError(format!("screen share: {error}")));
                        }
                    }
                }
                Ok(Err(error)) => {
                    // A user cancel lands here too; that is not a failure,
                    // so it gets a log line but no error toast.
                    log::info!("voice: portal: {error}");
                    if !error.contains("cancelled") {
                        emit(VoiceEvent::ShareError(format!("screen share: {error}")));
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => portal_request = Some(receiver),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }
        }

        // Commands.
        loop {
            match commands.try_recv() {
                Ok(VoiceCommand::Disconnect) => {
                    let _ = socket.close(None);
                    return SessionEnd::Disconnected;
                }
                Ok(VoiceCommand::Stop) => {
                    let _ = socket.close(None);
                    return SessionEnd::Stopped;
                }
                Ok(VoiceCommand::SetMute { muted: muted_now }) => {
                    muted.store(muted_now, std::sync::atomic::Ordering::Relaxed);
                }
                Ok(VoiceCommand::SetUserVolume { user_id, volume }) => {
                    user_volumes.insert(user_id, volume.clamp(0.0, 2.0));
                }
                Ok(VoiceCommand::SetDeafened { deafened: now_deafened }) => {
                    deafened = now_deafened;
                }
                Ok(VoiceCommand::SetAgc { enabled }) => {
                    agc_on.store(enabled, std::sync::atomic::Ordering::Relaxed);
                }
                Ok(VoiceCommand::SetNoiseSuppression { enabled }) => {
                    noise_suppression.store(enabled, std::sync::atomic::Ordering::Relaxed);
                }
                Ok(VoiceCommand::SetActivation { threshold }) => {
                    match threshold {
                        Some(value) => {
                            activation_threshold.store(value.clamp(0.0, 1.0).to_bits(), std::sync::atomic::Ordering::Relaxed);
                            activation_on.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        None => activation_on.store(false, std::sync::atomic::Ordering::Relaxed),
                    }
                }
                Ok(VoiceCommand::SetPtt { transmitting }) => {
                    ptt_gate.store(transmitting, std::sync::atomic::Ordering::Relaxed);
                    let speaking = if transmitting && !muted.load(std::sync::atomic::Ordering::Relaxed) { 1 } else { 0 };
                    let _ = send_json(&mut socket, &json!({ "op": 5, "d": { "speaking": speaking, "delay": 0, "ssrc": ssrc } }));
                }
                Ok(VoiceCommand::StartScreenShare { x, y, width, height, fps }) => {
                    if screen_share.is_none() {
                        if udp.is_some() && server_addr.is_some() && secret_key.is_some() {
                            let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0".into());
                            match H264Encoder::spawn(&x11_input(&display, (x, y), (width, height), fps), fps) {
                                Ok(encoder) => pending_encoder = Some((encoder, width, height, fps, "screen")),
                                Err(error) => {
                                    debug!("voice: screen share: {error}");
                                    emit(VoiceEvent::ShareError(format!("screen share: {error}")));
                                }
                            }
                        } else {
                            emit(VoiceEvent::ShareError("screen share: voice connection is not ready".into()));
                        }
                    }
                }
                Ok(VoiceCommand::StartScreenSharePortal { fps }) => {
                    if screen_share.is_none() && portal_request.is_none() {
                        let (sender, receiver) = std::sync::mpsc::channel();
                        // The portal picker blocks until the user chooses.
                        std::thread::spawn(move || {
                            let _ = sender.send(crate::portal::open_screen_cast());
                        });
                        portal_request = Some(receiver);
                        portal_fps = fps;
                    }
                }
                Ok(VoiceCommand::StartCamera { device, fps, height }) => {
                    let height = height.clamp(144, 2160);
                    let width = ((height * 16 / 9) & !1).max(160);
                    // One publish slot: a camera replaces a screen share.
                    screen_share = None;
                    if udp.is_some() && server_addr.is_some() && secret_key.is_some() {
                        match H264Encoder::spawn(&v4l2_input(&device, (width, height), fps), fps) {
                            Ok(encoder) => pending_encoder = Some((encoder, width, height, fps, "video")),
                            Err(error) => {
                                debug!("voice: camera: {error}");
                                emit(VoiceEvent::ShareError(format!("camera: {error}")));
                            }
                        }
                    } else {
                        emit(VoiceEvent::ShareError("camera: voice connection is not ready".into()));
                    }
                }
                Ok(VoiceCommand::StopScreenShare) => screen_share = None,
                Ok(VoiceCommand::Connect { .. }) | Ok(VoiceCommand::StreamConnect { .. }) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return SessionEnd::Stopped,
            }
        }

        // Announce and start sending any freshly created encoder.
        if let Some((encoder, width, height, fps, stream_type)) = pending_encoder {
            if screen_share.is_none() {
                if let (Some(socket_udp), Some(server), Some(key)) =
                    (udp.as_ref(), server_addr, secret_key)
                {
                    if let Ok(send_socket) = socket_udp.try_clone() {
                        let video_ssrc = ssrc.wrapping_add(1);
                        let rtx_ssrc = video_ssrc.wrapping_add(1);
                        let _ = send_json(
                            &mut socket,
                            &json!({
                                "op": 12,
                                "d": {
                                    "audio_ssrc": ssrc,
                                    "video_ssrc": video_ssrc,
                                    "rtx_ssrc": rtx_ssrc,
                                    "streams": [{
                                        "type": stream_type,
                                        "rid": "100",
                                        "ssrc": video_ssrc,
                                        "rtx_ssrc": rtx_ssrc,
                                        "active": true,
                                        "quality": 100,
                                        "max_bitrate": 2_500_000,
                                        "max_framerate": fps,
                                        "max_resolution": { "type": "fixed", "width": width, "height": height },
                                    }],
                                }
                            }),
                        );
                        screen_share = Some(VideoSender::start(
                            send_socket,
                            server,
                            key,
                            video_ssrc,
                            dave.clone(),
                            fps,
                            encoder,
                            event_tx.clone(),
                            stream_type == "video",
                        ));
                    }
                } else {
                    emit(VoiceEvent::ShareError("screen share: voice connection is not ready".into()));
                }
            }
        }

        if let Some(interval) = heartbeat_interval {
            if Instant::now() >= next_heartbeat {
                heartbeat_nonce += 1;
                let payload = json!({ "op": 3, "d": heartbeat_nonce });
                if let Err(error) = send_json(&mut socket, &payload) {
                    return SessionEnd::Error(error);
                }
                next_heartbeat = Instant::now() + interval;
            }
        }

        // Incoming websocket messages (short read timeout keeps audio flowing).
        match socket.read() {
            Ok(WsMessage::Text(text)) => {
                let payload: Value = match serde_json::from_str(&text) {
                    Ok(payload) => payload,
                    Err(error) => {
                        debug!("voice: bad payload {error}");
                        continue;
                    }
                };
                let op = payload.get("op").and_then(|v| v.as_u64()).unwrap_or(0);
                let d = payload.get("d").cloned().unwrap_or(Value::Null);
                match op {
                    8 => {
                        // Hello: start heartbeating and identify.
                        let interval = d.get("heartbeat_interval").and_then(|v| v.as_u64()).unwrap_or(41_250).max(1_000);
                        heartbeat_interval = Some(Duration::from_millis(interval));
                        next_heartbeat = Instant::now() + Duration::from_millis(interval);
                        let mut data = json!({
                            // DM calls identify by channel id instead.
                            "server_id": guild_id.or(channel_id).map(|id| id.to_string()),
                            "channel_id": channel_id.map(|id| id.to_string()),
                            "user_id": user_id.to_string(),
                            "session_id": session_id,
                            "token": token,
                            "max_dave_protocol_version": 1,
                            "video": streams.is_some(),
                        });
                        if let Some(streams) = streams.clone() {
                            data["streams"] = streams;
                        }
                        let identify = json!({ "op": 0, "d": data });
                        if let Err(error) = send_json(&mut socket, &identify) {
                            return SessionEnd::Error(error);
                        }
                    }
                    2 => {
                        // Ready: UDP discovery, then select protocol.
                        ssrc = d.get("ssrc").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                        let ip = d.get("ip").and_then(|v| v.as_str()).unwrap_or_default().to_string();
                        let port = d.get("port").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
                        let modes: Vec<String> = d
                            .get("modes")
                            .and_then(|v| v.as_array())
                            .map(|list| list.iter().filter_map(|m| m.as_str().map(str::to_string)).collect())
                            .unwrap_or_default();
                        if !modes.iter().any(|m| m == "aead_aes256_gcm_rtpsize") {
                            return SessionEnd::Error(format!(
                                "voice server offers no supported encryption mode: {modes:?}"
                            ));
                        }
                        let server = match format!("{ip}:{port}").parse::<SocketAddr>() {
                            Ok(server) => server,
                            Err(error) => return SessionEnd::Error(format!("voice server address: {error}")),
                        };
                        server_addr = Some(server);
                        let bound = match UdpSocket::bind("0.0.0.0:0") {
                            Ok(bound) => bound,
                            Err(error) => return SessionEnd::Error(format!("voice udp bind: {error}")),
                        };
                        if let Err(error) = bound.set_read_timeout(Some(Duration::from_secs(5))) {
                            return SessionEnd::Error(format!("voice udp timeout: {error}"));
                        }
                        let (address, external_port) = match ip_discovery(&bound, server, ssrc) {
                            Ok(found) => found,
                            Err(error) => return SessionEnd::Error(error),
                        };
                        let _ = bound.set_nonblocking(true);
                        udp = Some(bound);
                        let select = json!({
                            "op": 1,
                            "d": {
                                "protocol": "udp",
                                "data": { "address": address, "port": external_port, "mode": "aead_aes256_gcm_rtpsize" }
                            }
                        });
                        if let Err(error) = send_json(&mut socket, &select) {
                            return SessionEnd::Error(error);
                        }
                    }
                    4 => {
                        // Session description: encryption mode + secret key.
                        let mode = d.get("mode").and_then(|v| v.as_str()).unwrap_or_default().to_string();
                        if mode != "aead_aes256_gcm_rtpsize" {
                            return SessionEnd::Error(format!("unsupported voice encryption mode: {mode}"));
                        }
                        let key: Vec<u8> = d
                            .get("secret_key")
                            .and_then(|v| v.as_array())
                            .map(|list| list.iter().filter_map(|b| b.as_u64().map(|b| b as u8)).collect())
                            .unwrap_or_default();
                        if key.len() != 32 {
                            return SessionEnd::Error("voice secret key has the wrong length".into());
                        }
                        let mut key_bytes = [0u8; 32];
                        key_bytes.copy_from_slice(&key);
                        secret_key = Some(key_bytes);
                        video_codec = d.get("video_codec").and_then(|v| v.as_str()).map(|name| {
                            if name.to_ascii_uppercase().contains("VP8") {
                                VideoCodec::Vp8
                            } else {
                                VideoCodec::H264
                            }
                        });
                        // DAVE/E2EE: Discord refuses media without it.
                        dave_version = d
                            .get("dave_protocol_version")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0) as u16;
                        if dave_version > 0 {
                            let channel = channel_id.or(guild_id).unwrap_or(0);
                            match std::num::NonZeroU16::new(dave_version)
                                .ok_or_else(|| "zero DAVE version".to_string())
                                .and_then(|version| {
                                    DaveSession::new(version, user_id, channel, None)
                                        .map_err(|error| format!("DAVE init: {error}"))
                                }) {
                                Ok(mut session) => {
                                    if let Some(external) = external_sender.as_ref() {
                                        if session.set_external_sender(external).is_ok() {
                                            if let Some(message) = dave_key_package(&mut session) {
                                                let _ = socket.send(WsMessage::Binary(message));
                                            }
                                        }
                                    }
                                    *dave.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(session);
                                }
                                Err(error) => debug!("voice: {error}"),
                            }
                        }
                        sink = AudioSink::new(audio_output);
                        if sink.is_none() {
                            debug!("voice: no audio sink (playback device unavailable)");
                        }
                        if streams.is_none() {
                            // Announce speaking state, then start the microphone.
                            let speaking = if ptt_gate.load(std::sync::atomic::Ordering::Relaxed) && !muted.load(std::sync::atomic::Ordering::Relaxed) { 1 } else { 0 };
                            let _ = send_json(&mut socket, &json!({ "op": 5, "d": { "speaking": speaking, "delay": 0, "ssrc": ssrc } }));
                            if let (Some(socket_udp), Some(server)) = (udp.as_ref(), server_addr) {
                                if let Ok(send_socket) = socket_udp.try_clone() {
                                    _microphone = MicSender::start(
                                        send_socket,
                                        server,
                                        key_bytes,
                                        ssrc,
                                        muted.clone(),
                                        ptt_gate.clone(),
                                        activation_on.clone(),
                                        activation_threshold.clone(),
                                        noise_suppression.clone(),
                                        agc_on.clone(),
                                        dave.clone(),
                                        audio_input.map(str::to_string),
                                    );
                                }
                            }
                        }
                        emit(VoiceEvent::Connected { ssrc });
                    }
                    12 => {
                        // Video SSRCs: map audio/video/stream SSRCs to the user.
                        let video_user = d
                            .get("user_id")
                            .and_then(|v| v.as_str())
                            .and_then(|id| id.parse::<u64>().ok());
                        if let Some(video_user) = video_user {
                            for field in ["audio_ssrc", "video_ssrc", "rtx_ssrc"] {
                                if let Some(ssrc) = d.get(field).and_then(|v| v.as_u64()) {
                                    ssrc_users.insert(ssrc as u32, video_user);
                                }
                            }
                            if let Some(streams) = d.get("streams").and_then(|v| v.as_array()) {
                                for stream in streams {
                                    if let Some(ssrc) = stream.get("ssrc").and_then(|v| v.as_u64()) {
                                        ssrc_users.insert(ssrc as u32, video_user);
                                    }
                                }
                            }
                        }
                    }
                    5 => {
                        // Speaking: map the SSRC to its user for decryption.
                        let speaking_ssrc = d.get("ssrc").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                        let speaking_user = d
                            .get("user_id")
                            .and_then(|v| v.as_str())
                            .and_then(|id| id.parse::<u64>().ok());
                        if let Some(speaking_user) = speaking_user {
                            ssrc_users.insert(speaking_ssrc, speaking_user);
                            let speaking = d
                                .get("speaking")
                                .and_then(|value| value.as_u64())
                                .map(|flag| flag > 0)
                                .unwrap_or(true);
                            emit(VoiceEvent::Speaking { user_id: speaking_user, speaking });
                        }
                    }
                    6 => {} // heartbeat ack
                    // DAVE protocol transitions (JSON form).
                    21 => {
                        let transition = d.get("transition_id").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
                        let version = d.get("protocol_version").and_then(|v| v.as_u64()).unwrap_or(dave_version as u64) as u16;
                        dave_trace(format_args!("op21 prepare transition {transition} version {version}"));
                        let mut dave_guard = dave.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        if let Some(session) = dave_guard.as_mut() {
                            if let Err(error) = session.prepare_transition(transition, version) {
                                debug!("voice: DAVE prepare transition: {error}");
                            } else if transition == 0 {
                                let _ = session.execute_transition(0);
                            }
                        }
                    }
                    22 => {
                        let transition = d.get("transition_id").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
                        dave_trace(format_args!("op22 execute transition {transition}"));
                        let mut dave_guard = dave.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        if let Some(session) = dave_guard.as_mut() {
                            if let Err(error) = session.execute_transition(transition) {
                                debug!("voice: DAVE execute transition: {error}");
                            }
                        }
                    }
                    24 => {
                        let epoch = d.get("epoch").and_then(|v| v.as_u64()).unwrap_or(0);
                        let version = d.get("protocol_version").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
                        dave_trace(format_args!("op24 epoch {epoch} version {version}"));
                        if epoch == 1 {
                            dave_version = version;
                            let mut dave_guard = dave.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                            if let Some(session) = dave_guard.as_mut() {
                                if let Some(version) = std::num::NonZeroU16::new(version) {
                                    let channel = channel_id.or(guild_id).unwrap_or(0);
                                    let _ = session.reinit(version, user_id, channel, None);
                                }
                            }
                        }
                    }
                    _ => debug!("voice: unhandled op {op}"),
                }
            }
            Ok(WsMessage::Binary(data)) => {
                // Server DAVE messages: u8 opcode, then payload.
                if !data.is_empty() {
                    let opcode = data[0];
                    let payload = &data[1..];
                    let head: Vec<String> = data[..data.len().min(10)].iter().map(|b| format!("{b:02x}")).collect();
                    dave_trace(format_args!("binary opcode {opcode} payload {} head {}", payload.len(), head.join(" ")));
                    match opcode {
                        25 => {
                            external_sender = Some(payload.to_vec());
                            let mut dave_guard = dave.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                            if let Some(session) = dave_guard.as_mut() {
                                match session.set_external_sender(payload) {
                                    Ok(()) => {
                                        let package = dave_key_package(session);
                                        dave_trace(format_args!(
                                            "external sender ok, key package {:?}",
                                            package.as_ref().map(Vec::len)
                                        ));
                                        if let Some(message) = package {
                                            let _ = socket.send(WsMessage::Binary(message));
                                        }
                                    }
                                    Err(error) => {
                                        dave_trace(format_args!("external sender error {error}"));
                                        debug!("voice: DAVE external sender: {error}");
                                    }
                                }
                            }
                        }
                        27 => {
                            let mut dave_guard = dave.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                            if let Some(session) = dave_guard.as_mut() {
                                let operation = match payload.first() {
                                    Some(1) => ProposalsOperationType::REVOKE,
                                    _ => ProposalsOperationType::APPEND,
                                };
                                let body = payload.get(1..).unwrap_or_default();
                                match session.process_proposals(operation, body, None) {
                                    Ok(Some(commit)) => {
                                        dave_trace(format_args!("proposals -> commit"));
                                        let _ = socket.send(WsMessage::Binary(dave_commit_message(commit)));
                                    }
                                    Ok(None) => dave_trace(format_args!("proposals -> none")),
                                    Err(error) => {
                                        dave_trace(format_args!("proposals error {error}"));
                                        debug!("voice: DAVE proposals: {error}");
                                    }
                                }
                            }
                        }
                        29 => {
                            if payload.len() >= 2 {
                                let transition = u16::from_be_bytes([payload[0], payload[1]]);
                                let mut dave_guard = dave.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                                if let Some(session) = dave_guard.as_mut() {
                                    dave_trace(format_args!("commit ready {}", session.is_ready()));
                                    match session.process_commit(&payload[2..]) {
                                        Ok(true) => {
                                            let _ = session.prepare_transition(transition, dave_version);
                                            let _ = send_json(&mut socket, &json!({ "op": 23, "d": { "transition_id": transition } }));
                                        }
                                        Ok(false) => {}
                                        Err(error) => {
                                            debug!("voice: DAVE commit: {error}");
                                            let _ = send_json(&mut socket, &json!({ "op": 31, "d": { "transition_id": transition } }));
                                        }
                                    }
                                }
                            }
                        }
                        30 => {
                            if payload.len() >= 2 {
                                let transition = u16::from_be_bytes([payload[0], payload[1]]);
                                let mut dave_guard = dave.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                                if let Some(session) = dave_guard.as_mut() {
                                    dave_trace(format_args!("welcome ready {}", session.is_ready()));
                                    match session.process_welcome(&payload[2..], None) {
                                        Ok(()) => {
                                            let _ = session.prepare_transition(transition, dave_version);
                                            let _ = send_json(&mut socket, &json!({ "op": 23, "d": { "transition_id": transition } }));
                                        }
                                        Err(error) => {
                                            debug!("voice: DAVE welcome: {error}");
                                            let _ = send_json(&mut socket, &json!({ "op": 31, "d": { "transition_id": transition } }));
                                        }
                                    }
                                }
                            }
                        }
                        _ => debug!("voice: unhandled DAVE opcode {opcode}"),
                    }
                }
            }
            Ok(WsMessage::Ping(data)) => {
                let _ = socket.send(WsMessage::Pong(data));
            }
            Ok(WsMessage::Close(frame)) => {
                let reason = frame.map(|f| f.reason.to_string()).unwrap_or_default();
                return SessionEnd::Error(format!("voice socket closed: {reason}"));
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(error))
                if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            // The server dropping the connection without a TLS close_notify
            // is a disconnect, not a user-facing error.
            Err(tungstenite::Error::Io(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::UnexpectedEof
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                ) =>
            {
                return SessionEnd::Disconnected;
            }
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                return SessionEnd::Disconnected;
            }
            Err(error) => return SessionEnd::Error(error.to_string()),
        }

        // Audio packets.
        let (Some(socket_udp), Some(key)) = (udp.as_ref(), secret_key) else { continue };
        let mut buffer = [0u8; 1500];
        loop {
            let (len, _) = match socket_udp.recv_from(&mut buffer) {
                Ok(received) => received,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => return SessionEnd::Error(format!("voice udp: {error}")),
            };
            let rtp_ssrc = u32::from_be_bytes([buffer[8], buffer[9], buffer[10], buffer[11]]);
            let payload_type = buffer[1] & 0x7F;
            let marker = buffer[1] & 0x80 != 0;
            let Some(mut opus) = decrypt_packet(&key, &buffer[..len]) else { continue };
            // Discord voice uses payload type 120 for Opus; everything else
            // is a video track when the session negotiated a video codec.
            if payload_type != 120 {
                if let Some(codec) = video_codec {
                    let sender = ssrc_users.get(&rtp_ssrc).copied().unwrap_or(0);
                    let decrypted = {
                        let mut dave_guard = dave.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        match dave_guard.as_mut() {
                            Some(session) if sender != 0 && !session.can_passthrough(sender) => {
                                match session.decrypt(sender, MediaType::VIDEO, &opus) {
                                    Ok(frame) => frame,
                                    Err(error) => {
                                        debug!("voice: DAVE video decrypt: {error}");
                                        continue;
                                    }
                                }
                            }
                            _ => opus,
                        }
                    };
                    let receiver = video_receivers
                        .entry(rtp_ssrc)
                        .or_insert_with(|| VideoReceiver::new(codec));
                    match receiver.push(&decrypted, marker) {
                        Ok(Some(frame)) => emit(VoiceEvent::VideoFrame { user_id: sender, ssrc: rtp_ssrc, frame }),
                        Ok(None) => {}
                        Err(error) => debug!("voice: video decode: {error}"),
                    }
                }
                continue;
            }
            let sender = ssrc_users.get(&rtp_ssrc).copied();
            {
                let mut dave_guard = dave.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(session) = dave_guard.as_mut() {
                    let Some(sender) = sender else { continue };
                    if !session.can_passthrough(sender) {
                        match session.decrypt(sender, MediaType::AUDIO, &opus) {
                            Ok(decrypted) => opus = decrypted,
                            Err(error) => {
                                debug!("voice: DAVE decrypt: {error}");
                                continue;
                            }
                        }
                    }
                }
            }
            if !receiving {
                receiving = true;
                emit(VoiceEvent::Receiving { ssrc });
            }
            if !deafened {
                if let Some(sink) = sink.as_mut() {
                    let gain = sender
                        .and_then(|user| user_volumes.get(&user))
                        .copied()
                        .unwrap_or(1.0);
                    sink.play(&opus, gain);
                }
            }
        }
    }
}

/// `wss://{endpoint}/?v=4`, accepting endpoints that already carry a scheme.
pub fn voice_ws_url(endpoint: &str) -> String {
    let base = if endpoint.starts_with("wss://") || endpoint.starts_with("ws://") {
        endpoint.trim_end_matches('/').to_string()
    } else {
        format!("wss://{}", endpoint.trim_end_matches('/'))
    };
    if base.contains('?') {
        base
    } else {
        format!("{base}/?v={VOICE_GATEWAY_VERSION}")
    }
}

fn connect_socket(url: &str) -> Result<Socket, String> {
    use tungstenite::client::IntoClientRequest;
    let mut request = url.into_client_request().map_err(|e| format!("voice request: {e}"))?;
    request
        .headers_mut()
        .insert("Origin", "https://discord.com".parse().map_err(|_| "bad origin")?);
    request.headers_mut().insert(
        "User-Agent",
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
            .parse()
            .map_err(|_| "bad user agent")?,
    );
    let (socket, _response) = tungstenite::connect(request).map_err(|e| format!("voice connect: {e}"))?;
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

fn send_json(socket: &mut Socket, value: &Value) -> Result<(), String> {
    let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
    socket.send(WsMessage::Text(text.into())).map_err(|e| e.to_string())
}

/// UDP IP discovery: learn the external address the voice server sees.
fn ip_discovery(socket: &UdpSocket, server: SocketAddr, ssrc: u32) -> Result<(String, u16), String> {
    let mut packet = [0u8; 74];
    packet[0..2].copy_from_slice(&1u16.to_be_bytes());
    packet[2..4].copy_from_slice(&70u16.to_be_bytes());
    packet[4..8].copy_from_slice(&ssrc.to_be_bytes());
    // Retry until a 30 s deadline (the socket's 5 s read timeout is just a
    // chunk size): a single lost/slow reply shouldn't kill the session.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        socket
            .send_to(&packet, server)
            .map_err(|e| format!("voice discovery send: {e}"))?;
        let mut reply = [0u8; 74];
        match socket.recv_from(&mut reply) {
            Ok((len, _)) if len >= 74 => {
                let address = String::from_utf8_lossy(&reply[8..72])
                    .trim_end_matches('\0')
                    .to_string();
                let port = u16::from_le_bytes([reply[72], reply[73]]);
                return Ok((address, port));
            }
            Ok(_) => {
                if Instant::now() >= deadline {
                    return Err("voice discovery reply too short".into());
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                if Instant::now() >= deadline {
                    return Err(format!("voice discovery receive: {e}"));
                }
            }
            Err(e) => return Err(format!("voice discovery receive: {e}")),
        }
    }
}

/// Decrypt one RTP packet (AES-256-GCM, `rtpsize` nonce layout): the 12-byte
/// RTP header stays in the clear, the 4-byte nonce is appended at the end and
/// replaces the SSRC in the GCM nonce.
pub fn decrypt_packet(key: &[u8; 32], packet: &[u8]) -> Option<Vec<u8>> {
    if packet.len() < 12 + 4 + 16 {
        return None;
    }
    let cipher = Aes256Gcm::new_from_slice(key).ok()?;
    let counter = &packet[packet.len() - 4..];
    let mut nonce_bytes = [0u8; 12];
    nonce_bytes[..8].copy_from_slice(&packet[..8]);
    nonce_bytes[8..].copy_from_slice(counter);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let body = &packet[12..packet.len() - 4];
    let (ciphertext, tag) = body.split_at(body.len() - 16);
    let mut buffer = ciphertext.to_vec();
    let tag = Tag::from_slice(tag);
    cipher.decrypt_in_place_detached(nonce, b"", &mut buffer, tag).ok()?;
    // The first bytes may be an RTP header extension; the opus payload starts
    // after the fixed header.
    Some(buffer)
}

// ---------------------------------------------------------------- audio

#[repr(C)]
struct OpusDecoder {
    _private: [u8; 0],
}

#[repr(C)]
struct OpusEncoder {
    _private: [u8; 0],
}

#[link(name = "opus")]
extern "C" {
    fn opus_encoder_create(fs: i32, channels: i32, application: i32, error: *mut i32) -> *mut OpusEncoder;
    fn opus_encode(encoder: *mut OpusEncoder, pcm: *const i16, frame_size: i32, data: *mut u8, max_data_bytes: i32) -> i32;
    fn opus_encoder_destroy(encoder: *mut OpusEncoder);
    fn opus_decoder_create(fs: i32, channels: i32, error: *mut i32) -> *mut OpusDecoder;
    fn opus_decode(
        decoder: *mut OpusDecoder,
        data: *const u8,
        len: i32,
        pcm: *mut i16,
        frame_size: i32,
        decode_fec: i32,
    ) -> i32;
    fn opus_decoder_destroy(decoder: *mut OpusDecoder);
}

use crate::pulse::{pa_simple_free, pa_simple_new, pa_simple_read, pa_simple_write, PaChannelMap, PaSampleSpec, PaSimple};


/// Scale PCM samples by a gain factor, clamped to the i16 range.
fn apply_gain(samples: &mut [i16], gain: f32) {
    if gain == 1.0 {
        return;
    }
    for sample in samples.iter_mut() {
        *sample = (*sample as f32 * gain).clamp(-32768.0, 32767.0) as i16;
    }
}

/// Playback of decoded voice audio (48 kHz stereo, 20 ms opus frames).
struct AudioSink {
    decoder: *mut OpusDecoder,
    stream: *mut PaSimple,
}

// The pointers are only touched from the voice worker thread.
unsafe impl Send for AudioSink {}

impl AudioSink {
    /// Create the sink without ever stalling the voice loop:
    /// `pa_simple_new` connects synchronously and can block indefinitely
    /// against a half-dead audio server, which would freeze the whole
    /// session (no heartbeats, no packets). Build it on a helper thread
    /// with a 2 s budget; on timeout we simply have no sink (the helper
    /// drops its stream whenever it eventually finishes).
    fn new(device: Option<&str>) -> Option<Self> {
        let device = device.map(str::to_string);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("wcord-sink".into())
            .spawn(move || {
                let _ = tx.send(Self::build(device.as_deref()));
            })
            .ok()?;
        rx.recv_timeout(Duration::from_secs(2)).ok().flatten()
    }

    fn build(device: Option<&str>) -> Option<Self> {
        unsafe {
            let mut error = 0i32;
            let decoder = opus_decoder_create(48_000, 2, &mut error);
            if decoder.is_null() || error != 0 {
                return None;
            }
            let spec = PaSampleSpec { format: 3 /* S16LE */, rate: 48_000, channels: 2 };
            let mut map = PaChannelMap { channels: 2, map: [0; 32] };
            map.map[0] = 1; // front left
            map.map[1] = 2; // front right
            // A NULL device fails on some PipeWire servers; resolve the default.
            let device = device.map(str::to_string).or_else(crate::devices::default_output);
            let device = device.and_then(|name| std::ffi::CString::new(name).ok());
            let device = device.as_ref().map(|name| name.as_ptr()).unwrap_or(std::ptr::null());
            let stream = pa_simple_new(
                std::ptr::null(),
                b"wcord\0".as_ptr() as *const i8,
                1, // playback
                device,
                b"voice\0".as_ptr() as *const i8,
                &spec,
                &map,
                std::ptr::null(),
                &mut error,
            );
            if stream.is_null() {
                opus_decoder_destroy(decoder);
                return None;
            }
            Some(Self { decoder, stream })
        }
    }

    fn play(&mut self, opus: &[u8], gain: f32) {
        // 120 ms at 48 kHz stereo is the largest opus frame.
        let mut pcm = [0i16; 5_760 * 2];
        unsafe {
            let samples = opus_decode(
                self.decoder,
                opus.as_ptr(),
                opus.len() as i32,
                pcm.as_mut_ptr(),
                5_760,
                0,
            );
            if samples <= 0 {
                debug!("voice: opus decode failed ({samples})");
                return;
            }
            if gain != 1.0 {
                let n = (samples as usize * 2).min(pcm.len());
                apply_gain(&mut pcm[..n], gain);
            }
            let bytes = samples as usize * 2 * 2;
            let mut error = 0i32;
            if pa_simple_write(self.stream, pcm.as_ptr() as *const u8, bytes, &mut error) < 0 {
                debug!("voice: audio write failed ({error})");
            }
        }
    }
}

impl Drop for AudioSink {
    fn drop(&mut self) {
        unsafe {
            opus_decoder_destroy(self.decoder);
            pa_simple_free(self.stream);
        }
    }
}

/// 20 ms of 48 kHz stereo audio: one opus frame.
const FRAME_SAMPLES: usize = 960;

/// Microphone capture, opus encoding and RTP encryption on its own thread.
struct MicSender {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    _handle: Option<std::thread::JoinHandle<()>>,
}

impl MicSender {
    #[allow(clippy::too_many_arguments)]
    fn start(
        socket: UdpSocket,
        server: SocketAddr,
        key: [u8; 32],
        ssrc: u32,
        muted: std::sync::Arc<std::sync::atomic::AtomicBool>,
        ptt_gate: std::sync::Arc<std::sync::atomic::AtomicBool>,
        activation_on: std::sync::Arc<std::sync::atomic::AtomicBool>,
        activation_threshold: std::sync::Arc<std::sync::atomic::AtomicU32>,
        noise_suppression: std::sync::Arc<std::sync::atomic::AtomicBool>,
        agc_on: std::sync::Arc<std::sync::atomic::AtomicBool>,
        dave: SharedDave,
        device: Option<String>,
    ) -> Option<Self> {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_thread = stop.clone();
        let handle = std::thread::Builder::new()
            .name("wcord-mic".into())
            .spawn(move || mic_loop(socket, server, key, ssrc, muted, ptt_gate, activation_on, activation_threshold, noise_suppression, agc_on, dave, stop_thread, device))
            .ok()?;
        Some(Self { stop, _handle: Some(handle) })
    }
}

impl Drop for MicSender {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Loopback decoder turning our own H264 back into small preview frames
/// for the local tile (mirrored for cameras, like a selfie view).
struct PreviewDecoder {
    stdin: std::process::ChildStdin,
    child: std::process::Child,
}

impl PreviewDecoder {
    fn spawn(events: Sender<VoiceEvent>, mirror: bool) -> Option<Self> {
        let vf = if mirror { "scale=320:180,hflip" } else { "scale=320:180" };
        let mut child = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-analyzeduration", "100000", "-probesize", "100000", "-f", "h264", "-i", "pipe:0", "-vf", vf, "-pix_fmt", "rgb24", "-f", "rawvideo", "pipe:1"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let stdin = child.stdin.take()?;
        // Non-blocking: if the preview ffmpeg wedges, writes fail (and
        // the caller drops the preview) instead of stalling the share
        // thread on a full pipe.
        crate::video_tx::set_nonblocking(stdin.as_raw_fd());
        let mut stdout = child.stdout.take()?;
        std::thread::Builder::new()
            .name("wcord-preview".into())
            .spawn(move || {
                use std::io::Read;
                let mut rgb = vec![0u8; 320 * 180 * 3];
                let mut generation: u64 = 0;
                while stdout.read_exact(&mut rgb).is_ok() {
                    let mut rgba = Vec::with_capacity(320 * 180 * 4);
                    for px in rgb.chunks_exact(3) {
                        rgba.extend_from_slice(px);
                        rgba.push(255);
                    }
                    let frame = crate::video::VideoFrame {
                        width: 320,
                        height: 180,
                        rgba: std::sync::Arc::from(rgba),
                        generation,
                    };
                    generation += 1;
                    if events.send(VoiceEvent::LocalVideoFrame { frame }).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self { stdin, child })
    }
}

impl Write for PreviewDecoder {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.stdin.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.stdin.flush()
    }
}

impl Drop for PreviewDecoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Encodes screen frames with ffmpeg and sends them as video RTP.
struct VideoSender {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    sent: std::sync::Arc<std::sync::atomic::AtomicU64>,
    dropped: std::sync::Arc<std::sync::atomic::AtomicU64>,
    _handle: Option<std::thread::JoinHandle<()>>,
}

impl VideoSender {
    #[allow(clippy::too_many_arguments)]
    fn start(
        socket: UdpSocket,
        server: SocketAddr,
        key: [u8; 32],
        ssrc: u32,
        dave: SharedDave,
        fps: u32,
        mut encoder: H264Encoder,
        events: Sender<VoiceEvent>,
        mirror: bool,
    ) -> Self {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = stop.clone();
        let sent = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let sent_by_thread = sent.clone();
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let dropped_by_thread = dropped.clone();
        let handle = std::thread::Builder::new()
            .name("wcord-screen-share".into())
            .spawn(move || {
                use std::io::Write;
                use std::sync::atomic::Ordering;
                // Loopback preview: decode our own H264 back to small
                // RGB frames for the local tile (mirrored for cameras).
                let mut preview = PreviewDecoder::spawn(events, mirror);
                let mut sequence: u16 = 0;
                let mut timestamp: u32 = 0;
                let mut counter: u32 = 0;
                while !stopped.load(Ordering::Relaxed) {
                    // Poll the stop flag while reading: a wedged ffmpeg
                    // must not pin this thread (dropping the encoder,
                    // which kills ffmpeg, is what unsticks everything).
                    let Some(nal) = encoder.next_nal_until(&|| stopped.load(Ordering::Relaxed)) else { break };
                    if let Some(decoder) = preview.as_mut() {
                        let _ = decoder.write_all(&[0, 0, 0, 1]);
                        if decoder.write_all(&nal).is_err() {
                            preview = None;
                        }
                    }
                    let packets = send_video_nal(
                        &socket,
                        server,
                        &key,
                        ssrc,
                        fps,
                        &mut sequence,
                        &mut timestamp,
                        &mut counter,
                        &dave,
                        &nal,
                    );
                    if packets == 0 {
                        dropped_by_thread.fetch_add(1, Ordering::Relaxed);
                    } else {
                        sent_by_thread.fetch_add(packets, Ordering::Relaxed);
                    }
                }
            })
            .ok();
        Self { stop, sent, dropped, _handle: handle }
    }
}

impl Drop for VideoSender {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Capture a portal screen stream and encode it to H264.
///
/// A PipeWire thread pulls I420 frames from the stream and hands them to a
/// writer thread feeding ffmpeg's stdin; the returned encoder yields NALs.
/// Dropping the encoder kills ffmpeg, which cascades the threads to a stop.
fn pipewire_encoder(
    cast: crate::portal::ScreenCastStream,
    fps: u32,
    events: Sender<VoiceEvent>,
) -> Result<H264Encoder, String> {
    let node_id = cast.node_id;
    let width = cast.width.max(2) & !1;
    let height = cast.height.max(2) & !1;
    let mut pipewire = Pipewire::connect_fd(cast.into_fd())?;
    let mut stream = pipewire.video_stream(
        "wcord-screen-capture",
        StreamDirection::Capture,
        Some(node_id),
        VideoFormat { width, height, fps },
    )?;
    // Capture streams start paused; without activation the portal node
    // never delivers frames and the share silently sends nothing.
    if !stream.set_active(true) {
        return Err("pipewire: could not activate the capture stream".into());
    }
    log::info!("voice: screen share capture started (node {node_id}, {width}x{height}@{fps})");
    let (encoder, mut stdin) = H264Encoder::spawn_raw(width, height, fps)?;
    let (frames, incoming) = std::sync::mpsc::sync_channel::<Vec<u8>>(2);
    std::thread::Builder::new()
        .name("wcord-pw-capture".into())
        .spawn(move || {
            let mut last_error: Option<String> = None;
            let mut logged_first_frame = false;
            let started = std::time::Instant::now();
            let mut reported_dead = false;
            loop {
                stream.iterate(20);
                // Surface negotiation errors once instead of spamming, and
                // tell the UI instead of failing silently forever.
                if let Some(error) = stream.error() {
                    if last_error.as_deref() != Some(error.as_str()) {
                        log::warn!("pipewire capture: {error}");
                        if !reported_dead {
                            reported_dead = true;
                            let _ = events.send(VoiceEvent::ShareError(format!("screen share: {error}")));
                        }
                        last_error = Some(error);
                    }
                }
                if !reported_dead && !logged_first_frame && started.elapsed() > std::time::Duration::from_secs(5) {
                    reported_dead = true;
                    log::warn!("pipewire capture: no frames after 5s (state {})", stream.state());
                    let _ = events.send(VoiceEvent::ShareError(
                        "screen share: no frames received from the screen (format negotiation failed?)".into(),
                    ));
                }
                while let Some(frame) = stream.next_frame() {
                    if !logged_first_frame {
                        log::info!("pipewire capture: first frame {} bytes", frame.len());
                        logged_first_frame = true;
                    }
                    match frames.try_send(frame) {
                        Ok(()) => {}
                        // A slow encoder just drops frames.
                        Err(std::sync::mpsc::TrySendError::Full(_)) => {}
                        // The encoder is gone: stop capturing.
                        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => return,
                    }
                }
            }
        })
        .map_err(|error| format!("pipewire capture thread: {error}"))?;
    std::thread::Builder::new()
        .name("wcord-pw-encode".into())
        .spawn(move || {
            for frame in incoming {
                if let Err(error) = stdin.write_all(&frame) {
                    log::debug!("pipewire encode: {error}");
                    break;
                }
            }
        })
        .map_err(|error| format!("pipewire encode thread: {error}"))?;
    Ok(encoder)
}

#[allow(clippy::too_many_arguments)]
/// RMS level of a PCM frame.
fn frame_rms(pcm: &[i16]) -> f64 {
    if pcm.is_empty() {
        return 0.0;
    }
    let energy: f64 = pcm.iter().map(|s| (*s as f64) * (*s as f64)).sum::<f64>() / pcm.len() as f64;
    energy.sqrt()
}

/// Next AGC gain for a frame with the given RMS: nudges the gain
/// toward a 9000 RMS target (square-root step, clamped 0.1..=8).
/// Near-silence leaves the gain unchanged so it never pumps noise up.
fn agc_next_gain(gain: f32, rms: f64) -> f32 {
    if rms < 10.0 {
        return gain;
    }
    let ratio = (9000.0 / rms) as f32;
    (gain * ratio.sqrt()).clamp(0.1, 8.0)
}

/// Run one stereo 20 ms frame (960 samples/channel) through RNNoise:
/// downmix to mono, denoise two 480-sample subframes, write back to
/// both channels. The first processed frame's output is discarded
/// (fade-in artifacts), per the nnnoiseless docs.
fn denoise_stereo_frame(state: &mut Option<Box<nnnoiseless::DenoiseState<'static>>>, pcm: &mut [i16]) {
    let state = state.get_or_insert_with(nnnoiseless::DenoiseState::new);
    let mut input = [0f32; 480];
    let mut output = [0f32; 480];
    for sub in 0..2 {
        for i in 0..480 {
            let index = (sub * 480 + i) * 2;
            if index + 1 >= pcm.len() {
                break;
            }
            let mono = (pcm[index] as i32 + pcm[index + 1] as i32) / 2;
            input[i] = mono as f32 / 32768.0;
        }
        state.process_frame(&mut output, &input);
        for i in 0..480 {
            let index = (sub * 480 + i) * 2;
            if index + 1 >= pcm.len() {
                break;
            }
            let value = (output[i] * 32768.0).clamp(-32768.0, 32767.0) as i16;
            pcm[index] = value;
            pcm[index + 1] = value;
        }
    }
}

/// Whether a frame at `rms` passes a voice-activity threshold
/// (0..=1 sensitivity; 1.0 needs RMS >= 4000, silence never passes
/// unless the threshold is 0).
fn activation_allows(rms: f64, threshold: f32) -> bool {
    let t = threshold.clamp(0.0, 1.0) as f64;
    rms >= t * t * 4000.0
}

fn mic_loop(
    socket: UdpSocket,
    server: SocketAddr,
    key: [u8; 32],
    ssrc: u32,
    muted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ptt_gate: std::sync::Arc<std::sync::atomic::AtomicBool>,
    activation_on: std::sync::Arc<std::sync::atomic::AtomicBool>,
    activation_threshold: std::sync::Arc<std::sync::atomic::AtomicU32>,
    noise_suppression: std::sync::Arc<std::sync::atomic::AtomicBool>,
    agc_on: std::sync::Arc<std::sync::atomic::AtomicBool>,
    dave: SharedDave,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    device: Option<String>,
) {
    use std::sync::atomic::Ordering;
    unsafe {
        let mut error = 0i32;
        // OPUS_APPLICATION_VOIP keeps latency low and tunes for speech.
        let encoder = opus_encoder_create(48_000, 2, 2_048, &mut error);
        if encoder.is_null() || error != 0 {
            log::warn!("voice: opus encoder create failed (error {error}) - microphone will not send");
            return;
        }
        let spec = PaSampleSpec { format: 3 /* S16LE */, rate: 48_000, channels: 2 };
        let mut map = PaChannelMap { channels: 2, map: [0; 32] };
        map.map[0] = 1;
        map.map[1] = 2;
        // A NULL device fails on some PipeWire servers; resolve the default.
        let device = device.or_else(crate::devices::default_input);
        let device_name = device.clone();
        let stream = crate::pulse::pa_simple_new_timeout(
            "wcord",
            2, // record
            device_name.as_deref(),
            "voice-in",
            &spec,
            &map,
            Duration::from_secs(2),
        );
        let Some(stream) = stream else {
            log::warn!(
                "voice: microphone open failed (device {device_name:?}) - others will not hear you"
            );
            opus_encoder_destroy(encoder);
            return;
        };
        log::info!("voice: microphone capturing (device {device_name:?})");
        let mut denoise_state: Option<Box<nnnoiseless::DenoiseState<'static>>> = None;
        let mut agc_gain = 1.0f32;
        let mut pcm = [0i16; FRAME_SAMPLES * 2];
        let mut encoded = [0u8; 4000];
        let mut sequence: u16 = 0;
        let mut timestamp: u32 = 0;
        let mut counter: u32 = 0;
        let mut sent_packets: u64 = 0;
        let mut dave_drops: u64 = 0;
        let mut send_reported = false;
        while !stop.load(Ordering::Relaxed) {
            let mut error = 0i32;
            let bytes = std::mem::size_of_val(&pcm);
            if pa_simple_read(stream, pcm.as_mut_ptr() as *mut u8, bytes, &mut error) < 0 {
                log::warn!("voice: microphone read failed (error {error}) - capture stopped");
                break;
            }
            if muted.load(Ordering::Relaxed) || !ptt_gate.load(Ordering::Relaxed) {
                continue;
            }
            if agc_on.load(Ordering::Relaxed) {
                agc_gain = agc_next_gain(agc_gain, frame_rms(&pcm));
                if (agc_gain - 1.0).abs() > 0.001 {
                    for sample in pcm.iter_mut() {
                        *sample = (*sample as f32 * agc_gain).clamp(-32768.0, 32767.0) as i16;
                    }
                }
            }
            if activation_on.load(Ordering::Relaxed) {
                let threshold = f32::from_bits(activation_threshold.load(Ordering::Relaxed));
                if !activation_allows(frame_rms(&pcm), threshold) {
                    continue;
                }
            }
            if noise_suppression.load(Ordering::Relaxed) {
                denoise_stereo_frame(&mut denoise_state, &mut pcm);
            } else {
                denoise_state = None;
            }
            let len = opus_encode(encoder, pcm.as_ptr(), FRAME_SAMPLES as i32, encoded.as_mut_ptr(), encoded.len() as i32);
            if len <= 0 {
                continue;
            }
            let payload = {
                let mut dave_guard = dave.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                match dave_guard.as_mut() {
                    Some(session) => match session.encrypt_opus(&encoded[..len as usize]) {
                        Ok(encrypted) => encrypted.into_owned(),
                        // Keys are not ready yet: do not send plaintext.
                        // Counted so a never-ready DAVE session is visible
                        // in the log instead of silently swallowing all audio.
                        Err(error) => {
                            dave_drops += 1;
                            if dave_drops == 1 {
                                log::warn!("voice: DAVE not ready, dropping mic audio: {error}");
                            } else if dave_drops % 500 == 0 {
                                log::warn!("voice: DAVE still not ready ({dave_drops} mic packets dropped)");
                            }
                            continue;
                        }
                    },
                    None => encoded[..len as usize].to_vec(),
                }
            };
            let header = rtp_header(sequence, timestamp, ssrc);
            let packet = encrypt_packet(&key, counter, &header, &payload);
            match socket.send_to(&packet, server) {
                Ok(_) => {
                    sent_packets += 1;
                    if sent_packets == 1 {
                        log::info!("voice: microphone sending to {server}");
                    } else if sent_packets % 500 == 0 {
                        log::debug!("voice: microphone sent {sent_packets} packets");
                    }
                }
                Err(error) => {
                    if !send_reported {
                        send_reported = true;
                        log::warn!("voice: microphone send failed: {error}");
                    }
                }
            }
            sequence = sequence.wrapping_add(1);
            timestamp = timestamp.wrapping_add(FRAME_SAMPLES as u32);
            counter = counter.wrapping_add(1);
        }
        pa_simple_free(stream);
        opus_encoder_destroy(encoder);
    }
}

/// DAVE key package message (opcode 26 + serialized KeyPackage).
fn dave_key_package(session: &mut DaveSession) -> Option<Vec<u8>> {
    match session.create_key_package() {
        Ok(package) => {
            let mut message = Vec::with_capacity(package.len() + 1);
            message.push(26);
            message.extend_from_slice(&package);
            Some(message)
        }
        Err(error) => {
            debug!("voice: DAVE key package: {error}");
            None
        }
    }
}

/// DAVE commit/welcome message (opcode 28 + MLSMessage + optional Welcome).
fn dave_commit_message(commit: davey::CommitWelcome) -> Vec<u8> {
    let mut message = Vec::with_capacity(1 + commit.commit.len() + commit.welcome.as_ref().map(Vec::len).unwrap_or(0));
    message.push(28);
    message.extend_from_slice(&commit.commit);
    if let Some(welcome) = commit.welcome {
        message.extend_from_slice(&welcome);
    }
    message
}

fn rtp_header(sequence: u16, timestamp: u32, ssrc: u32) -> [u8; 12] {
    let mut header = [0u8; 12];
    header[0] = 0x80; // version 2
    header[1] = 0x78; // opus
    header[2..4].copy_from_slice(&sequence.to_be_bytes());
    header[4..8].copy_from_slice(&timestamp.to_be_bytes());
    header[8..12].copy_from_slice(&ssrc.to_be_bytes());
    header
}

/// H264 video payload type: video codecs start at 101 and step by 2
/// (H264=101, VP8=103 in the official client's priority order).
pub const H264_PAYLOAD_TYPE: u8 = 101;

/// Largest video RTP payload: stays under the MTU after SRTP and DAVE tags.
pub const MAX_VIDEO_PAYLOAD: usize = 1100;

fn rtp_video_header(sequence: u16, timestamp: u32, ssrc: u32, payload_type: u8, marker: bool) -> [u8; 12] {
    let mut header = rtp_header(sequence, timestamp, ssrc);
    header[1] = (payload_type & 0x7F) | if marker { 0x80 } else { 0 };
    header
}

/// DAVE-encrypt one encoded NAL, packetize it into RTP and send it.
#[allow(clippy::too_many_arguments)]
fn send_video_nal(
    socket: &UdpSocket,
    server: SocketAddr,
    key: &[u8; 32],
    ssrc: u32,
    fps: u32,
    sequence: &mut u16,
    timestamp: &mut u32,
    counter: &mut u32,
    dave: &SharedDave,
    nal: &[u8],
) -> u64 {
    let payloads = H264Payloader.push(nal, MAX_VIDEO_PAYLOAD);
    let last = payloads.len().saturating_sub(1);
    for (index, payload) in payloads.iter().enumerate() {
        let encrypted = {
            let mut guard = dave.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            match guard.as_mut() {
                Some(session) => match session.encrypt(MediaType::VIDEO, Codec::H264, payload) {
                    Ok(encrypted) => encrypted.into_owned(),
                    // Keys are not ready: never send plaintext.
                    Err(_) => return 0,
                },
                None => payload.clone(),
            }
        };
        let header = rtp_video_header(*sequence, *timestamp, ssrc, H264_PAYLOAD_TYPE, index == last);
        let packet = encrypt_packet(key, *counter, &header, &encrypted);
        let _ = socket.send_to(&packet, server);
        *sequence = sequence.wrapping_add(1);
        *counter = counter.wrapping_add(1);
    }
    *timestamp = timestamp.wrapping_add(90_000 / fps.max(1));
    payloads.len() as u64
}

/// Encrypt one outgoing RTP packet (AES-256-GCM, `rtpsize` nonce layout).
pub fn encrypt_packet(key: &[u8; 32], counter: u32, header: &[u8; 12], payload: &[u8]) -> Vec<u8> {
    let cipher = Aes256Gcm::new_from_slice(key).expect("32-byte key");
    let mut nonce_bytes = [0u8; 12];
    nonce_bytes[..8].copy_from_slice(&header[..8]);
    nonce_bytes[8..].copy_from_slice(&counter.to_le_bytes());
    let nonce = Nonce::from_slice(&nonce_bytes);
    let mut buffer = payload.to_vec();
    let tag = cipher.encrypt_in_place_detached(nonce, b"", &mut buffer).expect("encrypt");
    let mut packet = header.to_vec();
    packet.extend_from_slice(&buffer);
    packet.extend_from_slice(&tag);
    packet.extend_from_slice(&counter.to_le_bytes());
    packet
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;

    #[test]
    fn agc_gain_moves_toward_target_and_clamps() {
        // Quiet speech gets louder, loud speech gets quieter.
        assert!(agc_next_gain(1.0, 1000.0) > 1.0);
        assert!(agc_next_gain(1.0, 20_000.0) < 1.0);
        // On-target stays put.
        assert!((agc_next_gain(1.0, 9000.0) - 1.0).abs() < 0.01);
        // Silence never pumps the gain up.
        assert_eq!(agc_next_gain(2.5, 0.0), 2.5);
        assert_eq!(agc_next_gain(2.5, 5.0), 2.5);
        // Clamped to a sane range even after repeated quiet frames.
        let mut gain = 1.0;
        for _ in 0..100 {
            gain = agc_next_gain(gain, 100.0);
        }
        assert!(gain <= 8.0, "gain clamped: {gain}");
        let mut gain = 8.0;
        for _ in 0..100 {
            gain = agc_next_gain(gain, 30_000.0);
        }
        assert!(gain >= 0.1, "gain floor held: {gain}");
    }

    #[test]
    fn denoise_preserves_tone_and_rejects_silence() {
        // A steady 440 Hz tone at healthy level survives RNNoise.
        let mut state: Option<Box<nnnoiseless::DenoiseState<'static>>> = None;
        let mut pcm = [0i16; FRAME_SAMPLES * 2];
        let mut set_tone = |pcm: &mut [i16; FRAME_SAMPLES * 2], phase: f32| {
            for i in 0..FRAME_SAMPLES {
                let t = (phase + i as f32) / 48_000.0;
                let v = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 12_000.0;
                pcm[i * 2] = v as i16;
                pcm[i * 2 + 1] = v as i16;
            }
        };
        set_tone(&mut pcm, 0.0);
        let in_rms = frame_rms(&pcm);
        // Warm up a few frames, then measure the last.
        for step in 1..6 {
            set_tone(&mut pcm, (step * FRAME_SAMPLES) as f32);
            denoise_stereo_frame(&mut state, &mut pcm);
        }
        let out_rms = frame_rms(&pcm);
        assert!(out_rms > in_rms * 0.4, "tone preserved: in {in_rms} out {out_rms}");

        // Silence with a fresh state stays near-silent out.
        let mut fresh: Option<Box<nnnoiseless::DenoiseState<'static>>> = None;
        let mut silent = [0i16; FRAME_SAMPLES * 2];
        for _ in 0..4 {
            denoise_stereo_frame(&mut fresh, &mut silent);
        }
        assert!(frame_rms(&silent) < 50.0, "silence stays silent: {}", frame_rms(&silent));
    }

    #[test]
    fn activation_gate_uses_rms_threshold() {
        assert_eq!(frame_rms(&[0, 0, 0, 0]), 0.0);
        assert!((frame_rms(&[100, -100, 100, -100]) - 100.0).abs() < 0.001);
        assert_eq!(frame_rms(&[]), 0.0);

        // Threshold 0 passes everything, including silence.
        assert!(activation_allows(0.0, 0.0));
        // Mid sensitivity needs RMS >= 1000 (0.5^2 * 4000).
        assert!(!activation_allows(999.0, 0.5));
        assert!(activation_allows(1000.0, 0.5));
        assert!(activation_allows(5000.0, 0.5));
        // Full sensitivity needs RMS >= 4000.
        assert!(!activation_allows(3999.0, 1.0));
        assert!(activation_allows(4000.0, 1.0));
        // Out-of-range thresholds clamp.
        assert!(activation_allows(5000.0, 2.0));
        assert!(!activation_allows(3000.0, 2.0));
    }

    #[test]
    fn preview_decoder_roundtrips_encoded_frames() {
        if std::process::Command::new("ffmpeg").arg("-version").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().is_err() {
            eprintln!("ffmpeg unavailable, skipping preview round-trip");
            return;
        }
        let (tx, rx) = mpsc::channel();
        let input = [
            "-f", "lavfi", "-i", "testsrc=duration=6:size=640x360:rate=30",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>();
        let mut encoder = H264Encoder::spawn(&input, 30).expect("encoder spawns");
        let mut decoder = PreviewDecoder::spawn(tx, true).expect("preview decoder spawns");
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut saw_frame = None;
        while Instant::now() < deadline {
            match encoder.next_nal() {
                Some(nal) => {
                    let _ = decoder.write_all(&[0, 0, 0, 1]);
                    if decoder.write_all(&nal).is_err() {
                        break;
                    }
                }
                None => break,
            }
            if let Ok(VoiceEvent::LocalVideoFrame { frame }) = rx.try_recv() {
                saw_frame = Some(frame);
                break;
            }
        }
        while saw_frame.is_none() && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(VoiceEvent::LocalVideoFrame { frame }) => saw_frame = Some(frame),
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let frame = saw_frame.expect("preview frame decoded from looped-back H264");
        assert_eq!((frame.width, frame.height), (320, 180));
        assert_eq!(frame.rgba.len(), 320 * 180 * 4);
    }

    #[test]
    fn apply_gain_scales_and_clamps() {
        let mut samples = [1000i16, -2000, 20000, -20000];
        apply_gain(&mut samples, 1.0);
        assert_eq!(samples, [1000, -2000, 20000, -20000]);
        apply_gain(&mut samples, 0.5);
        assert_eq!(samples, [500, -1000, 10000, -10000]);
        apply_gain(&mut samples, 2.0);
        assert_eq!(samples, [1000, -2000, 20000, -20000]);
        apply_gain(&mut samples, 4.0);
        assert_eq!(samples, [4000, -8000, 32767, -32768]);
        apply_gain(&mut samples, 0.0);
        assert_eq!(samples, [0, 0, 0, 0]);
    }

    #[test]
    fn voice_url_handles_schemes_and_queries() {
        assert_eq!(voice_ws_url("sfo3-voice-1.discord.gg"), "wss://sfo3-voice-1.discord.gg/?v=4");
        assert_eq!(voice_ws_url("sfo3-voice-1.discord.gg/"), "wss://sfo3-voice-1.discord.gg/?v=4");
        assert_eq!(voice_ws_url("wss://gw.example.com/voice"), "wss://gw.example.com/voice/?v=4");
        assert_eq!(voice_ws_url("wss://gw.example.com/?v=8"), "wss://gw.example.com/?v=8");
    }

    #[test]
    fn rtp_packet_roundtrip() {
        let key = [7u8; 32];
        let opus = b"fake opus payload";
        let packet = encrypt_test_packet(&key, 1234, 0xdead_beef, opus);
        let decrypted = decrypt_packet(&key, &packet).expect("decrypts");
        assert_eq!(decrypted, opus);
        // Wrong key fails authentication.
        assert!(decrypt_packet(&[8u8; 32], &packet).is_none());
    }

    fn encrypt_test_packet(key: &[u8; 32], counter: u32, ssrc: u32, payload: &[u8]) -> Vec<u8> {
        let header = rtp_header(1, 2, ssrc);
        encrypt_packet(key, counter, &header, payload)
    }

    /// Real audio stack check: capture one frame from the default source and
    /// encode it with opus. Opt-in because it needs a microphone.
    #[test]
    #[ignore = "needs an audio server and a microphone"]
    fn mic_capture_and_opus_encode_work() {
        unsafe {
            let mut error = 0i32;
            let encoder = opus_encoder_create(48_000, 2, 2_048, &mut error);
            assert!(!encoder.is_null() && error == 0, "opus encoder: {error}");
            let spec = PaSampleSpec { format: 3, rate: 48_000, channels: 2 };
            let mut map = PaChannelMap { channels: 2, map: [0; 32] };
            map.map[0] = 1;
            map.map[1] = 2;
            let stream = pa_simple_new(
                std::ptr::null(),
                b"wcord\0".as_ptr() as *const i8,
                2,
                crate::devices::default_input()
                    .and_then(|name| std::ffi::CString::new(name).ok())
                    .as_ref()
                    .map(|name| name.as_ptr())
                    .unwrap_or(std::ptr::null()),
                b"voice-test\0".as_ptr() as *const i8,
                &spec,
                &map,
                std::ptr::null(),
                &mut error,
            );
            assert!(!stream.is_null(), "no audio source: {error}");
            let mut pcm = [0i16; FRAME_SAMPLES * 2];
            let read = pa_simple_read(stream, pcm.as_mut_ptr() as *mut u8, std::mem::size_of_val(&pcm), &mut error);
            assert!(read >= 0, "capture failed: {error}");
            let mut encoded = [0u8; 4000];
            let len = opus_encode(encoder, pcm.as_ptr(), FRAME_SAMPLES as i32, encoded.as_mut_ptr(), encoded.len() as i32);
            assert!(len > 0, "encode failed: {len}");
            pa_simple_free(stream);
            opus_encoder_destroy(encoder);
        }
    }

    /// Joins a real voice channel with a live account and checks the voice
    /// gateway handshake. Requires WCORD_TOKEN, WCORD_VOICE_GUILD and
    /// WCORD_VOICE_CHANNEL; it mutes and deafens so no audio is captured or
    /// played, and leaves the channel at the end.
    #[test]
    #[ignore = "joins a real voice channel with a live account"]
    fn live_voice_handshake() {
        use crate::discord::gateway::{GatewayEvent, DEFAULT_GATEWAY_URL, DEFAULT_USER_INTENTS};
        use crate::discord::rest::API_BASE;
        use crate::network::{NetMsg, Network};
        use std::sync::Arc;

        let token = std::env::var("WCORD_TOKEN").expect("WCORD_TOKEN");
        let guild: u64 = std::env::var("WCORD_VOICE_GUILD").expect("WCORD_VOICE_GUILD").parse().unwrap();
        let channel: u64 = std::env::var("WCORD_VOICE_CHANNEL").expect("WCORD_VOICE_CHANNEL").parse().unwrap();

        let network = Network::spawn(Arc::new(|| {}), DEFAULT_GATEWAY_URL.to_string(), API_BASE.to_string(), Some(DEFAULT_USER_INTENTS));
        network.start(&token, "online");
        let deadline = Instant::now() + Duration::from_secs(40);
        let mut session_id = None;
        let mut user_id = None;
        while Instant::now() < deadline {
            for message in network.drain() {
                if let NetMsg::Gateway(GatewayEvent::Ready(ready)) = message {
                    user_id = Some(ready.user.id);
                    session_id = Some(ready.session_id.clone());
                }
            }
            if session_id.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let (user_id, _session_id) = (user_id.expect("READY"), session_id.expect("READY session"));
        eprintln!("ready: user {user_id}");

        network.voice_state(Some(guild), Some(channel), true, true, None);
        let mut voice_session_id = None;
        let mut server = None;
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline && (voice_session_id.is_none() || server.is_none()) {
            for message in network.drain() {
                match message {
                    NetMsg::Gateway(GatewayEvent::VoiceState(voice)) if voice.user_id == user_id => {
                        eprintln!("voice state: session {} channel {:?}", voice.session_id, voice.channel_id);
                        voice_session_id = Some(voice.session_id.clone());
                    }
                    NetMsg::Gateway(GatewayEvent::VoiceServerUpdate { guild_id, token, endpoint }) => {
                        eprintln!("voice server: guild {guild_id:?} endpoint {endpoint:?}");
                        server = Some((endpoint.unwrap_or_default(), token));
                    }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let (endpoint, voice_token) = server.expect("VOICE_SERVER_UPDATE");
        let voice_session_id = voice_session_id.expect("VOICE_STATE_UPDATE");
        network.voice_connect(Some(guild), Some(channel), user_id, &voice_session_id, &endpoint, &voice_token, None, None);

        let deadline = Instant::now() + Duration::from_secs(25);
        let mut connected = false;
        while Instant::now() < deadline {
            for message in network.drain() {
                match message {
                    NetMsg::Voice(VoiceEvent::Connected { ssrc }) => {
                        eprintln!("voice connected, ssrc {ssrc}");
                        connected = true;
                    }
                    NetMsg::Voice(VoiceEvent::Error(error)) => panic!("voice error: {error}"),
                    NetMsg::Voice(other) => eprintln!("voice event: {other:?}"),
                    _ => {}
                }
            }
            if connected {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        network.voice_disconnect();
        network.voice_state(Some(guild), None, true, true, None);
        std::thread::sleep(Duration::from_millis(300));
        assert!(connected, "voice handshake did not complete");
        // Leave the channel before shutting down.
        network.shutdown();
    }

    /// Joins a real voice channel, starts a Go Live stream and opens the
    /// stream media socket. Requires the same env vars as the voice test.
    #[test]
    #[ignore = "starts a real Go Live stream with a live account"]
    fn live_stream_handshake() {
        use crate::discord::gateway::{GatewayEvent, DEFAULT_GATEWAY_URL, DEFAULT_USER_INTENTS};
        use crate::discord::rest::API_BASE;
        use crate::network::{NetMsg, Network};
        use std::sync::Arc;

        let token = std::env::var("WCORD_TOKEN").expect("WCORD_TOKEN");
        let guild: u64 = std::env::var("WCORD_VOICE_GUILD").expect("WCORD_VOICE_GUILD").parse().unwrap();
        let channel: u64 = std::env::var("WCORD_VOICE_CHANNEL").expect("WCORD_VOICE_CHANNEL").parse().unwrap();

        let network = Network::spawn(Arc::new(|| {}), DEFAULT_GATEWAY_URL.to_string(), API_BASE.to_string(), Some(DEFAULT_USER_INTENTS));
        network.start(&token, "online");
        let deadline = Instant::now() + Duration::from_secs(40);
        let (mut user_id, mut session_id) = (None, None);
        while Instant::now() < deadline && session_id.is_none() {
            for message in network.drain() {
                if let NetMsg::Gateway(GatewayEvent::Ready(ready)) = message {
                    user_id = Some(ready.user.id);
                    session_id = Some(ready.session_id.clone());
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let user_id = user_id.expect("READY");

        network.voice_state(Some(guild), Some(channel), true, true, None);
        let (mut voice_session_id, mut server) = (None, None);
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline && (voice_session_id.is_none() || server.is_none()) {
            for message in network.drain() {
                match message {
                    NetMsg::Gateway(GatewayEvent::VoiceState(voice)) if voice.user_id == user_id => {
                        voice_session_id = Some(voice.session_id.clone());
                    }
                    NetMsg::Gateway(GatewayEvent::VoiceServerUpdate { endpoint, token, .. }) => {
                        server = Some((endpoint.unwrap_or_default(), token));
                    }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let (endpoint, voice_token) = server.expect("VOICE_SERVER_UPDATE");
        let voice_session_id = voice_session_id.expect("VOICE_STATE_UPDATE");
        network.voice_connect(Some(guild), Some(channel), user_id, &voice_session_id, &endpoint, &voice_token, None, None);

        // Wait for the voice socket, then start the stream.
        let deadline = Instant::now() + Duration::from_secs(25);
        let mut voice_connected = false;
        while Instant::now() < deadline && !voice_connected {
            for message in network.drain() {
                match message {
                    NetMsg::Voice(VoiceEvent::Connected { ssrc }) => {
                        eprintln!("voice connected, ssrc {ssrc}");
                        voice_connected = true;
                    }
                    NetMsg::Voice(VoiceEvent::Error(error)) => panic!("voice error: {error}"),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(voice_connected, "voice handshake did not complete");
        network.stream_create(Some(guild), channel);

        let (mut stream_key, mut stream_server) = (None, None);
        let mut rtc_ids: Option<(Option<u64>, Option<u64>)> = None;
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline && (stream_key.is_none() || stream_server.is_none()) {
            for message in network.drain() {
                match message {
                    NetMsg::Gateway(GatewayEvent::StreamCreate(stream)) => {
                        eprintln!(
                            "stream created: {} rtc server {:?} rtc channel {:?}",
                            stream.stream_key, stream.rtc_server_id, stream.rtc_channel_id
                        );
                        stream_key = Some(stream.stream_key.clone());
                        rtc_ids = Some((stream.rtc_server_id, stream.rtc_channel_id));
                    }
                    NetMsg::Gateway(GatewayEvent::StreamServerUpdate { stream_key, endpoint, token }) => {
                        eprintln!("stream server: {stream_key} endpoint {endpoint}");
                        stream_server = Some((endpoint, token));
                    }
                    NetMsg::Gateway(GatewayEvent::StreamDelete { stream_key, .. }) => {
                        panic!("stream was deleted: {stream_key}");
                    }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let stream_key = stream_key.expect("STREAM_CREATE");
        let (stream_endpoint, stream_token) = stream_server.expect("STREAM_SERVER_UPDATE");
        // The stream RTC connection identifies with the stream's own
        // server/channel ids, not the voice channel's.
        let (rtc_server, rtc_channel) = rtc_ids.expect("STREAM_CREATE ids");
        network.stream_connect(
            stream_key.clone(),
            Some(rtc_server.unwrap_or(guild)),
            rtc_channel.unwrap_or(channel),
            user_id,
            &voice_session_id,
            &stream_endpoint,
            &stream_token,
        );

        // The stream worker emits its own Connecting/Connected on the shared
        // voice event channel; wait for the second Connected.
        let deadline = Instant::now() + Duration::from_secs(25);
        let mut stream_connected = false;
        while Instant::now() < deadline && !stream_connected {
            for message in network.drain() {
                match message {
                    NetMsg::Voice(VoiceEvent::Connected { ssrc }) => {
                        eprintln!("stream socket connected, ssrc {ssrc}");
                        stream_connected = true;
                    }
                    NetMsg::Voice(VoiceEvent::Error(error)) => panic!("stream error: {error}"),
                    NetMsg::Voice(other) => eprintln!("stream event: {other:?}"),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        network.stream_delete(stream_key.clone());
        network.stream_disconnect();
        network.voice_disconnect();
        network.voice_state(Some(guild), None, true, true, None);
        std::thread::sleep(Duration::from_millis(300));
        network.shutdown();
        assert!(stream_connected, "stream media handshake did not complete");
    }

    /// Joins a real voice channel and checks that the screen-share sender
    /// emits encrypted video packets. Requires the same env vars as the
    /// voice test; captures the local X11 display.
    #[test]
    #[ignore = "shares the screen in a real voice channel with a live account"]
    fn live_screen_share_sends_video() {
        use crate::discord::gateway::{GatewayEvent, DEFAULT_GATEWAY_URL, DEFAULT_USER_INTENTS};
        use crate::discord::rest::API_BASE;
        use crate::network::{NetMsg, Network};
        use std::sync::Arc;

        let token = std::env::var("WCORD_TOKEN").expect("WCORD_TOKEN");
        let guild: u64 = std::env::var("WCORD_VOICE_GUILD").expect("WCORD_VOICE_GUILD").parse().unwrap();
        let channel: u64 = std::env::var("WCORD_VOICE_CHANNEL").expect("WCORD_VOICE_CHANNEL").parse().unwrap();

        let network = Network::spawn(Arc::new(|| {}), DEFAULT_GATEWAY_URL.to_string(), API_BASE.to_string(), Some(DEFAULT_USER_INTENTS));
        network.start(&token, "online");
        let deadline = Instant::now() + Duration::from_secs(40);
        let (mut user_id, mut session_id) = (None, None);
        while Instant::now() < deadline && session_id.is_none() {
            for message in network.drain() {
                if let NetMsg::Gateway(GatewayEvent::Ready(ready)) = message {
                    user_id = Some(ready.user.id);
                    session_id = Some(ready.session_id.clone());
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let user_id = user_id.expect("READY");

        network.voice_state(Some(guild), Some(channel), true, true, None);
        let (mut voice_session_id, mut server) = (None, None);
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline && (voice_session_id.is_none() || server.is_none()) {
            for message in network.drain() {
                match message {
                    NetMsg::Gateway(GatewayEvent::VoiceState(voice)) if voice.user_id == user_id => {
                        voice_session_id = Some(voice.session_id.clone());
                    }
                    NetMsg::Gateway(GatewayEvent::VoiceServerUpdate { endpoint, token, .. }) => {
                        server = Some((endpoint.unwrap_or_default(), token));
                    }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let (endpoint, voice_token) = server.expect("VOICE_SERVER_UPDATE");
        let voice_session_id = voice_session_id.expect("VOICE_STATE_UPDATE");
        network.voice_connect(Some(guild), Some(channel), user_id, &voice_session_id, &endpoint, &voice_token, None, None);

        let deadline = Instant::now() + Duration::from_secs(25);
        let mut connected = false;
        while Instant::now() < deadline && !connected {
            for message in network.drain() {
                match message {
                    NetMsg::Voice(VoiceEvent::Connected { ssrc }) => {
                        eprintln!("voice connected, ssrc {ssrc}");
                        connected = true;
                    }
                    NetMsg::Voice(VoiceEvent::Error(error)) => panic!("voice error: {error}"),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(connected, "voice handshake did not complete");

        network.start_screen_share(0, 0, 640, 480, 15);
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut packets = 0u64;
        let mut waiting = 0u64;
        while Instant::now() < deadline && packets == 0 && waiting == 0 {
            for message in network.drain() {
                match message {
                    NetMsg::Voice(VoiceEvent::VideoSent { packets: sent }) => {
                        eprintln!("screen-share packets sent: {sent}");
                        packets += sent;
                    }
                    NetMsg::Voice(VoiceEvent::VideoWaiting { dropped }) => {
                        eprintln!("screen-share frames waiting for DAVE keys: {dropped}");
                        waiting += dropped;
                    }
                    NetMsg::Voice(VoiceEvent::Error(error)) => panic!("voice error: {error}"),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        network.stop_screen_share();
        network.voice_disconnect();
        network.voice_state(Some(guild), None, true, true, None);
        std::thread::sleep(Duration::from_millis(300));
        network.shutdown();
        // With a second participant in the channel DAVE keys become ready and
        // packets flow; alone the pipeline is proven by frames waiting on keys.
        assert!(
            packets > 0 || waiting > 0,
            "screen-share pipeline produced neither packets nor waiting frames"
        );
    }

    /// Full handshake against a mock voice gateway and UDP socket. With
    /// `streams` set it runs as a Go Live media connection instead of voice.
    ///
    /// Serialized: these spawn several timed threads and flake under
    /// parallel test load (5-10 s deadlines expire while the runner is busy).
    fn mock_handshake(streams: Option<Value>) {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // UDP: discovery reply, then one audio packet.
        let udp_server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let udp_port = udp_server.local_addr().unwrap().port();
        let secret = [3u8; 32];
        let udp_thread = std::thread::spawn(move || {
            let mut buffer = [0u8; 1500];
            let (len, from) = udp_server.recv_from(&mut buffer).unwrap();
            assert_eq!(len, 74);
            assert_eq!(&buffer[0..2], &1u16.to_be_bytes());
            // Reply with the client's own address.
            let mut reply = [0u8; 74];
            reply[0..2].copy_from_slice(&2u16.to_be_bytes());
            reply[2..4].copy_from_slice(&70u16.to_be_bytes());
            let address = from.ip().to_string();
            reply[8..8 + address.len()].copy_from_slice(address.as_bytes());
            reply[72..74].copy_from_slice(&from.port().to_le_bytes());
            udp_server.send_to(&reply, from).unwrap();
            // One encrypted RTP packet with an opus frame.
            let packet = encrypt_test_packet(&secret, 1, 42, b"opus");
            std::thread::sleep(Duration::from_millis(400));
            let _ = udp_server.send_to(&packet, from);
            // Keep the socket alive until the client is done.
            std::thread::sleep(Duration::from_secs(3));
        });

        // Voice websocket.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let ws_port = listener.local_addr().unwrap().port();
        let streams_for_ws = streams.clone();
        let ws_thread = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            let send = |ws: &mut WebSocket<std::net::TcpStream>, value: Value| {
                ws.send(WsMessage::Text(value.to_string().into())).unwrap()
            };
            let read = |ws: &mut WebSocket<std::net::TcpStream>| loop {
                match ws.read().unwrap() {
                    WsMessage::Text(text) => return serde_json::from_str::<Value>(&text).unwrap(),
                    _ => {}
                }
            };
            send(&mut ws, json!({ "op": 8, "d": { "heartbeat_interval": 60_000 } }));
            let identify = read(&mut ws);
            assert_eq!(identify["op"], 0);
            assert_eq!(identify["d"]["server_id"], "10");
            assert_eq!(identify["d"]["session_id"], "sess");
            assert_eq!(identify["d"]["token"], "vtoken");
            match &streams_for_ws {
                Some(expected) => {
                    assert_eq!(&identify["d"]["streams"], expected);
                    assert_eq!(identify["d"]["video"], true);
                }
                None => {
                    assert!(identify["d"].get("streams").is_none());
                    assert_eq!(identify["d"]["video"], false);
                }
            }
            send(
                &mut ws,
                json!({ "op": 2, "d": { "ssrc": 42, "ip": "127.0.0.1", "port": udp_port, "modes": ["aead_aes256_gcm_rtpsize"] } }),
            );
            let select = read(&mut ws);
            assert_eq!(select["op"], 1);
            assert_eq!(select["d"]["data"]["mode"], "aead_aes256_gcm_rtpsize");
            send(
                &mut ws,
                json!({ "op": 4, "d": { "mode": "aead_aes256_gcm_rtpsize", "secret_key": secret.to_vec() } }),
            );
            // Sit until the client disconnects, recording what it sent.
            let mut ops = Vec::new();
            loop {
                match ws.read() {
                    Ok(WsMessage::Text(text)) => {
                        let value: Value = serde_json::from_str(&text).unwrap();
                        ops.push(value["op"].as_u64().unwrap_or(0));
                    }
                    Ok(WsMessage::Close(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            ops
        });

        let (command_tx, commands) = mpsc::channel();
        let (event_tx, events) = mpsc::channel();
        let events_for_client = event_tx.clone();
        let events_for_session = event_tx.clone();
        let streams_for_client = streams.clone();
        let client = std::thread::spawn(move || {
            let emit = move |event: VoiceEvent| {
                let _ = events_for_client.send(event);
            };
            voice_session(
                &commands,
                &emit,
                events_for_session,
                Some(10),
                Some(11),
                1,
                "sess",
                &format!("ws://127.0.0.1:{ws_port}"),
                "vtoken",
                streams_for_client,
                None,
                None,
            )
        });

        // Wait for the receiving event (audio packet decrypted).
        let mut received = false;
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            match events.recv_timeout(Duration::from_millis(500)) {
                Ok(VoiceEvent::Receiving { ssrc }) => {
                    assert_eq!(ssrc, 42);
                    received = true;
                    break;
                }
                Ok(VoiceEvent::Error(error)) => panic!("voice error: {error}"),
                Ok(_) => {}
                Err(_) => {}
            }
        }
        assert!(received, "client never decrypted an audio packet");
        let _ = command_tx.send(VoiceCommand::Disconnect);
        let end = client.join().unwrap();
        assert!(matches!(end, SessionEnd::Disconnected), "unexpected end");
        let ops = ws_thread.join().unwrap();
        let _ = udp_thread.join();
        if streams.is_some() {
            assert!(!ops.contains(&5), "a stream connection must not open the microphone");
        } else {
            assert!(ops.contains(&5), "voice announces its speaking SSRC");
        }
    }

    #[test]
    fn voice_handshake_against_mock_server() {
        mock_handshake(None);
    }

    #[test]
    fn stream_handshake_identifies_with_video_parameters() {
        mock_handshake(Some(json!([{ "type": "screen", "rid": "100", "quality": 100 }])));
    }

    #[test]
    fn video_nal_is_packetized_and_encrypted() {
        use crate::rtp_video::H264Depacketizer;

        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        receiver.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let server = receiver.local_addr().unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        let key = [5u8; 32];
        let dave: SharedDave = std::sync::Arc::new(std::sync::Mutex::new(None));

        // An IDR NAL large enough to need FU-A fragmentation.
        let mut nal = vec![0x65];
        nal.extend((0..2500).map(|i| (i % 251) as u8));
        let (mut sequence, mut timestamp, mut counter) = (7u16, 1234u32, 9u32);
        send_video_nal(
            &sender,
            server,
            &key,
            99,
            30,
            &mut sequence,
            &mut timestamp,
            &mut counter,
            &dave,
            &nal,
        );

        let mut depacketizer = H264Depacketizer::default();
        let mut frame = None;
        let mut packets = 0;
        while packets < 3 {
            let mut buffer = [0u8; 1500];
            let (len, _) = receiver.recv_from(&mut buffer).unwrap();
            let packet = &buffer[..len];
            assert_eq!(u32::from_be_bytes([packet[8], packet[9], packet[10], packet[11]]), 99);
            assert_eq!(packet[1] & 0x7F, H264_PAYLOAD_TYPE);
            let marker = packet[1] & 0x80 != 0;
            let decrypted = decrypt_packet(&key, packet).unwrap();
            frame = depacketizer.push(&decrypted, marker);
            packets += 1;
        }
        let mut expected = vec![0, 0, 0, 1];
        expected.extend_from_slice(&nal);
        assert_eq!(frame, Some(expected));
        assert_eq!(sequence, 10);
        assert_eq!(timestamp, 1234 + 3000);
    }
}
