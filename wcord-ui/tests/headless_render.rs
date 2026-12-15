//! Headless GUI tests: drive the real yhandi canvas without a display and
//! assert that the UI emits primitives and text where it should. This is the
//! part that can be verified in CI; pixels need a GPU.

use glam::Vec2;
use std::sync::Arc;
use wcord_core::discord::gateway::GatewayEvent;
use wcord_core::discord::login::LoginEvent;
use wcord_core::discord::model::GifResult;
use wcord_core::discord::model::{Call, Channel, Guild, Invite, InviteGuild, Message, User};
use wcord_core::discord::voice::VoiceEvent;
use wcord_core::{Config, Network};
use wcord_ui::app::{invite_code, reorder_guilds, toggle_gif, GifPicker, LoginField, Pending, Screen, WcordApp};
use yhandi_engine::ui::{TextMeasurer, UiCanvas};

/// Config isolated to a unique temp file (never the user's real config).
fn test_config() -> Config {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut config = Config::default();
    config.path_override = Some(
        std::env::temp_dir().join(format!("wcord-test-config-{}-{n}.json", std::process::id())),
    );
    config
}

fn test_app() -> WcordApp {
    let waker: wcord_core::Waker = Arc::new(|| {});
    let network = Network::spawn(
        waker.clone(),
        "ws://127.0.0.1:1".into(),
        "http://127.0.0.1:1".into(),
        None,
    );
    WcordApp::new(network, test_config(), TextMeasurer::new(7.5, 9.6), waker)
}

fn test_canvas() -> UiCanvas {
    UiCanvas::new(Vec2::new(1280.0, 720.0), 1.0, TextMeasurer::new(7.5, 9.6))
}

