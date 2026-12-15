//! Threading glue: one WebSocket thread + one REST thread, both talking to
//! the UI through channels. The UI is woken with a `waker` callback instead
//! of polling, which keeps idle CPU usage near zero.

use crate::discord::gateway::{self, GatewayCommand, GatewayEvent};
use crate::discord::model::Snowflake;
use crate::discord::login::{self, LoginCommand, LoginEvent};
use crate::discord::qr_login::{self, QrCommand, QrEvent};
use crate::discord::rest::{self, RestCommand, RestEvent, RestOutcome, RestRequest};
use crate::discord::voice::{self, VoiceCommand, VoiceEvent};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

/// A cheap "wake the UI thread" callback (usually an EventLoopProxy).
pub type Waker = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug)]
pub enum NetMsg {
    Gateway(GatewayEvent),
    Rest { id: u64, outcome: RestOutcome },
    Qr(QrEvent),
    Auth(LoginEvent),
    Voice(VoiceEvent),
    RateLimited { retry_after: f64 },
    Log(String),
    /// A newer GitHub release is available.
    UpdateAvailable(crate::update::UpdateInfo),
    /// The update check ran: already on the newest release.
    UpdateUpToDate,
    /// Update check/download failed (message is user-readable).
    UpdateFailed(String),
    /// A verified new binary is downloaded and ready to swap in.
    UpdateDownloaded(std::path::PathBuf),
}

pub struct Network {
    gateway_tx: Sender<GatewayCommand>,
    rest_tx: Sender<RestCommand>,
    qr_tx: Sender<QrCommand>,
    auth_tx: Sender<LoginCommand>,
    voice_tx: Sender<VoiceCommand>,
    stream_tx: Sender<VoiceCommand>,
    gateway_rx: Receiver<GatewayEvent>,
    rest_rx: Receiver<RestEvent>,
    qr_rx: Receiver<QrEvent>,
    auth_rx: Receiver<LoginEvent>,
    voice_rx: Receiver<VoiceEvent>,
    update_tx: Sender<NetMsg>,
    update_rx: Receiver<NetMsg>,
    waker: Waker,
    update_in_flight: Arc<std::sync::atomic::AtomicBool>,
    handles: Vec<JoinHandle<()>>,
}

impl Network {
    pub fn spawn(waker: Waker, gateway_url: String, api_base: String, intents: Option<u64>) -> Self {
        let (gateway_tx, gateway_cmds) = mpsc::channel();
        let (gateway_events, gateway_rx) = mpsc::channel();
        let (rest_tx, rest_cmds) = mpsc::channel();
        let (rest_events, rest_rx) = mpsc::channel();
        let (qr_tx, qr_cmds) = mpsc::channel();
        let (qr_events, qr_rx) = mpsc::channel();
        let (auth_tx, auth_cmds) = mpsc::channel();
        let (auth_events, auth_rx) = mpsc::channel();
        let (voice_tx, voice_cmds) = mpsc::channel();
        let (voice_events, voice_rx) = mpsc::channel();
        let (stream_tx, stream_cmds) = mpsc::channel();
        let stream_events = voice_events.clone();
        let (update_tx, update_rx) = mpsc::channel::<NetMsg>();

        let waker_gw = waker.clone();
        let gateway_handle = std::thread::Builder::new()
            .name("wcord-gateway".into())
            .spawn(move || gateway::run_gateway(gateway_cmds, gateway_events, waker_gw, gateway_url, intents))
            .expect("spawn gateway thread");

        let waker_rest = waker.clone();
        let rest_api_base = api_base.clone();
        let rest_handle = std::thread::Builder::new()
            .name("wcord-rest".into())
            .spawn(move || rest::run_rest(rest_cmds, rest_events, waker_rest, rest_api_base, None))
            .expect("spawn rest thread");

        let qr_api_base = api_base.clone();
        let waker_qr = waker.clone();
        let qr_handle = std::thread::Builder::new()
            .name("wcord-qr-login".into())
            .spawn(move || qr_login::run_qr_login(qr_cmds, qr_events, waker_qr, qr_api_base))
            .expect("spawn qr login thread");

        let waker_auth = waker.clone();
        let auth_handle = std::thread::Builder::new()
            .name("wcord-login".into())
            .spawn(move || login::run_login(auth_cmds, auth_events, waker_auth, api_base))
            .expect("spawn login thread");

        let waker_voice = waker.clone();
        let voice_handle = std::thread::Builder::new()
            .name("wcord-voice".into())
            .spawn(move || voice::run_voice(voice_cmds, voice_events, waker_voice))
            .expect("spawn voice thread");

        let waker_stream = waker.clone();
        let stream_handle = std::thread::Builder::new()
            .name("wcord-stream".into())
            .spawn(move || voice::run_stream(stream_cmds, stream_events, waker_stream))
            .expect("spawn stream thread");

        Self {
            gateway_tx,
            rest_tx,
            qr_tx,
            auth_tx,
            voice_tx,
            stream_tx,
            gateway_rx,
            rest_rx,
            qr_rx,
            auth_rx,
            voice_rx,
            update_tx,
            update_rx,
            waker,
            update_in_flight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            handles: vec![gateway_handle, rest_handle, qr_handle, auth_handle, voice_handle, stream_handle],
        }
    }

