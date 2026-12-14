//! wcord - a native Discord client rendered with yhandi.

use std::io::Write;
use std::sync::{Arc, Mutex};
use wcord_core::{Config, Network};
use wcord_ui::WcordApp;
use winit::event::{Event, WindowEvent};
use winit::event_loop::{ControlFlow, EventLoop};
use yhandi_engine::backend::{opengl::OpenGLBackend, vulkan::VulkanBackend, RenderBackend};
use yhandi_engine::ui::UiCanvas;

fn main() {
    // `--version` also serves the self-updater's verification step.
    if std::env::args().any(|arg| arg == "--version" || arg == "-V") {
        println!("wcord {}", wcord_core::update::VERSION);
        return;
    }
    tune_allocator();
    init_logging();

    let config = Config::load();
    let requested = std::env::var("WCORD_BACKEND")
        .ok()
        .or_else(|| config.backend.clone())
        .unwrap_or_else(|| "vulkan".into());

    let event_loop = EventLoop::<()>::new().expect("create event loop");
    event_loop.set_control_flow(ControlFlow::Wait);

    match requested.to_ascii_lowercase().as_str() {
        "opengl" | "gl" | "gles" => run::<OpenGLBackend>(event_loop, config),
        _ => run::<VulkanBackend>(event_loop, config),
    }
}

/// Keep resident memory down from the first allocation: large blocks go
/// through mmap (returned to the OS on free instead of stranding in
/// fragmented arenas - font parsing peaks ~30 MB per font), free top
/// space is trimmed eagerly, and thread arenas are capped.
#[cfg(target_env = "gnu")]
fn tune_allocator() {
    extern "C" {
        fn mallopt(param: i32, value: i32) -> i32;
    }
    unsafe {
        mallopt(-3, 64 * 1024); // M_MMAP_THRESHOLD
        mallopt(-1, 64 * 1024); // M_TRIM_THRESHOLD
        mallopt(-8, 2); // M_ARENA_MAX
    }
}

#[cfg(not(target_env = "gnu"))]
fn tune_allocator() {}

#[cfg(target_env = "gnu")]
fn trim_allocator() {
    extern "C" {
        fn malloc_trim(pad: usize) -> i32;
    }
    unsafe {
        let _ = malloc_trim(0);
    }
}

#[cfg(not(target_env = "gnu"))]
fn trim_allocator() {}

/// Log to stderr and to a file, so a running session can be inspected
/// after the fact (the terminal is not always available).
fn init_logging() {
    let path = wcord_core::config::config_dir().join("wcord.log");
    let dir_ready = path.parent().map(|dir| std::fs::create_dir_all(dir).is_ok()).unwrap_or(false);
    // Keep the file small: start fresh when the last run got large.
    if dir_ready && std::fs::metadata(&path).map(|meta| meta.len() > 4 * 1024 * 1024).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    let file = if dir_ready {
        std::fs::OpenOptions::new().create(true).append(true).open(&path).ok()
    } else {
        None
    };
    let level = env_logger::Env::default()
        .default_filter_or("info,wcord=debug,wcord_core=debug,wcord_ui=debug");
    match file {
        Some(file) => {
            let tee = Tee { file };
            env_logger::Builder::from_env(level)
                .target(env_logger::Target::Pipe(Box::new(tee)))
                .init();
        }
        None => env_logger::Builder::from_env(level).init(),
    }
}

/// Writes each log record to the file and to stderr.
struct Tee {
    file: std::fs::File,
}

impl Write for Tee {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = self.file.write_all(buf);
        std::io::stderr().write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let _ = self.file.flush();
        std::io::stderr().flush()
    }
}