fn all_text(canvas: &UiCanvas) -> String {
    canvas
        .texts
        .iter()
        .flat_map(|command| command.spans.iter().map(|span| span.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn login_screen_draws_ui() {
    let mut app = test_app();
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("wcord"), "{text}");
    assert!(text.contains("Sign in to Discord"), "{text}");
    assert!(!canvas.primitives.is_empty());
    // Password form by default; the QR panel (and its buttons) on demand.
    assert!(text.contains("Email or phone"), "{text}");
    app.switch_login_mode(wcord_ui::app::LoginMode::Qr);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert!(app.hit.login_retry.w > 0.0);
    assert!(app.hit.login_cancel.w > 0.0);
}

fn seed_chat(app: &mut WcordApp) {
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10",
        "name": "Test Guild",
        "channels": [
            {"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}
        ],
        "members": [{"user": {"id": "1", "username": "alice"}}],
        "roles": []
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "20",
        "channel_id": "11",
        "content": "hello from headless",
        "author": {"id": "1", "username": "alice"},
        "timestamp": "2026-12-08T15:51:20.123000+00:00"
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
    app.active_guild = Some(10);
    app.active_channel = Some(11);
}

#[test]
fn chat_screen_draws_guild_channel_and_message() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Test Guild"), "{text}");
    // Header draws the "#" marker and the channel name as separate runs.
    assert!(text.contains("general"), "{text}");
    assert!(text.contains("Search"), "{text}");
    assert!(text.contains("hello from headless"), "{text}");
    assert!(!app.hit.channel_rows.is_empty());
    assert!(!app.hit.message_rows.is_empty());
}

#[test]
fn message_author_uses_nickname_and_highest_role_color() {
    use wcord_core::discord::model::Member;

    let mut app = test_app();
    app.screen = Screen::Main;
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10",
        "name": "Test Guild",
        "channels": [
            {"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}
        ],
        "members": [{"user": {"id": "1", "username": "alice"}}],
        "roles": [
            {"id": "13", "name": "red", "color": 16711680, "position": 3},
            {"id": "14", "name": "cyan", "color": 59135, "position": 9}
        ]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "20",
        "channel_id": "11",
        "content": "hello from headless",
        "author": {"id": "1", "username": "alice"},
        "timestamp": "2026-12-08T15:51:20.123000+00:00"
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
    app.active_guild = Some(10);
    app.active_channel = Some(11);

    let author_span = |canvas: &UiCanvas| {
        canvas
            .texts
            .iter()
            .flat_map(|c| c.spans.iter())
            .find(|s| s.text == "alice" || s.text == "Ally")
            .map(|s| (s.text.clone(), s.color))
    };

    // Before the member update: plain username, default color.
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let (name, _) = author_span(&canvas).expect("author drawn");
    assert_eq!(name, "alice");

    // Member gains a nickname and roles; the cached plan must refresh.
    let member: Member = serde_json::from_value(serde_json::json!({
        "user": {"id": "1", "username": "alice"},
        "nick": "Ally",
        "roles": ["13", "14"]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildMemberUpdate { guild_id: 10, member });
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let (name, color) = author_span(&canvas).expect("author drawn after update");
    assert_eq!(name, "Ally", "nickname replaces the username");
    // 0x00E5FF = highest colored role by position.
    assert!(
        (color.x - 0.0).abs() < 0.01 && (color.y - 229.0 / 255.0).abs() < 0.01 && (color.z - 1.0).abs() < 0.01,
        "author drawn in role color, got {color:?}"
    );
}

#[test]
fn sidebar_nests_threads_and_hover_exposes_thread_button() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let thread: Channel = serde_json::from_value(serde_json::json!({
        "id": "31",
        "type": 11,
        "name": "deploy talk",
        "guild_id": "10",
        "parent_id": "11",
        "last_message_id": "20"
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::ChannelCreate(Box::new(thread)));

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("deploy talk"), "{text}");
    assert!(app.hit.channel_rows.iter().any(|(id, _)| *id == 31));

    // Second pass with the mouse over the message reveals hover actions.
    let (_, _, row) = app.hit.message_rows[0];
    app.mouse = Some(Vec2::new(row.x + 40.0, row.y + 10.0));
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert!(
        app.hit.thread_buttons.iter().any(|(channel, message, _)| *channel == 11 && *message == 20),
        "{:?}",
        app.hit.thread_buttons
    );
}

#[test]
fn login_screen_shows_password_form_then_mfa() {
    let mut app = test_app();
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Email or phone"), "{text}");
    assert!(text.contains("Password"), "{text}");
    assert!(app.hit.login_fields.iter().any(|(field, _)| *field == LoginField::Email));
    assert!(app.hit.login_fields.iter().any(|(field, _)| *field == LoginField::Password));
    assert!(app.hit.login_submit.w > 0.0);
    // The QR websocket only starts when the QR tab is picked.
    assert!(app.qr_url.is_none());

    // Typing goes into the focused field, Tab moves focus.
    app.focused_login_input().insert("a@b.c");
    assert_eq!(app.login_email.text, "a@b.c");
    app.cycle_login_focus();
    assert_eq!(app.login_focus, LoginField::Password);

    // Discord asks for a second factor: the code field appears and is focused.
    app.handle_login(LoginEvent::MfaRequired { ticket: "t".into(), methods: vec!["totp".into()] });
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert!(all_text(&canvas).contains("Authenticator code"));
    assert_eq!(app.login_focus, LoginField::Mfa);

    // Errors are shown on the card.
    app.handle_login(LoginEvent::Error("Invalid login".into()));
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert!(all_text(&canvas).contains("Invalid login"));
}

#[test]
fn emoji_picker_draws_cells() {
    let mut app = test_app();
    app.screen = Screen::Main;
    app.emoji_picker = Some(wcord_ui::app::EmojiPicker {
        target: None,
        anchor: wcord_ui::app::Rect::new(200.0, 300.0, 100.0, 20.0),
        ..Default::default()
    });
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert_eq!(app.hit.emoji_cells.len(), wcord_ui::app::QUICK_EMOJI.len());
    // The grid stays inside the screen.
    for (_, rect) in &app.hit.emoji_cells {
        assert!(rect.x >= 0.0 && rect.right() <= 1280.0, "{rect:?}");
        assert!(rect.y >= 0.0 && rect.bottom() <= 720.0, "{rect:?}");
    }
}

#[test]
fn emoji_picker_keyboard_navigation_inserts_on_choose() {
    let mut app = test_app();
    app.screen = Screen::Main;
    app.emoji_picker = Some(wcord_ui::app::EmojiPicker {
        target: None,
        anchor: wcord_ui::app::Rect::new(200.0, 300.0, 100.0, 20.0),
        ..Default::default()
    });
    let flat = app.emoji_flat();
    assert!(!flat.is_empty(), "quick emoji listed");
    app.emoji_move_selection(1, 0);
    let chosen = app.emoji_flat()[app.emoji_picker.as_ref().unwrap().selected].clone();
    assert_eq!(chosen, flat[1]);
    app.pick_emoji(chosen.clone());
    assert!(app.emoji_picker.is_none(), "picker closes after choosing");
    assert!(app.composer.text.contains(&chosen), "chosen emoji inserted: {}", app.composer.text);
}

#[test]
fn friends_view_and_profile_panel_draw() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.relationships = vec![serde_json::from_value(serde_json::json!({
        "id": "1", "type": 1, "user": {"id": "1", "username": "alice"}
    }))
    .unwrap()];
    app.friends_open = true;
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Friends"), "{text}");
    assert!(text.contains("alice"), "{text}");
    assert!(!app.hit.friend_rows.is_empty(), "friend row clickable");
    assert!(
        app.hit.friend_actions.iter().any(|(_, action, _)| *action == wcord_ui::app::FriendAction::Remove),
        "friend rows offer Remove"
    );

    // A friend's custom status becomes the row subtitle.
    let presence: wcord_core::discord::model::Presence = serde_json::from_value(serde_json::json!({
        "user": {"id": "1", "username": "alice"}, "status": "online",
        "activities": [{"name": "Custom Status", "type": 4, "state": "shipping wcord"}]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::PresenceUpdate { guild_id: None, presence });
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("shipping wcord"), "custom status subtitle:\n{text}");

    // Without a custom status, the rich activity shows instead.
    let presence: wcord_core::discord::model::Presence = serde_json::from_value(serde_json::json!({
        "user": {"id": "1", "username": "alice"}, "status": "online",
        "activities": [{"name": "Rocket League", "type": 0, "details": "Ranked Doubles"}]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::PresenceUpdate { guild_id: None, presence });
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Playing Rocket League"), "activity subtitle:\n{text}");
    assert!(text.contains("Ranked Doubles"), "activity details:\n{text}");

    // An incoming request offers Accept and Ignore, and acting on it queues a
    // relationship request.
    app.relationships = vec![serde_json::from_value(serde_json::json!({
        "id": "2", "type": 3, "user": {"id": "2", "username": "bob"}
    }))
    .unwrap()];
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let labels: Vec<_> = app.hit.friend_actions.iter().map(|(_, action, _)| *action).collect();
    assert!(labels.contains(&wcord_ui::app::FriendAction::Accept), "{labels:?}");
    assert!(labels.contains(&wcord_ui::app::FriendAction::Ignore), "{labels:?}");
    app.friend_action(2, wcord_ui::app::FriendAction::Accept);
    assert!(
        app.pending.values().any(|pending| matches!(pending, wcord_ui::app::Pending::FriendAction { .. })),
        "accept queued a REST request"
    );

    app.friends_open = false;
    app.profile = Some(wcord_ui::app::ProfileView {
        user_id: 1,
        loading: false,
        data: Some(
            serde_json::from_value(serde_json::json!({
                "user": {"id": "1", "username": "alice", "global_name": "Alice"},
                "user_profile": {"bio": "hello bio"},
                "mutual_guilds": [{"id": "10"}],
                "guild_member": {"joined_at": "2026-01-02T03:04:05+00:00"}
            }))
            .unwrap(),
        ),
        ..Default::default()
    });
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Alice"), "{text}");
    assert!(text.contains("hello bio"), "{text}");
    assert!(text.contains("Member since 2026-01-02"), "{text}");
    assert!(app.hit.profile_close.w > 0.0);
    assert!(app.hit.profile_message.w > 0.0);
}

#[test]
fn voice_channel_lists_its_participants() {
    let mut app = test_app();
    app.screen = Screen::Main;
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10",
        "name": "Test Guild",
        "channels": [{"id": "12", "type": 2, "name": "Voice"}],
        "members": [{"user": {"id": "1", "username": "alice"}}],
        "voice_states": [{"guild_id": "10", "channel_id": "12", "user_id": "1", "session_id": "s"}]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    app.active_guild = Some(10);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("alice"), "participant under the voice channel: {text}");
}

#[test]
fn screen_picker_lists_capture_sources() {
    use wcord_ui::screen_pick::ScreenSource;

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.screen_picker = Some(vec![
        ScreenSource { name: "Entire screen".into(), x: 0, y: 0, width: 1280, height: 720 },
        ScreenSource { name: "Firefox".into(), x: 10, y: 10, width: 800, height: 600 },
    ]);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Share your screen"), "{text}");
    assert!(text.contains("System picker (PipeWire)"), "{text}");
    assert!(text.contains("Firefox"), "{text}");
    assert!(text.contains("1280x720"), "{text}");
    assert_eq!(app.hit.screen_picker_rows.len(), 2);
    assert!(app.hit.screen_picker_close.w > 0.0);
    assert!(app.hit.screen_picker_portal.w > 0.0);

    // Choosing the portal row closes the chooser and asks the voice worker.
    app.start_portal_screen_share();
    assert!(app.screen_picker.is_none());
    assert!(app.screen_sharing);
}

#[test]
fn share_button_only_shows_in_a_call() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert!(app.hit.voice_screen.w <= 0.0, "no share button outside a call");
    app.voice_channel = Some(11);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert!(app.hit.voice_screen.w > 0.0, "share button while in a call");
}

#[test]
fn voice_video_frame_draws_a_tile() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let texture_id = wcord_ui::media::url_id("voice-video:42");
    let frame = wcord_core::video::VideoFrame {
        width: 2,
        height: 2,
        rgba: vec![255u8; 2 * 2 * 4].into(),
        generation: 7,
    };
    app.handle_voice(VoiceEvent::VideoFrame { user_id: 1, ssrc: 42, frame });
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let image = canvas
        .images
        .iter()
        .find(|image| image.id == texture_id)
        .expect("video tile is uploaded to the image atlas");
    assert_eq!((image.width, image.height), (2, 2));
    assert_eq!(image.generation, 7);
}

#[test]
fn voice_channel_is_listed_and_mute_toggles() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let voice: Channel = serde_json::from_value(serde_json::json!({
        "id": "12", "type": 2, "name": "General VC", "guild_id": "10", "position": 1
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::ChannelCreate(Box::new(voice)));
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert!(all_text(&canvas).contains("General VC"));
    assert!(app.hit.channel_rows.iter().any(|(id, _)| *id == 12), "voice channel has a row");
    assert!(app.hit.voice_mute.w > 0.0, "mic button drawn");

    assert!(!app.self_mute && !app.self_deaf);
    app.toggle_mute();
    assert!(app.self_mute);
    app.toggle_deafen();
    assert!(app.self_deaf && app.self_mute, "deafen implies mute");
}

#[test]
fn gif_picker_keyboard_navigation_selects_and_chooses() {
    let mut app = test_app();
    app.screen = Screen::Main;
    let results: Vec<GifResult> = (0..5)
        .map(|i| GifResult {
            id: format!("{i}"),
            src: format!("https://example.com/{i}.gif"),
            ..Default::default()
        })
        .collect();
    app.gif_picker = Some(GifPicker { results, loading: false, ..Default::default() });
    assert_eq!(app.gif_chosen_url(), None, "no selection until navigation starts");
    app.gif_move_selection(1, 0);
    assert_eq!(app.gif_chosen_url().as_deref(), Some("https://example.com/1.gif"));
    app.gif_move_selection(0, 1);
    assert_eq!(app.gif_chosen_url().as_deref(), Some("https://example.com/4.gif"));
    app.gif_move_selection(10, 10);
    assert_eq!(app.gif_chosen_url().as_deref(), Some("https://example.com/4.gif"), "clamped to last");
    app.gif_move_selection(0, -10);
    assert_eq!(app.gif_chosen_url().as_deref(), Some("https://example.com/1.gif"), "clamped to first row");
}

#[test]
fn embed_video_renders_as_playable_attachment() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "21",
        "channel_id": "11",
        "content": "watch this",
        "author": {"id": "1", "username": "alice"},
        "timestamp": "2026-12-08T15:52:20.123000+00:00",
        "embeds": [{
            "type": "video", "title": "clip",
            "video": {"url": "https://example.com/clip.mp4", "width": 640, "height": 360}
        }]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert!(
        app.hit.attachment_buttons.iter().any(|(url, _, _, _)| url == "https://example.com/clip.mp4"),
        "embed video becomes a playable attachment: {:?}",
        app.hit.attachment_buttons
    );
    assert!(all_text(&canvas).contains("[video] clip"), "video label drawn");
}

#[test]
fn gif_picker_draws_results() {
    let mut app = test_app();
    app.screen = Screen::Main;
    app.gif_picker = Some(GifPicker {
        query: wcord_ui::widgets::TextInput::default(),
        results: vec![GifResult {
            id: "1".into(),
            title: "cat".into(),
            src: "http://127.0.0.1:1/cat.gif".into(),
            ..Default::default()
        }],
        loading: false,
        scroll: 0.0,
        saved: false,
        ..Default::default()
    });
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert!(app.hit.gif_panel.w > 0.0);
    assert_eq!(app.hit.gif_cells.len(), 1, "one GIF cell");
    assert!(all_text(&canvas).contains("search GIFs"), "search field drawn");
}

#[test]
fn overlays_use_a_higher_layer_than_chat_text() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.viewer = Some(wcord_ui::app::ViewerImage {
        id: 1234,
        url: "http://127.0.0.1:1/image.png".into(),
        filename: "cat.png".into(),
        ..Default::default()
    });
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    // Chat text stays on layer 0; the viewer draws shapes and text on top.
    assert!(canvas.texts.iter().any(|t| t.layer == 0.0));
    assert!(canvas.texts.iter().any(|t| t.layer == 1.0));
    assert!(canvas.primitives.iter().any(|p| p.layer == 1.0));
}

#[test]
fn image_viewer_and_drop_overlay_draw() {
    let mut app = test_app();
    app.screen = Screen::Main;

    // Image viewer: a full-window dim layer plus the filename hint.
    app.viewer = Some(wcord_ui::app::ViewerImage {
        id: 1234,
        url: "http://127.0.0.1:1/image.png".into(),
        filename: "cat.png".into(),
        ..Default::default()
    });
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("cat.png"), "{text}");
    assert!(text.contains("click or Esc to close"), "{text}");
    assert!(!canvas.primitives.is_empty());

    // Drop overlay while a file hovers over the window.
    app.viewer = None;
    app.drag_hover = true;
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Drop files to attach"), "{text}");
}

#[test]
fn search_finds_and_jumps_to_cached_message() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);

    app.open_search();
    app.search.set("headless");
    app.refresh_search();
    assert_eq!(app.search_results.len(), 1);

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("1 result(s)"), "{text}");
    assert!(text.contains("hello from headless"), "{text}");
    assert!(!app.hit.search_rows.is_empty());

    app.activate_search_result(0);
    assert!(!app.search_open);
    assert_eq!(app.active_channel, Some(11));
    assert_eq!(app.pending_jump, Some((11, 20)));
}

#[test]
fn settings_overlay_draws_and_registers_rows() {
    let mut app = test_app();
    app.screen = Screen::Settings;
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Settings"), "{text}");
    // Full-window Discord-style layout with a vertical nav.
    for label in ["Account", "Voice", "Appearance", "Plugins"] {
        assert!(text.contains(label), "missing {label}: {text}");
    }
    assert_eq!(app.hit.settings_tabs.len(), 4);
    assert!(app.hit.settings_panel.w > 700.0, "settings uses the window");
    assert!(!app.settings_entries.is_empty());
    assert!(!app.hit.settings_rows.is_empty());
}

#[test]
fn invite_links_and_gif_saving() {
    assert_eq!(invite_code("https://discord.gg/abc123"), "abc123");
    assert_eq!(invite_code("https://discord.com/invite/xyz?event=1"), "xyz");
    assert_eq!(invite_code("  plain-code/  "), "plain-code");
    assert_eq!(invite_code(""), "");

    let gif = GifResult { id: "1".into(), src: "https://x/cat.gif".into(), ..Default::default() };
    let mut saved = Vec::new();
    assert!(toggle_gif(&mut saved, gif.clone()));
    assert_eq!(saved.len(), 1);
    assert!(!toggle_gif(&mut saved, gif));
    assert!(saved.is_empty());
}

