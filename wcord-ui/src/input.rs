//! winit event handling: keyboard, mouse, clipboard and the redraw loop.

use crate::app::{LoginField, LoginMode, Pending, Rect, Screen, SettingsEntry, SettingsTab, WcordApp};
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
                    }
                }
                WindowEvent::ScaleFactorChanged { .. } => {
                    self.dirty = true;
                }
                WindowEvent::ModifiersChanged(modifiers) => {
                    self.modifiers = modifiers.state();
                }
                WindowEvent::CursorMoved { position, .. } => {
                    self.mouse = Some(Vec2::new(position.x as f32 / self.scale, position.y as f32 / self.scale));
                    self.dirty = true;
                }
                WindowEvent::CursorLeft { .. } => {
                    self.mouse = None;
                    self.dirty = true;
                }
                WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                    let pressed = *state == ElementState::Pressed;
                    if pressed && !self.mouse_down {
                        if let Some(position) = self.mouse {
                            self.on_click(position);
                        }
                    }
                    self.mouse_down = pressed;
                    self.dirty = true;
                }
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

    fn on_key(&mut self, key: &KeyEvent) {
        let ctrl = self.modifiers.control_key();
        let shift = self.modifiers.shift_key();

        // The image viewer is modal: Esc closes it.
        if self.viewer.is_some() {
            if matches!(&key.logical_key, Key::Named(NamedKey::Escape)) {
                self.viewer = None;
                self.dirty = true;
            }
            return;
        }
        if self.emoji_picker.is_some() {
            if matches!(&key.logical_key, Key::Named(NamedKey::Escape)) {
                self.emoji_picker = None;
                self.dirty = true;
            }
            return;
        }
        if self.file_picker.is_some() {
            if matches!(&key.logical_key, Key::Named(NamedKey::Escape)) {
                self.file_picker = None;
                self.dirty = true;
            }
            return;
        }
        if self.gif_picker.is_some() {
            match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.gif_picker = None,
                Key::Named(NamedKey::Enter) => self.search_gifs(),
                Key::Named(NamedKey::Backspace) => {
                    if let Some(picker) = &mut self.gif_picker { picker.query.backspace(); }
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some(picker) = &mut self.gif_picker { picker.query.delete(); }
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if let Some(picker) = &mut self.gif_picker { picker.query.left(); }
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if let Some(picker) = &mut self.gif_picker { picker.query.right(); }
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
                            if let Some(picker) = &mut self.gif_picker { picker.query.insert(text); }
                        }
                    }
                }
            }
            self.dirty = true;
            return;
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
                    "," => {
                        self.search_open = false;
                        self.screen = match self.screen {
                            Screen::Settings => Screen::Main,
                            Screen::Main => Screen::Settings,
                            Screen::Login => Screen::Login,
                        };
                    }
                    "s" if self.screen == Screen::Login => {}
                    _ => {}
                }
            }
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
            Screen::Settings => match &key.logical_key {
                Key::Named(NamedKey::Escape) => self.screen = Screen::Main,
                Key::Named(NamedKey::Tab) => {
                    self.settings_tab = match self.settings_tab {
                        SettingsTab::Themes => SettingsTab::Plugins,
                        SettingsTab::Plugins => SettingsTab::Account,
                        SettingsTab::Account => SettingsTab::Themes,
                    };
                    self.settings_scroll = 0.0;
                }
                _ => {}
            },
            Screen::Main => match &key.logical_key {
                Key::Named(NamedKey::Escape) => {
                    if self.reply_to.is_some() {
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
                    self.send_typing();
                }
                Key::Named(NamedKey::Delete) => self.composer.delete(),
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
                            self.send_typing();
                        }
                    }
                }
            },
        }
    }

    fn paste(&mut self) {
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
                if self.search_open {
                    self.search.insert(&text);
                    self.refresh_search();
                    return;
                }
                match self.screen {
                    Screen::Login => {}
                    Screen::Main => {
                        self.composer.insert(&text);
                        self.composer_focused = true;
                    }
                    Screen::Settings => {}
                }
                return;
            }
        }
        match clipboard.get_image() {
            Ok(image) => {
                if self.attachments.len() >= 5 {
                    self.toast_text("at most 5 attachments per message");
                    return;
                }
                match save_clipboard_image(&image) {
                    Ok(path) => {
                        self.attachments.push(path);
                        self.dirty = true;
                    }
                    Err(error) => self.toast_text(format!("clipboard image: {error}")),
                }
            }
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
        // The image viewer is modal: any click closes it.
        if self.viewer.is_some() {
            self.viewer = None;
            self.dirty = true;
            return;
        }
        if self.screen == Screen::Settings {
            if self.hit.settings_close.contains(position) {
                self.screen = Screen::Main;
                return;
            }
            if let Some((tab, _)) = self.hit.settings_tabs.iter().find(|(_, rect)| rect.contains(position)) {
                self.settings_tab = *tab;
                self.settings_scroll = 0.0;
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
        if let Some(picker) = self.emoji_picker.clone() {
            if let Some((emoji, _)) = self.hit.emoji_cells.iter().find(|(_, rect)| rect.contains(position)) {
                let emoji = emoji.clone();
                self.emoji_picker = None;
                match picker.target {
                    Some((channel, message)) => self.react_to(channel, message, emoji),
                    None => {
                        self.composer.insert(&emoji);
                        self.composer_focused = true;
                    }
                }
            } else {
                self.emoji_picker = None;
            }
            self.dirty = true;
            return;
        }
        if self.file_picker.is_some() {
            if self.hit.file_close.contains(position) {
                self.file_picker = None;
            } else if let Some((index, _)) = self.hit.file_rows.iter().find(|(_, rect)| rect.contains(position)) {
                let index = *index;
                let dir = self.file_picker.as_ref().map(|picker| picker.dir.clone()).unwrap_or_default();
                if index == usize::MAX {
                    if let Some(parent) = dir.parent() {
                        self.browse_dir(parent.to_path_buf());
                    }
                } else if let Some(entry) = self.file_picker.as_ref().and_then(|picker| picker.entries.get(index)).cloned() {
                    if entry.is_dir {
                        self.browse_dir(entry.path);
                    } else {
                        self.attach_file(entry.path);
                    }
                }
            } else if !self.hit.file_panel.contains(position) {
                self.file_picker = None;
            }
            self.dirty = true;
            return;
        }
        if self.gif_picker.is_some() {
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
            self.open_file_picker();
            return;
        }
        if self.hit.composer_emoji.contains(position) {
            self.emoji_picker = Some(crate::app::EmojiPicker { target: None, anchor: self.hit.composer });
            self.dirty = true;
            return;
        }
        if let Some((channel, message, rect)) = self.hit.react_buttons.iter().find(|(_, _, rect)| rect.contains(position)) {
            let (channel, message) = (*channel, *message);
            self.emoji_picker = Some(crate::app::EmojiPicker { target: Some((channel, message)), anchor: *rect });
            self.dirty = true;
            return;
        }
        if let Some((id, url, filename, _)) = self.hit.image_buttons.iter().find(|(_, _, _, rect)| rect.contains(position)) {
            self.viewer = Some(crate::app::ViewerImage {
                id: *id,
                url: url.clone(),
                filename: filename.clone(),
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
            return;
        }
        if let Some((guild, _)) = self.hit.guild_buttons.iter().find(|(_, rect)| rect.contains(position)) {
            let guild = *guild;
            self.select_guild(guild);
            return;
        }
        if let Some((channel, _)) = self.hit.channel_rows.iter().find(|(_, rect)| rect.contains(position)) {
            let channel = *channel;
            if self.state.channel(channel).map(|c| c.kind) == Some(wcord_core::discord::model::CHANNEL_VOICE) {
                self.join_voice(channel);
            } else {
                self.select_channel(channel);
            }
            return;
        }
        if self.hit.voice_mute.contains(position) {
            self.toggle_mute();
            return;
        }
        if self.hit.voice_deaf.contains(position) {
            self.toggle_deafen();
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
        if let Some((channel, message, _)) = self.hit.message_rows.iter().find(|(_, _, rect)| rect.contains(position)) {
            let (channel, message) = (*channel, *message);
            let author = self
                .state
                .messages(channel)
                .find(|m| m.id == message)
                .map(|m| m.author.display_name().to_string())
                .unwrap_or_else(|| "message".into());
            self.reply_to = Some(crate::app::ReplyTarget { channel_id: channel, message_id: message, author });
            self.composer_focused = true;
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
        if let Some((user, _)) = self.hit.friend_rows.iter().find(|(_, rect)| rect.contains(position)) {
            let user = *user;
            self.open_dm(user);
            return;
        }
        if let Some((index, _)) = self.hit.attachment_remove.iter().find(|(_, rect)| rect.contains(position)) {
            let index = *index;
            if index < self.attachments.len() {
                self.attachments.remove(index);
            }
            return;
        }
        if self.hit.composer.contains(position) {
            self.composer_focused = true;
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
            SettingsEntry::Logout => {
                self.logout();
            }
        }
    }

    fn on_scroll(&mut self, amount: f32) {
        if let Some(picker) = &mut self.file_picker {
            picker.scroll = (picker.scroll - amount).max(0.0);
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
fn save_clipboard_image(image: &arboard::ImageData<'_>) -> Result<std::path::PathBuf, String> {
    let rgba = image::RgbaImage::from_raw(image.width as u32, image.height as u32, image.bytes.to_vec())
        .ok_or("clipboard image has an unexpected size")?;
    let path = std::env::temp_dir().join(format!("wcord-paste-{}.png", crate::app::now_millis()));
    rgba.save(&path).map_err(|e| e.to_string())?;
    Ok(path)
}
