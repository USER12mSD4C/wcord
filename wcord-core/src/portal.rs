//! XDG desktop portal ScreenCast: the compositor-side screen picker.
//!
//! On Wayland the portal is the only supported way to capture the screen:
//! the user picks a monitor or window in the compositor's dialog and the
//! portal hands back a PipeWire node id plus a file descriptor for the
//! remote stream (consumed by [`crate::pipewire`]).

use std::collections::HashMap;
use std::os::fd::{AsRawFd, IntoRawFd, RawFd};

use zbus::blocking::{Connection, Proxy, SignalIterator};
use zbus::zvariant::{ObjectPath, OwnedFd, Value};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";

/// The screen stream the user picked in the portal dialog.
pub struct ScreenCastStream {
    fd: OwnedFd,
    /// Node id of the screen stream in the PipeWire graph.
    pub node_id: u32,
    /// Stream size in pixels.
    pub width: u32,
    /// Stream size in pixels.
    pub height: u32,
}

impl ScreenCastStream {
    /// The PipeWire remote descriptor, owned by this struct.
    pub fn fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    /// Give up ownership of the descriptor (for `Pipewire::connect_fd`).
    pub fn into_fd(self) -> RawFd {
        let fd: std::os::fd::OwnedFd = self.fd.into();
        fd.into_raw_fd()
    }
}

/// Ask the portal for a screen stream. This opens the compositor's picker
/// dialog, so it blocks until the user chooses (or cancels).
pub fn open_screen_cast() -> Result<ScreenCastStream, String> {
    let connection =
        Connection::session().map_err(|error| format!("portal: session bus: {error}"))?;
    let screencast = Proxy::new(&connection, PORTAL, PORTAL_PATH, "org.freedesktop.portal.ScreenCast")
        .map_err(|error| format!("portal: {error}"))?;

    let sender = connection
        .unique_name()
        .map(|name| name.trim_start_matches(':').replace('.', "_"))
        .unwrap_or_default();
    let token = format!("wcord{}", std::process::id());
    let session_token = format!("{token}_session");

    // Create the session.
    let create_token = format!("{token}_create");
    let mut options: HashMap<&str, Value> = HashMap::new();
    options.insert("handle_token", Value::from(create_token.as_str()));
    options.insert("session_handle_token", Value::from(session_token.as_str()));
    let response =
        portal_request(&connection, &screencast, "CreateSession", &sender, &create_token, &(options,))?;
    if response.code != 0 {
        return Err(format!("portal: CreateSession cancelled ({})", response.code));
    }
    let session = match response.session_handle {
        Some(handle) => ObjectPath::try_from(handle)
            .map_err(|error| format!("portal: bad session handle: {error}"))?,
        None => return Err("portal: no session handle".into()),
    };

    // What to share: monitors and windows, cursor drawn into the stream.
    let select_token = format!("{token}_select");
    let mut options: HashMap<&str, Value> = HashMap::new();
    options.insert("handle_token", Value::from(select_token.as_str()));
    options.insert("types", Value::from(3u32)); // 1 = monitor, 2 = window
    options.insert("multiple", Value::from(false));
    options.insert("cursor_mode", Value::from(2u32)); // embedded
    let response = portal_request(
        &connection,
        &screencast,
        "SelectSources",
        &sender,
        &select_token,
        &(session.clone(), options),
    )?;
    if response.code != 0 {
        return Err(format!("portal: SelectSources cancelled ({})", response.code));
    }

    // Start: this is where the picker dialog appears.
    let start_token = format!("{token}_start");
    let mut options: HashMap<&str, Value> = HashMap::new();
    options.insert("handle_token", Value::from(start_token.as_str()));
    let response = portal_request(
        &connection,
        &screencast,
        "Start",
        &sender,
        &start_token,
        &(session.clone(), "", options),
    )?;
    if response.code != 0 {
        return Err(format!("portal: Start cancelled ({})", response.code));
    }
    let (node_id, width, height) =
        response.stream.ok_or("portal: no stream in the response")?;

    // The PipeWire remote for the stream.
    let fd: OwnedFd = screencast
        .call(
            "OpenPipeWireRemote",
            &(session, HashMap::<&str, Value>::new()),
        )
        .map_err(|error| format!("portal: OpenPipeWireRemote: {error}"))?;
    Ok(ScreenCastStream { fd, node_id, width, height })
}