#[allow(deprecated)]
fn run<B: RenderBackend + 'static>(event_loop: EventLoop<()>, config: Config) {    // The proxy wakes the UI thread whenever a network worker has something
    // new. Mutex keeps us independent of whether the platform proxy is Sync.
    let proxy = Mutex::new(event_loop.create_proxy());
    let waker: wcord_core::Waker = Arc::new(move || {
        if let Ok(proxy) = proxy.lock() {
            let _ = proxy.send_event(());
        }
    });

    let (mut backend, window) = match B::new(&event_loop, "wcord") {
        Ok(pair) => pair,
        Err(error) => {
            eprintln!("wcord: could not create render backend: {error}");
            eprintln!("hint: try WCORD_BACKEND=opengl or check your Vulkan/OpenGL drivers");
            return;
        }
    };
    // The backend just parsed and dropped full font files (~30 MB each in
    // fontdue); hand whatever the arenas are holding back to the OS.
    trim_allocator();
    window.set_title("wcord");
    // The backends request 1280x720 at creation, but glutin's builder path
    // can drop it (observed: a 465x246 window with the login form clipped).
    // Re-request explicitly (restoring the saved size when sane) and keep
    // the window at a usable minimum size.
    let (init_w, init_h) = config
        .window_size
        .filter(|(w, h)| *w >= 960 && *h >= 600)
        .unwrap_or((1280, 720));
    window.set_min_inner_size(Some(winit::dpi::Size::Physical(winit::dpi::PhysicalSize::new(960, 600))));
    let _ = window.request_inner_size(winit::dpi::Size::Physical(winit::dpi::PhysicalSize::new(init_w, init_h)));
    // Restored below on the first redraws: monitor enumeration needs the
    // active event loop (winit 0.30), and the compositor's first
    // configure can override an early position request (same reason the
    // size is re-requested for the first frames).
    let mut restore_position = config.window_position;
    log::info!("window: created at {:?}, requested {init_w}x{init_h}", window.inner_size());

    let measurer = backend.create_measurer();
    let canvas_measurer = measurer.clone();

    let api_base = std::env::var("WCORD_API_BASE")
        .unwrap_or_else(|_| wcord_core::discord::rest::API_BASE.to_string());
    let gateway_url = std::env::var("WCORD_GATEWAY_URL")
        .unwrap_or_else(|_| wcord_core::discord::gateway::DEFAULT_GATEWAY_URL.to_string());
    let intents = std::env::var("WCORD_INTENTS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .or(Some(wcord_core::discord::gateway::DEFAULT_USER_INTENTS));
    let network = Network::spawn(waker.clone(), gateway_url, api_base, intents);

    let mut app = WcordApp::new(network, config, measurer, waker);
    app.bootstrap();

    // One canvas for the whole lifetime of the app: `clear()` keeps its
    // allocations, so a frame does not allocate the primitive buffers again.
    let scale = window.scale_factor() as f32 * app.config.ui_scale;
    let mut canvas = UiCanvas::new(backend.get_screen_size() / scale, scale, canvas_measurer);

    let mut size_requests = 0u32;
    event_loop
        .run(move |event, elwt| {
            if let Event::WindowEvent { event: WindowEvent::RedrawRequested, .. } = &event {
                if size_requests < 10 {
                    // Pre-map size requests are dropped by winit, and the
                    // compositor's first configure can override one request;
                    // keep asking for the first few frames until it sticks.
                    size_requests += 1;
                    let _ = window.request_inner_size(winit::dpi::Size::Physical(winit::dpi::PhysicalSize::new(init_w, init_h)));
                    if let Some((px, py)) = restore_position {
                        let on_a_monitor = elwt.available_monitors().any(|monitor| {
                            let origin = monitor.position();
                            let size = monitor.size();
                            px >= origin.x
                                && px < origin.x + size.width as i32
                                && py >= origin.y
                                && py < origin.y + size.height as i32
                        });
                        if on_a_monitor {
                            let _ = window.set_outer_position(winit::dpi::PhysicalPosition::new(px, py));
                        }
                        if size_requests >= 10 {
                            restore_position = None;
                        }
                    }
                    if size_requests == 10 {
                        log::info!("window: settled at {:?} pos {:?}", window.inner_size(), window.outer_position());
                    }
                }
                let scale = window.scale_factor() as f32 * app.config.ui_scale;
                app.scale = scale;
                let screen = backend.get_screen_size() / scale;
                app.screen_size = screen;
                canvas.screen_size = screen;
                canvas.scale_factor = scale;
                canvas.clear();
                app.draw(&mut canvas);
                if let Err(error) = backend.draw_frame(&canvas) {
                    log::error!("draw failed: {error}");
                }
                return;
            }
            app.handle_event(&event, elwt, &mut backend, &window);
            if app.should_quit {
                elwt.exit();
            }
        })
        .expect("event loop");
}