#[test]
fn add_server_dialog_previews_and_joins() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.open_add_server();
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Add a server"), "{text}");
    assert!(text.contains("Join with invite"), "{text}");
    assert!(text.contains("Discover servers"), "{text}");
    assert!(app.hit.add_server_input.w > 0.0);
    assert!(app.hit.add_server_button.w > 0.0, "rail has a plus button");
    assert_eq!(app.hit.add_server_tabs.len(), 2);

    // A resolved invite shows the guild preview and a join button.
    if let Some(panel) = &mut app.add_server {
        panel.preview = Some(Invite {
            code: "abc".into(),
            guild: Some(InviteGuild { id: 99, name: "Cool Server".into(), ..Default::default() }),
            approximate_member_count: Some(1234),
            approximate_presence_count: Some(56),
            ..Default::default()
        });
    }
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Cool Server"), "{text}");
    assert!(text.contains("1234 members - 56 online"), "{text}");
    assert!(app.hit.add_server_join.w > 0.0);
    app.join_invite();
    assert!(app.pending.values().any(|pending| matches!(pending, Pending::JoinServer { .. })));
}

#[test]
fn saved_gifs_have_their_own_tab() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let gif = GifResult { id: "1".into(), title: "cat".into(), src: "http://127.0.0.1:1/cat.gif".into(), ..Default::default() };
    app.config.saved_gifs = vec![gif.clone()];
    app.gif_picker = Some(GifPicker { results: vec![gif], saved: true, ..Default::default() });
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Saved"), "{text}");
    assert_eq!(app.hit.gif_tabs.len(), 2);
    assert_eq!(app.hit.gif_stars.len(), 1);
}

#[test]
fn attachments_can_be_sent_without_text() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.active_channel = Some(11);
    let path = std::env::temp_dir().join(format!("wcord-attach-{}", std::process::id()));
    std::fs::write(&path, b"data").unwrap();
    app.attachments.push(path.clone());
    app.composer.clear();
    app.send_composer();
    assert!(
        app.pending.values().any(|pending| matches!(pending, Pending::Send { files, .. } if !files.is_empty())),
        "attachment-only send queued"
    );
    assert!(app.attachments.is_empty());
    std::fs::remove_file(&path).ok();
}

#[test]
fn friend_request_can_be_sent_by_username() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.friends_open = true;
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert!(app.hit.friend_add_input.w > 0.0);
    assert!(app.hit.friend_add_button.w > 0.0);
    app.friend_input.insert("bob");
    app.send_friend_request();
    assert!(app.pending.values().any(|pending| matches!(pending, Pending::AddFriendByName)));
    assert!(app.friend_input.text.is_empty());
}

#[test]
fn viewer_loads_a_full_quality_copy() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    // A unique local image server so the full-size cache id is fresh.
    let source = image::RgbaImage::from_pixel(320, 200, image::Rgba([200, 20, 20, 255]));
    let mut png = Vec::new();
    source
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                png.len()
            );
            let _ = stream.write_all(&png);
        }
    });

    let url = format!("http://{addr}/view.png");
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let view_id = wcord_ui::media::url_id(&format!("{}#viewer", url));
    app.viewer = Some(wcord_ui::app::ViewerImage {
        id: wcord_ui::media::url_id(&url),
        url,
        filename: "view.png".into(),
        ..Default::default()
    });
    let mut found = None;
    let mut last_text = String::new();
    for _ in 0..200 {
        app.drain_network();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        last_text = all_text(&canvas);
        if let Some(image) = canvas
            .primitives
            .iter()
            .find(|p| p.primitive_type == 2 && p.rect.z > 200.0)
        {
            found = Some(image.rect);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        found.is_some(),
        "viewer image was never drawn (media loaded: {}, text: {last_text})",
        app.media.get(view_id).is_some()
    );
}

#[test]
fn message_layouts_are_cached_between_frames() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.active_channel = Some(11);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let first = app.plan_cache.borrow().len();
    assert!(first > 0, "layouts were cached");
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert_eq!(app.plan_cache.borrow().len(), first, "same frame reuses entries");
}

#[test]
fn media_attachments_get_play_buttons() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.active_channel = Some(11);
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "21",
        "channel_id": "11",
        "content": "",
        "author": {"id": "1", "username": "alice"},
        "timestamp": "2026-12-08T15:52:20.123000+00:00",
        "attachments": [
            {"id": "1", "filename": "song.mp3", "size": 1234, "url": "http://127.0.0.1:1/song.mp3", "content_type": "audio/mpeg"},
            {"id": "2", "filename": "clip.mp4", "size": 9999, "url": "http://127.0.0.1:1/clip.mp4", "content_type": "video/mp4"},
            {"id": "3", "filename": "voice.ogg", "size": 42, "url": "http://127.0.0.1:1/voice.ogg", "content_type": "audio/ogg"},
            {"id": "4", "filename": "notes.txt", "size": 12, "url": "http://127.0.0.1:1/notes.txt", "content_type": "text/plain"}
        ]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert_eq!(app.hit.attachment_buttons.len(), 3, "mp3, mp4 and ogg are playable");
    assert!(all_text(&canvas).contains("song.mp3"));
}

#[test]
fn video_overlay_publishes_frames_as_textures() {
    use std::sync::Mutex;
    use wcord_core::video::{VideoFrame, VideoShared, VideoSlot};
    use wcord_ui::app::VideoView;

    let mut app = test_app();
    app.screen = Screen::Main;
    let slot: VideoSlot = Arc::new(Mutex::new(VideoShared {
        frame: Some(VideoFrame {
            width: 2,
            height: 2,
            rgba: Arc::from(vec![255u8; 16]),
            generation: 5,
        }),
        finished: false,
        error: None,
        position_sec: 0.0,
        duration_sec: 0.0,
    }));
    app.video = Some(VideoView { name: "clip.mp4".into(), slot, texture_id: 777, generation: 0, paused: false });
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert!(
        canvas.images.iter().any(|image| image.id == 777 && image.generation == 5),
        "the decoded frame is queued as a texture update"
    );
    assert!(all_text(&canvas).contains("clip.mp4"));
}

#[test]
fn dm_call_rings_accepts_and_hangs_up() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.state.me = Some(serde_json::from_value::<User>(serde_json::json!({"id": "1", "username": "me"})).unwrap());
    let dm: Channel = serde_json::from_value(serde_json::json!({
        "id": "30", "type": 1, "recipients": [{"id": "2", "username": "bob"}]
    }))
    .unwrap();
    app.state.insert_channel(dm);
    app.active_channel = Some(30);
    app.call = Some(serde_json::from_value::<Call>(serde_json::json!({
        "channel_id": "30",
        "voice_states": [{"user": {"id": "2", "username": "bob"}, "session_id": "s"}]
    }))
    .unwrap());

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("bob is calling"), "{text}");
    assert!(app.hit.call_accept.w > 0.0);
    assert!(app.hit.call_decline.w > 0.0);

    app.accept_call();
    assert_eq!(app.voice_channel, Some(30));
    app.voice_connected = true;
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("In a call"), "{text}");
    assert!(app.hit.call_hangup.w > 0.0);

    app.decline_call();
    app.hang_up_call();
    assert_eq!(app.voice_channel, None);
    assert!(app.call.is_none());
}

#[test]
fn call_stage_shows_participants_controls_and_video_once() {
    use wcord_core::video::VideoFrame;

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.state.me = Some(serde_json::from_value::<User>(serde_json::json!({"id": "1", "username": "me"})).unwrap());
    let dm: Channel = serde_json::from_value(serde_json::json!({
        "id": "30", "type": 1, "recipients": [{"id": "2", "username": "bob"}]
    }))
    .unwrap();
    app.state.insert_channel(dm);
    app.active_channel = Some(30);
    app.call = Some(serde_json::from_value::<Call>(serde_json::json!({
        "channel_id": "30",
        "voice_states": [{"user": {"id": "2", "username": "bob"}, "session_id": "s"}]
    }))
    .unwrap());
    app.accept_call();
    app.voice_connected = true;

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    // Stage buttons exist and messages start below the ~220px stage.
    assert!(app.hit.stage_mute.w > 0.0 && app.hit.stage_screen.w > 0.0, "stage controls drawn");
    assert!(app.hit.call_hangup.w > 0.0);
    assert!(app.hit.messages_area.y > 250.0, "stage pushes messages down, got y={}", app.hit.messages_area.y);
    assert!(all_text(&canvas).contains("bob"));

    // Bob's video renders on the stage exactly once (no PiP duplicate).
    app.voice_video.insert(
        2,
        wcord_ui::app::VoiceVideo {
            ssrc: 9,
            frame: VideoFrame { width: 320, height: 180, rgba: Arc::from(vec![0u8; 320 * 180 * 4]), generation: 3 },
            texture_id: 4242,
        },
    );
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let shown = canvas.images.iter().filter(|image| image.id == 4242).count();
    assert_eq!(shown, 1, "stage tile drawn once, PiP suppressed");
}

#[test]
fn guild_voice_view_shows_stage_when_connected_and_join_when_not() {
    let mut app = test_app();
    app.screen = Screen::Main;
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10",
        "name": "Test Guild",
        "channels": [
            {"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0},
            {"id": "15", "type": 2, "name": "Lounge", "guild_id": "10", "position": 1}
        ],
        "members": [
            {"user": {"id": "1", "username": "alice"}},
            {"user": {"id": "2", "username": "bob"}}
        ],
        "voice_states": [
            {"guild_id": "10", "channel_id": "15", "user_id": "2", "session_id": "s"}
        ],
        "roles": []
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    app.state.me = Some(serde_json::from_value::<User>(serde_json::json!({"id": "1", "username": "alice"})).unwrap());
    app.active_guild = Some(10);
    app.active_channel = Some(15);

    // Not connected: join invitation, no stage controls.
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Join Voice"), "{text}");
    assert!(app.hit.voice_join.w > 0.0);
    assert_eq!(app.hit.stage_mute.w, 0.0);

    // Connected: full stage with participants and controls, no join panel.
    app.voice_channel = Some(15);
    app.voice_connected = true;
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("In a call"), "{text}");
    assert!(text.contains("bob"), "{text}");
    assert!(!text.contains("Join Voice"), "{text}");
    assert!(app.hit.stage_mute.w > 0.0 && app.hit.call_hangup.w > 0.0);
    assert_eq!(app.hit.voice_join.w, 0.0);
    // The composer is not part of the voice view.
    assert_eq!(app.hit.composer.w, 0.0);
}

