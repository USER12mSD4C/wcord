//! Live check that a real click in the running app reaches the UI.
//!
//! Spawns the wcord binary on the X11 backend, waits for its window and for
//! the gateway to fill the guild rail, then clicks guild icons with XTest and
//! verifies the click was delivered and switched the channel list. Ignored by
//! default: it needs a display, a built `wcord` binary and the user's account
//! config.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt as _, ImageFormat, Window,
};
use x11rb::protocol::xtest::ConnectionExt as _;

/// Kills the spawned app when the test ends, even on panic.
struct App(Child);

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

type Lines = Arc<Mutex<Vec<String>>>;

fn window_title(connection: &impl Connection, window: Window) -> String {
    connection
        .get_property(false, window, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 256)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|property| String::from_utf8_lossy(&property.value).to_string())
        .unwrap_or_default()
}

fn find_window(connection: &impl Connection, root: Window, title: &str) -> Option<Window> {
    let tree = connection.query_tree(root).ok()?.reply().ok()?;
    for window in tree.children {
        if window_title(connection, window).contains(title) {
            return Some(window);
        }
        if let Some(found) = find_window(connection, window, title) {
            return Some(found);
        }
    }
    None
}

/// The window owned by a specific process (via _NET_WM_PID), so captures
/// target the spawned instance even when the user has the app running.
fn find_window_for_pid(
    connection: &impl Connection,
    root: Window,
    title: &str,
    pid: u32,
) -> Option<Window> {
    let atom = connection
        .intern_atom(false, b"_NET_WM_PID")
        .ok()?
        .reply()
        .ok()?
        .atom;
    fn owns(connection: &impl Connection, window: Window, atom: u32, pid: u32) -> bool {
        let Ok(cookie) = connection.get_property(false, window, atom, AtomEnum::CARDINAL, 0, 1) else {
            return false;
        };
        let Ok(property) = cookie.reply() else { return false };
        property.value32().and_then(|mut values| values.next()) == Some(pid)
    }
    fn walk(
        connection: &impl Connection,
        root: Window,
        title: &str,
        atom: u32,
        pid: u32,
    ) -> Option<Window> {
        let tree = connection.query_tree(root).ok()?.reply().ok()?;
        for window in tree.children {
            if window_title(connection, window).contains(title) && owns(connection, window, atom, pid) {
                return Some(window);
            }
            if let Some(found) = walk(connection, window, title, atom, pid) {
                return Some(found);
            }
        }
        None
    }
    walk(connection, root, title, atom, pid)
}

/// Click at logical window coordinates (the app's hitbox space), converting
/// to the physical X11 pixels with the app's reported scale.
fn click(connection: &impl Connection, root: Window, window: Window, x: f32, y: f32, scale: f32) {
    press(connection, root, window, x, y, scale, 1);
}

/// Press and release a mouse button (1 = left, 3 = right).
fn press(
    connection: &impl Connection,
    root: Window,
    window: Window,
    x: f32,
    y: f32,
    scale: f32,
    button: u8,
) {
    use x11rb::protocol::xproto::{BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, MOTION_NOTIFY_EVENT};

    let Some(position) = connection
        .translate_coordinates(window, root, 0, 0)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
    else {
        return;
    };
    let (root_x, root_y) =
        (position.dst_x + (x * scale) as i16, position.dst_y + (y * scale) as i16);
    let _ = connection.xtest_fake_input(MOTION_NOTIFY_EVENT, 0, 0, root, root_x, root_y, 0);
    let _ = connection.xtest_fake_input(BUTTON_PRESS_EVENT, button, 0, root, root_x, root_y, 0);
    let _ = connection.xtest_fake_input(BUTTON_RELEASE_EVENT, button, 0, root, root_x, root_y, 0);
    let _ = connection.flush();
}

/// Rectangles from a `hit guild rows: [(id, "name", [x, y, w, h]), ...]` line.
fn rectangles(line: &str) -> Vec<(f32, f32, f32, f32)> {
    let mut rects = Vec::new();
    let mut rest = line;
    while let Some(start) = rest.find(", [") {
        rest = &rest[start + 3..];
        let Some(end) = rest.find(']') else { break };
        let numbers: Vec<f32> =
            rest[..end].split(',').filter_map(|n| n.trim().parse().ok()).collect();
        if numbers.len() == 4 {
            rects.push((numbers[0], numbers[1], numbers[2], numbers[3]));
        }
        rest = &rest[end..];
    }
    rects
}

