//! winit event handling: keyboard, mouse, clipboard and the redraw loop.

use crate::app::{AddServerTab, LoginField, LoginMode, MediaKind, Pending, Rect, Screen, SettingsEntry, SettingsTab, WcordApp};
use glam::Vec2;
use wcord_core::discord::rest::RestRequest;
use winit::event::{ElementState, Event, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{Key, NamedKey};
use winit::window::Window;
use yhandi_engine::backend::RenderBackend;

impl WcordApp {
    pub fn handle_event<B: RenderBackend>(
        &mut self,
        event: &Event<()>,
        elwt: &ActiveEventLoop,
        backend: &mut B,
        window: &Window,
    ) {
        self.scale = window.scale_factor() as f32 * self.config.ui_scale;
        match event {
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => elwt.exit(),
                WindowEvent::Resized(size) => {
                    if size.width > 0 && size.height > 0 {
                        let _ = backend.resize(size.width, size.height);
                        self.dirty = true;
                        // Persist the window size (throttled: resizes fire
                        // in bursts while dragging a corner).
                        let now = std::time::Instant::now();
                        let due = self
                            .last_window_save
                            .map(|t| now.duration_since(t) >= std::time::Duration::from_secs(2))
                            .unwrap_or(true);
                        if due && self.config.window_size != Some((size.width, size.height)) {
                            self.config.window_size = Some((size.width, size.height));
                            self.last_window_save = Some(now);
                            self.save_config();
                        }
                    }
                }
                WindowEvent::ScaleFactorChanged { .. } => {
                    self.dirty = true;
                }
                WindowEvent::ModifiersChanged(modifiers) => {
                    self.modifiers = modifiers.state();
                }
                WindowEvent::CursorMoved { position, .. } => {
                    log::trace!("cursor moved to {position:?} (scale {})", self.scale);
                    self.mouse = Some(Vec2::new(position.x as f32 / self.scale, position.y as f32 / self.scale));
                    if self.mouse_down {
                        if let (Some((_, start)), Some(now)) = (self.drag_guild, self.mouse) {
                            if now.distance(start) > 6.0 {
                                self.dragging_guild = true;
                            }
                        }
                        if let (Some((_, start)), Some(now)) = (self.drag_dm, self.mouse) {
                            if now.distance(start) > 6.0 {
                                self.dragging_dm = true;
                            }
                        }
                        if let (Some((_, start)), Some(now)) = (self.drag_folder, self.mouse) {
                            if now.distance(start) > 6.0 {
                                self.dragging_folder = true;
                            }
                        }
                        if let (Some((_, start)), Some(now)) = (self.drag_category, self.mouse) {
                            if now.distance(start) > 6.0 {
                                self.dragging_category = true;
                            }
                        }
                        if let (Some((_, start)), Some(now)) = (self.drag_channel, self.mouse) {
                            if now.distance(start) > 6.0 {
                                self.dragging_channel = true;
                            }
                        }
                        if self.video_drag.is_some() {
                            if let Some(now) = self.mouse {
                                self.video_drag_to(now);
                            }
                        }
                        if self.settings_volume_drag {
                            if let Some(now) = self.mouse {
                                self.settings_volume_drag_to(now);
                            }
                        }
                        if self.settings_sensitivity_drag {
                            if let Some(now) = self.mouse {
                                self.settings_sensitivity_drag_to(now);
                            }
                        }
                        if self.viewer_dragging {
                            if let (Some(now), Some(last)) = (self.mouse, self.viewer_drag_last) {
                                let delta = now - last;
                                if delta.length() > 0.5 {
                                    self.viewer_drag_moved = true;
                                }
                                self.viewer_pan_by(delta);
                                self.viewer_drag_last = Some(now);
                            }
                        }
                        if let Some(user) = self.volume_drag_user {
                            if let Some((slider_user, rect)) = self.hit.context_slider {
                                if slider_user == user {
                                    if let Some(now) = self.mouse {
                                        let frac = ((now.x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
                                        self.set_user_volume(user, frac * 2.0);
                                    }
                                }
                            }
                        }
                    }
                    self.dirty = true;
                }
                WindowEvent::CursorLeft { .. } => {
                    self.mouse = None;
                    self.dirty = true;
                }
                WindowEvent::MouseInput { state, button, .. } => match button {
                    MouseButton::Left => {
                        log::trace!("left mouse {state:?} at {:?} (mouse_down {})", self.mouse, self.mouse_down);
                        let pressed = *state == ElementState::Pressed;
                        if pressed && !self.mouse_down {
                            if let Some(position) = self.mouse {
                                self.on_click(position);
                            }
                        } else if !pressed && self.mouse_down {
                            self.volume_drag_user = None;
                            self.video_drag = None;
                            self.settings_volume_drag = false;
                            self.settings_sensitivity_drag = false;
                            if self.viewer_dragging {
                                self.viewer_dragging = false;
                                self.viewer_drag_last = None;
                                if !self.viewer_drag_moved {
                                    // A click without panning closes (modal).
                                    self.viewer = None;
                                }
                                self.viewer_drag_moved = false;
                            }
                            if let Some(position) = self.mouse {
                                self.finish_guild_drag(position);
                                self.finish_dm_drag(position);
                                self.finish_channel_drag(position);
                                self.finish_category_drag(position);
                                self.finish_folder_drag(position);
                            }
                        }
                        self.mouse_down = pressed;
                        self.dirty = true;
                    }
                    MouseButton::Right if *state == ElementState::Pressed => {
                        if let Some(position) = self.mouse {
                            self.on_right_click(position);
                        }
                        self.dirty = true;
                    }
                    _ => {}
                },
                WindowEvent::MouseWheel { delta, .. } => {
                    let amount = match delta {
                        MouseScrollDelta::LineDelta(_, y) => *y * 40.0,
                        MouseScrollDelta::PixelDelta(position) => position.y as f32 / self.scale,
                    };
                    self.on_scroll(amount);
                    self.dirty = true;
                }
                WindowEvent::KeyboardInput { event, .. } => {
                    if event.state == ElementState::Pressed {
                        self.on_key(event);
                        self.dirty = true;
                    } else {
                        self.on_key_released(event);
                    }
                }
                WindowEvent::DroppedFile(path) => {
                    self.drag_hover = false;
                    if self.attachments.len() < 5 {
                        self.attachments.push(path.clone());
                    } else {
                        self.toast_text("at most 5 attachments per message");
                    }
                    self.dirty = true;
                }
                WindowEvent::HoveredFile(_) => {
                    self.drag_hover = true;
                    self.status_line = "drop to attach".into();
                    self.dirty = true;
                }
                WindowEvent::HoveredFileCancelled => {
                    self.drag_hover = false;
                    self.status_line.clear();
                    self.dirty = true;
                }
                _ => {}
            },
            Event::UserEvent(()) => {
                self.drain_network();
                self.dirty = true;
            }
            Event::AboutToWait => {
                // Persist window geometry (position has no move event in
                // winit, so poll it on the same 2 s throttle as size).
                let now = std::time::Instant::now();
                let due = self
                    .last_window_save
                    .map(|t| now.duration_since(t) >= std::time::Duration::from_secs(2))
                    .unwrap_or(true);
                if due {
                    if let Ok(position) = window.outer_position() {
                        let size = window.inner_size();
                        let pos = (position.x, position.y);
                        let changed = self.config.window_position != Some(pos)
                            || self.config.window_size != Some((size.width, size.height));
                        if changed && size.width > 0 && size.height > 0 {
                            self.config.window_position = Some(pos);
                            self.config.window_size = Some((size.width, size.height));
                            self.last_window_save = Some(now);
                            self.save_config();
                        }
                    }
                }
                self.tick();
                if self.should_quit {
                    elwt.exit();
                }
                if self.dirty {
                    window.request_redraw();
                    self.dirty = false;
                }
                match self.next_deadline() {
                    Some(deadline) => elwt.set_control_flow(ControlFlow::WaitUntil(deadline)),
                    None => elwt.set_control_flow(ControlFlow::Wait),
                }
            }
            _ => {}
        }
    }

    // ---------------------------------------------------------------- input

    /// Whether this keyboard event is the configured push-to-talk key.
    fn ptt_matches(&self, key: &KeyEvent) -> bool {
        if self.config.voice_mode != "ptt" {
            return false;
        }
        use winit::keyboard::{KeyCode, PhysicalKey};
        let code = match key.physical_key {
            PhysicalKey::Code(code) => code,
            PhysicalKey::Unidentified(_) => return false,
        };
        match self.config.ptt_key.as_str() {
            "alt_left" => code == KeyCode::AltLeft,
            "ctrl_right" => code == KeyCode::ControlRight,
            "caps_lock" => code == KeyCode::CapsLock,
            _ => code == KeyCode::AltRight,
        }
    }

    fn on_key_released(&mut self, key: &KeyEvent) {
        if self.ptt_matches(key) {
            self.network.voice_set_ptt(false);
            self.dirty = true;
        }
    }

    fn on_key(&mut self, key: &KeyEvent) {
        if self.ptt_matches(key) && !key.repeat {
            self.network.voice_set_ptt(true);
        }
        let ctrl = self.modifiers.control_key();
        let shift = self.modifiers.shift_key();
        let alt = self.modifiers.alt_key();

        // A right-click menu is the topmost surface: Esc closes it.
        if self.context_menu.is_some() {
            if matches!(&key.logical_key, Key::Named(NamedKey::Escape)) {
                self.context_menu = None;
                self.dirty = true;
            }
            return;
        }
        if self.server_settings.is_some() {
            self.server_settings_key(&key.logical_key);
            return;
        }

        // Video playback is modal: Esc stops it; Space pauses, arrows
        // seek 5 s / adjust volume.
        if self.video.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.stop_video(),
                Key::Named(NamedKey::Space) => self.toggle_video_pause(),
                Key::Named(NamedKey::ArrowRight) => self.seek_video_relative(5.0),
                Key::Named(NamedKey::ArrowLeft) => self.seek_video_relative(-5.0),
                Key::Named(NamedKey::ArrowUp) => {
                    let volume = self.config.media_volume;
                    self.set_media_volume(volume + 0.05);
                }
                Key::Named(NamedKey::ArrowDown) => {
                    let volume = self.config.media_volume;
                    self.set_media_volume(volume - 0.05);
                }
                _ => {}
            }
            self.dirty = true;
            return;
        }
        // The image viewer is modal: Esc closes it, arrows browse siblings,
        // +/- zoom, 0 resets zoom.
        if self.viewer.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => {
                    self.viewer = None;
                    self.dirty = true;
                }
                Key::Named(NamedKey::ArrowRight) => self.viewer_step(1),
                Key::Named(NamedKey::ArrowLeft) => self.viewer_step(-1),
                Key::Character(character) => match character.as_str() {
                    "+" | "=" => self.viewer_zoom_step(1),
                    "-" => self.viewer_zoom_step(-1),
                    "0" => self.viewer_reset_zoom(),
                    _ => {}
                },
                _ => {}
            }
            return;
        }
        if self.sticker_picker.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => {
                    self.sticker_picker = None;
                    self.dirty = true;
                }
                Key::Named(NamedKey::ArrowDown) => self.sticker_move_selection(0, 1),
                Key::Named(NamedKey::ArrowUp) => self.sticker_move_selection(0, -1),
                Key::Named(NamedKey::ArrowLeft) => self.sticker_move_selection(-1, 0),
                Key::Named(NamedKey::ArrowRight) => self.sticker_move_selection(1, 0),
                Key::Named(NamedKey::Enter) => {
                    if let (Some(channel), Some(sticker)) = (self.active_channel, self.sticker_chosen()) {
                        self.send_sticker(channel, sticker.id);
                    }
                }
                _ => {}
            }
            return;
        }
        if self.move_picker.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.move_picker = None,
                Key::Named(NamedKey::Enter) => {
                    if let Some(dest) = self.move_chosen_id() {
                        self.move_member_to(dest);
                    }
                }
                Key::Named(NamedKey::ArrowDown) => self.move_move_selection(1),
                Key::Named(NamedKey::ArrowUp) => self.move_move_selection(-1),
                Key::Named(NamedKey::Backspace) => {
                    if let Some((_, _, input)) = &mut self.move_picker { input.backspace(); }
                    self.move_nav = false;
                    self.move_selected = 0;
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some((_, _, input)) = &mut self.move_picker { input.delete(); }
                    self.move_nav = false;
                    self.move_selected = 0;
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if let Some((_, _, input)) = &mut self.move_picker { input.left(); }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if let Some((_, _, input)) = &mut self.move_picker { input.right(); }
                }
                Key::Named(NamedKey::Home) => {
                    if let Some((_, _, input)) = &mut self.move_picker { input.home(); }
                }
                Key::Named(NamedKey::End) => {
                    if let Some((_, _, input)) = &mut self.move_picker { input.end(); }
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            if let Some((_, _, input)) = &mut self.move_picker { input.insert(text); }
                            self.move_nav = false;
                            self.move_selected = 0;
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }
        if self.group_add.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.group_add = None,
                Key::Named(NamedKey::Enter) => {
                    if let Some(user_id) = self.group_add_chosen_id() {
                        self.add_group_recipient(user_id);
                    }
                }
                Key::Named(NamedKey::ArrowDown) => self.group_add_move_selection(1),
                Key::Named(NamedKey::ArrowUp) => self.group_add_move_selection(-1),
                Key::Named(NamedKey::Backspace) => {
                    if let Some((_, input)) = &mut self.group_add { input.backspace(); }
                    self.group_add_nav = false;
                    self.group_add_selected = 0;
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some((_, input)) = &mut self.group_add { input.delete(); }
                    self.group_add_nav = false;
                    self.group_add_selected = 0;
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if let Some((_, input)) = &mut self.group_add { input.left(); }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if let Some((_, input)) = &mut self.group_add { input.right(); }
                }
                Key::Named(NamedKey::Home) => {
                    if let Some((_, input)) = &mut self.group_add { input.home(); }
                }
                Key::Named(NamedKey::End) => {
                    if let Some((_, input)) = &mut self.group_add { input.end(); }
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            if let Some((_, input)) = &mut self.group_add { input.insert(text); }
                            self.group_add_nav = false;
                            self.group_add_selected = 0;
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }
        if self.forward_picker.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.forward_picker = None,
                Key::Named(NamedKey::Enter) => {
                    if let Some(dest) = self.forward_chosen_id() {
                        self.send_forward(dest);
                    }
                }
                Key::Named(NamedKey::ArrowDown) => self.forward_move_selection(1),
                Key::Named(NamedKey::ArrowUp) => self.forward_move_selection(-1),
                Key::Named(NamedKey::Backspace) => {
                    if let Some((_, _, input)) = &mut self.forward_picker { input.backspace(); }
                    self.forward_nav = false;
                    self.forward_selected = 0;
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some((_, _, input)) = &mut self.forward_picker { input.delete(); }
                    self.forward_nav = false;
                    self.forward_selected = 0;
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if let Some((_, _, input)) = &mut self.forward_picker { input.left(); }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if let Some((_, _, input)) = &mut self.forward_picker { input.right(); }
                }
                Key::Named(NamedKey::Home) => {
                    if let Some((_, _, input)) = &mut self.forward_picker { input.home(); }
                }
                Key::Named(NamedKey::End) => {
                    if let Some((_, _, input)) = &mut self.forward_picker { input.end(); }
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            if let Some((_, _, input)) = &mut self.forward_picker { input.insert(text); }
                            self.forward_nav = false;
                            self.forward_selected = 0;
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }
        // Bot modal dialog captures keys while open.
        if self.modal.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => {
                    if self.modal_select_open.is_some() {
                        self.modal_select_open = None;
                    } else {
                        self.modal = None;
                    }
                }
                Key::Named(NamedKey::Tab) => self.modal_cycle_focus(1),
                Key::Named(NamedKey::Enter) => {
                    let paragraph = self
                        .modal
                        .as_ref()
                        .and_then(|modal| modal.fields.get(modal.focus))
                        .map(|field| field.style == 2)
                        .unwrap_or(false);
                    if paragraph {
                        if let Some(input) = self.modal_focused_input() {
                            input.insert("\n");
                        }
                    } else {
                        self.submit_modal();
                    }
                }
                Key::Named(NamedKey::Backspace) => {
                    if let Some(input) = self.modal_focused_input() { input.backspace(); }
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some(input) = self.modal_focused_input() { input.delete(); }
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if let Some(input) = self.modal_focused_input() { input.left(); }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if let Some(input) = self.modal_focused_input() { input.right(); }
                }
                Key::Named(NamedKey::Home) => {
                    if let Some(input) = self.modal_focused_input() { input.home(); }
                }
                Key::Named(NamedKey::End) => {
                    if let Some(input) = self.modal_focused_input() { input.end(); }
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            if let Some(input) = self.modal_focused_input() {
                                input.insert(text);
                            }
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }
        if self.emoji_name_prompt.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.emoji_name_prompt = None,
                Key::Named(NamedKey::Enter) => self.save_emoji_name(),
                Key::Named(NamedKey::Backspace) => {
                    if let Some((_, _, input)) = &mut self.emoji_name_prompt { input.backspace(); }
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some((_, _, input)) = &mut self.emoji_name_prompt { input.delete(); }
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if let Some((_, _, input)) = &mut self.emoji_name_prompt { input.left(); }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if let Some((_, _, input)) = &mut self.emoji_name_prompt { input.right(); }
                }
                Key::Named(NamedKey::Home) => {
                    if let Some((_, _, input)) = &mut self.emoji_name_prompt { input.home(); }
                }
                Key::Named(NamedKey::End) => {
                    if let Some((_, _, input)) = &mut self.emoji_name_prompt { input.end(); }
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            if let Some((_, _, input)) = &mut self.emoji_name_prompt { input.insert(text); }
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }
        if self.stage_topic_prompt.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.stage_topic_prompt = None,
                Key::Named(NamedKey::Enter) => self.save_stage_topic(),
                Key::Named(NamedKey::Backspace) => {
                    if let Some((_, input)) = &mut self.stage_topic_prompt { input.backspace(); }
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some((_, input)) = &mut self.stage_topic_prompt { input.delete(); }
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if let Some((_, input)) = &mut self.stage_topic_prompt { input.left(); }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if let Some((_, input)) = &mut self.stage_topic_prompt { input.right(); }
                }
                Key::Named(NamedKey::Home) => {
                    if let Some((_, input)) = &mut self.stage_topic_prompt { input.home(); }
                }
                Key::Named(NamedKey::End) => {
                    if let Some((_, input)) = &mut self.stage_topic_prompt { input.end(); }
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            if let Some((_, input)) = &mut self.stage_topic_prompt { input.insert(text); }
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }
        if self.rename_dm.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.rename_dm = None,
                Key::Named(NamedKey::Enter) => self.save_rename_dm(),
                Key::Named(NamedKey::Backspace) => {
                    if let Some((_, input)) = &mut self.rename_dm { input.backspace(); }
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some((_, input)) = &mut self.rename_dm { input.delete(); }
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if let Some((_, input)) = &mut self.rename_dm { input.left(); }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if let Some((_, input)) = &mut self.rename_dm { input.right(); }
                }
                Key::Named(NamedKey::Home) => {
                    if let Some((_, input)) = &mut self.rename_dm { input.home(); }
                }
                Key::Named(NamedKey::End) => {
                    if let Some((_, input)) = &mut self.rename_dm { input.end(); }
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            if let Some((_, input)) = &mut self.rename_dm { input.insert(text); }
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }
        if self.folder_rename.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.folder_rename = None,
                Key::Named(NamedKey::Enter) => self.save_rename_folder(),
                Key::Named(NamedKey::Backspace) => {
                    if let Some((_, input)) = &mut self.folder_rename { input.backspace(); }
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some((_, input)) = &mut self.folder_rename { input.delete(); }
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if let Some((_, input)) = &mut self.folder_rename { input.left(); }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if let Some((_, input)) = &mut self.folder_rename { input.right(); }
                }
                Key::Named(NamedKey::Home) => {
                    if let Some((_, input)) = &mut self.folder_rename { input.home(); }
                }
                Key::Named(NamedKey::End) => {
                    if let Some((_, input)) = &mut self.folder_rename { input.end(); }
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            if let Some((_, input)) = &mut self.folder_rename { input.insert(text); }
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }
        if self.soundboard_picker.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.soundboard_picker = None,
                Key::Named(NamedKey::Enter) => {
                    if let Some(sound_id) = self.soundboard_chosen_id() {
                        self.send_soundboard(sound_id);
                    }
                }
                Key::Named(NamedKey::ArrowDown) => self.soundboard_move_selection(1),
                Key::Named(NamedKey::ArrowUp) => self.soundboard_move_selection(-1),
                Key::Named(NamedKey::PageDown) => {
                    if let Some(picker) = &mut self.soundboard_picker { picker.scroll += 160.0; }
                }
                Key::Named(NamedKey::PageUp) => {
                    if let Some(picker) = &mut self.soundboard_picker { picker.scroll = (picker.scroll - 160.0).max(0.0); }
                }
                _ => {}
            }
            self.dirty = true;
            return;
        }
        if self.emoji_picker.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.emoji_picker = None,
                Key::Named(NamedKey::Enter) => {
                    let chosen = if self.emoji_picker.as_ref().map(|p| p.nav_active).unwrap_or(false) {
                        self.emoji_picker
                            .as_ref()
                            .and_then(|p| self.emoji_flat().get(p.selected).cloned())
                    } else {
                        None
                    };
                    if let Some(emoji) = chosen {
                        self.pick_emoji(emoji);
                    }
                }
                Key::Named(NamedKey::ArrowDown) => self.emoji_move_selection(0, 1),
                Key::Named(NamedKey::ArrowUp) => self.emoji_move_selection(0, -1),
                Key::Named(NamedKey::Backspace) => {
                    if let Some(picker) = &mut self.emoji_picker { picker.query.backspace(); picker.scroll = 0.0; picker.nav_active = false; picker.selected = 0; }
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some(picker) = &mut self.emoji_picker { picker.query.delete(); picker.nav_active = false; }
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if self.emoji_picker.as_ref().map(|p| p.nav_active).unwrap_or(false) {
                        self.emoji_move_selection(-1, 0);
                    } else if let Some(picker) = &mut self.emoji_picker { picker.query.left(); }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if self.emoji_picker.as_ref().map(|p| p.nav_active).unwrap_or(false) {
                        self.emoji_move_selection(1, 0);
                    } else if let Some(picker) = &mut self.emoji_picker { picker.query.right(); }
                }
                Key::Named(NamedKey::Home) => {
                    if let Some(picker) = &mut self.emoji_picker { picker.query.home(); }
                }
                Key::Named(NamedKey::End) => {
                    if let Some(picker) = &mut self.emoji_picker { picker.query.end(); }
                }
                Key::Named(NamedKey::PageDown) => {
                    if let Some(picker) = &mut self.emoji_picker { picker.scroll += 160.0; }
                }
                Key::Named(NamedKey::PageUp) => {
                    if let Some(picker) = &mut self.emoji_picker { picker.scroll = (picker.scroll - 160.0).max(0.0); }
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            if let Some(picker) = &mut self.emoji_picker { picker.query.insert(text); picker.scroll = 0.0; picker.nav_active = false; picker.selected = 0; }
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }
        if self.gif_picker.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.gif_picker = None,
                Key::Named(NamedKey::Enter) => {
                    if let Some(url) = self.gif_chosen_url() {
                        self.send_gif(url);
                    } else {
                        self.search_gifs();
                    }
                }
                Key::Named(NamedKey::ArrowDown) => self.gif_move_selection(0, 1),
                Key::Named(NamedKey::ArrowUp) => self.gif_move_selection(0, -1),
                Key::Named(NamedKey::Backspace) => {
                    if let Some(picker) = &mut self.gif_picker { picker.query.backspace(); picker.nav_active = false; }
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some(picker) = &mut self.gif_picker { picker.query.delete(); picker.nav_active = false; }
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if self.gif_picker.as_ref().map(|p| p.nav_active).unwrap_or(false) {
                        self.gif_move_selection(-1, 0);
                    } else if let Some(picker) = &mut self.gif_picker { picker.query.left(); }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if self.gif_picker.as_ref().map(|p| p.nav_active).unwrap_or(false) {
                        self.gif_move_selection(1, 0);
                    } else if let Some(picker) = &mut self.gif_picker { picker.query.right(); }
                }
                Key::Named(NamedKey::PageUp) => {
                    if let Some(picker) = &mut self.gif_picker { picker.scroll = (picker.scroll - 160.0).max(0.0); }
                }
                Key::Named(NamedKey::PageDown) => {
                    if let Some(picker) = &mut self.gif_picker { picker.scroll += 160.0; }
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            if let Some(picker) = &mut self.gif_picker { picker.query.insert(text); picker.nav_active = false; }
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }

        // Alt+arrows cycle servers, like Discord.
        if alt && self.screen == Screen::Main {
            match &key.logical_key {
                Key::Named(NamedKey::ArrowRight) => {
                    self.cycle_guild(1);
                    return;
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    self.cycle_guild(-1);
                    return;
                }
                _ => {}
            }
        }

        if ctrl {
            if let Key::Character(character) = &key.logical_key {
                match character.to_lowercase().as_str() {
                    "q" => self.should_quit = true,
                    "v" => self.paste(),
                    "c" => self.copy(),
                    "x" => self.cut(),
                    "f" => {
                        if self.search_open {
                            self.close_search();
                        } else if self.screen == Screen::Main {
                            self.open_search();
                        }
                    }
                    "k" => {
                        if self.quick_open {
                            self.close_quick_switcher();
                        } else if self.screen == Screen::Main {
                            self.open_quick_switcher();
                        }
                    }
                    // Discord's global call shortcuts.
                    "m" if shift => self.toggle_mute(),
                    "d" if shift => self.toggle_deafen(),
                    "," => {
                        self.search_open = false;
                        self.screen = match self.screen {
                            Screen::Settings => Screen::Main,
                            Screen::Main => Screen::Settings,
                            Screen::Login => Screen::Login,
                        };
                        if self.screen == Screen::Settings {
                            self.refresh_devices();
                        }
                    }
                    "s" if self.screen == Screen::Login => {}
                    _ => {}
                }
            }
            return;
        }

        if self.add_server.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.close_add_server(),
                Key::Named(NamedKey::Tab) => {
                    let next = match self.add_server.as_ref().map(|panel| panel.tab) {
                        Some(AddServerTab::Invite) => AddServerTab::Discover,
                        _ => AddServerTab::Invite,
                    };
                    if let Some(panel) = &mut self.add_server {
                        panel.tab = next;
                    }
                    if next == AddServerTab::Discover {
                        self.load_discovery();
                    }
                }
                Key::Named(NamedKey::Enter) => {
                    if self.add_server.as_ref().map(|panel| panel.tab) == Some(AddServerTab::Invite) {
                        self.resolve_invite();
                    }
                }
                Key::Named(NamedKey::Backspace) => {
                    if let Some(panel) = &mut self.add_server { panel.invite.backspace(); }
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some(panel) = &mut self.add_server { panel.invite.delete(); }
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if let Some(panel) = &mut self.add_server { panel.invite.left(); }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if let Some(panel) = &mut self.add_server { panel.invite.right(); }
                }
                Key::Named(NamedKey::Home) => {
                    if let Some(panel) = &mut self.add_server { panel.invite.home(); }
                }
                Key::Named(NamedKey::End) => {
                    if let Some(panel) = &mut self.add_server { panel.invite.end(); }
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            if let Some(panel) = &mut self.add_server { panel.invite.insert(text); }
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }

        if self.quick_open {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.close_quick_switcher(),
                Key::Named(NamedKey::Enter) => self.quick_choose(self.quick_selected),
                Key::Named(NamedKey::ArrowDown) => self.move_quick_selection(1),
                Key::Named(NamedKey::ArrowUp) => self.move_quick_selection(-1),
                Key::Named(NamedKey::Backspace) => {
                    self.quick.backspace();
                    self.refresh_quick_switcher();
                }
                Key::Named(NamedKey::Delete) => {
                    self.quick.delete();
                    self.refresh_quick_switcher();
                }
                Key::Named(NamedKey::ArrowLeft) => self.quick.left(),
                Key::Named(NamedKey::ArrowRight) => self.quick.right(),
                Key::Named(NamedKey::Home) => self.quick.home(),
                Key::Named(NamedKey::End) => self.quick.end(),
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            self.quick.insert(text);
                            self.refresh_quick_switcher();
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }

        if self.slash_open && self.screen == Screen::Main {
            match &key.logical_key {
                Key::Named(NamedKey::ArrowDown) => {
                    self.move_slash_selection(1);
                    return;
                }
                Key::Named(NamedKey::ArrowUp) => {
                    self.move_slash_selection(-1);
                    return;
                }
                Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Tab) => {
                    self.choose_slash(self.slash_selected);
                    return;
                }
                Key::Named(NamedKey::Escape) => {
                    self.close_slashes();
                    return;
                }
                _ => {}
            }
        }

        if self.mention_open && self.screen == Screen::Main {
            match &key.logical_key {
                Key::Named(NamedKey::ArrowDown) => {
                    self.move_mention_selection(1);
                    return;
                }
                Key::Named(NamedKey::ArrowUp) => {
                    self.move_mention_selection(-1);
                    return;
                }
                Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Tab) => {
                    self.choose_mention(self.mention_selected);
                    return;
                }
                Key::Named(NamedKey::Escape) => {
                    self.close_mentions();
                    return;
                }
                _ => {}
            }
        }

        if self.screen == Screen::Main && self.friends_open {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.friends_open = false,
                Key::Named(NamedKey::Enter) => self.send_friend_request(),
                Key::Named(NamedKey::Backspace) => self.friend_input.backspace(),
                Key::Named(NamedKey::Delete) => self.friend_input.delete(),
                Key::Named(NamedKey::ArrowLeft) => self.friend_input.left(),
                Key::Named(NamedKey::ArrowRight) => self.friend_input.right(),
                Key::Named(NamedKey::Home) => self.friend_input.home(),
                Key::Named(NamedKey::End) => self.friend_input.end(),
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            self.friend_input.insert(text);
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }

        if self.search_open {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.close_search(),
                Key::Named(NamedKey::Enter) => self.activate_search_result(self.search_selected),
                Key::Named(NamedKey::ArrowDown) => self.move_search_selection(1),
                Key::Named(NamedKey::ArrowUp) => self.move_search_selection(-1),
                Key::Named(NamedKey::Backspace) => {
                    self.search.backspace();
                    self.refresh_search();
                }
                Key::Named(NamedKey::Delete) => {
                    self.search.delete();
                    self.refresh_search();
                }
                Key::Named(NamedKey::ArrowLeft) => self.search.left(),
                Key::Named(NamedKey::ArrowRight) => self.search.right(),
                Key::Named(NamedKey::Home) => self.search.home(),
                Key::Named(NamedKey::End) => self.search.end(),
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            self.search.insert(text);
                            self.refresh_search();
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }

        // Custom status editor in the presence menu has its own keys.
        if self.screen == Screen::Main && self.status_custom_focus {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => {
                    self.status_custom_focus = false;
                }
                Key::Named(NamedKey::Enter) => {
                    let text = self.status_custom_input.text.clone();
                    self.set_custom_status(&text);
                }
                Key::Named(NamedKey::Backspace) => {
                    self.status_custom_input.backspace();
                }
                Key::Named(NamedKey::Delete) => {
                    self.status_custom_input.delete();
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    self.status_custom_input.left();
                }
                Key::Named(NamedKey::ArrowRight) => {
                    self.status_custom_input.right();
                }
                Key::Named(NamedKey::Home) => {
                    self.status_custom_input.home();
                }
                Key::Named(NamedKey::End) => {
                    self.status_custom_input.end();
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            self.status_custom_input.insert(text);
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }

        // Create-event form fields have their own key routing while open.
        if self.event_create.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.event_create = None,
                Key::Named(NamedKey::Tab) => {
                    if let Some(form) = &mut self.event_create {
                        form.focus = (form.focus + 1) % 5;
                    }
                }
                Key::Named(NamedKey::Enter) => self.save_event_create(),
                _ => {
                    let input = self.event_focused_input();
                    if let Some(input) = input {
                        match &key.logical_key {
                            Key::Named(NamedKey::Backspace) => input.backspace(),
                            Key::Named(NamedKey::Delete) => input.delete(),
                            Key::Named(NamedKey::ArrowLeft) => input.left(),
                            Key::Named(NamedKey::ArrowRight) => input.right(),
                            Key::Named(NamedKey::Home) => input.home(),
                            Key::Named(NamedKey::End) => input.end(),
                            _ => {
                                if let Some(text) = &key.text {
                                    if !text.chars().any(|c| c.is_control()) {
                                        input.insert(text);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }

        // Poll editor fields have their own key routing while focused.
        if self.screen == Screen::Main && self.poll_compose && self.poll_focus != 0 {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => {
                    self.poll_compose = false;
                    self.poll_focus = 0;
                }
                Key::Named(NamedKey::Tab) => {
                    self.poll_focus = self.poll_focus % 5 + 1;
                }
                Key::Named(NamedKey::Enter) => {
                    if self.poll_focus < 5 {
                        self.poll_focus += 1;
                    } else {
                        self.send_composer();
                    }
                }
                _ => {
                    let input = if self.poll_focus == 1 {
                        Some(&mut self.poll_question)
                    } else {
                        let idx = (self.poll_focus as usize).saturating_sub(2);
                        self.poll_answers.get_mut(idx)
                    };
                    if let Some(input) = input {
                        match &key.logical_key {
                            Key::Named(NamedKey::Backspace) => input.backspace(),
                            Key::Named(NamedKey::Delete) => input.delete(),
                            Key::Named(NamedKey::ArrowLeft) => input.left(),
                            Key::Named(NamedKey::ArrowRight) => input.right(),
                            Key::Named(NamedKey::Home) => input.home(),
                            Key::Named(NamedKey::End) => input.end(),
                            _ => {
                                if let Some(text) = &key.text {
                                    if !text.chars().any(|c| c.is_control()) {
                                        input.insert(text);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }

        // Profile nickname field has its own key routing while focused.
        if self.screen == Screen::Main && self.profile.as_ref().map(|p| p.nick_focus).unwrap_or(false) {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => {
                    if let Some(view) = &mut self.profile {
                        view.nick_focus = false;
                    }
                }
                Key::Named(NamedKey::Enter) => self.save_nickname(),
                Key::Named(NamedKey::Backspace) => {
                    if let Some(view) = &mut self.profile {
                        view.nick.backspace();
                    }
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some(view) = &mut self.profile {
                        view.nick.delete();
                    }
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if let Some(view) = &mut self.profile {
                        view.nick.left();
                    }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if let Some(view) = &mut self.profile {
                        view.nick.right();
                    }
                }
                Key::Named(NamedKey::Home) => {
                    if let Some(view) = &mut self.profile {
                        view.nick.home();
                    }
                }
                Key::Named(NamedKey::End) => {
                    if let Some(view) = &mut self.profile {
                        view.nick.end();
                    }
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            if let Some(view) = &mut self.profile {
                                view.nick.insert(text);
                            }
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }

        // Profile note field has its own key routing while focused.
        if self.screen == Screen::Main && self.profile.as_ref().map(|p| p.note_focus).unwrap_or(false) {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => {
                    if let Some(view) = &mut self.profile {
                        view.note_focus = false;
                    }
                }
                Key::Named(NamedKey::Enter) => self.save_profile_note(),
                Key::Named(NamedKey::Backspace) => {
                    if let Some(view) = &mut self.profile {
                        view.note.backspace();
                    }
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some(view) = &mut self.profile {
                        view.note.delete();
                    }
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if let Some(view) = &mut self.profile {
                        view.note.left();
                    }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if let Some(view) = &mut self.profile {
                        view.note.right();
                    }
                }
                Key::Named(NamedKey::Home) => {
                    if let Some(view) = &mut self.profile {
                        view.note.home();
                    }
                }
                Key::Named(NamedKey::End) => {
                    if let Some(view) = &mut self.profile {
                        view.note.end();
                    }
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            if let Some(view) = &mut self.profile {
                                view.note.insert(text);
                            }
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }

        // Own-profile bio field has its own key routing while focused.
        if self.screen == Screen::Main && self.profile.as_ref().map(|p| p.bio_focus).unwrap_or(false) {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => {
                    if let Some(view) = &mut self.profile {
                        view.bio_focus = false;
                    }
                }
                Key::Named(NamedKey::Enter) => self.save_own_bio(),
                Key::Named(NamedKey::Backspace) => {
                    if let Some(view) = &mut self.profile {
                        view.bio.backspace();
                    }
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some(view) = &mut self.profile {
                        view.bio.delete();
                    }
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if let Some(view) = &mut self.profile {
                        view.bio.left();
                    }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if let Some(view) = &mut self.profile {
                        view.bio.right();
                    }
                }
                Key::Named(NamedKey::Home) => {
                    if let Some(view) = &mut self.profile {
                        view.bio.home();
                    }
                }
                Key::Named(NamedKey::End) => {
                    if let Some(view) = &mut self.profile {
                        view.bio.end();
                    }
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            if let Some(view) = &mut self.profile {
                                view.bio.insert(text);
                            }
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }

        // Forum post title field has its own key routing while focused.
        if self.screen == Screen::Main && self.forum_create && self.forum_title_focus {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => {
                    self.forum_create = false;
                    self.forum_title_focus = false;
                    self.forum_title.clear();
                }
                Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Tab) => {
                    self.forum_title_focus = false;
                    self.composer_focused = true;
                }
                Key::Named(NamedKey::Backspace) => {
                    self.forum_title.backspace();
                }
                Key::Named(NamedKey::Delete) => {
                    self.forum_title.delete();
                }
                Key::Named(NamedKey::ArrowLeft) => self.forum_title.left(),
                Key::Named(NamedKey::ArrowRight) => self.forum_title.right(),
                Key::Named(NamedKey::Home) => self.forum_title.home(),
                Key::Named(NamedKey::End) => self.forum_title.end(),
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            self.forum_title.insert(text);
                        }
                    }
                }
            }
            self.dirty = true;
            return;
        }

        match self.screen {
            Screen::Login => match &key.logical_key {                Key::Named(NamedKey::Enter) => self.submit_login(),
                Key::Named(NamedKey::Escape) => {
                    if self.login_mode == LoginMode::Qr {
                        self.cancel_qr();
                    } else if self.login_mfa_ticket.is_some() {
                        self.login_mfa_ticket = None;
                        self.login_focus = LoginField::Password;
                    } else {
                        self.login_error = None;
                    }
                }
                Key::Named(NamedKey::Tab) => self.cycle_login_focus(),
                Key::Named(NamedKey::Backspace) => {
                    self.focused_login_input().backspace();
                }
                Key::Named(NamedKey::Delete) => {
                    self.focused_login_input().delete();
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    self.focused_login_input().left();
                }
                Key::Named(NamedKey::ArrowRight) => {
                    self.focused_login_input().right();
                }
                Key::Named(NamedKey::Home) => {
                    self.focused_login_input().home();
                }
                Key::Named(NamedKey::End) => {
                    self.focused_login_input().end();
                }
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            self.focused_login_input().insert(text);
                        }
                    }
                }
            },
            Screen::Settings => {
                if self.settings_search_focus {
                    match &key.logical_key {
                        Key::Named(NamedKey::Escape) => {
                            if self.settings_search.text.is_empty() {
                                self.settings_search_focus = false;
                                self.screen = Screen::Main;
                            } else {
                                self.settings_search.clear();
                            }
                        }
                        Key::Named(NamedKey::Enter) => {
                            // Jump to the first tab matching the search.
                            for (tab, label) in [
                                (SettingsTab::Account, "Account"),
                                (SettingsTab::Voice, "Voice & Video"),
                                (SettingsTab::Themes, "Appearance"),
                                (SettingsTab::Plugins, "Plugins"),
                            ] {
                                if self.settings_tab_visible(tab, label) {
                                    self.settings_tab = tab;
                                    self.settings_scroll = 0.0;
                                    break;
                                }
                            }
                            self.settings_search_focus = false;
                        }
                        Key::Named(NamedKey::Backspace) => self.settings_search.backspace(),
                        Key::Named(NamedKey::Delete) => self.settings_search.delete(),
                        Key::Named(NamedKey::ArrowLeft) => self.settings_search.left(),
                        Key::Named(NamedKey::ArrowRight) => self.settings_search.right(),
                        Key::Named(NamedKey::Home) => self.settings_search.home(),
                        Key::Named(NamedKey::End) => self.settings_search.end(),
                        _ => {
                            if let Some(text) = &key.text {
                                if !text.chars().any(|c| c.is_control()) {
                                    self.settings_search.insert(text);
                                }
                            }
                        }
                    }
                    self.dirty = true;
                    return;
                }
                match &key.logical_key {
                    Key::Named(NamedKey::Escape) => self.screen = Screen::Main,
                    Key::Named(NamedKey::Tab) => {
                        self.settings_tab = match self.settings_tab {
                            SettingsTab::Themes => SettingsTab::Plugins,
                            SettingsTab::Plugins => SettingsTab::Account,
                            SettingsTab::Account => SettingsTab::Voice,
                            SettingsTab::Voice => SettingsTab::Themes,
                        };
                        self.settings_scroll = 0.0;
                    }
                    _ => {}
                }
            }
            Screen::Main => match &key.logical_key {
                Key::Named(NamedKey::Escape) => {
                    if self.status_menu {
                        self.status_menu = false;
                    } else if self.reply_to.is_some() {
                        self.reply_to = None;
                    } else if self.editing.is_some() {
                        self.editing = None;
                        self.composer.clear();
                    } else {
                        self.composer_focused = false;
                    }
                }
                Key::Named(NamedKey::PageUp) => self.scroll_messages(240.0),
                Key::Named(NamedKey::PageDown) => self.scroll_messages(-240.0),
                Key::Named(NamedKey::Enter) => {
                    if shift {
                        self.composer.insert("\n");
                    } else {
                        self.send_composer();
                    }
                }
                Key::Named(NamedKey::Backspace) => {
                    self.composer.backspace();
                    self.update_mentions();
                    self.update_slashes();
                    self.send_typing();
                }
                Key::Named(NamedKey::Delete) => {
                    self.composer.delete();
                    self.update_mentions();
                    self.update_slashes();
                }
                Key::Named(NamedKey::ArrowLeft) => self.composer.left(),
                Key::Named(NamedKey::ArrowRight) => self.composer.right(),
                Key::Named(NamedKey::ArrowUp) => self.composer.home(),
                Key::Named(NamedKey::ArrowDown) => self.composer.end(),
                Key::Named(NamedKey::Home) => self.composer.home(),
                Key::Named(NamedKey::End) => self.composer.end(),
                _ => {
                    if let Some(text) = &key.text {
                        if !text.chars().any(|c| c.is_control()) {
                            self.composer.insert(text);
                            self.composer_focused = true;
                            self.update_mentions();
                            self.update_slashes();
                            self.send_typing();
                        }
                    }
                }
            },
        }
    }

    fn paste(&mut self) {
        // On Wayland arboard goes through XWayland and cannot see copies from
        // native Wayland apps, so use wl-paste when it is available.
        if std::env::var_os("WAYLAND_DISPLAY").is_some() && self.paste_wayland() {
            return;
        }
        self.paste_arboard();
    }

    /// Insert pasted text into whatever text field has focus.
    fn insert_pasted_text(&mut self, text: &str) {
        if let Some(panel) = &mut self.add_server {
            panel.invite.insert(text);
            return;
        }
        if self.friends_open {
            self.friend_input.insert(text);
            return;
        }
        if self.search_open {
            self.search.insert(text);
            self.refresh_search();
            return;
        }
        if self.forum_create && self.forum_title_focus {
            self.forum_title.insert(text);
            return;
        }
        if self.profile.as_ref().map(|p| p.note_focus).unwrap_or(false) {
            if let Some(view) = &mut self.profile {
                view.note.insert(text);
            }
            return;
        }
        if self.profile.as_ref().map(|p| p.nick_focus).unwrap_or(false) {
            if let Some(view) = &mut self.profile {
                view.nick.insert(text);
            }
            return;
        }
        if self.status_custom_focus {
            self.status_custom_input.insert(text);
            return;
        }
        if let Some((_, _, input)) = &mut self.move_picker {
            input.insert(text);
            return;
        }
        if let Some((_, input)) = &mut self.group_add {
            input.insert(text);
            return;
        }
        if let Some((_, _, input)) = &mut self.forward_picker {
            input.insert(text);
            return;
        }
        if let Some((_, _, input)) = &mut self.emoji_name_prompt {
            input.insert(text);
            return;
        }
        if let Some(input) = self.event_focused_input() {
            input.insert(text);
            return;
        }
        if self.poll_compose && self.poll_focus != 0 {
            if self.poll_focus == 1 {
                self.poll_question.insert(text);
            } else if let Some(input) = self.poll_answers.get_mut((self.poll_focus as usize).saturating_sub(2)) {
                input.insert(text);
            }
            return;
        }
        if let Some(picker) = &mut self.emoji_picker {
            picker.query.insert(text);
            picker.scroll = 0.0;
            return;
        }
        match self.screen {
            Screen::Main => {
                self.composer.insert(text);
                self.composer_focused = true;
                self.update_mentions();
                self.update_slashes();
            }
            _ => {}
        }
    }

    /// Attach pasted files, respecting the five-file limit.
    fn attach_paths(&mut self, paths: Vec<std::path::PathBuf>) {
        for path in paths {
            if self.attachments.len() >= 5 {
                self.toast_text("at most 5 attachments per message");
                break;
            }
            if path.is_file() {
                self.attachments.push(path);
            }
        }
        self.dirty = true;
    }

    fn attach_image_bytes(&mut self, width: usize, height: usize, rgba: Vec<u8>) {
        if self.attachments.len() >= 5 {
            self.toast_text("at most 5 attachments per message");
            return;
        }
        match save_rgba_image(width, height, rgba) {
            Ok(path) => {
                self.attachments.push(path);
                self.dirty = true;
            }
            Err(error) => self.toast_text(format!("clipboard image: {error}")),
        }
    }

    /// Paste through wl-clipboard. Returns false when it is not usable so the
    /// caller can fall back to arboard.
    fn paste_wayland(&mut self) -> bool {
        use std::process::Command;
        let Ok(output) = Command::new("wl-paste").arg("--list-types").output() else {
            return false;
        };
        if !output.status.success() {
            return false;
        }
        let types = String::from_utf8_lossy(&output.stdout).to_string();
        let types: Vec<&str> = types.lines().map(str::trim).collect();
        let has = |kind: &str| types.iter().any(|t| t.eq_ignore_ascii_case(kind));
        let read = |kind: &str| -> Option<Vec<u8>> {
            let output = Command::new("wl-paste").args(["--no-newline", "--type", kind]).output().ok()?;
            output.status.success().then_some(output.stdout)
        };

        if has("text/uri-list") || has("x-special/gnome-copied-files") {
            let kind = if has("text/uri-list") { "text/uri-list" } else { "x-special/gnome-copied-files" };
            if let Some(data) = read(kind) {
                let paths = file_paths_from_clipboard(&String::from_utf8_lossy(&data));
                if !paths.is_empty() {
                    self.attach_paths(paths);
                    return true;
                }
            }
        }
        if has("image/png") || has("image/jpeg") {
            let kind = if has("image/png") { "image/png" } else { "image/jpeg" };
            if let Some(bytes) = read(kind) {
                match image::load_from_memory(&bytes) {
                    Ok(decoded) => {
                        let rgba = decoded.to_rgba8();
                        let (width, height) = rgba.dimensions();
                        self.attach_image_bytes(width as usize, height as usize, rgba.into_raw());
                        return true;
                    }
                    Err(error) => {
                        self.toast_text(format!("clipboard image: {error}"));
                        return true;
                    }
                }
            }
        }
        if has("text/plain;charset=utf-8") || has("text/plain") || has("UTF8_STRING") || has("STRING") {
            let kind = if has("text/plain;charset=utf-8") {
                "text/plain;charset=utf-8"
            } else if has("text/plain") {
                "text/plain"
            } else if has("UTF8_STRING") {
                "UTF8_STRING"
            } else {
                "STRING"
            };
            if let Some(data) = read(kind) {
                let text = String::from_utf8_lossy(&data).to_string();
                if !text.is_empty() {
                    self.insert_pasted_text(&text);
                    return true;
                }
            }
        }
        self.toast_text("clipboard is empty or holds an unsupported format");
        true
    }

    fn paste_arboard(&mut self) {
        let mut clipboard = match arboard::Clipboard::new() {
            Ok(clipboard) => clipboard,
            Err(error) => {
                self.toast_text(format!("clipboard unavailable: {error}"));
                return;
            }
        };
        // Text first; a copied image (screenshot, file manager) becomes an
        // attachment instead of an error.
        if let Ok(text) = clipboard.get_text() {
            if !text.is_empty() {
                self.insert_pasted_text(&text);
                return;
            }
        }
        match clipboard.get_image() {
            Ok(image) => self.attach_image_bytes(image.width, image.height, image.bytes.to_vec()),
            Err(_) => self.toast_text("clipboard is empty or holds an unsupported format"),
        }
    }

    fn copy(&mut self) {
        let text = if self.search_open {
            self.search.text.clone()
        } else {
            match self.screen {
                Screen::Login => String::new(),
                _ => self.composer.text.clone(),
            }
        };
        if text.is_empty() {
            return;
        }
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            use std::process::{Command, Stdio};
            if let Ok(mut child) = Command::new("wl-copy").stdin(Stdio::piped()).spawn() {
                use std::io::Write;
                if let Some(mut stdin) = child.stdin.take() {
                    if stdin.write_all(text.as_bytes()).is_ok() {
                        drop(stdin);
                        let _ = child.wait();
                        return;
                    }
                }
                let _ = child.kill();
            }
        }
        if let Err(error) = arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text)) {
            self.toast_text(format!("clipboard: {error}"));
        }
    }

    fn cut(&mut self) {
        self.copy();
        if self.search_open {
            self.search.clear();
            self.refresh_search();
            return;
        }
        match self.screen {
            Screen::Login => {}
            Screen::Main => self.composer.clear(),
            Screen::Settings => {}
        }
    }

    fn on_click(&mut self, position: Vec2) {
        log::debug!("click at {position:?}");
        // Clicking outside the profile note field unfocuses it.
        if self.profile.as_ref().map(|p| p.note_focus).unwrap_or(false)
            && !self.hit.profile_note_field.contains(position)
        {
            if let Some(view) = &mut self.profile {
                view.note_focus = false;
            }
        }
        if self.profile.as_ref().map(|p| p.nick_focus).unwrap_or(false)
            && !self.hit.profile_nick_field.contains(position)
        {
            if let Some(view) = &mut self.profile {
                view.nick_focus = false;
            }
        }
        if self.profile.as_ref().map(|p| p.bio_focus).unwrap_or(false)
            && !self.hit.profile_bio_field.contains(position)
        {
            if let Some(view) = &mut self.profile {
                view.bio_focus = false;
            }
        }
        // Bot modal dialog captures clicks while open.
        if self.modal.is_some() {
            if self.hit.modal_submit.contains(position) {
                self.submit_modal();
            } else if self.hit.modal_cancel.contains(position) {
                self.modal = None;
                self.dirty = true;
            } else if let Some((index, _)) =
                self.hit.modal_file_clears.iter().find(|(_, rect)| rect.contains(position)).cloned()
            {
                self.clear_modal_files(index);
            } else if let Some((index, value, _)) =
                self.hit.modal_option_rows.iter().find(|(_, _, rect)| rect.contains(position)).cloned()
            {
                self.choose_modal_option(index, &value);
            } else if let Some((index, _)) =
                self.hit.modal_fields.iter().find(|(_, rect)| rect.contains(position)).cloned()
            {
                let raw_type = self
                    .modal
                    .as_ref()
                    .and_then(|modal| modal.fields.get(index))
                    .map(|field| field.raw_type);
                if raw_type == Some(19) {
                    self.pick_modal_files(index);
                } else {
                    let is_select = self
                        .modal
                        .as_ref()
                        .and_then(|modal| modal.fields.get(index))
                        .map(|field| field.supported && !matches!(field.raw_type, 4 | 21 | 22 | 23 | 28))
                        .unwrap_or(false);
                    if is_select {
                        self.toggle_modal_select(index);
                    } else if let Some(modal) = &mut self.modal {
                        modal.focus = index;
                        self.dirty = true;
                    }
                }
            } else if !self.hit.modal_panel.contains(position) {
                self.modal = None;
                self.dirty = true;
            }
            return;
        }
        // Emoji-name prompt captures clicks while open.
        if self.emoji_name_prompt.is_some() {
            if self.hit.emoji_prompt_save.contains(position) {
                self.save_emoji_name();
            } else if self.hit.emoji_prompt_cancel.contains(position) || !self.hit.emoji_prompt_panel.contains(position) {
                self.emoji_name_prompt = None;
                self.dirty = true;
            }
            return;
        }
        // Start-stage topic prompt captures clicks while open.
        if self.stage_topic_prompt.is_some() {
            if self.hit.stage_topic_save.contains(position) {
                self.save_stage_topic();
            } else if self.hit.stage_topic_cancel.contains(position) || !self.hit.stage_topic_panel.contains(position) {
                self.stage_topic_prompt = None;
                self.dirty = true;
            }
            return;
        }
        // Group DM rename modal captures clicks while open.
        if self.rename_dm.is_some() {
            if self.hit.rename_save.contains(position) {
                self.save_rename_dm();
            } else if self.hit.rename_cancel.contains(position) {
                self.rename_dm = None;
                self.dirty = true;
            } else if !self.hit.rename_panel.contains(position) {
                self.rename_dm = None;
                self.dirty = true;
            }
            return;
        }
        // Folder rename modal captures clicks while open (shares the
        // rename_* hitboxes with the group DM modal; only one is open).
        if self.folder_rename.is_some() {
            if self.hit.rename_save.contains(position) {
                self.save_rename_folder();
            } else if self.hit.rename_cancel.contains(position) {
                self.folder_rename = None;
                self.dirty = true;
            } else if !self.hit.rename_panel.contains(position) {
                self.folder_rename = None;
                self.dirty = true;
            }
            return;
        }
        // Spoiler blocks reveal on click (checked before the message
        // row handling below would claim the click).
        if let Some((key, _)) = self.hit.spoiler_blocks.iter().find(|(_, rect)| rect.contains(position)).cloned() {
            self.revealed_spoilers.insert(key);
            self.dirty = true;
            return;
        }
        // Collapsible headers toggle their item's expanded state.
        // Expanded state resolves at plan-build time, so evict the
        // message's cached plan to rebuild it with the new state.
        if let Some((key, _)) = self.hit.collapsible_headers.iter().find(|(_, rect)| rect.contains(position)).cloned() {
            if !self.collapsible_toggles.insert(key) {
                self.collapsible_toggles.remove(&key);
            }
            self.plan_cache.borrow_mut().retain(|(channel, message, _, _), _| *channel != key.0 || *message != key.1);
            self.dirty = true;
            return;
        }
        // Move-to-channel picker captures clicks while open.
        if self.move_picker.is_some() {
            if let Some((dest, _)) = self.hit.move_rows.iter().find(|(_, rect)| rect.contains(position)).cloned() {
                self.move_member_to(dest);
            } else if !self.hit.move_panel.contains(position) {
                self.move_picker = None;
                self.dirty = true;
            }
            return;
        }
        // Add-people picker captures clicks while open.
        if self.group_add.is_some() {
            if let Some((user_id, _)) = self.hit.group_add_rows.iter().find(|(_, rect)| rect.contains(position)).cloned() {
                self.add_group_recipient(user_id);
            } else if !self.hit.group_add_panel.contains(position) {
                self.group_add = None;
                self.dirty = true;
            }
            return;
        }
        // Forward picker modal captures clicks while open.
        if self.forward_picker.is_some() {
            if let Some((dest, _)) = self.hit.forward_rows.iter().find(|(_, rect)| rect.contains(position)).cloned() {
                self.send_forward(dest);
            } else if !self.hit.forward_panel.contains(position) {
                self.forward_picker = None;
                self.dirty = true;
            }
            return;
        }
        // Update banner: Update installs+restarts, Later dismisses.
        if self.hit.update_banner.w > 0.0 {
            if self.hit.update_install_btn.contains(position) {
                self.install_available_update();
                return;
            }
            if self.hit.update_dismiss_btn.contains(position) {
                self.update_dismissed = true;
                self.dirty = true;
                return;
            }
        }
        // Presence status menu (opened from our own avatar).
        if self.status_menu {
            if self.hit.status_custom_field.w > 0.0 && self.hit.status_custom_field.contains(position) {
                self.status_custom_focus = true;
                return;
            }
            if self.hit.status_custom_row.w > 0.0 && self.hit.status_custom_row.contains(position) {
                if !self.status_custom_focus {
                    self.status_custom_input = crate::widgets::TextInput::new(self.config.custom_status.clone());
                }
                self.status_custom_focus = true;
                self.dirty = true;
                return;
            }
            if self.hit.status_profile_row.w > 0.0 && self.hit.status_profile_row.contains(position) {
                self.status_menu = false;
                self.status_custom_focus = false;
                if let Some(me) = self.state.me.as_ref() {
                    let me_id = me.id;
                    self.open_profile(me_id);
                }
                return;
            }
            if self.hit.status_switch_row.w > 0.0 && self.hit.status_switch_row.contains(position) {
                self.status_menu = false;
                self.status_custom_focus = false;
                self.screen = Screen::Settings;
                self.settings_tab = SettingsTab::Account;
                self.dirty = true;
                return;
            }
            if let Some((status, _)) = self.hit.status_rows.iter().find(|(_, rect)| rect.contains(position)).cloned() {
                self.set_status(&status);
                return;
            }
            if self.hit.own_avatar.contains(position) {
                self.status_menu = false;
                self.status_custom_focus = false;
                return;
            }
            self.status_menu = false; // outside click: close, then fall through
            self.status_custom_focus = false;
        }
        if self.hit.own_avatar.contains(position) {
            self.status_menu = !self.status_menu;
            self.dirty = true;
            return;
        }
        // Volume slider inside an open context menu: pressing it sets
        // the volume and starts a drag (menu stays open).
        if let Some((user, rect)) = self.hit.context_slider {
            if rect.contains(position) {
                let frac = ((position.x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
                self.set_user_volume(user, frac * 2.0);
                self.volume_drag_user = Some(user);
                return;
            }
        }
        if self.context_menu.is_some() {
            let action = self
                .hit
                .context_rows
                .iter()
                .find(|(_, rect)| rect.contains(position))
                .and_then(|(index, _)| {
                    self.context_menu.as_ref()?.entries.get(*index).map(|entry| entry.action.clone())
                });
            let menu_snapshot = self.context_menu.clone();
            self.context_menu = None;
            self.dirty = true;
            if let Some(action) = action {
                // Destructive moderation asks once more, in place.
                let confirm = match &action {
                    crate::app::ContextAction::KickMember(user) => Some((*user, false)),
                    crate::app::ContextAction::BanMember(user) => Some((*user, true)),
                    _ => None,
                };
                if let Some((user, ban)) = confirm {
                    let name = self.state.user_name(user);
                    if let Some(mut menu) = menu_snapshot {
                        use crate::app::{ContextAction, ContextEntry, ContextIcon};
                        menu.entries = vec![
                            ContextEntry::new(
                                format!("Confirm {} of {name}", if ban { "ban" } else { "kick" }),
                                ContextIcon::Delete,
                                if ban { ContextAction::ConfirmBan(user) } else { ContextAction::ConfirmKick(user) },
                            )
                            .danger(),
                            ContextEntry::new("Cancel", ContextIcon::Close, ContextAction::CancelAction),
                        ];
                        self.context_menu = Some(menu);
                    }
                    self.dirty = true;
                } else if let crate::app::ContextAction::LeaveGuild(guild) = action {
                    // Leaving/deleting a server also asks once more.
                    let name = self.state.guilds.get(&guild).map(|g| g.name.clone()).unwrap_or_else(|| "this server".into());
                    let is_owner = self
                        .state
                        .guilds
                        .get(&guild)
                        .and_then(|g| g.owner_id)
                        .map(|owner_id| self.state.me.as_ref().map(|me| me.id) == Some(owner_id))
                        .unwrap_or(false);
                    if let Some(mut menu) = menu_snapshot {
                        use crate::app::{ContextAction, ContextEntry, ContextIcon};
                        menu.entries = vec![
                            ContextEntry::new(
                                format!("Confirm {} of {name}", if is_owner { "deletion" } else { "leaving" }),
                                ContextIcon::Delete,
                                ContextAction::ConfirmLeaveGuild(guild),
                            )
                            .danger(),
                            ContextEntry::new("Cancel", ContextIcon::Close, ContextAction::CancelAction),
                        ];
                        self.context_menu = Some(menu);
                    }
                    self.dirty = true;
                } else if let crate::app::ContextAction::TimeoutMember(user) = action {
                    // Swap the menu for duration choices.
                    if let Some(mut menu) = menu_snapshot {
                        use crate::app::{ContextAction, ContextEntry, ContextIcon};
                        let mut entries: Vec<ContextEntry> = [
                            ("5 minutes", 300u64),
                            ("1 hour", 3600),
                            ("1 day", 86_400),
                            ("1 week", 604_800),
                        ]
                        .iter()
                        .map(|(label, seconds)| {
                            ContextEntry::new(
                                format!("Timeout for {label}"),
                                ContextIcon::Volume,
                                ContextAction::TimeoutFor { user, seconds: *seconds },
                            )
                        })
                        .collect();
                        if self.active_guild.map(|g| self.is_timed_out(g, user)).unwrap_or(false) {
                            entries.push(ContextEntry::new(
                                "Remove timeout",
                                ContextIcon::Check,
                                ContextAction::TimeoutFor { user, seconds: 0 },
                            ));
                        }
                        entries.push(ContextEntry::new("Cancel", ContextIcon::Close, ContextAction::CancelAction));
                        menu.entries = entries;
                        self.context_menu = Some(menu);
                    }
                    self.dirty = true;
                } else {
                    self.run_context_action(action);
                }
            }
            return;
        }
        if self.server_settings.is_some() {
            if self.hit.server_settings_close.contains(position) {
                self.close_server_settings();
            } else if let Some((tab, _)) =
                self.hit.server_settings_tabs.iter().find(|(_, rect)| rect.contains(position)).cloned()
            {
                self.run_server_settings_action(crate::app::ServerSettingsAction::Tab(tab));
            } else if let Some((action, _)) =
                self.hit.server_settings_rows.iter().find(|(_, rect)| rect.contains(position)).cloned()
            {
                self.run_server_settings_action(action);
            } else if !self.hit.server_settings_panel.contains(position) {
                self.close_server_settings();
            } else if let Some(settings) = &mut self.server_settings {
                // A click on the panel background drops input focus.
                settings.name_focused = false;
                settings.channel_focused = false;
                settings.member_query_focused = false;
                settings.webhook_name_focused = false;
            }
            return;
        }
        if self.quick_open {
            if let Some((index, _)) =
                self.hit.quick_rows.iter().find(|(_, rect)| rect.contains(position)).cloned()
            {
                self.quick_choose(index);
            } else if !self.hit.quick_panel.contains(position) {
                self.close_quick_switcher();
            }
            return;
        }
        if self.slash_open {
            if let Some((index, _)) =
                self.hit.slash_rows.iter().find(|(_, rect)| rect.contains(position)).cloned()
            {
                self.choose_slash(index);
            } else {
                self.close_slashes();
            }
            return;
        }
        if self.mention_open {
            if let Some((index, _)) =
                self.hit.mention_rows.iter().find(|(_, rect)| rect.contains(position)).cloned()
            {
                self.choose_mention(index);
            } else {
                self.close_mentions();
            }
            return;
        }
        if self.hit.pins_button.contains(position) {
            if self.pins_open {
                self.close_pins();
            } else {
                self.open_pins();
            }
            return;
        }
        if self.hit.threads_button.contains(position) {
            if self.threads_open {
                self.close_threads();
            } else {
                self.open_threads();
            }
            return;
        }
        if self.hit.events_button.w > 0.0 && self.hit.events_button.contains(position) {
            if self.events_open {
                self.close_events();
            } else {
                self.open_events();
            }
            return;
        }
        // Scheduled-events panel captures clicks while open.
        if self.events_open {
            if self.event_create.is_some() {
                if self.hit.event_form_create.w > 0.0 && self.hit.event_form_create.contains(position) {
                    self.save_event_create();
                    return;
                }
                if self.hit.event_form_voice.w > 0.0 && self.hit.event_form_voice.contains(position) {
                    if let Some(form) = &mut self.event_create {
                        form.external = false;
                    }
                    self.dirty = true;
                    return;
                }
                if self.hit.event_form_external.w > 0.0 && self.hit.event_form_external.contains(position) {
                    if let Some(form) = &mut self.event_create {
                        form.external = true;
                    }
                    self.dirty = true;
                    return;
                }
                if let Some((focus, _)) = self.hit.event_form_fields.iter().find(|(_, rect)| rect.contains(position)).cloned() {
                    if let Some(form) = &mut self.event_create {
                        form.focus = focus;
                    }
                    self.dirty = true;
                    return;
                }
                if let Some((channel_id, _)) = self.hit.event_form_channels.iter().find(|(_, rect)| rect.contains(position)).cloned() {
                    if let Some(form) = &mut self.event_create {
                        form.channel_id = Some(channel_id);
                    }
                    self.dirty = true;
                    return;
                }
                if !self.hit.events_panel.contains(position) {
                    self.close_events();
                }
                return;
            }
            if self.hit.event_create_btn.w > 0.0 && self.hit.event_create_btn.contains(position) {
                self.open_event_create();
                return;
            }
            if let Some((event_id, _)) = self.hit.event_edit.iter().find(|(_, rect)| rect.contains(position)).cloned() {
                self.open_event_edit(event_id);
                return;
            }
            if let Some((event_id, _)) = self.hit.event_delete.iter().find(|(_, rect)| rect.contains(position)).cloned() {
                self.delete_event(event_id);
                return;
            }
            if let Some((event_id, _)) = self.hit.event_subscribe.iter().find(|(_, rect)| rect.contains(position)).cloned() {
                self.toggle_event_interest(event_id);
                return;
            }
            if let Some((_, channel_id, _)) = self.hit.event_rows.iter().find(|(_, _, rect)| rect.contains(position)).cloned() {
                self.close_events();
                if let Some(channel_id) = channel_id {
                    self.select_channel(channel_id);
                }
                return;
            }
            if !self.hit.events_panel.contains(position) {
                self.close_events();
            }
            return;
        }
        if self.threads_open {
            if self.hit.threads_close.contains(position) {
                self.close_threads();
                return;
            }
            if self.hit.threads_toggle.w > 0.0 && self.hit.threads_toggle.contains(position) {
                self.toggle_threads_archived();
                return;
            }
            if self.hit.threads_more.w > 0.0 && self.hit.threads_more.contains(position) {
                self.load_more_archived_threads();
                return;
            }
            if let Some((thread, _)) =
                self.hit.threads_rows.iter().find(|(_, rect)| rect.contains(position)).cloned()
            {
                self.select_channel(thread);
                return;
            }
        }
        if self.pins_open {
            if self.hit.pins_close.contains(position) {
                self.close_pins();
                return;
            }
            if let Some((message, _)) =
                self.hit.pins_unpin.iter().find(|(_, rect)| rect.contains(position)).cloned()
            {
                if let Some(channel) = self.pinned_channel {
                    self.unpin_message(channel, message);
                }
                return;
            }
            if let Some((message, _)) =
                self.hit.pins_jump.iter().find(|(_, rect)| rect.contains(position)).cloned()
            {
                if let Some(channel) = self.pinned_channel {
                    self.pending_jump = Some((channel, message));
                }
                self.close_pins();
                return;
            }
        }
        self.drag_guild = None;
        self.dragging_guild = false;
        self.drag_dm = None;
        self.dragging_dm = false;
        self.drag_channel = None;
        self.dragging_channel = false;
        self.drag_category = None;
        self.dragging_category = false;
        self.drag_folder = None;
        self.dragging_folder = false;
        // Video playback is modal: pause/seek clicks are handled, any
        // other click stops it.
        if self.video.is_some() {
            if self.hit.video_pause.w > 0.0 && self.hit.video_pause.contains(position) {
                self.toggle_video_pause();
                return;
            }
            if self.hit.video_volume.w > 0.0 && self.hit.video_volume.contains(position) {
                self.video_drag = Some(crate::app::VideoDrag::Volume);
                self.video_drag_to(position);
                return;
            }
            if self.hit.video_seek.w > 0.0 && self.hit.video_seek.contains(position) {
                self.video_drag = Some(crate::app::VideoDrag::Seek);
                self.video_drag_to(position);
                return;
            }
            self.stop_video();
            return;
        }
        // The image viewer is modal: edge clicks browse siblings, a press
        // on a zoomed image starts a pan drag (a click without moving
        // closes it), any other click closes it.
        if self.viewer.is_some() {
            let width = self.screen_size.x;
            let siblings = self.viewer.as_ref().map(|v| v.siblings.len()).unwrap_or(0);
            let zoomed = self.viewer.as_ref().map(|v| v.zoom.is_some()).unwrap_or(false);
            if siblings > 1 && width > 0.0 && position.x < width * 0.15 {
                self.viewer_step(-1);
            } else if siblings > 1 && width > 0.0 && position.x > width * 0.85 {
                self.viewer_step(1);
            } else if zoomed {
                self.viewer_dragging = true;
                self.viewer_drag_moved = false;
                self.viewer_drag_last = Some(position);
                self.dirty = true;
                return;
            } else {
                self.viewer = None;
            }
            self.dirty = true;
            return;
        }
        if self.add_server.is_some() {
            if self.hit.add_server_close.contains(position) {
                self.close_add_server();
            } else if let Some((tab, _)) = self.hit.add_server_tabs.iter().find(|(_, rect)| rect.contains(position)) {
                let tab = *tab;
                if let Some(panel) = &mut self.add_server {
                    panel.tab = tab;
                }
                if tab == AddServerTab::Discover {
                    self.load_discovery();
                }
            } else if self.hit.add_server_resolve.contains(position) {
                self.resolve_invite();
            } else if self.hit.add_server_join.contains(position) {
                self.join_invite();
            } else if let Some((guild_id, _)) = self.hit.add_server_rows.iter().find(|(_, rect)| rect.contains(position)) {
                let guild_id = *guild_id;
                self.join_discoverable(guild_id);
            } else if !self.hit.add_server_panel.contains(position) {
                self.close_add_server();
            }
            return;
        }
        if self.hit.add_server_button.contains(position) {
            self.open_add_server();
            return;
        }
        if self.screen == Screen::Settings {
            if self.hit.settings_search_field.w > 0.0 && self.hit.settings_search_field.contains(position) {
                self.settings_search_focus = true;
                self.dirty = true;
                return;
            }
            self.settings_search_focus = false;
            if self.hit.settings_close.contains(position) {
                self.screen = Screen::Main;
                return;
            }
            if self.hit.settings_profile_link.w > 0.0 && self.hit.settings_profile_link.contains(position) {
                self.screen = Screen::Main;
                if let Some(me_id) = self.state.me.as_ref().map(|me| me.id) {
                    self.open_profile(me_id);
                }
                return;
            }
            if let Some((tab, _)) = self.hit.settings_tabs.iter().find(|(_, rect)| rect.contains(position)) {
                self.settings_tab = *tab;
                self.settings_scroll = 0.0;
                return;
            }
            if let Some((index, _)) = self.hit.settings_account_remove.iter().find(|(_, rect)| rect.contains(position)) {
                let index = *index;
                self.remove_account(index);
                return;
            }
            if self.hit.settings_volume.w > 0.0 && self.hit.settings_volume.contains(position) {
                self.settings_volume_drag = true;
                self.settings_volume_drag_to(position);
                return;
            }
            if self.hit.settings_sensitivity.w > 0.0 && self.hit.settings_sensitivity.contains(position) {
                self.settings_sensitivity_drag = true;
                self.settings_sensitivity_drag_to(position);
                return;
            }
            if let Some((index, _)) = self.hit.settings_rows.iter().find(|(_, rect)| rect.contains(position)) {
                if let Some(entry) = self.settings_entries.get(*index).cloned() {
                    self.activate_settings(entry);
                }
                return;
            }
            if !self.hit.settings_panel.contains(position) {
                self.screen = Screen::Main;
            }
            return;
        }
        if self.hit.composer_sticker.contains(position) {
            self.toggle_sticker_picker();
            return;
        }
        if self.sticker_picker.is_some() {
            if let Some((sticker, _)) = self.hit.sticker_cells.iter().find(|(_, rect)| rect.contains(position)).cloned() {
                if let Some(channel) = self.active_channel {
                    self.send_sticker(channel, sticker);
                }
            } else {
                self.sticker_picker = None;
            }
            self.dirty = true;
            return;
        }
        if let Some(picker) = self.emoji_picker.clone() {
            let hit_emoji = if self.hit.emoji_panel.contains(position) {
                self.hit.emoji_cells.iter().find(|(_, rect)| rect.contains(position)).map(|(e, _)| e.clone())
            } else {
                None
            };
            if let Some(emoji) = hit_emoji {
                let _ = picker;
                self.pick_emoji(emoji);
            } else if !self.hit.emoji_panel.contains(position) {
                self.emoji_picker = None;
            }
            self.dirty = true;
            return;
        }
        if self.gif_picker.is_some() {
            if let Some((saved, _)) = self.hit.gif_tabs.iter().find(|(_, rect)| rect.contains(position)) {
                let retry = !*saved
                    && self
                        .gif_picker
                        .as_ref()
                        .map(|p| p.results.is_empty() && !p.loading)
                        .unwrap_or(false);
                if let Some(picker) = &mut self.gif_picker {
                    picker.saved = *saved;
                    picker.scroll = 0.0;
                }
                // Clicking Trending with nothing loaded re-runs the fetch
                // (e.g. after a failed first load).
                if retry {
                    self.search_gifs();
                }
                self.dirty = true;
                return;
            }
            if let Some((gif, _)) = self.hit.gif_stars.iter().find(|(_, rect)| rect.contains(position)) {
                let gif = gif.clone();
                self.toggle_saved_gif(gif);
                return;
            }
            if let Some((url, _)) = self.hit.gif_cells.iter().find(|(_, rect)| rect.contains(position)) {
                let url = url.clone();
                self.send_gif(url);
            } else if !self.hit.gif_panel.contains(position) {
                self.gif_picker = None;
            }
            self.dirty = true;
            return;
        }
        if self.hit.composer_gif.contains(position) {
            self.open_gif_picker();
            return;
        }
        if self.hit.composer_file.contains(position) {
            self.pick_files();
            return;
        }
        if self.hit.composer_poll.w > 0.0 && self.hit.composer_poll.contains(position) {
            self.toggle_poll_compose();
            return;
        }
        if self.hit.composer_emoji.contains(position) {
            self.sticker_picker = None;
            self.emoji_picker = Some(crate::app::EmojiPicker { target: None, anchor: self.hit.composer, ..Default::default() });
            self.dirty = true;
            return;
        }
        if let Some((channel, message, rect)) = self.hit.react_buttons.iter().find(|(_, _, rect)| rect.contains(position)) {
            let (channel, message) = (*channel, *message);
            self.emoji_picker = Some(crate::app::EmojiPicker { target: Some((channel, message)), anchor: *rect, ..Default::default() });
            self.dirty = true;
            return;
        }
        if let Some((id, url, filename, _, channel_id, message_id)) =
            self.hit.image_buttons.iter().find(|(_, _, _, rect, _, _)| rect.contains(position)).cloned()
        {
            let siblings: Vec<(String, String)> = self
                .hit
                .image_buttons
                .iter()
                .filter(|(_, _, _, _, channel, message)| *channel == channel_id && *message == message_id)
                .map(|(_, url, filename, _, _, _)| (url.clone(), filename.clone()))
                .collect();
            let index = siblings.iter().position(|(sibling_url, _)| *sibling_url == url).unwrap_or(0);
            self.viewer = Some(crate::app::ViewerImage {
                id,
                url,
                filename,
                siblings,
                index,
                ..Default::default()
            });
            self.dirty = true;
            return;
        }

        if self.search_open {
            if let Some((index, _)) = self.hit.search_rows.iter().find(|(_, rect)| rect.contains(position)) {
                let index = *index;
                self.activate_search_result(index);
                return;
            }
            if !self.hit.search_panel.contains(position) {
                self.close_search();
            }
            return;
        }

        if self.screen == Screen::Login {
            if let Some((mode, _)) = self.hit.login_mode_tabs.iter().find(|(_, rect)| rect.contains(position)) {
                let mode = *mode;
                self.switch_login_mode(mode);
            } else if let Some((field, _)) = self.hit.login_fields.iter().find(|(_, rect)| rect.contains(position)) {
                self.login_focus = *field;
            } else if self.hit.login_submit.contains(position) {
                self.submit_login();
            } else if self.hit.login_retry.contains(position) {
                self.begin_qr_login();
            } else if self.hit.login_cancel.contains(position) {
                self.cancel_qr();
            } else if let Some((index, _)) = self.hit.login_accounts.iter().find(|(_, rect)| rect.contains(position)) {
                let index = *index;
                self.connect_account(index);
            }
            return;
        }

        if self.hit.settings_buttons.iter().any(|rect| rect.contains(position)) {
            self.themes = crate::theme::discover(&wcord_core::config::themes_dir());
            self.screen = Screen::Settings;
            self.settings_scroll = 0.0;
            self.refresh_devices();
            return;
        }
        if let Some((category, _)) =
            self.hit.category_rows.iter().find(|(_, rect)| rect.contains(position)).cloned()
        {
            // Toggle happens on release (finish_category_drag) so a drag
            // can reorder categories instead of collapsing them.
            self.drag_category = Some((category, position));
            return;
        }
        if let Some((fidx, _)) = self.hit.folder_buttons.iter().find(|(_, rect)| rect.contains(position)).cloned() {
            // Toggle happens on release (finish_folder_drag) so dragging
            // the folder itself can reposition it.
            self.drag_folder = Some((fidx, position));
            return;
        }
        if let Some((guild, _)) = self.hit.guild_buttons.iter().find(|(_, rect)| rect.contains(position)) {
            let guild = *guild;
            if let Some(guild_id) = guild {
                self.drag_guild = Some((guild_id, position));
            }
            self.select_guild(guild);
            return;
        }
        if let Some((dm_id, _)) = self.hit.dm_rows.iter().find(|(_, rect)| rect.contains(position)).cloned() {
            self.drag_dm = Some((dm_id, position));
            self.select_channel(dm_id);
            return;
        }
        if self.hit.dm_search.w > 0.0 && self.hit.dm_search.contains(position) {
            self.open_quick_switcher();
            return;
        }

        if let Some((channel, _)) = self.hit.channel_rows.iter().find(|(_, rect)| rect.contains(position)) {
            let channel = *channel;
            if self.active_guild.is_some()
                && !self.state.channel(channel).map(|c| c.is_thread()).unwrap_or(false)
            {
                self.drag_channel = Some((channel, position));
            }
            if self.state.channel(channel).map(|c| c.is_voice_like()).unwrap_or(false) {
                // Clicking a voice channel joins it and opens the voice
                // view, like Discord. Clicking the channel we are
                // already in just returns to that view.
                if self.voice_channel != Some(channel) {
                    self.join_voice(channel);
                }
                self.select_channel(channel);
            } else {
                self.select_channel(channel);
            }
            return;
        }
        if let Some((key, _)) = self.hit.stream_watch.iter().find(|(_, rect)| rect.contains(position)) {
            let key = key.clone();
            self.network.stream_watch(key.clone());
            self.watching_stream = Some(key);
            self.toast_text("joining stream...");
            self.dirty = true;
            return;
        }
        if self.screen_picker.is_some() {
            if self.hit.share_fps30.w > 0.0 && self.hit.share_fps30.contains(position) {
                self.config.share_fps = 30;
                self.save_config();
                self.dirty = true;
            } else if self.hit.share_fps60.w > 0.0 && self.hit.share_fps60.contains(position) {
                self.config.share_fps = 60;
                self.save_config();
                self.dirty = true;
            } else if self.hit.screen_picker_portal.contains(position) {
                self.start_portal_screen_share();
            } else if let Some((index, _)) = self.hit.screen_picker_rows.iter().find(|(_, rect)| rect.contains(position)) {
                let index = *index;
                let source = self.screen_picker.as_ref().and_then(|sources| sources.get(index)).cloned();
                self.start_screen_share(source);
            } else if self.hit.screen_picker_close.contains(position)
                || !self.hit.screen_picker_panel.contains(position)
            {
                self.screen_picker = None;
                self.dirty = true;
            }
            return;
        }
        if self.hit.voice_leave.contains(position) {
            self.leave_voice();
            return;
        }
        if self.hit.voice_join.w > 0.0 && self.hit.voice_join.contains(position) {
            if let Some(channel) = self.active_channel {
                self.join_voice(channel);
            }
            return;
        }
        if self.hit.voice_screen.contains(position)
            || (self.hit.stage_screen.w > 0.0 && self.hit.stage_screen.contains(position))
        {
            self.toggle_screen_share();
            return;
        }
        if self.hit.voice_mute.contains(position)
            || (self.hit.stage_mute.w > 0.0 && self.hit.stage_mute.contains(position))
        {
            self.toggle_mute();
            return;
        }
        if self.hit.stage_start.w > 0.0 && self.hit.stage_start.contains(position) {
            if let Some(channel) = self.active_channel {
                self.begin_stage(channel);
            }
            return;
        }
        if self.hit.stage_end.w > 0.0 && self.hit.stage_end.contains(position) {
            self.end_stage();
            return;
        }
        if self.hit.stage_edit_topic.w > 0.0 && self.hit.stage_edit_topic.contains(position) {
            if let Some(channel) = self.active_channel {
                self.begin_stage_edit(channel);
            }
            return;
        }
        if self.hit.stage_request_speak.w > 0.0 && self.hit.stage_request_speak.contains(position) {
            self.toggle_request_speak();
            return;
        }
        if self.hit.stage_camera.w > 0.0 && self.hit.stage_camera.contains(position) {
            self.toggle_camera();
            return;
        }
        if self.hit.stage_sound.w > 0.0 && self.hit.stage_sound.contains(position) {
            if self.soundboard_picker.is_some() {
                let was_open_anchor = self.soundboard_picker.as_ref().map(|p| p.anchor);
                if was_open_anchor == Some(self.hit.stage_sound) {
                    self.soundboard_picker = None;
                    self.dirty = true;
                    return;
                }
            }
            self.soundboard_picker = Some(crate::app::SoundboardPicker {
                anchor: self.hit.stage_sound,
                ..Default::default()
            });
            self.dirty = true;
            return;
        }
        if self.soundboard_picker.is_some() {
            if self.hit.soundboard_panel.contains(position) {
                if let Some((sound_id, _)) = self.hit.soundboard_rows.iter().find(|(_, rect)| rect.contains(position)).cloned() {
                    self.send_soundboard(sound_id);
                }
                return;
            }
            self.soundboard_picker = None;
            self.dirty = true;
            // fall through: the click also acts on what is under it
        }
        if self.hit.voice_deaf.contains(position) {
            self.toggle_deafen();
            return;
        }
        if self.hit.call_button.contains(position) {
            if let Some(channel) = self.active_channel {
                self.start_dm_call(channel);
            }
            return;
        }
        if self.hit.call_accept.contains(position) {
            self.accept_call();
            return;
        }
        if self.hit.call_decline.contains(position) {
            self.decline_call();
            return;
        }
        if self.hit.call_hangup.contains(position) {
            self.hang_up_call();
            return;
        }
        if self.hit.header_search.w > 0.0 && self.hit.header_search.contains(position) {
            self.open_search();
            return;
        }
        if self.hit.member_toggle.contains(position) {
            self.config.show_member_list = !self.config.show_member_list;
            self.save_config();
            return;
        }
        if let Some((channel, message, _)) = self.hit.thread_buttons.iter().find(|(_, _, rect)| rect.contains(position)) {
            let (channel, message) = (*channel, *message);
            self.create_thread(channel, message);
            return;
        }
        if let Some((channel, message, _)) = self.hit.edit_buttons.iter().find(|(_, _, rect)| rect.contains(position)) {
            let (channel, message) = (*channel, *message);
            self.start_edit(channel, message);
            return;
        }
        if let Some((channel, message, _)) = self.hit.delete_buttons.iter().find(|(_, _, rect)| rect.contains(position)) {
            let (channel, message) = (*channel, *message);
            self.delete_message(channel, message);
            return;
        }
        if self.hit.jump_bottom.contains(position) {
            if let Some(channel) = self.active_channel {
                self.scroll.insert(channel, 0.0);
            }
            return;
        }
        if let Some((url, _)) = self.hit.link_buttons.iter().find(|(_, rect)| rect.contains(position)).cloned() {
            self.open_url(&url);
            return;
        }
        // Overflow menu: clicks outside items/anchor dismiss it; item
        // clicks route through click_component (type 26 interactions,
        // link items open their URL).
        if self.open_menu.is_some() {
            let on_item = self.hit.menu_item_hits.iter().any(|h| h.rect.contains(position));
            let on_anchor = self
                .hit
                .component_buttons
                .iter()
                .any(|h| h.component_type == 25 && h.rect.contains(position));
            if !on_item && !on_anchor {
                self.open_menu = None;
            }
        }
        if let Some(hit) = self.hit.menu_item_hits.iter().find(|h| h.rect.contains(position)).cloned() {
            if hit.url.is_some() {
                self.open_menu = None;
            }
            self.click_component(&hit);
            return;
        }
        if let Some((value, _)) =
            self.hit.select_rows.iter().find(|(_, rect)| rect.contains(position)).cloned()
        {
            self.choose_select_option(&value);
            return;
        }
        if let Some(hit) =
            self.hit.component_buttons.iter().find(|hit| hit.rect.contains(position)).cloned()
        {
            self.click_component(&hit);
            return;
        }
        if let Some((channel_id, message_id, answer_id, _)) =
            self.hit.poll_answers.iter().find(|(_, _, _, rect)| rect.contains(position)).cloned()
        {
            self.vote_poll(channel_id, message_id, answer_id);
            return;
        }
        if let Some((target_channel, target_message, _)) =
            self.hit.reply_jumps.iter().find(|(_, _, rect)| rect.contains(position)).cloned()
        {
            if self.active_channel != Some(target_channel) {
                self.select_channel(target_channel);
            }
            self.pending_jump = Some((target_channel, target_message));
            self.dirty = true;
            return;
        }
        if self.hit.mark_read_bar.w > 0.0 && self.hit.mark_read_bar.contains(position) {
            if let Some(channel) = self.active_channel {
                self.unread_anchor.remove(&channel);
                self.scroll.insert(channel, 0.0);
                if let Some(last) = self.state.last_message_id(channel) {
                    self.mark_read(channel, last);
                }
            }
            return;
        }
        if let Some((channel, message, emoji, me, _)) = self
            .hit
            .reaction_buttons
            .iter()
            .find(|(_, _, _, _, rect)| rect.contains(position))
            .cloned()
        {
            let request = if me {
                RestRequest::RemoveReaction { channel_id: channel, message_id: message, emoji }
            } else {
                RestRequest::AddReaction { channel_id: channel, message_id: message, emoji }
            };
            self.request(Pending::Reaction, request);
            return;
        }
        if let Some((channel, message, _)) = self.hit.reply_buttons.iter().find(|(_, _, rect)| rect.contains(position)) {
            let (channel, message) = (*channel, *message);
            let author = self
                .state
                .messages(channel)
                .find(|m| m.id == message)
                .map(|m| m.author.display_name().to_string())
                .unwrap_or_else(|| "message".into());
            self.reply_to = Some(crate::app::ReplyTarget { channel_id: channel, message_id: message, author });
            self.reply_mention = true;
            self.composer_focused = true;
            return;
        }
        if self.poll_compose {
            if self.hit.poll_question_field.contains(position) {
                self.poll_focus = 1;
                self.composer_focused = false;
                return;
            }
            if let Some((index, _)) = self.hit.poll_answer_fields.iter().enumerate().find(|(_, rect)| rect.contains(position)) {
                self.poll_focus = index as u8 + 2;
                self.composer_focused = false;
                return;
            }
            if self.hit.poll_multi_toggle.w > 0.0 && self.hit.poll_multi_toggle.contains(position) {
                self.poll_multiselect = !self.poll_multiselect;
                self.dirty = true;
                return;
            }
        }
        if self.hit.profile_nick_field.w > 0.0 && self.hit.profile_nick_field.contains(position) {
            if let Some(view) = &mut self.profile {
                view.nick_focus = true;
                view.note_focus = false;
            }
            self.composer_focused = false;
            return;
        }
        if self.hit.profile_bio_field.w > 0.0 && self.hit.profile_bio_field.contains(position) {
            if let Some(view) = &mut self.profile {
                view.bio_focus = true;
                view.note_focus = false;
                view.nick_focus = false;
            }
            self.composer_focused = false;
            return;
        }
        if self.hit.profile_note_field.w > 0.0 && self.hit.profile_note_field.contains(position) {
            if let Some(view) = &mut self.profile {
                view.note_focus = true;
                view.nick_focus = false;
                view.bio_focus = false;
            }
            self.composer_focused = false;
            return;
        }
        if let Some((role_id, _)) = self.hit.profile_role_pills.iter().find(|(_, rect)| rect.contains(position)).cloned() {
            if let Some(view) = &self.profile {
                let user_id = view.user_id;
                self.toggle_member_role(user_id, role_id);
            }
            return;
        }
        if self.hit.profile_avatar_btn.w > 0.0 && self.hit.profile_avatar_btn.contains(position) {
            self.pick_own_avatar();
            return;
        }
        if self.hit.profile_close.contains(position) {
            self.profile = None;
            self.dirty = true;
            return;
        }
        if self.hit.profile_message.contains(position) {
            if let Some(view) = self.profile.clone() {
                self.open_dm(view.user_id);
                self.profile = None;
            }
            return;
        }
        if let Some((user, _)) = self.hit.member_rows.iter().find(|(_, rect)| rect.contains(position)) {
            let user = *user;
            self.open_profile(user);
            return;
        }
        if self.hit.friends_button.contains(position) {
            self.open_friends();
            return;
        }
        if self.hit.friend_accept_all.contains(position) {
            self.accept_all_friend_requests();
            return;
        }
        if self.hit.friend_add_button.contains(position) {
            self.send_friend_request();
            return;
        }
        if let Some((user, action, _)) = self.hit.friend_actions.iter().find(|(_, _, rect)| rect.contains(position)) {
            let (user, action) = (*user, *action);
            self.friend_action(user, action);
            return;
        }
        if let Some((user, _)) = self.hit.friend_rows.iter().find(|(_, rect)| rect.contains(position)) {
            let user = *user;
            self.open_dm(user);
            return;
        }
        if self.hit.audio_stop.contains(position) {
            self.stop_audio();
            return;
        }
        if let Some((url, name, kind, _)) = self.hit.attachment_buttons.iter().find(|(_, _, _, rect)| rect.contains(position)) {
            let (url, name, kind) = (url.clone(), name.clone(), *kind);
            match kind {
                MediaKind::Audio => self.toggle_audio(url, name),
                MediaKind::Video => self.play_video(url, name),
                MediaKind::Other => {}
            }
            return;
        }
        if let Some((index, _)) = self.hit.attachment_remove.iter().find(|(_, rect)| rect.contains(position)) {
            let index = *index;
            if index < self.attachments.len() {
                self.attachments.remove(index);
            }
            return;
        }
        if self.hit.forum_create_button.w > 0.0 && self.hit.forum_create_button.contains(position) {
            self.forum_create = !self.forum_create;
            if self.forum_create {
                self.forum_title_focus = true;
                self.composer_focused = false;
                self.forum_tags.clear();
            }
            self.dirty = true;
            return;
        }
        if let Some((tag_id, _)) = self.hit.forum_tag_chips.iter().find(|(_, rect)| rect.contains(position)).cloned() {
            self.toggle_forum_tag(tag_id);
            return;
        }
        if self.hit.forum_title_field.w > 0.0 && self.hit.forum_title_field.contains(position) {
            self.forum_title_focus = true;
            self.composer_focused = false;
            return;
        }
        if let Some((post_id, _)) = self.hit.forum_post_rows.iter().find(|(_, rect)| rect.contains(position)).cloned() {
            self.forum_create = false;
            self.forum_title_focus = false;
            self.forum_tags.clear();
            self.select_channel(post_id);
            return;
        }
        if self.hit.reply_mention_toggle.w > 0.0 && self.hit.reply_mention_toggle.contains(position) {
            self.reply_mention = !self.reply_mention;
            self.dirty = true;
            return;
        }
        if self.hit.composer.contains(position) {
            self.composer_focused = true;
            self.forum_title_focus = false;
            return;
        }
        if self.hit.messages_area.contains(position) {
            self.composer_focused = false;
        }
    }

    fn activate_settings(&mut self, entry: SettingsEntry) {
        match entry {
            SettingsEntry::Theme { key } => self.select_theme(&key),
            SettingsEntry::TogglePlugin { id } => self.toggle_plugin(&id),
            SettingsEntry::ReloadPlugins => self.reload_plugins(),
            SettingsEntry::SetStatus { status } => {
                self.config.status = status.clone();
                self.network.set_presence(&status);
                self.save_config();
            }
            SettingsEntry::SwitchAccount { index } => {
                self.connect_account(index);
            }
            SettingsEntry::AddAccount => {
                self.add_account();
            }
            SettingsEntry::ToggleNotifications => {
                self.config.notifications = !self.config.notifications;
                self.save_config();
            }
            SettingsEntry::ToggleSounds => {
                self.config.sounds_enabled = !self.config.sounds_enabled;
                self.save_config();
                if !self.config.sounds_enabled {
                    self.ringtone_active = false;
                    if let Some(stop) = self.ringtone_stop.take() {
                        stop.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                self.dirty = true;
            }
            SettingsEntry::SoundChoose { event } => self.pick_sound_file(&event),
            SettingsEntry::SoundReset { event } => self.reset_sound(&event),
            SettingsEntry::SoundTest { event } => self.play_sound(&event),
            SettingsEntry::CycleUiScale => {
                self.config.ui_scale = match self.config.ui_scale {
                    scale if scale < 0.95 => 1.0,
                    scale if scale < 1.08 => 1.15,
                    scale if scale < 1.23 => 1.3,
                    scale if scale < 1.4 => 1.5,
                    _ => 0.85,
                };
                self.save_config();
            }
            SettingsEntry::CycleOutput => {
                self.config.audio_output =
                    wcord_core::devices::next_device(&self.audio_outputs, self.config.audio_output.as_deref());
                self.save_config();
            }
            SettingsEntry::CycleInput => {
                self.config.audio_input =
                    wcord_core::devices::next_device(&self.audio_inputs, self.config.audio_input.as_deref());
                self.save_config();
            }
            SettingsEntry::CycleCamera => {
                self.config.camera =
                    wcord_core::devices::next_device(&self.cameras, self.config.camera.as_deref());
                self.save_config();
            }
            SettingsEntry::CycleCameraResolution => {
                self.config.camera_height = match self.config.camera_height {
                    480 => 720,
                    720 => 1080,
                    _ => 480,
                };
                self.save_config();
                self.dirty = true;
            }
            SettingsEntry::CycleVoiceMode => {
                self.config.voice_mode = match self.config.voice_mode.as_str() {
                    "ptt" => "activity".to_string(),
                    "activity" => "open".to_string(),
                    _ => "ptt".to_string(),
                };
                self.apply_voice_mode();
                self.save_config();
                self.dirty = true;
            }
            SettingsEntry::ToggleNoiseSuppression => {
                self.config.noise_suppression = !self.config.noise_suppression;
                self.network.voice_set_noise_suppression(self.config.noise_suppression);
                self.save_config();
                self.dirty = true;
            }
            SettingsEntry::ToggleAgc => {
                self.config.agc = !self.config.agc;
                self.network.voice_set_agc(self.config.agc);
                self.save_config();
                self.dirty = true;
            }
            SettingsEntry::CyclePttKey => {
                let ids: Vec<&str> = crate::app::PTT_KEYS.iter().map(|(id, _)| *id).collect();
                let current = ids.iter().position(|id| *id == self.config.ptt_key).unwrap_or(0);
                self.config.ptt_key = ids[(current + 1) % ids.len()].to_string();
                self.save_config();
                self.dirty = true;
            }
            SettingsEntry::RefreshDevices => self.refresh_devices(),
            SettingsEntry::Logout => {
                self.logout();
            }
            SettingsEntry::ToggleEmailReveal => {
                if !self.config.streamer_mode {
                    self.email_revealed = !self.email_revealed;
                }
            }
            SettingsEntry::ToggleStreamerMode => {
                self.config.streamer_mode = !self.config.streamer_mode;
                if self.config.streamer_mode {
                    self.email_revealed = false;
                }
                self.save_config();
                self.dirty = true;
            }
            // Discord requires the current password for these changes, and a
            // QR/password login does not retain it — say so instead of faking it.
            SettingsEntry::EditUsername | SettingsEntry::EditEmail | SettingsEntry::EditPassword => {
                self.toast_text("This change needs your current password — manage it at discord.com/account");
            }
            SettingsEntry::EditPhone => {
                self.toast_text("Phone numbers are managed at discord.com/account");
            }
            SettingsEntry::EditMfa => {
                self.toast_text("Multi-factor setup needs your password — enable it at discord.com/account");
            }
            SettingsEntry::CheckForUpdates => self.check_for_updates(true),
            SettingsEntry::InstallUpdate => self.install_available_update(),
            SettingsEntry::ToggleUpdateChecks => {
                self.config.update_checks = !self.config.update_checks;
                self.save_config();
                if self.config.update_checks {
                    self.check_for_updates(true);
                }
            }
        }
    }

    /// Open a menu for the message, user, channel or server under the pointer.
    fn on_right_click(&mut self, position: Vec2) {
        self.context_menu = None;
        if self.screen != Screen::Main {
            return;
        }
        if self.emoji_picker.is_some()
            || self.gif_picker.is_some()
            || self.screen_picker.is_some()
            || self.viewer.is_some()
            || self.video.is_some()
            || self.server_settings.is_some()
        {
            return;
        }
        let mut entries: Vec<crate::app::ContextEntry> = Vec::new();
        if let Some((channel, message, _)) =
            self.hit.message_rows.iter().find(|(_, _, rect)| rect.contains(position)).cloned()
        {
            let Some(found) = self.state.messages(channel).find(|m| m.id == message) else { return };
            let content = found.content.clone();
            let author = found.author.id;
            let mine = self.state.me.as_ref().map(|me| me.id == author).unwrap_or(false);
            use crate::app::{ContextAction, ContextEntry, ContextIcon};
            entries.push(ContextEntry::new(
                "Reply",
                ContextIcon::Reply,
                ContextAction::Reply { channel, message },
            ));
            entries.push(ContextEntry::new(
                "Forward",
                ContextIcon::Join,
                ContextAction::ForwardMessage { channel, message },
            ));
            entries.push(ContextEntry::new(
                "Add reaction",
                ContextIcon::Emoji,
                ContextAction::AddReaction { channel, message },
            ));
            if mine {
                entries.push(ContextEntry::new(
                    "Edit message",
                    ContextIcon::Edit,
                    ContextAction::Edit { channel, message },
                ));
                entries.push(
                    ContextEntry::new(
                        "Delete message",
                        ContextIcon::Delete,
                        ContextAction::Delete { channel, message },
                    )
                    .danger(),
                );
            }
            let pinned = self.pinned_channel == Some(channel)
                && self.pinned.iter().any(|pinned| pinned.id == message);
            if pinned {
                entries.push(ContextEntry::new(
                    "Unpin message",
                    ContextIcon::Pin,
                    ContextAction::Unpin { channel, message },
                ));
            } else {
                entries.push(ContextEntry::new(
                    "Pin message",
                    ContextIcon::Pin,
                    ContextAction::Pin { channel, message },
                ));
            }
            if !content.is_empty() {
                entries.push(ContextEntry::new(
                    "Copy text",
                    ContextIcon::Copy,
                    ContextAction::CopyText(content),
                ));
            }
            entries.push(ContextEntry::new(
                "View profile",
                ContextIcon::Profile,
                ContextAction::ViewProfile(author),
            ));
            let guild_part = self
                .state
                .channel(channel)
                .and_then(|c| c.guild_id)
                .map(|guild_id| guild_id.to_string())
                .unwrap_or_else(|| "@me".to_string());
            entries.push(ContextEntry::new(
                "Copy message link",
                ContextIcon::Copy,
                ContextAction::CopyText(format!("https://discord.com/channels/{guild_part}/{channel}/{message}")),
            ));
        } else if let Some((user, _)) =
            self.hit.member_rows.iter().find(|(_, rect)| rect.contains(position)).cloned()
        {
            use crate::app::{ContextAction, ContextEntry, ContextIcon};
            entries.push(ContextEntry::new("View profile", ContextIcon::Profile, ContextAction::ViewProfile(user)));
            entries.push(ContextEntry::new("Message", ContextIcon::Message, ContextAction::OpenDm(user)));
            entries.push(ContextEntry::new("Mention", ContextIcon::Mention, ContextAction::Mention(user)));
            if Some(user) != self.state.me.as_ref().map(|me| me.id) {
                entries.push(ContextEntry::new("User volume", ContextIcon::Volume, ContextAction::UserVolume(user)));
                let in_voice = self
                    .active_guild
                    .and_then(|guild_id| self.state.guilds.get(&guild_id))
                    .map(|guild| guild.voice_states.iter().any(|v| v.user_id == user))
                    .unwrap_or(false);
                if in_voice && self.active_guild.map(|g| self.can_move_members(g)).unwrap_or(false) {
                    entries.push(ContextEntry::new("Move to channel", ContextIcon::Join, ContextAction::MoveMemberTo(user)));
                }
                if in_voice && self.active_guild.map(|g| self.can_moderate_stage(g)).unwrap_or(false) {
                    let guild_id = self.active_guild.unwrap();
                    let vstate = self.voice_state_of(guild_id, user).cloned();
                    let in_stage = vstate
                        .as_ref()
                        .and_then(|v| v.channel_id)
                        .and_then(|c| self.state.channel(c))
                        .map(|c| c.kind == wcord_core::discord::model::CHANNEL_STAGE)
                        .unwrap_or(false);
                    if in_stage {
                        if let Some(v) = &vstate {
                            if v.suppress {
                                entries.push(ContextEntry::new("Invite to speak", ContextIcon::Mention, ContextAction::InviteSpeaker(user)));
                            } else {
                                let label = if v.mute { "Unmute speaker" } else { "Mute speaker" };
                                entries.push(ContextEntry::new(label, ContextIcon::Volume, ContextAction::MuteSpeaker(user)));
                            }
                        }
                    }
                }
                if in_voice {
                    if let Some(guild_id) = self.active_guild {
                        let vstate = self.voice_state_of(guild_id, user).cloned();
                        // MUTE_MEMBERS = 1<<22, DEAFEN_MEMBERS = 1<<23.
                        if self.guild_perm_check(guild_id, (1 << 3) | (1 << 22)) {
                            let label = if vstate.as_ref().map(|v| v.mute).unwrap_or(false) { "Server unmute" } else { "Server mute" };
                            entries.push(ContextEntry::new(label, ContextIcon::Volume, ContextAction::ServerMute(user)));
                        }
                        if self.guild_perm_check(guild_id, (1 << 3) | (1 << 23)) {
                            let label = if vstate.as_ref().map(|v| v.deaf).unwrap_or(false) { "Server undeafen" } else { "Server deafen" };
                            entries.push(ContextEntry::new(label, ContextIcon::Volume, ContextAction::ServerDeafen(user)));
                        }
                    }
                }
            }
            if let Some(guild_id) = self.active_guild {
                let (can_kick, can_ban, can_timeout) = self.moderation_power(guild_id, user);
                let target_name = self.state.user_name(user);
                if can_kick {
                    entries.push(ContextEntry::new(
                        format!("Kick {target_name}"),
                        ContextIcon::Close,
                        ContextAction::KickMember(user),
                    ));
                }
                if can_ban {
                    entries.push(
                        ContextEntry::new(format!("Ban {target_name}"), ContextIcon::Delete, ContextAction::BanMember(user))
                            .danger(),
                    );
                }
                if can_timeout {
                    entries.push(ContextEntry::new(
                        format!("Timeout {target_name}"),
                        ContextIcon::Volume,
                        ContextAction::TimeoutMember(user),
                    ));
                }
            }
            entries.push(ContextEntry::new(
                "Copy user ID",
                ContextIcon::Copy,
                ContextAction::CopyText(user.to_string()),
            ));
        } else if let Some((channel, _)) =
            self.hit.channel_rows.iter().find(|(_, rect)| rect.contains(position)).cloned()
        {
            use crate::app::{ContextAction, ContextEntry, ContextIcon};
            let channel_obj = self.state.channel(channel).cloned();
            let is_dm = channel_obj.as_ref().map(|c| c.is_dm()).unwrap_or(false);
            if self.state.unread(channel) > 0 {
                entries.push(ContextEntry::new(
                    "Mark as read",
                    ContextIcon::MarkRead,
                    ContextAction::MarkChannelRead(channel),
                ));
            }
            entries.push(ContextEntry::new(
                if self.config.muted_channels.contains(&channel) {
                    "Unmute channel"
                } else {
                    "Mute channel"
                },
                ContextIcon::Volume,
                ContextAction::ToggleMuteChannel(channel),
            ));
            if is_dm {
                if let Some(recipient) = channel_obj.as_ref().and_then(|c| c.recipients.first()) {
                    entries.push(ContextEntry::new(
                        "View profile",
                        ContextIcon::Profile,
                        ContextAction::ViewProfile(recipient.id),
                    ));
                }
                entries.push(ContextEntry::new(
                    "Close DM",
                    ContextIcon::Close,
                    ContextAction::CloseDm(channel),
                ));
                if channel_obj.as_ref().map(|c| c.kind == wcord_core::discord::model::CHANNEL_GROUP_DM).unwrap_or(false) {
                    entries.push(ContextEntry::new(
                        "Rename group",
                        ContextIcon::Edit,
                        ContextAction::RenameGroupDm(channel),
                    ));
                    entries.push(ContextEntry::new(
                        "Add people",
                        ContextIcon::Profile,
                        ContextAction::OpenGroupAdd(channel),
                    ));
                }
                if self.voice_channel == Some(channel) {
                    if let Some(recipient) = channel_obj.as_ref().and_then(|c| c.recipients.first()) {
                        if Some(recipient.id) != self.state.me.as_ref().map(|me| me.id) {
                            entries.push(ContextEntry::new(
                                "User volume",
                                ContextIcon::Volume,
                                ContextAction::UserVolume(recipient.id),
                            ));
                        }
                    }
                }
            } else {
                entries.push(ContextEntry::new("Open", ContextIcon::Join, ContextAction::JoinChannel(channel)));
                if channel_obj.as_ref().map(|c| c.is_text_like()).unwrap_or(false) {
                    entries.push(ContextEntry::new(
                        "Pinned messages",
                        ContextIcon::Pin,
                        ContextAction::ViewPins { channel },
                    ));
                }
            }
            entries.push(ContextEntry::new(
                "Copy channel ID",
                ContextIcon::Copy,
                ContextAction::CopyText(channel.to_string()),
            ));
        } else if let Some((fidx, _)) =
            self.hit.folder_buttons.iter().find(|(_, rect)| rect.contains(position)).cloned()
        {
            use crate::app::{ContextAction, ContextEntry, ContextIcon};
            entries.push(ContextEntry::new(
                if self.folder_is_open(fidx) { "Close folder" } else { "Open folder" },
                ContextIcon::Join,
                ContextAction::ToggleServerFolder(fidx),
            ));
            entries.push(ContextEntry::new(
                "Rename folder",
                ContextIcon::Edit,
                ContextAction::RenameServerFolder(fidx),
            ));
            entries.push(
                ContextEntry::new(
                    "Dissolve folder",
                    ContextIcon::Close,
                    ContextAction::DissolveServerFolder(fidx),
                )
                .danger(),
            );
        } else if let Some((None, _)) =
            self.hit.guild_buttons.iter().find(|(id, rect)| id.is_none() && rect.contains(position)).cloned()
        {
            use crate::app::{ContextAction, ContextEntry, ContextIcon};
            entries.push(ContextEntry::new(
                "Mark all DMs as read",
                ContextIcon::MarkRead,
                ContextAction::MarkAllDmsRead,
            ));
        } else if let Some((Some(guild), _)) =
            self.hit.guild_buttons.iter().find(|(_, rect)| rect.contains(position)).cloned()
        {
            use crate::app::{ContextAction, ContextEntry, ContextIcon};
            entries.push(ContextEntry::new(
                "Server settings",
                ContextIcon::Settings,
                ContextAction::ServerSettings(guild),
            ));
            entries.push(ContextEntry::new(
                "Invite people",
                ContextIcon::Join,
                ContextAction::InvitePeople(guild),
            ));
            entries.push(ContextEntry::new(
                "Copy server ID",
                ContextIcon::Copy,
                ContextAction::CopyText(guild.to_string()),
            ));
            entries.push(ContextEntry::new(
                "Mark server as read",
                ContextIcon::MarkRead,
                ContextAction::MarkGuildRead(guild),
            ));
            entries.push(ContextEntry::new(
                if self.is_guild_muted(guild) { "Unmute server" } else { "Mute server" },
                ContextIcon::Volume,
                ContextAction::ToggleMuteGuild(guild),
            ));
            // Folder membership from the menu (dragging is the other way).
            if self.folder_index_of(guild).is_some() {
                entries.push(
                    ContextEntry::new(
                        "Remove from folder",
                        ContextIcon::Close,
                        ContextAction::RemoveGuildFromFolder(guild),
                    )
                    .danger(),
                );
            } else {
                for (fidx, folder) in self.config.server_folders.iter().enumerate() {
                    let label = if !folder.name.is_empty() {
                        folder.name.clone()
                    } else {
                        folder
                            .guild_ids
                            .first()
                            .and_then(|id| self.state.guilds.get(id))
                            .map(|g| g.name.clone())
                            .unwrap_or_else(|| "folder".into())
                    };
                    entries.push(ContextEntry::new(
                        format!("Add to folder: {label}"),
                        ContextIcon::Join,
                        ContextAction::AddGuildToFolder { guild, folder: fidx },
                    ));
                }
            }
            let is_owner = self
                .state
                .guilds
                .get(&guild)
                .and_then(|g| g.owner_id)
                .map(|owner_id| self.state.me.as_ref().map(|me| me.id) == Some(owner_id))
                .unwrap_or(false);
            entries.push(
                ContextEntry::new(
                    if is_owner { "Delete server" } else { "Leave server" },
                    ContextIcon::Delete,
                    ContextAction::LeaveGuild(guild),
                )
                .danger(),
            );
        }
        if !entries.is_empty() {
            let labels: Vec<&str> = entries.iter().map(|entry| entry.label.as_str()).collect();
            log::debug!("context menu: {labels:?}");
            self.context_menu = Some(crate::app::ContextMenu { x: position.x, y: position.y, entries });
            self.dirty = true;
        }
    }

    /// Run the action picked from a context menu.
    fn run_context_action(&mut self, action: crate::app::ContextAction) {
        use crate::app::{ContextAction, EmojiPicker, ReplyTarget};
        match action {
            ContextAction::Reply { channel, message } => {
                let author = self
                    .state
                    .messages(channel)
                    .find(|m| m.id == message)
                    .map(|m| m.author.display_name().to_string())
                    .unwrap_or_else(|| "message".into());
                self.reply_to = Some(ReplyTarget { channel_id: channel, message_id: message, author });
                self.reply_mention = true;
                self.composer_focused = true;
            }
            ContextAction::Edit { channel, message } => self.start_edit(channel, message),
            ContextAction::Delete { channel, message } => self.delete_message(channel, message),
            ContextAction::AddReaction { channel, message } => {
                let anchor = self
                    .context_menu
                    .as_ref()
                    .map(|menu| crate::app::Rect::new(menu.x, menu.y, 1.0, 1.0))
                    .unwrap_or_default();
                self.emoji_picker = Some(EmojiPicker { target: Some((channel, message)), anchor, ..Default::default() });
            }
            ContextAction::CopyText(text) => self.copy_text(&text),
            ContextAction::ViewProfile(user) => self.open_profile(user),
            ContextAction::OpenDm(user) => self.open_dm(user),
            ContextAction::Mention(user) => {
                self.composer.insert(&format!("<@{user}> "));
                self.composer_focused = true;
            }
            ContextAction::JoinChannel(channel) => self.select_channel(channel),
            ContextAction::Pin { channel, message } => self.pin_message(channel, message),
            ContextAction::Unpin { channel, message } => self.unpin_message(channel, message),
            ContextAction::ToggleServerFolder(index) => self.toggle_server_folder(index),
            ContextAction::RenameServerFolder(index) => self.begin_rename_folder(index),
            ContextAction::AddGuildToFolder { guild, folder } => {
                self.move_guild_to_folder(guild, folder);
                self.save_config();
            }
            ContextAction::RemoveGuildFromFolder(guild) => {
                if let Some(old) = self.folder_index_of(guild) {
                    self.config.server_folders[old]
                        .guild_ids
                        .retain(|id| *id != guild);
                }
                self.prune_server_folders();
                self.save_config();
            }
            ContextAction::DissolveServerFolder(index) => self.dissolve_server_folder(index),
            ContextAction::UserVolume(_) | ContextAction::CancelAction => {}
            ContextAction::InvitePeople(guild) => self.invite_people(guild),
            ContextAction::LeaveGuild(guild) | ContextAction::ConfirmLeaveGuild(guild) => self.leave_guild(guild),
            ContextAction::KickMember(user) | ContextAction::ConfirmKick(user) => self.kick_member(user),
            ContextAction::BanMember(user) | ContextAction::ConfirmBan(user) => self.ban_member(user),
            ContextAction::TimeoutFor { user, seconds } => self.timeout_member(user, seconds),
            ContextAction::TimeoutMember(_) => {}
            ContextAction::MarkChannelRead(channel) => self.mark_channel_read(channel),
            ContextAction::MarkGuildRead(guild) => self.mark_guild_read(guild),
            ContextAction::ToggleMuteChannel(channel) => self.toggle_mute_channel(channel),
            ContextAction::ToggleMuteGuild(guild) => self.toggle_mute_guild(guild),
            ContextAction::MarkAllDmsRead => self.mark_all_dms_read(),
            ContextAction::CloseDm(channel) => self.close_dm(channel),
            ContextAction::RenameGroupDm(channel) => self.begin_rename_dm(channel),
            ContextAction::OpenGroupAdd(channel) => self.open_group_add(channel),
            ContextAction::MoveMemberTo(user) => self.open_move_picker(user),
            ContextAction::InviteSpeaker(user) => self.invite_speaker(user),
            ContextAction::MuteSpeaker(user) => self.mute_speaker(user),
            ContextAction::ServerMute(user) => {
                let guild_id = self.active_guild.unwrap_or(0);
                let muted = self.voice_state_of(guild_id, user).map(|v| v.mute).unwrap_or(false);
                self.set_server_voice(user, Some(!muted), None);
            }
            ContextAction::ServerDeafen(user) => {
                let guild_id = self.active_guild.unwrap_or(0);
                let deaf = self.voice_state_of(guild_id, user).map(|v| v.deaf).unwrap_or(false);
                self.set_server_voice(user, None, Some(!deaf));
            }
            ContextAction::ForwardMessage { channel, message } => self.begin_forward(channel, message),
            ContextAction::ServerSettings(guild) => self.open_server_settings(guild),
            ContextAction::ViewPins { channel } => {
                if self.active_channel != Some(channel) {
                    self.select_channel(channel);
                }
                self.open_pins();
            }
        }
        self.dirty = true;
    }

    /// Keyboard for the server settings overlay: text fields, Enter, Esc.
    fn server_settings_key(&mut self, key: &Key) {
        let named = match key {
            Key::Named(named) => Some(*named),
            _ => None,
        };
        if named == Some(NamedKey::Escape) {
            let (focused, editing) = self
                .server_settings
                .as_ref()
                .map(|settings| {
                    (
                        settings.name_focused
                            || settings.channel_focused
                            || settings.member_query_focused
                            || settings.webhook_name_focused
                            || settings.edit_focus != 0
                            || settings.role_focus != 0,
                        settings.editing_channel.is_some()
                            || settings.editing_role.is_some()
                            || settings.creating_role
                            || settings.sticker_form.is_some()
                            || settings.automod_form.is_some(),
                    )
                })
                .unwrap_or((false, false));
            if editing {
                if let Some(settings) = &mut self.server_settings {
                    settings.editing_channel = None;
                    settings.edit_focus = 0;
                    settings.editing_role = None;
                    settings.creating_role = false;
                    settings.role_focus = 0;
                    settings.sticker_form = None;
                    settings.automod_form = None;
                }
            } else if focused {
                if let Some(settings) = &mut self.server_settings {
                    settings.name_focused = false;
                    settings.channel_focused = false;
                    settings.member_query_focused = false;
                    settings.webhook_name_focused = false;
                    settings.edit_focus = 0;
                    settings.role_focus = 0;
                }
            } else {
                self.close_server_settings();
            }
            self.dirty = true;
            return;
        }
        if named == Some(NamedKey::Enter) {
            let (name_focused, channel_focused, edit_focus, role_focus, member_focused) = self
                .server_settings
                .as_ref()
                .map(|settings| {
                    (
                        settings.name_focused,
                        settings.channel_focused,
                        settings.edit_focus,
                        settings.role_focus,
                        settings.member_query_focused,
                    )
                })
                .unwrap_or((false, false, 0, 0, false));
            if self.server_settings.as_ref().map(|s| s.automod_form.is_some()).unwrap_or(false) {
                self.save_automod_create();
            } else if self.server_settings.as_ref().map(|s| s.sticker_form.is_some()).unwrap_or(false) {
                self.save_sticker_create();
            } else if self.server_settings.as_ref().map(|s| s.webhook_name_focused).unwrap_or(false) {
                self.submit_webhook_create();
            } else if member_focused {
                if let Some(settings) = &mut self.server_settings {
                    settings.member_query_focused = false;
                }
            } else if role_focus != 0 {
                self.save_role();
            } else if edit_focus != 0 {
                self.save_channel_edit();
            } else if name_focused {
                self.save_server_name();
            } else if channel_focused {
                self.create_server_channel(wcord_core::discord::model::CHANNEL_TEXT);
            }
            self.dirty = true;
            return;
        }
        if let Some(settings) = &mut self.server_settings {
            let input = if let Some(form) = settings.automod_form.as_mut() {
                Some(match form.focus {
                    1 if form.preset == 1 => &mut form.limit,
                    1 => &mut form.keywords,
                    _ => &mut form.name,
                })
            } else if let Some(form) = settings.sticker_form.as_mut() {
                Some(match form.focus {
                    1 => &mut form.description,
                    2 => &mut form.tags,
                    _ => &mut form.name,
                })
            } else if settings.role_focus == 1 {
                Some(&mut settings.role_name)
            } else if settings.role_focus == 2 {
                Some(&mut settings.role_color)
            } else if settings.edit_focus == 1 {
                Some(&mut settings.edit_name)
            } else if settings.edit_focus == 2 {
                Some(&mut settings.edit_topic)
            } else if settings.edit_focus == 3 {
                Some(&mut settings.edit_rate)
            } else if settings.edit_focus == 4 {
                Some(&mut settings.edit_user_limit)
            } else if settings.name_focused {
                Some(&mut settings.name)
            } else if settings.channel_focused {
                Some(&mut settings.channel_name)
            } else if settings.webhook_name_focused {
                Some(&mut settings.webhook_name)
            } else if settings.member_query_focused {
                Some(&mut settings.member_query)
            } else {
                None
            };
            if let Some(input) = input {
                match key {
                    Key::Character(text) => input.insert(text),
                    Key::Named(NamedKey::Space) => input.insert(" "),
                    Key::Named(NamedKey::Backspace) => input.backspace(),
                    Key::Named(NamedKey::Delete) => input.delete(),
                    Key::Named(NamedKey::ArrowLeft) => input.left(),
                    Key::Named(NamedKey::ArrowRight) => input.right(),
                    Key::Named(NamedKey::Home) => input.home(),
                    Key::Named(NamedKey::End) => input.end(),
                    _ => {}
                }
            }
        }
        self.dirty = true;
    }

    /// Run a control of the server settings overlay.
    fn run_server_settings_action(&mut self, action: crate::app::ServerSettingsAction) {
        use crate::app::{ServerSettingsAction as Action, ServerSettingsTab};
        match action {
            Action::Tab(tab) => {
                if let Some(settings) = &mut self.server_settings {
                    settings.tab = tab;
                    settings.name_focused = false;
                    settings.channel_focused = false;
                    settings.member_query_focused = false;
                    settings.webhook_name_focused = false;
                }
                if tab == ServerSettingsTab::Invites {
                    self.fetch_server_invites();
                }
                if tab == ServerSettingsTab::Bans {
                    self.fetch_server_bans();
                }
                if tab == ServerSettingsTab::AuditLog {
                    self.fetch_audit_log();
                }
                if tab == ServerSettingsTab::Webhooks {
                    self.fetch_server_webhooks();
                }
                if tab == ServerSettingsTab::AutoMod {
                    self.fetch_automod_rules();
                }
            }
            Action::FocusName => {
                if let Some(settings) = &mut self.server_settings {
                    settings.name_focused = true;
                    settings.channel_focused = false;
                    settings.member_query_focused = false;
                    settings.webhook_name_focused = false;
                }
            }
            Action::FocusChannel => {
                if let Some(settings) = &mut self.server_settings {
                    settings.channel_focused = true;
                    settings.name_focused = false;
                    settings.member_query_focused = false;
                    settings.webhook_name_focused = false;
                }
            }
            Action::SaveName => self.save_server_name(),
            Action::CycleVerification => self.cycle_guild_setting(0),
            Action::CycleContentFilter => self.cycle_guild_setting(1),
            Action::CycleNotifications => self.cycle_guild_setting(2),
            Action::ChangeGuildIcon => self.change_guild_icon(),
            Action::ChangeGuildBanner => self.change_guild_banner(),
            Action::CreateText => self.create_server_channel(wcord_core::discord::model::CHANNEL_TEXT),
            Action::CreateVoice => self.create_server_channel(wcord_core::discord::model::CHANNEL_VOICE),
            Action::DeleteChannel(channel_id) => self.delete_server_channel(channel_id),
            Action::EditChannel(channel_id) => self.begin_edit_channel(channel_id),
            Action::FocusEditName => {
                if let Some(settings) = &mut self.server_settings {
                    settings.edit_focus = 1;
                }
            }
            Action::FocusEditTopic => {
                if let Some(settings) = &mut self.server_settings {
                    settings.edit_focus = 2;
                }
            }
            Action::FocusEditRate => {
                if let Some(settings) = &mut self.server_settings {
                    settings.edit_focus = 3;
                }
            }
            Action::FocusEditUserLimit => {
                if let Some(settings) = &mut self.server_settings {
                    settings.edit_focus = 4;
                }
            }
            Action::ToggleEditNsfw => {
                if let Some(settings) = &mut self.server_settings {
                    settings.edit_nsfw = !settings.edit_nsfw;
                }
                self.dirty = true;
            }
            Action::SaveChannelEdit => self.save_channel_edit(),
            Action::CancelChannelEdit => {
                if let Some(settings) = &mut self.server_settings {
                    settings.editing_channel = None;
                    settings.edit_focus = 0;
                }
            }
            Action::ToggleOverwrites => {
                if let Some(settings) = &mut self.server_settings {
                    settings.edit_overwrites_open = !settings.edit_overwrites_open;
                }
            }
            Action::SelectOverwriteRole(role_id) => {
                if let Some(settings) = &mut self.server_settings {
                    settings.edit_overwrite_role = Some(role_id);
                }
            }
            Action::ToggleOverwriteAllow(bit) => self.toggle_overwrite_bit(bit, true),
            Action::ToggleOverwriteDeny(bit) => self.toggle_overwrite_bit(bit, false),
            Action::CreateRole => self.begin_create_role(),
            Action::EditRole(role_id) => self.begin_edit_role(role_id),
            Action::FocusRoleName => {
                if let Some(settings) = &mut self.server_settings {
                    settings.role_focus = 1;
                }
            }
            Action::FocusRoleColor => {
                if let Some(settings) = &mut self.server_settings {
                    settings.role_focus = 2;
                }
            }
            Action::ToggleRolePerm(bit) => {
                if let Some(settings) = &mut self.server_settings {
                    settings.role_perms ^= bit;
                }
            }
            Action::ToggleRoleHoist => {
                if let Some(settings) = &mut self.server_settings {
                    settings.role_hoist = !settings.role_hoist;
                }
            }
            Action::UploadRoleIcon => self.pick_role_icon(),
            Action::RemoveRoleIcon => {
                if let Some(settings) = &mut self.server_settings {
                    settings.role_icon_uri = None;
                    settings.role_icon_cleared = true;
                }
                self.dirty = true;
            }
            Action::ToggleRoleMentionable => {
                if let Some(settings) = &mut self.server_settings {
                    settings.role_mentionable = !settings.role_mentionable;
                }
            }
            Action::SaveRole => self.save_role(),
            Action::CancelRoleEdit => {
                if let Some(settings) = &mut self.server_settings {
                    settings.editing_role = None;
                    settings.creating_role = false;
                    settings.role_focus = 0;
                }
            }
            Action::DeleteRole(role_id) => self.delete_role(role_id),
            Action::CreateInvite => self.create_server_invite(),
            Action::FetchInvites => self.fetch_server_invites(),
            Action::FetchBans => self.fetch_server_bans(),
            Action::FetchWebhooks => self.fetch_server_webhooks(),
            Action::StartWebhookCreate => self.start_webhook_create(),
            Action::PickWebhookChannel(channel_id) => {
                if let Some(settings) = &mut self.server_settings {
                    settings.webhook_channel = Some(channel_id);
                    settings.webhook_name_focused = true;
                    settings.name_focused = false;
                    settings.channel_focused = false;
                    settings.member_query_focused = false;
                }
                self.dirty = true;
            }
            Action::CancelWebhookCreate => {
                if let Some(settings) = &mut self.server_settings {
                    settings.webhook_picking = false;
                    settings.webhook_channel = None;
                    settings.webhook_name_focused = false;
                }
                self.dirty = true;
            }
            Action::FocusWebhookName => {
                if let Some(settings) = &mut self.server_settings {
                    settings.webhook_name_focused = true;
                    settings.name_focused = false;
                    settings.channel_focused = false;
                    settings.member_query_focused = false;
                }
            }
            Action::SubmitWebhookCreate => self.submit_webhook_create(),
            Action::DeleteWebhook(webhook_id) => self.delete_webhook(webhook_id),
            Action::StartStickerCreate => self.pick_sticker_file(),
            Action::FocusStickerField(field) => {
                if let Some(settings) = &mut self.server_settings {
                    if let Some(form) = &mut settings.sticker_form {
                        form.focus = field;
                    }
                }
            }
            Action::SubmitStickerCreate => self.save_sticker_create(),
            Action::CancelStickerCreate => {
                if let Some(settings) = &mut self.server_settings {
                    settings.sticker_form = None;
                }
                self.dirty = true;
            }
            Action::DeleteSticker(sticker_id) => self.delete_sticker(sticker_id),
            Action::FetchAutoMod => self.fetch_automod_rules(),
            Action::StartAutoModCreate => self.start_automod_create(),
            Action::CycleAutoModPreset => {
                if let Some(settings) = &mut self.server_settings {
                    if let Some(form) = &mut settings.automod_form {
                        form.preset = (form.preset + 1) % 3;
                        form.focus = 0;
                    }
                }
                self.dirty = true;
            }
            Action::FocusAutoModField(field) => {
                if let Some(settings) = &mut self.server_settings {
                    if let Some(form) = &mut settings.automod_form {
                        form.focus = field;
                    }
                }
            }
            Action::SubmitAutoModCreate => self.save_automod_create(),
            Action::CancelAutoModCreate => {
                if let Some(settings) = &mut self.server_settings {
                    settings.automod_form = None;
                }
                self.dirty = true;
            }
            Action::DeleteAutoModRule(rule_id) => self.delete_automod_rule(rule_id),
            Action::CopyWebhookUrl(webhook_id) => {
                let url = self.server_settings.as_ref().and_then(|settings| {
                    settings.webhooks.iter().find(|w| w.id == webhook_id).and_then(|w| {
                        w.token.as_ref().map(|token| format!("https://discord.com/api/webhooks/{}/{token}", w.id))
                    })
                });
                match url {
                    Some(url) => self.copy_text(&url),
                    None => self.toast_text("webhook URL unavailable"),
                }
            }
            Action::LoadMoreBans => self.load_more_bans(),
            Action::FetchAuditLog => self.fetch_audit_log(),
            Action::LoadMoreAudit => self.load_more_audit(),
            Action::CycleAuditFilter => self.cycle_audit_filter(),
            Action::CycleAuditUser => self.cycle_audit_user(),
            Action::UploadEmoji => self.pick_emoji_file(),
            Action::DeleteEmoji(emoji_id) => self.delete_emoji(emoji_id),
            Action::FocusMemberQuery => {
                if let Some(settings) = &mut self.server_settings {
                    settings.member_query_focused = true;
                    settings.name_focused = false;
                    settings.channel_focused = false;
                    settings.webhook_name_focused = false;
                }
            }
            Action::ViewMember(user_id) => {
                self.server_settings = None;
                self.open_profile(user_id);
            }
            Action::KickMember(user_id) => {
                if let Some(settings) = &self.server_settings {
                    let guild_id = settings.guild_id;
                    self.kick_member_guild(guild_id, user_id);
                }
            }
            Action::BanMember(user_id) => {
                if let Some(settings) = &self.server_settings {
                    let guild_id = settings.guild_id;
                    self.ban_member_guild(guild_id, user_id);
                }
            }
            Action::UnbanMember(user_id) => self.unban_member(user_id),
            Action::RevokeInvite(code) => self.revoke_server_invite(code),
        }
        self.dirty = true;
    }

    /// Put text on the system clipboard.
    pub(crate) fn copy_text(&mut self, text: &str) {
        match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text.to_string())) {
            Ok(()) => self.toast_text("copied"),
            Err(error) => self.toast_text(format!("clipboard: {error}")),
        }
    }

    fn on_scroll(&mut self, amount: f32) {
        if self.viewer.is_some() {
            if amount > 0.0 {
                self.viewer_zoom_step(1);
            } else if amount < 0.0 {
                self.viewer_zoom_step(-1);
            }
            return;
        }
        if self.soundboard_picker.is_some() && self.mouse.map(|p| self.hit.soundboard_panel.contains(p)).unwrap_or(false) {
            if let Some(picker) = &mut self.soundboard_picker {
                picker.scroll = (picker.scroll - amount).clamp(0.0, 100_000.0);
            }
            self.dirty = true;
            return;
        }
        if self.emoji_picker.is_some() && self.mouse.map(|p| self.hit.emoji_panel.contains(p)).unwrap_or(false) {
            if let Some(picker) = &mut self.emoji_picker {
                picker.scroll = (picker.scroll - amount).clamp(0.0, 100_000.0);
            }
            self.dirty = true;
            return;
        }
        if self.threads_open && self.mouse.map(|p| self.hit.threads_panel.contains(p)).unwrap_or(false) {
            self.threads_scroll = (self.threads_scroll - amount).clamp(0.0, self.max_threads_scroll);
            self.dirty = true;
            return;
        }
        if self.server_settings.is_some()
            && self.mouse.map(|p| self.hit.server_settings_panel.contains(p)).unwrap_or(false)
        {
            if let Some(settings) = &mut self.server_settings {
                settings.scroll = (settings.scroll - amount).clamp(0.0, settings.max_scroll);
            }
            self.dirty = true;
            return;
        }
        if self.pins_open && self.mouse.map(|p| self.hit.pins_panel.contains(p)).unwrap_or(false) {
            self.pins_scroll = (self.pins_scroll - amount).clamp(0.0, self.max_pins_scroll);
            self.dirty = true;
            return;
        }
        if let Some(picker) = &mut self.gif_picker {
            picker.scroll = (picker.scroll - amount).max(0.0);
            self.dirty = true;
            return;
        }
        let over = |rect: Rect| self.mouse.map(|p| rect.contains(p)).unwrap_or(false);
        if self.screen == Screen::Settings {
            self.settings_scroll = (self.settings_scroll - amount).clamp(0.0, self.max_settings_scroll);
            return;
        }
        if self.screen != Screen::Main {
            return;
        }
        if over(self.hit.messages_area) {
            self.scroll_messages(amount);
        } else if over(self.hit.members_area) {
            self.member_scroll = (self.member_scroll - amount).clamp(0.0, self.max_member_scroll);
            if self.member_scroll >= self.max_member_scroll - 1.0 {
                if let Some(guild_id) = self.active_guild {
                    self.load_members(guild_id);
                }
            }
        } else if over(self.hit.sidebar_area) {
            self.channel_scroll = (self.channel_scroll - amount).clamp(0.0, self.max_channel_scroll);
        } else if over(self.hit.rail_area) {
            self.guild_scroll = (self.guild_scroll - amount).clamp(0.0, self.max_guild_scroll);
        }
    }

    fn scroll_messages(&mut self, amount: f32) {
        let Some(channel) = self.active_channel else { return };
        let max = self.max_scroll.get(&channel).copied().unwrap_or(0.0);
        let current = self.scroll.get(&channel).copied().unwrap_or(0.0);
        let next = (current + amount).clamp(0.0, max);
        self.scroll.insert(channel, next);
        if amount > 0.0 && next >= max - 1.0 {
            self.load_older();
        }
    }
}


/// Persist a clipboard image so it can be uploaded like a dropped file.
fn save_rgba_image(width: usize, height: usize, rgba: Vec<u8>) -> Result<std::path::PathBuf, String> {
    let image = image::RgbaImage::from_raw(width as u32, height as u32, rgba)
        .ok_or("clipboard image has an unexpected size")?;
    let path = std::env::temp_dir().join(format!("wcord-paste-{}.png", crate::app::now_millis()));
    image.save(&path).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Paths from a `text/uri-list` or GNOME copied-files clipboard payload.
fn file_paths_from_clipboard(data: &str) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    for line in data.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line == "copy" || line == "cut" {
            continue;
        }
        if let Some(rest) = line.strip_prefix("file://") {
            // Skip an optional host component (file://host/path).
            let path = match rest.find('/') {
                Some(index) => &rest[index..],
                None => rest,
            };
            paths.push(std::path::PathBuf::from(percent_decode(path)));
        } else if line.starts_with('/') {
            paths.push(std::path::PathBuf::from(line));
        }
    }
    paths
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let Ok(value) = u8::from_str_radix(&input[index + 1..index + 3], 16) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn clipboard_uri_lists_become_paths() {
        let data = "# copied files\ncopy\nfile:///home/user/a%20b.png\nfile:///tmp/c.gif\n";
        assert_eq!(
            file_paths_from_clipboard(data),
            vec![PathBuf::from("/home/user/a b.png"), PathBuf::from("/tmp/c.gif")]
        );
        // GNOME's format uses plain paths after the action line.
        assert_eq!(
            file_paths_from_clipboard("copy\n/home/user/plain.txt\n"),
            vec![PathBuf::from("/home/user/plain.txt")]
        );
        assert!(file_paths_from_clipboard("").is_empty());
    }

    #[test]
    fn percent_decoding_is_utf8_safe() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("caf%C3%A9"), "café");
        // A stray percent sign is kept.
        assert_eq!(percent_decode("100%"), "100%");
    }

    #[test]
    fn clicking_a_voice_channel_joins_it() {
        use crate::app::{Screen, WcordApp};
        use std::sync::Arc;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;
        use wcord_core::{Config, Network};
        use yhandi_engine::ui::{TextMeasurer, UiCanvas};

        let waker: wcord_core::Waker = Arc::new(|| {});
        let network = Network::spawn(
            waker.clone(),
            "ws://127.0.0.1:1".into(),
            "http://127.0.0.1:1".into(),
            None,
        );
        let mut app = WcordApp::new(network, test_config(), TextMeasurer::new(7.5, 9.6), waker);
        app.screen = Screen::Main;
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10",
            "name": "Guild",
            "channels": [{"id": "12", "type": 2, "name": "Voice", "guild_id": "10", "position": 0}],
            "members": [],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(10);
        let mut canvas = UiCanvas::new(glam::Vec2::new(1280.0, 720.0), 1.0, TextMeasurer::new(7.5, 9.6));
        app.draw(&mut canvas);
        let (_, rect) = app
            .hit
            .channel_rows
            .iter()
            .find(|(id, _)| *id == 12)
            .expect("voice channel row");
        let point = glam::Vec2::new(rect.x + 10.0, rect.y + 10.0);
        app.on_click(point);
        assert_eq!(app.voice_channel, Some(12), "click joins the voice channel");
        assert_eq!(app.active_channel, Some(12), "and opens its voice view");
        // Once connected, clicking the channel returns to its view
        // instead of leaving (leaving is the panel's hang-up button).
        app.voice_connected = true;
        app.on_click(point);
        assert_eq!(app.voice_channel, Some(12), "click while connected keeps the call");
        assert_eq!(app.active_channel, Some(12));
    }

    /// Config isolated to a unique temp file, so save_config() calls in
    /// tests can never clobber the user's real config (or race each other).
    fn test_config() -> wcord_core::Config {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut config = wcord_core::Config::default();
        config.path_override = Some(
            std::env::temp_dir().join(format!("wcord-test-config-{}-{n}.json", std::process::id())),
        );
        config
    }

    /// A main-screen app with one guild, one text channel and one message.
    fn chat_app() -> crate::app::WcordApp {
        use crate::app::{Screen, WcordApp};
        use std::sync::Arc;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, Message};
        use wcord_core::{Config, Network};
        use yhandi_engine::ui::TextMeasurer;

        let waker: wcord_core::Waker = Arc::new(|| {});
        let network = Network::spawn(waker.clone(), "ws://127.0.0.1:1".into(), "http://127.0.0.1:1".into(), None);
        let mut app = WcordApp::new(network, test_config(), TextMeasurer::new(7.5, 9.6), waker);
        app.screen = Screen::Main;
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10",
            "name": "Guild",
            "channels": [
                {"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0},
                {"id": "14", "type": 0, "name": "random", "guild_id": "10", "position": 1}
            ],
            "members": [{"user": {"id": "1", "username": "alice"}}],
            "stickers": [{"id": "40", "name": "wave", "format_type": 1, "available": true}],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "20",
            "channel_id": "11",
            "content": "menu me",
            "author": {"id": "1", "username": "alice"},
            "timestamp": "2026-12-08T15:51:20.123000+00:00"
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
        app.active_guild = Some(10);
        app.active_channel = Some(11);
        app
    }

    fn test_canvas() -> yhandi_engine::ui::UiCanvas {
        use yhandi_engine::ui::{TextMeasurer, UiCanvas};
        UiCanvas::new(glam::Vec2::new(1280.0, 720.0), 1.0, TextMeasurer::new(7.5, 9.6))
    }

    #[test]
    fn right_clicking_a_message_opens_a_menu() {
        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        let (_, _, rect) = app.hit.message_rows.first().cloned().expect("message row");
        let point = glam::Vec2::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        app.on_right_click(point);
        let menu = app.context_menu.clone().expect("context menu");
        let labels: Vec<&str> = menu.entries.iter().map(|entry| entry.label.as_str()).collect();
        assert!(labels.contains(&"Reply"), "{labels:?}");
        assert!(labels.contains(&"Add reaction"), "{labels:?}");
        assert!(labels.contains(&"Pin message"), "{labels:?}");
        assert!(labels.contains(&"Copy text"), "{labels:?}");
        assert!(labels.contains(&"Copy message link"), "{labels:?}");
        // The link points at the message in its guild/channel.
        let (_, msg_id, _) = app.hit.message_rows.first().cloned().expect("message row");
        let link_entry = menu
            .entries
            .iter()
            .find(|e| e.label == "Copy message link")
            .expect("copy link entry");
        assert_eq!(
            link_entry.action,
            crate::app::ContextAction::CopyText(format!("https://discord.com/channels/10/11/{msg_id}"))
        );

        // The menu is redrawn with clickable rows; picking Reply starts a reply.
        app.draw(&mut canvas);
        let (_, row) = app
            .hit
            .context_rows
            .iter()
            .find(|(index, _)| menu.entries.get(*index).map(|e| e.label == "Reply").unwrap_or(false))
            .cloned()
            .expect("reply row");
        app.on_click(glam::Vec2::new(row.x + 8.0, row.y + 8.0));
        assert!(app.context_menu.is_none(), "menu closes after picking");
        assert_eq!(app.reply_to.as_ref().map(|reply| reply.message_id), Some(20));

        // A click elsewhere dismisses the menu without acting.
        app.on_right_click(point);
        assert!(app.context_menu.is_some());
        app.on_click(glam::Vec2::new(5.0, 700.0));
        assert!(app.context_menu.is_none());
    }

    #[test]
    fn the_pins_panel_opens_and_closes() {
        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);

        // A channel's menu offers its pinned messages.
        let (_, channel) = app.hit.channel_rows.first().cloned().expect("channel row");
        app.on_right_click(glam::Vec2::new(channel.x + 8.0, channel.y + 8.0));
        let menu = app.context_menu.clone().expect("channel menu");
        let labels: Vec<&str> = menu.entries.iter().map(|entry| entry.label.as_str()).collect();
        assert!(labels.contains(&"Pinned messages"), "{labels:?}");
        app.on_click(glam::Vec2::new(5.0, 700.0));

        // The header button opens the panel, which loads the channel's pins.
        let button = app.hit.pins_button;
        app.on_click(glam::Vec2::new(button.x + 4.0, button.y + 4.0));
        assert!(app.pins_open);
        assert!(app.pins_loading);
        assert_eq!(app.pinned_channel, Some(11));
        app.draw(&mut canvas);
        assert!(app.hit.pins_close.w > 0.0, "panel drawn with a close button");

        let close = app.hit.pins_close;
        app.on_click(glam::Vec2::new(close.x + 4.0, close.y + 4.0));
        assert!(!app.pins_open);
    }

    #[test]
    fn the_voice_settings_tab_lists_devices() {
        use crate::app::{Screen, SettingsEntry, SettingsTab};

        let mut app = chat_app();
        app.screen = Screen::Settings;
        app.settings_tab = SettingsTab::Voice;
        app.audio_outputs = vec!["speakers".into()];
        app.audio_inputs = vec!["mic".into()];
        app.cameras = vec!["/dev/video0".into()];
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        for expected in [
            SettingsEntry::CycleOutput,
            SettingsEntry::CycleInput,
            SettingsEntry::CycleCamera,
            SettingsEntry::RefreshDevices,
            SettingsEntry::CycleVoiceMode,
            SettingsEntry::ToggleNoiseSuppression,
        ] {
            assert!(
                app.settings_entries.iter().any(|entry| std::mem::discriminant(entry) == std::mem::discriminant(&expected)),
                "settings tab is missing a device row"
            );
        }
    }

    #[test]
    fn the_voice_settings_media_volume_slider_sets_volume() {
        use crate::app::{Screen, SettingsTab};

        let mut app = chat_app();
        app.screen = Screen::Settings;
        app.settings_tab = SettingsTab::Voice;
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        let track = app.hit.settings_volume;
        assert!(track.w > 0.0, "media volume slider drawn");
        app.on_click(glam::Vec2::new(track.x + track.w * 0.25, track.y + 4.0));
        assert!(
            (app.config.media_volume - 0.25).abs() < 0.01,
            "volume set from slider: {}",
            app.config.media_volume
        );
        assert!((app.player.volume() - app.config.media_volume).abs() < 0.001);
        assert!((app.video_player.volume() - app.config.media_volume).abs() < 0.001);
        assert_eq!(app.screen, Screen::Settings, "slider click stays in settings");
        // The press also starts a drag: moving updates the volume live.
        assert!(app.settings_volume_drag, "press started a slider drag");
        app.settings_volume_drag_to(glam::Vec2::new(track.x + track.w * 0.75, track.y + 4.0));
        assert!(
            (app.config.media_volume - 0.75).abs() < 0.01,
            "drag moved volume to 75%: {}",
            app.config.media_volume
        );
    }

    #[test]
    fn the_account_settings_tab_lists_identity_rows_and_reveals_email() {
        use crate::app::{Screen, SettingsEntry, SettingsTab};
        use wcord_core::discord::model::User;

        let mut app = chat_app();
        app.screen = Screen::Settings;
        app.settings_tab = SettingsTab::Account;
        app.state.me = Some(User {
            id: 1,
            username: "alice".into(),
            email: Some("alice@gmail.com".into()),
            mfa_enabled: true,
            ..User::default()
        });
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        for expected in [
            SettingsEntry::EditUsername,
            SettingsEntry::EditEmail,
            SettingsEntry::ToggleEmailReveal,
            SettingsEntry::EditPhone,
            SettingsEntry::EditPassword,
            SettingsEntry::EditMfa,
        ] {
            assert!(
                app.settings_entries.iter().any(|entry| std::mem::discriminant(entry) == std::mem::discriminant(&expected)),
                "account tab is missing {expected:?}: {:?}",
                app.settings_entries
            );
        }
        // Clicking Reveal unmasks the email (and registers a second click target).
        let reveal_index = app
            .settings_entries
            .iter()
            .position(|entry| matches!(entry, SettingsEntry::ToggleEmailReveal))
            .expect("reveal entry");
        let (_, reveal_rect) = app
            .hit
            .settings_rows
            .iter()
            .find(|(index, _)| *index == reveal_index)
            .cloned()
            .expect("reveal row");
        assert!(!app.email_revealed);
        app.on_click(glam::Vec2::new(reveal_rect.x + 2.0, reveal_rect.y + 4.0));
        assert!(app.email_revealed, "reveal click unmasked the email");

        // The nav "Edit Profiles" link returns to Main with the own profile open.
        let link = app.hit.settings_profile_link;
        assert!(link.w > 0.0, "edit profiles link drawn");
        app.on_click(glam::Vec2::new(link.x + 10.0, link.y + 6.0));
        assert_eq!(app.screen, crate::app::Screen::Main);
        assert_eq!(app.profile.as_ref().map(|p| p.user_id), Some(1));
    }

    #[test]
    fn share_error_toasts_without_disconnecting_the_call() {
        use wcord_core::discord::voice::VoiceEvent;

        let mut app = chat_app();
        app.voice_connected = true;
        app.voice_channel = Some(12);
        app.screen_sharing = true;
        app.handle_voice(VoiceEvent::ShareError("screen share: no frames received".into()));
        assert!(app.voice_connected, "call stays connected after a share error");
        assert_eq!(app.voice_channel, Some(12), "voice channel kept");
        assert!(!app.screen_sharing, "share state cleared");
        assert!(app.toast.is_some(), "user sees the failure");
        // A fatal error still disconnects, by contrast.
        app.handle_voice(VoiceEvent::Error("websocket closed".into()));
        assert!(!app.voice_connected);
        assert_eq!(app.voice_channel, None);
    }

    #[test]
    fn message_nonces_are_numeric_snowflakes_and_unique() {
        use std::collections::HashSet;
        let mut seen = HashSet::new();
        for counter in 0..2000u64 {
            let nonce = crate::app::make_nonce(counter);
            assert!(nonce.chars().all(|c| c.is_ascii_digit()), "nonce must be numeric: {nonce}");
            assert!(nonce.len() <= 25, "nonce within Discord limit: {nonce}");
            assert!(seen.insert(nonce.clone()), "duplicate nonce {nonce}");
            // Snowflake shape: high bits are the millisecond timestamp.
            let value: u64 = nonce.parse().unwrap();
            let millis = value >> 22;
            let now = crate::app::now_millis();
            // Allow a couple ms of future drift: monotonic issuance can
            // carry the low bits into the next millisecond under load.
            assert!(millis <= now + 2 && now.saturating_sub(millis) < 5_000, "timestamp bits sane: {millis} vs {now}");
        }
    }

    #[test]
    fn settings_search_filters_tabs_by_label_and_alias() {
        use crate::app::{Screen, SettingsTab};

        let mut app = chat_app();
        app.screen = Screen::Settings;
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        assert_eq!(app.hit.settings_tabs.len(), 4, "all tabs shown without a query");
        assert!(app.hit.settings_search_field.w > 0.0, "search field drawn");

        // Clicking the field focuses it.
        let field = app.hit.settings_search_field;
        app.on_click(glam::Vec2::new(field.x + 10.0, field.y + 10.0));
        assert!(app.settings_search_focus);

        // Alias "pass" finds Account (Password & Security) only.
        app.settings_search.insert("pass");
        app.draw(&mut canvas);
        let shown: Vec<SettingsTab> = app.hit.settings_tabs.iter().map(|(tab, _)| *tab).collect();
        assert_eq!(shown, vec![SettingsTab::Account], "alias filter: {shown:?}");

        // Label match, case-insensitive.
        app.settings_search.clear();
        app.settings_search.insert("VOICE");
        app.draw(&mut canvas);
        let shown: Vec<SettingsTab> = app.hit.settings_tabs.iter().map(|(tab, _)| *tab).collect();
        assert_eq!(shown, vec![SettingsTab::Voice]);

        // No match: no tabs (the page body still shows the active tab).
        app.settings_search.clear();
        app.settings_search.insert("zzzz");
        app.draw(&mut canvas);
        assert!(app.hit.settings_tabs.is_empty());
    }

    #[test]
    fn login_form_fits_a_short_window() {
        use crate::app::Screen;
        use yhandi_engine::ui::{TextMeasurer, UiCanvas};

        let mut app = chat_app();
        app.screen = Screen::Login;
        let mut canvas = UiCanvas::new(glam::Vec2::new(480.0, 400.0), 1.0, TextMeasurer::new(7.5, 9.6));
        app.draw(&mut canvas);
        let submit = app.hit.login_submit;
        assert!(submit.w > 0.0, "submit button drawn");
        assert!(submit.bottom() <= 400.0, "submit stays on screen at 400px height: {submit:?}");
        // Card is screen.h-40 tall starting at y=20, so its bottom is 380.
        assert!(submit.bottom() <= 380.0, "submit inside the card: {submit:?}");
    }

    #[test]
    fn channel_drag_reorders_and_persists_order() {
        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        let row14 = app
            .hit
            .channel_rows
            .iter()
            .find(|(id, _)| *id == 14)
            .cloned()
            .expect("random channel row");
        let center = glam::Vec2::new(row14.1.x + 10.0, row14.1.y + 10.0);
        app.drag_channel = Some((11, center));
        app.dragging_channel = true;
        app.finish_channel_drag(center);
        assert_eq!(app.config.channel_order, vec![14, 11], "manual channel order persisted");
        let ids: Vec<u64> = app
            .ordered_sidebar_rows(10)
            .iter()
            .filter_map(|row| match row {
                wcord_core::SidebarRow::Channel { id } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec![14, 11], "sidebar follows the saved order");
    }

    #[test]
    fn category_drag_reorders_categories() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "77", "name": "Cats",
            "channels": [
                {"id": "50", "type": 4, "name": "Alpha", "guild_id": "77", "position": 0},
                {"id": "51", "type": 4, "name": "Beta", "guild_id": "77", "position": 1},
                {"id": "12", "type": 0, "name": "a1", "guild_id": "77", "parent_id": "50", "position": 0},
                {"id": "14", "type": 0, "name": "b1", "guild_id": "77", "parent_id": "51", "position": 0}
            ],
            "members": [{"user": {"id": "1", "username": "alice"}}],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(77);
        app.select_channel(12);
        app.draw(&mut canvas);
        let (_, beta_header) = app
            .hit
            .category_rows
            .iter()
            .find(|(id, _)| *id == 51)
            .cloned()
            .expect("Beta category row");
        let center = glam::Vec2::new(beta_header.x + 10.0, beta_header.y + 10.0);
        app.drag_category = Some((50, center));
        app.dragging_category = true;
        app.finish_category_drag(center);
        assert_eq!(app.config.category_order, vec![51, 50], "category order persisted");
        let cats: Vec<u64> = app
            .ordered_sidebar_rows(77)
            .iter()
            .filter_map(|row| match row {
                wcord_core::SidebarRow::Category { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(cats, vec![51, 50], "sidebar follows the saved category order");
        // A plain click (no drag) still toggles collapse on release.
        app.draw(&mut canvas);
        let (_, header) = app.hit.category_rows.iter().find(|(id, _)| *id == 51).cloned().unwrap();
        let press = glam::Vec2::new(header.x + 8.0, header.y + 8.0);
        app.on_click(press);
        app.finish_category_drag(press);
        assert!(app.collapsed_categories.contains(&51), "click-release toggles collapse");
    }

    #[test]
    fn channel_drag_moves_channel_across_categories() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "77", "name": "Cats",
            "channels": [
                {"id": "50", "type": 4, "name": "Alpha", "guild_id": "77", "position": 0},
                {"id": "51", "type": 4, "name": "Beta", "guild_id": "77", "position": 1},
                {"id": "12", "type": 0, "name": "a1", "guild_id": "77", "parent_id": "50", "position": 0},
                {"id": "13", "type": 0, "name": "a2", "guild_id": "77", "parent_id": "50", "position": 1},
                {"id": "14", "type": 0, "name": "b1", "guild_id": "77", "parent_id": "51", "position": 0}
            ],
            "members": [{"user": {"id": "1", "username": "alice"}}],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(77);
        app.select_channel(12);
        app.draw(&mut canvas);
        let row14 = app
            .hit
            .channel_rows
            .iter()
            .find(|(id, _)| *id == 14)
            .cloned()
            .expect("b1 row drawn");
        let center = glam::Vec2::new(row14.1.x + 10.0, row14.1.y + 10.0);
        app.drag_channel = Some((12, center));
        app.dragging_channel = true;
        app.finish_channel_drag(center);
        assert_eq!(app.config.channel_parents, vec![(12, 51)], "category override persisted");
        let labels: Vec<String> = app
            .ordered_sidebar_rows(77)
            .iter()
            .map(|row| match row {
                wcord_core::SidebarRow::Category { name, .. } => format!("cat:{name}"),
                wcord_core::SidebarRow::Channel { id } => format!("ch:{id}"),
            })
            .collect();
        assert_eq!(
            labels,
            vec!["cat:Alpha", "ch:13", "cat:Beta", "ch:14", "ch:12"],
            "a1 now displays under Beta after b1"
        );
    }

    #[test]
    fn cross_category_drag_syncs_to_server_only_with_permission() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, User};

        fn cats_app(with_permission: bool) -> crate::app::WcordApp {
            let mut app = chat_app();
            let mut canvas = test_canvas();
            let member_roles = if with_permission {
                serde_json::json!(["20"])
            } else {
                serde_json::json!([])
            };
            let guild: Guild = serde_json::from_value(serde_json::json!({
                "id": "77", "name": "Cats",
                "channels": [
                    {"id": "50", "type": 4, "name": "Alpha", "guild_id": "77", "position": 0},
                    {"id": "51", "type": 4, "name": "Beta", "guild_id": "77", "position": 1},
                    {"id": "12", "type": 0, "name": "a1", "guild_id": "77", "parent_id": "50", "position": 0},
                    {"id": "14", "type": 0, "name": "b1", "guild_id": "77", "parent_id": "51", "position": 0}
                ],
                "members": [{"user": {"id": "1", "username": "alice"}, "roles": member_roles}],
                "roles": [{"id": "20", "name": "mod", "permissions": "16"}]
            }))
            .unwrap();
            app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
            if with_permission {
                let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
                app.state.me = Some(me);
            }
            app.active_guild = Some(77);
            app.select_channel(12);
            app.draw(&mut canvas);
            let row14 = app
                .hit
                .channel_rows
                .iter()
                .find(|(id, _)| *id == 14)
                .cloned()
                .expect("b1 row drawn");
            let center = glam::Vec2::new(row14.1.x + 10.0, row14.1.y + 10.0);
            app.drag_channel = Some((12, center));
            app.dragging_channel = true;
            app.finish_channel_drag(center);
            app
        }

        // No MANAGE_CHANNELS: local override only, no server write.
        let app = cats_app(false);
        assert_eq!(app.config.channel_parents, vec![(12, 51)]);
        assert!(
            !app.pending.values().any(|p| matches!(p, Pending::Server)),
            "no channel PATCH queued without permission"
        );
        assert_eq!(
            app.state.channel(12).and_then(|c| c.parent_id),
            Some(50),
            "server parent untouched locally too"
        );

        // MANAGE_CHANNELS: the move is synced (PATCH queued, optimistic parent).
        let app = cats_app(true);
        assert!(app.can_manage_channels(77));
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::Server)),
            "channel PATCH queued with permission"
        );
        assert_eq!(
            app.state.channel(12).and_then(|c| c.parent_id),
            Some(51),
            "optimistic parent updated"
        );
    }

    #[test]
    fn within_category_drag_syncs_position_with_permission() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, User};

        fn seg_app(with_permission: bool) -> crate::app::WcordApp {
            let mut app = chat_app();
            let mut canvas = test_canvas();
            let member_roles = if with_permission {
                serde_json::json!(["20"])
            } else {
                serde_json::json!([])
            };
            let guild: Guild = serde_json::from_value(serde_json::json!({
                "id": "77", "name": "Seg",
                "channels": [
                    {"id": "50", "type": 4, "name": "Alpha", "guild_id": "77", "position": 0},
                    {"id": "12", "type": 0, "name": "a1", "guild_id": "77", "parent_id": "50", "position": 0},
                    {"id": "13", "type": 0, "name": "a2", "guild_id": "77", "parent_id": "50", "position": 1},
                    {"id": "14", "type": 0, "name": "a3", "guild_id": "77", "parent_id": "50", "position": 2}
                ],
                "members": [{"user": {"id": "1", "username": "alice"}, "roles": member_roles}],
                "roles": [{"id": "20", "name": "mod", "permissions": "16"}]
            }))
            .unwrap();
            app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
            if with_permission {
                let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
                app.state.me = Some(me);
            }
            app.active_guild = Some(77);
            app.select_channel(12);
            app.draw(&mut canvas);
            let row14 = app
                .hit
                .channel_rows
                .iter()
                .find(|(id, _)| *id == 14)
                .cloned()
                .expect("a3 row drawn");
            let center = glam::Vec2::new(row14.1.x + 10.0, row14.1.y + 10.0);
            app.drag_channel = Some((12, center));
            app.dragging_channel = true;
            app.finish_channel_drag(center);
            app
        }

        // Permitted: dragged a1 lands after a3 (position 2) -> 2 + 1024.
        let app = seg_app(true);
        assert!(app.pending.values().any(|p| matches!(p, Pending::Server)), "position PATCH queued");
        assert_eq!(app.state.channel(12).and_then(|c| c.position), Some(1026));
        assert_eq!(app.state.channel(12).and_then(|c| c.parent_id), Some(50), "same category");
        assert!(app.config.channel_parents.is_empty(), "no cross-category override");

        // Not permitted: local order only, server position untouched.
        let app = seg_app(false);
        assert!(!app.pending.values().any(|p| matches!(p, Pending::Server)));
        assert_eq!(app.state.channel(12).and_then(|c| c.position), Some(0));
    }

    #[test]
    fn category_drag_syncs_position_with_permission() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, User};

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "77", "name": "Cats",
            "channels": [
                {"id": "50", "type": 4, "name": "Alpha", "guild_id": "77", "position": 0},
                {"id": "51", "type": 4, "name": "Beta", "guild_id": "77", "position": 1},
                {"id": "52", "type": 4, "name": "Gamma", "guild_id": "77", "position": 2},
                {"id": "12", "type": 0, "name": "a1", "guild_id": "77", "parent_id": "50", "position": 0}
            ],
            "members": [{"user": {"id": "1", "username": "alice"}, "roles": ["20"]}],
            "roles": [{"id": "20", "name": "mod", "permissions": "16"}]
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
        app.state.me = Some(me);
        app.active_guild = Some(77);
        app.select_channel(12);
        app.draw(&mut canvas);
        let (_, gamma_header) = app
            .hit
            .category_rows
            .iter()
            .find(|(id, _)| *id == 52)
            .cloned()
            .expect("Gamma category row");
        let center = glam::Vec2::new(gamma_header.x + 10.0, gamma_header.y + 10.0);
        app.drag_category = Some((50, center));
        app.dragging_category = true;
        app.finish_category_drag(center);
        assert_eq!(app.config.category_order, vec![51, 52, 50]);
        assert!(app.pending.values().any(|p| matches!(p, Pending::Server)), "category PATCH queued");
        assert_eq!(
            app.state.channel(50).and_then(|c| c.position),
            Some(1026),
            "Alpha synced after Gamma (position 2 + 1024)"
        );
    }

    #[test]
    fn position_between_picks_midpoint_or_fallbacks() {
        use crate::app::position_between;
        assert_eq!(position_between(Some(0), Some(10)), Some(5));
        assert_eq!(position_between(Some(1), Some(2)), Some(2), "no room: tie at next");
        assert_eq!(position_between(Some(5), None), Some(1029));
        assert_eq!(position_between(None, Some(7)), Some(7));
        assert_eq!(position_between(None, None), None);
    }

    #[test]
    fn dm_drag_reorders_and_persists_order() {
        use wcord_core::discord::model::Channel;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        for (id, user) in [(30u64, "bob"), (31, "carol"), (32, "dave")] {
            let dm: Channel = serde_json::from_value(serde_json::json!({
                "id": id.to_string(), "type": 1,
                "recipients": [{"id": (user.len() + 90).to_string(), "username": user}]
            }))
            .unwrap();
            app.state.insert_channel(dm);
        }
        app.active_guild = None;
        app.draw(&mut canvas);
        let before = app.ordered_dms();
        assert_eq!(before.len(), 3, "three DMs listed: {before:?}");
        assert_eq!(app.hit.dm_rows.len(), 3, "dm rows drawn");
        let dragged = before[0];
        let (_, last_row) = *app.hit.dm_rows.iter().find(|(id, _)| *id == before[2]).unwrap();
        app.drag_dm = Some((dragged, glam::Vec2::new(last_row.x + 10.0, last_row.y + 10.0)));
        app.dragging_dm = true;
        app.finish_dm_drag(glam::Vec2::new(last_row.x + 10.0, last_row.y + 10.0));
        let mut expected = before.clone();
        crate::app::reorder_guilds(&mut expected, dragged, before[2]);
        assert_eq!(app.config.dm_order, expected, "manual DM order persisted");
        assert_eq!(app.ordered_dms(), expected, "display order follows the saved order");
    }

    #[test]
    fn dropping_a_guild_on_another_creates_a_folder() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild2: Guild = serde_json::from_value(serde_json::json!({
            "id": "20", "name": "Other", "channels": [], "members": [], "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild2)));
        app.draw(&mut canvas);
        let (_, target_rect) = app
            .hit
            .guild_buttons
            .iter()
            .find(|(id, _)| *id == Some(20))
            .cloned()
            .expect("second guild button");
        let center = glam::Vec2::new(target_rect.x + target_rect.w / 2.0, target_rect.y + target_rect.h / 2.0);
        app.drag_guild = Some((10, center));
        app.dragging_guild = true;
        app.finish_guild_drag(center);
        assert_eq!(app.config.server_folders.len(), 1, "folder created: {:?}", app.config.server_folders);
        assert_eq!(app.config.server_folders[0].guild_ids, vec![20, 10]);
        // Toggle + rename + dissolve round-trip.
        app.toggle_server_folder(0);
        assert!(app.folder_is_open(0));
        app.begin_rename_folder(0);
        assert!(app.folder_rename.is_some(), "rename modal opened");
        if let Some((_, input)) = &mut app.folder_rename {
            input.insert("Cool Servers");
        }
        app.save_rename_folder();
        assert_eq!(app.config.server_folders[0].name, "Cool Servers");
        assert!(app.folder_rename.is_none(), "modal closed after save");
        app.dissolve_server_folder(0);
        assert!(app.config.server_folders.is_empty());
        assert_eq!(app.folder_index_of(10), None);
    }

    #[test]
    fn folder_drag_moves_all_members_together() {
        use wcord_core::config::ServerFolder;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        for id in ["20", "30"] {
            let guild: Guild = serde_json::from_value(serde_json::json!({
                "id": id, "name": format!("G{id}"), "channels": [], "members": [], "roles": []
            }))
            .unwrap();
            app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        }
        assert_eq!(app.state.guild_order, vec![10, 20, 30]);
        app.config.server_folders = vec![ServerFolder { name: "F".into(), guild_ids: vec![20, 10] }];
        app.draw(&mut canvas);
        let (_, folder_rect) = app.hit.folder_buttons.first().cloned().expect("folder icon drawn");
        let (_, g30) = app
            .hit
            .guild_buttons
            .iter()
            .find(|(id, _)| *id == Some(30))
            .cloned()
            .expect("guild 30 button");
        let center = glam::Vec2::new(g30.x + g30.w / 2.0, g30.y + g30.h / 2.0);
        app.drag_folder = Some((0, glam::Vec2::new(folder_rect.x, folder_rect.y)));
        app.dragging_folder = true;
        app.finish_folder_drag(center);
        assert_eq!(app.state.guild_order, vec![20, 10, 30], "members moved together before the target");
        assert_eq!(app.config.guild_order, vec![20, 10, 30], "order persisted");
        // A plain click still toggles expansion on release.
        app.draw(&mut canvas);
        let (_, folder_rect) = app.hit.folder_buttons.first().cloned().unwrap();
        let press = glam::Vec2::new(folder_rect.x + 10.0, folder_rect.y + 10.0);
        app.on_click(press);
        app.finish_folder_drag(press);
        assert!(app.folder_is_open(0), "click-release toggles the folder open");
    }

    #[test]
    fn guild_menu_adds_and_removes_from_folder() {
        use crate::app::ContextAction;
        use wcord_core::config::ServerFolder;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.config.server_folders = vec![ServerFolder { name: "F".into(), guild_ids: vec![10, 99] }];
        app.config.open_server_folders = vec!["10".into()];
        app.draw(&mut canvas);
        let (_, rect) = app
            .hit
            .guild_buttons
            .iter()
            .find(|(id, _)| *id == Some(10))
            .cloned()
            .expect("guild button");
        let point = glam::Vec2::new(rect.x + 10.0, rect.y + 10.0);
        app.on_right_click(point);
        let menu = app.context_menu.clone().expect("guild context menu");
        assert!(
            menu.entries.iter().any(|e| e.label == "Remove from folder"),
            "member guild offers removal: {:?}",
            menu.entries.iter().map(|e| &e.label).collect::<Vec<_>>()
        );
        let action = menu
            .entries
            .iter()
            .find(|e| e.label == "Remove from folder")
            .unwrap()
            .action
            .clone();
        app.run_context_action(action);
        assert!(app.config.server_folders.is_empty(), "single-member folder pruned away");
        assert_eq!(app.folder_index_of(10), None);

        // Re-add via the menu action for a fresh folder.
        app.config.server_folders = vec![ServerFolder { name: "G".into(), guild_ids: vec![77, 78] }];
        app.run_context_action(ContextAction::AddGuildToFolder { guild: 10, folder: 0 });
        assert_eq!(app.folder_index_of(10), Some(0));
        assert!(app.config.server_folders[0].guild_ids.contains(&10));
    }

    #[test]
    fn mark_guild_read_clears_unread_and_acks() {
        use crate::app::{ContextAction, Pending};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Message;

        let mut app = chat_app();
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "21", "channel_id": "14", "content": "unread hello",
            "author": {"id": "1", "username": "alice"},
            "timestamp": "2026-12-08T15:52:20.123000+00:00"
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
        assert!(app.state.unread(14) > 0, "channel 14 starts unread");
        app.run_context_action(ContextAction::MarkGuildRead(10));
        assert_eq!(app.state.unread(14), 0, "guild mark-read clears unread");
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::Ack)),
            "an ack request was queued for the server"
        );
    }

    #[test]
    fn mark_all_dms_read_clears_unread_and_acks() {
        use crate::app::{ContextAction, Pending};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Channel, Message};

        let mut app = chat_app();
        let dm: Channel = serde_json::from_value(serde_json::json!({
            "id": "30", "type": 1, "recipients": [{"id": "2", "username": "bob"}]
        }))
        .unwrap();
        app.state.insert_channel(dm);
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "31", "channel_id": "30", "content": "hey",
            "author": {"id": "2", "username": "bob"},
            "timestamp": "2026-12-08T15:52:20.123000+00:00"
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
        assert!(app.state.unread(30) > 0, "DM starts unread");
        app.run_context_action(ContextAction::MarkAllDmsRead);
        assert_eq!(app.state.unread(30), 0);
        assert!(app.pending.values().any(|p| matches!(p, Pending::Ack)));
    }

    #[test]
    fn own_bio_editor_saves_via_rest() {
        use crate::app::Pending;

        let mut app = chat_app();
        app.state.me = Some(serde_json::from_value::<wcord_core::discord::model::User>(
            serde_json::json!({"id": "9", "username": "me"}),
        )
        .unwrap());
        app.open_profile(9);
        if let Some(view) = &mut app.profile {
            view.bio.insert("fan of myself");
        }
        app.save_own_bio();
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::Profile { user_id: 9 })),
            "bio save queued"
        );
        assert!(!app.profile.as_ref().unwrap().bio_focus, "editor unfocuses after save");
    }

    #[test]
    fn own_avatar_from_bytes_queues_patch_and_rejects_oversize() {
        use crate::app::Pending;

        let mut app = chat_app();
        app.state.me = Some(serde_json::from_value::<wcord_core::discord::model::User>(
            serde_json::json!({"id": "9", "username": "me"}),
        )
        .unwrap());
        let before = app.pending.len();
        app.set_own_avatar_from_bytes(&vec![0u8; 9 * 1024 * 1024], "big.png");
        assert_eq!(app.pending.len(), before, "oversize avatar is rejected before queueing");
        app.set_own_avatar_from_bytes(b"tiny-png-bytes", "me.png");
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::Profile { user_id: 9 })),
            "avatar patch queued"
        );
    }

    #[test]
    fn demo_seed_populates_fictional_workspace() {
        let mut app = chat_app();
        app.seed_demo("guild");
        assert_eq!(app.active_guild, Some(8001));
        assert_eq!(app.active_channel, Some(8012));
        assert!(app.state.messages(8012).next().is_some(), "demo messages present");
        assert_eq!(app.state.dm_channels().len(), 2, "demo DMs present");
        assert!(!app.relationships.is_empty(), "demo friends present");

        let mut app = chat_app();
        app.seed_demo("call");
        assert_eq!(app.voice_channel, Some(9101));
        assert!(app.call.is_some(), "demo call present");
        assert!(app.incoming_caller().is_none(), "we are in the demo call, not ringing");
    }

    #[test]
    fn cycle_guild_wraps_around_the_rail() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;

        let mut app = chat_app();
        let guild2: Guild = serde_json::from_value(serde_json::json!({
            "id": "20", "name": "Other",
            "channels": [{"id": "24", "type": 0, "name": "general", "guild_id": "20", "position": 0}],
            "members": [], "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild2)));
        app.active_guild = Some(10);
        app.cycle_guild(1);
        assert_eq!(app.active_guild, Some(20));
        app.cycle_guild(1);
        assert_eq!(app.active_guild, Some(10), "wraps forward");
        app.cycle_guild(-1);
        assert_eq!(app.active_guild, Some(20), "wraps backward");
    }

    #[test]
    fn update_banner_shows_and_dismisses() {
        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.update_available = Some(wcord_core::update::UpdateInfo {
            tag: "v9.9.9".into(),
            version: "9.9.9".into(),
            notes: String::new(),
            url: "https://example.invalid/wcord".into(),
            asset_name: "wcord-x86_64-linux".into(),
        });
        app.draw(&mut canvas);
        assert!(app.hit.update_banner.w > 0.0, "banner drawn");
        assert!(app.hit.update_install_btn.w > 0.0, "install button drawn");
        let dismiss = app.hit.update_dismiss_btn;
        app.on_click(glam::Vec2::new(dismiss.x + 5.0, dismiss.y + 5.0));
        assert!(app.update_dismissed, "Later dismisses the banner");
        app.draw(&mut canvas);
        assert_eq!(app.hit.update_banner.w, 0.0, "banner hidden after dismiss");
    }

    #[test]
    fn drafts_stay_with_their_channel() {
        let mut app = chat_app();
        app.select_channel(11);
        app.composer.set("draft in general");
        app.select_channel(14);
        assert_eq!(app.composer.text, "", "the other channel starts empty");
        app.composer.set("draft in random");
        app.select_channel(11);
        assert_eq!(app.composer.text, "draft in general");
        app.select_channel(14);
        assert_eq!(app.composer.text, "draft in random");
        // Sending clears only the active channel's draft.
        app.select_channel(11);
        app.composer.clear();
        app.select_channel(14);
        assert_eq!(app.composer.text, "draft in random");
    }

    #[test]
    fn collapsing_a_category_hides_its_channels() {
        use crate::app::{Screen, WcordApp};
        use std::sync::Arc;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;
        use wcord_core::{Config, Network};
        use yhandi_engine::ui::{TextMeasurer, UiCanvas};

        let waker: wcord_core::Waker = Arc::new(|| {});
        let network = Network::spawn(waker.clone(), "ws://127.0.0.1:1".into(), "http://127.0.0.1:1".into(), None);
        let mut app = WcordApp::new(network, test_config(), TextMeasurer::new(7.5, 9.6), waker);
        app.screen = Screen::Main;
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10",
            "name": "Guild",
            "channels": [
                {"id": "12", "type": 4, "name": "Text", "guild_id": "10", "position": 0},
                {"id": "11", "type": 0, "name": "general", "guild_id": "10", "parent_id": "12", "position": 0},
                {"id": "13", "type": 4, "name": "Voice", "guild_id": "10", "position": 1},
                {"id": "14", "type": 2, "name": "lounge", "guild_id": "10", "parent_id": "13", "position": 1}
            ],
            "members": [],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(10);
        let mut canvas = UiCanvas::new(glam::Vec2::new(1280.0, 720.0), 1.0, TextMeasurer::new(7.5, 9.6));
        app.draw(&mut canvas);
        let listed = |app: &WcordApp| -> Vec<u64> { app.hit.channel_rows.iter().map(|(id, _)| *id).collect() };
        assert!(listed(&app).contains(&11) && listed(&app).contains(&14));
        let (_, header) = app.hit.category_rows.iter().find(|(id, _)| *id == 12).cloned().expect("category row");
        app.on_click(glam::Vec2::new(header.x + 8.0, header.y + 8.0));
        // Release without dragging toggles the collapse (press only arms it).
        app.finish_category_drag(glam::Vec2::new(header.x + 8.0, header.y + 8.0));
        app.draw(&mut canvas);
        let after = listed(&app);
        assert!(!after.contains(&11), "the collapsed category's channel is hidden");
        assert!(after.contains(&14), "the other category stays open");
    }

    #[test]
    fn guild_banner_pushes_channels_down_and_dm_pill_opens_switcher() {
        use crate::app::{Screen, WcordApp};
        use std::sync::Arc;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;
        use wcord_core::{Config, Network};
        use yhandi_engine::ui::{TextMeasurer, UiCanvas};

        let waker: wcord_core::Waker = Arc::new(|| {});
        let network = Network::spawn(waker.clone(), "ws://127.0.0.1:1".into(), "http://127.0.0.1:1".into(), None);
        let mut app = WcordApp::new(network, test_config(), TextMeasurer::new(7.5, 9.6), waker);
        app.screen = Screen::Main;
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10",
            "name": "Guild",
            "banner": "abc123",
            "channels": [
                {"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}
            ],
            "members": [],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(10);
        let mut canvas = UiCanvas::new(glam::Vec2::new(1532.0, 896.0), 1.0, TextMeasurer::new(7.5, 9.6));
        app.draw(&mut canvas);
        let first_row = app.hit.channel_rows.iter().find(|(id, _)| *id == 11).expect("channel row");
        // Sidebar is 319 logical px at this width, so the banner header
        // is ~140 px tall and the first row starts below it (plus the
        // 8 px frame inset).
        assert!(first_row.1.y > 130.0, "channel starts below the banner, got y={}", first_row.1.y);
        assert_eq!(app.hit.dm_search.w, 0.0, "no DM pill inside a guild");

        app.active_guild = None;
        app.draw(&mut canvas);
        let pill = app.hit.dm_search;
        assert!(pill.w > 100.0, "DM search pill is drawn, got w={}", pill.w);
        app.on_click(glam::Vec2::new(pill.x + 10.0, pill.y + 10.0));
        assert!(app.quick_open, "the pill opens the quick switcher");
    }

    #[test]
    fn header_has_search_pill_and_icon_only_member_toggle() {
        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        let pill = app.hit.header_search;
        assert!(pill.w >= 110.0, "search pill is drawn, got w={}", pill.w);
        assert_eq!(app.hit.member_toggle.w, 30.0, "member toggle is an icon button now");
        app.on_click(glam::Vec2::new(pill.x + 8.0, pill.y + 8.0));
        assert!(app.search_open, "the pill opens search");
    }

    #[test]
    fn call_stage_mute_button_toggles_mute() {
        use wcord_core::discord::model::{Call, Channel, User};

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.state.me = Some(serde_json::from_value::<User>(serde_json::json!({"id": "9", "username": "me"})).unwrap());
        let dm: Channel = serde_json::from_value(serde_json::json!({
            "id": "30", "type": 1, "recipients": [{"id": "2", "username": "bob"}]
        }))
        .unwrap();
        app.state.insert_channel(dm);
        app.active_guild = None;
        app.active_channel = Some(30);
        app.call = Some(
            serde_json::from_value::<Call>(serde_json::json!({
                "channel_id": "30",
                "voice_states": [{"user": {"id": "2", "username": "bob"}, "session_id": "s"}]
            }))
            .unwrap(),
        );
        app.accept_call();
        app.voice_connected = true;
        app.draw(&mut canvas);

        let mic = app.hit.stage_mute;
        assert!(mic.w > 0.0, "stage mic button is drawn");
        assert!(app.hit.stage_screen.w > 0.0, "stage share button is drawn");
        app.on_click(glam::Vec2::new(mic.x + mic.w / 2.0, mic.y + mic.h / 2.0));
        assert!(app.self_mute, "stage mic mutes");
        app.on_click(glam::Vec2::new(mic.x + mic.w / 2.0, mic.y + mic.h / 2.0));
        assert!(!app.self_mute, "stage mic unmutes");
    }

    #[test]
    fn clicking_a_voice_channel_joins_and_opens_its_view() {
        use wcord_core::discord::model::{Channel, Member, VoiceState};

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let voice: Channel = serde_json::from_value(serde_json::json!({
            "id": "15", "type": 2, "name": "Lounge", "guild_id": "10", "position": 5
        }))
        .unwrap();
        let state: VoiceState = serde_json::from_value(serde_json::json!({
            "guild_id": "10", "channel_id": "15", "user_id": "2", "session_id": "s"
        }))
        .unwrap();
        let bob: Member = serde_json::from_value(serde_json::json!({
            "user": {"id": "2", "username": "bob"}, "roles": []
        }))
        .unwrap();
        app.state.insert_channel(voice.clone());
        {
            let guild = app.state.guilds.get_mut(&10).unwrap();
            guild.channels.push(voice);
            guild.voice_states.push(state);
            guild.members.push(bob);
        }
        app.draw(&mut canvas);
        let row = app.hit.channel_rows.iter().find(|(id, _)| *id == 15).map(|(_, r)| *r).expect("voice row");
        app.on_click(glam::Vec2::new(row.x + 8.0, row.y + 8.0));
        assert_eq!(app.voice_channel, Some(15), "row click joins the channel");
        assert_eq!(app.active_channel, Some(15), "and opens its voice view");

        app.draw(&mut canvas);
        let mic = app.hit.stage_mute;
        assert!(mic.w > 0.0, "stage mic is drawn in the voice view");
        app.on_click(glam::Vec2::new(mic.x + mic.w / 2.0, mic.y + mic.h / 2.0));
        assert!(app.self_mute);

        // After leaving, the view shows the Join button, which reconnects.
        app.leave_voice();
        app.draw(&mut canvas);
        let join = app.hit.voice_join;
        assert!(join.w > 0.0, "join button is drawn when not connected");
        app.on_click(glam::Vec2::new(join.x + join.w / 2.0, join.y + join.h / 2.0));
        assert_eq!(app.voice_channel, Some(15));
    }

    #[test]
    fn mark_as_read_bar_jumps_to_bottom_and_clears_the_anchor() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Message;

        let mut app = chat_app();
        let mut canvas = test_canvas();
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
        assert!(app.unread_anchor.contains_key(&11));

        app.scroll.insert(11, 100_000.0);
        app.draw(&mut canvas);
        let bar = app.hit.mark_read_bar;
        assert!(bar.w > 0.0, "bar button is drawn while scrolled up");
        app.on_click(glam::Vec2::new(bar.x + bar.w / 2.0, bar.y + bar.h / 2.0));
        assert!(!app.unread_anchor.contains_key(&11), "anchor cleared");
        assert_eq!(app.scroll.get(&11), Some(&0.0), "jumped to the newest message");
    }

    #[test]
    fn call_stage_camera_button_toggles_the_camera() {
        use wcord_core::discord::model::{Call, Channel, User};

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.state.me = Some(serde_json::from_value::<User>(serde_json::json!({"id": "9", "username": "me"})).unwrap());
        let dm: Channel = serde_json::from_value(serde_json::json!({
            "id": "30", "type": 1, "recipients": [{"id": "2", "username": "bob"}]
        }))
        .unwrap();
        app.state.insert_channel(dm);
        app.active_guild = None;
        app.active_channel = Some(30);
        app.call = Some(
            serde_json::from_value::<Call>(serde_json::json!({
                "channel_id": "30",
                "voice_states": [{"user": {"id": "2", "username": "bob"}, "session_id": "s"}]
            }))
            .unwrap(),
        );
        app.cameras = vec!["/dev/video0".into()];
        app.accept_call();
        app.voice_connected = true;
        app.draw(&mut canvas);

        let cam = app.hit.stage_camera;
        assert!(cam.w > 0.0, "stage camera button is drawn");
        app.on_click(glam::Vec2::new(cam.x + cam.w / 2.0, cam.y + cam.h / 2.0));
        assert!(app.camera_on, "camera button starts publishing");
        // Publishing the camera clears any screen-share state.
        assert!(!app.screen_sharing);
        app.on_click(glam::Vec2::new(cam.x + cam.w / 2.0, cam.y + cam.h / 2.0));
        assert!(!app.camera_on, "camera button stops publishing");
    }

    #[test]
    fn forum_create_flow_posts_and_opens_posts() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10",
            "name": "Guild",
            "channels": [
                {"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0},
                {"id": "20", "type": 15, "name": "help-forum", "guild_id": "10", "position": 1},
                {"id": "21", "type": 11, "name": "How do I compile?", "guild_id": "10", "parent_id": "20", "owner_id": "1", "message_count": 3, "last_message_id": "300", "thread_metadata": {"archived": false, "locked": false, "auto_archive_duration": 60}}
            ],
            "members": [{"user": {"id": "1", "username": "alice"}}],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(10);
        app.select_channel(20);

        // Clicking a post opens its thread.
        app.draw(&mut canvas);
        let row = app.hit.forum_post_rows.iter().find(|(id, _)| *id == 21).map(|(_, r)| *r).expect("post row");
        app.on_click(glam::Vec2::new(row.x + 10.0, row.y + 10.0));
        assert_eq!(app.active_channel, Some(21), "post row opens the thread");

        // Back in the forum: Create Post arms compose mode; sending
        // publishes with the title taken from the title field.
        app.select_channel(20);
        app.draw(&mut canvas);
        let btn = app.hit.forum_create_button;
        assert!(btn.w > 0.0, "create post button drawn");
        app.on_click(glam::Vec2::new(btn.x + btn.w / 2.0, btn.y + btn.h / 2.0));
        assert!(app.forum_create && app.forum_title_focus);
        app.forum_title.set("How do I compile?");
        app.composer.set("asking for a friend");
        app.send_composer();
        assert!(!app.forum_create, "compose mode closes after sending");
        assert!(app.forum_title.is_empty() && app.composer.is_empty());
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::CreateForumPost { channel_id: 20 })),
            "a forum post request is pending"
        );
    }

    #[test]
    fn forum_tags_filter_toggle_and_apply_on_post() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10",
            "name": "Guild",
            "channels": [
                {"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0},
                {"id": "20", "type": 15, "name": "help-forum", "guild_id": "10", "position": 1,
                 "available_tags": [
                     {"id": "101", "name": "Question"},
                     {"id": "102", "name": "Announcement", "moderated": true},
                     {"id": "103", "name": "Archived", "available": false}
                 ]}
            ],
            "members": [{"user": {"id": "1", "username": "alice"}}],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(10);
        app.select_channel(20);

        // Open compose mode; only the plain available tag is offered
        // (moderated needs MANAGE_THREADS, archived is unavailable).
        app.draw(&mut canvas);
        let btn = app.hit.forum_create_button;
        app.on_click(glam::Vec2::new(btn.x + btn.w / 2.0, btn.y + btn.h / 2.0));
        assert!(app.forum_create);
        assert_eq!(app.forum_visible_tags(20).len(), 1);
        assert_eq!(app.forum_visible_tags(20)[0].name, "Question");

        app.draw(&mut canvas);
        let text: String = canvas
            .texts
            .iter()
            .flat_map(|c| c.spans.iter().map(|s| s.text.clone()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Question"), "tag chip drawn:\n{text}");
        assert!(!text.contains("Announcement"), "moderated tag hidden without MANAGE_THREADS");
        let chip_ids: Vec<u64> = app.hit.forum_tag_chips.iter().map(|(id, _)| *id).collect();
        assert_eq!(chip_ids, vec![101]);

        // Click toggles the selection; clicking again clears it.
        let chip = app.hit.forum_tag_chips[0].1;
        app.on_click(glam::Vec2::new(chip.x + 5.0, chip.y + 5.0));
        assert_eq!(app.forum_tags, vec![101]);
        app.on_click(glam::Vec2::new(chip.x + 5.0, chip.y + 5.0));
        assert!(app.forum_tags.is_empty());
        app.on_click(glam::Vec2::new(chip.x + 5.0, chip.y + 5.0));
        assert_eq!(app.forum_tags, vec![101]);

        // Sending consumes the selection into the post request.
        app.forum_title.set("Tagged question");
        app.composer.set("body text");
        app.send_composer();
        assert!(app.forum_tags.is_empty(), "tags are taken by the send");
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::CreateForumPost { channel_id: 20 })),
            "tagged forum post request pending"
        );
    }

    #[test]
    fn incoming_call_toasts_and_own_call_does_not() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Call, Channel, User};

        std::env::set_var("WCORD_NO_NOTIFY", "1");
        let mut app = chat_app();
        app.state.me = Some(serde_json::from_value::<User>(serde_json::json!({"id": "9", "username": "me"})).unwrap());
        let dm: Channel = serde_json::from_value(serde_json::json!({
            "id": "30", "type": 1, "recipients": [{"id": "2", "username": "bob"}]
        }))
        .unwrap();
        app.state.insert_channel(dm);
        let call: Call = serde_json::from_value(serde_json::json!({
            "channel_id": "30",
            "voice_states": [{"user": {"id": "2", "username": "bob"}, "session_id": "s"}]
        }))
        .unwrap();
        app.handle_gateway(GatewayEvent::CallCreate(Box::new(call)));
        let toast = app.toast.as_ref().expect("incoming call toasts").text.clone();
        assert!(toast.contains("bob is calling"), "{toast}");

        // Accepting (joining) and a fresh create for a call we are
        // already in must not ring again.
        app.voice_channel = Some(30);
        app.toast = None;
        let own: Call = serde_json::from_value(serde_json::json!({
            "channel_id": "30",
            "voice_states": [
                {"user": {"id": "2", "username": "bob"}, "session_id": "s"},
                {"user": {"id": "9", "username": "me"}, "session_id": "s2"}
            ]
        }))
        .unwrap();
        app.handle_gateway(GatewayEvent::CallCreate(Box::new(own)));
        assert!(app.toast.is_none(), "no ring for a call we are already in");
    }

    #[test]
    fn dm_row_context_menu_marks_read_and_closes_the_dm() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Channel, Message};

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let dm: Channel = serde_json::from_value(serde_json::json!({
            "id": "30", "type": 1, "recipients": [{"id": "2", "username": "bob"}]
        }))
        .unwrap();
        app.state.insert_channel(dm);
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "40", "channel_id": "30", "content": "ping",
            "author": {"id": "2", "username": "bob"},
            "timestamp": "2026-12-08T15:52:20.123000+00:00"
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
        assert_eq!(app.state.unread(30), 1);

        app.active_guild = None;
        app.draw(&mut canvas);
        let row = app.hit.channel_rows.iter().find(|(id, _)| *id == 30).map(|(_, r)| *r).expect("dm row");
        app.on_right_click(glam::Vec2::new(row.x + 20.0, row.y + 10.0));
        let menu = app.context_menu.clone().expect("context menu");
        let labels: Vec<&str> = menu.entries.iter().map(|e| e.label.as_str()).collect();
        assert!(labels.contains(&"Mark as read"), "{labels:?}");
        assert!(labels.contains(&"View profile"), "{labels:?}");
        assert!(labels.contains(&"Close DM"), "{labels:?}");

        app.draw(&mut canvas);
        let click_label = |app: &mut crate::app::WcordApp, menu: &crate::app::ContextMenu, label: &str| {
            let (_, row) = app
                .hit
                .context_rows
                .iter()
                .find(|(index, _)| menu.entries.get(*index).map(|e| e.label == label).unwrap_or(false))
                .cloned()
                .expect("menu row");
            app.on_click(glam::Vec2::new(row.x + 8.0, row.y + 8.0));
        };
        click_label(&mut app, &menu, "Mark as read");
        assert_eq!(app.state.unread(30), 0, "mark as read clears the badge");

        app.on_right_click(glam::Vec2::new(row.x + 20.0, row.y + 10.0));
        let menu = app.context_menu.clone().expect("context menu again");
        app.draw(&mut canvas);
        click_label(&mut app, &menu, "Close DM");
        assert!(app.state.channel(30).is_none(), "DM removed from state");
        assert!(!app.state.dm_channels().contains(&30), "DM gone from the sidebar list");
    }

    #[test]
    fn member_menu_volume_slider_sets_user_volume() {
        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        let (user, row) = app.hit.member_rows.first().cloned().expect("member row");
        app.on_right_click(glam::Vec2::new(row.x + 10.0, row.y + 10.0));
        let menu = app.context_menu.clone().expect("member context menu");
        assert!(
            menu.entries.iter().any(|e| e.label == "User volume"),
            "volume slider entry present"
        );
        app.draw(&mut canvas);
        let (slider_user, track) = app.hit.context_slider.expect("slider drawn");
        assert_eq!(slider_user, user);
        // Press at 75% of the track: volume 1.5, drag starts, menu stays.
        app.on_click(glam::Vec2::new(track.x + track.w * 0.75, track.y + track.h / 2.0));
        assert_eq!(app.user_volume(user), 1.5);
        assert_eq!(app.volume_drag_user, Some(user));
        assert!(app.context_menu.is_some(), "menu stays open while sliding");
        // Pressing at the far left mutes that user.
        app.on_click(glam::Vec2::new(track.x, track.y + track.h / 2.0));
        assert_eq!(app.user_volume(user), 0.0);
    }

    #[test]
    fn clicking_a_reply_preview_jumps_to_the_original() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Message;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "21", "channel_id": "11", "content": "answering you",
            "author": {"id": "1", "username": "alice"},
            "timestamp": "2026-12-08T15:52:20.123000+00:00",
            "referenced_message": {
                "id": "20", "channel_id": "11", "content": "menu me",
                "author": {"id": "1", "username": "alice"},
                "timestamp": "2026-12-08T15:51:20.123000+00:00"
            },
            "message_reference": {"message_id": "20", "channel_id": "11"}
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
        app.draw(&mut canvas);
        let (_, _, rect) = app
            .hit
            .reply_jumps
            .iter()
            .find(|(c, m, _)| *c == 11 && *m == 20)
            .cloned()
            .expect("reply jump target");
        app.on_click(glam::Vec2::new(rect.x + 10.0, rect.y + 8.0));
        assert_eq!(app.pending_jump, Some((11, 20)));
    }

    #[test]
    fn saving_a_profile_note_updates_the_relationship() {
        use crate::app::Pending;
        use wcord_core::discord::model::{Relationship, User};

        let mut app = chat_app();
        let user: User = serde_json::from_value(serde_json::json!({"id": "2", "username": "bob"})).unwrap();
        app.relationships.push(Relationship {
            id: 2,
            kind: 1,
            user,
            nickname: None,
            note: Some("old note".into()),
        });
        app.open_profile(2);
        {
            let view = app.profile.as_mut().unwrap();
            assert_eq!(view.note.text, "old note", "note seeded from the relationship");
            view.note.set("new note");
        }
        app.save_profile_note();
        assert_eq!(
            app.relationships.iter().find(|r| r.id == 2).and_then(|r| r.note.as_deref()),
            Some("new note")
        );
        assert!(app.pending.values().any(|p| matches!(p, Pending::Profile { user_id: 2 })));
    }

    #[test]
    fn server_settings_channel_edit_saves_name_topic_and_slowmode() {
        use crate::app::{Pending, ServerSettingsAction, ServerSettingsTab};

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.open_server_settings(10);
        app.draw(&mut canvas);
        let (_, tab) = app
            .hit
            .server_settings_tabs
            .iter()
            .find(|(t, _)| *t == ServerSettingsTab::Channels)
            .cloned()
            .expect("channels tab");
        app.on_click(glam::Vec2::new(tab.x + 8.0, tab.y + 8.0));
        app.draw(&mut canvas);
        let (_, edit_rect) = app
            .hit
            .server_settings_rows
            .iter()
            .find(|(action, _)| matches!(action, ServerSettingsAction::EditChannel(11)))
            .cloned()
            .expect("edit button for general");
        app.on_click(glam::Vec2::new(edit_rect.x + 8.0, edit_rect.y + 8.0));
        {
            let settings = app.server_settings.as_ref().unwrap();
            assert_eq!(settings.editing_channel, Some(11));
            assert_eq!(settings.edit_name.text, "general");
        }
        app.draw(&mut canvas);
        // Open the permissions section and allow Send Messages for
        // @everyone (the default selected role).
        let (_, toggle_rect) = app
            .hit
            .server_settings_rows
            .iter()
            .find(|(action, _)| matches!(action, ServerSettingsAction::ToggleOverwrites))
            .cloned()
            .expect("permissions toggle row");
        app.on_click(glam::Vec2::new(toggle_rect.x + 8.0, toggle_rect.y + 8.0));
        assert!(app.server_settings.as_ref().unwrap().edit_overwrites_open);
        app.draw(&mut canvas);
        let (_, allow_rect) = app
            .hit
            .server_settings_rows
            .iter()
            .find(|(action, _)| matches!(action, ServerSettingsAction::ToggleOverwriteAllow(wcord_core::discord::model::PERM_SEND_MESSAGES)))
            .cloned()
            .expect("allow send toggle");
        app.on_click(glam::Vec2::new(allow_rect.x + 8.0, allow_rect.y + 8.0));
        let entry = app
            .server_settings
            .as_ref()
            .unwrap()
            .edit_overwrites
            .iter()
            .find(|ow| ow.kind == 0 && ow.id == 10)
            .cloned()
            .expect("@everyone overwrite entry");
        assert_ne!(entry.allow & wcord_core::discord::model::PERM_SEND_MESSAGES, 0);

        {
            let settings = app.server_settings.as_mut().unwrap();
            settings.edit_topic.set("the topic");
            settings.edit_rate.set("15");
        }
        app.save_channel_edit();
        let channel = app.state.channel(11).unwrap();
        assert_eq!(channel.topic.as_deref(), Some("the topic"));
        assert_eq!(channel.rate_limit_per_user, 15);
        assert!(
            channel
                .permission_overwrites
                .iter()
                .any(|ow| ow.id == 10 && ow.allow & wcord_core::discord::model::PERM_SEND_MESSAGES != 0),
            "overwrite saved onto the channel: {:?}",
            channel.permission_overwrites
        );
        assert!(app.pending.values().any(|p| matches!(p, Pending::Server)));
        assert_eq!(app.server_settings.as_ref().and_then(|s| s.editing_channel), None);
    }

    #[test]
    fn avatar_opens_status_menu_and_pick_sets_presence() {
        use wcord_core::discord::model::User;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.state.me = Some(serde_json::from_value::<User>(serde_json::json!({"id": "9", "username": "me"})).unwrap());
        app.draw(&mut canvas);
        let avatar = app.hit.own_avatar;
        assert!(avatar.w > 0.0, "own avatar hitbox drawn");
        app.on_click(glam::Vec2::new(avatar.x + avatar.w / 2.0, avatar.y + avatar.h / 2.0));
        assert!(app.status_menu, "avatar click opens the status menu");
        app.draw(&mut canvas);
        let labels: Vec<&str> = app.hit.status_rows.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(labels, vec!["online", "idle", "dnd", "invisible"]);
        let (_, dnd_row) = app.hit.status_rows.iter().find(|(s, _)| s == "dnd").cloned().unwrap();
        app.on_click(glam::Vec2::new(dnd_row.x + 10.0, dnd_row.y + 10.0));
        assert_eq!(app.config.status, "dnd");
        assert!(!app.status_menu, "picking closes the menu");

        // Switch Accounts row opens Settings -> Account.
        app.on_click(glam::Vec2::new(avatar.x + avatar.w / 2.0, avatar.y + avatar.h / 2.0));
        assert!(app.status_menu, "menu reopens");
        app.draw(&mut canvas);
        let switch_row = app.hit.status_switch_row;
        assert!(switch_row.w > 0.0, "switch accounts row drawn");
        app.on_click(glam::Vec2::new(switch_row.x + 10.0, switch_row.y + 10.0));
        assert_eq!(app.screen, crate::app::Screen::Settings);
        assert_eq!(app.settings_tab, crate::app::SettingsTab::Account);
        assert!(!app.status_menu);

        // Edit Profile row opens the own-profile popout (user 9 = me).
        app.screen = crate::app::Screen::Main;
        app.on_click(glam::Vec2::new(avatar.x + avatar.w / 2.0, avatar.y + avatar.h / 2.0));
        app.draw(&mut canvas);
        let profile_row = app.hit.status_profile_row;
        assert!(profile_row.w > 0.0, "edit profile row drawn");
        app.on_click(glam::Vec2::new(profile_row.x + 10.0, profile_row.y + 10.0));
        assert!(!app.status_menu);
        assert_eq!(app.profile.as_ref().map(|p| p.user_id), Some(9), "own profile opened");
    }

    #[test]
    fn roles_tab_edits_role_color_and_permissions() {
        use crate::app::{Pending, ServerSettingsAction, ServerSettingsTab};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, PERM_ADMINISTRATOR};

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10",
            "name": "Guild",
            "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}],
            "members": [{"user": {"id": "1", "username": "alice"}}],
            "roles": [
                {"id": "10", "name": "@everyone", "position": 0, "permissions": "1048576"},
                {"id": "13", "name": "mods", "color": 3447003, "position": 3, "permissions": "0"}
            ]
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(10);
        app.open_server_settings(10);
        app.draw(&mut canvas);
        let (_, tab) = app
            .hit
            .server_settings_tabs
            .iter()
            .find(|(t, _)| *t == ServerSettingsTab::Roles)
            .cloned()
            .expect("roles tab");
        app.on_click(glam::Vec2::new(tab.x + 8.0, tab.y + 8.0));
        app.draw(&mut canvas);
        let (_, edit_rect) = app
            .hit
            .server_settings_rows
            .iter()
            .find(|(action, _)| matches!(action, ServerSettingsAction::EditRole(13)))
            .cloned()
            .expect("edit button for mods role");
        app.on_click(glam::Vec2::new(edit_rect.x + 8.0, edit_rect.y + 8.0));
        {
            let settings = app.server_settings.as_ref().unwrap();
            assert_eq!(settings.editing_role, Some(13));
            assert_eq!(settings.role_name.text, "mods");
            assert_eq!(settings.role_perms, 0);
        }
        app.draw(&mut canvas);
        // Toggle Administrator on, recolor, save.
        let (_, perm_rect) = app
            .hit
            .server_settings_rows
            .iter()
            .find(|(action, _)| matches!(action, ServerSettingsAction::ToggleRolePerm(PERM_ADMINISTRATOR)))
            .cloned()
            .expect("administrator toggle");
        app.on_click(glam::Vec2::new(perm_rect.x + 8.0, perm_rect.y + 8.0));
        assert_ne!(app.server_settings.as_ref().unwrap().role_perms & PERM_ADMINISTRATOR, 0);
        app.server_settings.as_mut().unwrap().role_color.set("#FF0000");
        app.save_role();
        let role = app.state.guilds.get(&10).unwrap().roles.iter().find(|r| r.id == 13).unwrap();
        assert_eq!(role.color, 0xFF0000);
        assert_ne!(role.permissions & PERM_ADMINISTRATOR, 0);
        assert!(app.pending.values().any(|p| matches!(p, Pending::Server)));
        assert_eq!(app.server_settings.as_ref().and_then(|s| s.editing_role), None);
    }

    #[test]
    fn profile_role_pills_toggle_assignment_for_managers() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, User, UserProfile};

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.state.me = Some(serde_json::from_value::<User>(serde_json::json!({"id": "9", "username": "me"})).unwrap());
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10",
            "name": "Guild",
            "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}],
            "members": [
                {"user": {"id": "9", "username": "me"}, "roles": ["14"]},
                {"user": {"id": "2", "username": "bob"}, "roles": ["13"]}
            ],
            "roles": [
                {"id": "10", "name": "@everyone", "position": 0, "permissions": "1048576"},
                {"id": "13", "name": "mods", "color": 3447003, "position": 3, "permissions": "0"},
                {"id": "14", "name": "admins", "color": 16711680, "position": 10, "permissions": "8"},
                {"id": "15", "name": "helpers", "color": 65280, "position": 2, "permissions": "0"},
                {"id": "16", "name": "botrole", "color": 255, "position": 9, "permissions": "0", "managed": true}
            ],
            "owner_id": "9"
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(10);
        let profile: UserProfile = serde_json::from_value(serde_json::json!({
            "user": {"id": "2", "username": "bob"},
            "user_profile": {},
            "guild_member": {"user": {"id": "2", "username": "bob"}, "roles": ["13"], "joined_at": "2026-01-02T03:04:05+00:00"}
        }))
        .unwrap();
        app.profile = Some(crate::app::ProfileView {
            user_id: 2,
            loading: false,
            data: Some(profile),
            ..Default::default()
        });
        app.draw(&mut canvas);
        let pill_ids: Vec<u64> = app.hit.profile_role_pills.iter().map(|(id, _)| *id).collect();
        assert!(pill_ids.contains(&13) && pill_ids.contains(&15), "assignable roles listed: {pill_ids:?}");
        assert!(!pill_ids.contains(&16), "managed roles are not assignable");
        assert!(!pill_ids.contains(&10), "@everyone is never assignable");

        // Grant helpers (15), then revoke mods (13).
        let (_, grant_rect) = app.hit.profile_role_pills.iter().find(|(id, _)| *id == 15).cloned().unwrap();
        app.on_click(glam::Vec2::new(grant_rect.x + 8.0, grant_rect.y + 8.0));
        let bob_roles: Vec<u64> = app
            .state
            .guilds
            .get(&10)
            .unwrap()
            .members
            .iter()
            .find(|mem| mem.user.as_ref().map(|u| u.id) == Some(2))
            .unwrap()
            .roles
            .clone();
        assert!(bob_roles.contains(&15), "helpers granted optimistically: {bob_roles:?}");

        app.draw(&mut canvas);
        let (_, revoke_rect) = app.hit.profile_role_pills.iter().find(|(id, _)| *id == 13).cloned().unwrap();
        app.on_click(glam::Vec2::new(revoke_rect.x + 8.0, revoke_rect.y + 8.0));
        let bob_roles: Vec<u64> = app
            .state
            .guilds
            .get(&10)
            .unwrap()
            .members
            .iter()
            .find(|mem| mem.user.as_ref().map(|u| u.id) == Some(2))
            .unwrap()
            .roles
            .clone();
        assert!(!bob_roles.contains(&13), "mods revoked: {bob_roles:?}");
    }

    #[test]
    fn member_menu_kick_confirms_then_removes() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, User};

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.state.me = Some(serde_json::from_value::<User>(serde_json::json!({"id": "9", "username": "me"})).unwrap());
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10",
            "name": "Guild",
            "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}],
            "members": [
                {"user": {"id": "9", "username": "me"}, "roles": ["14"]},
                {"user": {"id": "2", "username": "bob"}, "roles": ["13"]},
                {"user": {"id": "3", "username": "carol"}, "roles": ["14"]},
                {"user": {"id": "5", "username": "owner"}, "roles": []}
            ],
            "roles": [
                {"id": "10", "name": "@everyone", "position": 0, "permissions": "1048576"},
                {"id": "13", "name": "mods", "position": 3, "permissions": "0"},
                {"id": "14", "name": "admins", "position": 10, "permissions": "8"}
            ],
            "owner_id": "5"
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(10);

        // Power checks: bob (below us) kickable; carol (equal) and the
        // owner are not.
        assert_eq!(app.moderation_power(10, 2), (true, true, true));
        assert_eq!(app.moderation_power(10, 3), (false, false, false));
        assert_eq!(app.moderation_power(10, 5), (false, false, false));
        assert_eq!(app.moderation_power(10, 9), (false, false, false));

        // Timeout flow: pick a duration from the submenu, then remove it.
        app.draw(&mut canvas);
        let (_, bob_row) = app.hit.member_rows.iter().find(|(id, _)| *id == 2).cloned().expect("bob row");
        let pick_label = |app: &mut crate::app::WcordApp, menu: &crate::app::ContextMenu, label: &str| {
            let (_, row) = app
                .hit
                .context_rows
                .iter()
                .find(|(index, _)| menu.entries.get(*index).map(|e| e.label == label).unwrap_or(false))
                .cloned()
                .expect("menu row");
            app.on_click(glam::Vec2::new(row.x + 8.0, row.y + 8.0));
        };
        app.on_right_click(glam::Vec2::new(bob_row.x + 10.0, bob_row.y + 10.0));
        let menu = app.context_menu.clone().expect("member menu");
        app.draw(&mut canvas);
        pick_label(&mut app, &menu, "Timeout bob");
        let durations = app.context_menu.clone().expect("duration menu");
        let duration_labels: Vec<String> = durations.entries.iter().map(|e| e.label.clone()).collect();
        assert!(duration_labels.iter().any(|l| l == "Timeout for 5 minutes"), "{duration_labels:?}");
        app.draw(&mut canvas);
        pick_label(&mut app, &durations, "Timeout for 5 minutes");
        assert!(app.is_timed_out(10, 2), "bob is timed out");

        app.on_right_click(glam::Vec2::new(bob_row.x + 10.0, bob_row.y + 10.0));
        let menu = app.context_menu.clone().expect("member menu again");
        app.draw(&mut canvas);
        pick_label(&mut app, &menu, "Timeout bob");
        let durations = app.context_menu.clone().expect("duration menu again");
        assert!(
            durations.entries.iter().any(|e| e.label == "Remove timeout"),
            "timed-out member offers removal"
        );
        app.draw(&mut canvas);
        pick_label(&mut app, &durations, "Remove timeout");
        assert!(!app.is_timed_out(10, 2), "timeout removed");

        app.draw(&mut canvas);
        let (_, row) = app.hit.member_rows.iter().find(|(id, _)| *id == 2).cloned().expect("bob row");
        app.on_right_click(glam::Vec2::new(row.x + 10.0, row.y + 10.0));
        let menu = app.context_menu.clone().expect("member menu");
        let labels: Vec<String> = menu.entries.iter().map(|e| e.label.clone()).collect();
        assert!(labels.iter().any(|l| l == "Kick bob"), "{labels:?}");
        assert!(labels.iter().any(|l| l == "Ban bob"), "{labels:?}");

        // Picking Kick swaps the menu for a confirmation.
        app.draw(&mut canvas);
        let pick = |app: &mut crate::app::WcordApp, menu: &crate::app::ContextMenu, label: &str| {
            let (_, row) = app
                .hit
                .context_rows
                .iter()
                .find(|(index, _)| menu.entries.get(*index).map(|e| e.label == label).unwrap_or(false))
                .cloned()
                .expect("menu row");
            app.on_click(glam::Vec2::new(row.x + 8.0, row.y + 8.0));
        };
        pick(&mut app, &menu, "Kick bob");
        let confirm_menu = app.context_menu.clone().expect("confirm menu replaces the first");
        let confirm_labels: Vec<String> = confirm_menu.entries.iter().map(|e| e.label.clone()).collect();
        assert!(confirm_labels.iter().any(|l| l.contains("Confirm")), "{confirm_labels:?}");
        assert!(
            app.state.guilds.get(&10).unwrap().members.iter().any(|mem| mem.user.as_ref().map(|u| u.id) == Some(2)),
            "not kicked until confirmed"
        );

        app.draw(&mut canvas);
        pick(&mut app, &confirm_menu, &confirm_labels[0].clone());
        assert!(
            !app.state.guilds.get(&10).unwrap().members.iter().any(|mem| mem.user.as_ref().map(|u| u.id) == Some(2)),
            "bob removed after confirm"
        );
    }

    #[test]
    fn custom_status_row_opens_editor_and_enter_saves() {
        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        let avatar = app.hit.own_avatar;
        app.on_click(glam::Vec2::new(avatar.x + avatar.w / 2.0, avatar.y + avatar.h / 2.0));
        assert!(app.status_menu);
        app.draw(&mut canvas);
        let crow = app.hit.status_custom_row;
        assert!(crow.w > 0.0, "custom status row drawn");
        app.on_click(glam::Vec2::new(crow.x + 10.0, crow.y + 10.0));
        assert!(app.status_custom_focus, "row click focuses the editor");
        app.status_custom_input.set("shipping wcord");
        app.set_custom_status(&app.status_custom_input.text.clone());
        assert_eq!(app.config.custom_status, "shipping wcord");
        assert!(!app.status_custom_focus);
        // Clearing with empty text removes it again.
        app.set_custom_status("");
        assert!(app.config.custom_status.is_empty());
    }

    #[test]
    fn clicking_a_custom_emoji_cell_inserts_its_markup() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10",
            "name": "Guild",
            "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}],
            "members": [{"user": {"id": "1", "username": "alice"}}],
            "emojis": [{"id": "124", "name": "cat"}],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(10);
        app.active_channel = Some(11);
        app.emoji_picker = Some(crate::app::EmojiPicker {
            target: None,
            anchor: crate::app::Rect::new(100.0, 600.0, 300.0, 40.0),
            ..Default::default()
        });
        app.draw(&mut canvas);
        let (_, rect) = app
            .hit
            .emoji_cells
            .iter()
            .find(|(s, _)| s == "<:cat:124>")
            .cloned()
            .expect("cat cell");
        app.on_click(glam::Vec2::new(rect.x + 10.0, rect.y + 10.0));
        assert_eq!(app.composer.text, "<:cat:124>");
        assert!(app.emoji_picker.is_none());
    }

    #[test]
    fn profile_nickname_editing_is_permission_gated_and_saves() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, User, UserProfile};

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.state.me = Some(serde_json::from_value::<User>(serde_json::json!({"id": "9", "username": "me"})).unwrap());
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10",
            "name": "Guild",
            "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}],
            "members": [
                {"user": {"id": "9", "username": "me"}, "roles": ["14"]},
                {"user": {"id": "2", "username": "bob"}, "roles": ["13"]},
                {"user": {"id": "3", "username": "carol"}, "roles": ["14"]}
            ],
            "roles": [
                {"id": "10", "name": "@everyone", "position": 0, "permissions": "1048576"},
                {"id": "13", "name": "mods", "position": 3, "permissions": "0"},
                {"id": "14", "name": "admins", "position": 10, "permissions": "8"}
            ]
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(10);

        assert!(app.can_edit_nickname(2), "admin may nick a junior member");
        assert!(!app.can_edit_nickname(3), "equal-position admin is off limits");
        assert!(app.can_edit_nickname(9), "own nickname editable with admin");

        app.open_profile(2);
        let profile: UserProfile = serde_json::from_value(serde_json::json!({
            "user": {"id": "2", "username": "bob"},
            "user_profile": {},
            "guild_member": {"user": {"id": "2", "username": "bob"}, "roles": ["13"], "nick": "Bobby"}
        }))
        .unwrap();
        app.profile.as_mut().unwrap().data = Some(profile);
        app.draw(&mut canvas);
        let field = app.hit.profile_nick_field;
        assert!(field.w > 0.0, "nickname field drawn for managers");
        app.on_click(glam::Vec2::new(field.x + 10.0, field.y + 10.0));
        assert!(app.profile.as_ref().unwrap().nick_focus);
        app.profile.as_mut().unwrap().nick.set("Robert");
        app.save_nickname();
        let nick = app
            .state
            .guilds
            .get(&10)
            .unwrap()
            .members
            .iter()
            .find(|mem| mem.user.as_ref().map(|u| u.id) == Some(2))
            .and_then(|mem| mem.nick.as_deref());
        assert_eq!(nick, Some("Robert"));
        assert!(app.pending.values().any(|p| matches!(p, Pending::Profile { user_id: 2 })));
    }

    #[test]
    fn poll_compose_sends_and_voting_moves_the_vote() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Message;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        // Compose a poll through the same path Enter uses.
        app.toggle_poll_compose();
        assert!(app.poll_compose && app.poll_focus == 1);
        app.poll_question.set("Best editor?");
        app.poll_answers[0].set("wcord");
        app.poll_answers[1].set("something else");
        app.send_composer();
        assert!(!app.poll_compose, "compose closes after sending");
        let local = app
            .state
            .messages(11)
            .filter(|m| m.poll.is_some())
            .last()
            .expect("optimistic poll message");
        let poll_id = local.id;
        assert_eq!(local.poll.as_ref().unwrap().answers.len(), 2);

        // The server echo lands with results; voting moves our vote.
        let echo: Message = serde_json::from_value(serde_json::json!({
            "id": poll_id.to_string(),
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
        // Simulate the server echo landing on the optimistic message.
        if let Some(local) = app
            .state
            .messages
            .get_mut(&11)
            .and_then(|queue| queue.iter_mut().find(|m| m.id == poll_id))
        {
            local.poll = echo.poll.clone();
            local.pending = false;
        }
        app.vote_poll(11, poll_id, 2);
        let poll = app.state.messages(11).find(|m| m.id == poll_id).unwrap().poll.clone().unwrap();
        let counts = &poll.results.unwrap().answer_counts;
        let c1 = counts.iter().find(|c| c.id == 1).unwrap();
        let c2 = counts.iter().find(|c| c.id == 2).unwrap();
        assert_eq!((c1.count, c1.me_voted), (2, false), "vote moved off answer 1");
        assert_eq!((c2.count, c2.me_voted), (2, true), "vote landed on answer 2");
    }

    #[test]
    fn soundboard_row_click_sends_the_sound() {
        use crate::app::{Pending, SoundboardPicker};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10",
            "name": "Guild",
            "channels": [
                {"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0},
                {"id": "15", "type": 2, "name": "Lounge", "guild_id": "10", "position": 1}
            ],
            "members": [{"user": {"id": "1", "username": "alice"}}],
            "soundboard_sounds": [{"sound_id": "55", "name": "airhorn"}],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(10);
        app.voice_channel = Some(15);
        app.voice_connected = true;
        app.soundboard_picker = Some(SoundboardPicker {
            anchor: crate::app::Rect::new(600.0, 600.0, 48.0, 40.0),
            ..Default::default()
        });
        app.draw(&mut canvas);
        let (_, row) = app.hit.soundboard_rows.iter().find(|(id, _)| *id == 55).cloned().expect("airhorn row");
        app.on_click(glam::Vec2::new(row.x + 10.0, row.y + 10.0));
        assert!(app.soundboard_picker.is_none(), "picker closes after sending");
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::Server)),
            "soundboard request queued"
        );
    }

    #[test]
    fn soundboard_picker_keyboard_navigation_chooses_sound() {
        use crate::app::{Pending, SoundboardPicker};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;

        let mut app = chat_app();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10", "name": "Guild",
            "channels": [
                {"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0},
                {"id": "15", "type": 2, "name": "Lounge", "guild_id": "10", "position": 1}
            ],
            "members": [{"user": {"id": "1", "username": "alice"}}],
            "soundboard_sounds": [
                {"sound_id": "55", "name": "airhorn"},
                {"sound_id": "56", "name": "bell"}
            ],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(10);
        app.voice_channel = Some(15);
        app.voice_connected = true;
        app.soundboard_picker = Some(SoundboardPicker {
            anchor: crate::app::Rect::new(600.0, 600.0, 48.0, 40.0),
            ..Default::default()
        });
        assert_eq!(app.soundboard_chosen_id(), None);
        app.soundboard_move_selection(1);
        let chosen = app.soundboard_chosen_id().expect("second sound under cursor");
        assert_eq!(chosen, 56);
        app.send_soundboard(chosen);
        assert!(app.soundboard_picker.is_none());
        assert!(app.pending.values().any(|p| matches!(p, Pending::Server)));
    }

    #[test]
    fn group_dm_rename_from_context_menu_saves() {
        use wcord_core::discord::model::Channel;

        let mut app = chat_app();
        let mut canvas = test_canvas();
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
        app.active_guild = None;
        app.draw(&mut canvas);
        let row = app.hit.channel_rows.iter().find(|(id, _)| *id == 31).map(|(_, r)| *r).expect("group dm row");
        app.on_right_click(glam::Vec2::new(row.x + 20.0, row.y + 10.0));
        let menu = app.context_menu.clone().expect("dm menu");
        assert!(menu.entries.iter().any(|e| e.label == "Rename group"), "rename entry present");
        app.draw(&mut canvas);
        let (_, rename_row) = app
            .hit
            .context_rows
            .iter()
            .find(|(index, _)| menu.entries.get(*index).map(|e| e.label == "Rename group").unwrap_or(false))
            .cloned()
            .expect("rename row");
        app.on_click(glam::Vec2::new(rename_row.x + 8.0, rename_row.y + 8.0));
        assert!(app.rename_dm.is_some(), "rename modal opens");
        app.draw(&mut canvas);
        assert!(app.hit.rename_panel.w > 0.0 && app.hit.rename_save.w > 0.0);
        app.rename_dm.as_mut().unwrap().1.set("the squad");
        let save = app.hit.rename_save;
        app.on_click(glam::Vec2::new(save.x + 10.0, save.y + 10.0));
        assert!(app.rename_dm.is_none(), "modal closes after save");
        assert_eq!(app.state.channel(31).and_then(|c| c.name.as_deref()), Some("the squad"));
    }

    #[test]
    fn forward_picker_lists_destinations_and_sends() {
        use crate::app::Pending;
        use wcord_core::discord::model::Channel;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let dm: Channel = serde_json::from_value(serde_json::json!({
            "id": "30", "type": 1, "recipients": [{"id": "2", "username": "bob"}]
        }))
        .unwrap();
        app.state.insert_channel(dm);
        // Message 20 exists in channel 11 from chat_app.
        app.begin_forward(11, 20);
        app.draw(&mut canvas);
        let dests: Vec<u64> = app.hit.forward_rows.iter().map(|(id, _)| *id).collect();
        assert!(dests.contains(&11), "source guild channel listed: {dests:?}");
        assert!(dests.contains(&30), "DM listed: {dests:?}");
        let (_, dm_row) = app.hit.forward_rows.iter().find(|(id, _)| *id == 30).cloned().unwrap();
        app.on_click(glam::Vec2::new(dm_row.x + 10.0, dm_row.y + 10.0));
        assert!(app.forward_picker.is_none(), "picker closes after sending");
        assert!(app.pending.values().any(|p| matches!(p, Pending::Server)), "forward request queued");
    }

    #[test]
    fn screen_picker_fps_buttons_set_share_fps() {
        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.screen_picker = Some(Vec::new());
        app.draw(&mut canvas);
        assert!(app.hit.share_fps60.w > 0.0, "fps buttons drawn");
        let btn = app.hit.share_fps60;
        app.on_click(glam::Vec2::new(btn.x + 10.0, btn.y + 10.0));
        assert_eq!(app.config.share_fps, 60);
        assert!(app.screen_picker.is_some(), "picker stays open");
        let btn30 = app.hit.share_fps30;
        app.on_click(glam::Vec2::new(btn30.x + 10.0, btn30.y + 10.0));
        assert_eq!(app.config.share_fps, 30);
    }

    #[test]
    fn forward_picker_keyboard_navigation_chooses_destination() {
        use crate::app::Pending;
        use wcord_core::discord::model::Channel;

        let mut app = chat_app();
        let dm: Channel = serde_json::from_value(serde_json::json!({
            "id": "30", "type": 1, "recipients": [{"id": "2", "username": "bob"}]
        }))
        .unwrap();
        app.state.insert_channel(dm);
        app.begin_forward(11, 20);
        assert_eq!(app.forward_chosen_id(), None, "no choice before navigation");
        app.forward_move_selection(1);
        let dests = app.forward_destinations("");
        assert_eq!(app.forward_chosen_id(), Some(dests[1].0));
        app.forward_move_selection(-1);
        assert_eq!(app.forward_chosen_id(), Some(dests[0].0));
        let chosen = app.forward_chosen_id().unwrap();
        app.send_forward(chosen);
        assert!(app.forward_picker.is_none());
        assert!(app.pending.values().any(|p| matches!(p, Pending::Server)));
    }

    #[test]
    fn sticker_picker_keyboard_navigation_chooses_sticker() {
        use crate::app::Pending;

        let mut app = chat_app();
        app.toggle_sticker_picker();
        assert!(app.sticker_picker.is_some());
        assert!(app.sticker_chosen().is_none(), "no choice before navigation");
        app.sticker_move_selection(1, 0);
        let chosen = app.sticker_chosen().expect("sticker under cursor");
        assert_eq!(chosen.id, 40, "the seeded wave sticker");
        app.send_sticker(11, chosen.id);
        assert!(app.sticker_picker.is_none(), "picker closes after sending");
        assert!(app.pending.values().any(|p| matches!(p, Pending::Sticker)));
    }

    #[test]
    fn voice_panel_appears_above_the_user_panel_in_a_call() {
        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        assert_eq!(app.hit.voice_leave.w, 0.0, "no leave button outside a call");

        app.voice_channel = Some(11);
        app.voice_connected = true;
        app.draw(&mut canvas);
        // 720p canvas: user panel top is at 650, the voice panel sits
        // above it (leave in its title row, device buttons below).
        let leave = app.hit.voice_leave;
        assert!(leave.w > 0.0 && leave.y < 600.0, "leave sits in the voice panel, got {leave:?}");
        let mic = app.hit.voice_mute;
        assert!(mic.y > leave.y && mic.y < 650.0, "mic moved into the voice panel, got {mic:?}");
        assert!(app.hit.voice_screen.w > 0.0, "screen-share button exists in a call");
        assert!(
            app.hit.settings_buttons.iter().any(|r| r.y >= 650.0),
            "the settings gear stays in the user panel"
        );
    }

    #[test]
    fn the_sticker_picker_sends_a_sticker() {
        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        assert_eq!(app.available_stickers().len(), 1);
        let button = app.hit.composer_sticker;
        assert!(button.w > 0.0, "sticker button is drawn");
        app.on_click(glam::Vec2::new(button.x + 4.0, button.y + 4.0));
        assert!(app.sticker_picker.is_some());
        app.draw(&mut canvas);
        let (sticker, cell) = app.hit.sticker_cells.first().cloned().expect("sticker cell");
        assert_eq!(sticker, 40);
        app.on_click(glam::Vec2::new(cell.x + 4.0, cell.y + 4.0));
        assert!(app.sticker_picker.is_none(), "sending closes the picker");
    }

    #[test]
    fn speaking_events_light_up_the_avatar_ring() {
        use wcord_core::discord::voice::VoiceEvent;

        let mut app = chat_app();
        assert!(!app.is_speaking(1));
        app.handle_voice(VoiceEvent::Speaking { user_id: 1, speaking: true });
        assert!(app.is_speaking(1));
        app.handle_voice(VoiceEvent::Speaking { user_id: 1, speaking: false });
        assert!(!app.is_speaking(1));
    }

    #[test]
    fn typing_at_suggests_members_and_inserts_a_mention() {
        let mut app = chat_app();
        app.composer.set("@al");
        app.update_mentions();
        assert!(app.mention_open);
        assert_eq!(app.mention_results.first().map(|(id, _)| *id), Some(1));
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        assert!(!app.hit.mention_rows.is_empty(), "popup rows are clickable");
        app.choose_mention(0);
        assert_eq!(app.composer.text, "<@1> ");
        assert!(!app.mention_open);
    }

    /// App with a cached slash-command index for guild 10.
    fn slash_app() -> crate::app::WcordApp {
        use wcord_core::discord::model::{AppCommandScope, ApplicationCommand};
        let mut app = chat_app();
        let commands: Vec<ApplicationCommand> = vec![
            serde_json::from_value(serde_json::json!({
                "id": "30", "application_id": "9", "version": "31", "type": 1,
                "name": "echo", "description": "Say it back",
                "options": [{"type": 3, "name": "text", "description": "words", "required": true}]
            }))
            .unwrap(),
            serde_json::from_value(serde_json::json!({
                "id": "32", "application_id": "9", "version": "33", "type": 1,
                "name": "config", "description": "Guild settings",
                "options": [{"type": 2, "name": "set", "description": "set a key", "options": [
                    {"type": 1, "name": "key", "description": "set one key", "options": [
                        {"type": 3, "name": "value", "description": "new value", "required": true},
                        {"type": 4, "name": "count", "description": "how many"}
                    ]}
                ]}]
            }))
            .unwrap(),
            serde_json::from_value(serde_json::json!({
                "id": "34", "application_id": "9", "version": "35", "type": 1,
                "name": "who", "description": "Ping a person",
                "options": [
                    {"type": 6, "name": "target", "description": "who", "required": true},
                    {"type": 5, "name": "loud", "description": "shout it"}
                ]
            }))
            .unwrap(),
            serde_json::from_value(serde_json::json!({
                "id": "36", "application_id": "9", "version": "37", "type": 1,
                "name": "search", "description": "Find fruit",
                "options": [
                    {"type": 3, "name": "query", "description": "what", "required": true, "autocomplete": true}
                ]
            }))
            .unwrap(),
            serde_json::from_value(serde_json::json!({
                "id": "38", "application_id": "9", "version": "39", "type": 1,
                "name": "size", "description": "Pick a size",
                "options": [
                    {"type": 3, "name": "size", "description": "how big", "required": true, "choices": [
                        {"name": "Small", "value": "s"},
                        {"name": "Large", "value": "l"}
                    ]}
                ]
            }))
            .unwrap(),
            serde_json::from_value(serde_json::json!({
                "id": "40", "application_id": "9", "version": "41", "type": 1,
                "name": "cfg", "description": "Nested settings",
                "options": [{"type": 2, "name": "set", "description": "set", "options": [
                    {"type": 1, "name": "key", "description": "set key", "options": [
                        {"type": 3, "name": "query", "description": "search keys", "required": true, "autocomplete": true}
                    ]}
                ]}]
            }))
            .unwrap(),
        ];
        app.slash_app_names.insert(9, "EchoApp".into());
        app.slash_commands.insert(AppCommandScope::Guild(10), commands);
        // Post-bootstrap state: without this, handle_gateway's trailing
        // auto-select would re-select the channel mid-test.
        app.auto_selected = true;
        app
    }

    #[test]
    fn slash_popup_lists_commands_and_inserts_the_pick() {
        let mut app = slash_app();
        app.composer.set("/e");
        app.update_slashes();
        assert!(app.slash_open);
        assert_eq!(app.slash_results.first().map(|c| c.label.as_str()), Some("/echo"));
        assert_eq!(app.slash_results.first().map(|c| c.app.as_str()), Some("EchoApp"));
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        assert!(!app.hit.slash_rows.is_empty(), "slash rows are clickable");
        app.choose_slash(0);
        assert_eq!(app.composer.text, "/echo ");
        assert!(!app.slash_open, "echo has no subcommands to complete");
    }

    #[test]
    fn slash_popup_walks_groups_then_subcommands() {
        let mut app = slash_app();
        app.composer.set("/config s");
        app.update_slashes();
        assert!(app.slash_open);
        assert_eq!(app.slash_results.first().map(|c| c.label.as_str()), Some("set"));
        app.choose_slash(0);
        assert_eq!(app.composer.text, "/config set ");
        assert!(app.slash_open, "the group's subcommands complete next");
        assert_eq!(app.slash_results.first().map(|c| c.label.as_str()), Some("key"));
        app.choose_slash(0);
        assert_eq!(app.composer.text, "/config set key ");
        assert!(!app.slash_open);
    }

    #[test]
    fn slash_options_parse_strings_subcommands_and_users() {
        use wcord_core::discord::model::AppCommandScope;
        let app = slash_app();
        let commands = &app.slash_commands[&AppCommandScope::Guild(10)];
        // A trailing string option takes the rest of the line.
        let echo = &commands[0];
        let options = app.build_slash_options(echo, "hello wide world", Some(10), 0).unwrap();
        assert_eq!(options, serde_json::json!([{"type": 3, "name": "text", "value": "hello wide world"}]));
        assert!(app.build_slash_options(echo, "", Some(10), 0).is_err(), "required string missing");
        // Group -> subcommand -> leaf options nest.
        let config = &commands[1];
        let options = app.build_slash_options(config, "set key theme 3", Some(10), 0).unwrap();
        assert_eq!(
            options,
            serde_json::json!([{"type": 2, "name": "set", "options": [
                {"type": 1, "name": "key", "options": [
                    {"type": 3, "name": "value", "value": "theme"},
                    {"type": 4, "name": "count", "value": 3},
                ]},
            ]}])
        );
        assert!(app.build_slash_options(config, "set other theme", Some(10), 0).is_err());
        // User options accept mentions and member names; booleans parse.
        let who = &commands[2];
        let options = app.build_slash_options(who, "<@1> yes", Some(10), 0).unwrap();
        assert_eq!(
            options,
            serde_json::json!([
                {"type": 6, "name": "target", "value": "1"},
                {"type": 5, "name": "loud", "value": true},
            ])
        );
        let options = app.build_slash_options(who, "alice", Some(10), 0).unwrap();
        assert_eq!(options[0]["value"], "1");
        assert!(app.build_slash_options(who, "alice maybe", Some(10), 0).is_err());
        assert!(app.build_slash_options(who, "nobody", Some(10), 0).is_err());
    }

    #[test]
    fn sending_a_slash_command_runs_it_instead_of_a_message() {
        use crate::app::Pending;
        let mut app = slash_app();
        app.state.gateway_session_id = "sess".into();
        let before = app.state.messages(11).count();
        app.composer.set("/echo hello there");
        app.send_composer();
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::SlashRun { name, .. } if name == "echo")),
            "a slash run was queued"
        );
        assert!(!app.pending.values().any(|p| matches!(p, Pending::Send { .. })), "no message send");
        assert_eq!(app.state.messages(11).count(), before, "no local message added");
        assert!(app.composer.text.is_empty(), "composer cleared after running");
    }

    #[test]
    fn unknown_slash_command_is_refused_and_double_slash_escapes() {
        use crate::app::Pending;
        let mut app = slash_app();
        app.state.gateway_session_id = "sess".into();
        app.composer.set("/nope hi");
        app.send_composer();
        assert!(app.pending.is_empty(), "nothing sent for an unknown command");
        assert_eq!(app.composer.text, "/nope hi", "composer keeps the refused text");

        app.composer.set("//echo hi");
        app.send_composer();
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::Send { .. })),
            "double slash sends a literal message"
        );
    }

    /// App with a bot message carrying a button, a link button, a disabled
    /// button and a single-select menu.
    fn component_app() -> crate::app::WcordApp {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Message;
        let mut app = chat_app();
        app.state.gateway_session_id = "sess".into();
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "50", "channel_id": "11", "content": "pick something",
            "author": {"id": "9", "username": "robot", "bot": true},
            "timestamp": "2026-12-08T15:53:20.123000+00:00",
            "application_id": "9", "flags": 0,
            "components": [
                {"type": 1, "components": [
                    {"type": 2, "custom_id": "ok", "label": "OK", "style": 1},
                    {"type": 2, "label": "Docs", "style": 5, "url": "https://example.com"},
                    {"type": 2, "custom_id": "no", "label": "Nope", "style": 2, "disabled": true}
                ]},
                {"type": 1, "components": [
                    {"type": 3, "custom_id": "menu", "placeholder": "Choose a fruit", "options": [
                        {"label": "Apple", "value": "apple"},
                        {"label": "Pear", "value": "pear", "description": "green"}
                    ]}
                ]}
            ]
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
        app
    }

    #[test]
    fn bot_message_buttons_render_and_click_through() {
        use crate::app::Pending;
        let mut app = component_app();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        let labels: Vec<&str> = app.hit.component_buttons.iter().map(|h| h.custom_id.as_str()).collect();
        assert!(labels.contains(&"ok"), "button hit recorded: {labels:?}");
        assert!(labels.contains(&"menu"), "select bar hit recorded");
        assert!(!labels.contains(&"no"), "disabled button is not clickable");
        let link = app.hit.component_buttons.iter().find(|h| h.custom_id.is_empty()).expect("link button");
        assert_eq!(link.url.as_deref(), Some("https://example.com"));

        let ok_rect = app.hit.component_buttons.iter().find(|h| h.custom_id == "ok").unwrap().rect;
        app.on_click(glam::Vec2::new(ok_rect.x + 5.0, ok_rect.y + 5.0));
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::Component)),
            "button click queued an interaction"
        );
    }

    #[test]
    fn spoiler_blocks_hide_until_clicked() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Message;

        let mut app = chat_app();
        app.state.gateway_session_id = "sess".into();
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "60", "channel_id": "11", "content": "", "flags": 32768,
            "author": {"id": "9", "username": "robot", "bot": true},
            "timestamp": "2026-12-08T15:53:20.123000+00:00",
            "application_id": "9",
            "components": [
                {"type": 17, "spoiler": true, "components": [
                    {"type": 10, "content": "the secret ending is revealed"},
                    {"type": 1, "components": [
                        {"type": 2, "custom_id": "inner", "label": "Inner", "style": 1}
                    ]}
                ]},
                {"type": 13, "spoiler": true, "file": {"url": "https://cdn.example/report.pdf", "filename": "report.pdf", "content_type": "application/pdf"}}
            ]
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));

        let text_of = |app: &mut WcordApp, canvas: &mut yhandi_engine::ui::UiCanvas| -> String {
            app.draw(canvas);
            canvas.texts.iter().flat_map(|c| c.spans.iter().map(|s| s.text.clone())).collect::<Vec<_>>().join("\n")
        };
        let mut canvas = test_canvas();
        let text = text_of(&mut app, &mut canvas);
        assert!(!text.contains("secret ending"), "spoiler container content stays hidden:\n{text}");
        assert!(!text.contains("report.pdf"), "spoiler file stays hidden");
        assert!(text.contains("SPOILER"), "spoiler covers are labelled");
        assert_eq!(app.hit.spoiler_blocks.len(), 2, "container + file covers recorded");
        assert!(
            !app.hit.component_buttons.iter().any(|b| b.custom_id == "inner"),
            "buttons inside a hidden spoiler are not clickable"
        );

        // Clicking the container cover reveals just that block.
        let (key, rect) = app.hit.spoiler_blocks[0].clone();
        app.on_click(glam::Vec2::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0));
        assert!(app.revealed_spoilers.contains(&key), "click reveals the spoiler");
        let text = text_of(&mut app, &mut canvas);
        assert!(text.contains("secret ending"), "revealed container shows its text");
        assert!(app.hit.component_buttons.iter().any(|b| b.custom_id == "inner"), "revealed buttons become clickable");
        assert_eq!(app.hit.spoiler_blocks.len(), 1, "the file spoiler is still hidden");
        assert!(!text.contains("report.pdf"), "file still hidden after container reveal");
    }

    #[test]
    fn pins_update_refetches_open_pins_and_invites_sync() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Invite;

        let mut app = chat_app();
        // Pins view open on channel 11: a pins update refetches.
        app.pinned_channel = Some(11);
        app.handle_gateway(GatewayEvent::ChannelPinsUpdate { channel_id: 11 });
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::Pins { channel_id: 11 })),
            "open pins view refetches on CHANNEL_PINS_UPDATE"
        );
        // Pins update for another channel does nothing.
        let before = app.pending.len();
        app.handle_gateway(GatewayEvent::ChannelPinsUpdate { channel_id: 99 });
        assert_eq!(app.pending.len(), before);

        // Invite create/delete sync the open server-settings list.
        app.open_server_settings(10);
        let invite: Invite = serde_json::from_value(serde_json::json!({
            "code": "abc", "type": 0,
            "guild": {"id": "10", "name": "G"},
            "channel": {"id": "11", "name": "general", "type": 0}
        }))
        .unwrap();
        app.handle_gateway(GatewayEvent::InviteCreate(Box::new(invite)));
        let settings = app.server_settings.as_ref().unwrap();
        assert_eq!(settings.invites.len(), 1);
        assert_eq!(settings.invites[0].code, "abc");
        app.handle_gateway(GatewayEvent::InviteDelete { channel_id: 11, code: "abc".into() });
        assert!(app.server_settings.as_ref().unwrap().invites.is_empty(), "deleted invite leaves the list");
    }

    #[test]
    fn overflow_menu_opens_picks_and_dismisses() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Message;

        let mut app = chat_app();
        app.state.gateway_session_id = "sess".into();
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "62", "channel_id": "11", "content": "menu message", "flags": 32768,
            "author": {"id": "9", "username": "robot", "bot": true},
            "timestamp": "2026-12-08T15:53:20.123000+00:00",
            "application_id": "9",
            "components": [
                {"type": 1, "components": [
                    {"type": 2, "custom_id": "ok", "label": "OK", "style": 1},
                    {"type": 25, "groups": [
                        {"label": "Actions", "components": [
                            {"type": 26, "label": "Do thing", "custom_id": "act", "style": 1},
                            {"type": 26, "label": "Delete", "custom_id": "del", "style": 2, "description": "irreversible"},
                            {"type": 26, "label": "Site", "url": "https://example.com", "style": 3},
                            {"type": 26, "label": "Nope", "custom_id": "nope", "disabled": true}
                        ]},
                        {"components": [{"type": 26, "label": "More", "custom_id": "more"}]}
                    ]}
                ]}
            ]
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));

        let mut canvas = test_canvas();
        let draw_text = |app: &mut WcordApp, canvas: &mut yhandi_engine::ui::UiCanvas| -> String {
            canvas.texts.clear();
            app.draw(canvas);
            canvas.texts.iter().flat_map(|c| c.spans.iter().map(|s| s.text.clone())).collect::<Vec<_>>().join("\n")
        };
        let text = draw_text(&mut app, &mut canvas);
        assert!(text.contains("..."), "overflow button drawn as ellipsis:\n{text}");
        assert!(app.open_menu.is_none());
        assert!(app.hit.menu_item_hits.is_empty(), "menu items only exist while open");

        // Open the popup from the overflow button.
        let overflow_rect = app
            .hit
            .component_buttons
            .iter()
            .find(|h| h.component_type == 25)
            .expect("overflow button hit recorded")
            .rect;
        app.on_click(glam::Vec2::new(overflow_rect.x + 5.0, overflow_rect.y + 5.0));
        assert!(app.open_menu.is_some(), "overflow click opens the menu");
        let text = draw_text(&mut app, &mut canvas);
        for needle in ["Actions", "Do thing", "Delete", "irreversible", "Site", "More"] {
            assert!(text.contains(needle), "popup draws {needle:?}\n{text}");
        }
        let ids: Vec<&str> = app.hit.menu_item_hits.iter().map(|h| h.custom_id.as_str()).collect();
        assert!(ids.contains(&"act") && ids.contains(&"del") && ids.contains(&"more"), "action items clickable: {ids:?}");
        assert!(!ids.contains(&"nope"), "disabled item has no hitbox");

        // Picking an action item sends its type-3 interaction and closes.
        let act_rect = app.hit.menu_item_hits.iter().find(|h| h.custom_id == "act").unwrap().rect;
        app.on_click(glam::Vec2::new(act_rect.x + 5.0, act_rect.y + 5.0));
        assert!(app.open_menu.is_none(), "picking an item closes the menu");
        assert!(app.pending.values().any(|p| matches!(p, Pending::Component)), "menu pick queued an interaction");

        // Reopen, then an outside click dismisses without picking.
        let overflow_rect = app
            .hit
            .component_buttons
            .iter()
            .find(|h| h.component_type == 25)
            .expect("overflow button still recorded")
            .rect;
        app.on_click(glam::Vec2::new(overflow_rect.x + 5.0, overflow_rect.y + 5.0));
        assert!(app.open_menu.is_some());
        app.draw(&mut canvas);
        let before = app.pending.len();
        app.on_click(glam::Vec2::new(2.0, 2.0));
        assert!(app.open_menu.is_none(), "outside click dismisses the menu");
        assert_eq!(app.pending.len(), before, "dismissing sends nothing");
    }

    #[test]
    fn events_panel_lists_and_jumps_to_event_channel() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, GuildScheduledEvent};

        let mut app = chat_app();
        let mut canvas = test_canvas();
        // A second text channel to jump to, plus two events.
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10", "name": "Guild",
            "channels": [
                {"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0},
                {"id": "20", "type": 0, "name": "announcements", "guild_id": "10", "position": 1}
            ],
            "members": [], "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.active_guild = Some(10);
        app.select_channel(11);
        let event: GuildScheduledEvent = serde_json::from_value(serde_json::json!({
            "id": "50", "guild_id": "10", "channel_id": "20", "name": "Launch party",
            "scheduled_start_time": "2026-12-20T18:00:00+00:00", "privacy_level": 2,
            "status": 1, "entity_type": 2, "user_count": 7
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildScheduledEventCreate(Box::new(event)));

        app.draw(&mut canvas);
        let btn = app.hit.events_button;
        assert!(btn.w > 0.0, "events button drawn in guild view");
        app.on_click(glam::Vec2::new(btn.x + btn.w / 2.0, btn.y + btn.h / 2.0));
        assert!(app.events_open && app.events_loading);
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::ScheduledEvents { guild_id: 10 })),
            "opening fetches the live event list"
        );

        canvas.texts.clear();
        app.draw(&mut canvas);
        let text: String = canvas
            .texts
            .iter()
            .flat_map(|c| c.spans.iter().map(|s| s.text.clone()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Scheduled events"), "{text}");
        assert!(text.contains("Launch party"), "{text}");
        assert!(text.contains("12-20 18:00"), "start time formatted:\n{text}");
        assert!(text.contains("announcements"), "channel name shown:\n{text}");
        assert!(text.contains("7 interested"), "{text}");
        assert_eq!(app.hit.event_rows.len(), 1);

        let (_, _, row) = app.hit.event_rows[0];
        app.on_click(glam::Vec2::new(row.x + 10.0, row.y + 10.0));
        assert!(!app.events_open, "choosing an event closes the panel");
        assert_eq!(app.active_channel, Some(20), "jumped to the event channel");
    }

    #[test]
    fn search_query_parses_filters_and_merges_server_hits() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Channel, Message, User};

        let mut app = chat_app();
        // Resolution targets for from:/in:.
        let kai: User = serde_json::from_value(serde_json::json!({"id": "42", "username": "kai", "global_name": "Kai"})).unwrap();
        app.state.users.insert(kai.id, kai);
        let announcements: Channel = serde_json::from_value(serde_json::json!({
            "id": "20", "type": 0, "name": "announcements", "guild_id": "10", "position": 1
        }))
        .unwrap();
        app.state.insert_channel(announcements);

        let parsed = app.parse_search_query("from:@kai in:#announcements has:attachment before:2026-01-01 hello world");
        assert_eq!(parsed.author_id, Some(42));
        assert_eq!(parsed.channel_id, Some(20));
        assert_eq!(parsed.has.as_deref(), Some("attachment"));
        assert_eq!(parsed.before.as_deref(), Some("2026-01-01"));
        assert_eq!(parsed.text, "hello world");
        // Unresolvable author falls back to free text.
        let parsed = app.parse_search_query("from:@nobody-x");
        assert_eq!(parsed.author_id, None);
        assert_eq!(parsed.text, "from:@nobody-x");

        // Local filtering honors the author filter (alice is this
        // chat's seeded user id 1 in other tests; seed two messages).
        for (id, author_id, username, content) in [
            ("70", "1", "alice", "needle from alice"),
            ("71", "42", "kai", "needle from kai"),
        ] {
            let message: Message = serde_json::from_value(serde_json::json!({
                "id": id, "channel_id": "11", "content": content,
                "author": {"id": author_id, "username": username},
                "timestamp": "2026-12-08T15:53:20.123000+00:00"
            }))
            .unwrap();
            app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));
        }
        app.search_open = true;
        app.active_guild = Some(10);
        app.search.set("from:@kai needle");
        app.refresh_search();
        assert_eq!(app.search_results.len(), 1);
        assert_eq!(app.search_results[0].message_id, 71);
        assert!(app.search_pending.is_some(), "server search debounced after local results");

        // Server hits replace local results when the query still matches,
        // and land in the cache.
        let server_hit: Message = serde_json::from_value(serde_json::json!({
            "id": "88", "channel_id": "11", "content": "needle from the server",
            "author": {"id": "42", "username": "kai"},
            "timestamp": "2026-12-09T15:53:20.123000+00:00"
        }))
        .unwrap();
        app.pending.insert(9999, Pending::Search { query: "from:@kai needle".into() });
        app.handle_rest(9999, wcord_core::discord::RestOutcome::SearchMessages(vec![server_hit]));
        assert_eq!(app.search_results.len(), 1);
        assert_eq!(app.search_results[0].message_id, 88);
        assert!(app.state.messages(11).any(|m| m.id == 88), "server hit cached for jumping");
    }

    #[test]
    fn reply_mention_toggle_flows_into_the_send() {
        use crate::app::{Pending, ReplyTarget};

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.reply_to = Some(ReplyTarget { channel_id: 11, message_id: 70, author: "alice".into() });
        app.reply_mention = true;
        app.draw(&mut canvas);
        let chip = app.hit.reply_mention_toggle;
        assert!(chip.w > 0.0, "ping toggle chip drawn on the reply banner");
        app.on_click(glam::Vec2::new(chip.x + chip.w / 2.0, chip.y + chip.h / 2.0));
        assert!(!app.reply_mention, "chip toggles the reply ping off");

        app.composer.set("thanks!");
        app.send_composer();
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::Send { reply_to: Some(70), reply_mention: false, .. })),
            "send carries the suppressed ping"
        );
    }

    #[test]
    fn group_add_picker_adds_recipient_and_rolls_back_on_error() {
        use crate::app::Pending;
        use wcord_core::discord::model::{Channel, Relationship};
        use wcord_core::discord::RestOutcome;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let kai: Relationship = serde_json::from_value(serde_json::json!({
            "id": "42", "type": 1, "user": {"id": "42", "username": "kai", "global_name": "Kai"}
        }))
        .unwrap();
        app.relationships = vec![kai];
        let group: Channel = serde_json::from_value(serde_json::json!({
            "id": "30", "type": 3, "name": "Weekend crew",
            "recipients": [{"id": "1", "username": "alice"}]
        }))
        .unwrap();
        app.state.insert_channel(group);

        app.open_group_add(30);
        app.draw(&mut canvas);
        let text: String = canvas
            .texts
            .iter()
            .flat_map(|c| c.spans.iter().map(|s| s.text.clone()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Add people") && text.contains("Kai"), "{text}");
        assert_eq!(app.hit.group_add_rows.len(), 1, "one friend candidate");
        let (_, row) = app.hit.group_add_rows[0];

        app.on_click(glam::Vec2::new(row.x + 8.0, row.y + 8.0));
        assert!(
            app.state.channel(30).unwrap().recipients.iter().any(|u| u.id == 42),
            "recipient added optimistically"
        );
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::AddGroupRecipient { .. }).then_some(*id))
            .expect("add request pending");
        assert!(app.group_add.is_some(), "picker stays open for more adds");
        assert!(app.group_add_candidates(30, "").is_empty(), "added friend leaves the candidate list");

        // A failed request rolls the optimistic add back.
        app.handle_rest(
            pending_id,
            RestOutcome::Error { status: Some(400), message: "cannot add".into(), retry_after: None },
        );
        assert!(
            !app.state.channel(30).unwrap().recipients.iter().any(|u| u.id == 42),
            "failed add is rolled back"
        );
    }

    #[test]
    fn move_picker_moves_voice_member_and_rolls_back_on_error() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, VoiceState};
        use wcord_core::discord::RestOutcome;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "77", "name": "Voice Guild",
            "channels": [
                {"id": "11", "type": 0, "name": "general", "guild_id": "77", "position": 0},
                {"id": "20", "type": 2, "name": "Lounge", "guild_id": "77", "position": 1},
                {"id": "21", "type": 2, "name": "Stage Room", "guild_id": "77", "position": 2}
            ],
            "members": [
                {"user": {"id": "1", "username": "me"}, "roles": ["11"]},
                {"user": {"id": "42", "username": "kai"}, "roles": []}
            ],
            "roles": [
                {"id": "77", "name": "@everyone", "position": 0, "permissions": "0"},
                {"id": "11", "name": "mod", "position": 1, "permissions": "16777216"}
            ]
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.state.me = Some(serde_json::from_value::<wcord_core::discord::model::User>(
            serde_json::json!({"id": "1", "username": "me"}),
        ).unwrap());
        app.active_guild = Some(77);
        assert!(app.can_move_members(77), "MOVE_MEMBERS role grants moving");

        let voice: VoiceState = serde_json::from_value(serde_json::json!({
            "guild_id": "77", "channel_id": "20", "user_id": "42"
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::VoiceState(Box::new(voice)));

        app.open_move_picker(42);
        app.draw(&mut canvas);
        let text: String = canvas
            .texts
            .iter()
            .flat_map(|c| c.spans.iter().map(|s| s.text.clone()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Move kai to"), "{text}");
        assert!(text.contains("Stage Room"), "{text}");
        let dest = app.hit.move_rows.iter().find(|(id, _)| *id == Some(21)).expect("stage room row").1;
        app.on_click(glam::Vec2::new(dest.x + 8.0, dest.y + 8.0));
        assert!(app.move_picker.is_none(), "picker closes after choosing");
        let kai_state = app.state.guilds.get(&77).unwrap().voice_states.iter().find(|v| v.user_id == 42).unwrap();
        assert_eq!(kai_state.channel_id, Some(21), "moved optimistically");
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::MoveMember { .. }).then_some(*id))
            .expect("move request pending");

        app.handle_rest(
            pending_id,
            RestOutcome::Error { status: Some(400), message: "missing access".into(), retry_after: None },
        );
        let kai_state = app.state.guilds.get(&77).unwrap().voice_states.iter().find(|v| v.user_id == 42).unwrap();
        assert_eq!(kai_state.channel_id, Some(20), "failed move rolls back to the previous channel");

        // Disconnect is the picker's first row and sends a null channel.
        app.open_move_picker(42);
        app.draw(&mut canvas);
        let (first_dest, first_row) = app.hit.move_rows[0];
        assert_eq!(first_dest, None, "disconnect row comes first");
        app.on_click(glam::Vec2::new(first_row.x + 8.0, first_row.y + 8.0));
        assert!(
            !app.state.guilds.get(&77).unwrap().voice_states.iter().any(|v| v.user_id == 42),
            "disconnect removes the voice state optimistically"
        );
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::MoveMember { .. }).then_some(*id))
            .expect("disconnect request pending");
        app.handle_rest(
            pending_id,
            RestOutcome::Error { status: Some(400), message: "missing access".into(), retry_after: None },
        );
        let kai_state = app.state.guilds.get(&77).unwrap().voice_states.iter().find(|v| v.user_id == 42).unwrap();
        assert_eq!(kai_state.channel_id, Some(20), "failed disconnect restores the voice state");
    }

    #[test]
    fn message_links_jump_internally() {
        use crate::app::{Pending, message_link_target};

        assert_eq!(
            message_link_target("https://discord.com/channels/10/11/20"),
            Some((Some(10), 11, 20))
        );
        assert_eq!(
            message_link_target("https://canary.discord.com/channels/@me/30/40"),
            Some((None, 30, 40))
        );
        assert_eq!(message_link_target("https://example.com/channels/10/11/20"), None);
        assert_eq!(message_link_target("https://discord.com/channels/10/11"), None);
        assert_eq!(message_link_target("https://discord.com/channels/10/0/20"), None);
        assert_eq!(message_link_target("not a url"), None);

        let mut app = chat_app();
        // Cached message in the seeded channel: jump without fetching.
        app.open_url("https://discord.com/channels/10/11/20");
        assert_eq!(app.active_guild, Some(10));
        assert_eq!(app.active_channel, Some(11));
        assert_eq!(app.pending_jump, Some((11, 20)));
        assert!(
            !app.pending.values().any(|p| matches!(p, Pending::Messages { .. })),
            "cached message needs no fetch"
        );

        // Uncached message: surrounding page is fetched, jump stays pending.
        app.pending_jump = None;
        app.open_url("https://discord.com/channels/10/11/999");
        assert_eq!(app.pending_jump, Some((11, 999)));
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::Messages { channel_id: 11 })),
            "uncached jump fetches the surrounding page"
        );
    }

    #[test]
    fn invite_links_open_the_join_preview() {
        use crate::app::{Pending, invite_link_code};

        assert_eq!(invite_link_code("https://discord.gg/abc123").as_deref(), Some("abc123"));
        assert_eq!(invite_link_code("https://discord.com/invite/abc123").as_deref(), Some("abc123"));
        assert_eq!(invite_link_code("https://discord.gg/abc123/extra"), None);
        assert_eq!(invite_link_code("https://example.com/abc123"), None);
        assert_eq!(invite_link_code("https://discord.com/channels/10/11/20"), None);

        let mut app = chat_app();
        app.open_url("https://discord.gg/abc123");
        let panel = app.add_server.as_ref().expect("add-server panel opens for invite links");
        assert_eq!(panel.invite.text, "abc123");
        assert!(panel.loading, "preview resolution in flight");
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::ResolveInvite)),
            "invite resolve request queued instead of launching a browser"
        );
    }

    #[test]
    fn stage_audience_can_request_to_speak() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, VoiceState};

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "77", "name": "Stage Guild",
            "channels": [
                {"id": "11", "type": 0, "name": "general", "guild_id": "77", "position": 0},
                {"id": "25", "type": 13, "name": "Town Hall", "guild_id": "77", "position": 1}
            ],
            "members": [{"user": {"id": "1", "username": "me"}, "roles": []}],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.state.me = Some(serde_json::from_value::<wcord_core::discord::model::User>(
            serde_json::json!({"id": "1", "username": "me"}),
        ).unwrap());
        app.active_guild = Some(77);
        app.select_channel(25);
        app.voice_channel = Some(25);
        app.voice_guild = Some(77);
        app.voice_connected = true;

        // As a speaker (not suppressed) there is no request button.
        let speaker: VoiceState = serde_json::from_value(serde_json::json!({
            "guild_id": "77", "channel_id": "25", "user_id": "1", "suppress": false
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::VoiceState(Box::new(speaker)));
        app.draw(&mut canvas);
        assert_eq!(app.hit.stage_request_speak.w, 0.0, "speakers get no request button");

        // As audience (suppressed), the button appears and toggles.
        let audience: VoiceState = serde_json::from_value(serde_json::json!({
            "guild_id": "77", "channel_id": "25", "user_id": "1", "suppress": true
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::VoiceState(Box::new(audience)));
        canvas.texts.clear();
        app.draw(&mut canvas);
        let text: String = canvas
            .texts
            .iter()
            .flat_map(|c| c.spans.iter().map(|s| s.text.clone()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Request to speak"), "{text}");
        let btn = app.hit.stage_request_speak;
        assert!(btn.w > 0.0, "request button drawn for audience");
        assert!(!app.requesting_speak);
        app.on_click(glam::Vec2::new(btn.x + btn.w / 2.0, btn.y + btn.h / 2.0));
        assert!(app.requesting_speak, "click requests to speak");
        app.on_click(glam::Vec2::new(btn.x + btn.w / 2.0, btn.y + btn.h / 2.0));
        assert!(!app.requesting_speak, "second click cancels the request");
    }

    #[test]
    fn stage_moderation_invite_and_mute_speaker() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, StageInstance, VoiceState};
        use wcord_core::discord::RestOutcome;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "77", "name": "Stage Guild",
            "channels": [
                {"id": "11", "type": 0, "name": "general", "guild_id": "77", "position": 0},
                {"id": "25", "type": 13, "name": "Town Hall", "guild_id": "77", "position": 1}
            ],
            "members": [
                {"user": {"id": "1", "username": "me"}, "roles": ["11"]},
                {"user": {"id": "42", "username": "kai"}, "roles": []},
                {"user": {"id": "43", "username": "bob"}, "roles": []}
            ],
            "roles": [
                {"id": "77", "name": "@everyone", "position": 0, "permissions": "0"},
                {"id": "11", "name": "mod", "position": 1, "permissions": "4194304"}
            ]
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.state.me = Some(serde_json::from_value::<wcord_core::discord::model::User>(
            serde_json::json!({"id": "1", "username": "me"}),
        ).unwrap());
        app.active_guild = Some(77);
        app.select_channel(11);
        assert!(app.can_moderate_stage(77), "MUTE_MEMBERS grants stage moderation");

        for (user_id, suppress) in [(42u64, true), (43u64, false)] {
            let voice: VoiceState = serde_json::from_value(serde_json::json!({
                "guild_id": "77", "channel_id": "25", "user_id": user_id.to_string(), "suppress": suppress
            }))
            .unwrap();
            app.state.apply(&GatewayEvent::VoiceState(Box::new(voice)));
        }

        // Audience member menu offers Invite to speak; speaker menu offers Mute.
        app.draw(&mut canvas);
        let kai_row = app.hit.member_rows.iter().find(|(id, _)| *id == 42).expect("kai member row").1;
        app.on_right_click(glam::Vec2::new(kai_row.x + 10.0, kai_row.y + 10.0));
        let labels: Vec<String> = app.context_menu.as_ref().unwrap().entries.iter().map(|e| e.label.clone()).collect();
        assert!(labels.iter().any(|l| l == "Invite to speak"), "audience menu: {labels:?}");
        app.context_menu = None;

        let bob_row = app.hit.member_rows.iter().find(|(id, _)| *id == 43).expect("bob member row").1;
        app.on_right_click(glam::Vec2::new(bob_row.x + 10.0, bob_row.y + 10.0));
        let labels: Vec<String> = app.context_menu.as_ref().unwrap().entries.iter().map(|e| e.label.clone()).collect();
        assert!(labels.iter().any(|l| l == "Mute speaker"), "speaker menu: {labels:?}");
        app.context_menu = None;

        // Muting a speaker flips state optimistically and rolls back on error.
        app.mute_speaker(43);
        assert!(app.voice_state_of(77, 43).unwrap().mute, "optimistic mute");
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::StageMute { .. }).then_some(*id))
            .expect("stage mute pending");
        app.handle_rest(
            pending_id,
            RestOutcome::Error { status: Some(403), message: "missing access".into(), retry_after: None },
        );
        assert!(!app.voice_state_of(77, 43).unwrap().mute, "failed mute rolls back");

        // Inviting chains fetch-instance -> invite PUT.
        app.invite_speaker(42);
        let fetch_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::InviteSpeaker { channel_id: 25, .. }).then_some(*id))
            .expect("stage instance fetch pending");
        app.handle_rest(
            fetch_id,
            RestOutcome::StageInstance(Some(Box::new(StageInstance {
                id: 900,
                channel_id: Some(25),
                ..Default::default()
            }))),
        );
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::InviteSpeaker { channel_id: 25, user_id: 42 })),
            "invite PUT queued after instance resolves"
        );
    }

    #[test]
    fn server_mute_and_deafen_toggle_with_rollback() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, VoiceState};
        use wcord_core::discord::RestOutcome;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "77", "name": "Voice Guild",
            "channels": [
                {"id": "11", "type": 0, "name": "general", "guild_id": "77", "position": 0},
                {"id": "20", "type": 2, "name": "Lounge", "guild_id": "77", "position": 1}
            ],
            "members": [
                {"user": {"id": "1", "username": "me"}, "roles": ["11"]},
                {"user": {"id": "42", "username": "kai"}, "roles": []}
            ],
            "roles": [
                {"id": "77", "name": "@everyone", "position": 0, "permissions": "0"},
                {"id": "11", "name": "mod", "position": 1, "permissions": "12582912"}
            ]
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.state.me = Some(serde_json::from_value::<wcord_core::discord::model::User>(
            serde_json::json!({"id": "1", "username": "me"}),
        ).unwrap());
        app.active_guild = Some(77);
        app.select_channel(11);
        let voice: VoiceState = serde_json::from_value(serde_json::json!({
            "guild_id": "77", "channel_id": "20", "user_id": "42"
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::VoiceState(Box::new(voice)));

        // The member menu offers server mute/deafen to moderators.
        app.draw(&mut canvas);
        let kai_row = app.hit.member_rows.iter().find(|(id, _)| *id == 42).expect("kai member row").1;
        app.on_right_click(glam::Vec2::new(kai_row.x + 10.0, kai_row.y + 10.0));
        let labels: Vec<String> = app.context_menu.as_ref().unwrap().entries.iter().map(|e| e.label.clone()).collect();
        assert!(labels.iter().any(|l| l == "Server mute"), "menu: {labels:?}");
        assert!(labels.iter().any(|l| l == "Server deafen"), "menu: {labels:?}");
        app.context_menu = None;

        // Mute flips optimistically; failure rolls both flags back.
        app.set_server_voice(42, Some(true), None);
        assert!(app.voice_state_of(77, 42).unwrap().mute);
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::ServerVoiceMod { .. }).then_some(*id))
            .expect("server voice mod pending");
        app.handle_rest(
            pending_id,
            RestOutcome::Error { status: Some(403), message: "missing access".into(), retry_after: None },
        );
        assert!(!app.voice_state_of(77, 42).unwrap().mute, "failed server mute rolls back");

        // Deafening implies muting locally too.
        app.set_server_voice(42, None, Some(true));
        let state = app.voice_state_of(77, 42).unwrap();
        assert!(state.deaf && state.mute, "deafen implies mute: deaf={} mute={}", state.deaf, state.mute);
    }

    #[test]
    fn stage_lifecycle_fetch_topic_start_and_end() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, StageInstance};
        use wcord_core::discord::RestOutcome;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "77", "name": "Stage Guild",
            "channels": [
                {"id": "11", "type": 0, "name": "general", "guild_id": "77", "position": 0},
                {"id": "25", "type": 13, "name": "Town Hall", "guild_id": "77", "position": 1}
            ],
            "members": [{"user": {"id": "1", "username": "me"}, "roles": ["11"]}],
            "roles": [
                {"id": "77", "name": "@everyone", "position": 0, "permissions": "0"},
                {"id": "11", "name": "mod", "position": 1, "permissions": "4194304"}
            ]
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.state.me = Some(serde_json::from_value::<wcord_core::discord::model::User>(
            serde_json::json!({"id": "1", "username": "me"}),
        ).unwrap());
        app.active_guild = Some(77);

        // Entering the stage channel fetches its active instance.
        app.select_channel(25);
        let fetch_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::StageInstanceFetch { channel_id: 25 }).then_some(*id))
            .expect("stage instance fetch queued on entering the stage");
        app.handle_rest(
            fetch_id,
            RestOutcome::StageInstance(Some(Box::new(StageInstance {
                id: 900,
                channel_id: Some(25),
                topic: Some("Launch Q&A".into()),
                ..Default::default()
            }))),
        );
        assert_eq!(app.stage_instance, Some((25, 900, "Launch Q&A".to_string())));
        app.voice_channel = Some(25);
        app.voice_guild = Some(77);
        app.voice_connected = true;

        app.draw(&mut canvas);
        let text: String = canvas
            .texts
            .iter()
            .flat_map(|c| c.spans.iter().map(|s| s.text.clone()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Launch Q&A"), "topic shown:\n{text}");
        assert!(text.contains("End stage"), "{text}");
        assert!(app.hit.stage_end.w > 0.0);

        // Edit topic opens the prompt prefilled; saving edits the live instance.
        let edit_btn = app.hit.stage_edit_topic;
        assert!(edit_btn.w > 0.0, "edit topic button drawn for moderators");
        app.on_click(glam::Vec2::new(edit_btn.x + 5.0, edit_btn.y + 5.0));
        assert_eq!(app.stage_topic_prompt.as_ref().unwrap().1.text, "Launch Q&A");
        app.stage_topic_prompt.as_mut().unwrap().1.set("Launch Q&A - updated");
        app.save_stage_topic();
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::EditStage { channel_id: 25 })),
            "topic edit queued against the live instance"
        );

        // Ending clears locally and queues the DELETE.
        let end_btn = app.hit.stage_end;
        app.on_click(glam::Vec2::new(end_btn.x + 5.0, end_btn.y + 5.0));
        assert!(app.stage_instance.is_none(), "instance cleared optimistically");
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::EndStage { channel_id: 25 })),
            "end-stage request pending"
        );

        // With no instance, moderators get Start stage -> topic prompt -> create.
        app.draw(&mut canvas);
        let start_btn = app.hit.stage_start;
        assert!(start_btn.w > 0.0, "start button drawn when no instance");
        app.on_click(glam::Vec2::new(start_btn.x + 5.0, start_btn.y + 5.0));
        assert!(app.stage_topic_prompt.is_some());
        app.stage_topic_prompt.as_mut().unwrap().1.set("Community AMA");
        app.save_stage_topic();
        assert!(app.stage_topic_prompt.is_none(), "prompt closes on save");
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::CreateStage { channel_id: 25 })),
            "create-stage request pending"
        );
    }

    #[test]
    fn event_rsvp_toggles_optimistically_and_rolls_back() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, GuildScheduledEvent};
        use wcord_core::discord::RestOutcome;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "10", "name": "Guild",
            "channels": [{"id": "11", "type": 0, "name": "general", "guild_id": "10", "position": 0}],
            "members": [], "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.state.me = Some(serde_json::from_value::<wcord_core::discord::model::User>(
            serde_json::json!({"id": "1", "username": "me"}),
        ).unwrap());
        app.active_guild = Some(10);
        let event: GuildScheduledEvent = serde_json::from_value(serde_json::json!({
            "id": "50", "guild_id": "10", "channel_id": "11", "name": "Launch party",
            "scheduled_start_time": "2026-12-20T18:00:00+00:00", "status": 1, "entity_type": 2, "user_count": 7
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildScheduledEventCreate(Box::new(event)));
        app.state.set_scheduled_events(10, app.state.scheduled_events_for(10).iter().map(|e| (*e).clone()).collect());

        app.open_events();
        app.draw(&mut canvas);
        let (_, btn) = *app.hit.event_subscribe.first().expect("subscribe button drawn");
        app.on_click(glam::Vec2::new(btn.x + 5.0, btn.y + 5.0));
        assert!(app.state.subscribed_events.contains(&50), "RSVP optimistic");
        assert_eq!(app.state.scheduled_events_for(10)[0].user_count, Some(8));
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::EventInterest { .. }).then_some(*id))
            .expect("interest request pending");
        assert!(app.events_open, "panel stays open after RSVP");

        app.handle_rest(
            pending_id,
            RestOutcome::Error { status: Some(400), message: "nope".into(), retry_after: None },
        );
        assert!(!app.state.subscribed_events.contains(&50), "failed RSVP rolls back");
        assert_eq!(app.state.scheduled_events_for(10)[0].user_count, Some(7));
    }

    #[test]
    fn sound_overrides_resolve_and_reset() {
        let mut app = chat_app();
        // Default: generated file appears on demand (in the test
        // config's temp dir, via path_override).
        let default_path = app.sound_path_for("notification").expect("default generated");
        assert!(default_path.is_file(), "generated default exists: {default_path:?}");
        assert!(default_path.to_string_lossy().ends_with("notification.wav"));

        // A real override file wins; a missing one falls back.
        let custom = std::env::temp_dir().join(format!("wcord-custom-sound-{}.wav", std::process::id()));
        std::fs::write(&custom, b"RIFFfake").unwrap();
        app.config.sound_overrides.insert("notification".into(), custom.to_string_lossy().into_owned());
        assert_eq!(app.sound_path_for("notification"), Some(custom.clone()));
        app.config
            .sound_overrides
            .insert("mention".into(), "/nonexistent/definitely-not-here.wav".into());
        assert!(app.sound_path_for("mention").unwrap().is_file(), "missing override falls back to default");

        app.reset_sound("notification");
        assert!(!app.config.sound_overrides.contains_key("notification"));
        assert_eq!(app.sound_path_for("notification"), Some(default_path));
        let _ = std::fs::remove_file(&custom);
    }

    #[test]
    fn ringtone_sync_tracks_incoming_call_state() {
        use wcord_core::discord::model::Call;

        let mut app = chat_app();
        app.config.sounds_enabled = false;
        app.state.me = Some(serde_json::from_value::<wcord_core::discord::model::User>(
            serde_json::json!({"id": "1", "username": "me"}),
        ).unwrap());
        let call: Call = serde_json::from_value(serde_json::json!({
            "channel_id": "11",
            "voice_states": [{"user": {"id": "42", "username": "kai"}}]
        }))
        .unwrap();
        app.call = Some(call);
        app.sync_ringtone();
        assert!(app.ringtone_active, "ringing starts ringtone state");
        app.decline_call();
        assert!(!app.ringtone_active, "declining stops the ringtone");
    }

    #[test]
    fn camera_resolution_cycles_and_persists() {
        use crate::app::SettingsEntry;

        let mut app = chat_app();
        assert_eq!(app.config.camera_height, 720);
        app.activate_settings(SettingsEntry::CycleCameraResolution);
        assert_eq!(app.config.camera_height, 1080);
        app.activate_settings(SettingsEntry::CycleCameraResolution);
        assert_eq!(app.config.camera_height, 480);
        app.activate_settings(SettingsEntry::CycleCameraResolution);
        assert_eq!(app.config.camera_height, 720);
    }

    #[test]
    fn bans_tab_lists_and_unbans_with_rollback() {
        use crate::app::{Pending, ServerSettingsAction, ServerSettingsTab};
        use wcord_core::discord::model::GuildBan;
        use wcord_core::discord::RestOutcome;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.open_server_settings(10);
        app.server_settings.as_mut().unwrap().bans = vec![GuildBan {
            user: serde_json::from_value(serde_json::json!({"id": "42", "username": "kai", "global_name": "Kai"})).unwrap(),
            reason: Some("spam links".into()),
        }];

        // Switching to the Bans tab refetches the live list.
        app.run_server_settings_action(ServerSettingsAction::Tab(ServerSettingsTab::Bans));
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::BansFetch { append: false })),
            "bans fetch queued on tab open"
        );

        app.draw(&mut canvas);
        let text: String = canvas
            .texts
            .iter()
            .flat_map(|c| c.spans.iter().map(|s| s.text.clone()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Kai"), "{text}");
        assert!(text.contains("spam links"), "{text}");
        assert!(text.contains("Unban"), "{text}");
        let unban_rect = app
            .hit
            .server_settings_rows
            .iter()
            .find_map(|(action, rect)| matches!(action, ServerSettingsAction::UnbanMember(42)).then_some(*rect))
            .expect("unban button hitbox");

        app.on_click(glam::Vec2::new(unban_rect.x + 5.0, unban_rect.y + 5.0));
        assert!(app.server_settings.as_ref().unwrap().bans.is_empty(), "unban removes optimistically");
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::UnbanMember { .. }).then_some(*id))
            .expect("unban request pending");
        app.handle_rest(
            pending_id,
            RestOutcome::Error { status: Some(403), message: "missing access".into(), retry_after: None },
        );
        assert_eq!(app.server_settings.as_ref().unwrap().bans.len(), 1, "failed unban rolls back");
    }

    #[test]
    fn audit_log_load_more_appends_without_duplicates() {
        use crate::app::Pending;
        use wcord_core::discord::model::AuditLogEntry;
        use wcord_core::discord::RestOutcome;

        let mut app = chat_app();
        app.open_server_settings(10);
        let entry = |id: u64| -> AuditLogEntry {
            serde_json::from_value(serde_json::json!({
                "id": id.to_string(), "target_id": "11", "action_type": 3, "user_id": "1", "changes": []
            }))
            .unwrap()
        };
        app.server_settings.as_mut().unwrap().audit_entries = vec![entry(100)];

        app.load_more_audit();
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::AuditFetch { append: true }).then_some(*id))
            .expect("load-more fetch pending");
        // Second page overlaps the boundary entry (100) and adds 90.
        app.handle_rest(
            pending_id,
            RestOutcome::AuditLog { entries: vec![entry(100), entry(90)], users: Vec::new() },
        );
        let ids: Vec<u64> = app.server_settings.as_ref().unwrap().audit_entries.iter().map(|e| e.id).collect();
        assert_eq!(ids, vec![100, 90], "append dedupes by id");
        assert!(!app.server_settings.as_ref().unwrap().audit_loading);
    }

    #[test]
    fn member_live_chip_click_watches_the_stream() {
        use wcord_core::discord::model::Stream;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.streams.insert(
            "guild:10:11:1".to_string(),
            Stream { stream_key: "guild:10:11:1".into(), ..Default::default() },
        );
        app.draw(&mut canvas);
        let chip = app
            .hit
            .stream_watch
            .iter()
            .find(|(key, _)| key == "guild:10:11:1")
            .map(|(_, rect)| *rect)
            .expect("LIVE chip watch hitbox");
        app.on_click(glam::Vec2::new(chip.x + 3.0, chip.y + 3.0));
        assert_eq!(app.watching_stream.as_deref(), Some("guild:10:11:1"), "chip click watches the stream");
    }

    #[test]
    fn bans_load_more_appends_without_duplicates() {
        use crate::app::Pending;
        use wcord_core::discord::model::GuildBan;
        use wcord_core::discord::RestOutcome;

        let mut app = chat_app();
        app.open_server_settings(10);
        let ban = |id: u64| -> GuildBan {
            GuildBan {
                user: serde_json::from_value(serde_json::json!({"id": id.to_string(), "username": format!("u{id}")})).unwrap(),
                reason: None,
            }
        };
        app.server_settings.as_mut().unwrap().bans = vec![ban(42), ban(43)];

        app.load_more_bans();
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::BansFetch { append: true }).then_some(*id))
            .expect("load-more bans fetch pending");
        // Page overlaps the boundary ban (43) and adds 44.
        app.handle_rest(pending_id, RestOutcome::GuildBans(vec![ban(43), ban(44)]));
        let ids: Vec<u64> = app.server_settings.as_ref().unwrap().bans.iter().map(|b| b.user.id).collect();
        assert_eq!(ids, vec![42, 43, 44]);
    }

    #[test]
    fn event_time_normalizes_to_iso_utc() {
        use crate::app::normalize_event_time;
        assert_eq!(normalize_event_time("2026-12-20T18:00").as_deref(), Some("2026-12-20T18:00:00Z"));
        assert_eq!(normalize_event_time("2026-12-20T18:00:30").as_deref(), Some("2026-12-20T18:00:30Z"));
        assert_eq!(normalize_event_time("2026-12-20T18:00:00Z").as_deref(), Some("2026-12-20T18:00:00Z"));
        assert_eq!(normalize_event_time(" 2026-12-20T18:00 ").as_deref(), Some("2026-12-20T18:00:00Z"));
        assert_eq!(normalize_event_time("tomorrow"), None);
        assert_eq!(normalize_event_time("2026-12-20 18:00"), None);
        assert_eq!(normalize_event_time(""), None);
    }

    #[test]
    fn event_create_requires_permission_and_validates() {
        use crate::app::{EventCreateForm, Pending};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, User};
        use wcord_core::discord::RestOutcome;

        fn events_app(with_permission: bool) -> crate::app::WcordApp {
            let mut app = chat_app();
            let member_roles = if with_permission {
                serde_json::json!(["20"])
            } else {
                serde_json::json!([])
            };
            let guild: Guild = serde_json::from_value(serde_json::json!({
                "id": "78", "name": "Events",
                "channels": [
                    {"id": "60", "type": 2, "name": "stage", "guild_id": "78", "position": 0},
                    {"id": "61", "type": 0, "name": "chat", "guild_id": "78", "position": 1}
                ],
                "members": [{"user": {"id": "1", "username": "alice"}, "roles": member_roles}],
                // MANAGE_EVENTS = 1<<33.
                "roles": [{"id": "20", "name": "mod", "permissions": "8589934592"}]
            }))
            .unwrap();
            app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
            let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
            app.state.me = Some(me);
            app.active_guild = Some(78);
            app.events_guild = Some(78);
            app.events_open = true;
            app
        }

        // Without MANAGE_EVENTS the form never opens.
        let mut app = events_app(false);
        assert!(!app.can_create_events(78));
        app.open_event_create();
        assert!(app.event_create.is_none(), "no permission -> no form");

        // With it: the form opens, validation blocks empty submits,
        // and a complete voice event queues a CreateEvent request.
        let mut app = events_app(true);
        assert!(app.can_create_events(78));
        app.open_event_create();
        assert!(app.event_create.is_some(), "form opens for moderators");

        app.save_event_create();
        assert!(app.event_create.is_some(), "empty form stays open");
        assert!(!app.pending.values().any(|p| matches!(p, Pending::CreateEvent)));

        {
            let form = app.event_create.as_mut().unwrap();
            form.name.set("Launch party");
            form.start.set("2026-12-20T18:00");
            form.channel_id = Some(60);
        }
        app.save_event_create();
        assert!(app.event_create.is_none(), "valid form closes on submit");
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::CreateEvent)),
            "create request queued"
        );

        // The created event lands in guild state (sorted on read).
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::CreateEvent).then_some(*id))
            .expect("create pending");
        let event: wcord_core::discord::model::GuildScheduledEvent = serde_json::from_value(serde_json::json!({
            "id": "500", "guild_id": "78", "channel_id": "60", "name": "Launch party",
            "status": 1, "entity_type": 2, "scheduled_start_time": "2026-12-20T18:00:00Z"
        }))
        .unwrap();
        app.handle_rest(pending_id, RestOutcome::ScheduledEventCreated(Box::new(event)));
        assert_eq!(app.state.scheduled_events_for(78).len(), 1, "created event stored");
        assert_eq!(app.state.scheduled_events_for(78)[0].name, "Launch party");

        // External events need location + end time too.
        let mut app = events_app(true);
        app.open_event_create();
        {
            let form = app.event_create.as_mut().unwrap();
            form.external = true;
            form.name.set("Stream");
            form.start.set("2026-12-20T18:00");
        }
        app.save_event_create();
        assert!(app.event_create.is_some(), "external without location/end stays open");
        assert!(!app.pending.values().any(|p| matches!(p, Pending::CreateEvent)));
        let _ = EventCreateForm::default();
    }

    #[test]
    fn event_edit_and_delete_flow() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, GuildScheduledEvent, User};
        use wcord_core::discord::RestOutcome;

        fn moderator_app() -> crate::app::WcordApp {
            let mut app = chat_app();
            let guild: Guild = serde_json::from_value(serde_json::json!({
                "id": "78", "name": "Events",
                "channels": [{"id": "60", "type": 2, "name": "stage", "guild_id": "78", "position": 0}],
                "members": [{"user": {"id": "1", "username": "alice"}, "roles": ["20"]}],
                "roles": [{"id": "20", "name": "mod", "permissions": "8589934592"}]
            }))
            .unwrap();
            app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
            let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
            app.state.me = Some(me);
            app.active_guild = Some(78);
            app.events_guild = Some(78);
            app.events_open = true;
            let event: GuildScheduledEvent = serde_json::from_value(serde_json::json!({
                "id": "500", "guild_id": "78", "channel_id": "60", "name": "Launch party",
                "description": "fun", "status": 1, "entity_type": 2,
                "scheduled_start_time": "2026-12-20T18:00:00.000000+00:00"
            }))
            .unwrap();
            app.state.set_scheduled_events(78, vec![event]);
            app
        }

        // Edit opens prefilled (start trimmed to YYYY-MM-DDTHH:MM),
        // saving queues an EditEvent PATCH, and the edited outcome
        // replaces the stored event.
        let mut app = moderator_app();
        app.open_event_edit(500);
        {
            let form = app.event_create.as_ref().expect("edit form open");
            assert_eq!(form.editing, Some(500));
            assert_eq!(form.name.text, "Launch party");
            assert_eq!(form.description.text, "fun");
            assert_eq!(form.start.text, "2026-12-20T18:00");
            assert_eq!(form.channel_id, Some(60));
            assert!(!form.external);
        }
        app.event_create.as_mut().unwrap().name.set("Afterparty");
        app.save_event_create();
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::EditEvent).then_some(*id))
            .expect("edit request pending");
        let edited: GuildScheduledEvent = serde_json::from_value(serde_json::json!({
            "id": "500", "guild_id": "78", "channel_id": "60", "name": "Afterparty",
            "status": 1, "entity_type": 2, "scheduled_start_time": "2026-12-20T18:00:00Z"
        }))
        .unwrap();
        app.handle_rest(pending_id, RestOutcome::ScheduledEventEdited(Box::new(edited)));
        assert_eq!(app.state.scheduled_events_for(78)[0].name, "Afterparty", "edit replaces stored event");

        // Delete removes optimistically; a failure rolls it back.
        app.delete_event(500);
        assert!(app.state.scheduled_events_for(78).is_empty(), "delete removes optimistically");
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::DeleteEvent { .. }).then_some(*id))
            .expect("delete request pending");
        app.handle_rest(
            pending_id,
            RestOutcome::Error { status: Some(403), message: "missing access".into(), retry_after: None },
        );
        assert_eq!(app.state.scheduled_events_for(78).len(), 1, "failed delete rolls back");
        assert_eq!(app.state.scheduled_events_for(78)[0].name, "Afterparty");

        // Successful delete keeps it gone.
        app.delete_event(500);
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::DeleteEvent { .. }).then_some(*id))
            .expect("delete request pending");
        app.handle_rest(pending_id, RestOutcome::Done);
        assert!(app.state.scheduled_events_for(78).is_empty());
    }

    #[test]
    fn emoji_sanitize_prompt_and_delete_flow() {
        use crate::app::{sanitize_emoji_name, Pending};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, GuildEmoji, User};
        use wcord_core::discord::RestOutcome;

        assert_eq!(sanitize_emoji_name("My Cat!"), "MyCat");
        assert_eq!(sanitize_emoji_name("__weird__name"), "weird_name");
        assert_eq!(sanitize_emoji_name(""), "");
        assert_eq!(sanitize_emoji_name(&"a".repeat(50)).len(), 32);

        fn emojis_app(with_permission: bool) -> crate::app::WcordApp {
            let mut app = chat_app();
            let member_roles = if with_permission {
                serde_json::json!(["20"])
            } else {
                serde_json::json!([])
            };
            let guild: Guild = serde_json::from_value(serde_json::json!({
                "id": "79", "name": "Emojis",
                "channels": [{"id": "61", "type": 0, "name": "chat", "guild_id": "79", "position": 0}],
                "members": [{"user": {"id": "1", "username": "alice"}, "roles": member_roles}],
                // MANAGE_EMOJIS = 1<<30.
                "roles": [{"id": "20", "name": "mod", "permissions": "1073741824"}],
                "emojis": [{"id": "40", "name": "wave", "animated": false}]
            }))
            .unwrap();
            app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
            let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
            app.state.me = Some(me);
            app.open_server_settings(79);
            app
        }

        // No MANAGE_EMOJIS: delete is a no-op.
        let mut app = emojis_app(false);
        assert!(!app.can_manage_emojis(79));
        app.delete_emoji(40);
        assert_eq!(app.state.guilds[&79].emojis.len(), 1, "no permission -> emoji kept");

        let mut app = emojis_app(true);
        assert!(app.can_manage_emojis(79));

        // Prompt validation: too-short sanitized name stays open.
        app.emoji_name_prompt = Some((79, "data:image/png;base64,aGk=".into(), crate::widgets::TextInput::new("x!")));
        app.save_emoji_name();
        assert!(app.emoji_name_prompt.is_some(), "invalid name keeps prompt open");
        assert!(!app.pending.values().any(|p| matches!(p, Pending::CreateEmoji)));

        // Valid name queues the upload; the outcome appends the emoji.
        app.emoji_name_prompt.as_mut().unwrap().2.set("party_cat");
        app.save_emoji_name();
        assert!(app.emoji_name_prompt.is_none());
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::CreateEmoji).then_some(*id))
            .expect("create emoji pending");
        app.handle_rest(
            pending_id,
            RestOutcome::GuildEmojiCreated(GuildEmoji { id: 41, name: "party_cat".into(), animated: false, available: None }),
        );
        assert_eq!(app.state.guilds[&79].emojis.len(), 2, "created emoji appended");

        // Delete removes optimistically; failure rolls back in place.
        app.delete_emoji(40);
        assert_eq!(app.state.guilds[&79].emojis.len(), 1);
        assert_eq!(app.state.guilds[&79].emojis[0].name, "party_cat");
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::DeleteEmoji { .. }).then_some(*id))
            .expect("delete emoji pending");
        app.handle_rest(
            pending_id,
            RestOutcome::Error { status: Some(403), message: "missing access".into(), retry_after: None },
        );
        assert_eq!(app.state.guilds[&79].emojis.len(), 2, "failed delete rolls back");
        assert_eq!(app.state.guilds[&79].emojis[0].name, "wave", "rollback restores original index");
    }

    #[test]
    fn members_tab_search_kick_ban_and_view_profile() {
        use crate::app::{Pending, ServerSettingsAction, ServerSettingsTab};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, User};

        fn members_app(with_power: bool) -> crate::app::WcordApp {
            let mut app = chat_app();
            let my_roles = if with_power {
                serde_json::json!(["20"])
            } else {
                serde_json::json!([])
            };
            let guild: Guild = serde_json::from_value(serde_json::json!({
                "id": "80", "name": "Members",
                "channels": [{"id": "61", "type": 0, "name": "chat", "guild_id": "80", "position": 0}],
                "members": [
                    {"user": {"id": "1", "username": "alice"}, "roles": my_roles},
                    {"user": {"id": "2", "username": "bob"}, "roles": ["21"]},
                    {"user": {"id": "3", "username": "mallory"}}
                ],
                // KICK_MEMBERS (1<<1) | BAN_MEMBERS (1<<2) = 6; my role outranks bob's.
                "roles": [
                    {"id": "20", "name": "mod", "permissions": "6", "position": 5},
                    {"id": "21", "name": "helpers", "position": 1}
                ]
            }))
            .unwrap();
            app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
            let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
            app.state.me = Some(me);
            app.active_guild = Some(80);
            app.open_server_settings(80);
            app.run_server_settings_action(ServerSettingsAction::Tab(ServerSettingsTab::Members));
            app
        }

        let mut canvas = test_canvas();

        // Without kick/ban power there are no moderation buttons.
        let mut app = members_app(false);
        app.draw(&mut canvas);
        assert!(
            !app.hit.server_settings_rows.iter().any(|(a, _)| matches!(a, ServerSettingsAction::KickMember(_))),
            "no kick button without power"
        );

        let mut app = members_app(true);
        app.draw(&mut canvas);
        let kick_rect = app
            .hit
            .server_settings_rows
            .iter()
            .find_map(|(a, r)| matches!(a, ServerSettingsAction::KickMember(2)).then_some(*r))
            .expect("kick bob button");
        let ban_rect = app
            .hit
            .server_settings_rows
            .iter()
            .find_map(|(a, r)| matches!(a, ServerSettingsAction::BanMember(3)).then_some(*r))
            .expect("ban mallory button");
        // No buttons on our own row.
        assert!(
            !app.hit.server_settings_rows.iter().any(|(a, _)| matches!(a, ServerSettingsAction::KickMember(1) | ServerSettingsAction::BanMember(1))),
            "no moderation buttons on self row"
        );

        // Search filters rows before drawing.
        app.server_settings.as_mut().unwrap().member_query.set("BO");
        app.draw(&mut canvas);
        assert!(
            app.hit.server_settings_rows.iter().any(|(a, _)| matches!(a, ServerSettingsAction::ViewMember(2))),
            "bob row visible under filter"
        );
        assert!(
            !app.hit.server_settings_rows.iter().any(|(a, _)| matches!(a, ServerSettingsAction::ViewMember(3))),
            "mallory filtered out"
        );
        app.server_settings.as_mut().unwrap().member_query.clear();
        app.draw(&mut canvas);

        // Kick removes the member immediately and queues the request.
        app.on_click(glam::Vec2::new(kick_rect.x + 4.0, kick_rect.y + 4.0));
        assert!(
            !app.state.guilds[&80].members.iter().any(|m| m.user.as_ref().map(|u| u.id) == Some(2)),
            "bob removed on kick"
        );
        assert!(app.pending.values().any(|p| matches!(p, Pending::Server)), "kick request queued");

        // Ban likewise.
        app.on_click(glam::Vec2::new(ban_rect.x + 4.0, ban_rect.y + 4.0));
        assert!(
            !app.state.guilds[&80].members.iter().any(|m| m.user.as_ref().map(|u| u.id) == Some(3)),
            "mallory removed on ban"
        );

        // Row click closes settings and opens the profile popout.
        let mut app = members_app(true);
        app.draw(&mut canvas);
        let row_rect = app
            .hit
            .server_settings_rows
            .iter()
            .find_map(|(a, r)| matches!(a, ServerSettingsAction::ViewMember(2)).then_some(*r))
            .expect("bob view row");
        app.on_click(glam::Vec2::new(row_rect.x + 6.0, row_rect.y + 6.0));
        assert!(app.server_settings.is_none(), "settings closes on view member");
        assert!(app.profile.is_some(), "profile popout opens");
    }

    #[test]
    fn guild_setting_cycles_wrap_and_require_manage_guild() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, User};

        fn settings_app(with_power: bool) -> crate::app::WcordApp {
            let mut app = chat_app();
            let my_roles = if with_power {
                serde_json::json!(["20"])
            } else {
                serde_json::json!([])
            };
            let guild: Guild = serde_json::from_value(serde_json::json!({
                "id": "81", "name": "Settings",
                "channels": [{"id": "61", "type": 0, "name": "chat", "guild_id": "81", "position": 0}],
                "members": [{"user": {"id": "1", "username": "alice"}, "roles": my_roles}],
                // MANAGE_GUILD = 1<<5 = 32.
                "roles": [{"id": "20", "name": "mod", "permissions": "32"}],
                "verification_level": 4,
                "explicit_content_filter": 2,
                "default_message_notifications": 1
            }))
            .unwrap();
            app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
            let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
            app.state.me = Some(me);
            app.open_server_settings(81);
            app
        }

        // No MANAGE_GUILD: cycling is a no-op (no state change, no PATCH).
        let mut app = settings_app(false);
        assert!(!app.can_manage_guild(81));
        app.cycle_guild_setting(0);
        assert_eq!(app.state.guilds[&81].verification_level, 4);
        assert!(!app.pending.values().any(|p| matches!(p, Pending::Server)));

        // With power: each cycle wraps and queues a PATCH.
        let mut app = settings_app(true);
        assert!(app.can_manage_guild(81));
        app.cycle_guild_setting(0);
        assert_eq!(app.state.guilds[&81].verification_level, 0, "verification wraps 4 -> 0");
        assert!(app.pending.values().any(|p| matches!(p, Pending::Server)), "PATCH queued");
        app.cycle_guild_setting(1);
        assert_eq!(app.state.guilds[&81].explicit_content_filter, 0, "content filter wraps 2 -> 0");
        app.cycle_guild_setting(2);
        assert_eq!(app.state.guilds[&81].default_message_notifications, 0, "notifications wraps 1 -> 0");
        app.cycle_guild_setting(2);
        assert_eq!(app.state.guilds[&81].default_message_notifications, 1);
    }

    #[test]
    fn channel_edit_nsfw_toggle_and_voice_user_limit() {
        use crate::app::{Pending, ServerSettingsAction};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;

        let mut app = chat_app();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "82", "name": "ChanEdit",
            "channels": [
                {"id": "61", "type": 0, "name": "chat", "guild_id": "82", "position": 0},
                {"id": "62", "type": 2, "name": "voice", "guild_id": "82", "position": 1}
            ],
            "members": [{"user": {"id": "1", "username": "alice"}}],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.open_server_settings(82);

        // Text channel: NSFW toggle starts from the channel flag and
        // lands optimistically on save.
        app.begin_edit_channel(61);
        assert!(!app.server_settings.as_ref().unwrap().edit_nsfw);
        app.run_server_settings_action(ServerSettingsAction::ToggleEditNsfw);
        assert!(app.server_settings.as_ref().unwrap().edit_nsfw);
        app.save_channel_edit();
        assert!(app.state.channel(61).unwrap().nsfw, "nsfw saved optimistically");
        assert!(app.pending.values().any(|p| matches!(p, Pending::Server)), "channel PATCH queued");

        // Voice channel: user limit parses and clamps to 99.
        app.begin_edit_channel(62);
        app.server_settings.as_mut().unwrap().edit_user_limit.set("15");
        app.save_channel_edit();
        assert_eq!(app.state.channel(62).unwrap().user_limit, 15);

        app.begin_edit_channel(62);
        assert_eq!(app.server_settings.as_ref().unwrap().edit_user_limit.text, "15", "prefilled from channel");
        app.server_settings.as_mut().unwrap().edit_user_limit.set("250");
        app.save_channel_edit();
        assert_eq!(app.state.channel(62).unwrap().user_limit, 99, "clamped to Discord max");

        // Blank clears back to unlimited.
        app.begin_edit_channel(62);
        app.server_settings.as_mut().unwrap().edit_user_limit.clear();
        app.save_channel_edit();
        assert_eq!(app.state.channel(62).unwrap().user_limit, 0);
    }

    #[test]
    fn webhooks_tab_create_and_delete_flow() {
        use crate::app::{Pending, ServerSettingsAction, ServerSettingsTab};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, User, Webhook};
        use wcord_core::discord::RestOutcome;

        fn webhooks_app(with_power: bool) -> crate::app::WcordApp {
            let mut app = chat_app();
            let my_roles = if with_power {
                serde_json::json!(["20"])
            } else {
                serde_json::json!([])
            };
            let guild: Guild = serde_json::from_value(serde_json::json!({
                "id": "83", "name": "Hooks",
                "channels": [
                    {"id": "61", "type": 0, "name": "chat", "guild_id": "83", "position": 0},
                    {"id": "62", "type": 2, "name": "voice", "guild_id": "83", "position": 1}
                ],
                "members": [{"user": {"id": "1", "username": "alice"}, "roles": my_roles}],
                // MANAGE_WEBHOOKS = 1<<29.
                "roles": [{"id": "20", "name": "mod", "permissions": "536870912"}]
            }))
            .unwrap();
            app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
            let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
            app.state.me = Some(me);
            app.open_server_settings(83);
            app
        }

        let webhook = |id: u64, name: &str, token: Option<&str>| -> Webhook {
            serde_json::from_value(serde_json::json!({
                "id": id.to_string(), "guild_id": "83", "channel_id": "61", "type": 1,
                "name": name, "token": token
            }))
            .unwrap()
        };

        // No MANAGE_WEBHOOKS: create/delete are no-ops.
        let mut app = webhooks_app(false);
        assert!(!app.can_manage_webhooks(83));
        app.start_webhook_create();
        assert!(!app.server_settings.as_ref().unwrap().webhook_picking);
        app.server_settings.as_mut().unwrap().webhooks = vec![webhook(70, "Alerts", None)];
        app.delete_webhook(70);
        assert_eq!(app.server_settings.as_ref().unwrap().webhooks.len(), 1);

        let mut app = webhooks_app(true);
        assert!(app.can_manage_webhooks(83));

        // Opening the tab fetches the guild webhooks.
        app.run_server_settings_action(ServerSettingsAction::Tab(ServerSettingsTab::Webhooks));
        assert!(app.pending.values().any(|p| matches!(p, Pending::Server)), "webhooks fetch queued");
        app.handle_rest(
            {
                let id = app.pending.iter().find(|(_, p)| matches!(p, Pending::Server)).map(|(id, _)| *id).unwrap();
                id
            },
            RestOutcome::GuildWebhooks(vec![webhook(70, "Alerts", Some("sekret"))]),
        );
        assert_eq!(app.server_settings.as_ref().unwrap().webhooks.len(), 1);

        // Create flow: pick channel, name it, submit, outcome appends.
        app.start_webhook_create();
        assert!(app.server_settings.as_ref().unwrap().webhook_picking);
        app.run_server_settings_action(ServerSettingsAction::PickWebhookChannel(61));
        assert_eq!(app.server_settings.as_ref().unwrap().webhook_channel, Some(61));
        app.server_settings.as_mut().unwrap().webhook_name.set("Deploy bot");
        app.submit_webhook_create();
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::CreateWebhook).then_some(*id))
            .expect("create webhook pending");
        app.handle_rest(pending_id, RestOutcome::WebhookCreated(Box::new(webhook(71, "Deploy bot", Some("tok2")))));
        {
            let settings = app.server_settings.as_ref().unwrap();
            assert_eq!(settings.webhooks.len(), 2, "created webhook appended");
            assert!(!settings.webhook_picking, "picker closes on create");
            assert_eq!(settings.webhooks[1].token.as_deref(), Some("tok2"), "token kept for Copy URL");
        }

        // Delete is optimistic and rolls back on failure.
        app.delete_webhook(70);
        assert_eq!(app.server_settings.as_ref().unwrap().webhooks.len(), 1);
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::DeleteWebhook { .. }).then_some(*id))
            .expect("delete webhook pending");
        app.handle_rest(
            pending_id,
            RestOutcome::Error { status: Some(403), message: "missing access".into(), retry_after: None },
        );
        let settings = app.server_settings.as_ref().unwrap();
        assert_eq!(settings.webhooks.len(), 2, "failed delete rolls back");
        assert_eq!(settings.webhooks[0].id, 70, "rollback restores original index");
    }

    #[test]
    fn stickers_tab_create_validation_and_delete_rollback() {
        use crate::app::{Pending, StickerCreateForm};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, Sticker, User};
        use wcord_core::discord::RestOutcome;

        fn stickers_app(with_power: bool) -> crate::app::WcordApp {
            let mut app = chat_app();
            let my_roles = if with_power {
                serde_json::json!(["20"])
            } else {
                serde_json::json!([])
            };
            let guild: Guild = serde_json::from_value(serde_json::json!({
                "id": "84", "name": "Stickers",
                "channels": [{"id": "61", "type": 0, "name": "chat", "guild_id": "84", "position": 0}],
                "members": [{"user": {"id": "1", "username": "alice"}, "roles": my_roles}],
                "roles": [{"id": "20", "name": "mod", "permissions": "1073741824"}],
                "stickers": [{"id": "90", "name": "wave", "format_type": 1, "available": true, "tags": "hello"}]
            }))
            .unwrap();
            app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
            let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
            app.state.me = Some(me);
            app.open_server_settings(84);
            app
        }

        // No MANAGE_EMOJIS: delete is a no-op.
        let mut app = stickers_app(false);
        app.delete_sticker(90);
        assert_eq!(app.state.guilds[&84].stickers.len(), 1);

        let mut app = stickers_app(true);
        assert!(app.can_manage_emojis(84));

        // Form validation: tags required, name 2-32 chars.
        let mut form = StickerCreateForm::default();
        form.file = std::path::PathBuf::from("/tmp/wave.png");
        form.name.set("w");
        form.tags.set("hello");
        app.server_settings.as_mut().unwrap().sticker_form = Some(form.clone());
        app.save_sticker_create();
        assert!(app.server_settings.as_ref().unwrap().sticker_form.is_some(), "short name keeps form open");
        form.name.set("wave");
        form.tags.clear();
        app.server_settings.as_mut().unwrap().sticker_form = Some(form);
        app.save_sticker_create();
        assert!(app.server_settings.as_ref().unwrap().sticker_form.is_some(), "missing tags keeps form open");
        assert!(!app.pending.values().any(|p| matches!(p, Pending::CreateSticker)));

        // Valid submit queues the upload; outcome appends the sticker.
        app.server_settings.as_mut().unwrap().sticker_form.as_mut().unwrap().tags.set("hello, wave");
        app.save_sticker_create();
        assert!(app.server_settings.as_ref().unwrap().sticker_form.is_none(), "form closes on submit");
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::CreateSticker).then_some(*id))
            .expect("create sticker pending");
        app.handle_rest(
            pending_id,
            RestOutcome::GuildStickerCreated(Sticker { id: 91, name: "wave".into(), description: None, tags: Some("hello, wave".into()), format_type: 1, available: true }),
        );
        assert_eq!(app.state.guilds[&84].stickers.len(), 2, "created sticker appended");

        // Delete optimistic + rollback.
        app.delete_sticker(90);
        assert_eq!(app.state.guilds[&84].stickers.len(), 1);
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::DeleteSticker { .. }).then_some(*id))
            .expect("delete sticker pending");
        app.handle_rest(
            pending_id,
            RestOutcome::Error { status: Some(403), message: "missing access".into(), retry_after: None },
        );
        assert_eq!(app.state.guilds[&84].stickers.len(), 2, "failed delete rolls back");
        assert_eq!(app.state.guilds[&84].stickers[0].id, 90, "rollback restores index");
    }

    #[test]
    fn audit_filter_cycles_and_refetches() {
        use crate::app::{AUDIT_ACTION_FILTERS, Pending};
        use wcord_core::discord::model::AuditLogEntry;

        let mut app = chat_app();
        app.open_server_settings(10);
        let entry: AuditLogEntry = serde_json::from_value(serde_json::json!({
            "id": "100", "target_id": "11", "action_type": 3, "user_id": "1", "changes": []
        }))
        .unwrap();
        app.server_settings.as_mut().unwrap().audit_entries = vec![entry];
        assert_eq!(app.audit_action_filter(), None, "starts unfiltered");

        app.cycle_audit_filter();
        {
            let settings = app.server_settings.as_ref().unwrap();
            assert_eq!(settings.audit_filter_idx, 1);
            assert!(settings.audit_entries.is_empty(), "entries cleared for refetch");
            assert!(settings.audit_loading);
        }
        assert_eq!(app.audit_action_filter(), AUDIT_ACTION_FILTERS[1].0);
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::AuditFetch { append: false })),
            "refetch queued on cycle"
        );

        // Cycling through every filter wraps back to all actions.
        for _ in 1..AUDIT_ACTION_FILTERS.len() {
            app.cycle_audit_filter();
        }
        assert_eq!(app.server_settings.as_ref().unwrap().audit_filter_idx, 0);
        assert_eq!(app.audit_action_filter(), None);
    }

    #[test]
    fn role_icon_clear_and_pending_upload_flow() {
        use crate::app::{Pending, ServerSettingsAction};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;

        let mut app = chat_app();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "85", "name": "Icons",
            "channels": [{"id": "61", "type": 0, "name": "chat", "guild_id": "85", "position": 0}],
            "members": [{"user": {"id": "1", "username": "alice"}}],
            "roles": [{"id": "20", "name": "mod", "icon": "abc123", "position": 1}]
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        app.open_server_settings(85);

        // Removing the icon sends a clear and drops it locally.
        app.begin_edit_role(20);
        app.run_server_settings_action(ServerSettingsAction::RemoveRoleIcon);
        assert!(app.server_settings.as_ref().unwrap().role_icon_cleared);
        app.save_role();
        assert_eq!(app.state.guilds[&85].roles[0].icon, None, "cleared icon removed locally");
        assert!(app.pending.values().any(|p| matches!(p, Pending::Server)), "role PATCH queued");
        {
            let settings = app.server_settings.as_ref().unwrap();
            assert!(!settings.role_icon_cleared && settings.role_icon_uri.is_none(), "editor icon state resets after save");
        }

        // A pending upload keeps the old hash until the gateway syncs.
        app.state.guilds.get_mut(&85).unwrap().roles[0].icon = Some("abc123".into());
        app.begin_edit_role(20);
        app.server_settings.as_mut().unwrap().role_icon_uri = Some("data:image/png;base64,aGk=".into());
        app.save_role();
        assert_eq!(
            app.state.guilds[&85].roles[0].icon.as_deref(),
            Some("abc123"),
            "upload does not overwrite the hash locally"
        );
    }

    #[test]
    fn automod_tab_fetch_create_delete_flow() {
        use crate::app::{AutoModCreateForm, Pending, ServerSettingsAction, ServerSettingsTab};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{AutoModRule, Guild, User};
        use wcord_core::discord::RestOutcome;

        let mut app = chat_app();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "86", "name": "Automod", "owner_id": "1",
            "channels": [{"id": "61", "type": 0, "name": "chat", "guild_id": "86", "position": 0}],
            "members": [{"user": {"id": "1", "username": "alice"}}],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));
        let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
        app.state.me = Some(me);
        app.open_server_settings(86);
        assert!(app.can_manage_guild(86), "owner can manage automod");

        // Opening the tab fetches rules into state.
        app.run_server_settings_action(ServerSettingsAction::Tab(ServerSettingsTab::AutoMod));
        assert!(app.pending.values().any(|p| matches!(p, Pending::Server)), "automod fetch queued");
        let rule = |id: u64, name: &str| -> AutoModRule {
            serde_json::from_value(serde_json::json!({
                "id": id.to_string(), "guild_id": "86", "name": name, "trigger_type": 1,
                "event_type": 1, "enabled": true, "actions": [{"type": 1}],
                "trigger_metadata": {"keyword_filter": ["cat*", "dog"]}
            }))
            .unwrap()
        };
        let pending_id = app.pending.iter().find(|(_, p)| matches!(p, Pending::Server)).map(|(id, _)| *id).unwrap();
        app.handle_rest(pending_id, RestOutcome::GuildAutoModRules { guild_id: 86, rules: vec![rule(80, "Block keywords")] });
        assert_eq!(app.state.automod_rules[&86].len(), 1);

        // Gateway create upserts too.
        app.state.apply(&GatewayEvent::AutoModRuleCreate(Box::new(rule(81, "Second"))));
        assert_eq!(app.state.automod_rules[&86].len(), 2);

        // Keyword create: empty keywords keep the form open, valid submits.
        let mut form = AutoModCreateForm::default();
        form.name.set("Block keywords");
        app.server_settings.as_mut().unwrap().automod_form = Some(form);
        app.save_automod_create();
        assert!(app.server_settings.as_ref().unwrap().automod_form.is_some(), "no keywords -> form stays");
        app.server_settings.as_mut().unwrap().automod_form.as_mut().unwrap().keywords.set("spam, eggs");
        app.save_automod_create();
        assert!(app.server_settings.as_ref().unwrap().automod_form.is_none());
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::CreateAutoMod).then_some(*id))
            .expect("create automod pending");
        app.handle_rest(pending_id, RestOutcome::AutoModRuleCreated(Box::new(rule(82, "Block keywords"))));
        assert_eq!(app.state.automod_rules[&86].len(), 3, "created rule appended");

        // Mention-limit validation.
        let mut form = AutoModCreateForm::default();
        form.preset = 1;
        form.limit.set("0");
        app.server_settings.as_mut().unwrap().automod_form = Some(form);
        app.save_automod_create();
        assert!(app.server_settings.as_ref().unwrap().automod_form.is_some(), "limit 0 rejected");
        app.server_settings.as_mut().unwrap().automod_form.as_mut().unwrap().limit.set("51");
        app.save_automod_create();
        assert!(app.server_settings.as_ref().unwrap().automod_form.is_some(), "limit 51 rejected");
        app.server_settings.as_mut().unwrap().automod_form = None;

        // Delete optimistic + rollback on failure; gateway delete removes.
        app.delete_automod_rule(80);
        assert_eq!(app.state.automod_rules[&86].len(), 2);
        let pending_id = app
            .pending
            .iter()
            .find_map(|(id, p)| matches!(p, Pending::DeleteAutoMod { .. }).then_some(*id))
            .expect("delete automod pending");
        app.handle_rest(
            pending_id,
            RestOutcome::Error { status: Some(403), message: "missing access".into(), retry_after: None },
        );
        assert_eq!(app.state.automod_rules[&86].len(), 3, "failed delete rolls back");
        assert_eq!(app.state.automod_rules[&86][0].id, 80, "rollback restores index");
        app.state.apply(&GatewayEvent::AutoModRuleDelete { guild_id: 86, rule_id: 80 });
        assert_eq!(app.state.automod_rules[&86].len(), 2, "gateway delete removes");
    }

    #[test]
    fn ptt_settings_toggle_and_key_cycle() {
        use crate::app::SettingsEntry;

        let mut app = chat_app();
        assert_eq!(app.config.voice_mode, "open", "open mic by default");
        assert_eq!(app.config.ptt_key, "alt_right");
        assert_eq!(app.config.voice_threshold, 0.5);

        app.activate_settings(SettingsEntry::CycleVoiceMode);
        assert_eq!(app.config.voice_mode, "ptt");
        app.activate_settings(SettingsEntry::CyclePttKey);
        assert_eq!(app.config.ptt_key, "alt_left");
        app.activate_settings(SettingsEntry::CyclePttKey);
        assert_eq!(app.config.ptt_key, "ctrl_right");
        app.activate_settings(SettingsEntry::CyclePttKey);
        assert_eq!(app.config.ptt_key, "caps_lock");
        app.activate_settings(SettingsEntry::CyclePttKey);
        assert_eq!(app.config.ptt_key, "alt_right", "key cycle wraps");

        // Voice mode cycles open -> ptt -> activity -> open; the
        // sensitivity slider sets and clamps the threshold.
        app.activate_settings(SettingsEntry::CycleVoiceMode);
        assert_eq!(app.config.voice_mode, "activity");
        app.activate_settings(SettingsEntry::CycleVoiceMode);
        assert_eq!(app.config.voice_mode, "open");

        app.set_voice_threshold(1.5);
        assert_eq!(app.config.voice_threshold, 1.0, "threshold clamps high");
        app.set_voice_threshold(-1.0);
        assert_eq!(app.config.voice_threshold, 0.0, "threshold clamps low");
        app.set_voice_threshold(0.25);
        assert_eq!(app.config.voice_threshold, 0.25);

        // Noise suppression defaults off and toggles.
        assert!(!app.config.noise_suppression);
        app.activate_settings(SettingsEntry::ToggleNoiseSuppression);
        assert!(app.config.noise_suppression);
        app.activate_settings(SettingsEntry::ToggleNoiseSuppression);
        assert!(!app.config.noise_suppression);

        // AGC defaults off and toggles like NS.
        assert!(!app.config.agc);
        app.activate_settings(SettingsEntry::ToggleAgc);
        assert!(app.config.agc);
    }

    #[test]
    fn audit_user_filter_cycles_known_actors() {
        use crate::app::Pending;
        use wcord_core::discord::model::AuditLogEntry;
        use wcord_core::discord::RestOutcome;

        let mut app = chat_app();
        app.open_server_settings(10);
        let entry = |id: u64, user_id: u64| -> AuditLogEntry {
            serde_json::from_value(serde_json::json!({
                "id": id.to_string(), "target_id": "11", "action_type": 3, "user_id": user_id.to_string(), "changes": []
            }))
            .unwrap()
        };

        // First fetch collects distinct actors in order.
        app.fetch_audit_log();
        let pending_id = app.pending.iter().find_map(|(id, p)| matches!(p, Pending::AuditFetch { append: false }).then_some(*id)).unwrap();
        app.handle_rest(
            pending_id,
            RestOutcome::AuditLog { entries: vec![entry(100, 7), entry(99, 1), entry(98, 7)], users: Vec::new() },
        );
        assert_eq!(app.server_settings.as_ref().unwrap().audit_actors, vec![7, 1]);
        assert_eq!(app.audit_user_filter(), None);

        app.cycle_audit_user();
        assert_eq!(app.audit_user_filter(), Some(7));
        assert!(app.pending.values().any(|p| matches!(p, Pending::AuditFetch { append: false })));
        app.cycle_audit_user();
        assert_eq!(app.audit_user_filter(), Some(1));
        app.cycle_audit_user();
        assert_eq!(app.audit_user_filter(), None, "wraps back to anyone");

        // A later page without the selected actor drops the filter.
        app.cycle_audit_user();
        assert_eq!(app.audit_user_filter(), Some(7));
        let pending_id = app.pending.iter().find_map(|(id, p)| matches!(p, Pending::AuditFetch { append: false }).then_some(*id)).unwrap();
        app.handle_rest(
            pending_id,
            RestOutcome::AuditLog { entries: vec![entry(97, 1)], users: Vec::new() },
        );
        assert_eq!(app.audit_user_filter(), None, "stale actor selection dropped");
        assert_eq!(app.server_settings.as_ref().unwrap().audit_actors, vec![1]);
    }

    #[test]
    fn user_volumes_persist_and_restore() {
        use std::sync::Arc;
        use wcord_core::discord::voice::VoiceEvent;
        use wcord_core::{Config, Network};
        use yhandi_engine::ui::TextMeasurer;

        let mut app = chat_app();
        app.set_user_volume(42, 1.5);
        app.set_user_volume(7, 0.25);
        assert_eq!(app.user_volume(42), 1.5);
        assert!(app.config.user_volumes.contains(&(42, 1.5)), "{:?}", app.config.user_volumes);
        assert!(app.config.user_volumes.contains(&(7, 0.25)));
        // Re-setting the same rounded value is a no-op for storage.
        app.set_user_volume(42, 1.504);
        assert_eq!(app.config.user_volumes.iter().filter(|(id, _)| *id == 42).count(), 1);

        // A fresh app built from the same config restores the volumes.
        let waker: wcord_core::Waker = Arc::new(|| {});
        let network = Network::spawn(waker.clone(), "ws://127.0.0.1:1".into(), "http://127.0.0.1:1".into(), None);
        let restored = crate::app::WcordApp::new(
            network,
            app.config.clone(),
            TextMeasurer::new(7.5, 9.6),
            waker,
        );
        assert_eq!(restored.user_volume(42), 1.5, "volume restored from config");
        assert_eq!(restored.user_volume(7), 0.25);
        assert_eq!(restored.user_volume(99), 1.0, "unknown user defaults to unity");

        // Connected replays the voice mode without panicking.
        let mut app = chat_app();
        app.config.voice_mode = "activity".to_string();
        app.handle_voice(VoiceEvent::Connected { ssrc: 1 });
        assert!(app.voice_connected);
        let _ = Config::default();
    }

    #[test]
    fn streamer_mode_gates_email_and_sounds() {
        use crate::app::SettingsEntry;

        let mut app = chat_app();
        assert!(!app.config.streamer_mode);

        app.email_revealed = true;
        app.activate_settings(SettingsEntry::ToggleStreamerMode);
        assert!(app.config.streamer_mode);
        assert!(!app.email_revealed, "enabling streamer mode hides the email");

        // Reveal is refused while streamer mode is on.
        app.activate_settings(SettingsEntry::ToggleEmailReveal);
        assert!(!app.email_revealed);

        app.activate_settings(SettingsEntry::ToggleStreamerMode);
        assert!(!app.config.streamer_mode);
        app.activate_settings(SettingsEntry::ToggleEmailReveal);
        assert!(app.email_revealed, "reveal works again with streamer mode off");
    }

    #[test]
    fn guild_menu_invite_and_leave_server_flow() {
        use crate::app::Pending;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        let (_, guild_rect) = app
            .hit
            .guild_buttons
            .iter()
            .find(|(id, _)| *id == Some(10))
            .cloned()
            .expect("guild button");

        // Invite people queues an invite create for the first text channel.
        app.on_right_click(glam::Vec2::new(guild_rect.x + 4.0, guild_rect.y + 4.0));
        app.draw(&mut canvas);
        let menu = app.context_menu.clone().expect("guild menu");
        assert!(menu.entries.iter().any(|e| e.label == "Invite people"), "invite entry present");
        assert!(
            menu.entries.iter().any(|e| e.label == "Leave server"),
            "non-owner sees Leave server: {:?}",
            menu.entries.iter().map(|e| e.label.as_str()).collect::<Vec<_>>()
        );
        let (_, invite_row) = app
            .hit
            .context_rows
            .iter()
            .find(|(index, _)| menu.entries.get(*index).map(|e| e.label == "Invite people").unwrap_or(false))
            .cloned()
            .expect("invite row");
        app.on_click(glam::Vec2::new(invite_row.x + 6.0, invite_row.y + 6.0));
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::InvitePeopleCopy)),
            "invite create queued"
        );

        // Leave asks for confirmation in place, then removes the guild.
        app.draw(&mut canvas);
        app.on_right_click(glam::Vec2::new(guild_rect.x + 4.0, guild_rect.y + 4.0));
        app.draw(&mut canvas);
        let menu = app.context_menu.clone().expect("guild menu again");
        let (_, leave_row) = app
            .hit
            .context_rows
            .iter()
            .find(|(index, _)| menu.entries.get(*index).map(|e| e.label == "Leave server").unwrap_or(false))
            .cloned()
            .expect("leave row");
        app.on_click(glam::Vec2::new(leave_row.x + 6.0, leave_row.y + 6.0));
        let confirm_menu = app.context_menu.clone().expect("confirm menu replaces guild menu");
        assert!(
            confirm_menu.entries.iter().any(|e| e.label.contains("Confirm")),
            "confirmation entry shown: {:?}",
            confirm_menu.entries.iter().map(|e| e.label.as_str()).collect::<Vec<_>>()
        );
        assert!(app.state.guilds.contains_key(&10), "guild still present before confirming");
        app.draw(&mut canvas);
        let (_, confirm_row) = app
            .hit
            .context_rows
            .iter()
            .find(|(index, _)| confirm_menu.entries.get(*index).map(|e| e.label.contains("Confirm")).unwrap_or(false))
            .cloned()
            .expect("confirm row");
        app.on_click(glam::Vec2::new(confirm_row.x + 6.0, confirm_row.y + 6.0));
        assert!(!app.state.guilds.contains_key(&10), "guild removed after confirming leave");
        assert!(app.active_guild != Some(10), "active guild cleared");
        assert!(app.pending.values().any(|p| matches!(p, Pending::Server)), "leave request queued");
    }

    #[test]
    fn collapsible_items_expand_and_collapse_on_header_click() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Message;

        let mut app = chat_app();
        app.state.gateway_session_id = "sess".into();
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "61", "channel_id": "11", "content": "", "flags": 32768,
            "author": {"id": "9", "username": "robot", "bot": true},
            "timestamp": "2026-12-08T15:53:20.123000+00:00",
            "application_id": "9",
            "components": [
                {"type": 24, "items": [
                    {"label": "Hidden item", "description": "tap to open",
                     "components": [{"type": 10, "content": "hidden treasure"}]},
                    {"label": "Open item", "expanded": true,
                     "components": [{"type": 10, "content": "already visible"}]}
                ]}
            ]
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::MessageCreate(Box::new(message)));

        let mut canvas = test_canvas();
        let draw_text = |app: &mut WcordApp, canvas: &mut yhandi_engine::ui::UiCanvas| -> String {
            canvas.texts.clear();
            app.draw(canvas);
            canvas.texts.iter().flat_map(|c| c.spans.iter().map(|s| s.text.clone())).collect::<Vec<_>>().join("\n")
        };
        let text = draw_text(&mut app, &mut canvas);
        assert!(text.contains("Hidden item") && text.contains("tap to open"), "collapsed header + description drawn:\n{text}");
        assert!(!text.contains("hidden treasure"), "collapsed children stay hidden");
        assert!(text.contains("already visible"), "expanded-by-default item shows children");
        assert_eq!(app.hit.collapsible_headers.len(), 2);

        // Clicking the first header expands it.
        let rect = app.hit.collapsible_headers[0].1;
        app.on_click(glam::Vec2::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0));
        let text = draw_text(&mut app, &mut canvas);
        assert!(text.contains("hidden treasure"), "click expands the item");

        // Clicking the second (expanded) header collapses it.
        let rect = app.hit.collapsible_headers[1].1;
        app.on_click(glam::Vec2::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0));
        let text = draw_text(&mut app, &mut canvas);
        assert!(!text.contains("already visible"), "click collapses the open item");
        assert!(text.contains("hidden treasure"), "first item stays expanded");
    }

    #[test]
    fn select_menu_opens_and_submits_the_pick() {
        use crate::app::Pending;
        let mut app = component_app();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        let bar = app.hit.component_buttons.iter().find(|h| h.custom_id == "menu").unwrap().rect;
        app.on_click(glam::Vec2::new(bar.x + 5.0, bar.y + 5.0));
        assert!(app.open_select.is_some(), "select popup opened");
        app.draw(&mut canvas);
        assert_eq!(app.hit.select_rows.len(), 2, "both options drawn");
        let pear = app.hit.select_rows.iter().find(|(v, _)| v == "pear").unwrap().1;
        app.on_click(glam::Vec2::new(pear.x + 5.0, pear.y + 5.0));
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::Component)),
            "single pick submitted at once"
        );
        assert!(app.open_select.is_none(), "popup closed after submitting");
    }

    #[test]
    fn multi_select_toggles_then_submits_on_bar_click() {
        use crate::app::{ComponentHit, Pending};
        let mut app = chat_app();
        app.state.gateway_session_id = "sess".into();
        let hit = ComponentHit {
            channel_id: 11,
            message_id: 77,
            application_id: 9,
            message_flags: 0,
            custom_id: "multi".into(),
            component_type: 3,
            url: None,
            options: vec![
                ("A".into(), "a".into(), String::new()),
                ("B".into(), "b".into(), String::new()),
            ],
            placeholder: "pick".into(),
            min_values: 1,
            max_values: 2,
            default_values: Vec::new(),
            rect: crate::app::Rect::new(10.0, 10.0, 200.0, 32.0),
            menu_ordinal: 0,
            menu_groups: Vec::new(),
        };
        app.click_component(&hit);
        assert!(app.open_select.is_some());
        app.choose_select_option("a");
        app.choose_select_option("b");
        assert_eq!(app.open_select.as_ref().unwrap().selected.len(), 2);
        app.choose_select_option("a");
        assert_eq!(app.open_select.as_ref().unwrap().selected.len(), 1, "toggling removes");
        app.click_component(&hit);
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::Component)),
            "bar click submitted the multi-pick"
        );
        assert!(app.open_select.is_none());
    }

    #[test]
    fn autocomplete_request_is_debounced_sent_and_answered() {
        use crate::app::Pending;
        use std::time::{Duration, Instant};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::CommandOptionChoice;

        let mut app = slash_app();
        app.state.gateway_session_id = "sess".into();
        app.composer.set("/search ap");
        app.update_slashes();
        assert!(!app.slash_open, "no choices until the app answers");
        let pending = app.autocomplete_pending.clone().expect("autocomplete queued");
        assert_eq!(
            pending.options,
            serde_json::json!([{"type": 3, "name": "query", "value": "ap", "focused": true}])
        );
        // Debounce: not sent until the deadline passes.
        app.tick();
        assert!(app.autocomplete_pending.is_some(), "still waiting out the debounce");
        app.autocomplete_pending.as_mut().unwrap().due = Instant::now() - Duration::from_secs(1);
        app.tick();
        assert!(app.autocomplete_pending.is_none(), "sent after the pause");
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::Autocomplete)),
            "type-4 interaction queued"
        );
        let nonce = app.autocomplete_nonce.clone();
        assert!(!nonce.is_empty());
        // Same text again does not re-queue.
        app.update_slashes();
        assert!(app.autocomplete_pending.is_none(), "identical text is deduped");

        let choices: Vec<CommandOptionChoice> = serde_json::from_value(serde_json::json!([
            {"name": "Apple", "value": "apple"},
            {"name": "Apricot", "value": "apricot"},
        ]))
        .unwrap();
        app.handle_gateway(GatewayEvent::AutocompleteResult { nonce: Some(nonce), choices });
        assert!(app.slash_open, "answer opens the popup");
        assert_eq!(
            app.slash_results.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
            ["Apple", "Apricot"]
        );
        app.choose_slash(0);
        assert_eq!(app.composer.text, "/search apple ");
    }

    #[test]
    fn stale_autocomplete_results_are_ignored() {
        use std::time::{Duration, Instant};
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::CommandOptionChoice;

        let mut app = slash_app();
        app.state.gateway_session_id = "sess".into();
        app.composer.set("/search ap");
        app.update_slashes();
        app.autocomplete_pending.as_mut().unwrap().due = Instant::now() - Duration::from_secs(1);
        app.tick();
        assert!(!app.autocomplete_nonce.is_empty());

        let choices: Vec<CommandOptionChoice> = serde_json::from_value(serde_json::json!([
            {"name": "Apple", "value": "apple"},
        ]))
        .unwrap();
        app.handle_gateway(GatewayEvent::AutocompleteResult {
            nonce: Some("not-the-latest".into()),
            choices,
        });
        assert!(app.autocomplete_choices.is_empty(), "stale nonce dropped");
        assert!(!app.slash_open);
    }

    #[test]
    fn autocomplete_focuses_inside_subcommand_groups() {
        let mut app = slash_app();
        app.state.gateway_session_id = "sess".into();
        app.composer.set("/cfg set key ap");
        app.update_slashes();
        let pending = app.autocomplete_pending.clone().expect("nested autocomplete queued");
        assert_eq!(
            pending.options,
            serde_json::json!([{"type": 2, "name": "set", "options": [
                {"type": 1, "name": "key", "options": [
                    {"type": 3, "name": "query", "value": "ap", "focused": true},
                ]},
            ]}])
        );
    }

    #[test]
    fn static_choices_complete_the_argument() {
        let mut app = slash_app();
        app.state.gateway_session_id = "sess".into();
        app.composer.set("/size S");
        app.update_slashes();
        assert!(app.slash_open);
        assert_eq!(app.slash_results.first().map(|c| c.label.as_str()), Some("Small"));
        app.choose_slash(0);
        assert_eq!(app.composer.text, "/size s ", "the choice value is inserted");
        assert!(app.autocomplete_pending.is_none(), "static choices need no network");
    }

    #[test]
    fn the_quick_switcher_filters_and_jumps() {
        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        app.open_quick_switcher();
        assert!(app.quick_open);
        // The seeded guild channel is listed.
        assert!(app.quick_results.iter().any(|(id, label)| *id == 11 && label.contains("general")));
        // Filtering narrows the list.
        app.quick.insert("general");
        app.refresh_quick_switcher();
        assert!(app.quick_results.iter().all(|(_, label)| label.to_lowercase().contains("general")));
        app.draw(&mut canvas);
        let (index, row) = app.hit.quick_rows.first().cloned().expect("quick row");
        app.on_click(glam::Vec2::new(row.x + 8.0, row.y + 8.0));
        assert!(!app.quick_open);
        assert_eq!(app.active_channel, Some(app.quick_results.get(index).map(|(id, _)| *id).unwrap_or(11)));
    }

    #[test]
    fn last_channel_persists_and_stale_entries_are_ignored() {
        let mut app = chat_app();
        app.select_channel(14);
        assert_eq!(app.config.last_channels, vec![(10, 14)], "selection persisted to config");
        // Switching back and re-selecting the same channel does not
        // duplicate or drop the entry.
        app.select_channel(11);
        app.select_channel(14);
        assert_eq!(app.config.last_channels, vec![(10, 14)]);
        // A stale restored channel (deleted since) falls back cleanly.
        app.last_channel.insert(10, 999_999);
        app.active_guild = None;
        app.select_guild(Some(10));
        assert_ne!(app.active_channel, Some(999_999));
        assert!(app.active_channel.is_some(), "falls back to a real channel");

        // DMs persist under guild key 0 and restore on entering DM view.
        use wcord_core::discord::model::Channel;
        let dm: Channel = serde_json::from_value(serde_json::json!({
            "id": "30", "type": 1,
            "recipients": [{"id": "2", "username": "bob"}]
        }))
        .unwrap();
        app.state.insert_channel(dm);
        app.select_channel(30);
        assert!(
            app.config.last_channels.contains(&(0, 30)),
            "DM selection persisted under guild 0: {:?}",
            app.config.last_channels
        );
        app.active_guild = Some(10);
        app.select_guild(None);
        assert_eq!(app.active_channel, Some(30), "last DM restored");
    }

    #[test]
    fn last_guild_is_persisted_and_preferred_on_startup() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::Guild;

        let mut app = chat_app();
        app.select_channel(14);
        assert_eq!(app.config.last_guild, Some(10), "active guild persisted on selection");

        let guild2: Guild = serde_json::from_value(serde_json::json!({
            "id": "20", "name": "Other",
            "channels": [{"id": "24", "type": 0, "name": "general", "guild_id": "20", "position": 0}],
            "members": [{"user": {"id": "1", "username": "alice"}}],
            "roles": []
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild2)));
        app.config.last_guild = Some(20);
        app.active_guild = None;
        app.active_channel = None;
        app.auto_selected = false;
        app.auto_select();
        assert_eq!(app.active_guild, Some(20), "startup prefers the last guild over rail order");
        assert_eq!(app.active_channel, Some(24));
    }

    #[test]
    fn startup_restores_last_dm_when_no_guild_was_picked() {
        use wcord_core::discord::model::Channel;

        let mut app = chat_app();
        let dm: Channel = serde_json::from_value(serde_json::json!({
            "id": "30", "type": 1,
            "recipients": [{"id": "2", "username": "bob"}]
        }))
        .unwrap();
        app.state.insert_channel(dm);
        app.config.last_guild = None;
        app.last_channel.insert(0, 30);
        app.active_guild = None;
        app.active_channel = None;
        app.auto_selected = false;
        app.auto_select();
        assert_eq!(app.active_channel, Some(30), "last DM restored on startup");
        assert_eq!(app.active_guild, None);
    }

    #[test]
    fn drafts_persist_to_config_and_restore_on_startup() {
        use std::sync::Arc;
        use wcord_core::discord::model::Message;
        use wcord_core::{Config, Network};
        use yhandi_engine::ui::TextMeasurer;

        // Parking a draft syncs it into config.
        let mut app = chat_app();
        app.select_channel(11);
        app.composer.set("half-typed thought");
        let target: Message = app.state.messages(11).next().unwrap().clone();
        app.reply_to = Some(crate::app::ReplyTarget {
            channel_id: 11,
            message_id: target.id,
            author: target.author.display_name().to_string(),
        });
        app.select_channel(14);
        assert_eq!(app.config.drafts.len(), 1, "draft persisted: {:?}", app.config.drafts);
        assert_eq!(app.config.drafts[0].channel_id, 11);
        assert_eq!(app.config.drafts[0].text, "half-typed thought");
        assert_eq!(app.config.drafts[0].reply_to, Some(target.id));

        // A fresh app built from that config restores the draft.
        let waker: wcord_core::Waker = Arc::new(|| {});
        let network = Network::spawn(waker.clone(), "ws://127.0.0.1:1".into(), "http://127.0.0.1:1".into(), None);
        let mut config = test_config();
        config.drafts = app.config.drafts.clone();
        let mut app2 = crate::app::WcordApp::new(network, config, TextMeasurer::new(7.5, 9.6), waker);
        app2.state.apply(&wcord_core::discord::gateway::GatewayEvent::GuildCreate(Box::new(
            app.state.guilds.get(&10).unwrap().clone(),
        )));
        app2.select_channel(11);
        assert_eq!(app2.composer.text, "half-typed thought", "draft restored into the composer");
        assert_eq!(app2.reply_to.as_ref().map(|r| r.message_id), Some(target.id));

        // Sending clears the persisted draft.
        app2.send_composer();
        assert!(app2.config.drafts.is_empty(), "sent draft no longer persisted");
    }

    #[test]
    fn quick_switcher_can_start_a_dm_with_a_friend() {
        use crate::app::Pending;
        use wcord_core::discord::model::Relationship;

        let mut app = chat_app();
        let relationship: Relationship = serde_json::from_value(serde_json::json!({
            "id": "42", "type": 1,
            "user": {"id": "42", "username": "zoe"}
        }))
        .unwrap();
        app.relationships = vec![relationship];
        app.open_quick_switcher();
        let index = app
            .quick_results
            .iter()
            .position(|(_, label)| label.contains("new DM"))
            .expect("friend appears as a new-DM entry");
        app.quick_choose(index);
        assert!(!app.quick_open, "switcher closes after choosing");
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::CreateDm { recipient_id: 42 })),
            "a DM creation request is queued"
        );
    }

    #[test]
    fn server_settings_manage_channels_and_names() {
        use crate::app::{ServerSettingsAction, ServerSettingsTab};
        use winit::keyboard::Key;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);

        // The guild's menu opens the server settings panel.
        let (guild, guild_rect) = app
            .hit
            .guild_buttons
            .iter()
            .find(|(id, _)| *id == Some(10))
            .cloned()
            .expect("guild button");
        assert_eq!(guild, Some(10));
        app.on_right_click(glam::Vec2::new(guild_rect.x + 4.0, guild_rect.y + 4.0));
        let menu = app.context_menu.clone().expect("guild menu");
        // Menu rows exist after the next redraw.
        app.draw(&mut canvas);
        let (_, row) = app
            .hit
            .context_rows
            .iter()
            .find(|(index, _)| menu.entries.get(*index).map(|e| e.label == "Server settings").unwrap_or(false))
            .cloned()
            .expect("server settings row");
        app.on_click(glam::Vec2::new(row.x + 8.0, row.y + 8.0));
        assert!(app.server_settings.is_some());
        app.draw(&mut canvas);
        assert!(app.hit.server_settings_panel.w > 700.0);
        assert_eq!(app.hit.server_settings_tabs.len(), 11, "overview/channels/roles/invites/bans/audit/emojis/members/webhooks/stickers/automod");

        // Channels tab: focus the name field, type, create.
        let (_, channels_tab) = app
            .hit
            .server_settings_tabs
            .iter()
            .find(|(tab, _)| *tab == ServerSettingsTab::Channels)
            .cloned()
            .expect("channels tab");
        app.on_click(glam::Vec2::new(channels_tab.x + 8.0, channels_tab.y + 8.0));
        assert_eq!(app.server_settings.as_ref().map(|s| s.tab), Some(ServerSettingsTab::Channels));
        app.draw(&mut canvas);
        let input = app.hit.server_channel_input;
        app.on_click(glam::Vec2::new(input.x + 5.0, input.y + 5.0));
        assert!(app.server_settings.as_ref().map(|s| s.channel_focused).unwrap_or(false));
        app.server_settings_key(&Key::Character("new".into()));
        assert_eq!(app.server_settings.as_ref().map(|s| s.channel_name.text.clone()), Some("new".into()));
        app.server_settings_key(&Key::Named(winit::keyboard::NamedKey::Enter));
        // Creating clears the field.
        assert_eq!(app.server_settings.as_ref().map(|s| s.channel_name.text.clone()), Some(String::new()));

        // Overview: focus the server name, edit, save.
        let (_, overview) = app
            .hit
            .server_settings_tabs
            .iter()
            .find(|(tab, _)| *tab == ServerSettingsTab::Overview)
            .cloned()
            .expect("overview tab");
        app.on_click(glam::Vec2::new(overview.x + 8.0, overview.y + 8.0));
        app.draw(&mut canvas);
        let name_input = app.hit.server_name_input;
        app.on_click(glam::Vec2::new(name_input.x + 5.0, name_input.y + 5.0));
        assert!(app.server_settings.as_ref().map(|s| s.name_focused).unwrap_or(false));
        app.server_settings_key(&Key::Named(winit::keyboard::NamedKey::End));
        app.server_settings_key(&Key::Character("!".into()));
        assert!(app.server_settings.as_ref().map(|s| s.name.text.ends_with('!')).unwrap_or(false));
        app.run_server_settings_action(ServerSettingsAction::SaveName);

        // Esc first drops input focus, then closes the panel.
        app.server_settings_key(&Key::Named(winit::keyboard::NamedKey::Escape));
        assert!(app.server_settings.as_ref().map(|s| !s.name_focused).unwrap_or(false));
        app.server_settings_key(&Key::Named(winit::keyboard::NamedKey::Escape));
        assert!(app.server_settings.is_none());
    }

    #[test]
    fn the_threads_browser_lists_and_opens_threads() {
        use wcord_core::discord::model::Channel;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.draw(&mut canvas);
        let button = app.hit.threads_button;
        app.on_click(glam::Vec2::new(button.x + 4.0, button.y + 4.0));
        assert!(app.threads_open);
        assert!(app.threads_loading);
        assert_eq!(app.threads_channel, Some(11));

        // As if the REST reply arrived with one active thread.
        let thread: Channel = serde_json::from_value(serde_json::json!({
            "id": "30",
            "type": 11,
            "name": "a thread",
            "guild_id": "10",
            "parent_id": "11",
            "thread_metadata": {"archived": false},
            "message_count": 3,
            "member_count": 2
        }))
        .unwrap();
        app.active_threads = vec![thread];
        app.threads_loading = false;
        app.draw(&mut canvas);
        let (id, row) = app.hit.threads_rows.first().cloned().expect("thread row");
        assert_eq!(id, 30);
        app.on_click(glam::Vec2::new(row.x + 8.0, row.y + 8.0));
        assert_eq!(app.active_channel, Some(30), "the thread opens");
    }

    #[test]
    fn threads_browser_seeds_from_state_and_survives_rest_failure() {
        use crate::app::Pending;
        use wcord_core::discord::model::Channel;
        use wcord_core::discord::rest::RestOutcome;

        let mut app = chat_app();
        for (id, last, archived) in [("30", "100", false), ("31", "200", false), ("32", "300", true)] {
            let thread: Channel = serde_json::from_value(serde_json::json!({
                "id": id, "type": 11, "name": format!("thread {id}"),
                "guild_id": "10", "parent_id": "11", "last_message_id": last,
                "thread_metadata": {"archived": archived, "locked": false, "auto_archive_duration": 60}
            }))
            .unwrap();
            app.state.insert_channel(thread);
        }
        app.open_threads();
        let ids: Vec<u64> = app.active_threads.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![31, 30], "seeded from gateway state, newest first, archived excluded");
        assert!(app.threads_loading, "REST refresh still in flight");

        // The deprecated active-threads route fails: silent, list intact.
        let request_id = app
            .pending
            .iter()
            .find(|(_, pending)| matches!(pending, Pending::Threads { .. }))
            .map(|(id, _)| *id)
            .expect("threads refresh pending");
        app.handle_rest(
            request_id,
            RestOutcome::Error { status: Some(404), message: "Unknown Channel".into(), retry_after: None },
        );
        assert!(!app.threads_loading);
        assert_eq!(app.active_threads.len(), 2, "state list survives the failed refresh");
        assert!(app.toast.is_none(), "no error toast when state provided the list");

        // With no state threads, the same failure does toast.
        let mut app = chat_app();
        app.open_threads();
        assert!(app.active_threads.is_empty());
        let request_id = app
            .pending
            .iter()
            .find(|(_, pending)| matches!(pending, Pending::Threads { .. }))
            .map(|(id, _)| *id)
            .expect("threads refresh pending");
        app.handle_rest(
            request_id,
            RestOutcome::Error { status: Some(404), message: "Unknown Channel".into(), retry_after: None },
        );
        assert!(!app.threads_loading);
        assert!(app.toast.is_some(), "empty browser surfaces the failure");
    }

    #[test]
    fn archived_threads_browse_and_paginate() {
        use crate::app::Pending;
        use wcord_core::discord::model::Channel;

        let mut app = chat_app();
        let mut canvas = test_canvas();
        app.open_threads();
        app.draw(&mut canvas);
        // Toggle into the archived view: first page is queued.
        let toggle = app.hit.threads_toggle;
        assert!(toggle.w > 0.0, "archived toggle drawn");
        app.on_click(glam::Vec2::new(toggle.x + 4.0, toggle.y + 4.0));
        assert!(app.threads_show_archived);
        assert!(app.archived_loading);
        assert!(
            app.pending
                .values()
                .any(|p| matches!(p, Pending::ArchivedThreads { more: false, .. })),
            "first archived page queued"
        );

        let archived = |id: &str, ts: &str| -> Channel {
            serde_json::from_value(serde_json::json!({
                "id": id, "type": 11, "name": format!("old {id}"),
                "guild_id": "10", "parent_id": "11",
                "thread_metadata": {"archived": true, "locked": false,
                    "auto_archive_duration": 60, "archive_timestamp": ts}
            }))
            .unwrap()
        };
        // First page arrives (via the same merge the REST outcome uses).
        app.apply_archived_threads(11, vec![archived("40", "2026-01-02T00:00:00+00:00")], true, false);
        assert!(!app.archived_loading);
        assert_eq!(
            app.archived_before.as_deref(),
            Some("2026-01-02T00:00:00+00:00"),
            "cursor is the page's last archive timestamp"
        );
        assert!(app.state.channel(40).is_some(), "archived thread registered for opening");

        app.draw(&mut canvas);
        assert_eq!(app.hit.threads_rows.first().map(|(id, _)| *id), Some(40));
        assert!(app.hit.threads_more.w > 0.0, "load-more offered while has_more");

        // Load more queues the next page and appends without duplicates.
        let more_rect = app.hit.threads_more;
        app.on_click(glam::Vec2::new(more_rect.x + 4.0, more_rect.y + 4.0));
        assert!(
            app.pending
                .values()
                .any(|p| matches!(p, Pending::ArchivedThreads { more: true, .. })),
            "next archived page queued"
        );
        app.apply_archived_threads(
            11,
            vec![
                archived("40", "2026-01-02T00:00:00+00:00"),
                archived("41", "2026-01-01T00:00:00+00:00"),
            ],
            false,
            true,
        );
        let ids: Vec<u64> = app.archived_threads.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![40, 41], "pages appended, duplicates dropped");
        assert!(!app.archived_has_more);
    }

    #[test]
    fn video_controls_pause_and_seek() {
        use crate::app::VideoView;
        use std::sync::{Arc, Mutex};
        use wcord_core::video::{VideoFrame, VideoShared, VideoSlot};

        let mut app = chat_app();
        let mut canvas = test_canvas();
        let slot: VideoSlot = Arc::new(Mutex::new(VideoShared {
            frame: Some(VideoFrame {
                width: 320,
                height: 240,
                rgba: Arc::from(vec![128u8; 320 * 240 * 4].into_boxed_slice()),
                generation: 3,
            }),
            position_sec: 25.0,
            duration_sec: 100.0,
            ..VideoShared::default()
        }));
        app.video = Some(VideoView {
            name: "clip.mp4".into(),
            slot,
            texture_id: 7,
            generation: 0,
            paused: false,
        });
        app.draw(&mut canvas);
        assert!(app.hit.video_pause.w > 0.0, "pause button drawn");
        assert!(app.hit.video_seek.w > 0.0, "progress bar drawn");

        // Pause toggles instead of stopping the modal playback.
        let pause = app.hit.video_pause;
        app.on_click(glam::Vec2::new(pause.x + 4.0, pause.y + 4.0));
        assert!(app.video.is_some(), "still playing (paused), not stopped");
        assert!(app.video.as_ref().unwrap().paused);
        assert!(app.video_player.is_paused());

        // Clicking the bar at 75% seeks to 75 s of 100 s.
        let bar = app.hit.video_seek;
        app.on_click(glam::Vec2::new(bar.x + bar.w * 0.75, bar.y + 4.0));
        let seek = app.video_player.peek_seek().expect("seek queued");
        assert!((seek - 75.0).abs() < 0.01, "seek target ≈75s, got {seek}");

        // The volume slider sets shared media volume on both players.
        assert!(app.hit.video_volume.w > 0.0, "volume slider drawn");
        let vol = app.hit.video_volume;
        app.on_click(glam::Vec2::new(vol.x + vol.w * 0.5, vol.y + 4.0));
        assert!(app.video.is_some(), "volume click does not stop playback");
        assert!((app.config.media_volume - 0.5).abs() < 0.01, "volume persisted: {}", app.config.media_volume);
        assert!((app.player.volume() - app.config.media_volume).abs() < 0.001);
        assert!((app.video_player.volume() - app.config.media_volume).abs() < 0.001);

        // Relative seek (arrow keys) moves from the reported position.
        app.seek_video_relative(5.0);
        let seek = app.video_player.peek_seek().expect("relative seek queued");
        assert!((seek - 30.0).abs() < 0.01, "25s + 5s = 30s, got {seek}");
        app.seek_video_relative(-100.0);
        assert_eq!(app.video_player.peek_seek(), Some(0.0), "clamped to the start");

        // Pressing the seek bar starts a scrub drag; moving updates it.
        let bar = app.hit.video_seek;
        app.on_click(glam::Vec2::new(bar.x + bar.w * 0.8, bar.y + 4.0));
        assert_eq!(app.video_drag, Some(crate::app::VideoDrag::Seek));
        app.video_drag_to(glam::Vec2::new(bar.x + bar.w * 0.1, bar.y + 4.0));
        let seek = app.video_player.peek_seek().expect("drag seek queued");
        assert!((seek - 10.0).abs() < 0.5, "scrubbed to ~10s, got {seek}");
        app.video_drag = None;

        // Any other click still stops playback (modal behavior kept).
        app.on_click(glam::Vec2::new(10.0, 10.0));
        assert!(app.video.is_none(), "click elsewhere stops the video");
    }

    #[test]
    fn muting_channels_and_guilds_suppresses_badges_and_notifications() {
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Channel, Message, User};

        std::env::set_var("WCORD_NO_NOTIFY", "1");
        let mut app = chat_app();
        let me: User = serde_json::from_value(serde_json::json!({"id": "1", "username": "alice"})).unwrap();
        app.state.me = Some(me);
        app.state.users.insert(1, app.state.me.clone().unwrap());
        // An unread message in #random (channel 14) from someone else.
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "60", "channel_id": "14", "content": "hello",
            "author": {"id": "2", "username": "bob"},
            "timestamp": "2026-12-08T15:54:20.123000+00:00"
        }))
        .unwrap();
        app.handle_gateway(GatewayEvent::MessageCreate(Box::new(message.clone())));
        assert_eq!(app.guild_unread(10), (1, 0), "unread counted before muting");

        // Channel mute: badges drop, toggling again restores.
        app.toggle_mute_channel(14);
        assert!(app.is_channel_muted(14));
        assert_eq!(app.guild_unread(10), (0, 0), "muted channel excluded from guild badges");
        app.toggle_mute_channel(14);
        assert!(!app.is_channel_muted(14));
        assert_eq!(app.guild_unread(10), (1, 0));

        // Guild mute covers every channel inside and zeroes the badge.
        app.toggle_mute_guild(10);
        assert!(app.is_guild_muted(10));
        assert!(app.is_channel_muted(11), "guild mute covers its channels");
        assert_eq!(app.guild_unread(10), (0, 0));
        app.toggle_mute_guild(10);
        assert!(!app.is_channel_muted(11));

        // Notifications: a DM from bob fires once, then stays silent muted.
        let dm: Channel = serde_json::from_value(serde_json::json!({
            "id": "30", "type": 1, "recipients": [{"id": "2", "username": "bob"}]
        }))
        .unwrap();
        app.state.insert_channel(dm);
        let dm_message = |id: &str| {
            let message: Message = serde_json::from_value(serde_json::json!({
                "id": id, "channel_id": "30", "content": "ping",
                "author": {"id": "2", "username": "bob"},
                "timestamp": "2026-12-08T15:55:20.123000+00:00"
            }))
            .unwrap();
            GatewayEvent::MessageCreate(Box::new(message))
        };
        app.handle_gateway(dm_message("61"));
        assert!(app.last_notification.is_some(), "DM notification fired");
        app.last_notification = None;
        app.toggle_mute_channel(30);
        app.handle_gateway(dm_message("62"));
        assert!(app.last_notification.is_none(), "muted DM stays silent");
    }

    #[test]
    fn image_viewer_browses_sibling_images() {
        use glam::Vec2;
        let mut app = chat_app();
        let rect_a = crate::app::Rect::new(500.0, 300.0, 100.0, 80.0);
        let rect_b = crate::app::Rect::new(620.0, 300.0, 100.0, 80.0);
        app.hit.image_buttons = vec![
            (1, "https://x/a.png".into(), "a.png".into(), rect_a, 11, 50),
            (2, "https://x/b.png".into(), "b.png".into(), rect_b, 11, 50),
            (3, "https://x/c.png".into(), "c.png".into(), crate::app::Rect::new(740.0, 300.0, 100.0, 80.0), 11, 51),
        ];
        app.on_click(Vec2::new(rect_a.x + 5.0, rect_a.y + 5.0));
        let viewer = app.viewer.as_ref().expect("viewer opened");
        assert_eq!(viewer.siblings.len(), 2, "only same-message images are siblings");
        assert_eq!(viewer.index, 0);
        assert_eq!(viewer.filename, "a.png");

        app.viewer_step(1);
        let viewer = app.viewer.as_ref().unwrap();
        assert_eq!((viewer.index, viewer.filename.as_str()), (1, "b.png"));
        assert_eq!(viewer.url, "https://x/b.png");
        assert_eq!(viewer.id, crate::media::url_id("https://x/b.png"));

        app.viewer_step(1);
        assert_eq!(app.viewer.as_ref().unwrap().index, 0, "wraps forward");
        app.viewer_step(-1);
        assert_eq!(app.viewer.as_ref().unwrap().index, 1, "wraps backward");
    }

    #[test]
    fn image_viewer_zoom_levels_and_pan_clamp() {
        use crate::app::ViewerImage;
        use glam::Vec2;

        let mut app = chat_app();
        app.screen_size = Vec2::new(1280.0, 720.0);
        app.viewer = Some(ViewerImage {
            url: "https://x/big.png".into(),
            filename: "big.png".into(),
            siblings: vec![
                ("https://x/big.png".into(), "big.png".into()),
                ("https://x/other.png".into(), "other.png".into()),
            ],
            view_w: 2000.0,
            view_h: 1000.0,
            ..Default::default()
        });
        // Zoom steps: fit -> 100% -> 200% -> 300% -> (stays) -> back down.
        app.viewer_zoom_step(1);
        assert_eq!(app.viewer.as_ref().unwrap().zoom, Some(1.0));
        app.viewer_zoom_step(1);
        assert_eq!(app.viewer.as_ref().unwrap().zoom, Some(2.0));
        app.viewer_zoom_step(1);
        app.viewer_zoom_step(1);
        assert_eq!(app.viewer.as_ref().unwrap().zoom, Some(3.0), "clamped at max zoom");
        app.viewer_zoom_step(-1);
        assert_eq!(app.viewer.as_ref().unwrap().zoom, Some(2.0));

        // Pan clamps so the image cannot be dragged off-screen: at 2x the
        // 2000x1000 image is 4000x2000 on a 1280x720 screen.
        app.viewer_pan_by(Vec2::new(5000.0, -5000.0));
        let viewer = app.viewer.as_ref().unwrap();
        assert_eq!(viewer.pan.0, (4000.0 - 1280.0) / 2.0 + 80.0);
        assert_eq!(viewer.pan.1, -((2000.0 - 720.0) / 2.0 + 80.0));

        // Stepping to a sibling resets zoom and pan.
        app.viewer_step(1);
        let viewer = app.viewer.as_ref().unwrap();
        assert_eq!(viewer.zoom, None);
        assert_eq!(viewer.pan, (0.0, 0.0));
        assert_eq!(viewer.index, 1);

        // Reset returns to fit from any level.
        app.viewer_zoom_step(1);
        app.viewer_reset_zoom();
        assert_eq!(app.viewer.as_ref().unwrap().zoom, None);
    }

    #[test]
    fn bot_modal_opens_fills_and_submits() {
        use crate::app::Pending;
        use wcord_core::discord::model::ModalOpen;

        let mut app = chat_app();
        app.state.gateway_session_id = "sess".into();
        let open: ModalOpen = serde_json::from_value(serde_json::json!({
            "id": "900", "application_id": "9", "channel_id": "11", "guild_id": "10",
            "data": {
                "custom_id": "survey",
                "title": "Quick survey",
                "components": [
                    {"type": 10, "content": "Tell us things."},
                    {"type": 1, "components": [
                        {"type": 4, "custom_id": "name", "label": "Your name", "style": 1, "required": true}
                    ]},
                    {"type": 18, "label": "Why", "description": "In your own words", "component":
                        {"type": 4, "custom_id": "why", "style": 2, "required": false, "value": "because"}}
                ]
            }
        }))
        .unwrap();
        app.open_modal(open.clone());
        // A duplicate delivery of the same interaction is ignored.
        app.open_modal(open);
        let modal = app.modal.as_ref().expect("modal open");
        assert_eq!(modal.title, "Quick survey");
        assert_eq!(modal.fields.len(), 2);
        assert_eq!(modal.fields[1].description, "In your own words", "label description carried into field state");
        assert_eq!(modal.focus, 0);
        assert!(matches!(modal.items.first(), Some(crate::app::ModalItem::Text(_))));

        // Required field blocks submission while empty.
        app.submit_modal();
        assert!(app.modal.is_some(), "validation keeps the modal open");
        assert!(app.toast.is_some());

        app.modal_focused_input().unwrap().insert("Ada");
        app.modal_cycle_focus(1);
        assert_eq!(app.modal.as_ref().unwrap().focus, 1);
        app.submit_modal();
        assert!(app.modal.is_none(), "valid submit closes the modal");
        assert!(
            app.pending.values().any(|p| matches!(p, Pending::Component)),
            "type-5 submit queued"
        );
    }

    #[test]
    fn bot_modal_string_selects_validate_and_submit() {
        use crate::app::Pending;
        use wcord_core::discord::model::ModalOpen;

        let mut app = chat_app();
        app.state.gateway_session_id = "sess".into();
        let open: ModalOpen = serde_json::from_value(serde_json::json!({
            "id": "910", "application_id": "9", "channel_id": "11", "guild_id": "10",
            "data": {
                "custom_id": "fruit",
                "title": "Pick fruit",
                "components": [
                    {"type": 18, "label": "Fruits", "component":
                        {"type": 3, "custom_id": "fruit", "required": true,
                         "options": [
                             {"label": "Apple", "value": "apple"},
                             {"label": "Pear", "value": "pear"}
                         ]}}
                ]
            }
        }))
        .unwrap();
        app.open_modal(open);
        // Required select blocks an empty submit.
        app.submit_modal();
        assert!(app.modal.is_some(), "empty required select blocks submit");

        app.toggle_modal_select(0);
        assert_eq!(app.modal_select_open, Some(0));
        app.choose_modal_option(0, "pear");
        assert_eq!(app.modal_select_open, None, "single pick closes the dropdown");
        assert_eq!(app.modal.as_ref().unwrap().fields[0].selected, vec!["pear"]);
        app.submit_modal();
        assert!(app.modal.is_none(), "submit with a pick closes the modal");
        assert!(app.pending.values().any(|p| matches!(p, Pending::Component)));
    }

    #[test]
    fn bot_modal_multi_select_toggles_and_enforces_minimum() {
        use wcord_core::discord::model::ModalOpen;

        let mut app = chat_app();
        app.state.gateway_session_id = "sess".into();
        let open: ModalOpen = serde_json::from_value(serde_json::json!({
            "id": "911", "application_id": "9", "channel_id": "11",
            "data": {
                "custom_id": "toppings",
                "title": "Toppings",
                "components": [
                    {"type": 1, "components": [
                        {"type": 3, "custom_id": "tops", "required": true,
                         "min_values": 2, "max_values": 2,
                         "options": [
                             {"label": "Cheese", "value": "cheese"},
                             {"label": "Bacon", "value": "bacon"},
                             {"label": "Onion", "value": "onion"}
                         ]}
                    ]}
                ]
            }
        }))
        .unwrap();
        app.open_modal(open);
        app.toggle_modal_select(0);
        app.choose_modal_option(0, "cheese");
        assert_eq!(app.modal_select_open, Some(0), "multi-select stays open");
        app.choose_modal_option(0, "bacon");
        // Toggling cheese back off leaves one pick: below the minimum.
        app.choose_modal_option(0, "cheese");
        assert_eq!(app.modal.as_ref().unwrap().fields[0].selected, vec!["bacon"]);
        app.submit_modal();
        assert!(app.modal.is_some(), "below-minimum multi-select blocks submit");
        app.choose_modal_option(0, "onion");
        app.submit_modal();
        assert!(app.modal.is_none(), "minimum met: submit closes");
    }

    #[test]
    fn bot_modal_entity_selects_offer_guild_members_roles_channels() {
        use crate::app::Pending;
        use wcord_core::discord::gateway::GatewayEvent;
        use wcord_core::discord::model::{Guild, ModalOpen};

        let mut app = chat_app();
        app.state.gateway_session_id = "sess".into();
        let guild: Guild = serde_json::from_value(serde_json::json!({
            "id": "77", "name": "Ent",
            "channels": [
                {"id": "12", "type": 0, "name": "general", "guild_id": "77", "parent_id": "50"},
                {"id": "13", "type": 2, "name": "lounge", "guild_id": "77"}
            ],
            "members": [
                {"user": {"id": "1", "username": "alice"}},
                {"user": {"id": "2", "username": "bob"}, "nick": "Bobby"}
            ],
            "roles": [{"id": "77", "name": "@everyone"}, {"id": "20", "name": "mod"}]
        }))
        .unwrap();
        app.state.apply(&GatewayEvent::GuildCreate(Box::new(guild)));

        let open: ModalOpen = serde_json::from_value(serde_json::json!({
            "id": "920", "application_id": "9", "channel_id": "12", "guild_id": "77",
            "data": {
                "custom_id": "assign",
                "title": "Assign",
                "components": [
                    {"type": 18, "label": "Who", "component": {"type": 5, "custom_id": "who", "required": true}},
                    {"type": 18, "label": "Role", "component": {"type": 6, "custom_id": "role", "required": true}},
                    {"type": 18, "label": "Where", "component": {"type": 8, "custom_id": "chan", "required": false}}
                ]
            }
        }))
        .unwrap();
        app.open_modal(open);
        let modal = app.modal.as_ref().expect("modal open");
        assert_eq!(modal.fields[0].options, vec![
            ("alice".to_string(), "1".to_string(), "alice".to_string()),
            ("Bobby".to_string(), "2".to_string(), "bob".to_string()),
        ]);
        assert_eq!(modal.fields[1].options, vec![("mod".to_string(), "20".to_string(), String::new())]);
        assert!(modal.fields[2].options.iter().any(|(label, value, _)| label == "#general" && value == "12"));
        assert!(modal.fields[2].options.iter().any(|(label, value, _)| label == "lounge" && value == "13"));

        // Required user/role selects block until picked.
        app.submit_modal();
        assert!(app.modal.is_some());
        app.choose_modal_option(0, "2");
        app.choose_modal_option(1, "20");
        app.submit_modal();
        assert!(app.modal.is_none(), "entity picks submit");
        assert!(app.pending.values().any(|p| matches!(p, Pending::Component)));
    }

    #[test]
    fn bot_modal_radio_checkbox_groups_and_checkbox_submit_typed_values() {
        use crate::app::{ModalFieldState, WcordApp};
        use wcord_core::discord::model::ModalOpen;

        let mut app = chat_app();
        app.state.gateway_session_id = "sess".into();
        let open: ModalOpen = serde_json::from_value(serde_json::json!({
            "id": "930", "application_id": "9", "channel_id": "11", "guild_id": "10",
            "data": {
                "custom_id": "prefs",
                "title": "Preferences",
                "components": [
                    {"type": 18, "label": "Class", "component":
                        {"type": 21, "custom_id": "class",
                         "options": [
                             {"label": "Warrior", "value": "warrior", "default": true},
                             {"label": "Rogue", "value": "rogue", "description": "Sneaky"}
                         ]}},
                    {"type": 18, "label": "Days", "component":
                        {"type": 22, "custom_id": "days",
                         "options": [
                             {"label": "Mon", "value": "mon"},
                             {"label": "Wed", "value": "wed"},
                             {"label": "Fri", "value": "fri"}
                         ]}},
                    {"type": 18, "label": "Subscribe", "component":
                        {"type": 23, "custom_id": "subscribe", "default": false}}
                ]
            }
        }))
        .unwrap();
        app.open_modal(open);
        let fields: Vec<ModalFieldState> = app.modal.as_ref().unwrap().fields.clone();
        assert_eq!(fields.len(), 3);
        // Radio/checkbox groups default to required when omitted.
        assert!(fields[0].required && fields[1].required && fields[2].required);
        // The radio default pre-selects its option.
        assert_eq!(fields[0].selected, vec!["warrior"]);
        assert_eq!(
            WcordApp::modal_field_json(&fields[0], &mut 0),
            serde_json::json!({"type": 21, "custom_id": "class", "value": "warrior"})
        );
        // No max_values was sent: all three days may be picked.
        assert_eq!(fields[1].max_values, 3);
        app.choose_modal_option(1, "mon");
        app.choose_modal_option(1, "wed");
        app.choose_modal_option(1, "fri");
        assert_eq!(app.modal.as_ref().unwrap().fields[1].selected.len(), 3);
        // Radio is single-choice: picking rogue replaces warrior.
        app.choose_modal_option(0, "rogue");
        let fields: Vec<ModalFieldState> = app.modal.as_ref().unwrap().fields.clone();
        assert_eq!(fields[0].selected, vec!["rogue"]);
        assert_eq!(
            WcordApp::modal_field_json(&fields[0], &mut 0),
            serde_json::json!({"type": 21, "custom_id": "class", "value": "rogue"})
        );
        assert_eq!(
            WcordApp::modal_field_json(&fields[1], &mut 0),
            serde_json::json!({"type": 22, "custom_id": "days", "values": ["mon", "wed", "fri"]})
        );
        // Lone checkbox submits a boolean and toggles.
        assert_eq!(
            WcordApp::modal_field_json(&fields[2], &mut 0),
            serde_json::json!({"type": 23, "custom_id": "subscribe", "value": false})
        );
        app.choose_modal_option(2, "true");
        let field = &app.modal.as_ref().unwrap().fields[2];
        assert_eq!(
            WcordApp::modal_field_json(field, &mut 0),
            serde_json::json!({"type": 23, "custom_id": "subscribe", "value": true})
        );
        app.choose_modal_option(2, "true");
        let field = &app.modal.as_ref().unwrap().fields[2];
        assert_eq!(
            WcordApp::modal_field_json(field, &mut 0)["value"],
            serde_json::json!(false),
            "second toggle turns the checkbox back off"
        );

        // Checking it again lets the whole form submit.
        app.choose_modal_option(2, "true");
        app.submit_modal();
        assert!(app.modal.is_none(), "valid group selections submit");
    }

    #[test]
    fn bot_modal_radio_group_without_default_blocks_empty_submit() {
        use wcord_core::discord::model::ModalOpen;

        let mut app = chat_app();
        app.state.gateway_session_id = "sess".into();
        let open: ModalOpen = serde_json::from_value(serde_json::json!({
            "id": "931", "application_id": "9", "channel_id": "11", "guild_id": "10",
            "data": {
                "custom_id": "pickone",
                "title": "Pick one",
                "components": [
                    {"type": 18, "label": "Choice", "component":
                        {"type": 21, "custom_id": "choice",
                         "options": [
                             {"label": "A", "value": "a"},
                             {"label": "B", "value": "b"}
                         ]}}
                ]
            }
        }))
        .unwrap();
        app.open_modal(open);
        // No "required" key and no default option: the API default
        // (required) blocks an empty submit, with a null-shaped value
        // available if it were ever allowed through.
        app.submit_modal();
        assert!(app.modal.is_some(), "empty required radio group blocks submit");
        app.choose_modal_option(0, "b");
        app.submit_modal();
        assert!(app.modal.is_none(), "a pick unblocks submit");
    }

    #[test]
    fn bot_modal_file_uploads_validate_and_take_global_indices() {
        use crate::app::{ModalFieldState, Pending, WcordApp};
        use wcord_core::discord::model::ModalOpen;

        let mut app = chat_app();
        app.state.gateway_session_id = "sess".into();
        let open: ModalOpen = serde_json::from_value(serde_json::json!({
            "id": "932", "application_id": "9", "channel_id": "11", "guild_id": "10",
            "data": {
                "custom_id": "report",
                "title": "Bug report",
                "components": [
                    {"type": 18, "label": "Screenshots", "component":
                        {"type": 19, "custom_id": "shots", "min_values": 1, "max_values": 2, "file_types": ["image", ".pdf"]}},
                    {"type": 18, "label": "Log file", "component":
                        {"type": 19, "custom_id": "log", "required": false, "max_values": 1, "file_types": [".log"]}}
                ]
            }
        }))
        .unwrap();
        app.open_modal(open);
        let modal = app.modal.as_ref().expect("modal open");
        assert!(modal.fields[0].supported && modal.fields[1].supported);
        assert!(modal.fields[0].required, "file uploads default to required");
        assert!(!modal.fields[1].required);
        assert_eq!(modal.fields[0].file_types, vec!["image", ".pdf"]);
        assert_eq!(modal.fields[0].max_values, 2);

        // Required file field blocks an empty submit.
        app.submit_modal();
        assert!(app.modal.is_some(), "no files in a required upload field blocks submit");

        // Stage two files in the first field, one in the second: the
        // component values are the global staged indices as strings.
        app.modal.as_mut().unwrap().fields[0].files = vec![
            std::path::PathBuf::from("/tmp/shot.png"),
            std::path::PathBuf::from("/tmp/notes.pdf"),
        ];
        app.modal.as_mut().unwrap().fields[1].files = vec![std::path::PathBuf::from("/tmp/app.log")];
        let fields: Vec<ModalFieldState> = app.modal.as_ref().unwrap().fields.clone();
        let mut next = 0usize;
        assert_eq!(
            WcordApp::modal_field_json(&fields[0], &mut next),
            serde_json::json!({"type": 19, "custom_id": "shots", "values": ["0", "1"]})
        );
        assert_eq!(
            WcordApp::modal_field_json(&fields[1], &mut next),
            serde_json::json!({"type": 19, "custom_id": "log", "values": ["2"]})
        );
        assert_eq!(next, 3);

        // Clearing the required field re-blocks the submit; one file
        // then satisfies it.
        app.clear_modal_files(0);
        assert!(app.modal.as_ref().unwrap().fields[0].files.is_empty());
        app.submit_modal();
        assert!(app.modal.is_some(), "cleared required upload blocks submit again");
        app.modal.as_mut().unwrap().fields[0].files = vec![std::path::PathBuf::from("/tmp/shot.png")];
        app.submit_modal();
        assert!(app.modal.is_none(), "files in every required field submit");
        assert!(app.pending.values().any(|p| matches!(p, Pending::Component)));
    }

    #[test]
    fn bot_modal_color_picker_defaults_edits_and_validates() {
        use crate::app::{ModalFieldState, Pending, WcordApp, parse_hex_color};
        use wcord_core::discord::model::ModalOpen;

        assert_eq!(parse_hex_color("#57F287"), Some(0x57F287));
        assert_eq!(parse_hex_color("5865f2"), Some(0x5865F2));
        assert_eq!(parse_hex_color(" #010203 "), Some(0x010203));
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("#1234567"), None);
        assert_eq!(parse_hex_color("not-a-color"), None);
        assert_eq!(parse_hex_color(""), None);

        let mut app = chat_app();
        app.state.gateway_session_id = "sess".into();
        let open: ModalOpen = serde_json::from_value(serde_json::json!({
            "id": "933", "application_id": "9", "channel_id": "11", "guild_id": "10",
            "data": {
                "custom_id": "theme", "title": "Theme",
                "components": [
                    {"type": 18, "label": "Accent color", "component":
                        {"type": 28, "custom_id": "accent", "default": 5763719}}
                ]
            }
        }))
        .unwrap();
        app.open_modal(open);
        let field = &app.modal.as_ref().unwrap().fields[0];
        assert!(field.supported && field.required, "color pickers default to required");
        // The numeric default is shown as editable hex text.
        assert_eq!(field.input.text, "#57F287");
        let json = WcordApp::modal_field_json(field, &mut 0);
        assert_eq!(json, serde_json::json!({"type": 28, "custom_id": "accent", "value": 5763719}));

        // Garbage hex blocks submission with the modal kept open.
        app.modal.as_mut().unwrap().fields[0].input.text = "banana".into();
        app.submit_modal();
        assert!(app.modal.is_some(), "invalid hex blocks submit");

        // A valid replacement submits its 24-bit integer value.
        app.modal.as_mut().unwrap().fields[0].input.text = "#5865F2".into();
        let field: &ModalFieldState = &app.modal.as_ref().unwrap().fields[0];
        assert_eq!(
            WcordApp::modal_field_json(field, &mut 0),
            serde_json::json!({"type": 28, "custom_id": "accent", "value": 0x5865F2u32})
        );
        app.submit_modal();
        assert!(app.modal.is_none(), "valid hex submits");
        assert!(app.pending.values().any(|p| matches!(p, Pending::Component)));
    }

    #[test]
    fn modal_file_type_filter_matches_categories_and_extensions() {
        use crate::app::modal_file_accepted;
        // No filter accepts everything.
        assert!(modal_file_accepted(&[], "anything.exe"));
        assert!(modal_file_accepted(&[], "no_extension"));
        // Categories match by extension, case-insensitively.
        assert!(modal_file_accepted(&["image".into()], "shot.PNG"));
        assert!(modal_file_accepted(&["image".into()], "photo.jpeg"));
        assert!(!modal_file_accepted(&["image".into()], "clip.mp4"));
        assert!(modal_file_accepted(&["video".into()], "clip.webm"));
        assert!(modal_file_accepted(&["audio".into()], "voice.ogg"));
        // Dot-prefixed entries match that extension only.
        assert!(modal_file_accepted(&[".pdf".into()], "report.pdf"));
        assert!(modal_file_accepted(&[".pdf".into()], "report.PDF"));
        assert!(!modal_file_accepted(&[".pdf".into()], "report.pdf.png"));
        assert!(!modal_file_accepted(&[".pdf".into()], "no_extension"));
        assert!(!modal_file_accepted(&[".pdf".into()], "pdf"));
        // Mixed lists accept either kind.
        assert!(modal_file_accepted(&["image".into(), ".log".into()], "app.log"));
    }
}