#[test]
fn new_messages_bar_appears_when_scrolled_up_past_unread() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    // Twenty messages, 20..=39; the account read up to 24.
    for id in 21..40u64 {
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": id.to_string(),
            "channel_id": "11",
            "content": format!("message {id}"),
            "author": {"id": "1", "username": "alice"},
            "timestamp": "2026-12-08T15:51:20.123000+00:00"
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
    }
    app.state.mark_read(11, Some(24));
    app.select_channel(11);
    assert_eq!(app.unread_anchor.get(&11), Some(&(24, 39)), "select snapshots the unread span");

    // At the bottom the bar is hidden.
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert!(!all_text(&canvas).contains("new messages"), "{}", all_text(&canvas));
    assert_eq!(app.hit.mark_read_bar.w, 0.0);

    // Scrolled up: the bar shows the unread count and first-unread time.
    app.scroll.insert(11, 100_000.0);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("10+ new messages since 15:51"), "{text}");
    assert!(text.contains("Mark As Read"), "{text}");
    assert!(app.hit.mark_read_bar.w > 0.0);
}

#[test]
fn mentions_are_colored_and_self_mentions_get_a_pill() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.state.me = Some(serde_json::from_value::<User>(serde_json::json!({"id": "1", "username": "alice"})).unwrap());
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "21",
        "channel_id": "11",
        "content": "hey <@1> look at <@2> and <#11> now",
        "author": {"id": "2", "username": "bob"},
        "timestamp": "2026-12-08T15:52:20.123000+00:00"
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
    app.active_guild = Some(10);
    app.active_channel = Some(11);

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let spans: Vec<_> = canvas.texts.iter().flat_map(|c| c.spans.iter()).collect();
    let self_span = spans.iter().find(|s| s.text == "@alice").expect("self-mention is its own span");
    assert_eq!(self_span.color, glam::Vec4::new(1.0, 1.0, 1.0, 1.0), "self-mention drawn white on its pill");
    let other_span = spans.iter().find(|s| s.text.starts_with("@unknown") || s.text.starts_with("@bob")).expect("other mention is its own span");
    assert_ne!(other_span.color, glam::Vec4::new(1.0, 1.0, 1.0, 1.0), "other mentions are not pill-white");
    assert!(spans.iter().any(|s| s.text == "#general"), "channel mentions are tokenized too");
}

#[test]
fn date_dividers_split_days() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let next: Message = serde_json::from_value(serde_json::json!({
        "id": "21",
        "channel_id": "11",
        "content": "next day",
        "author": {"id": "1", "username": "alice"},
        "timestamp": "2026-12-09T09:00:00.123000+00:00"
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(next)));

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("December 8, 2026"), "{text}");
    assert!(text.contains("December 9, 2026"), "{text}");
}

#[test]
fn dm_rows_show_activity_group_size_and_call_state() {
    use wcord_core::discord::model::Presence;

    let mut app = test_app();
    app.screen = Screen::Main;
    let dm: Channel = serde_json::from_value(serde_json::json!({
        "id": "30", "type": 1, "recipients": [{"id": "2", "username": "bob"}]
    }))
    .unwrap();
    app.state.insert_channel(dm);
    let group: Channel = serde_json::from_value(serde_json::json!({
        "id": "31", "type": 3, "name": "squad",
        "recipients": [
            {"id": "2", "username": "bob"},
            {"id": "3", "username": "carol"},
            {"id": "4", "username": "dave"}
        ]
    }))
    .unwrap();
    app.state.insert_channel(group);
    let presence: Presence = serde_json::from_value(serde_json::json!({
        "user": {"id": "2", "username": "bob"},
        "status": "online",
        "activities": [{"name": "Rocket League", "type": 0}]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::PresenceUpdate { guild_id: None, presence });
    app.active_channel = Some(30);

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Rocket League"), "{text}");
    assert!(text.contains("3 Members"), "{text}");

    // While in the call, the DM row says so instead of the activity.
    app.voice_channel = Some(30);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("In a call"), "{text}");
}

#[test]
fn links_are_colored_clickable_and_trailing_punctuation_trimmed() {
    assert!(wcord_ui::app::is_openable_url("https://example.com/x?y=1"));
    assert!(wcord_ui::app::is_openable_url("http://example.com"));
    assert!(!wcord_ui::app::is_openable_url("file:///etc/passwd"));
    assert!(!wcord_ui::app::is_openable_url("javascript:alert(1)"));
    assert!(!wcord_ui::app::is_openable_url("https://exa mple.com"));

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "21",
        "channel_id": "11",
        "content": "see https://example.com/page?a=1. and http://x.io/(a) end",
        "author": {"id": "1", "username": "alice"},
        "timestamp": "2026-12-08T15:52:20.123000+00:00"
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let urls: Vec<&str> = app.hit.link_buttons.iter().map(|(u, _)| u.as_str()).collect();
    assert_eq!(urls, vec!["https://example.com/page?a=1", "http://x.io/(a)"]);
    assert!(app.hit.link_buttons.iter().all(|(_, r)| r.w > 0.0 && r.h > 0.0));
    let span = canvas
        .texts
        .iter()
        .flat_map(|c| c.spans.iter())
        .find(|s| s.text == "https://example.com/page?a=1")
        .expect("url drawn as its own span");
    let link = app.theme.text_link;
    assert_eq!(span.color, glam::Vec4::new(link[0], link[1], link[2], link[3]), "urls use the link color");
}

#[test]
fn forum_header_uses_forum_icon_and_stage_opens_voice_view() {
    let mut app = test_app();
    app.screen = Screen::Main;
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10",
        "name": "Test Guild",
        "channels": [
            {"id": "16", "type": 15, "name": "ideas", "guild_id": "10", "position": 0},
            {"id": "17", "type": 13, "name": "Town Hall", "guild_id": "10", "position": 1}
        ],
        "members": [],
        "roles": []
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    app.active_guild = Some(10);

    // Forum channels get the forum glyph in the header instead of "#".
    app.active_channel = Some(16);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains('\u{e8af}'), "forum icon drawn: {text}");
    assert!(text.contains("ideas"), "{text}");

    // Stage channels open the voice view (join panel when not connected).
    app.active_channel = Some(17);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Join Voice"), "{text}");
    assert!(app.hit.voice_join.w > 0.0);
}

#[test]
fn voice_view_grid_wraps_many_participants_at_full_size() {
    let members: Vec<_> = (0..10)
        .map(|i| serde_json::json!({"user": {"id": (100 + i).to_string(), "username": format!("bot{i}")}}))
        .collect();
    let voice_states: Vec<_> = (0..10)
        .map(|i| serde_json::json!({"guild_id": "10", "channel_id": "15", "user_id": (100 + i).to_string(), "session_id": "s"}))
        .collect();
    let mut app = test_app();
    app.screen = Screen::Main;
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10",
        "name": "Test Guild",
        "channels": [
            {"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0},
            {"id": "15", "type": 2, "name": "Lounge", "guild_id": "10", "position": 1}
        ],
        "members": members,
        "voice_states": voice_states,
        "roles": []
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    app.state.me = Some(serde_json::from_value::<User>(serde_json::json!({"id": "1", "username": "alice"})).unwrap());
    app.active_guild = Some(10);
    app.active_channel = Some(15);
    app.voice_channel = Some(15);
    app.voice_connected = true;
    app.config.show_member_list = false;

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let chat_left = app.hit.sidebar_area.right();
    // 11 participants (10 bots + me). In the full-height voice view the
    // tiles wrap into rows at the 160px cap instead of shrinking into
    // one long row: avatar circles have radius 80.
    let big: Vec<_> = canvas
        .primitives
        .iter()
        .filter(|p| p.border_radius >= 79.0 && p.rect.x > chat_left)
        .collect();
    assert!(big.len() >= 11, "expected at least 11 full-size stage avatars, got {}", big.len());
    for p in &big {
        assert!(p.rect.z > 150.0 && p.rect.z < 170.0, "tile diameter ~160, got rect {:?}", p.rect);
        assert!(p.rect.x > chat_left && p.rect.x + p.rect.z <= 1280.0, "tile inside the stage: {:?}", p.rect);
    }
    // More than one row: avatar centers span multiple distinct y bands.
    let mut ys: Vec<i32> = big.iter().map(|p| p.rect.y as i32).collect();
    ys.sort();
    ys.dedup();
    assert!(ys.len() >= 2, "tiles wrapped into multiple rows, ys={ys:?}");
}

#[test]
fn local_preview_frame_becomes_my_stage_tile_and_clears() {
    use wcord_core::discord::voice::VoiceEvent;
    use wcord_core::video::VideoFrame;

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.state.me = Some(serde_json::from_value::<User>(serde_json::json!({"id": "1", "username": "alice"})).unwrap());
    let dm: Channel = serde_json::from_value(serde_json::json!({
        "id": "30", "type": 1, "recipients": [{"id": "2", "username": "bob"}]
    }))
    .unwrap();
    app.state.insert_channel(dm);
    app.active_guild = None;
    app.active_channel = Some(30);
    app.voice_channel = Some(30);
    app.voice_connected = true;
    app.camera_on = true;
    app.cameras = vec!["/dev/video0".into()];

    app.handle_voice(VoiceEvent::LocalVideoFrame {
        frame: VideoFrame { width: 320, height: 180, rgba: Arc::from(vec![0u8; 320 * 180 * 4]), generation: 1 },
    });
    assert!(app.voice_video.contains_key(&1), "preview lands on my tile");

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let texture_id = app.voice_video.get(&1).map(|v| v.texture_id).unwrap();
    let shown = canvas.images.iter().filter(|i| i.id == texture_id).count();
    assert_eq!(shown, 1, "preview tile drawn once on the stage");

    // Stopping the camera removes the tile.
    app.toggle_camera();
    assert!(!app.camera_on);
    assert!(!app.voice_video.contains_key(&1));
}

#[test]
fn forum_view_lists_posts_and_hides_the_composer() {
    let mut app = test_app();
    app.screen = Screen::Main;
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10",
        "name": "Test Guild",
        "channels": [
            {"id": "20", "type": 15, "name": "help-forum", "guild_id": "10", "position": 0},
            {"id": "21", "type": 11, "name": "How do I compile?", "guild_id": "10", "parent_id": "20", "owner_id": "2", "message_count": 7, "last_message_id": "300", "thread_metadata": {"archived": false, "locked": false, "auto_archive_duration": 60}},
            {"id": "22", "type": 11, "name": "Postmortem", "guild_id": "10", "parent_id": "20", "owner_id": "1", "message_count": 2, "last_message_id": "200", "thread_metadata": {"archived": false, "locked": true, "auto_archive_duration": 60}}
        ],
        "members": [
            {"user": {"id": "1", "username": "alice"}},
            {"user": {"id": "2", "username": "bob"}}
        ],
        "roles": []
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    app.active_guild = Some(10);
    app.active_channel = Some(20);

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("How do I compile?"), "{text}");
    assert!(text.contains("Postmortem"), "{text}");
    assert!(text.contains("bob - 7 messages"), "{text}");
    assert!(text.contains("Locked"), "{text}");
    assert!(text.contains("Create Post"), "{text}");
    assert_eq!(app.hit.forum_post_rows.len(), 2);
    assert_eq!(app.hit.composer.w, 0.0, "no message composer in the forum list");

    // Create mode: title field and composer appear.
    app.forum_create = true;
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert!(app.hit.forum_title_field.w > 0.0);
    assert!(app.hit.composer.w > 0.0);
}