    /// Check GitHub Releases for a newer wcord (one-shot thread; result
    /// arrives as `NetMsg::UpdateAvailable`/`UpdateUpToDate`/`UpdateFailed`).
    pub fn check_for_updates(&self) {
        use std::sync::atomic::Ordering;
        if self.update_in_flight.swap(true, Ordering::Relaxed) {
            return;
        }
        let tx = self.update_tx.clone();
        let waker = self.waker.clone();
        let flag = self.update_in_flight.clone();
        std::thread::Builder::new()
            .name("wcord-update-check".into())
            .spawn(move || {
                let msg = match crate::update::check_for_update(crate::update::VERSION, &crate::update::repo()) {
                    Ok(Some(info)) => NetMsg::UpdateAvailable(info),
                    Ok(None) => NetMsg::UpdateUpToDate,
                    Err(error) => NetMsg::UpdateFailed(error),
                };
                flag.store(false, Ordering::Relaxed);
                let _ = tx.send(msg);
                waker();
            })
            .ok();
    }

    /// Download and verify a release binary (one-shot thread; result
    /// arrives as `NetMsg::UpdateDownloaded`/`UpdateFailed`).
    pub fn download_update(&self, info: crate::update::UpdateInfo) {
        use std::sync::atomic::Ordering;
        if self.update_in_flight.swap(true, Ordering::Relaxed) {
            return;
        }
        let tx = self.update_tx.clone();
        let waker = self.waker.clone();
        let flag = self.update_in_flight.clone();
        std::thread::Builder::new()
            .name("wcord-update-download".into())
            .spawn(move || {
                let dest = std::env::temp_dir().join(format!("wcord-update-{}-{}.bin", std::process::id(), info.version));
                let msg = match crate::update::download_update(&info, &dest)
                    .and_then(|path| crate::update::verify_binary(&path, &info.version).map(|()| path))
                {
                    Ok(path) => NetMsg::UpdateDownloaded(path),
                    Err(error) => {
                        let _ = std::fs::remove_file(&dest);
                        NetMsg::UpdateFailed(error)
                    }
                };
                flag.store(false, Ordering::Relaxed);
                let _ = tx.send(msg);
                waker();
            })
            .ok();
    }

    pub fn start(&self, token: &str, status: &str) {
        let _ = self.rest_tx.send(RestCommand::SetToken(Some(token.to_string())));
        let _ = self.gateway_tx.send(GatewayCommand::Start {
            token: token.to_string(),
            status: status.to_string(),
        });
    }

    pub fn set_token(&self, token: Option<&str>) {
        let _ = self.rest_tx.send(RestCommand::SetToken(token.map(str::to_string)));
    }

    pub fn stop(&self) {
        let _ = self.gateway_tx.send(GatewayCommand::Stop);
        let _ = self.rest_tx.send(RestCommand::SetToken(None));
    }

    pub fn set_presence(&self, status: &str) {
        let _ = self.gateway_tx.send(GatewayCommand::Presence { status: status.to_string() });
    }