/// Channel ids from a `hit channel rows: [(id, "name", [x, y, w, h]), ...]` line.
fn channel_ids(line: &str) -> Vec<u64> {
    let mut ids = Vec::new();
    let mut rest = line;
    while let Some(start) = rest.find('(') {
        rest = &rest[start + 1..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(id) = digits.parse() {
            ids.push(id);
        }
    }
    ids
}

/// The first matching log line after `mark`.
fn line_after(lines: &Lines, mark: usize, needle: &str) -> Option<String> {
    let guard = lines.lock().unwrap();
    guard.iter().skip(mark).find(|line| line.contains(needle)).cloned()
}

/// The position from a `click at Vec2(x, y)` log line.
fn click_position(line: &str) -> Option<(f32, f32)> {
    let rest = line.split("click at Vec2(").nth(1)?;
    let end = rest.find(')')?;
    let numbers: Vec<f32> = rest[..end].split(',').filter_map(|n| n.trim().parse().ok()).collect();
    (numbers.len() >= 2).then(|| (numbers[0], numbers[1]))
}

/// The logical-to-physical scale the app reports when handling pointer moves.
fn app_scale(connection: &impl Connection, root: Window, window: Window, lines: &Lines) -> f32 {
    let Some(origin) = connection
        .translate_coordinates(window, root, 0, 0)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
    else {
        return 1.0;
    };
    let _ = connection.xtest_fake_input(
        x11rb::protocol::xproto::MOTION_NOTIFY_EVENT,
        0,
        0,
        root,
        origin.dst_x + 20,
        origin.dst_y + 20,
        0,
    );
    let _ = connection.flush();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let found = lines.lock().unwrap().iter().rev().find_map(|line| {
            let rest = line.split("(scale ").nth(1)?;
            rest.split(')').next()?.trim().parse::<f32>().ok()
        });
        if let Some(scale) = found {
            return scale;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    1.0
}

#[test]
#[ignore = "spawns the app on the local display"]
fn gui_layout_report() {
    if std::env::var("DISPLAY").is_err() {
        return;
    }
    let binary = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/debug/wcord");
    if !binary.exists() {
        eprintln!("skip: build the app first (cargo build -p wcord)");
        return;
    }
    let mut child = Command::new(&binary)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("RUST_LOG", "info")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn wcord");
    let pid = child.id();
    let _app = App(child);
    let (connection, screen) = x11rb::connect(None).expect("X connection");
    let root = connection.setup().roots[screen].root;
    let deadline = Instant::now() + Duration::from_secs(20);
    let window = loop {
        if let Some(window) = find_window_for_pid(&connection, root, "wcord", pid) {
            break window;
        }
        if Instant::now() > deadline {
            eprintln!("skip: the wcord window did not appear");
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    if let (Some(width), Some(height)) = (
        std::env::var("WCORD_CAPTURE_W").ok().and_then(|v| v.parse().ok()),
        std::env::var("WCORD_CAPTURE_H").ok().and_then(|v| v.parse().ok()),
    ) {
        let aux = ConfigureWindowAux {
            x: Some(0),
            y: Some(0),
            width: Some(width),
            height: Some(height),
            ..Default::default()
        };
        connection.configure_window(window, &aux).unwrap().check().unwrap();
        connection.flush().unwrap();
    }
    // Let the gateway fill the sidebar.
    std::thread::sleep(Duration::from_secs(8));
    let geometry = connection.get_geometry(window).unwrap().reply().unwrap();
    let image = connection
        .get_image(
            ImageFormat::Z_PIXMAP,
            window,
            0,
            0,
            geometry.width,
            geometry.height,
            !0,
        )
        .unwrap()
        .reply()
        .unwrap();
    eprintln!("GUI-WINDOW {}x{}", geometry.width, geometry.height);
    // Median color per column, then the boundaries between plateaus.
    let width = geometry.width as usize;
    let height = geometry.height as usize;
    let bpp = image.data.len() / (width * height);
    eprintln!("GUI-BPP {bpp}");
    if let Some(path) = std::env::var_os("WCORD_CAPTURE_PPM") {
        let mut ppm = format!("P6\n{width} {height}\n255\n").into_bytes();
        for pixel in image.data.chunks_exact(bpp) {
            // X11 ZPixmap data is BGRA on this host; PPM expects RGB.
            ppm.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
        }
        std::fs::write(&path, ppm).expect("write capture");
        eprintln!("GUI-CAPTURE {:?}", path);
    }
    let mut columns = Vec::new();
    for x in 0..width {
        let mut samples: Vec<(u8, u8, u8)> = Vec::new();
        for y in (height / 10..height - height / 10).step_by((height / 120).max(1)) {
            let offset = (y * width + x) * bpp;
            samples.push((image.data[offset], image.data[offset + 1], image.data[offset + 2]));
        }
        let median = |channel: fn(&(u8, u8, u8)) -> u8| {
            let mut values: Vec<u8> = samples.iter().map(channel).collect();
            values.sort();
            values[values.len() / 2]
        };
        columns.push((median(|c| c.0), median(|c| c.1), median(|c| c.2)));
    }
    let mut start = 0;
    for x in 1..width {
        let a = columns[x - 1];
        let b = columns[x];
        if (a.0 as i32 - b.0 as i32).abs() + (a.1 as i32 - b.1 as i32).abs() + (a.2 as i32 - b.2 as i32).abs() > 12 {
            if x - start > width / 100 {
                eprintln!(
                    "GUI-SEG {start}-{x} {:.1}% w={:.1}% rgb={:?}",
                    start as f32 * 100.0 / width as f32,
                    (x - start) as f32 * 100.0 / width as f32,
                    columns[start]
                );
            }
            start = x;
        }
    }
    eprintln!("GUI-SEG {start}-{width} {:.1}% w={:.1}% rgb={:?}", start as f32 * 100.0 / width as f32, (width - start) as f32 * 100.0 / width as f32, columns[start]);
}

#[test]
#[ignore = "spawns the app on the local display and clicks it"]
fn clicking_a_guild_reaches_the_running_app() {
    if std::env::var("DISPLAY").is_err() {
        return;
    }
    let binary = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/debug/wcord");
    if !binary.exists() {
        eprintln!("skip: build the app first (cargo build -p wcord)");
        return;
    }
    let mut child = Command::new(&binary)
        // winit 0.30 picks Wayland whenever it is available; hide it to force X11.
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("RUST_LOG", "debug")
        .env("WCORD_DEBUG_HITS", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn wcord");
    let stderr = child.stderr.take().expect("stderr");
    let _app = App(child);
    let lines: Lines = Arc::new(Mutex::new(Vec::new()));
    let collected = lines.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            collected.lock().unwrap().push(line);
        }
    });

    let (connection, screen) = x11rb::connect(None).expect("X connection");
    let root = connection.setup().roots[screen].root;
    let deadline = Instant::now() + Duration::from_secs(20);
    let window = loop {
        if let Some(window) = find_window(&connection, root, "wcord") {
            break window;
        }
        if Instant::now() > deadline {
            eprintln!("skip: the wcord window did not appear");
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    };

    // Wait for the gateway to fill the guild rail so there is something to click.
    let deadline = Instant::now() + Duration::from_secs(40);
    let guilds = loop {
        let found = lines
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|line| line.contains("hit guild rows:"))
            .map(|line| rectangles(line))
            .filter(|rects| !rects.is_empty());
        if let Some(rects) = found {
            break rects;
        }
        if Instant::now() > deadline {
            eprintln!("skip: the app never reported guild buttons");
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    };

    // Click guilds until one switches the channel list. Every click must be
    // delivered at a position inside the button it targeted.
    let mut switched = false;
    for rect in guilds.iter().take(5) {
        let mark = lines.lock().unwrap().len();
        let before = {
            let guard = lines.lock().unwrap();
            guard
                .iter()
                .rev()
                .find(|line| line.contains("hit channel rows:"))
                .map(|line| channel_ids(line))
        };
        let scale = app_scale(&connection, root, window, &lines);
        let origin = connection
            .translate_coordinates(window, root, 0, 0)
            .unwrap()
            .reply()
            .unwrap();
        eprintln!(
            "clicking guild {rect:?} at logical center; scale {scale}; window {window} origin ({},{})",
            origin.dst_x, origin.dst_y
        );
        click(&connection, root, window, rect.0 + rect.2 / 2.0, rect.1 + rect.3 / 2.0, scale);
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut position = None;
        while Instant::now() < deadline && position.is_none() {
            std::thread::sleep(Duration::from_millis(50));
            position = line_after(&lines, mark, "click at").as_deref().and_then(click_position);
        }
        let (x, y) = position.expect("the click reached the app");
        assert!(
            x >= rect.0 && x <= rect.0 + rect.2 && y >= rect.1 && y <= rect.1 + rect.3,
            "click at ({x}, {y}) missed guild {rect:?}"
        );
        // The channel list for the newly selected guild must appear.
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            if let Some(after) = line_after(&lines, mark, "hit channel rows:").map(|line| channel_ids(&line)) {
                if before.as_ref() != Some(&after) && !after.is_empty() {
                    switched = true;
                    break;
                }
            }
        }
        if switched {
            break;
        }
    }
    assert!(switched, "clicking guilds never changed the channel list");

    // Right-clicking a guild opens the context menu.
    let mark = lines.lock().unwrap().len();
    let rect = guilds[0];
    let scale = app_scale(&connection, root, window, &lines);
    press(&connection, root, window, rect.0 + rect.2 / 2.0, rect.1 + rect.3 / 2.0, scale, 3);
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut menu = None;
    while Instant::now() < deadline && menu.is_none() {
        std::thread::sleep(Duration::from_millis(50));
        menu = line_after(&lines, mark, "context menu:");
    }
    let menu = menu.expect("right click opened a context menu");
    assert!(menu.contains("Copy server ID"), "{menu}");
    // Any click elsewhere dismisses it.
    click(&connection, root, window, 4.0, 4.0, scale);
}