#[test]
fn rich_embeds_draw_author_fields_image_area_and_footer() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "21",
        "channel_id": "11",
        "content": "",
        "author": {"id": "1", "username": "alice"},
        "timestamp": "2026-12-08T15:52:20.123000+00:00",
        "embeds": [{
            "type": "rich",
            "title": "Release notes",
            "description": "what changed",
            "url": "https://example.com/releases/v2",
            "color": 3447003,
            "author": {"name": "GitHub"},
            "provider": {"name": "Example"},
            "footer": {"text": "today"},
            "fields": [
                {"name": "Version", "value": "2.0", "inline": true},
                {"name": "Size", "value": "4 MB", "inline": true}
            ],
            "image": {"url": "https://example.com/img.png", "width": 800, "height": 400}
        }]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("GitHub"), "{text}");
    assert!(text.contains("Release notes"), "{text}");
    assert!(text.contains("Version") && text.contains("2.0"), "{text}");
    assert!(text.contains("Size") && text.contains("4 MB"), "{text}");
    assert!(text.contains("Example") && text.contains("today") && text.contains("example.com"), "{text}");
    assert!(
        app.hit.link_buttons.iter().any(|(u, _)| u == "https://example.com/releases/v2"),
        "embed title is clickable"
    );
}

#[test]
fn bot_chip_and_edited_marker_are_drawn() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "21",
        "channel_id": "11",
        "content": "beep boop",
        "author": {"id": "3", "username": "robotto", "bot": true},
        "timestamp": "2026-12-08T15:52:20.123000+00:00",
        "edited_timestamp": "2026-12-08T15:53:00.123000+00:00"
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("BOT"), "{text}");
    assert!(text.contains("(edited)"), "{text}");
    // The human seed message gets neither marker as its own span.
    let spans: Vec<&str> = canvas.texts.iter().flat_map(|c| c.spans.iter().map(|s| s.text.as_str())).collect();
    assert_eq!(spans.iter().filter(|s| **s == "BOT").count(), 1, "one BOT chip (message only; member list is for alice)");
}

#[test]
fn reply_preview_is_a_jump_target() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "21",
        "channel_id": "11",
        "content": "answering you",
        "author": {"id": "1", "username": "alice"},
        "timestamp": "2026-12-08T15:52:20.123000+00:00",
        "referenced_message": {
            "id": "20", "channel_id": "11", "content": "hello from headless",
            "author": {"id": "1", "username": "alice"},
            "timestamp": "2026-12-08T15:51:20.123000+00:00"
        },
        "message_reference": {"message_id": "20", "channel_id": "11"}
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    assert!(
        app.hit.reply_jumps.iter().any(|(c, m, _)| *c == 11 && *m == 20),
        "reply preview registered as a jump target: {:?}",
        app.hit.reply_jumps
    );
}

#[test]
fn slowmode_blocks_the_next_send_and_shows_a_countdown() {
    use wcord_core::discord::model::Channel;

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let slow: Channel = serde_json::from_value(serde_json::json!({
        "id": "11", "type": 0, "name": "general", "guild_id": "10", "rate_limit_per_user": 30
    }))
    .unwrap();
    app.state.insert_channel(slow);
    app.active_guild = Some(10);
    app.active_channel = Some(11);

    app.composer.set("first");
    app.send_composer();
    assert_eq!(app.pending.len(), 1, "first message goes out");
    let remaining = app.slowmode_remaining(11).expect("slowmode window started");
    assert!(remaining.as_secs() >= 29 && remaining.as_secs() <= 30, "{remaining:?}");

    app.composer.set("second");
    app.send_composer();
    assert_eq!(app.pending.len(), 1, "second send blocked by slowmode");
    assert_eq!(app.composer.text, "second", "blocked text stays in the composer");

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Slowmode is enabled"), "{text}");
}

#[test]
fn profile_popout_shows_editable_note_field() {
    use wcord_core::discord::model::{ProfileDetails, UserProfile};
    use wcord_ui::app::ProfileView;
    use wcord_ui::widgets::TextInput;

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let profile = UserProfile {
        user: serde_json::from_value::<User>(serde_json::json!({"id": "2", "username": "bob"})).unwrap(),
        user_profile: Some(ProfileDetails {
            bio: Some("hello there".into()),
            banner: None,
            accent_color: None,
            pronouns: None,
        }),
        mutual_guilds: Vec::new(),
        guild_member: None,
    };
    app.profile = Some(ProfileView {
        user_id: 2,
        loading: false,
        data: Some(profile),
        note: TextInput::new("old note"),
        note_focus: false,
        nick: TextInput::default(),
        nick_focus: false,
        bio: TextInput::default(),
        bio_focus: false,
    });

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("NOTE"), "{text}");
    assert!(text.contains("old note"), "{text}");
    assert!(app.hit.profile_note_field.w > 0.0, "note field is clickable");
}

#[test]
fn profile_popout_shows_rich_activity() {
    use wcord_core::discord::model::{Presence, ProfileDetails, UserProfile};
    use wcord_ui::app::{now_millis, ProfileView};
    use wcord_ui::widgets::TextInput;

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let started = now_millis() - 65_000;
    let presence: Presence = serde_json::from_value(serde_json::json!({
        "user": {"id": "2", "username": "bob"},
        "status": "online",
        "activities": [
            {"name": "Custom!", "type": 4, "state": "vibing"},
            {"name": "Rocket League", "type": 0, "details": "Ranked Duel 2v2", "state": "In match", "timestamps": {"start": started}}
        ]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::PresenceUpdate { guild_id: Some(10), presence });

    let profile = UserProfile {
        user: serde_json::from_value::<User>(serde_json::json!({"id": "2", "username": "bob"})).unwrap(),
        user_profile: Some(ProfileDetails { bio: None, banner: None, accent_color: None, pronouns: None }),
        mutual_guilds: Vec::new(),
        guild_member: None,
    };
    app.profile = Some(ProfileView {
        user_id: 2,
        loading: false,
        data: Some(profile),
        note: TextInput::default(),
        note_focus: false,
        nick: TextInput::default(),
        nick_focus: false,
        bio: TextInput::default(),
        bio_focus: false,
    });

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("vibing"), "custom status still shown:\n{text}");
    assert!(text.contains("PLAYING"), "activity verb shown:\n{text}");
    assert!(text.contains("Rocket League"), "{text}");
    assert!(text.contains("Ranked Duel 2v2"), "{text}");
    assert!(text.contains("In match"), "{text}");
    assert!(text.contains("1:05 elapsed"), "elapsed since activity start:\n{text}");
}

#[test]
fn own_profile_hides_the_note_field() {
    use wcord_core::discord::model::{ProfileDetails, UserProfile};
    use wcord_ui::app::ProfileView;
    use wcord_ui::widgets::TextInput;

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.state.me = Some(serde_json::from_value::<User>(serde_json::json!({"id": "1", "username": "alice"})).unwrap());
    let profile = UserProfile {
        user: serde_json::from_value::<User>(serde_json::json!({"id": "1", "username": "alice"})).unwrap(),
        user_profile: Some(ProfileDetails { bio: Some("mine".into()), banner: None, accent_color: None, pronouns: None }),
        mutual_guilds: Vec::new(),
        guild_member: None,
    };
    app.profile = Some(ProfileView {
        user_id: 1,
        loading: false,
        data: Some(profile),
        note: TextInput::new("should not show"),
        note_focus: false,
        nick: TextInput::default(),
        nick_focus: false,
        bio: TextInput::default(),
        bio_focus: false,
    });

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(!text.contains("should not show"), "no note field on own profile: {text}");
    assert_eq!(app.hit.profile_note_field.w, 0.0);
}

#[test]
fn emoji_picker_lists_custom_guild_emoji_and_search_filters() {
    use wcord_core::discord::gateway::GatewayEvent;
    use wcord_ui::app::{EmojiPicker, Rect};

    let mut app = test_app();
    app.screen = Screen::Main;
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10",
        "name": "Test Guild",
        "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10"}],
        "members": [],
        "emojis": [
            {"id": "123", "name": "party_wizard", "animated": true},
            {"id": "124", "name": "cat"},
            {"id": "125", "name": "locked", "available": false}
        ],
        "roles": []
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    app.active_guild = Some(10);
    app.active_channel = Some(11);
    app.emoji_picker = Some(EmojiPicker { target: None, anchor: Rect::new(100.0, 600.0, 300.0, 40.0), ..Default::default() });

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let inserts: Vec<&str> = app.hit.emoji_cells.iter().map(|(s, _)| s.as_str()).collect();
    assert!(inserts.contains(&"<a:party_wizard:123>"), "{inserts:?}");
    assert!(inserts.contains(&"<:cat:124>"), "{inserts:?}");
    assert!(!inserts.iter().any(|s| s.contains("locked")), "unavailable emoji hidden: {inserts:?}");
    assert!(inserts.iter().any(|s| s.chars().count() == 1), "quick emoji still listed");

    // Typing a query filters to matching customs only.
    app.emoji_picker.as_mut().unwrap().query.set("cat");
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let inserts: Vec<&str> = app.hit.emoji_cells.iter().map(|(s, _)| s.as_str()).collect();
    assert_eq!(inserts, vec!["<:cat:124>"], "search filters to the cat: {inserts:?}");
}