    /// Set presence with a custom status text (empty clears it).
    pub fn set_presence_custom(&self, status: &str, custom_status: &str) {
        let _ = self.gateway_tx.send(GatewayCommand::PresenceCustom {
            status: status.to_string(),
            custom_status: custom_status.to_string(),
        });
    }

    pub fn rest(&self, id: u64, request: RestRequest) {
        let _ = self.rest_tx.send(RestCommand::Request { id, request });
    }

    /// Begin the QR login flow (opens a remote-auth websocket).
    pub fn start_qr(&self) {
        let _ = self.qr_tx.send(QrCommand::Start);
    }

    pub fn cancel_qr(&self) {
        let _ = self.qr_tx.send(QrCommand::Cancel);
    }

    /// Start a native email + password login.
    pub fn start_password_login(&self, email: &str, password: &str) {
        let _ = self.auth_tx.send(LoginCommand::Password {
            email: email.to_string(),
            password: password.to_string(),
        });
    }

    /// Answer an MFA challenge from a previous login attempt.
    /// Start a voice connection (after VOICE_SERVER_UPDATE + VOICE_STATE_UPDATE).
    #[allow(clippy::too_many_arguments)]
    pub fn voice_connect(
        &self,
        guild_id: Option<u64>,
        channel_id: Option<u64>,
        user_id: u64,
        session_id: &str,
        endpoint: &str,
        token: &str,
        audio_output: Option<String>,
        audio_input: Option<String>,
    ) {
        let _ = self.voice_tx.send(VoiceCommand::Connect {
            guild_id,
            channel_id,
            user_id,
            session_id: session_id.to_string(),
            endpoint: endpoint.to_string(),
            token: token.to_string(),
            audio_output,
            audio_input,
        });
    }

    /// Join/leave a voice channel (gateway op 4). `request_to_speak`:
    /// None leaves the stage request untouched, Some(None) cancels it,
    /// Some(Some(iso)) requests to speak (stage channels).
    pub fn voice_state(&self, guild_id: Option<u64>, channel_id: Option<u64>, self_mute: bool, self_deaf: bool, request_to_speak: Option<Option<String>>) {
        let _ = self.gateway_tx.send(crate::discord::gateway::GatewayCommand::VoiceState {
            guild_id,
            channel_id,
            self_mute,
            self_deaf,
            request_to_speak,
        });
    }

    /// Start a Go Live stream in a voice channel (gateway op 18).
    pub fn stream_create(&self, guild_id: Option<u64>, channel_id: u64) {
        let _ = self.gateway_tx.send(crate::discord::gateway::GatewayCommand::StreamCreate {
            guild_id,
            channel_id,
        });
    }

    /// Stop a Go Live stream (gateway op 19).
    pub fn stream_delete(&self, stream_key: String) {
        let _ = self.gateway_tx.send(crate::discord::gateway::GatewayCommand::StreamDelete { stream_key });
    }

    /// Join a Go Live stream's media server after `STREAM_SERVER_UPDATE`.
    #[allow(clippy::too_many_arguments)]
    pub fn stream_connect(
        &self,
        stream_key: String,
        guild_id: Option<u64>,
        channel_id: u64,
        user_id: u64,
        session_id: &str,
        endpoint: &str,
        token: &str,
    ) {
        let _ = self.stream_tx.send(VoiceCommand::StreamConnect {
            stream_key,
            guild_id,
            channel_id,
            user_id,
            session_id: session_id.to_string(),
            endpoint: endpoint.to_string(),
            token: token.to_string(),
        });
    }

    /// Start sharing the screen in the current voice connection.
    pub fn start_screen_share(&self, x: i32, y: i32, width: u32, height: u32, fps: u32) {
        let _ = self.voice_tx.send(VoiceCommand::StartScreenShare { x, y, width, height, fps });
    }

    /// Share through the desktop portal's system screen picker (PipeWire).
    pub fn start_screen_share_portal(&self, fps: u32) {
        let _ = self.voice_tx.send(VoiceCommand::StartScreenSharePortal { fps });
    }

    /// Stop sharing the screen.
    pub fn stop_screen_share(&self) {
        let _ = self.voice_tx.send(VoiceCommand::StopScreenShare);
    }

