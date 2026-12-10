//! QR login through Discord's official Remote Auth gateway.
//!
//! This is the same flow the official desktop client uses to log in from a
//! phone: the client generates an RSA key pair, shows
//! `https://discord.com/ra/<fingerprint>` as a QR code, the user confirms in
//! the official Discord mobile app, and the session token is delivered
//! encrypted with the client's public key. No password ever touches wcord.
//!
//! Protocol reference: `wss://remote-auth-gateway.discord.gg/?v=2`.
//! The final ticket -> token exchange is a REST call and may be challenged
//! with a captcha by Discord; that is surfaced to the UI instead of being
//! silently retried.

use crate::network::Waker;
use base64::Engine;
use log::debug;
use rsa::pkcs8::EncodePublicKey;
use rsa::{Oaep, RsaPrivateKey, RsaPublicKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message as WsMessage, WebSocket};

pub const REMOTE_AUTH_URL: &str = "wss://remote-auth-gateway.discord.gg/?v=2";

pub(crate) const AUTH_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Discord's web client build number. Discord flags implausibly old builds in
/// `X-Super-Properties`, which is one of the triggers for a login captcha.
/// The value is the `parseInt(...)` literal in Discord's `web.*.js` bundle;
/// override it with `WCORD_CLIENT_BUILD_NUMBER` when Discord ships a new one.
const CLIENT_BUILD_NUMBER: u64 = 688_956;

#[derive(Debug, Clone)]
pub enum QrCommand {
    /// Open a new remote-auth session.
    Start,
    /// Abort the current session.
    Cancel,
    /// Stop the worker.
    Stop,
}

#[derive(Debug, Clone)]
pub enum QrEvent {
    Connecting,
    /// QR content: `https://discord.com/ra/<fingerprint>`.
    Fingerprint(String),
    /// Profile of the account approving the login (shown before the token).
    UserData {
        id: String,
        username: String,
        discriminator: String,
        avatar: Option<String>,
    },
    /// Session token delivered by Discord (never displayed).
    Token(String),
    /// Discord wants a captcha for the ticket exchange.
    NeedCaptcha { sitekey: String, service: String, rqdata: Option<String>, rqtoken: String },
    Cancelled,
    Timeout,
    Error(String),
}

enum SessionEnd {
    Done,
    Cancelled,
    Stopped,
    Timeout,
    Error(String),
}

type Socket = WebSocket<MaybeTlsStream<std::net::TcpStream>>;

/// Worker loop for QR login. Runs until the command channel closes.
pub fn run_qr_login(
    commands: Receiver<QrCommand>,
    events: Sender<QrEvent>,
    waker: Waker,
    api_base: String,
) {
    while let Ok(command) = commands.recv() {
        match command {
            QrCommand::Start => {
                let emit = |event: QrEvent| {
                    let _ = events.send(event);
                    waker();
                };
                let end = qr_session(&commands, &emit, &api_base, REMOTE_AUTH_URL);
                let stopped = matches!(end, SessionEnd::Stopped);
                match end {
                    SessionEnd::Cancelled => emit(QrEvent::Cancelled),
                    SessionEnd::Timeout => emit(QrEvent::Timeout),
                    SessionEnd::Error(error) => emit(QrEvent::Error(error)),
                    SessionEnd::Done | SessionEnd::Stopped => {}
                }
                if stopped {
                    return;
                }
            }
            QrCommand::Cancel | QrCommand::Stop => return,
        }
    }
}