#[test]
fn poll_card_draws_question_answers_and_vote_rows() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "21",
        "channel_id": "11",
        "content": "",
        "author": {"id": "1", "username": "alice"},
        "timestamp": "2026-12-08T15:52:20.123000+00:00",
        "poll": {
            "question": {"text": "Best editor?"},
            "answers": [
                {"answer_id": 1, "poll_media": {"text": "wcord"}},
                {"answer_id": 2, "poll_media": {"text": "something else"}}
            ],
            "expiry": "2999-01-01T00:00:00.000000+00:00",
            "allow_multiselect": false,
            "layout_type": 1,
            "results": {"is_finalized": false, "answer_counts": [{"id": 1, "count": 3, "me_voted": true}, {"id": 2, "count": 1, "me_voted": false}]}
        }
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Best editor?"), "{text}");
    assert!(text.contains("wcord"), "{text}");
    assert!(text.contains("something else"), "{text}");
    assert!(text.contains("75%"), "{text}");
    assert!(text.contains("4 votes"), "{text}");
    assert_eq!(app.hit.poll_answers.len(), 2, "both answers clickable");
}

#[test]
fn soundboard_picker_lists_sounds_and_sends_the_pick() {
    use wcord_core::discord::gateway::GatewayEvent;
    use wcord_core::discord::model::Guild;
    use wcord_ui::app::SoundboardPicker;

    let mut app = test_app();
    app.screen = Screen::Main;
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10",
        "name": "Test Guild",
        "channels": [{"id": "15", "type": 2, "name": "Lounge", "guild_id": "10"}],
        "members": [],
        "soundboard_sounds": [
            {"sound_id": "55", "name": "airhorn", "emoji_name": "📣"},
            {"sound_id": "56", "name": "sad trombone", "available": false}
        ],
        "roles": []
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    app.active_guild = Some(10);
    app.active_channel = Some(15);
    app.voice_channel = Some(15);
    app.voice_connected = true;
    app.soundboard_picker = Some(SoundboardPicker {
        anchor: wcord_ui::app::Rect::new(600.0, 600.0, 48.0, 40.0),
        ..Default::default()
    });

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("airhorn"), "{text}");
    assert!(!text.contains("sad trombone"), "unavailable sound hidden: {text}");
    assert!(app.hit.soundboard_rows.iter().any(|(id, _)| *id == 55));
}

#[test]
fn replies_render_their_own_content_and_a_preview() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.active_channel = Some(11);
    let referenced: Message = serde_json::from_value(serde_json::json!({
        "id": "19", "channel_id": "11", "content": "",
        "author": {"id": "2", "username": "sccz"},
        "timestamp": "2026-12-08T15:50:00.000000+00:00"
    }))
    .unwrap();
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "22", "channel_id": "11", "content": "plain text that must show",
        "author": {"id": "1", "username": "alice"},
        "timestamp": "2026-12-08T15:53:00.000000+00:00",
        "message_reference": {"message_id": "19", "channel_id": "11"},
        "referenced_message": referenced
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("plain text that must show"), "{text}");
    assert!(text.contains("> sccz:"), "{text}");
    assert!(text.contains("(no text)"), "empty reference gets a placeholder: {text}");
}

#[test]
fn guild_order_can_be_rearranged_and_restored() {
    let mut order = vec![1u64, 2, 3, 4];
    // Drag 1 down onto 2: lands after it.
    reorder_guilds(&mut order, 1, 2);
    assert_eq!(order, vec![2, 1, 3, 4]);
    // Drag 4 up onto 2: lands before it.
    reorder_guilds(&mut order, 4, 2);
    assert_eq!(order, vec![4, 2, 1, 3]);

    // A saved order is applied to the live guild list on login.
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.state.guild_order = vec![10, 20, 30];
    app.config.guild_order = vec![30, 10];
    app.apply_guild_order();
    assert_eq!(app.state.guild_order, vec![30, 10, 20]);
}

#[test]
fn removing_an_account_fixes_the_active_index() {
    use wcord_core::config::Account;
    let account = |id: u64| Account { id: Some(id), name: format!("a{id}"), token: "t".into(), ephemeral: false };
    let mut accounts = vec![account(1), account(2), account(3)];
    let mut active = Some(1);
    // Removing below the active one shifts it down.
    assert!(!WcordApp::remove_account_entry(&mut accounts, &mut active, 0));
    assert_eq!(active, Some(0));
    // Removing a different account leaves it alone.
    assert!(!WcordApp::remove_account_entry(&mut accounts, &mut active, 1));
    assert_eq!(active, Some(0));
    // Removing the active one falls back to what remains.
    assert!(WcordApp::remove_account_entry(&mut accounts, &mut active, 0));
    assert_eq!(active, None);
    assert!(accounts.is_empty());
}

#[test]
fn demo_modal_draws_group_option_rows() {
    let mut app = test_app();
    app.seed_demo("modal");
    assert!(app.modal.is_some(), "demo screen opens the fictional bot modal");
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    for needle in [
        "Demo Bot Preferences",
        "Class",
        "Your class determines your play style.",
        "Warrior",
        "Rogue",
        "Wizard",
        "Study days",
        "March 4th",
        "March 5th",
        "Subscribe to updates",
        "Ship style",
        "Accent color",
        "#57F287",
        "Callsign",
    ] {
        assert!(text.contains(needle), "modal should draw {needle:?}\n{text}");
    }
    // 3 radio options + 3 checkbox-group options + 1 lone checkbox.
    assert_eq!(app.hit.modal_option_rows.len(), 7, "one hit row per group option");
    let panel = app.hit.modal_panel;
    assert!(panel.w > 0.0 && panel.h > 0.0, "modal panel laid out: {panel:?}");
    for (field_index, value, row) in &app.hit.modal_option_rows {
        assert!(
            row.x >= panel.x && row.right() <= panel.right() && row.y >= panel.y && row.bottom() <= panel.bottom(),
            "option row for field {field_index} value {value} escapes the panel: {row:?} vs {panel:?}"
        );
    }
    // Options of one group stack vertically without overlap.
    let mut last_bottom = -1.0f32;
    for (_, _, row) in app.hit.modal_option_rows.iter().filter(|(index, _, _)| *index == 0) {
        assert!(row.y >= last_bottom, "radio rows overlap: {row:?}");
        last_bottom = row.bottom();
    }
}

#[test]
fn modal_file_field_draws_names_and_clear_hitbox() {
    use wcord_core::discord::model::ModalOpen;

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.state.gateway_session_id = "sess".into();
    let open: ModalOpen = serde_json::from_value(serde_json::json!({
        "id": "940", "application_id": "9", "channel_id": "11", "guild_id": "10",
        "data": {
            "custom_id": "report", "title": "Bug report",
            "components": [
                {"type": 18, "label": "Screenshots", "component":
                    {"type": 19, "custom_id": "shots", "required": true, "max_values": 3, "file_types": ["image"]}}
            ]
        }
    }))
    .unwrap();
    app.open_modal(open);

    // Empty state prompts for files and offers no clear button.
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Screenshots"), "{text}");
    assert!(text.contains("No files selected"), "{text}");
    assert!(app.hit.modal_file_clears.is_empty());
    assert_eq!(app.hit.modal_fields.len(), 1, "the field box is clickable (opens the chooser)");

    // With picks staged, names show and the clear button appears.
    app.modal.as_mut().unwrap().fields[0].files = vec![
        std::path::PathBuf::from("/home/user/Pictures/shot-1.png"),
        std::path::PathBuf::from("/home/user/Pictures/shot-2.png"),
    ];
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("shot-1.png"), "{text}");
    assert!(text.contains("shot-2.png"), "{text}");
    assert_eq!(app.hit.modal_file_clears.len(), 1, "clear button hitbox recorded");
    let panel = app.hit.modal_panel;
    let (_, clear) = app.hit.modal_file_clears[0];
    assert!(clear.x >= panel.x && clear.right() <= panel.right(), "clear button inside panel: {clear:?} vs {panel:?}");
}

#[test]
fn components_v2_message_draws_text_sections_and_buttons() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "30", "channel_id": "11", "content": "", "flags": 32768,
        "author": {"id": "9", "username": "deploybot", "global_name": "Deploy Bot", "bot": true},
        "timestamp": "2026-12-13T12:00:00+00:00",
        "components": [
            {"type": 17, "accent_color": 5759239, "components": [
                {"type": 10, "content": "**Build passed**\nAll checks green"},
                {"type": 9, "components": [{"type": 10, "content": "Release notes are ready"}],
                 "accessory": {"type": 2, "style": 5, "label": "Notes", "url": "https://example.com/notes"}},
                {"type": 14, "divider": true, "spacing": 1},
                {"type": 13, "file": {"url": "https://cdn.example/report.pdf", "filename": "report.pdf", "content_type": "application/pdf"}},
                {"type": 1, "components": [
                    {"type": 2, "style": 1, "label": "Approve", "custom_id": "approve"},
                    {"type": 2, "style": 2, "label": "Details", "custom_id": "details"}
                ]}
            ]}
        ]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    for needle in ["Build passed", "All checks green", "Release notes are ready", "Notes", "Approve", "Details", "report.pdf"] {
        assert!(text.contains(needle), "V2 message should draw {needle:?}\n{text}");
    }
    // The section accessory link button and both action-row buttons
    // recorded real hitboxes (no empty buttons from layout pieces).
    let custom_ids: Vec<&str> = app.hit.component_buttons.iter().map(|b| b.custom_id.as_str()).collect();
    assert!(custom_ids.contains(&"approve"), "action-row button clickable: {custom_ids:?}");
    assert!(custom_ids.contains(&"details"), "second button clickable: {custom_ids:?}");
    assert!(
        app.hit.component_buttons.iter().any(|b| b.url.as_deref() == Some("https://example.com/notes")),
        "section accessory link button clickable"
    );
    for hit in &app.hit.component_buttons {
        assert!(hit.rect.w >= 64.0 && hit.rect.h >= 32.0, "nodegenerate button hitbox: {hit:?}");
    }
}

#[test]
fn forwarded_message_snapshot_card_draws_original() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "31", "channel_id": "11", "content": "my take on this", "flags": 16384,
        "author": {"id": "1", "username": "alice"},
        "timestamp": "2026-12-13T12:00:00+00:00",
        "message_reference": {"type": 1, "message_id": "99", "channel_id": "11", "guild_id": "10"},
        "message_snapshots": [
            {"message": {
                "type": 0, "content": "original words from the source",
                "timestamp": "2026-12-12T10:00:00+00:00", "edited_timestamp": null,
                "mentions": [], "mention_roles": [],
                "attachments": [{"id": "8", "filename": "notes.txt", "size": 3, "url": "https://cdn.example/notes.txt", "content_type": "text/plain"}],
                "embeds": [{"title": "Orig embed", "description": "from the source server"}],
                "flags": 0,
                "components": [
                    {"type": 1, "components": [
                        {"type": 2, "style": 2, "label": "Dead Button", "custom_id": "dead", "disabled": true}
                    ]}
                ]
            }}
        ]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    for needle in ["my take on this", "Forwarded message", "original words from the source", "Orig embed", "from the source server", "notes.txt", "Dead Button"] {
        assert!(text.contains(needle), "forward should draw {needle:?}\n{text}");
    }
    assert!(
        !app.hit.component_buttons.iter().any(|b| b.custom_id == "dead"),
        "snapshot interactive components stay unclickable (server-disabled)"
    );
}

