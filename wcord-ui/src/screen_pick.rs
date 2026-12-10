//! Screen-share source discovery.
//!
//! Lists the X11 screen and its visible top-level windows so the share
//! button can offer a chooser. Each source is a capture rectangle that
//! x11grab can record directly.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenSource {
    pub name: String,
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
}

/// The whole screen plus every named, viewable top-level window.
pub fn list_sources() -> Vec<ScreenSource> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, MapState, WindowClass};

    let Ok((connection, screen_number)) = x11rb::connect(None) else { return Vec::new() };
    let screen = &connection.setup().roots[screen_number];
    let root = screen.root;
    let mut sources = vec![ScreenSource {
        name: "Entire screen".into(),
        x: 0,
        y: 0,
        width: screen.width_in_pixels,
        height: screen.height_in_pixels,
    }];
    let Some(tree) = connection.query_tree(root).ok().and_then(|cookie| cookie.reply().ok()) else {
        return sources;
    };
    for window in tree.children {
        let Some(attributes) =
            connection.get_window_attributes(window).ok().and_then(|cookie| cookie.reply().ok())
        else {
            continue;
        };
        if attributes.map_state != MapState::VIEWABLE || attributes.class == WindowClass::INPUT_ONLY {
            continue;
        }
        let Some(geometry) = connection.get_geometry(window).ok().and_then(|cookie| cookie.reply().ok())
        else {
            continue;
        };
        if geometry.width < 64 || geometry.height < 48 {
            continue;
        }
        let name = connection
            .get_property(false, window, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 256)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|property| String::from_utf8_lossy(&property.value).to_string())
            .unwrap_or_default();
        if name.trim().is_empty() {
            continue;
        }
        let Some(position) = connection
            .translate_coordinates(window, root, 0, 0)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
        else {
            continue;
        };
        sources.push(ScreenSource {
            name: name.trim().to_string(),
            x: position.dst_x,
            y: position.dst_y,
            width: geometry.width,
            height: geometry.height,
        });
    }
    sources
}