    /// Deafen locally: incoming audio is not played while true.
    pub fn set_deafened(&self, deafened: bool) {
        let _ = self.voice_tx.send(VoiceCommand::SetDeafened { deafened });
    }

    /// Set one user's playback volume multiplier (1.0 = unchanged).
    pub fn set_user_volume(&self, user_id: Snowflake, volume: f32) {
        let _ = self.voice_tx.send(VoiceCommand::SetUserVolume { user_id, volume });
    }

    /// Publish a V4L2 camera as the video track (replaces any share).
    pub fn start_camera(&self, device: String, fps: u32, height: u32) {
        let _ = self.voice_tx.send(VoiceCommand::StartCamera { device, fps, height });
    }

    /// Watch a Go Live stream (gateway op 20).
    pub fn stream_watch(&self, stream_key: String) {
        let _ = self.gateway_tx.send(GatewayCommand::StreamWatch { stream_key });
    }

    /// Leave the Go Live stream's media server.
    pub fn stream_disconnect(&self) {
        let _ = self.stream_tx.send(VoiceCommand::Disconnect);
    }

    pub fn voice_disconnect(&self) {
        let _ = self.voice_tx.send(VoiceCommand::Disconnect);
    }

    /// Mute or unmute the microphone in the voice worker.
    pub fn voice_set_mute(&self, muted: bool) {
        let _ = self.voice_tx.send(VoiceCommand::SetMute { muted });
    }

    /// Push-to-talk gate for the voice worker.
    pub fn voice_set_ptt(&self, transmitting: bool) {
        let _ = self.voice_tx.send(VoiceCommand::SetPtt { transmitting });
    }

    /// Voice-activity gate for the voice worker.
    pub fn voice_set_activation(&self, threshold: Option<f32>) {
        let _ = self.voice_tx.send(VoiceCommand::SetActivation { threshold });
    }

    /// RNNoise microphone noise suppression for the voice worker.
    pub fn voice_set_noise_suppression(&self, enabled: bool) {
        let _ = self.voice_tx.send(VoiceCommand::SetNoiseSuppression { enabled });
    }

    /// Automatic gain control for the voice worker.
    pub fn voice_set_agc(&self, enabled: bool) {
        let _ = self.voice_tx.send(VoiceCommand::SetAgc { enabled });
    }

    pub fn submit_mfa(&self, code: &str, ticket: &str) {
        let _ = self.auth_tx.send(LoginCommand::Mfa {
            code: code.to_string(),
            ticket: ticket.to_string(),
        });
    }

    /// Non-blocking drain of everything the network threads produced.
    pub fn drain(&self) -> Vec<NetMsg> {
        let mut out = Vec::new();
        while let Ok(event) = self.gateway_rx.try_recv() {
            out.push(NetMsg::Gateway(event));
        }
        while let Ok(event) = self.rest_rx.try_recv() {
            match event {
                RestEvent::Result { id, outcome } => out.push(NetMsg::Rest { id, outcome }),
                RestEvent::RateLimited { retry_after } => out.push(NetMsg::RateLimited { retry_after }),
                RestEvent::Log(message) => out.push(NetMsg::Log(message)),
            }
        }
        while let Ok(event) = self.qr_rx.try_recv() {
            out.push(NetMsg::Qr(event));
        }
        while let Ok(event) = self.auth_rx.try_recv() {
            out.push(NetMsg::Auth(event));
        }
        while let Ok(event) = self.voice_rx.try_recv() {
            out.push(NetMsg::Voice(event));
        }
        while let Ok(event) = self.update_rx.try_recv() {
            out.push(event);
        }
        out
    }

    pub fn shutdown(mut self) {
        let _ = self.gateway_tx.send(GatewayCommand::Shutdown);
        let _ = self.rest_tx.send(RestCommand::Stop);
        let _ = self.qr_tx.send(QrCommand::Stop);
        let _ = self.auth_tx.send(LoginCommand::Stop);
        let _ = self.voice_tx.send(VoiceCommand::Stop);
        let _ = self.stream_tx.send(VoiceCommand::Stop);
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        // Channels close when the senders drop; threads exit on their own.
    }
}