#[test]
fn member_list_marks_streaming_users_live() {
    use wcord_core::discord::model::Stream;

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    assert!(!app.is_streaming(1));

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let before = all_text(&canvas);
    assert!(!before.contains("LIVE"), "no live chip before anyone streams:\n{before}");

    app.streams.insert(
        "guild:10:11:1".to_string(),
        Stream { stream_key: "guild:10:11:1".into(), ..Default::default() },
    );
    assert!(app.is_streaming(1));

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("LIVE"), "streaming member gets a LIVE chip:\n{text}");

    // The chip itself is recorded as a watch target.
    assert!(
        app.hit.stream_watch.iter().any(|(key, _)| key == "guild:10:11:1"),
        "LIVE chip recorded as watch hitbox"
    );
}

#[test]
fn forum_post_row_shows_applied_tag_names() {
    let mut app = test_app();
    app.screen = Screen::Main;
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10", "name": "Guild",
        "channels": [
            {"id": "20", "type": 15, "name": "help", "guild_id": "10", "position": 0,
             "available_tags": [{"id": "101", "name": "Question"}, {"id": "102", "name": "Bug"}]},
            {"id": "21", "type": 11, "name": "How do I compile?", "guild_id": "10", "parent_id": "20",
             "owner_id": "1", "message_count": 3, "applied_tags": ["101", "102"],
             "thread_metadata": {"archived": false, "locked": false, "auto_archive_duration": 60}}
        ],
        "members": [{"user": {"id": "1", "username": "alice"}}],
        "roles": []
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    app.active_guild = Some(10);
    app.select_channel(20);

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("How do I compile?"), "{text}");
    assert!(text.contains("Question"), "applied tag names resolve on the post row:\n{text}");
    assert!(text.contains("Bug"), "{text}");
}

#[test]
fn server_settings_overview_shows_icon_change() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.open_server_settings(10);

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Server icon"), "{text}");
    assert!(text.contains("Change icon"), "{text}");
    assert!(
        app.hit.server_settings_rows.iter().any(|(action, _)| *action == wcord_ui::app::ServerSettingsAction::ChangeGuildIcon),
        "change-icon button is clickable"
    );
}

#[test]
fn event_create_form_draws_fields_and_channels() {
    use wcord_ui::app::EventCreateForm;

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.events_open = true;
    app.events_guild = Some(10);
    app.event_create = Some(EventCreateForm::default());

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Create event"), "{text}");
    assert!(text.contains("Voice channel"), "type toggle:\n{text}");
    assert!(text.contains("External"), "type toggle:\n{text}");
    assert!(text.contains("Name"), "field label:\n{text}");
    assert!(text.contains("general"), "channel picker row:\n{text}");
    assert!(!app.hit.event_form_fields.is_empty(), "field hitboxes recorded");
    assert!(!app.hit.event_form_channels.is_empty(), "channel hitboxes recorded");
    assert!(app.hit.event_form_create.w > 0.0, "create button recorded");

    // External mode swaps the channel list for end/location fields.
    app.event_create.as_mut().unwrap().external = true;
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Location"), "external fields:\n{text}");
}

#[test]
fn events_panel_shows_moderator_edit_delete_and_edit_form() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    // Make alice (id 1) the guild owner so event moderation is allowed.
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10", "name": "Test Guild", "owner_id": "1",
        "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}],
        "members": [{"user": {"id": "1", "username": "alice"}}],
        "roles": []
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
    app.state.me = Some(me);
    let event: wcord_core::discord::model::GuildScheduledEvent = serde_json::from_value(serde_json::json!({
        "id": "500", "guild_id": "10", "channel_id": "11", "name": "Launch party",
        "status": 1, "entity_type": 2, "scheduled_start_time": "2026-12-20T18:00:00Z"
    }))
    .unwrap();
    app.state.set_scheduled_events(10, vec![event]);
    app.events_open = true;
    app.events_guild = Some(10);

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Launch party"), "{text}");
    assert!(text.contains("Edit"), "moderator edit button:\n{text}");
    assert!(text.contains("Delete"), "moderator delete button:\n{text}");
    assert_eq!(app.hit.event_edit.len(), 1);
    assert_eq!(app.hit.event_delete.len(), 1);

    // The edit form switches the panel title and submit label.
    app.open_event_edit(500);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Edit event"), "edit form title:\n{text}");
    assert!(text.contains("Save changes"), "edit submit label:\n{text}");
    assert!(text.contains("Launch party"), "prefilled name:\n{text}");
}

#[test]
fn emojis_tab_lists_guild_emojis_and_prompt_draws() {
    use wcord_ui::app::ServerSettingsTab;
    use wcord_ui::widgets::TextInput as AppTextInput;

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    // Make alice (id 1) the guild owner so emoji moderation is allowed,
    // and give the guild two emojis (one animated/unavailable).
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10", "name": "Test Guild", "owner_id": "1",
        "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}],
        "members": [{"user": {"id": "1", "username": "alice"}}],
        "roles": [],
        "emojis": [
            {"id": "40", "name": "wave", "animated": false},
            {"id": "41", "name": "party", "animated": true, "available": false}
        ]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
    app.state.me = Some(me);
    app.open_server_settings(10);
    app.server_settings.as_mut().unwrap().tab = ServerSettingsTab::Emojis;

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("2 emojis"), "count line:\n{text}");
    assert!(text.contains("Upload emoji"), "moderator upload button:\n{text}");
    assert!(text.contains(":wave:"), "emoji label:\n{text}");
    assert!(text.contains(":party:"), "animated emoji label:\n{text}");
    assert!(text.contains("animated"), "animated tag:\n{text}");
    assert!(text.contains("Delete"), "moderator delete button:\n{text}");

    // The name prompt draws over the settings with its save button.
    app.emoji_name_prompt = Some((10, "data:image/png;base64,aGk=".into(), AppTextInput::new("wave")));
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Name your emoji"), "prompt title:\n{text}");
    assert!(text.contains("Upload"), "prompt save:\n{text}");
    assert!(app.hit.emoji_prompt_save.w > 0.0, "prompt save recorded");
}

#[test]
fn members_tab_lists_members_with_search_and_status() {
    use wcord_ui::app::{ServerSettingsAction, ServerSettingsTab};

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10", "name": "Test Guild", "owner_id": "1",
        "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}],
        "members": [
            {"user": {"id": "1", "username": "alice"}},
            {"user": {"id": "2", "username": "robbie", "bot": true}, "communication_disabled_until": "2027-01-01T00:00:00Z"}
        ],
        "roles": []
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
    app.state.me = Some(me);
    app.open_server_settings(10);
    app.server_settings.as_mut().unwrap().tab = ServerSettingsTab::Members;

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Search members"), "search field:\n{text}");
    assert!(text.contains("2 members"), "count line:\n{text}");
    assert!(text.contains("robbie"), "member row:\n{text}");
    assert!(text.contains("BOT"), "bot tag:\n{text}");
    assert!(text.contains("timed out"), "timeout tag:\n{text}");
    // The owner can kick/ban the other member (not themselves).
    assert!(
        app.hit.server_settings_rows.iter().any(|(a, _)| matches!(a, ServerSettingsAction::KickMember(2))),
        "owner kick button for bob"
    );
    assert!(
        !app.hit.server_settings_rows.iter().any(|(a, _)| matches!(a, ServerSettingsAction::KickMember(1))),
        "no kick button for the owner/self"
    );

    // Filtering narrows the rows to matches only.
    app.server_settings.as_mut().unwrap().member_query.set("ali");
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("1 members"), "filtered count:\n{text}");
    assert!(
        app.hit.server_settings_rows.iter().any(|(a, _)| matches!(a, ServerSettingsAction::ViewMember(1))),
        "alice row remains"
    );
    assert!(
        !app.hit.server_settings_rows.iter().any(|(a, _)| matches!(a, ServerSettingsAction::ViewMember(2))),
        "robbie filtered out"
    );
}

#[test]
fn overview_shows_guild_safety_setting_cycles() {
    use wcord_ui::app::ServerSettingsAction;

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    // Owner alice (id 1) with non-default safety settings.
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10", "name": "Test Guild", "owner_id": "1",
        "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}],
        "members": [{"user": {"id": "1", "username": "alice"}}],
        "roles": [],
        "verification_level": 2,
        "explicit_content_filter": 1,
        "default_message_notifications": 0,
        "premium_tier": 1,
        "premium_subscription_count": 5
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
    app.state.me = Some(me);
    app.open_server_settings(10);

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Verification level"), "verification row:\n{text}");
    assert!(text.contains("Medium"), "current verification value:\n{text}");
    assert!(text.contains("Explicit content filter"), "filter row:\n{text}");
    assert!(text.contains("No-media members"), "current filter value:\n{text}");
    assert!(text.contains("Default notifications"), "notifications row:\n{text}");
    assert!(text.contains("All messages"), "current notifications value:\n{text}");
    assert!(
        app.hit.server_settings_rows.iter().any(|(a, _)| matches!(a, ServerSettingsAction::CycleVerification)),
        "verification cycle hitbox"
    );
    assert!(text.contains("Level 1 · 5 boosts (7 for next level)"), "boost line:\n{text}");
    assert!(text.contains("Server banner"), "banner row:\n{text}");
    assert!(text.contains("Change banner"), "banner button:\n{text}");
}

#[test]
fn channel_edit_panel_shows_nsfw_toggle_and_voice_limit() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10", "name": "Test Guild",
        "channels": [
            {"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0},
            {"id": "12", "type": 2, "name": "lounge", "guild_id": "10", "position": 1, "user_limit": 7}
        ],
        "members": [{"user": {"id": "1", "username": "alice"}}],
        "roles": []
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    app.open_server_settings(10);
    app.server_settings.as_mut().unwrap().tab = wcord_ui::app::ServerSettingsTab::Channels;

    // Text channel edit shows the NSFW toggle, not a user limit.
    app.begin_edit_channel(11);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Age-restricted (NSFW)"), "nsfw toggle:\n{text}");
    assert!(!text.contains("User limit"), "no voice field for text channels:\n{text}");

    // Voice channel edit shows the user-limit field with its value.
    app.begin_edit_channel(12);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("User limit"), "voice limit field:\n{text}");
    assert!(!text.contains("Age-restricted"), "no NSFW toggle for voice:\n{text}");
    assert_eq!(app.server_settings.as_ref().unwrap().edit_user_limit.text, "7", "prefilled limit");
}

