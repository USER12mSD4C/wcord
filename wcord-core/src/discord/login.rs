//! Native Discord account login: email + password, then MFA (TOTP).
//!
//! This is a plain REST flow, no web engine involved:
//! `POST /auth/login`, then `POST /auth/mfa/totp` when Discord asks for a
//! second factor. Discord can answer either call with a captcha challenge;
//! that is surfaced to the UI instead of being faked, because a captcha token
//! only exists after hCaptcha's JavaScript has run.

use crate::discord::qr_login::{super_properties, AUTH_USER_AGENT};
use crate::network::Waker;
use serde_json::{json, Value};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

#[derive(Debug, Clone)]
pub enum LoginCommand {
    /// Email and password login.
    Password { email: String, password: String },
    /// Second factor for a pending login ticket.
    Mfa { code: String, ticket: String },
    /// Stop the worker.
    Stop,
}

#[derive(Debug, Clone)]
pub enum LoginEvent {
    Working,
    /// Password accepted, Discord wants a second factor.
    MfaRequired { ticket: String, methods: Vec<String> },
    /// Session token (never displayed).
    Token(String),
    /// Discord wants a captcha for this attempt.
    Captcha { sitekey: String, service: String, rqdata: Option<String>, rqtoken: String },
    Error(String),
}

/// Result of one auth call, independent of how it is reported.
#[derive(Debug, PartialEq)]
pub enum AuthOutcome {
    Token(String),
    Mfa { ticket: String, methods: Vec<String> },
    Captcha { sitekey: String, service: Option<String>, rqdata: Option<String>, rqtoken: Option<String> },
}

/// Worker loop. Runs until the command channel closes.
pub fn run_login(
    commands: Receiver<LoginCommand>,
    events: Sender<LoginEvent>,
    waker: Waker,
    api_base: String,
) {
    while let Ok(command) = commands.recv() {
        let emit = |event: LoginEvent| {
            let _ = events.send(event);
            waker();
        };
        match command {
            LoginCommand::Password { email, password } => {
                emit(LoginEvent::Working);
                match password_login(&email, &password, &api_base) {
                    Ok(outcome) => report(outcome, &emit),
                    Err(error) => emit(LoginEvent::Error(error)),
                }
            }
            LoginCommand::Mfa { code, ticket } => {
                emit(LoginEvent::Working);
                match mfa_totp(&code, &ticket, &api_base) {
                    Ok(outcome) => report(outcome, &emit),
                    Err(error) => emit(LoginEvent::Error(error)),
                }
            }
            LoginCommand::Stop => return,
        }
    }
}

fn report(outcome: AuthOutcome, emit: &dyn Fn(LoginEvent)) {
    match outcome {
        AuthOutcome::Token(token) => emit(LoginEvent::Token(token)),
        AuthOutcome::Mfa { ticket, methods } => emit(LoginEvent::MfaRequired { ticket, methods }),
        AuthOutcome::Captcha { sitekey, service, rqdata, rqtoken } => emit(LoginEvent::Captcha {
            sitekey,
            service: service.unwrap_or_else(|| "hcaptcha".into()),
            rqdata,
            rqtoken: rqtoken.unwrap_or_default(),
        }),
    }
}

/// Email + password login. Returns the token, an MFA challenge or a captcha.
pub fn password_login(email: &str, password: &str, api_base: &str) -> Result<AuthOutcome, String> {
    // The current web client sends `login` (email or phone), not `email`.
    let body = json!({
        "login": email,
        "password": password,
        "undelete": false,
        "captcha_key": null,
        "login_source": null,
        "gift_code_sku_id": null
    });
    auth_call(&format!("{}/auth/login", auth_base(api_base)), body)
}

/// TOTP (authenticator app) second factor.
pub fn mfa_totp(code: &str, ticket: &str, api_base: &str) -> Result<AuthOutcome, String> {
    let body = json!({
        "code": code,
        "ticket": ticket,
        "login_source": null,
        "gift_code_sku_id": null
    });
    auth_call(&format!("{}/auth/mfa/totp", auth_base(api_base)), body)
}