fn qr_session(
    commands: &Receiver<QrCommand>,
    emit: &dyn Fn(QrEvent),
    api_base: &str,
    remote_auth_url: &str,
) -> SessionEnd {
    let mut rng = rand::thread_rng();
    let private_key = match RsaPrivateKey::new(&mut rng, 2048) {
        Ok(key) => key,
        Err(error) => return SessionEnd::Error(format!("could not generate login key: {error}")),
    };
    let public_key = RsaPublicKey::from(&private_key);
    let encoded_public_key = match public_key.to_public_key_der() {
        Ok(der) => base64::engine::general_purpose::STANDARD.encode(der.as_bytes()),
        Err(error) => return SessionEnd::Error(format!("could not encode login key: {error}")),
    };

    emit(QrEvent::Connecting);
    let mut socket = match connect_socket(remote_auth_url) {
        Ok(socket) => socket,
        Err(error) => return SessionEnd::Error(error),
    };

    let mut heartbeat_interval: Option<Duration> = None;
    let mut next_heartbeat = Instant::now();

    loop {
        // Commands (Cancel must work even while the socket is idle).
        loop {
            match commands.try_recv() {
                Ok(QrCommand::Cancel) => {
                    let _ = send_json(&mut socket, &json!({ "op": "cancel" }));
                    let _ = socket.close(None);
                    return SessionEnd::Cancelled;
                }
                Ok(QrCommand::Stop) => {
                    let _ = socket.close(None);
                    return SessionEnd::Stopped;
                }
                Ok(QrCommand::Start) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return SessionEnd::Stopped,
            }
        }
        if let Some(interval) = heartbeat_interval {
            if Instant::now() >= next_heartbeat {
                if let Err(error) = send_json(&mut socket, &json!({ "op": "heartbeat" })) {
                    return SessionEnd::Error(error);
                }
                next_heartbeat = Instant::now() + interval;
            }
        }

        let message = match socket.read() {
            Ok(message) => message,
            Err(tungstenite::Error::Io(error))
                if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) =>
            {
                continue
            }
            Err(error) => return SessionEnd::Error(error.to_string()),
        };

        let text = match message {
            WsMessage::Text(text) => text,
            WsMessage::Ping(data) => {
                let _ = socket.send(WsMessage::Pong(data));
                continue;
            }
            WsMessage::Close(frame) => {
                let code = frame.as_ref().map(|f| u16::from(f.code)).unwrap_or(1006);
                if code == 4003 {
                    return SessionEnd::Timeout;
                }
                let reason = frame.as_ref().map(|f| f.reason.to_string()).unwrap_or_default();
                return SessionEnd::Error(format!("login socket closed ({code}) {reason}"));
            }
            _ => continue,
        };

        let payload: Value = match serde_json::from_str(&text) {
            Ok(payload) => payload,
            Err(error) => {
                debug!("remote auth: bad payload {error}");
                continue;
            }
        };
        match payload.get("op").and_then(|v| v.as_str()).unwrap_or("") {
            "hello" => {
                let interval = payload
                    .get("heartbeat_interval")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(41_250)
                    .max(1_000);
                heartbeat_interval = Some(Duration::from_millis(interval));
                next_heartbeat = Instant::now() + Duration::from_millis(interval);
                if let Err(error) = send_json(
                    &mut socket,
                    &json!({ "op": "init", "encoded_public_key": encoded_public_key }),
                ) {
                    return SessionEnd::Error(error);
                }
            }
            "nonce_proof" => {
                let encrypted = payload.get("encrypted_nonce").and_then(|v| v.as_str()).unwrap_or("");
                let nonce = match decrypt(&private_key, encrypted) {
                    Ok(nonce) => nonce,
                    Err(error) => return SessionEnd::Error(error),
                };
                let proof = base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .encode(Sha256::digest(&nonce));
                if let Err(error) = send_json(
                    &mut socket,
                    &json!({ "op": "nonce_proof", "proof": proof }),
                ) {
                    return SessionEnd::Error(error);
                }
            }
            "pending_remote_init" => {
                if let Some(fingerprint) = payload.get("fingerprint").and_then(|v| v.as_str()) {
                    emit(QrEvent::Fingerprint(format!("https://discord.com/ra/{fingerprint}")));
                }
            }
            "pending_ticket" => {
                let encrypted = payload
                    .get("encrypted_user_payload")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match decrypt(&private_key, encrypted) {
                    Ok(raw) => {
                        if let Ok(raw) = String::from_utf8(raw) {
                            let parts: Vec<&str> = raw.split(':').collect();
                            if parts.len() >= 4 {
                                emit(QrEvent::UserData {
                                    id: parts[0].to_string(),
                                    discriminator: parts[1].to_string(),
                                    avatar: if parts[2].is_empty() || parts[2] == "null" {
                                        None
                                    } else {
                                        Some(parts[2].to_string())
                                    },
                                    username: parts[3].to_string(),
                                });
                            }
                        }
                    }
                    Err(error) => return SessionEnd::Error(error),
                }
            }
            "pending_login" => {
                let ticket = payload.get("ticket").and_then(|v| v.as_str()).unwrap_or("");
                if ticket.is_empty() {
                    return SessionEnd::Error("login ticket missing".into());
                }
                match exchange_ticket(ticket, api_base) {
                    Ok(TicketResponse::Encrypted(encrypted)) => {
                        match decrypt(&private_key, &encrypted).and_then(|raw| {
                            String::from_utf8(raw).map_err(|e| e.to_string())
                        }) {
                            Ok(token) => {
                                emit(QrEvent::Token(token));
                                return SessionEnd::Done;
                            }
                            Err(error) => return SessionEnd::Error(error),
                        }
                    }
                    Ok(TicketResponse::Captcha { sitekey, service, rqdata, rqtoken }) => {
                        emit(QrEvent::NeedCaptcha { sitekey, service, rqdata, rqtoken });
                        return SessionEnd::Done;
                    }
                    Err(error) => return SessionEnd::Error(error),
                }
            }
            "cancel" => return SessionEnd::Cancelled,
            "heartbeat_ack" => {}
            other => debug!("remote auth: unhandled op {other}"),
        }
    }
}