/// Call a portal method that returns a request handle, then wait for the
/// matching `Response` signal. Returns the response code and results.
fn portal_request<B>(
    connection: &Connection,
    screencast: &Proxy,
    method: &str,
    sender: &str,
    handle_token: &str,
    body: &B,
) -> Result<PortalResponse, String>
where
    B: serde::ser::Serialize + zbus::zvariant::DynamicType,
{
    let request_path =
        format!("/org/freedesktop/portal/desktop/request/{sender}/{handle_token}");
    let request = Proxy::new(connection, PORTAL, request_path.as_str(), "org.freedesktop.portal.Request")
        .map_err(|error| format!("portal: {error}"))?;
    // Subscribe before the call so the response cannot race past us.
    let responses = request
        .receive_signal("Response")
        .map_err(|error| format!("portal: {error}"))?;
    let reply = screencast
        .call_method(method, body)
        .map_err(|error| format!("portal: {method}: {error}"))?;
    let _: ObjectPath = reply
        .body()
        .deserialize()
        .map_err(|error| format!("portal: {method} reply: {error}"))?;
    wait_response(responses)
}

/// The owned parts of a portal `Response` we care about.
struct PortalResponse {
    code: u32,
    session_handle: Option<String>,
    stream: Option<(u32, u32, u32)>,
}

fn wait_response(responses: SignalIterator<'_>) -> Result<PortalResponse, String> {
    let mut responses = responses;
    let message = responses
        .next()
        .ok_or("portal: the request produced no response")?;
    let body = message.body();
    let (code, results): (u32, HashMap<String, Value>) = body
        .deserialize()
        .map_err(|error| format!("portal: bad response: {error}"))?;
    let session_handle = match results.get("session_handle") {
        Some(Value::Str(handle)) => Some(handle.as_str().to_string()),
        _ => None,
    };
    Ok(PortalResponse { code, session_handle, stream: stream_info(&results) })
}

/// The first stream's `(node id, width, height)` from the Start results.
fn stream_info(results: &HashMap<String, Value>) -> Option<(u32, u32, u32)> {
    let Value::Array(streams) = results.get("streams")? else { return None };
    let Value::Structure(stream) = streams.inner().first()? else { return None };
    let fields = stream.fields();
    let node = match fields.first()? {
        Value::U32(node) => *node,
        _ => return None,
    };
    let mut width = 0;
    let mut height = 0;
    if let Some(Value::Dict(props)) = fields.get(1) {
        if let Ok(Some(Value::Structure(size))) = props.get::<&str, Value>(&"size") {
            if let [Value::I32(w), Value::I32(h)] = size.fields() {
                width = *w as u32;
                height = *h as u32;
            }
        }
    }
    Some((node, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "talks to the running desktop portal"]
    fn portal_creates_a_session() {
        let connection = Connection::session().expect("session bus");
        let screencast =
            Proxy::new(&connection, PORTAL, PORTAL_PATH, "org.freedesktop.portal.ScreenCast")
                .expect("screencast proxy");
        let sender = connection
            .unique_name()
            .map(|name| name.trim_start_matches(':').replace('.', "_"))
            .unwrap_or_default();
        let token = format!("wcordtest{}", std::process::id());
        let mut options: HashMap<&str, Value> = HashMap::new();
        options.insert("handle_token", Value::from(format!("{token}_create")));
        options.insert("session_handle_token", Value::from(format!("{token}_session")));
        let response =
            portal_request(&connection, &screencast, "CreateSession", &sender, &format!("{token}_create"), &(options,))
                .expect("CreateSession response");
        assert_eq!(response.code, 0);
        assert!(response.session_handle.is_some(), "the portal created a session");
    }
}