fn auth_base(api_base: &str) -> String {
    // The auth endpoints live under v9 in Discord's web client.
    if let Some(stripped) = api_base.strip_suffix("/v10") {
        format!("{stripped}/v9")
    } else if let Some(stripped) = api_base.strip_suffix("/v9") {
        stripped.to_string() + "/v9"
    } else {
        api_base.to_string()
    }
}

fn auth_call(url: &str, body: Value) -> Result<AuthOutcome, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(20))
        .build();
    let response = agent
        .post(url)
        .set("Content-Type", "application/json")
        .set("User-Agent", AUTH_USER_AGENT)
        .set("Accept", "*/*")
        .set("Accept-Language", "en-US,en;q=0.9")
        .set("Origin", "https://discord.com")
        .set("Referer", "https://discord.com/")
        .set("X-Discord-Locale", "en-US")
        .set("X-Super-Properties", &super_properties())
        .send_json(body);
    let value: Value = match response {
        Ok(response) => response.into_json().unwrap_or(Value::Null),
        Err(ureq::Error::Status(_, response)) => response.into_json().unwrap_or(Value::Null),
        Err(error) => return Err(format!("could not reach Discord: {error}")),
    };
    parse_auth_response(&value)
}

/// Interpret a `/auth/login` or `/auth/mfa/totp` JSON body.
pub fn parse_auth_response(value: &Value) -> Result<AuthOutcome, String> {
    if let Some(token) = value.get("token").and_then(|v| v.as_str()) {
        return Ok(AuthOutcome::Token(token.to_string()));
    }
    if value.get("mfa").and_then(|v| v.as_bool()).unwrap_or(false) {
        let ticket = value
            .get("ticket")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let mut methods = Vec::new();
        if value.get("totp").and_then(|v| v.as_bool()).unwrap_or(false) {
            methods.push("totp".to_string());
        }
        if value.get("sms").and_then(|v| v.as_bool()).unwrap_or(false) {
            methods.push("sms".to_string());
        }
        if value.get("webauthn_challenge").map(|v| !v.is_null()).unwrap_or(false) {
            methods.push("webauthn".to_string());
        }
        if methods.is_empty() {
            methods.push("totp".to_string());
        }
        return Ok(AuthOutcome::Mfa { ticket, methods });
    }
    if let Some(sitekey) = value.get("captcha_sitekey").and_then(|v| v.as_str()) {
        return Ok(AuthOutcome::Captcha {
            sitekey: sitekey.to_string(),
            service: value.get("captcha_service").and_then(|v| v.as_str()).map(str::to_string),
            rqdata: value.get("captcha_rqdata").and_then(|v| v.as_str()).map(str::to_string),
            rqtoken: value.get("captcha_rqtoken").and_then(|v| v.as_str()).map(str::to_string),
        });
    }
    // Discord reports field errors as arrays, e.g. {"email": ["..."]}, or
    // nested as {"errors": {"login": {"_errors": [{"message": "..."}]}}}.
    if let Some(errors) = value.get("errors").and_then(|v| v.as_object()) {
        for field in errors.values() {
            if let Some(message) = field
                .get("_errors")
                .and_then(|v| v.as_array())
                .and_then(|errors| errors.first())
                .and_then(|error| error.get("message"))
                .and_then(|v| v.as_str())
            {
                return Err(message.to_string());
            }
        }
    }
    if let Some(object) = value.as_object() {
        for field in ["email", "password", "code", "ticket", "login"] {
            if let Some(messages) = object.get(field).and_then(|v| v.as_array()) {
                if let Some(message) = messages.first().and_then(|v| v.as_str()) {
                    return Err(message.to_string());
                }
            }
        }
    }
    if let Some(message) = value.get("message").and_then(|v| v.as_str()) {
        return Err(message.to_string());
    }
    Err("Discord rejected the login".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn token_response_is_parsed() {
        let value = json!({ "token": "abc", "user_id": "1" });
        assert_eq!(parse_auth_response(&value), Ok(AuthOutcome::Token("abc".into())));
    }

    #[test]
    fn mfa_response_keeps_ticket_and_methods() {
        let value = json!({ "mfa": true, "ticket": "t", "totp": true, "sms": false });
        assert_eq!(
            parse_auth_response(&value),
            Ok(AuthOutcome::Mfa { ticket: "t".into(), methods: vec!["totp".into()] })
        );
    }

    #[test]
    fn captcha_response_is_surfaced() {
        let value = json!({
            "captcha_key": ["captcha-required"],
            "captcha_sitekey": "site",
            "captcha_service": "hcaptcha",
            "captcha_rqdata": "rq",
            "captcha_rqtoken": "rqt"
        });
        assert_eq!(
            parse_auth_response(&value),
            Ok(AuthOutcome::Captcha {
                sitekey: "site".into(),
                service: Some("hcaptcha".into()),
                rqdata: Some("rq".into()),
                rqtoken: Some("rqt".into())
            })
        );
    }

    #[test]
    fn field_errors_become_messages() {
        let value = json!({ "email": ["Email does not exist"], "password": ["wrong"] });
        assert_eq!(parse_auth_response(&value), Err("Email does not exist".into()));
    }

    #[test]
    fn nested_form_errors_become_messages() {
        let value = json!({
            "message": "Invalid Form Body",
            "code": 50035,
            "errors": { "login": { "_errors": [{ "code": "BASE_TYPE_REQUIRED", "message": "This field is required" }] } }
        });
        assert_eq!(parse_auth_response(&value), Err("This field is required".into()));
    }

    #[test]
    fn auth_base_uses_v9() {
        assert_eq!(auth_base("https://discord.com/api/v10"), "https://discord.com/api/v9");
        assert_eq!(auth_base("http://127.0.0.1:9"), "http://127.0.0.1:9");
    }

    /// Full password + MFA flow against a mock HTTP server.
    #[test]
    fn password_then_mfa_flow_against_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            // First request: password login.
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_request(&mut stream);
            assert!(request.starts_with("POST /auth/login "), "{request}");
            assert!(request.contains("\"login\":\"a@b.c\""), "{request}");
            assert!(request.contains("\"password\":\"hunter2\""), "{request}");
            write_json(&mut stream, &json!({ "mfa": true, "ticket": "ticket-1", "totp": true }));

            // Second request: TOTP.
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_request(&mut stream);
            assert!(request.starts_with("POST /auth/mfa/totp "), "{request}");
            assert!(request.contains("\"code\":\"123456\""), "{request}");
            assert!(request.contains("\"ticket\":\"ticket-1\""), "{request}");
            write_json(&mut stream, &json!({ "token": "session-token" }));
        });

        let base = format!("http://{addr}");
        let first = password_login("a@b.c", "hunter2", &base).unwrap();
        let AuthOutcome::Mfa { ticket, .. } = first else { panic!("expected MFA, got {first:?}") };
        let second = mfa_totp("123456", &ticket, &base).unwrap();
        assert_eq!(second, AuthOutcome::Token("session-token".into()));
        server.join().unwrap();
    }

    fn read_request(stream: &mut std::net::TcpStream) -> String {
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut request = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0, "connection closed before the request was complete");
            request.extend_from_slice(&buf[..n]);
            if let Some(pos) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..pos]).to_string();
                let content_length = headers
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if request.len() >= pos + 4 + content_length {
                    return String::from_utf8_lossy(&request).to_string();
                }
            }
        }
    }

    fn write_json(stream: &mut std::net::TcpStream, value: &Value) {
        let body = value.to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(response.as_bytes()).unwrap();
    }
}