fn connect_socket(remote_auth_url: &str) -> Result<Socket, String> {
    use tungstenite::client::IntoClientRequest;
    let mut request = remote_auth_url
        .into_client_request()
        .map_err(|e| format!("remote auth request: {e}"))?;
    request
        .headers_mut()
        .insert("Origin", "https://discord.com".parse().map_err(|_| "bad origin")?);
    request
        .headers_mut()
        .insert("User-Agent", AUTH_USER_AGENT.parse().map_err(|_| "bad user agent")?);
    let (socket, _response) =
        tungstenite::connect(request).map_err(|e| format!("remote auth connect: {e}"))?;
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

fn decrypt(private_key: &RsaPrivateKey, encoded: &str) -> Result<Vec<u8>, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|e| format!("remote auth payload is not base64: {e}"))?;
    private_key
        .decrypt(Oaep::new::<Sha256>(), &bytes)
        .map_err(|e| format!("remote auth decrypt: {e}"))
}

enum TicketResponse {
    Encrypted(String),
    Captcha { sitekey: String, service: String, rqdata: Option<String>, rqtoken: String },
}

pub(crate) fn super_properties() -> String {
    let build_number = std::env::var("WCORD_CLIENT_BUILD_NUMBER")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(CLIENT_BUILD_NUMBER);
    let properties = json!({
        "os": "Linux",
        "browser": "Chrome",
        "device": "",
        "system_locale": "en-US",
        "browser_user_agent": AUTH_USER_AGENT,
        "browser_version": "131.0.0.0",
        "os_version": "",
        "referrer": "",
        "referring_domain": "",
        "referrer_current": "",
        "referring_domain_current": "",
        "release_channel": "stable",
        "client_build_number": build_number,
        "client_event_source": null
    });
    base64::engine::general_purpose::STANDARD
        .encode(serde_json::to_vec(&properties).unwrap_or_default())
}