#[test]
fn webhooks_tab_lists_webhooks_and_channel_picker() {
    use wcord_ui::app::{ServerSettingsAction, ServerSettingsTab};

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    // Owner alice (id 1) can manage webhooks.
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10", "name": "Test Guild", "owner_id": "1",
        "channels": [
            {"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0},
            {"id": "12", "type": 2, "name": "lounge", "guild_id": "10", "position": 1}
        ],
        "members": [{"user": {"id": "1", "username": "alice"}}],
        "roles": []
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
    app.state.me = Some(me);
    app.open_server_settings(10);
    app.server_settings.as_mut().unwrap().tab = ServerSettingsTab::Webhooks;
    app.server_settings.as_mut().unwrap().webhooks = vec![serde_json::from_value(serde_json::json!({
        "id": "70", "guild_id": "10", "channel_id": "11", "type": 1, "name": "Alerts", "token": "sekret"
    }))
    .unwrap()];

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Create webhook"), "create button:\n{text}");
    assert!(text.contains("Alerts"), "webhook name:\n{text}");
    assert!(text.contains("general"), "webhook channel:\n{text}");
    assert!(text.contains("incoming"), "webhook type:\n{text}");
    assert!(text.contains("Copy URL"), "copy button (token known):\n{text}");
    assert!(text.contains("Delete"), "delete button:\n{text}");

    // The channel picker only offers text-like channels.
    app.start_webhook_create();
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Pick a channel"), "picker heading:\n{text}");
    assert!(
        app.hit.server_settings_rows.iter().any(|(a, _)| matches!(a, ServerSettingsAction::PickWebhookChannel(11))),
        "text channel offered"
    );
    assert!(
        !app.hit.server_settings_rows.iter().any(|(a, _)| matches!(a, ServerSettingsAction::PickWebhookChannel(12))),
        "voice channel not offered"
    );

    // Picking a channel moves to the name step.
    app.server_settings.as_mut().unwrap().webhook_channel = Some(11);
    app.server_settings.as_mut().unwrap().webhook_name_focused = true;
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Channel: general"), "picked channel shown:\n{text}");
    assert!(text.contains("Webhook name"), "name field:\n{text}");
}

#[test]
fn stickers_tab_lists_stickers_and_form() {
    use wcord_ui::app::{ServerSettingsTab, StickerCreateForm};

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10", "name": "Test Guild", "owner_id": "1",
        "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}],
        "members": [{"user": {"id": "1", "username": "alice"}}],
        "roles": [],
        "stickers": [
            {"id": "90", "name": "wave", "format_type": 1, "available": true, "tags": "hello, hi"},
            {"id": "91", "name": "spin", "format_type": 4, "available": false}
        ]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
    app.state.me = Some(me);
    app.open_server_settings(10);
    app.server_settings.as_mut().unwrap().tab = ServerSettingsTab::Stickers;

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("2 stickers"), "count line:\n{text}");
    assert!(text.contains("Upload sticker"), "moderator upload button:\n{text}");
    assert!(text.contains("wave"), "sticker name:\n{text}");
    assert!(text.contains("hello, hi"), "sticker tags:\n{text}");
    assert!(text.contains("GIF"), "animated format label:\n{text}");
    assert!(text.contains("Delete"), "moderator delete button:\n{text}");

    // The creation form replaces the list while open.
    let mut form = StickerCreateForm::default();
    form.file = std::path::PathBuf::from("/tmp/wave.png");
    form.name.set("wave");
    app.server_settings.as_mut().unwrap().sticker_form = Some(form);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("New sticker"), "form heading:\n{text}");
    assert!(text.contains("Tags (comma separated)"), "tags field:\n{text}");
    assert!(text.contains("File: wave.png"), "picked file shown:\n{text}");
    assert!(text.contains("Create sticker"), "submit button:\n{text}");
}

#[test]
fn role_editor_shows_icon_controls() {
    use wcord_ui::app::ServerSettingsTab;

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10", "name": "Test Guild",
        "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}],
        "members": [{"user": {"id": "1", "username": "alice"}}],
        "roles": [
            {"id": "20", "name": "mod", "icon": "abc123", "position": 2},
            {"id": "21", "name": "plain", "position": 1}
        ]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    app.open_server_settings(10);
    app.server_settings.as_mut().unwrap().tab = ServerSettingsTab::Roles;

    // Iconed role: upload + remove controls in the editor.
    app.begin_edit_role(20);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Role icon"), "icon row:\n{text}");
    assert!(text.contains("Upload icon"), "upload button:\n{text}");
    assert!(text.contains("Remove icon"), "remove button with existing icon:\n{text}");

    // Plain role: no remove button.
    app.begin_edit_role(21);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Upload icon"), "upload still offered:\n{text}");
    assert!(!text.contains("Remove icon"), "no remove without an icon:\n{text}");
}

#[test]
fn automod_tab_lists_rules_and_create_form() {
    use wcord_ui::app::{AutoModCreateForm, ServerSettingsTab};

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let guild: Guild = serde_json::from_value(serde_json::json!({
        "id": "10", "name": "Test Guild", "owner_id": "1",
        "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}],
        "members": [{"user": {"id": "1", "username": "alice"}}],
        "roles": []
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
    let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
    app.state.me = Some(me);
    let rule: wcord_core::discord::model::AutoModRule = serde_json::from_value(serde_json::json!({
        "id": "80", "guild_id": "10", "name": "Block keywords", "trigger_type": 1, "event_type": 1,
        "enabled": true, "actions": [{"type": 1}], "trigger_metadata": {"keyword_filter": ["cat*", "dog", "egg"]}
    }))
    .unwrap();
    app.state.automod_rules.insert(10, vec![rule]);
    app.open_server_settings(10);
    app.server_settings.as_mut().unwrap().tab = ServerSettingsTab::AutoMod;

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Block keywords"), "rule name:\n{text}");
    assert!(text.contains("Keywords · 3 keywords"), "rule detail:\n{text}");
    assert!(text.contains("Create rule"), "create button:\n{text}");
    assert!(text.contains("Delete"), "moderator delete:\n{text}");

    // Keyword preset form fields.
    let mut form = AutoModCreateForm::default();
    form.name.set("Block keywords");
    app.server_settings.as_mut().unwrap().automod_form = Some(form);
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("New AutoMod rule"), "form heading:\n{text}");
    assert!(text.contains("Block keywords >"), "preset pill:\n{text}");
    assert!(text.contains("Keywords (comma separated)"), "keywords field:\n{text}");

    // Mention-spam preset swaps in the limit field.
    app.server_settings.as_mut().unwrap().automod_form.as_mut().unwrap().preset = 1;
    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Mention spam >"), "mention preset pill:\n{text}");
    assert!(text.contains("Max unique mentions"), "limit field:\n{text}");
}

#[test]
fn audit_log_tab_lists_entries_with_changes() {
    use wcord_ui::app::{ServerSettingsAction, ServerSettingsTab};

    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    app.open_server_settings(10);
    // 2026-12-20T18:00:00Z in snowflake form.
    let entry_id = ((1_797_789_600_000u64 - 1_420_070_400_000) << 22) | 12345;
    app.server_settings.as_mut().unwrap().audit_entries = vec![serde_json::from_value(serde_json::json!({
        "id": entry_id.to_string(), "target_id": "11", "action_type": 3, "user_id": "1",
        "changes": [
            {"key": "name", "old_value": "chat", "new_value": "general"},
            {"key": "topic", "old_value": "old topic", "new_value": "new topic"},
            {"key": "nsfw", "old_value": false, "new_value": true},
            {"key": "rate_limit_per_user", "old_value": 0, "new_value": 5}
        ]
    }))
    .unwrap()];
    app.server_settings.as_mut().unwrap().tab = ServerSettingsTab::AuditLog;

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    assert!(text.contains("Audit Log"), "{text}");
    assert!(text.contains("alice"), "actor name shown:\n{text}");
    assert!(text.contains("updated channel"), "action text:\n{text}");
    assert!(text.contains("general"), "target channel name:\n{text}");
    assert!(text.contains("name: chat"), "change summary:\n{text}");
    assert!(text.contains("12-20 18:00"), "snowflake time:\n{text}");

    // The action filter pill shows the current filter.
    assert!(text.contains("Action: All actions >"), "filter pill:\n{text}");
    assert!(
        app.hit.server_settings_rows.iter().any(|(a, _)| matches!(a, ServerSettingsAction::CycleAuditFilter)),
        "filter pill hitbox"
    );
    assert!(text.contains("User: Anyone >"), "user filter pill:\n{text}");
}

#[test]
fn component_embed_draws_its_container_blocks() {
    let mut app = test_app();
    app.screen = Screen::Main;
    seed_chat(&mut app);
    let message: Message = serde_json::from_value(serde_json::json!({
        "id": "32", "channel_id": "11", "content": "check this link",
        "author": {"id": "1", "username": "alice"},
        "timestamp": "2026-12-13T12:00:00+00:00",
        "embeds": [
            {"type": "components", "color": 3447003,
             "components": [
                {"type": 17, "accent_color": 3447003, "components": [
                    {"type": 10, "content": "A link preview headline"},
                    {"type": 9, "components": [{"type": 10, "content": "Section body text"}],
                     "accessory": {"type": 2, "style": 5, "label": "Open", "url": "https://example.com/story"}},
                    {"type": 14, "divider": true, "spacing": 1},
                    {"type": 10, "content": "Preview footer line"}
                ]}
             ]}
        ]
    }))
    .unwrap();
    app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));

    let mut canvas = test_canvas();
    app.draw(&mut canvas);
    let text = all_text(&canvas);
    for needle in ["check this link", "A link preview headline", "Section body text", "Open", "Preview footer line"] {
        assert!(text.contains(needle), "component embed should draw {needle:?}\n{text}");
    }
    assert!(
        app.hit.component_buttons.iter().any(|b| b.url.as_deref() == Some("https://example.com/story")),
        "section accessory link button inside the embed is clickable"
    );
}