fn exchange_ticket(ticket: &str, api_base: &str) -> Result<TicketResponse, String> {
    // Every reference implementation uses the v9 endpoint for remote-auth.
    let auth_base = if api_base.ends_with("/v10") {
        api_base.trim_end_matches("/v10").to_string() + "/v9"
    } else {
        api_base.to_string()
    };
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(20))
        .build();
    let response = agent
        .post(&format!("{auth_base}/users/@me/remote-auth/login"))
        .set("Content-Type", "application/json")
        .set("User-Agent", AUTH_USER_AGENT)
        .set("Accept", "*/*")
        .set("Accept-Language", "en-US,en;q=0.9")
        .set("Origin", "https://discord.com")
        .set("Referer", "https://discord.com/")
        .set("X-Discord-Locale", "en-US")
        .set("X-Super-Properties", &super_properties())
        .send_json(json!({ "ticket": ticket }));

    let value: Value = match response {
        Ok(response) => response.into_json().unwrap_or(Value::Null),
        Err(ureq::Error::Status(_, response)) => response.into_json().unwrap_or(Value::Null),
        Err(error) => return Err(format!("login exchange: {error}")),
    };
    if let Some(encrypted) = value.get("encrypted_token").and_then(|v| v.as_str()) {
        return Ok(TicketResponse::Encrypted(encrypted.to_string()));
    }
    if let Some(sitekey) = value.get("captcha_sitekey").and_then(|v| v.as_str()) {
        return Ok(TicketResponse::Captcha {
            sitekey: sitekey.to_string(),
            service: value
                .get("captcha_service")
                .and_then(|v| v.as_str())
                .unwrap_or("hcaptcha")
                .to_string(),
            rqdata: value.get("captcha_rqdata").and_then(|v| v.as_str()).map(str::to_string),
            rqtoken: value
                .get("captcha_rqtoken")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
        });
    }
    let message = value
        .get("message")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| "login exchange failed".into());
    Err(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oaep_sha256_roundtrip() {
        let mut rng = rand::thread_rng();
        let private = RsaPrivateKey::new(&mut rng, 2048).unwrap();
        let public = RsaPublicKey::from(&private);
        let payload = b"nonce-value";
        let encrypted = public.encrypt(&mut rng, Oaep::new::<Sha256>(), payload).unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(encrypted);
        let decrypted = decrypt(&private, &encoded).unwrap();
        assert_eq!(decrypted, payload);
    }

    #[test]
    fn public_key_encodes_as_spki_base64() {
        let mut rng = rand::thread_rng();
        let private = RsaPrivateKey::new(&mut rng, 2048).unwrap();
        let public = RsaPublicKey::from(&private);
        let der = public.to_public_key_der().unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(der.as_bytes());
        assert!(!encoded.contains('\n'));
        assert!(encoded.len() > 300);
    }

    #[test]
    fn nonce_proof_is_urlsafe_without_padding() {
        let nonce = b"some random nonce";
        let proof = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(nonce));
        assert!(!proof.contains('='));
        assert!(!proof.contains('+'));
        assert!(!proof.contains('/'));
        assert_eq!(proof.len(), 43); // 32 bytes -> 43 base64 chars
    }

    #[test]
    fn super_properties_are_base64_json() {
        let encoded = super_properties();
        let raw = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
        let value: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(value["os"], "Linux");
        assert_eq!(value["release_channel"], "stable");
        assert!(value["client_build_number"].as_u64().unwrap() > 400_000);
    }

    #[test]
    fn user_payload_format_is_parsed() {
        // id:discriminator:avatar:username
        let raw = "123456:0:abcdef:alice";
        let parts: Vec<&str> = raw.split(':').collect();
        assert_eq!(parts[0], "123456");
        assert_eq!(parts[1], "0");
        assert_eq!(parts[2], "abcdef");
        assert_eq!(parts[3], "alice");
    }

    // ---------------------------------------------------------------- e2e

    fn read_json(ws: &mut tungstenite::WebSocket<std::net::TcpStream>) -> Value {
        loop {
            match ws.read().unwrap() {
                WsMessage::Text(text) => return serde_json::from_str(&text).unwrap(),
                WsMessage::Ping(data) => {
                    ws.send(WsMessage::Pong(data)).unwrap();
                }
                _ => {}
            }
        }
    }

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|window| window == needle)
    }

    /// Full QR handshake against a mock remote-auth gateway and a mock ticket
    /// endpoint. Proves: init key encoding, nonce proof, encrypted payload
    /// decryption, ticket exchange and final token decryption.
    #[test]
    fn full_qr_flow_against_mock_servers() {
        use rsa::pkcs8::DecodePublicKey;
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{mpsc, Arc, Mutex};

        let public_key_slot: Arc<Mutex<Option<RsaPublicKey>>> = Arc::new(Mutex::new(None));

        // --- mock ticket endpoint -------------------------------------
        let http_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let http_addr = http_listener.local_addr().unwrap();
        let pk_http = public_key_slot.clone();
        let http_thread = std::thread::spawn(move || {
            let (mut stream, _) = http_listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                if let Some(pos) = find_subslice(&request, b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..pos]).to_string();
                    let content_length = headers
                        .lines()
                        .filter_map(|line| line.split_once(':'))
                        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if request.len() >= pos + 4 + content_length {
                        break;
                    }
                }
            }
            let headers = String::from_utf8_lossy(&request).to_string();
            assert!(headers.contains("remote-auth/login"), "{headers}");
            let public = pk_http.lock().unwrap().clone().unwrap();
            let mut rng = rand::thread_rng();
            let encrypted = public
                .encrypt(&mut rng, Oaep::new::<Sha256>(), b"test-token")
                .unwrap();
            let body = json!({
                "encrypted_token": base64::engine::general_purpose::STANDARD.encode(encrypted)
            })
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).unwrap();
        });

        // --- mock remote-auth gateway --------------------------------
        let ws_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let ws_url = format!("ws://{}", ws_listener.local_addr().unwrap());
        let pk_ws = public_key_slot.clone();
        let ws_thread = std::thread::spawn(move || {
            let (stream, _) = ws_listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            let send = |ws: &mut tungstenite::WebSocket<std::net::TcpStream>, value: Value| {
                ws.send(WsMessage::Text(value.to_string().into())).unwrap();
            };

            send(&mut ws, json!({ "op": "hello", "heartbeat_interval": 60_000 }));
            let init = read_json(&mut ws);
            assert_eq!(init["op"], "init", "unexpected first message: {init}");
            let der = base64::engine::general_purpose::STANDARD
                .decode(init["encoded_public_key"].as_str().unwrap())
                .unwrap();
            let public = RsaPublicKey::from_public_key_der(&der).unwrap();
            *pk_ws.lock().unwrap() = Some(public.clone());

            let mut rng = rand::thread_rng();
            let nonce = b"mock-nonce";
            let encrypted = public.encrypt(&mut rng, Oaep::new::<Sha256>(), nonce).unwrap();
            send(
                &mut ws,
                json!({
                    "op": "nonce_proof",
                    "encrypted_nonce": base64::engine::general_purpose::STANDARD.encode(encrypted)
                }),
            );
            let proof = read_json(&mut ws);
            assert_eq!(proof["op"], "nonce_proof");
            let expected =
                base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(nonce));
            assert_eq!(proof["proof"], expected);

            send(&mut ws, json!({ "op": "pending_remote_init", "fingerprint": "mock-fingerprint" }));
            let user = b"123:0:avatarhash:alice";
            let encrypted = public.encrypt(&mut rng, Oaep::new::<Sha256>(), user).unwrap();
            send(
                &mut ws,
                json!({
                    "op": "pending_ticket",
                    "encrypted_user_payload": base64::engine::general_purpose::STANDARD.encode(encrypted)
                }),
            );
            send(&mut ws, json!({ "op": "pending_login", "ticket": "mock-ticket" }));

            // Keep the socket alive until the client is done.
            loop {
                match ws.read() {
                    Ok(WsMessage::Close(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });

        // --- drive the client ---------------------------------------
        let (command_tx, commands) = mpsc::channel();
        let events: Arc<Mutex<Vec<QrEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_thread = events.clone();
        let api_base = format!("http://{http_addr}");
        let (done_tx, done_rx) = mpsc::channel();
        let client = std::thread::spawn(move || {
            let emit = move |event: QrEvent| events_thread.lock().unwrap().push(event);
            let end = qr_session(&commands, &emit, &api_base, &ws_url);
            let _ = done_tx.send(end);
        });

        let end = match done_rx.recv_timeout(Duration::from_secs(60)) {
            Ok(end) => end,
            Err(_) => {
                let _ = command_tx.send(QrCommand::Cancel);
                client.join().unwrap();
                panic!("QR login did not finish in time");
            }
        };
        client.join().unwrap();

        assert!(matches!(end, SessionEnd::Done));
        let events = events.lock().unwrap();
        assert!(
            events.iter().any(|e| matches!(e, QrEvent::Fingerprint(f) if f == "https://discord.com/ra/mock-fingerprint")),
            "{events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(e, QrEvent::UserData { username, .. } if username == "alice")),
            "{events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(e, QrEvent::Token(t) if t == "test-token")),
            "{events:?}"
        );
        http_thread.join().unwrap();
        ws_thread.join().unwrap();
    }
}
