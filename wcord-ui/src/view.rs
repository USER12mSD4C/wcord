//! All drawing. Layout is done with absolute rectangles (yhandi's canvas
//! exposes raw primitives), which keeps scrolling and clipping exact and
//! avoids a retain-mode widget tree.

use crate::app::{now_millis, AddServerTab, ContextIcon, FriendAction, Hitboxes, LoginField, LoginMode, MediaKind, Rect, Screen, ServerSettingsAction, ServerSettingsTab, SettingsEntry, SettingsTab, WcordApp, APP_VERSION};
use crate::theme::{Color, Theme};
use crate::widgets::{
    display_text, display_text_keep_emoji, message_date, message_time, mix, pretty_date, qr_layout, role_color,
    icon_baseline, text_width, truncate_width, with_alpha, wrap_text, lighten, TextInput,
};
use glam::{Vec2, Vec4};
use wcord_core::discord::model::{GifResult, Message, MessageComponent, MessageComponentRow, Reaction, Snowflake, SnapshotMessage, UnfurledMedia};
use wcord_core::state::Connection;
use yhandi_engine::ui::{FontType, UiCanvas, UiPrimitive, UiTextCommand, UiTextSpan};

// Proportions measured from real Discord screenshots (1532x896 at 100%):
// guild rail 64, channel sidebar 320, member list 294, header 48. Side panels
// are fractions of the window so the proportions survive UI zoom.
const RAIL_W: f32 = 64.0;
const SIDEBAR_FRACTION: f32 = 0.208;
const MEMBER_FRACTION: f32 = 0.192;
const HEADER_H: f32 = 48.0;
/// Gap between the window frame and each panel, and between panels.
/// Real Discord floats inset rounded panels on a #1c1f26 frame.
const FRAME_GAP: f32 = 8.0;
const PANEL_RADIUS: f32 = 10.0;
const MSG_LINE_H: f32 = 19.0;
const MSG_FONT: f32 = 15.0;
const SMALL_FONT: f32 = 12.0;
const AVATAR: f32 = 36.0;
const ROW_H: f32 = 30.0;
/// Height of a participant row nested under a voice channel.
const VOICE_MEMBER_H: f32 = 22.0;
/// Fraction of the font size from the top of the line box to the baseline
/// (matches the ascent of the fonts yhandi resolves on Linux).
const ASCENT: f32 = 0.93;

pub struct Paint<'a> {
    pub canvas: &'a mut UiCanvas,
    pub text_enabled: bool,
    /// Optional rectangle that primitives and text are clipped against.
    pub clip: Option<Rect>,
    /// Draw order for this paint context. Overlays use a higher layer so
    /// their shapes cover text from the screen below.
    pub layer: f32,
}

impl<'a> Paint<'a> {
    pub fn new(canvas: &'a mut UiCanvas) -> Self {
        Self { canvas, text_enabled: true, clip: None, layer: 0.0 }
    }

    fn clipped(&self, rect: Rect) -> Option<Rect> {
        match self.clip {
            None => Some(rect),
            Some(clip) => {
                let x = rect.x.max(clip.x);
                let y = rect.y.max(clip.y);
                let right = rect.right().min(clip.right());
                let bottom = rect.bottom().min(clip.bottom());
                if right > x && bottom > y {
                    Some(Rect::new(x, y, right - x, bottom - y))
                } else {
                    None
                }
            }
        }
    }

    pub fn rect(&mut self, rect: Rect, color: Color) {
        self.rounded(rect, 0.0, color);
    }

    pub fn rounded(&mut self, rect: Rect, radius: f32, color: Color) {
        if rect.w <= 0.0 || rect.h <= 0.0 || color[3] <= 0.0 {
            return;
        }
        let Some(rect) = self.clipped(rect) else { return };
        let radius = radius.min(rect.w.min(rect.h) / 2.0);
        self.canvas.primitives.push(UiPrimitive {
            rect: Vec4::new(rect.x, rect.y, rect.w, rect.h),
            uv_rect: Vec4::new(0.0, 0.0, 1.0, 1.0),
            color: Vec4::from_array(color),
            border_color: Vec4::ZERO,
            border_radius: radius,
            border_thickness: 0.0,
            shadow_blur: 0.0,
            layer: self.layer,
            shadow_offset: Vec2::ZERO,
            primitive_type: 0,
            texture_index: -1,
        });
    }

    pub fn bordered(&mut self, rect: Rect, radius: f32, fill: Color, thickness: f32, border: Color) {
        if rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let Some(rect) = self.clipped(rect) else { return };
        self.canvas.primitives.push(UiPrimitive {
            rect: Vec4::new(rect.x, rect.y, rect.w, rect.h),
            uv_rect: Vec4::new(0.0, 0.0, 1.0, 1.0),
            color: Vec4::from_array(fill),
            border_color: Vec4::from_array(border),
            border_radius: radius,
            border_thickness: thickness,
            shadow_blur: 0.0,
            layer: self.layer,
            shadow_offset: Vec2::ZERO,
            primitive_type: 0,
            texture_index: -1,
        });
    }

    pub fn circle(&mut self, center: Vec2, radius: f32, color: Color) {
        self.rounded(Rect::new(center.x - radius, center.y - radius, radius * 2.0, radius * 2.0), radius, color);
    }

    pub fn text(&mut self, x: f32, baseline: f32, text: &str, size: f32, color: Color, mono: bool) {
        if !self.text_enabled {
            return;
        }
        if let Some(clip) = self.clip {
            if baseline - size < clip.y || baseline > clip.bottom() || x >= clip.right() {
                return;
            }
        }
        let text = display_text(text);
        if text.is_empty() {
            return;
        }
        let available = self.clip.map(|c| c.right() - x).unwrap_or(f32::INFINITY);
        if available <= 0.0 {
            return;
        }
        let text = if text_width(&text, size, mono) > available {
            truncate_width(&text, available.max(0.0), size, mono)
        } else {
            text
        };
        if text.is_empty() {
            return;
        }
        self.canvas.texts.push(UiTextCommand {
            spans: vec![UiTextSpan { text, color: Vec4::from_array(color) }],
            position: Vec2::new(x, baseline),
            size,
            font_type: if mono { FontType::Monospace } else { FontType::SansSerif },
            disturbed: false,
            layer: self.layer,
        });
    }

    pub fn text_top(&mut self, x: f32, top: f32, text: &str, size: f32, color: Color, mono: bool) {
        // `top` is the top of the line box; the renderer positions glyphs from
        // the baseline.
        self.text(x, top + size * ASCENT, text, size, color, mono);
    }

    /// Text vertically centered in `rect` (cap-height box centered), for row
    /// and button labels.
    pub fn text_in(&mut self, rect: Rect, text: &str, size: f32, color: Color, mono: bool, max_width: f32) {
        let baseline = rect.y + (rect.h + size * 0.72) / 2.0;
        self.text_clipped(rect.x, baseline, text, size, color, mono, max_width);
    }

    /// Draw an uploaded RGBA image. The engine packs images into one texture
    /// atlas and rewrites the UV rect, so `id` must be stable for the content.
    #[allow(clippy::too_many_arguments)]
    pub fn image(
        &mut self,
        id: u32,
        rect: Rect,
        width: u32,
        height: u32,
        rgba: std::sync::Arc<[u8]>,
        color: Color,
        radius: f32,
    ) {
        self.image_frame(id, rect, width, height, rgba, color, radius, 0);
    }

    /// Like [`Paint::image`], but with a generation: when it changes the
    /// backend re-uploads the pixels (used for video frames).
    #[allow(clippy::too_many_arguments)]
    pub fn image_frame(
        &mut self,
        id: u32,
        rect: Rect,
        width: u32,
        height: u32,
        rgba: std::sync::Arc<[u8]>,
        color: Color,
        radius: f32,
        generation: u64,
    ) {
        if rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let visible = match self.clip {
            Some(clip) => {
                let x = rect.x.max(clip.x);
                let y = rect.y.max(clip.y);
                let right = rect.right().min(clip.right());
                let bottom = rect.bottom().min(clip.bottom());
                if right <= x || bottom <= y {
                    return;
                }
                Rect::new(x, y, right - x, bottom - y)
            }
            None => rect,
        };
        // Preserve the sub-rectangle of the image when clipped.
        let u0 = (visible.x - rect.x) / rect.w;
        let v0 = (visible.y - rect.y) / rect.h;
        let u1 = (visible.right() - rect.x) / rect.w;
        let v1 = (visible.bottom() - rect.y) / rect.h;

        self.canvas.upload_image_frame(id, width, height, rgba, generation);
        self.canvas.primitives.push(UiPrimitive {
            rect: Vec4::new(visible.x, visible.y, visible.w, visible.h),
            uv_rect: Vec4::new(u0, v0, u1, v1),
            color: Vec4::from_array(color),
            border_color: Vec4::ZERO,
            border_radius: radius.min(visible.w.min(visible.h) / 2.0),
            border_thickness: 0.0,
            shadow_blur: 0.0,
            layer: self.layer,
            shadow_offset: Vec2::ZERO,
            primitive_type: 2,
            texture_index: id as i32,
        });
    }

    pub fn text_clipped(&mut self, x: f32, baseline: f32, text: &str, size: f32, color: Color, mono: bool, max_width: f32) {
        let text = truncate_width(text, max_width, size, mono);
        self.text(x, baseline, &text, size, color, mono);
    }

    pub fn centered_text(&mut self, center_x: f32, top: f32, text: &str, size: f32, color: Color, mono: bool) {
        let width = text_width(text, size, mono);
        self.text(center_x - width / 2.0, top + size * ASCENT, text, size, color, mono);
    }
}

// ------------------------------------------------------------------ helpers

fn hovered(mouse: Option<Vec2>, rect: Rect) -> bool {
    mouse.map(|p| rect.contains(p)).unwrap_or(false)
}

fn dot_color(theme: &Theme, status: &str) -> Color {
    match status {
        "online" => theme.status_online,
        "idle" => theme.status_idle,
        "dnd" => theme.status_dnd,
        _ => theme.status_offline,
    }
}

fn avatar_color(id: u64) -> Color {
    const PALETTE: [[f32; 4]; 10] = [
        [0.35, 0.45, 0.95, 1.0],
        [0.85, 0.35, 0.45, 1.0],
        [0.25, 0.65, 0.55, 1.0],
        [0.75, 0.50, 0.20, 1.0],
        [0.55, 0.40, 0.85, 1.0],
        [0.20, 0.60, 0.80, 1.0],
        [0.80, 0.45, 0.65, 1.0],
        [0.45, 0.60, 0.30, 1.0],
        [0.65, 0.35, 0.30, 1.0],
        [0.30, 0.50, 0.60, 1.0],
    ];
    PALETTE[(id % PALETTE.len() as u64) as usize]
}

fn minutes_of_day(timestamp: &str) -> Option<u32> {
    let t = timestamp.find('T')?;
    let time = &timestamp[t + 1..];
    let mut parts = time.split(':');
    let h: u32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    Some(h * 60 + m)
}

fn human_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn reaction_pill_width(reaction: &Reaction) -> f32 {
    8.0 + 14.0 + 4.0 + text_width(&reaction.count.to_string(), 11.0, false) + 8.0
}

/// Greedy row layout for reaction pills, shared by height calculation and
/// drawing so they can never disagree.
fn layout_reactions(reactions: &[Reaction], width: f32) -> Vec<Vec<Reaction>> {
    let mut rows: Vec<Vec<Reaction>> = Vec::new();
    let mut row: Vec<Reaction> = Vec::new();
    let mut x = 0.0;
    for reaction in reactions.iter().take(12) {
        let pill = reaction_pill_width(reaction) + 4.0;
        if x + pill > width && !row.is_empty() {
            rows.push(std::mem::take(&mut row));
            x = 0.0;
        }
        x += pill;
        row.push(reaction.clone());
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

// ------------------------------------------------------------------ message

#[derive(Clone)]
struct AttachmentPlan {
    label: String,
    url: String,
    filename: String,
    media: MediaKind,
}

#[derive(Clone)]
struct PollPlan {
    question_lines: Vec<String>,
    answers: Vec<(i32, String, Option<String>, u32, bool)>,
    has_results: bool,
    ended: bool,
    total_votes: u32,
    allow_multiselect: bool,
}

#[derive(Clone)]
struct EmbedFieldPlan {
    name: String,
    lines: Vec<String>,
    inline: bool,
}

#[derive(Clone)]
struct EmbedPlan {
    title: String,
    author: Option<String>,
    lines: Vec<String>,
    fields: Vec<EmbedFieldPlan>,
    image: Option<ImagePlan>,
    image_h: f32,
    thumbnail: Option<ImagePlan>,
    footer: Option<String>,
    color: Option<Color>,
    url: Option<String>,
    /// Component-embed blocks (empty for classic embeds).
    blocks: Vec<BlockPlan>,
    /// Sum of block heights (+4 gaps) at card inner width.
    blocks_h: f32,
}

/// One button or select bar from a message's components.
#[derive(Clone)]
struct ComponentPlan {
    label: String,
    emoji_url: Option<String>,
    custom_id: String,
    component_type: u32,
    style: u32,
    disabled: bool,
    url: Option<String>,
    placeholder: String,
    /// (label, value, description)
    options: Vec<(String, String, String)>,
    min_values: u32,
    max_values: u32,
    default_values: Vec<String>,
    /// Overflow menu (25) only: (group label, item plans).
    menu_groups: Vec<(Option<String>, Vec<ComponentPlan>)>,
    /// Menu action item (26) description line.
    description: String,
    /// Overflow menu identity within its message (popup toggle key).
    menu_ordinal: u32,
}

/// One laid-out block of a message's component tree (Components V2):
/// legacy action rows become `Buttons`, everything else maps to its
/// layout piece. Containers nest blocks recursively.
#[derive(Clone)]
enum BlockPlan {
    /// Text display lines, already wrapped at the block's width.
    Text(Vec<String>),
    /// An action row of buttons/selects.
    Buttons(Vec<ComponentPlan>),
    Separator { divider: bool, spacing: u32 },
    Image(ImagePlan),
    /// A non-image file's filename row.
    FileRow { filename: String, url: String },
    /// Section: text displays beside a button/thumbnail accessory.
    Section {
        texts: Vec<Vec<String>>,
        accessory: Option<Box<ComponentPlan>>,
        thumbnail: Option<ImagePlan>,
        thumbnail_spoiler: bool,
    },
    Container { accent: Option<Color>, children: Vec<BlockPlan> },
    /// A spoiler-hidden block: drawn covered until clicked. Height is
    /// the inner block's, so revealing never shifts layout.
    Spoiler(Box<BlockPlan>),
    /// A collapsible (24) item: header always drawn; `children` holds
    /// the resolved-expanded content (empty when collapsed), with
    /// `expanded` recording the state at plan-build time.
    Collapsible {
        id: u32,
        label: String,
        description: Option<String>,
        expanded: bool,
        children: Vec<BlockPlan>,
    },
}

/// A container's 0xRRGGBB accent color as a paint color.
fn accent_color(value: u32) -> Color {
    [
        ((value >> 16) & 0xff) as f32 / 255.0,
        ((value >> 8) & 0xff) as f32 / 255.0,
        (value & 0xff) as f32 / 255.0,
        1.0,
    ]
}

/// Height a block consumes at the given content width. The draw loop
/// advances by exactly this (plus the standard 4px block gap).
fn block_height(block: &BlockPlan, width: f32) -> f32 {
    match block {
        BlockPlan::Text(lines) => lines.len() as f32 * MSG_LINE_H,
        BlockPlan::Buttons(_) => 36.0,
        BlockPlan::Separator { divider, spacing } => {
            (if *spacing == 2 { 16.0 } else { 8.0 }) + if *divider { 1.0 } else { 0.0 }
        }
        BlockPlan::Image(image) => image.slot_h,
        BlockPlan::FileRow { .. } => 24.0,
        BlockPlan::Section { texts, accessory, thumbnail, .. } => {
            let text_h: f32 = texts.iter().map(|lines| lines.len() as f32 * MSG_LINE_H).sum();
            let side_h = if thumbnail.is_some() { 80.0 } else if accessory.is_some() { 36.0 } else { 0.0 };
            text_h.max(side_h)
        }
        BlockPlan::Container { children, .. } => {
            let inner = (width - 24.0).max(40.0);
            let mut h = 16.0;
            for (i, child) in children.iter().enumerate() {
                if i > 0 {
                    h += 8.0;
                }
                h += block_height(child, inner);
            }
            h
        }
        BlockPlan::Spoiler(inner) => block_height(inner, width),
        BlockPlan::Collapsible { description, children, .. } => {
            let mut h = 24.0 + if description.is_some() { 16.0 } else { 0.0 };
            if !children.is_empty() {
                let inner = (width - 16.0).max(40.0);
                h += 8.0;
                for (i, child) in children.iter().enumerate() {
                    if i > 0 {
                        h += 8.0;
                    }
                    h += block_height(child, inner);
                }
            }
            h
        }
    }
}

/// A synthetic full message for a snapshot, borrowing the outer
/// message's identity/channel/author purely as layout context (the
/// snapshot card never renders a header).
fn snapshot_synthetic(outer: &Message, snap: &SnapshotMessage) -> Message {
    let mut value = serde_json::to_value(snap).unwrap_or_default();
    if let Some(map) = value.as_object_mut() {
        map.insert("id".into(), serde_json::json!(outer.id.to_string()));
        map.insert("channel_id".into(), serde_json::json!(outer.channel_id.to_string()));
        map.insert("author".into(), serde_json::to_value(&outer.author).unwrap_or_default());
    }
    serde_json::from_value(value).unwrap_or_default()
}

/// All Components V2 text-display strings in a message, for mention
/// token collection (their mentions color like regular content).
fn collect_v2_texts(message: &Message) -> Vec<String> {
    fn from_component(component: &MessageComponent, out: &mut Vec<String>) {
        if component.raw_type == 10 {
            if let Some(content) = &component.content {
                out.push(content.clone());
            }
        }
        for child in &component.components {
            from_component(child, out);
        }
        if let Some(accessory) = &component.accessory {
            from_component(accessory, out);
        }
    }
    let mut out = Vec::new();
    for row in &message.components {
        if row.raw_type == 10 {
            if let Some(content) = &row.content {
                out.push(content.clone());
            }
        }
        for component in &row.components {
            from_component(component, &mut out);
        }
        if let Some(accessory) = &row.accessory {
            from_component(accessory, &mut out);
        }
    }
    // Component embeds carry text displays too.
    for embed in &message.embeds {
        for row in &embed.components {
            if row.raw_type == 10 {
                if let Some(content) = &row.content {
                    out.push(content.clone());
                }
            }
            for component in &row.components {
                from_component(component, &mut out);
            }
            if let Some(accessory) = &row.accessory {
                from_component(accessory, &mut out);
            }
        }
    }
    out
}

#[derive(Clone)]
struct ImagePlan {
    id: u32,
    url: String,
    filename: String,
    /// Vertical slot this image occupies in the message (aspect-derived).
    slot_h: f32,
}

/// Layout height for an inline image: fit width 360 by aspect ratio when
/// the server told us the dimensions, clamped to a sane range.
/// `m:ss` for the video progress readout.
fn fmt_elapsed(sec: f64) -> String {
    let total = sec.max(0.0) as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

fn image_slot_h(width: Option<u32>, height: Option<u32>) -> f32 {
    match (width, height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => (360.0 * h as f32 / w as f32).clamp(56.0, 300.0) + 4.0,
        _ => 184.0,
    }
}

/// A forwarded-message snapshot card: the original message's
/// renderable parts (no author), laid out like a nested message.
#[derive(Clone)]
struct SnapshotPlan {
    time: String,
    lines: Vec<String>,
    attachments: Vec<AttachmentPlan>,
    images: Vec<ImagePlan>,
    embeds: Vec<EmbedPlan>,
    blocks: Vec<BlockPlan>,
    height: f32,
}

#[derive(Clone)]
pub struct MsgPlan {
    id: Snowflake,
    author_id: Snowflake,
    author: String,
    initials: String,
    avatar: Color,
    avatar_url: Option<String>,
    author_color: Color,
    bot: bool,
    edited: bool,
    edited_fits: bool,
    time: String,
    compact: bool,
    pending: bool,
    mentioned: bool,
    content: Vec<String>,
    reply: Option<String>,
    /// (channel, message) the reply preview jumps to when clicked.
    reply_target: Option<(Snowflake, Snowflake)>,
    attachments: Vec<AttachmentPlan>,
    images: Vec<ImagePlan>,
    reaction_rows: Vec<Vec<Reaction>>,
    /// Bot-message component blocks (action rows and Components V2
    /// layout, in payload order).
    blocks: Vec<BlockPlan>,
    /// Forwarded-message snapshot cards.
    snapshots: Vec<SnapshotPlan>,
    application_id: Snowflake,
    flags: u64,
    embeds: Vec<EmbedPlan>,
    highlight: Option<Color>,
    /// Display tokens ("@alice", "#general", ...) of the content's
    /// mentions, colored like Discord at draw time.
    mentions: Vec<String>,
    /// Subset of `mentions` that mention the account itself; drawn
    /// with the highlighted pill background.
    self_mentions: Vec<String>,
    /// Pretty date label when this message starts a new day.
    date_label: Option<String>,
    poll: Option<PollPlan>,
    height: f32,
    y: f32,
}

impl WcordApp {
    /// Draw a fetched avatar/icon. Returns false when the image is not ready
    /// yet (the caller draws its colored-initials fallback).
    fn try_draw_avatar_image(
        &mut self,
        paint: &mut Paint,
        rect: Rect,
        url: Option<String>,
        radius: f32,
    ) -> bool {
        let Some(url) = url else { return false };
        let id = crate::media::url_id(&url);
        if let Some(image) = self.media.get(id) {
            let (width, height, rgba) = (image.width, image.height, image.rgba.clone());
            paint.image(id, rect, width, height, rgba, [1.0; 4], radius);
            return true;
        }
        self.media.request(id, url, 128);
        false
    }

    fn render_content(&self, message: &Message) -> String {
        self.render_any_text(message, &message.content)
    }

    /// The `render_content` pipeline applied to arbitrary message text
    /// (Components V2 text displays carry their own strings).
    fn render_any_text(&self, message: &Message, raw: &str) -> String {
        let mut content = raw.to_string();
        // Resolve user/channel/role mentions.
        content = replace_angle_tokens(&content, |kind, inner| match kind {
            '@' => {
                let is_role = inner.starts_with('&');
                let id: u64 = inner.trim_start_matches(['&', '!']).parse().ok()?;
                if is_role {
                    let guild_id = self.state.channel(message.channel_id).and_then(|c| c.guild_id)?;
                    let guild = self.state.guilds.get(&guild_id)?;
                    guild.roles.iter().find(|r| r.id == id).map(|r| format!("@{}", r.name))
                } else {
                    Some(format!("@{}", self.state.user_name(id)))
                }
            }
            '#' => {
                let id: u64 = inner.parse().ok()?;
                Some(format!("#{}", self.state.channel_name(id)))
            }
            _ => None,
        });
        // Custom emoji <:name:id> -> :name:
        content = replace_emoji(&content);
        let content = strip_markdown(&content);
        // Keep emoji: draw_emoji_text renders them as images.
        display_text_keep_emoji(&content)
    }

    /// Mention tokens exactly as `render_content` displays them, plus
    /// which of them mention the account itself. `extra_texts` carries
    /// Components V2 text-display strings, whose mentions color too.
    fn mention_tokens(&self, message: &Message, extra_texts: &[String]) -> (Vec<String>, Vec<String>) {
        let mut mentions: Vec<String> = Vec::new();
        let mut self_mentions: Vec<String> = Vec::new();
        let me_id = self.state.me.as_ref().map(|me| me.id);
        let my_roles: Vec<Snowflake> = self
            .state
            .channel(message.channel_id)
            .and_then(|c| c.guild_id)
            .and_then(|guild_id| {
                self.state
                    .guilds
                    .get(&guild_id)
                    .and_then(|g| g.members.iter().find(|m| m.user.as_ref().map(|u| u.id) == me_id))
                    .map(|m| m.roles.clone())
            })
            .unwrap_or_default();
        let mut sources: Vec<&str> = vec![message.content.as_str()];
        sources.extend(extra_texts.iter().map(String::as_str));
        for source in &sources {
        replace_angle_tokens(source, |kind, inner| {
            let (token, is_self) = match kind {
                '@' => {
                    let is_role = inner.starts_with('&');
                    let id: u64 = inner.trim_start_matches(['&', '!']).parse().ok()?;
                    if is_role {
                        let guild_id = self.state.channel(message.channel_id).and_then(|c| c.guild_id)?;
                        let guild = self.state.guilds.get(&guild_id)?;
                        let role = guild.roles.iter().find(|r| r.id == id)?;
                        (format!("@{}", role.name), my_roles.contains(&id))
                    } else {
                        (format!("@{}", self.state.user_name(id)), Some(id) == me_id)
                    }
                }
                '#' => {
                    let id: u64 = inner.parse().ok()?;
                    (format!("#{}", self.state.channel_name(id)), false)
                }
                _ => return None,
            };
            if !mentions.contains(&token) {
                mentions.push(token.clone());
            }
            if is_self && !self_mentions.contains(&token) {
                self_mentions.push(token.clone());
            }
            Some(token)
        });
        }
        for special in ["@everyone", "@here"] {
            if sources.iter().any(|s| s.contains(special)) {
                if !mentions.iter().any(|t| t == special) {
                    mentions.push(special.to_string());
                }
                if !self_mentions.iter().any(|t| t == special) {
                    self_mentions.push(special.to_string());
                }
            }
        }
        (mentions, self_mentions)
    }

    /// Wrap blocks in a spoiler cover when the source component is one.
    fn maybe_spoil(blocks: Vec<BlockPlan>, spoiler: bool) -> Vec<BlockPlan> {
        if spoiler {
            blocks.into_iter().map(|b| BlockPlan::Spoiler(Box::new(b))).collect()
        } else {
            blocks
        }
    }

    /// One interactive component as a draw plan (button or select bar).
    fn component_plan_for(component: &MessageComponent, next_menu: &mut u32) -> Option<ComponentPlan> {
        if !(2..=8).contains(&component.raw_type) && !matches!(component.raw_type, 25 | 26) {
            return None;
        }
        let mut plan = ComponentPlan {
            label: component
                .label
                .clone()
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| component.custom_id.clone()),
            emoji_url: component.emoji.as_ref().and_then(crate::media::emoji_url),
            custom_id: component.custom_id.clone(),
            component_type: component.raw_type,
            style: component.style,
            disabled: component.disabled,
            url: component.url.clone(),
            placeholder: component.placeholder.clone().unwrap_or_default(),
            options: component
                .options
                .iter()
                .map(|option| {
                    (
                        option.label.clone(),
                        option.value.clone(),
                        option.description.clone().unwrap_or_default(),
                    )
                })
                .collect(),
            min_values: component.min_values.unwrap_or(1),
            max_values: component.max_values.unwrap_or(1),
            default_values: component
                .options
                .iter()
                .filter(|option| option.default)
                .map(|option| option.value.clone())
                .chain(
                    component
                        .default_values
                        .iter()
                        .filter_map(|value| value.id.map(|id| id.to_string())),
                )
                .collect(),
            menu_groups: Vec::new(),
            menu_ordinal: 0,
            description: component.description.clone().unwrap_or_default(),
        };
        if plan.component_type == 25 {
            plan.menu_ordinal = *next_menu;
            *next_menu += 1;
            plan.label = "...".to_string();
            plan.menu_groups = component
                .groups
                .iter()
                .map(|group| {
                    (
                        group.label.clone(),
                        group
                            .components
                            .iter()
                            .filter_map(|item| Self::component_plan_for(item, next_menu))
                            .collect(),
                    )
                })
                .collect();
        }
        Some(plan)
    }

    /// Wrapped lines for a Components V2 text display.
    fn v2_lines(&self, message: &Message, raw: &str, width: f32) -> Vec<String> {
        wrap_text(&self.render_any_text(message, raw), width.max(40.0), MSG_FONT, false)
    }

    /// A section block: its text displays beside the accessory.
    fn section_block(
        &self,
        message: &Message,
        children: &[MessageComponent],
        accessory: Option<&MessageComponent>,
        width: f32,
        next_menu: &mut u32,
    ) -> BlockPlan {
        let text_w = if accessory.is_some() { (width - 88.0).max(60.0) } else { width };
        let mut texts = Vec::new();
        for child in children {
            if child.raw_type == 10 {
                if let Some(content) = &child.content {
                    let lines = self.v2_lines(message, content, text_w);
                    if lines.iter().any(|l| !l.trim().is_empty()) {
                        texts.push(lines);
                    }
                }
            }
        }
        let (accessory_plan, thumbnail) = match accessory {
            Some(a) if a.raw_type == 11 => (None, a.media.as_ref().and_then(Self::media_image_plan)),
            Some(a) => (Self::component_plan_for(a, next_menu).map(Box::new), None),
            None => (None, None),
        };
        let thumbnail_spoiler = matches!(accessory, Some(a) if a.raw_type == 11 && a.spoiler);
        BlockPlan::Section { texts, accessory: accessory_plan, thumbnail, thumbnail_spoiler }
    }

    /// Blocks for one component inside a container (or a section-less
    /// top-level equivalent).
    fn blocks_from_component(&self, message: &Message, component: &MessageComponent, width: f32, next_collapsible: &mut u32, next_menu: &mut u32) -> Vec<BlockPlan> {
        match component.raw_type {
            // Action rows nested in containers (or sections' siblings).
            1 => {
                let plans: Vec<ComponentPlan> = component.components.iter().filter_map(|c| Self::component_plan_for(c, &mut *next_menu)).collect();
                if plans.is_empty() { Vec::new() } else { vec![BlockPlan::Buttons(plans)] }
            }
            2..=8 | 25 => Self::component_plan_for(component, next_menu).map(|plan| vec![BlockPlan::Buttons(vec![plan])]).unwrap_or_default(),
            9 => vec![self.section_block(message, &component.components, component.accessory.as_deref(), width, &mut *next_menu)],
            10 => match &component.content {
                Some(content) => {
                    let lines = self.v2_lines(message, content, width);
                    if lines.iter().any(|l| !l.trim().is_empty()) { vec![BlockPlan::Text(lines)] } else { Vec::new() }
                }
                None => Vec::new(),
            },
            11 => Self::maybe_spoil(
                component.media.as_ref().and_then(Self::media_image_plan).map(|img| vec![BlockPlan::Image(img)]).unwrap_or_default(),
                component.spoiler,
            ),
            12 => component.items.iter().filter_map(Self::media_image_plan).map(BlockPlan::Image).collect(),
            13 => Self::maybe_spoil(
                match &component.file {
                    Some(media) if Self::media_is_image(media) => {
                        Self::media_image_plan(media).map(|img| vec![BlockPlan::Image(img)]).unwrap_or_default()
                    }
                    Some(media) => vec![BlockPlan::FileRow {
                        filename: Self::media_filename(media),
                        url: media.url.clone(),
                    }],
                    None => Vec::new(),
                },
                component.spoiler,
            ),
            14 => vec![BlockPlan::Separator {
                divider: component.divider.unwrap_or(true),
                spacing: component.spacing.unwrap_or(1),
            }],
            17 => {
                let inner = (width - 24.0).max(40.0);
                let children = component
                    .components
                    .iter()
                    .flat_map(|child| self.blocks_from_component(message, child, inner, &mut *next_collapsible, &mut *next_menu))
                    .collect();
                Self::maybe_spoil(
                    vec![BlockPlan::Container { accent: component.accent_color.map(accent_color), children }],
                    component.spoiler,
                )
            }
            _ => Vec::new(),
        }
    }

    /// Blocks for one top-level message component entry.
    fn blocks_from_row(&self, message: &Message, row: &MessageComponentRow, width: f32, next_collapsible: &mut u32, next_menu: &mut u32) -> Vec<BlockPlan> {
        match row.raw_type {
            // Legacy action row.
            1 => {
                let plans: Vec<ComponentPlan> = row.components.iter().filter_map(|c| Self::component_plan_for(c, &mut *next_menu)).collect();
                if plans.is_empty() { Vec::new() } else { vec![BlockPlan::Buttons(plans)] }
            }
            17 => {
                let inner = (width - 24.0).max(40.0);
                let children = row
                    .components
                    .iter()
                    .flat_map(|child| self.blocks_from_component(message, child, inner, &mut *next_collapsible, &mut *next_menu))
                    .collect();
                Self::maybe_spoil(
                    vec![BlockPlan::Container { accent: row.accent_color.map(accent_color), children }],
                    row.spoiler,
                )
            }
            9 => vec![self.section_block(message, &row.components, row.accessory.as_deref(), width, &mut *next_menu)],
            10 => match &row.content {
                Some(content) => {
                    let lines = self.v2_lines(message, content, width);
                    if lines.iter().any(|l| !l.trim().is_empty()) { vec![BlockPlan::Text(lines)] } else { Vec::new() }
                }
                None => Vec::new(),
            },
            14 => vec![BlockPlan::Separator {
                divider: row.divider.unwrap_or(true),
                spacing: row.spacing.unwrap_or(1),
            }],
            // Bare thumbnail/gallery/file entries carry their media at
            // the row level; convert them through the component path.
            11 | 12 | 13 => {
                let pseudo = MessageComponent {
                    raw_type: row.raw_type,
                    media: row.media.clone(),
                    file: row.file.clone(),
                    items: serde_json::from_value(serde_json::Value::Array(row.items.clone())).unwrap_or_default(),
                    spoiler: row.spoiler,
                    ..Default::default()
                };
                self.blocks_from_component(message, &pseudo, width, &mut *next_collapsible, &mut *next_menu)
            }
            // Collapsible (24): items expand/collapse around their
            // children; expanded state resolves against the user's
            // toggles at plan-build time.
            24 => {
                let items: Vec<wcord_core::discord::model::CollapsibleItem> =
                    serde_json::from_value(serde_json::Value::Array(row.items.clone())).unwrap_or_default();
                let mut blocks = Vec::new();
                for item in &items {
                    let id = *next_collapsible;
                    *next_collapsible += 1;
                    let toggled = self.collapsible_toggles.contains(&(message.channel_id, message.id, id));
                    let expanded = item.expanded ^ toggled;
                    let children = if expanded {
                        let inner = (width - 16.0).max(40.0);
                        item.components
                            .iter()
                            .flat_map(|child| self.blocks_from_component(message, child, inner, &mut *next_collapsible, &mut *next_menu))
                            .collect()
                    } else {
                        Vec::new()
                    };
                    blocks.push(BlockPlan::Collapsible {
                        id,
                        label: item.label.clone(),
                        description: item.description.clone(),
                        expanded,
                        children,
                    });
                }
                blocks
            }
            // Unknown top-level entries: keep any recognizable children.
            _ => row
                .components
                .iter()
                .flat_map(|child| self.blocks_from_component(message, child, width, &mut *next_collapsible, &mut *next_menu))
                .collect(),
        }
    }

    fn media_filename(media: &UnfurledMedia) -> String {
        if let Some(name) = &media.filename {
            if !name.is_empty() {
                return name.clone();
            }
        }
        let path = media.url.split('?').next().unwrap_or(&media.url);
        path.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or("file").to_string()
    }

    fn media_is_image(media: &UnfurledMedia) -> bool {
        if media.content_type.as_deref().map(|ct| ct.starts_with("image/")).unwrap_or(false) {
            return true;
        }
        let name = Self::media_filename(media).to_ascii_lowercase();
        ["png", "jpg", "jpeg", "gif", "webp", "bmp", "avif", "heic", "heif"].iter().any(|ext| name.ends_with(&format!(".{ext}")))
    }

    fn media_image_plan(media: &UnfurledMedia) -> Option<ImagePlan> {
        if media.url.is_empty() {
            return None;
        }
        Some(ImagePlan {
            id: crate::media::url_id(&media.url),
            url: media.url.clone(),
            filename: Self::media_filename(media),
            slot_h: image_slot_h(media.width, media.height),
        })
    }

    fn plan_message(&self, message: &Message, previous: Option<&Message>, width: f32) -> MsgPlan {
        let compact = previous
            .map(|prev| {
                prev.author.id == message.author.id
                    && prev.message_reference.is_none()
                    && message.message_reference.is_none()
                    && !message.pending
                    && match (minutes_of_day(&prev.timestamp), minutes_of_day(&message.timestamp)) {
                        (Some(a), Some(b)) => b.saturating_sub(a) <= 5 && a / 60 == b / 60,
                        _ => false,
                    }
                    && message_date(&prev.timestamp) == message_date(&message.timestamp)
            })
            .unwrap_or(false);

        let content = self
            .message_overrides
            .get(&(message.channel_id, message.id))
            .cloned()
            .unwrap_or_else(|| self.render_content(message));
        let bare = content.trim();
        let bare_media = !bare.contains(char::is_whitespace)
            && bare.starts_with("http")
            && crate::media::image_attachment(bare, None);
        // A bare media link renders as the image only, like Discord.
        let mut lines = if bare_media { Vec::new() } else { wrap_text(&content, width, MSG_FONT, false) };
        if lines.len() > 24 {
            lines.truncate(24);
            lines.push("... (message truncated)".into());
        }

        let reply_target = message
            .message_reference
            .as_ref()
            .and_then(|r| r.message_id.map(|id| (r.channel_id.unwrap_or(message.channel_id), id)))
            .or_else(|| message.referenced_message.as_ref().map(|m| (message.channel_id, m.id)));
        let reply = message.referenced_message.as_ref().map(|referenced| {
            // Media-only messages have no text; say what they contain instead
            // of leaving an empty "> author:" line.
            let mut text = self.render_content(referenced);
            if text.trim().is_empty() {
                text = if let Some(attachment) = referenced.attachments.first() {
                    format!("[file] {}", attachment.filename)
                } else if let Some(sticker) = referenced.sticker_items.first() {
                    format!("[sticker] {}", sticker.name)
                } else if !referenced.embeds.is_empty() {
                    "[embed]".to_string()
                } else {
                    "(no text)".to_string()
                };
            }
            let text = truncate_width(&text, width - 30.0, SMALL_FONT, false);
            format!("> {}: {}", referenced.author.display_name(), text)
        }).or_else(|| {
            message.message_reference.as_ref().map(|_| "> replying to a message".to_string())
        });

        let mut attachments: Vec<AttachmentPlan> = Vec::new();
        let mut images: Vec<ImagePlan> = Vec::new();
        for attachment in message.attachments.iter().take(4) {
            if images.len() < 2
                && crate::media::image_attachment(&attachment.url, attachment.content_type.as_deref())
            {
                images.push(ImagePlan {
                    id: crate::media::url_id(&attachment.url),
                    url: attachment.url.clone(),
                    filename: attachment.filename.clone(),
                    slot_h: image_slot_h(attachment.width, attachment.height),
                });
            } else {
                let media = media_kind(&attachment.filename, attachment.content_type.as_deref());
                let label = match media {
                    MediaKind::Audio => format!("[audio] {} ({})", attachment.filename, human_size(attachment.size)),
                    MediaKind::Video => format!("[video] {} ({})", attachment.filename, human_size(attachment.size)),
                    MediaKind::Other => format!("[file] {} ({})", attachment.filename, human_size(attachment.size)),
                };
                attachments.push(AttachmentPlan {
                    label,
                    url: attachment.url.clone(),
                    filename: attachment.filename.clone(),
                    media,
                });
            }
        }
        let mut next_collapsible = 0u32;
        let mut next_menu = 0u32;
        let mut embeds: Vec<EmbedPlan> = message
            .embeds
            .iter()
            .take(2)
            .map(|embed| {
                let card_w = width.min(420.0);
                let text_w = (card_w - 28.0).max(60.0);
                let title = embed
                    .title
                    .as_deref()
                    .map(display_text_keep_emoji)
                    .unwrap_or_default();
                let description = embed.description.clone().unwrap_or_default();
                let mut lines = wrap_text(&display_text(&description), (card_w - 20.0).max(40.0), SMALL_FONT, false);
                lines.truncate(3);
                let author = embed
                    .author
                    .as_ref()
                    .map(|a| display_text(&a.name))
                    .filter(|name| !name.trim().is_empty());
                let fields: Vec<EmbedFieldPlan> = embed
                    .fields
                    .iter()
                    .take(8)
                    .filter_map(|field| {
                        let name = display_text(&field.name);
                        let value_w = if field.inline { (text_w / 2.0 - 8.0).max(40.0) } else { text_w };
                        let mut flines = wrap_text(&display_text(&field.value), value_w, 12.0, false);
                        flines.truncate(4);
                        if name.trim().is_empty() && flines.is_empty() {
                            None
                        } else {
                            Some(EmbedFieldPlan { name, lines: flines, inline: field.inline })
                        }
                    })
                    .collect();
                let media_plan = |media: &Option<wcord_core::discord::model::EmbedMedia>| -> Option<ImagePlan> {
                    let media = media.as_ref()?;
                    if media.url.is_empty() || !crate::media::image_attachment(&media.url, None) {
                        return None;
                    }
                    Some(ImagePlan {
                        id: crate::media::url_id(&media.url),
                        url: media.url.clone(),
                        filename: String::new(),
                        slot_h: image_slot_h(media.width, media.height),
                    })
                };
                let image = media_plan(&embed.image);
                let image_h = match (&embed.image, &image) {
                    (Some(media), Some(_)) => {
                        let img_w = (card_w - 20.0).max(40.0);
                        match (media.width, media.height) {
                            (Some(w), Some(h)) if w > 0 && h > 0 => (img_w * h as f32 / w as f32).clamp(40.0, 220.0),
                            _ => (img_w * 0.5625).clamp(40.0, 220.0),
                        }
                    }
                    _ => 0.0,
                };
                let thumbnail = media_plan(&embed.thumbnail);
                let mut footer_parts: Vec<String> = Vec::new();
                if let Some(name) = embed.provider.as_ref().and_then(|p| p.name.as_deref()).filter(|n| !n.is_empty()) {
                    footer_parts.push(name.to_string());
                }
                if let Some(text) = embed.footer.as_ref().map(|f| f.text.as_str()).filter(|t| !t.is_empty()) {
                    footer_parts.push(text.to_string());
                }
                if let Some(url) = &embed.url {
                    footer_parts.push(url_host(url));
                }
                let footer = if footer_parts.is_empty() {
                    None
                } else {
                    Some(footer_parts.join(" • "))
                };
                let blocks: Vec<BlockPlan> = embed
                    .components
                    .iter()
                    .flat_map(|row| self.blocks_from_row(message, row, text_w, &mut next_collapsible, &mut next_menu))
                    .collect();
                let blocks_h: f32 = blocks.iter().map(|b| block_height(b, text_w) + 4.0).sum();
                EmbedPlan {
                    title,
                    author,
                    lines,
                    fields,
                    image,
                    image_h,
                    thumbnail,
                    footer,
                    color: embed.color.filter(|c| *c != 0).map(role_color),
                    url: embed.url.clone(),
                    blocks,
                    blocks_h,
                }
            })
            .collect();
        // Stickers render like small images; Lottie ones cannot.
        for sticker in message.sticker_items.iter().take(2) {
            if sticker.format_type == 3 {
                attachments.push(AttachmentPlan {
                    label: format!("[sticker] {}", sticker.name),
                    url: String::new(),
                    filename: sticker.name.clone(),
                    media: MediaKind::Other,
                });
                continue;
            }
            if images.len() >= 2 {
                break;
            }
            let extension = if sticker.format_type == 4 { "gif" } else { "png" };
            let url = format!("https://media.discordapp.net/stickers/{}.{extension}?size=160", sticker.id);
            images.push(ImagePlan {
                id: crate::media::url_id(&url),
                url,
                filename: sticker.name.clone(),
                slot_h: 184.0,
            });
        }
        // GIF and media embeds (Tenor/Klipy links unfurl into these).
        for embed in message.embeds.iter().take(2) {
            if images.len() >= 2 {
                break;
            }
            let media = embed
                .image
                .as_ref()
                .or(embed.thumbnail.as_ref())
                .or(embed.video.as_ref());
            let Some(media) = media else { continue };
            if !crate::media::image_attachment(&media.url, None) {
                // Video embeds get a playable attachment row instead of
                // being silently dropped.
                let is_video = embed
                    .video
                    .as_ref()
                    .map(|v| &v.url == &media.url)
                    .unwrap_or(false);
                if is_video {
                    let filename = embed.title.clone().unwrap_or_else(|| "video".into());
                    attachments.push(AttachmentPlan {
                        label: format!("[video] {filename}"),
                        url: media.url.clone(),
                        filename,
                        media: MediaKind::Video,
                    });
                }
                continue;
            }
            images.push(ImagePlan {
                id: crate::media::url_id(&media.url),
                url: media.url.clone(),
                filename: embed.title.clone().unwrap_or_else(|| "embed".into()),
                slot_h: image_slot_h(media.width, media.height),
            });
        }
        // The same media must not render twice: once as the big inline
        // image above and again inside the embed card (where it overflowed
        // the card and drew a stray thumbnail over the reactions).
        {
            let inline_urls: Vec<String> = images.iter().map(|i| i.url.clone()).collect();
            for plan in embeds.iter_mut() {
                let dup = |p: &Option<ImagePlan>| {
                    p.as_ref().map(|i| inline_urls.contains(&i.url)).unwrap_or(false)
                };
                if dup(&plan.image) {
                    plan.image = None;
                    plan.image_h = 0.0;
                }
                if dup(&plan.thumbnail) {
                    plan.thumbnail = None;
                }
            }
        }
        // A bare image URL in the content renders inline too.
        if images.len() < 2 && bare_media {
            images.push(ImagePlan {
                id: crate::media::url_id(bare),
                url: bare.to_string(),
                filename: "image".into(),
                slot_h: 184.0,
            });
        }

        // Bot-message components: legacy action rows and Components V2
        // layout alike, flattened into draw blocks in payload order.
        let blocks: Vec<BlockPlan> = message
            .components
            .iter()
            .take(40)
            .flat_map(|row| self.blocks_from_row(message, row, width, &mut next_collapsible, &mut next_menu))
            .collect();
        let v2_texts = collect_v2_texts(message);
        // Forwarded-message snapshots: layout each as a nested message
        // plan at card width, keeping only its renderable parts.
        let snapshots: Vec<SnapshotPlan> = message
            .message_snapshots
            .iter()
            .map(|snap| {
                let inner_w = (width.min(420.0) - 28.0).max(60.0);
                let synthetic = snapshot_synthetic(message, &snap.message);
                let sub = self.plan_message(&synthetic, None, inner_w);
                let height = 30.0
                    + sub.content.len() as f32 * MSG_LINE_H
                    + sub.attachments.len() as f32 * 17.0
                    + sub.images.iter().map(|i| i.slot_h).sum::<f32>()
                    + sub.embeds.iter().map(|e| embed_card_height(e) + 4.0).sum::<f32>()
                    + sub.blocks.iter().map(|b| block_height(b, inner_w) + 4.0).sum::<f32>()
                    + 8.0;
                SnapshotPlan {
                    time: message_time(&snap.message.timestamp),
                    lines: sub.content,
                    attachments: sub.attachments,
                    images: sub.images,
                    embeds: sub.embeds,
                    blocks: sub.blocks,
                    height,
                }
            })
            .collect();

        let mentioned = message
            .mentions
            .iter()
            .any(|u| self.state.me.as_ref().map(|me| me.id == u.id).unwrap_or(false));
        let reaction_rows = layout_reactions(&message.reactions, width);
        let mut author = message.author.display_name().to_string();
        let date = message_date(&message.timestamp);
        let date_changed = previous.map(|p| message_date(&p.timestamp) != date).unwrap_or(true);
        let time = if date_changed {
            let short = if date.len() >= 10 { &date[5..] } else { date.as_str() };
            format!("{short} {}", message_time(&message.timestamp))
        } else {
            message_time(&message.timestamp)
        };
        let edited = message.edited_timestamp.is_some();
        let edited_fits = !edited
            || lines
                .last()
                .map(|line| text_width(line, MSG_FONT, false) + 76.0 < width)
                .unwrap_or(true);
        let mut height = 6.0 + 4.0;
        height += if compact { 2.0 } else { 20.0 };
        if date_changed {
            height += 22.0;
        }
        if edited && !edited_fits {
            height += 14.0;
        }
        if reply.is_some() {
            height += 17.0;
        }
        height += lines.len().max(1) as f32 * MSG_LINE_H;
        height += attachments.len() as f32 * 17.0;
        height += images.iter().map(|image| image.slot_h).sum::<f32>();
        height += reaction_rows.len() as f32 * 24.0;
        height += blocks.iter().map(|b| block_height(b, width) + 4.0).sum::<f32>();
        height += snapshots.iter().map(|s| s.height + 6.0).sum::<f32>();
        for embed in &embeds {
            height += embed_card_height(embed);
        }
        let poll = message.poll.as_ref().map(|poll| {
            let card_text_w = (width.min(420.0) - 24.0).max(60.0);
            let mut question_lines = wrap_text(&display_text(&poll.question.text), card_text_w, 15.0, true);
            question_lines.truncate(2);
            let counts: std::collections::HashMap<i32, (u32, bool)> = poll
                .results
                .as_ref()
                .map(|r| r.answer_counts.iter().map(|c| (c.id, (c.count, c.me_voted))).collect())
                .unwrap_or_default();
            let total_votes: u32 = counts.values().map(|(c, _)| *c).sum();
            let ended = poll.results.as_ref().map(|r| r.is_finalized).unwrap_or(false)
                || poll
                    .expiry
                    .as_deref()
                    .map(|e| e < crate::widgets::now_iso().as_str())
                    .unwrap_or(false);
            PollPlan {
                question_lines,
                answers: poll
                    .answers
                    .iter()
                    .map(|a| {
                        let (count, voted) = counts.get(&a.answer_id).copied().unwrap_or((0, false));
                        (
                            a.answer_id,
                            display_text(a.poll_media.text.as_deref().unwrap_or("")),
                            a.poll_media.emoji.as_ref().and_then(crate::media::emoji_url),
                            count,
                            voted,
                        )
                    })
                    .collect(),
                has_results: poll.results.is_some(),
                ended,
                total_votes,
                allow_multiselect: poll.allow_multiselect,
            }
        });
        if let Some(poll_plan) = &poll {
            height += poll_card_height(poll_plan);
        }
        if !compact {
            height = height.max(46.0);
        }
        // Guild messages show the member's nickname (when set) in the
        // color of their highest colored role, like real Discord.
        let mut author_color = self.theme.text_bright;
        if let Some(guild_id) = self.state.guild_id_for_channel(message.channel_id) {
            if let Some((nick, raw)) = self.state.member_identity(guild_id, message.author.id) {
                author = nick;
                if raw != 0 {
                    author_color = role_color(raw);
                }
            }
        }
        let (mentions, self_mentions) = self.mention_tokens(message, &v2_texts);
        MsgPlan {
            id: message.id,
            author_id: message.author.id,
            author,
            initials: message.author.initials(),
            avatar: avatar_color(message.author.id),
            avatar_url: crate::media::avatar_url(&message.author, crate::media::AVATAR_SIZE),
            author_color,
            bot: message.author.bot,
            edited,
            edited_fits,
            time,
            compact,
            pending: message.pending,
            mentioned,
            content: lines,
            reply,
            reply_target,
            attachments,
            images,
            reaction_rows,
            blocks,
            snapshots,
            application_id: message.application_id.unwrap_or(message.author.id),
            flags: message.flags,
            embeds,
            highlight: self.message_highlights.get(&(message.channel_id, message.id)).copied(),
            mentions,
            self_mentions,
            date_label: if date_changed { Some(pretty_date(&date)) } else { None },
            poll,
            height,
            y: 0.0,
        }
    }
}

/// Walk `<@id>`, `<#id>`, `<@&id>` tokens and let the resolver rewrite them.
fn replace_angle_tokens(text: &str, mut resolve: impl FnMut(char, &str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('>') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inner = &after[..end];
        let replaced = if let Some(inner) = inner.strip_prefix('@') {
            resolve('@', inner)
        } else if let Some(inner) = inner.strip_prefix('#') {
            resolve('#', inner)
        } else {
            None
        };
        match replaced {
            Some(value) => out.push_str(&value),
            None => {
                out.push('<');
                out.push_str(inner);
                out.push('>');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn replace_emoji(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('>') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inner = &after[..end];
        let emoji = inner.strip_prefix(':').or_else(|| inner.strip_prefix("a:"));
        if let Some(emoji) = emoji {
            let mut parts = emoji.split(':');
            if let (Some(name), Some(_id)) = (parts.next(), parts.next()) {
                out.push(':');
                out.push_str(name);
                out.push(':');
                rest = &after[end + 1..];
                continue;
            }
        }
        out.push('<');
        out.push_str(inner);
        out.push('>');
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Remove Discord markdown syntax while keeping the readable text.
pub fn strip_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' if i + 1 < chars.len() => {
                out.push(chars[i + 1]);
                i += 2;
            }
            '*' | '_' | '~' | '|' | '`' => {
                // Collapse runs of the same marker (**, __, ~~, ||, ```).
                let marker = chars[i];
                // Underscores inside identifiers (snake_case) are not markup.
                if marker == '_' {
                    let prev = if i > 0 { Some(chars[i - 1]) } else { None };
                    let next = chars.get(i + 1).copied();
                    if prev.map(|c| c.is_alphanumeric()).unwrap_or(false)
                        && next.map(|c| c.is_alphanumeric()).unwrap_or(false)
                    {
                        out.push(marker);
                        i += 1;
                        continue;
                    }
                }
                let mut j = i;
                while j < chars.len() && chars[j] == marker {
                    j += 1;
                }
                i = j;
            }
            '[' => {
                // [text](url) -> text
                if let Some(close) = chars[i..].iter().position(|c| *c == ']') {
                    let close = i + close;
                    if chars.get(close + 1) == Some(&'(') {
                        if let Some(paren) = chars[close + 1..].iter().position(|c| *c == ')') {
                            let text: String = chars[i + 1..close].iter().collect();
                            out.push_str(&text);
                            i = close + 1 + paren + 1;
                            continue;
                        }
                    }
                }
                out.push(chars[i]);
                i += 1;
            }
            '>' if i == 0 || chars[i - 1] == '\n' => {
                // Quote marker: keep the text, drop the '>'.
                i += 1;
                if chars.get(i) == Some(&' ') {
                    i += 1;
                }
            }
            '#' if i == 0 || chars[i - 1] == '\n' => {
                // Heading markers at line start.
                while i < chars.len() && chars[i] == '#' {
                    i += 1;
                }
                if chars.get(i) == Some(&' ') {
                    i += 1;
                }
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// Human text for an audit-log action type (common subset; unknown
/// types fall back to a generic label).
fn audit_action_text(action_type: u32) -> String {
    let text = match action_type {
        1 => "updated the server",
        2 => "created channel",
        3 => "updated channel",
        4 => "deleted channel",
        5 => "created a channel permission overwrite on",
        6 => "updated a channel permission overwrite on",
        7 => "deleted a channel permission overwrite on",
        8 => "kicked",
        9 => "pruned members from",
        10 => "banned",
        11 => "unbanned",
        12 => "updated member",
        13 => "updated roles of",
        14 => "moved",
        15 => "disconnected",
        16 => "added bot",
        17 => "created role",
        18 => "updated role",
        19 => "deleted role",
        20 => "created invite for",
        21 => "updated invite for",
        22 => "deleted invite for",
        23 => "created webhook",
        24 => "updated webhook",
        25 => "deleted webhook",
        26 => "created emoji",
        27 => "updated emoji",
        28 => "deleted emoji",
        29 => "deleted a message in",
        30 => "bulk-deleted messages in",
        31 => "pinned a message in",
        32 => "unpinned a message in",
        33 => "created integration",
        34 => "updated integration",
        35 => "deleted integration",
        36 => "created stage instance in",
        37 => "updated stage instance in",
        38 => "deleted stage instance in",
        40 => "created thread",
        41 => "updated thread",
        42 => "deleted thread",
        44 => "updated application command permissions",
        50 => "created auto-moderation rule",
        51 => "updated auto-moderation rule",
        52 => "deleted auto-moderation rule",
        56 => "created guild scheduled event",
        57 => "updated guild scheduled event",
        58 => "deleted guild scheduled event",
        62 => "created soundboard sound",
        63 => "updated soundboard sound",
        64 => "deleted soundboard sound",
        _ => return format!("action {action_type} on"),
    };
    text.to_string()
}

/// One-line summary of an audit entry's changes (first few scalar
/// changes; arrays summarized by length).
fn audit_changes_summary(entry: &wcord_core::discord::model::AuditLogEntry) -> String {
    fn scalar(value: &serde_json::Value) -> Option<String> {
        match value {
            serde_json::Value::String(s) => Some(truncate_width(s, 90.0, 11.0, false)),
            serde_json::Value::Bool(b) => Some(b.to_string()),
            serde_json::Value::Number(n) => Some(n.to_string()),
            serde_json::Value::Array(a) => Some(format!("{} items", a.len())),
            _ => None,
        }
    }
    let mut parts: Vec<String> = Vec::new();
    for change in entry.changes.iter().take(3) {
        let old = change.old_value.as_ref().and_then(scalar);
        let new = change.new_value.as_ref().and_then(scalar);
        let part = match (old, new) {
            (Some(old), Some(new)) if old != new => format!("{}: {old} → {new}", change.key),
            (None, Some(new)) => format!("{} → {new}", change.key),
            (Some(old), None) => format!("{} removed ({old})", change.key),
            _ => continue,
        };
        parts.push(part);
    }
    if entry.changes.len() > 3 {
        parts.push(format!("+{} more", entry.changes.len() - 3));
    }
    parts.join("; ")
}

/// Short date/time for a snowflake id's creation millisecond.
fn snowflake_time(id: Snowflake) -> String {
    let ms = (id >> 22) as i64 + 1_420_070_400_000;
    let iso = wcord_core::discord::gateway::iso8601_from_ms(ms);
    if iso.len() >= 16 {
        format!("{} {}", &iso[5..10], &iso[11..16])
    } else {
        iso
    }
}

// --------------------------------------------------------------------- draw

impl WcordApp {
    pub fn draw(&mut self, canvas: &mut UiCanvas) {
        self.hit = Hitboxes::default();
        self.poll_player();
        self.poll_video();
        let screen = Rect::new(0.0, 0.0, canvas.screen_size.x, canvas.screen_size.y);
        self.viewport = (screen.w, screen.h);
        let mut paint = Paint::new(canvas);
        match self.screen {
            Screen::Login => self.draw_login(&mut paint, screen),
            Screen::Main => {
                if self.quick_open {
                    paint.text_enabled = false;
                    self.draw_main(&mut paint, screen);
                    paint.text_enabled = true;
                    paint.layer = 1.0;
                    self.draw_quick_switcher(&mut paint, screen);
                    paint.layer = 0.0;
                } else if self.server_settings.is_some() {
                    // Text is drawn in a separate pass by yhandi; suppress the
                    // background's text so it cannot bleed over the panel.
                    paint.text_enabled = false;
                    self.draw_main(&mut paint, screen);
                    paint.text_enabled = true;
                    paint.layer = 1.0;
                    self.draw_server_settings(&mut paint, screen);
                    paint.layer = 0.0;
                } else if self.search_open {
                    // yhandi draws all text after all primitives; suppress the
                    // background text so it cannot bleed over the overlay.
                    paint.text_enabled = false;
                    self.draw_main(&mut paint, screen);
                    paint.text_enabled = true;
                    paint.layer = 1.0;
                    self.draw_search(&mut paint, screen);
                    paint.layer = 0.0;
                } else {
                    self.draw_main(&mut paint, screen);
                }
            }
            Screen::Settings => {
                // Text is drawn in a separate pass by yhandi; suppress the
                // background screen's text so it cannot bleed over the panel.
                paint.text_enabled = false;
                self.draw_main(&mut paint, screen);
                paint.text_enabled = true;
                paint.layer = 1.0;
                self.draw_settings(&mut paint, screen);
                paint.layer = 0.0;
            }
        }
        paint.layer = 1.0;
        self.draw_toast(&mut paint, screen);
        self.draw_update_banner(&mut paint, screen);
        self.draw_emoji_picker(&mut paint, screen);
        self.draw_soundboard_picker(&mut paint, screen);
        self.draw_modal(&mut paint, screen);
        self.draw_events_panel(&mut paint, screen);
        self.draw_rename_dm(&mut paint, screen);
        self.draw_stage_topic_prompt(&mut paint, screen);
        self.draw_emoji_name_prompt(&mut paint, screen);
        self.draw_folder_rename(&mut paint, screen);
        self.draw_forward_picker(&mut paint, screen);
        self.draw_group_add_picker(&mut paint, screen);
        self.draw_move_picker(&mut paint, screen);
        self.draw_sticker_picker(&mut paint, screen);
        self.draw_gif_picker(&mut paint, screen);
        self.draw_add_server(&mut paint, screen);
        self.draw_viewer(&mut paint, screen);
        paint.layer = 2.0;
        self.draw_video(&mut paint, screen);
        self.draw_drop_overlay(&mut paint, screen);
    
        if std::env::var_os("WCORD_DEBUG_HITS").is_some() {
            let rows: Vec<(u64, String, [f32; 4])> = self
                .hit
                .channel_rows
                .iter()
                .map(|(id, rect)| (*id, self.state.channel_name(*id), [rect.x, rect.y, rect.w, rect.h]))
                .collect();
            log::debug!("hit channel rows: {rows:?}");
            let guilds: Vec<(u64, String, [f32; 4])> = self
                .hit
                .guild_buttons
                .iter()
                .filter_map(|(id, rect)| {
                    let id = (*id)?;
                    let name = self.state.guilds.get(&id).map(|g| g.name.clone()).unwrap_or_default();
                    Some((id, name, [rect.x, rect.y, rect.w, rect.h]))
                })
                .collect();
            log::debug!("hit guild rows: {guilds:?}");
        }
        if self.screen_picker.is_some() {
            self.draw_screen_picker(&mut paint, screen);
        }
        self.draw_context_menu(&mut paint, screen);
    }

    /// Sticker grid for the active server.
    fn draw_sticker_picker(&mut self, paint: &mut Paint, screen: Rect) {
        let Some(picker) = self.sticker_picker.clone() else { return };
        let stickers = self.available_stickers();
        let cols = 5usize;
        let cell = 56.0;
        let rows = stickers.len().max(1).div_ceil(cols) as f32;
        let pad = 10.0;
        let w = cols as f32 * cell + pad * 2.0;
        let h = rows * cell + pad * 2.0 + 18.0;
        let x = picker.anchor.x.clamp(8.0, (screen.right() - w - 8.0).max(8.0));
        let mut y = picker.anchor.y - h - 6.0;
        if y < 8.0 {
            y = (picker.anchor.bottom() + 6.0).min(screen.bottom() - h - 8.0);
        }
        let panel = Rect::new(x, y, w, h);
        paint.rounded(panel, 8.0, self.theme.background_tertiary);
        paint.bordered(panel, 8.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        paint.text_top(panel.x + pad, panel.y + 6.0, "Stickers", 12.0, self.theme.text_muted, false);
        self.hit.sticker_cells.clear();
        for (index, sticker) in stickers.iter().enumerate() {
            let rect = Rect::new(
                panel.x + pad + (index % cols) as f32 * cell,
                panel.y + 22.0 + (index / cols) as f32 * cell,
                cell,
                cell,
            );
            if hovered(self.mouse, rect) {
                paint.rounded(rect, 5.0, self.theme.background_hover);
            }
            if picker.nav_active && picker.selected == index {
                paint.bordered(rect, 5.0, [0.0; 4], 2.0, self.theme.accent);
            }
            let url = crate::media::sticker_url(sticker.id, sticker.format_type, 160);
            let inner = Rect::new(rect.x + 4.0, rect.y + 4.0, cell - 8.0, cell - 8.0);
            if !self.try_draw_avatar_image(paint, inner, url, 4.0) {
                paint.text_in(inner, &sticker.name, 9.0, self.theme.text_muted, false, inner.w);
            }
            self.hit.sticker_cells.push((sticker.id, rect));
        }
        if stickers.is_empty() {
            paint.text_top(panel.x + pad, panel.y + 30.0, "No stickers in this server.", 11.0, self.theme.text_muted, false);
        }
    }

    /// Emoji grid for reactions or composer inserts.
    /// Soundboard picker anchored at the stage sound button.
    /// Forward-message destination picker modal.
    /// Create-event form inside the events panel: type toggle,
    /// text fields, channel list (voice mode), create button.
    fn draw_event_create_form(&mut self, paint: &mut Paint, panel: Rect, guild_id: Snowflake) {
        let Some(form) = self.event_create.clone() else { return };
        let mouse = self.mouse;
        let mut y = panel.y + 48.0;
        // Type toggle: voice-channel event vs external event.
        let voice_btn = Rect::new(panel.x + 16.0, y, 150.0, 30.0);
        paint.rounded(voice_btn, 6.0, if form.external { self.theme.background_selected } else { with_alpha(self.theme.accent, 0.85) });
        paint.centered_text(voice_btn.x + voice_btn.w / 2.0, voice_btn.y + 20.0, "Voice channel", 12.0, [1.0; 4], false);
        self.hit.event_form_voice = voice_btn;
        let ext_btn = Rect::new(voice_btn.right() + 8.0, y, 150.0, 30.0);
        paint.rounded(ext_btn, 6.0, if form.external { with_alpha(self.theme.accent, 0.85) } else { self.theme.background_selected });
        paint.centered_text(ext_btn.x + ext_btn.w / 2.0, ext_btn.y + 20.0, "External", 12.0, [1.0; 4], false);
        self.hit.event_form_external = ext_btn;
        let _ = mouse;
        y += 42.0;

        let field = |paint: &mut Paint, y: &mut f32, label: &str, input: &TextInput, focus: u8, form_focus: u8, placeholder: &str, hits: &mut Vec<(u8, Rect)>| {
            paint.text_top(panel.x + 16.0, *y, label, 11.0, self.theme.text_muted, false);
            *y += 16.0;
            let rect = Rect::new(panel.x + 16.0, *y, panel.w - 32.0, 32.0);
            let focused = focus == form_focus;
            paint.rounded(rect, 6.0, self.theme.background_input);
            paint.bordered(rect, 6.0, [0.0; 4], 1.0, if focused { self.theme.accent } else { with_alpha(self.theme.border, 0.8) });
            let shown = display_text(&input.text);
            if shown.is_empty() {
                paint.text_top(rect.x + 10.0, rect.y + 9.0, placeholder, 12.0, self.theme.text_muted, false);
            } else {
                paint.text_clipped(rect.x + 10.0, rect.y + 9.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, rect.w - 20.0);
                if focused {
                    let before: String = shown.chars().take(input.cursor).collect();
                    let cx = rect.x + 10.0 + text_width(&before, 12.0, false);
                    paint.rounded(Rect::new(cx, rect.y + 8.0, 2.0, 16.0), 1.0, self.theme.accent);
                }
            }
            hits.push((focus, rect));
            *y += 44.0;
        };
        field(paint, &mut y, "Name", &form.name, 0, form.focus, "Launch party", &mut self.hit.event_form_fields);
        field(paint, &mut y, "Start (2026-12-20T18:00)", &form.start, 1, form.focus, "2026-12-20T18:00", &mut self.hit.event_form_fields);
        if form.external {
            field(paint, &mut y, "End (2026-12-20T19:00)", &form.end, 2, form.focus, "2026-12-20T19:00", &mut self.hit.event_form_fields);
            field(paint, &mut y, "Location", &form.location, 3, form.focus, "https://example.com/stream", &mut self.hit.event_form_fields);
        }
        field(paint, &mut y, "Description (optional)", &form.description, 4, form.focus, "What is this event about?", &mut self.hit.event_form_fields);

        if !form.external {
            paint.text_top(panel.x + 16.0, y, "Channel", 11.0, self.theme.text_muted, false);
            y += 18.0;
            let channels: Vec<(Snowflake, String)> = self
                .state
                .guild_channels(guild_id)
                .into_iter()
                .filter_map(|cid| {
                    self.state
                        .channel(cid)
                        .filter(|c| !c.is_thread() && c.kind != 4)
                        .map(|c| (cid, c.display_name(self.state.me.as_ref())))
                })
                .collect();
            for (channel_id, label) in &channels {
                if y + 28.0 > panel.bottom() - 56.0 {
                    break;
                }
                let row = Rect::new(panel.x + 16.0, y, panel.w - 32.0, 26.0);
                if hovered(self.mouse, row) {
                    paint.rounded(row, 5.0, self.theme.background_hover);
                }
                if form.channel_id == Some(*channel_id) {
                    paint.bordered(row, 5.0, [0.0; 4], 1.5, self.theme.accent);
                }
                paint.text_clipped(row.x + 10.0, row.y + 6.0, label, 12.0, self.theme.text_normal, false, row.w - 20.0);
                self.hit.event_form_channels.push((*channel_id, row));
                y += 30.0;
            }
        }
        let create = Rect::new(panel.right() - 140.0, panel.bottom() - 44.0, 124.0, 32.0);
        paint.rounded(create, 6.0, self.theme.accent);
        let create_label = if self.event_create.as_ref().map(|f| f.editing.is_some()).unwrap_or(false) {
            "Save changes"
        } else {
            "Create event"
        };
        paint.centered_text(create.x + create.w / 2.0, create.y + 21.0, create_label, 12.0, [1.0; 4], true);
        self.hit.event_form_create = create;
    }

    /// Scheduled-events panel for the active guild: upcoming events
    /// sorted by start time; clicking a row jumps to its channel.
    fn draw_events_panel(&mut self, paint: &mut Paint, screen: Rect) {
        if !self.events_open {
            return;
        }
        let Some(guild_id) = self.events_guild else { return };
        // Snapshot row data first: drawing takes &mut self.
        let rows: Vec<(Snowflake, Option<Snowflake>, String, String, u8)> = self
            .state
            .scheduled_events_for(guild_id)
            .iter()
            .filter(|ev| ev.status == 1 || ev.status == 2)
            .map(|ev| {
                let ts = &ev.scheduled_start_time;
                let when = if ts.len() >= 16 { format!("{} {}", &ts[5..10], &ts[11..16]) } else { ts.clone() };
                let where_ = match ev.channel_id {
                    Some(channel) => self.state.channel_name(channel),
                    None => ev
                        .entity_metadata
                        .as_ref()
                        .and_then(|m| m.location.clone())
                        .unwrap_or_else(|| "External".to_string()),
                };
                let sub = match ev.user_count {
                    Some(n) => format!("{when} - {where_} - {n} interested"),
                    None => format!("{when} - {where_}"),
                };
                (ev.id, ev.channel_id, ev.name.clone(), sub, ev.status)
            })
            .collect();

        paint.rect(screen, [0.0, 0.0, 0.0, 0.55]);
        let w = 540.0f32.min(screen.w - 32.0);
        let form_open = self.event_create.is_some();
        let h = (if form_open { 560.0f32 } else { 440.0f32 }).min(screen.h - 32.0);
        let panel = Rect::new((screen.w - w) / 2.0, ((screen.h - h) / 2.0).max(16.0), w, h);
        paint.rounded(panel, 10.0, self.theme.background_secondary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.events_panel = panel;
        paint.text_top(
            panel.x + 16.0,
            panel.y + 14.0,
            if self.event_create.as_ref().map(|f| f.editing.is_some()).unwrap_or(false) {
                "Edit event"
            } else if form_open {
                "Create event"
            } else {
                "Scheduled events"
            },
            16.0,
            self.theme.text_bright,
            true,
        );
        if form_open {
            self.draw_event_create_form(paint, panel, guild_id);
            return;
        }
        if self.can_create_events(guild_id) {
            let create = Rect::new(panel.right() - 140.0, panel.y + 10.0, 124.0, 28.0);
            paint.rounded(create, 6.0, self.theme.accent);
            paint.centered_text(create.x + create.w / 2.0, create.y + 19.0, "Create event", 11.0, [1.0; 4], true);
            self.hit.event_create_btn = create;
        }
        let mut y = panel.y + 48.0;
        if rows.is_empty() {
            let note = if self.events_loading { "Loading events..." } else { "No upcoming events." };
            paint.text_top(panel.x + 16.0, y + 8.0, note, 13.0, self.theme.text_muted, false);
            return;
        }
        for (event_id, channel_id, name, sub, status) in &rows {
            let row = Rect::new(panel.x + 12.0, y, panel.w - 24.0, 62.0);
            if row.bottom() > panel.bottom() - 12.0 {
                break;
            }
            if hovered(self.mouse, row) {
                paint.rounded(row, 8.0, self.theme.background_hover);
            }
            let moderator = self.can_create_events(guild_id);
            let text_w = if moderator { row.w - 260.0 } else { row.w - 124.0 };
            paint.text_clipped(row.x + 12.0, row.y + 10.0, name, 14.0, self.theme.text_bright, true, text_w);
            paint.text_clipped(row.x + 12.0, row.y + 32.0, sub, 12.0, self.theme.text_muted, false, text_w);
            if *status == 2 {
                let live_x = if moderator { row.right() - 244.0 } else { row.right() - 160.0 };
                paint.text_top(live_x, row.y + 10.0, "LIVE", 11.0, self.theme.danger, true);
            }
            if moderator {
                let edit_btn = Rect::new(row.right() - 164.0, row.y + 16.0, 56.0, 30.0);
                paint.rounded(edit_btn, 6.0, self.theme.background_tertiary);
                paint.centered_text(edit_btn.x + edit_btn.w / 2.0, edit_btn.y + 20.0, "Edit", 11.0, [1.0; 4], true);
                self.hit.event_edit.push((*event_id, edit_btn));
                let del_btn = Rect::new(row.right() - 228.0, row.y + 16.0, 56.0, 30.0);
                paint.rounded(del_btn, 6.0, self.theme.background_tertiary);
                paint.centered_text(del_btn.x + del_btn.w / 2.0, del_btn.y + 20.0, "Delete", 11.0, self.theme.danger, true);
                self.hit.event_delete.push((*event_id, del_btn));
            }
            let subscribed = self.state.subscribed_events.contains(event_id);
            let btn = Rect::new(row.right() - 100.0, row.y + 16.0, 88.0, 30.0);
            paint.rounded(btn, 6.0, if subscribed { with_alpha(self.theme.accent, 0.85) } else { self.theme.background_tertiary });
            paint.centered_text(btn.x + btn.w / 2.0, btn.y + 20.0, "Interested", 11.0, [1.0; 4], true);
            self.hit.event_subscribe.push((*event_id, btn));
            self.hit.event_rows.push((*event_id, *channel_id, row));
            y += 66.0;
        }
    }

    /// Bot modal dialog: title, static texts and labelled inputs.
    fn draw_modal(&mut self, paint: &mut Paint, screen: Rect) {
        let Some(modal) = self.modal.clone() else { return };
        use crate::app::{ModalItem};
        paint.rect(screen, [0.0, 0.0, 0.0, 0.55]);
        let w = 460.0f32.min(screen.w - 32.0);
        let inner_w = w - 32.0;
        let mut content_h = 0.0f32;
        for item in &modal.items {
            match item {
                ModalItem::Text(text) => {
                    content_h += wrap_text(text, inner_w, 12.0, false).len() as f32 * 16.0 + 8.0;
                }
                ModalItem::Field(index) => {
                    let field = &modal.fields[*index];
                    // Radio/checkbox groups render one inline row per
                    // option; everything else is a single box.
                    let body_h = match field.raw_type {
                        21 | 22 if field.supported => (field.options.len() as f32 * 28.0).max(28.0),
                        23 if field.supported => 28.0,
                        _ if field.style == 2 => 76.0,
                        _ => 36.0,
                    };
                    content_h += 20.0 + if field.description.is_empty() { 0.0 } else { 16.0 } + body_h + 12.0;
                    if self.modal_select_open == Some(*index) {
                        content_h += field.options.len() as f32 * 28.0 + 12.0;
                    }
                }
            }
        }
        if content_h == 0.0 {
            content_h = 20.0;
        }
        let h = (52.0 + content_h + 44.0).min(screen.h - 32.0);
        let panel = Rect::new(
            (screen.w - w) / 2.0,
            ((screen.h - h) / 2.0).max(16.0),
            w,
            h,
        );
        paint.rounded(panel, 10.0, self.theme.background_secondary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.modal_panel = panel;
        self.hit.modal_fields.clear();
        // Option rows are filled below: inline group rows during the
        // field loop, dropdown rows afterwards.
        self.hit.modal_option_rows.clear();
        self.hit.modal_file_clears.clear();
        paint.text_top(panel.x + 16.0, panel.y + 14.0, &modal.title, 16.0, self.theme.text_bright, true);
        let old_clip = paint.clip;
        paint.clip = Some(panel.inset(4.0));
        let mut y = panel.y + 46.0;
        let mut open_rect: Option<Rect> = None;
        for item in &modal.items {
            match item {
                ModalItem::Text(text) => {
                    for line in wrap_text(text, inner_w, 12.0, false) {
                        if y + 16.0 > panel.bottom() - 44.0 { break; }
                        paint.text_top(panel.x + 16.0, y, &line, 12.0, self.theme.text_muted, false);
                        y += 16.0;
                    }
                    y += 8.0;
                }
                ModalItem::Field(index) => {
                    let field = &modal.fields[*index];
                    if y + 56.0 > panel.bottom() - 40.0 {
                        break;
                    }
                    let label_w = text_width(&field.label, 13.0, true);
                    paint.text_top(panel.x + 16.0, y, &field.label, 13.0, self.theme.text_normal, true);
                    if field.required {
                        paint.text_top(panel.x + 16.0 + label_w + 2.0, y, "*", 13.0, self.theme.accent, true);
                    }
                    y += 20.0;
                    if !field.description.is_empty() {
                        paint.text_clipped(panel.x + 16.0, y, &field.description, 11.0, self.theme.text_muted, false, inner_w);
                        y += 16.0;
                    }
                    let field_h = match field.raw_type {
                        21 | 22 if field.supported => (field.options.len() as f32 * 28.0).max(28.0),
                        23 if field.supported => 28.0,
                        _ if field.style == 2 => 76.0,
                        _ => 36.0,
                    };
                    let rect = Rect::new(panel.x + 16.0, y, inner_w, field_h);
                    if self.modal_select_open == Some(*index) {
                        open_rect = Some(rect);
                    }
                    if field.supported && matches!(field.raw_type, 21 | 22 | 23) {
                        // Radio/checkbox groups: one inline row per option
                        // with a circle/square marker instead of a dropdown.
                        let focused = modal.focus == *index;
                        if focused {
                            paint.bordered(rect, 6.0, [0.0; 4], 1.0, with_alpha(self.theme.accent, 0.9));
                        }
                        let rows: Vec<(String, String, String)> = if field.raw_type == 23 {
                            vec![(String::new(), "true".to_string(), String::new())]
                        } else {
                            field.options.clone()
                        };
                        let mut oy = rect.y;
                        for (label, value, description) in &rows {
                            let row = Rect::new(rect.x, oy, rect.w, 28.0);
                            let picked = field.selected.contains(value);
                            if picked {
                                paint.rounded(row, 4.0, with_alpha(self.theme.accent, 0.18));
                            } else if hovered(self.mouse, row) {
                                paint.rounded(row, 4.0, self.theme.background_hover);
                            }
                            let marker = Rect::new(row.x + 8.0, row.y + 6.0, 16.0, 16.0);
                            if field.raw_type == 21 {
                                paint.bordered(marker, 8.0, [0.0; 4], 1.5, if picked { self.theme.accent } else { with_alpha(self.theme.border, 0.9) });
                                if picked {
                                    paint.rounded(Rect::new(marker.x + 4.0, marker.y + 4.0, 8.0, 8.0), 4.0, self.theme.accent);
                                }
                            } else {
                                paint.rounded(marker, 4.0, if picked { self.theme.accent } else { [0.0; 4] });
                                paint.bordered(marker, 4.0, [0.0; 4], 1.5, if picked { self.theme.accent } else { with_alpha(self.theme.border, 0.9) });
                            }
                            let text = if description.is_empty() {
                                label.clone()
                            } else {
                                format!("{label} — {description}")
                            };
                            if !text.is_empty() {
                                paint.text_clipped(marker.right() + 8.0, row.y + 9.0, &text, 12.0, self.theme.text_normal, false, row.right() - marker.right() - 12.0);
                            }
                            self.hit.modal_option_rows.push((*index, value.clone(), row));
                            oy += 28.0;
                        }
                    } else if field.supported && field.raw_type == 19 {
                        // File upload: picked filenames (or a prompt);
                        // clicking the box opens the file chooser, the
                        // × at the right clears the selection.
                        let focused = modal.focus == *index;
                        paint.rounded(rect, 6.0, self.theme.background_input);
                        paint.bordered(
                            rect,
                            6.0,
                            [0.0; 4],
                            1.0,
                            if focused { self.theme.accent } else { with_alpha(self.theme.border, 0.9) },
                        );
                        if field.files.is_empty() {
                            let prompt = if field.placeholder.is_empty() { "No files selected".to_string() } else { field.placeholder.clone() };
                            paint.text_clipped(rect.x + 10.0, rect.y + 11.0, &prompt, 12.0, self.theme.text_muted, false, rect.w - 90.0);
                            paint.text_top(rect.right() - 72.0, rect.y + 11.0, "Add files", 12.0, self.theme.text_muted, false);
                        } else {
                            let names: Vec<String> = field
                                .files
                                .iter()
                                .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
                                .collect();
                            paint.text_clipped(rect.x + 10.0, rect.y + 11.0, &names.join(", "), 12.0, self.theme.text_normal, false, rect.w - 44.0);
                            let clear = Rect::new(rect.right() - 28.0, rect.y + 6.0, 24.0, 24.0);
                            paint.text_top(clear.x + 7.0, clear.y + 4.0, "×", 14.0, self.theme.text_muted, false);
                            self.hit.modal_file_clears.push((*index, clear));
                        }
                        self.hit.modal_fields.push((*index, rect));
                    } else if field.supported && field.raw_type == 28 {
                        // Color picker: a swatch of the parsed hex plus
                        // the editable hex text itself.
                        let focused = modal.focus == *index;
                        paint.rounded(rect, 6.0, self.theme.background_input);
                        paint.bordered(
                            rect,
                            6.0,
                            [0.0; 4],
                            1.0,
                            if focused { self.theme.accent } else { with_alpha(self.theme.border, 0.9) },
                        );
                        let swatch = Rect::new(rect.x + 8.0, rect.y + 7.0, 22.0, 22.0);
                        let parsed = crate::app::parse_hex_color(&field.input.text);
                        paint.rounded(swatch, 4.0, parsed.map(accent_color).unwrap_or(self.theme.background_primary));
                        paint.bordered(swatch, 4.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
                        let shown = display_text(&field.input.text);
                        let text_x = swatch.right() + 8.0;
                        if shown.is_empty() {
                            let prompt = if field.placeholder.is_empty() { "#RRGGBB" } else { &field.placeholder };
                            paint.text_top(text_x, rect.y + 11.0, prompt, 12.0, self.theme.text_muted, false);
                        } else {
                            paint.text_clipped(text_x, rect.y + 11.0, &shown, 12.0, self.theme.text_normal, false, rect.right() - text_x - 10.0);
                            if focused {
                                let before: String = shown.chars().take(field.input.cursor).collect();
                                let cx = text_x + text_width(&before, 12.0, false).min(rect.w - 14.0);
                                paint.rounded(Rect::new(cx, rect.y + 9.0, 2.0, 18.0), 1.0, self.theme.accent);
                            }
                        }
                        self.hit.modal_fields.push((*index, rect));
                    } else if field.supported {
                        let focused = modal.focus == *index;
                        paint.rounded(rect, 6.0, self.theme.background_input);
                        paint.bordered(
                            rect,
                            6.0,
                            [0.0; 4],
                            1.0,
                            if focused { self.theme.accent } else { with_alpha(self.theme.border, 0.9) },
                        );
                        let shown = display_text(&field.input.text);
                        if field.raw_type != 4 {
                            let labels: Vec<String> = field
                                .selected
                                .iter()
                                .map(|value| {
                                    field
                                        .options
                                        .iter()
                                        .find(|(_, option_value, _)| option_value == value)
                                        .map(|(label, _, _)| label.clone())
                                        .unwrap_or_else(|| value.clone())
                                })
                                .collect();
                            if labels.is_empty() {
                                paint.text_top(rect.x + 10.0, rect.y + 9.0, &field.placeholder, 12.0, self.theme.text_muted, false);
                            } else {
                                paint.text_clipped(rect.x + 10.0, rect.y + 9.0, &labels.join(", "), 12.0, self.theme.text_normal, false, rect.w - 36.0);
                            }
                            paint.text_top(rect.right() - 20.0, rect.y + 11.0, "▼", 11.0, self.theme.text_muted, false);
                        } else if shown.is_empty() {
                            paint.text_top(rect.x + 10.0, rect.y + 9.0, &field.placeholder, 12.0, self.theme.text_muted, false);
                        } else if field.style == 2 {
                            for (line_no, line) in wrap_text(&shown, rect.w - 20.0, 12.0, false).iter().take(4).enumerate() {
                                paint.text_top(rect.x + 10.0, rect.y + 8.0 + line_no as f32 * 16.0, line, 12.0, self.theme.text_normal, false);
                            }
                        } else {
                            paint.text_clipped(rect.x + 10.0, rect.y + 9.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, rect.w - 20.0);
                            if focused {
                                let before: String = shown.chars().take(field.input.cursor).collect();
                                let cx = rect.x + 10.0 + text_width(&before, 12.0, false).min(rect.w - 14.0);
                                paint.rounded(Rect::new(cx, rect.y + 9.0, 2.0, 18.0), 1.0, self.theme.accent);
                            }
                        }
                        self.hit.modal_fields.push((*index, rect));
                    } else {
                        paint.rounded(rect, 6.0, self.theme.background_input);
                        let note = if field.default_value.is_empty() {
                            "(unsupported field)".to_string()
                        } else {
                            field.default_value.clone()
                        };
                        paint.text_clipped(rect.x + 10.0, rect.y + 9.0, &note, 12.0, self.theme.text_muted, false, rect.w - 20.0);
                    }
                    y += field_h + 12.0;
                }
            }
        }
        // Open select dropdown, overlaying the fields below it. (Inline
        // group rows were already pushed during the field loop above.)
        if let (Some(open_idx), Some(frect)) = (self.modal_select_open, open_rect) {
            if let Some(field) = modal.fields.get(open_idx) {
                let drop_h = field.options.len() as f32 * 28.0 + 8.0;
                let drop_rect = Rect::new(frect.x, frect.bottom() + 4.0, frect.w, drop_h);
                paint.rounded(drop_rect, 6.0, self.theme.background_primary);
                paint.bordered(drop_rect, 6.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
                let mut oy = drop_rect.y + 4.0;
                for (label, value, description) in &field.options {
                    let row = Rect::new(drop_rect.x + 4.0, oy, drop_rect.w - 8.0, 28.0);
                    let picked = field.selected.contains(value);
                    if picked {
                        paint.rounded(row, 4.0, with_alpha(self.theme.accent, 0.30));
                    } else if hovered(self.mouse, row) {
                        paint.rounded(row, 4.0, self.theme.background_hover);
                    }
                    let text = if description.is_empty() {
                        label.clone()
                    } else {
                        format!("{label} — {description}")
                    };
                    paint.text_clipped(row.x + 10.0, row.y + 8.0, &text, 12.0, self.theme.text_normal, false, row.w - 20.0);
                    self.hit.modal_option_rows.push((open_idx, value.clone(), row));
                    oy += 28.0;
                }
            }
        }
        paint.clip = old_clip;
        let submit = Rect::new(panel.right() - 204.0, panel.bottom() - 48.0, 90.0, 32.0);
        paint.rounded(submit, 6.0, if hovered(self.mouse, submit) { lighten(self.theme.accent, 0.1) } else { self.theme.accent });
        paint.centered_text(submit.x + submit.w / 2.0, submit.y + 9.0, "Submit", 12.0, [1.0; 4], true);
        self.hit.modal_submit = submit;
        let cancel = Rect::new(submit.right() + 8.0, submit.y, 90.0, 32.0);
        paint.rounded(cancel, 6.0, if hovered(self.mouse, cancel) { self.theme.background_hover } else { self.theme.background_selected });
        paint.centered_text(cancel.x + cancel.w / 2.0, cancel.y + 9.0, "Cancel", 12.0, self.theme.text_normal, false);
        self.hit.modal_cancel = cancel;
    }

    fn draw_forward_picker(&mut self, paint: &mut Paint, screen: Rect) {
        let Some((src_channel, src_message, input)) = self.forward_picker.clone() else { return };
        paint.rect(screen, [0.0, 0.0, 0.0, 0.55]);
        let w = 420.0f32.min(screen.w - 32.0);
        let h = 380.0f32.min(screen.h - 120.0).max(220.0);
        let panel = Rect::new((screen.w - w) / 2.0, ((screen.h - h) / 2.0).max(8.0), w, h);
        paint.rounded(panel, 10.0, self.theme.background_secondary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.forward_panel = panel;
        paint.text_top(panel.x + 16.0, panel.y + 14.0, "Forward to", 16.0, self.theme.text_bright, true);
        // Source preview line.
        if let Some(src) = self.state.messages(src_channel).find(|m| m.id == src_message) {
            let preview = truncate_width(&display_text(&src.content), panel.w - 32.0, 11.0, false);
            paint.text_clipped(panel.x + 16.0, panel.y + 38.0 + 11.0 * ASCENT, &format!("{}: {}", src.author.display_name(), preview), 11.0, self.theme.text_muted, false, panel.w - 32.0);
        }
        let field = Rect::new(panel.x + 16.0, panel.y + 58.0, panel.w - 32.0, 32.0);
        paint.rounded(field, 6.0, self.theme.background_input);
        paint.bordered(field, 6.0, [0.0; 4], 1.0, self.theme.accent);
        let shown = display_text(&input.text);
        if shown.is_empty() {
            paint.text_top(field.x + 10.0, field.y + 9.0, "Search channels", 12.0, self.theme.text_muted, false);
        } else {
            paint.text_clipped(field.x + 10.0, field.y + 9.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, field.w - 20.0);
            let before: String = shown.chars().take(input.cursor).collect();
            let cx = field.x + 10.0 + text_width(&before, 12.0, false);
            paint.rounded(Rect::new(cx, field.y + 8.0, 2.0, 16.0), 1.0, self.theme.accent);
        }
        self.hit.forward_input = field;
        let list = Rect::new(panel.x + 8.0, field.bottom() + 8.0, panel.w - 16.0, panel.bottom() - field.bottom() - 16.0);
        let old_clip = paint.clip;
        paint.clip = Some(list);
        self.hit.forward_rows.clear();
        let destinations = self.forward_destinations(&input.text);
        if destinations.is_empty() {
            paint.text_top(list.x + 8.0, list.y + 10.0, "No matching channels.", 12.0, self.theme.text_muted, false);
        }
        let mut ry = list.y;
        for (index, (dest_id, label, sublabel)) in destinations.iter().enumerate() {
            if ry + 38.0 > list.bottom() {
                break;
            }
            let row = Rect::new(list.x, ry, list.w, 34.0);
            if hovered(self.mouse, row) {
                paint.rounded(row, 6.0, self.theme.background_hover);
            }
            if self.forward_nav && self.forward_selected == index {
                paint.bordered(row, 6.0, [0.0; 4], 2.0, self.theme.accent);
            }
            paint.text_clipped(row.x + 10.0, row.y + 9.0 + 13.0 * ASCENT, label, 13.0, self.theme.text_normal, false, row.w - 20.0);
            paint.text_top(row.right() - 150.0, row.y + 10.0, sublabel, 10.0, self.theme.text_muted, false);
            self.hit.forward_rows.push((*dest_id, row));
            ry += 38.0;
        }
        paint.clip = old_clip;
    }

    /// Add-people picker for a group DM: searchable friend list.
    fn draw_group_add_picker(&mut self, paint: &mut Paint, screen: Rect) {
        let Some((channel_id, input)) = self.group_add.clone() else { return };
        paint.rect(screen, [0.0, 0.0, 0.0, 0.55]);
        let w = 420.0f32.min(screen.w - 32.0);
        let h = 380.0f32.min(screen.h - 120.0).max(220.0);
        let panel = Rect::new((screen.w - w) / 2.0, ((screen.h - h) / 2.0).max(8.0), w, h);
        paint.rounded(panel, 10.0, self.theme.background_secondary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.group_add_panel = panel;
        paint.text_top(panel.x + 16.0, panel.y + 14.0, "Add people", 16.0, self.theme.text_bright, true);
        let field = Rect::new(panel.x + 16.0, panel.y + 48.0, panel.w - 32.0, 32.0);
        paint.rounded(field, 6.0, self.theme.background_input);
        paint.bordered(field, 6.0, [0.0; 4], 1.0, self.theme.accent);
        let shown = display_text(&input.text);
        if shown.is_empty() {
            paint.text_top(field.x + 10.0, field.y + 9.0, "Search friends", 12.0, self.theme.text_muted, false);
        } else {
            paint.text_clipped(field.x + 10.0, field.y + 9.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, field.w - 20.0);
            let before: String = shown.chars().take(input.cursor).collect();
            let cx = field.x + 10.0 + text_width(&before, 12.0, false);
            paint.rounded(Rect::new(cx, field.y + 8.0, 2.0, 16.0), 1.0, self.theme.accent);
        }
        self.hit.group_add_input = field;
        let list = Rect::new(panel.x + 8.0, field.bottom() + 8.0, panel.w - 16.0, panel.bottom() - field.bottom() - 16.0);
        let old_clip = paint.clip;
        paint.clip = Some(list);
        self.hit.group_add_rows.clear();
        let candidates = self.group_add_candidates(channel_id, &input.text);
        if candidates.is_empty() {
            paint.text_top(list.x + 8.0, list.y + 10.0, "No friends to add.", 12.0, self.theme.text_muted, false);
        }
        let mut ry = list.y;
        for (index, (user_id, label, sublabel)) in candidates.iter().enumerate() {
            if ry + 42.0 > list.bottom() {
                break;
            }
            let row = Rect::new(list.x, ry, list.w, 38.0);
            if hovered(self.mouse, row) {
                paint.rounded(row, 6.0, self.theme.background_hover);
            }
            if self.group_add_nav && self.group_add_selected == index {
                paint.bordered(row, 6.0, [0.0; 4], 2.0, self.theme.accent);
            }
            let avatar_rect = Rect::new(row.x + 8.0, row.y + 5.0, 28.0, 28.0);
            let avatar = self.state.users.get(user_id).and_then(|u| crate::media::avatar_url(u, crate::media::AVATAR_SIZE));
            if !self.try_draw_avatar_image(paint, avatar_rect, avatar, 14.0) {
                paint.circle(Vec2::new(avatar_rect.x + 14.0, avatar_rect.y + 14.0), 14.0, avatar_color(*user_id));
                paint.centered_text(avatar_rect.x + 14.0, avatar_rect.y + 9.0, &label.chars().next().unwrap_or('?').to_string(), 11.0, [1.0; 4], false);
            }
            paint.text_clipped(row.x + 44.0, row.y + 9.0 + 13.0 * ASCENT, label, 13.0, self.theme.text_normal, false, row.w - 120.0);
            paint.text_top(row.right() - 110.0, row.y + 10.0, sublabel, 10.0, self.theme.text_muted, false);
            self.hit.group_add_rows.push((*user_id, row));
            ry += 42.0;
        }
        paint.clip = old_clip;
    }

    /// Move-to-channel picker for a voice member.
    fn draw_move_picker(&mut self, paint: &mut Paint, screen: Rect) {
        let Some((guild_id, user_id, input)) = self.move_picker.clone() else { return };
        paint.rect(screen, [0.0, 0.0, 0.0, 0.55]);
        let w = 420.0f32.min(screen.w - 32.0);
        let h = 380.0f32.min(screen.h - 120.0).max(220.0);
        let panel = Rect::new((screen.w - w) / 2.0, ((screen.h - h) / 2.0).max(8.0), w, h);
        paint.rounded(panel, 10.0, self.theme.background_secondary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.move_panel = panel;
        let name = self.state.user_name(user_id);
        paint.text_top(panel.x + 16.0, panel.y + 14.0, &format!("Move {name} to"), 16.0, self.theme.text_bright, true);
        let field = Rect::new(panel.x + 16.0, panel.y + 48.0, panel.w - 32.0, 32.0);
        paint.rounded(field, 6.0, self.theme.background_input);
        paint.bordered(field, 6.0, [0.0; 4], 1.0, self.theme.accent);
        let shown = display_text(&input.text);
        if shown.is_empty() {
            paint.text_top(field.x + 10.0, field.y + 9.0, "Search voice channels", 12.0, self.theme.text_muted, false);
        } else {
            paint.text_clipped(field.x + 10.0, field.y + 9.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, field.w - 20.0);
            let before: String = shown.chars().take(input.cursor).collect();
            let cx = field.x + 10.0 + text_width(&before, 12.0, false);
            paint.rounded(Rect::new(cx, field.y + 8.0, 2.0, 16.0), 1.0, self.theme.accent);
        }
        self.hit.move_input = field;
        let list = Rect::new(panel.x + 8.0, field.bottom() + 8.0, panel.w - 16.0, panel.bottom() - field.bottom() - 16.0);
        let old_clip = paint.clip;
        paint.clip = Some(list);
        self.hit.move_rows.clear();
        let candidates = self.move_candidates(guild_id, &input.text);
        if candidates.is_empty() {
            paint.text_top(list.x + 8.0, list.y + 10.0, "No voice channels.", 12.0, self.theme.text_muted, false);
        }
        let mut ry = list.y;
        for (index, (channel_id, label, sublabel)) in candidates.iter().enumerate() {
            if ry + 38.0 > list.bottom() {
                break;
            }
            let row = Rect::new(list.x, ry, list.w, 34.0);
            if hovered(self.mouse, row) {
                paint.rounded(row, 6.0, self.theme.background_hover);
            }
            if self.move_nav && self.move_selected == index {
                paint.bordered(row, 6.0, [0.0; 4], 2.0, self.theme.accent);
            }
            paint.text_clipped(row.x + 10.0, row.y + 9.0 + 13.0 * ASCENT, label, 13.0, self.theme.text_normal, false, row.w - 130.0);
            paint.text_top(row.right() - 110.0, row.y + 10.0, sublabel, 10.0, self.theme.text_muted, false);
            self.hit.move_rows.push((*channel_id, row));
            ry += 38.0;
        }
        paint.clip = old_clip;
    }

    /// Start-stage topic prompt modal.
    /// Emoji-name prompt shown after picking an upload file.
    fn draw_emoji_name_prompt(&mut self, paint: &mut Paint, screen: Rect) {
        let Some((_, _, input)) = self.emoji_name_prompt.clone() else { return };
        paint.rect(screen, [0.0, 0.0, 0.0, 0.55]);
        let w = 380.0f32.min(screen.w - 32.0);
        let h = 172.0f32;
        let panel = Rect::new((screen.w - w) / 2.0, ((screen.h - h) / 2.0).max(8.0), w, h);
        paint.rounded(panel, 10.0, self.theme.background_secondary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.emoji_prompt_panel = panel;
        paint.text_top(panel.x + 16.0, panel.y + 14.0, "Name your emoji", 16.0, self.theme.text_bright, true);
        let field = Rect::new(panel.x + 16.0, panel.y + 48.0, panel.w - 32.0, 36.0);
        paint.rounded(field, 6.0, self.theme.background_input);
        paint.bordered(field, 6.0, [0.0; 4], 1.0, self.theme.accent);
        let shown = display_text(&input.text);
        if shown.is_empty() {
            paint.text_top(field.x + 10.0, field.y + 10.0, "emoji_name", 12.0, self.theme.text_muted, false);
        } else {
            paint.text_clipped(field.x + 10.0, field.y + 10.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, field.w - 20.0);
            let before: String = shown.chars().take(input.cursor).collect();
            let cx = field.x + 10.0 + text_width(&before, 12.0, false);
            paint.rounded(Rect::new(cx, field.y + 9.0, 2.0, 18.0), 1.0, self.theme.accent);
        }
        let save = Rect::new(panel.right() - 204.0, panel.bottom() - 48.0, 90.0, 32.0);
        paint.rounded(save, 6.0, if hovered(self.mouse, save) { lighten(self.theme.accent, 0.1) } else { self.theme.accent });
        paint.centered_text(save.x + save.w / 2.0, save.y + 9.0, "Upload", 12.0, [1.0; 4], true);
        self.hit.emoji_prompt_save = save;
        let cancel = Rect::new(save.right() + 8.0, save.y, 90.0, 32.0);
        paint.rounded(cancel, 6.0, if hovered(self.mouse, cancel) { self.theme.background_hover } else { self.theme.background_selected });
        paint.centered_text(cancel.x + cancel.w / 2.0, cancel.y + 9.0, "Cancel", 12.0, self.theme.text_normal, false);
        self.hit.emoji_prompt_cancel = cancel;
    }

    fn draw_stage_topic_prompt(&mut self, paint: &mut Paint, screen: Rect) {
        let Some((_, input)) = self.stage_topic_prompt.clone() else { return };
        paint.rect(screen, [0.0, 0.0, 0.0, 0.55]);
        let w = 380.0f32.min(screen.w - 32.0);
        let h = 172.0f32;
        let panel = Rect::new((screen.w - w) / 2.0, ((screen.h - h) / 2.0).max(8.0), w, h);
        paint.rounded(panel, 10.0, self.theme.background_secondary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.stage_topic_panel = panel;
        paint.text_top(panel.x + 16.0, panel.y + 14.0, "Start stage", 16.0, self.theme.text_bright, true);
        let field = Rect::new(panel.x + 16.0, panel.y + 48.0, panel.w - 32.0, 36.0);
        paint.rounded(field, 6.0, self.theme.background_input);
        paint.bordered(field, 6.0, [0.0; 4], 1.0, self.theme.accent);
        let shown = display_text(&input.text);
        if shown.is_empty() {
            paint.text_top(field.x + 10.0, field.y + 10.0, "Stage topic", 12.0, self.theme.text_muted, false);
        } else {
            paint.text_clipped(field.x + 10.0, field.y + 10.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, field.w - 20.0);
            let before: String = shown.chars().take(input.cursor).collect();
            let cx = field.x + 10.0 + text_width(&before, 12.0, false);
            paint.rounded(Rect::new(cx, field.y + 9.0, 2.0, 18.0), 1.0, self.theme.accent);
        }
        self.hit.stage_topic_input = field;
        let save = Rect::new(panel.right() - 204.0, panel.bottom() - 48.0, 90.0, 32.0);
        paint.rounded(save, 6.0, if hovered(self.mouse, save) { lighten(self.theme.accent, 0.1) } else { self.theme.accent });
        paint.centered_text(save.x + save.w / 2.0, save.y + 9.0, "Start", 12.0, [1.0; 4], true);
        self.hit.stage_topic_save = save;
        let cancel = Rect::new(save.right() + 8.0, save.y, 90.0, 32.0);
        paint.rounded(cancel, 6.0, if hovered(self.mouse, cancel) { self.theme.background_hover } else { self.theme.background_selected });
        paint.centered_text(cancel.x + cancel.w / 2.0, cancel.y + 9.0, "Cancel", 12.0, self.theme.text_normal, false);
        self.hit.stage_topic_cancel = cancel;
    }

    /// Group DM rename modal.
    fn draw_rename_dm(&mut self, paint: &mut Paint, screen: Rect) {
        let Some((_, input)) = self.rename_dm.clone() else { return };
        paint.rect(screen, [0.0, 0.0, 0.0, 0.55]);
        let w = 380.0f32.min(screen.w - 32.0);
        let h = 172.0f32;
        let panel = Rect::new(
            (screen.w - w) / 2.0,
            ((screen.h - h) / 2.0).max(8.0),
            w,
            h,
        );
        paint.rounded(panel, 10.0, self.theme.background_secondary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.rename_panel = panel;
        paint.text_top(panel.x + 16.0, panel.y + 14.0, "Rename Group", 16.0, self.theme.text_bright, true);
        let field = Rect::new(panel.x + 16.0, panel.y + 48.0, panel.w - 32.0, 36.0);
        paint.rounded(field, 6.0, self.theme.background_input);
        paint.bordered(field, 6.0, [0.0; 4], 1.0, self.theme.accent);
        let shown = display_text(&input.text);
        if shown.is_empty() {
            paint.text_top(field.x + 10.0, field.y + 10.0, "Group name", 12.0, self.theme.text_muted, false);
        } else {
            paint.text_clipped(field.x + 10.0, field.y + 10.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, field.w - 20.0);
            let before: String = shown.chars().take(input.cursor).collect();
            let cx = field.x + 10.0 + text_width(&before, 12.0, false);
            paint.rounded(Rect::new(cx, field.y + 9.0, 2.0, 18.0), 1.0, self.theme.accent);
        }
        self.hit.rename_input = field;
        let save = Rect::new(panel.right() - 204.0, panel.bottom() - 48.0, 90.0, 32.0);
        paint.rounded(save, 6.0, if hovered(self.mouse, save) { lighten(self.theme.accent, 0.1) } else { self.theme.accent });
        paint.centered_text(save.x + save.w / 2.0, save.y + 9.0, "Save", 12.0, [1.0; 4], true);
        self.hit.rename_save = save;
        let cancel = Rect::new(save.right() + 8.0, save.y, 90.0, 32.0);
        paint.rounded(cancel, 6.0, if hovered(self.mouse, cancel) { self.theme.background_hover } else { self.theme.background_selected });
        paint.centered_text(cancel.x + cancel.w / 2.0, cancel.y + 9.0, "Cancel", 12.0, self.theme.text_normal, false);
        self.hit.rename_cancel = cancel;
    }

    /// Server-folder rename modal (mirrors the group DM rename modal).
    fn draw_folder_rename(&mut self, paint: &mut Paint, screen: Rect) {
        let Some((_, input)) = self.folder_rename.clone() else { return };
        paint.rect(screen, [0.0, 0.0, 0.0, 0.55]);
        let w = 380.0f32.min(screen.w - 32.0);
        let h = 172.0f32;
        let panel = Rect::new((screen.w - w) / 2.0, ((screen.h - h) / 2.0).max(8.0), w, h);
        paint.rounded(panel, 10.0, self.theme.background_secondary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.rename_panel = panel;
        paint.text_top(panel.x + 16.0, panel.y + 14.0, "Rename Folder", 16.0, self.theme.text_bright, true);
        let field = Rect::new(panel.x + 16.0, panel.y + 48.0, panel.w - 32.0, 36.0);
        paint.rounded(field, 6.0, self.theme.background_input);
        paint.bordered(field, 6.0, [0.0; 4], 1.0, self.theme.accent);
        let shown = display_text(&input.text);
        if shown.is_empty() {
            paint.text_top(field.x + 10.0, field.y + 10.0, "Leave empty for auto-name", 12.0, self.theme.text_muted, false);
        } else {
            paint.text_clipped(field.x + 10.0, field.y + 10.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, field.w - 20.0);
            let before: String = shown.chars().take(input.cursor).collect();
            let cx = field.x + 10.0 + text_width(&before, 12.0, false);
            paint.rounded(Rect::new(cx, field.y + 9.0, 2.0, 18.0), 1.0, self.theme.accent);
        }
        self.hit.rename_input = field;
        let save = Rect::new(panel.right() - 204.0, panel.bottom() - 48.0, 90.0, 32.0);
        paint.rounded(save, 6.0, if hovered(self.mouse, save) { lighten(self.theme.accent, 0.1) } else { self.theme.accent });
        paint.centered_text(save.x + save.w / 2.0, save.y + 9.0, "Save", 12.0, [1.0; 4], true);
        self.hit.rename_save = save;
        let cancel = Rect::new(save.right() + 8.0, save.y, 90.0, 32.0);
        paint.rounded(cancel, 6.0, if hovered(self.mouse, cancel) { self.theme.background_hover } else { self.theme.background_selected });
        paint.centered_text(cancel.x + cancel.w / 2.0, cancel.y + 9.0, "Cancel", 12.0, self.theme.text_normal, false);
        self.hit.rename_cancel = cancel;
    }

    fn draw_soundboard_picker(&mut self, paint: &mut Paint, screen: Rect) {
        let Some(picker) = self.soundboard_picker.clone() else { return };
        let sounds = self.available_sounds();
        let row_h = 38.0;
        let content_h = (sounds.len() as f32 * row_h).max(30.0);
        let w = 300.0f32;
        let h = (content_h + 44.0).clamp(90.0, (screen.h - 120.0).max(180.0).min(360.0));
        let x = picker.anchor.x.clamp(8.0, (screen.right() - w - 8.0).max(8.0));
        let mut y = picker.anchor.y - h - 8.0;
        if y < 8.0 {
            y = (picker.anchor.bottom() + 8.0).min(screen.bottom() - h - 8.0);
        }
        let panel = Rect::new(x, y, w, h);
        paint.rounded(panel, 8.0, self.theme.background_tertiary);
        paint.bordered(panel, 8.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.soundboard_panel = panel;
        paint.text_top(panel.x + 12.0, panel.y + 10.0, "Soundboard", 13.0, self.theme.text_bright, true);
        let list = Rect::new(panel.x + 8.0, panel.y + 36.0, panel.w - 16.0, panel.h - 44.0);
        let max_scroll = (content_h - list.h).max(0.0);
        let scroll = picker.scroll.clamp(0.0, max_scroll);
        if let Some(p) = &mut self.soundboard_picker {
            p.scroll = scroll;
        }
        let old_clip = paint.clip;
        paint.clip = Some(list);
        self.hit.soundboard_rows.clear();
        if sounds.is_empty() {
            paint.text_top(list.x + 4.0, list.y + 8.0, "No sounds in this server yet.", 12.0, self.theme.text_muted, false);
        }
        let mut ry = list.y - scroll;
        for (index, sound) in sounds.iter().enumerate() {
            let row = Rect::new(list.x, ry, list.w, 34.0);
            if hovered(self.mouse, row) {
                paint.rounded(row, 6.0, self.theme.background_hover);
            }
            if picker.nav_active && picker.selected == index {
                paint.bordered(row, 6.0, [0.0; 4], 2.0, self.theme.accent);
            }
            let mut lx = row.x + 8.0;
            let emoji_url = sound.emoji_id.map(|id| crate::media::custom_emoji_url(id, false));
            if let Some(url) = emoji_url {
                let id = crate::media::url_id(&url);
                self.media.request(id, url, 48);
                if let Some(image) = self.media.get(id) {
                    paint.image(id, Rect::new(lx, row.y + 5.0, 24.0, 24.0), image.width, image.height, image.rgba.clone(), [1.0; 4], 0.0);
                    lx += 30.0;
                }
            }
            if lx == row.x + 8.0 {
                if let Some(name) = &sound.emoji_name {
                    paint.text_top(lx, row.y + 10.0, name, 12.0, self.theme.text_normal, false);
                    lx += text_width(name, 12.0, false) + 8.0;
                }
            }
            paint.text_clipped(lx, row.y + 10.0 + 13.0 * ASCENT, &sound.name, 13.0, self.theme.text_normal, false, row.right() - lx - 8.0);
            self.hit.soundboard_rows.push((sound.id, row));
            ry += row_h;
        }
        paint.clip = old_clip;
    }

    fn draw_emoji_picker(&mut self, paint: &mut Paint, screen: Rect) {
        let Some(picker) = self.emoji_picker.clone() else { return };
        let cols = 8usize;
        let cell = 34.0;
        let pad = 10.0;
        let w = cols as f32 * cell + pad * 2.0;
        let query = picker.query.text.to_lowercase();
        let customs: Vec<wcord_core::discord::model::GuildEmoji> = self
            .available_emojis()
            .into_iter()
            .filter(|e| query.is_empty() || e.name.to_lowercase().contains(&query))
            .collect();
        let show_quick = query.is_empty();
        let custom_rows = customs.len().div_ceil(cols) as f32;
        let quick_rows = if show_quick {
            crate::app::QUICK_EMOJI.len().div_ceil(cols) as f32
        } else {
            0.0
        };
        // Search row + section headers + grids.
        let content_h = 18.0 * (if customs.is_empty() { 0.0 } else { 1.0 } + if show_quick { 1.0 } else { 0.0 })
            + (custom_rows + quick_rows) * cell
            + pad * 2.0;
        let h = (44.0 + content_h).clamp(120.0, (screen.h - 140.0).max(160.0).min(380.0));
        let x = picker.anchor.x.clamp(8.0, (screen.right() - w - 8.0).max(8.0));
        let mut y = picker.anchor.y - h - 6.0;
        if y < 8.0 {
            y = (picker.anchor.bottom() + 6.0).min(screen.bottom() - h - 8.0);
        }
        let panel = Rect::new(x, y, w, h);
        paint.rounded(panel, 8.0, self.theme.background_tertiary);
        paint.bordered(panel, 8.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.emoji_panel = panel;

        // Search field (always focused while the picker is open).
        let search = Rect::new(panel.x + pad, panel.y + pad, panel.w - pad * 2.0, 28.0);
        paint.rounded(search, 6.0, self.theme.background_input);
        paint.bordered(search, 6.0, [0.0; 4], 1.0, self.theme.accent);
        let shown = display_text(&picker.query.text);
        if shown.is_empty() {
            paint.text_top(search.x + 10.0, search.y + 8.0, "Search emoji", 12.0, self.theme.text_muted, false);
        } else {
            paint.text_clipped(search.x + 10.0, search.y + 8.0, &shown, 12.0, self.theme.text_normal, false, search.w - 20.0);
        }
        self.hit.emoji_search = search;

        let grid_area = Rect::new(panel.x + pad, search.bottom() + 6.0, panel.w - pad * 2.0, panel.bottom() - search.bottom() - 6.0 - pad);
        let max_scroll = (content_h - grid_area.h).max(0.0);
        let scroll = picker.scroll.clamp(0.0, max_scroll);
        if let Some(picker_mut) = &mut self.emoji_picker {
            picker_mut.scroll = scroll;
        }
        let old_clip = paint.clip;
        paint.clip = Some(grid_area);
        let mut cy = grid_area.y - scroll;
        let mut draw_cell = |paint: &mut Paint, cx: f32, cyv: f32, insert: String, url: Option<String>, flat_index: usize| {
            let rect = Rect::new(cx, cyv, cell, cell);
            if hovered(self.mouse, rect) {
                paint.rounded(rect, 5.0, self.theme.background_hover);
            }
            if picker.nav_active && picker.selected == flat_index {
                paint.bordered(rect, 5.0, [0.0; 4], 2.0, self.theme.accent);
            }
            let mut drawn = false;
            if let Some(url) = &url {
                let id = crate::media::url_id(url);
                self.media.request(id, url.clone(), 48);
                if let Some(image) = self.media.get(id) {
                    let (iw, ih, rgba) = (image.width, image.height, image.rgba.clone());
                    paint.image(id, Rect::new(rect.x + 5.0, rect.y + 5.0, 24.0, 24.0), iw, ih, rgba, [1.0; 4], 0.0);
                    drawn = true;
                }
            }
            if !drawn {
                paint.centered_text(rect.x + cell / 2.0, rect.y + 8.0, &insert, 14.0, self.theme.text_normal, false);
            }
            self.hit.emoji_cells.push((insert, rect));
        };
        if !customs.is_empty() {
            paint.text_top(grid_area.x, cy + 2.0, "Custom emoji", 11.0, self.theme.text_muted, true);
            cy += 18.0;
            for (index, emoji) in customs.iter().enumerate() {
                if index > 0 && index % cols == 0 {
                    cy += cell;
                }
                let cx = grid_area.x + (index % cols) as f32 * cell;
                let insert = if emoji.animated {
                    format!("<a:{}:{}>", emoji.name, emoji.id)
                } else {
                    format!("<:{}:{}>", emoji.name, emoji.id)
                };
                draw_cell(paint, cx, cy, insert, Some(crate::media::custom_emoji_url(emoji.id, emoji.animated)), index);
            }
            cy += cell;
        }
        if show_quick {
            paint.text_top(grid_area.x, cy + 2.0, "Smileys", 11.0, self.theme.text_muted, true);
            cy += 18.0;
            for (index, emoji) in crate::app::QUICK_EMOJI.iter().enumerate() {
                if index > 0 && index % cols == 0 {
                    cy += cell;
                }
                let cx = grid_area.x + (index % cols) as f32 * cell;
                draw_cell(paint, cx, cy, (*emoji).to_string(), crate::media::twemoji_url(emoji), customs.len() + index);
            }
        }
        paint.clip = old_clip;
    }

    /// GIF search popover above the composer.
    fn draw_gif_picker(&mut self, paint: &mut Paint, screen: Rect) {
        let Some(picker) = self.gif_picker.clone() else { return };
        let width = 420.0f32.min(screen.w - 24.0);
        let height = 340.0f32.min(screen.h - 160.0);
        let anchor = self.hit.composer;
        let x = (anchor.x + 8.0).clamp(8.0, (screen.right() - width - 8.0).max(8.0));
        let mut y = anchor.y - height - 8.0;
        if y < 8.0 {
            y = 8.0;
        }
        let panel = Rect::new(x, y, width, height);
        // Distinct from the window behind it (previously the panel bg matched
        // the window, so its close button looked like it floated on the frame).
        paint.rounded(panel, 10.0, self.theme.background_secondary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.text_muted, 0.45));
        self.hit.gif_panel = panel;

        let search = Rect::new(panel.x + 10.0, panel.y + 10.0, panel.w - 52.0, 30.0);
        paint.rounded(search, 6.0, self.theme.background_input);
        if picker.query.text.is_empty() {
            paint.text_in(search, "search GIFs, Enter to search", 12.0, with_alpha(self.theme.text_muted, 0.8), false, search.w - 16.0);
        } else {
            paint.text_in(search, &picker.query.text, 13.0, self.theme.text_normal, false, search.w - 16.0);
        }
        self.hit.gif_search = search;

        let close = Rect::new(panel.right() - 34.0, panel.y + 12.0, 24.0, 24.0);
        if hovered(self.mouse, close) {
            paint.rounded(close, 5.0, self.theme.background_hover);
        }
        icon(paint, close, ICON_CLOSE, 13.0, self.theme.text_normal);
        self.hit.gif_close = close;

        // Trending / Saved tabs.
        let mut tab_x = panel.x + 10.0;
        for (saved, label) in [(false, "Trending"), (true, "Saved")] {
            let width = text_width(label, 11.0, false) + 18.0;
            let tab = Rect::new(tab_x, search.bottom() + 5.0, width, 20.0);
            tab_x += width + 4.0;
            let active = picker.saved == saved;
            paint.rounded(
                tab,
                5.0,
                if active { with_alpha(self.theme.accent, 0.35) } else if hovered(self.mouse, tab) { self.theme.background_hover } else { [0.0; 4] },
            );
            paint.text_in(tab, label, 11.0, if active { self.theme.text_bright } else { self.theme.text_muted }, false, width);
            self.hit.gif_tabs.push((saved, tab));
        }

        let grid = Rect::new(panel.x + 10.0, search.bottom() + 30.0, panel.w - 20.0, panel.bottom() - search.bottom() - 40.0);
        let cols = 3usize;
        let gap = 6.0;
        let cell_w = (grid.w - gap * (cols as f32 - 1.0)) / cols as f32;
        let cell_h = 78.0;
        let shown: Vec<GifResult> = if picker.saved { self.config.saved_gifs.clone() } else { picker.results.clone() };
        let rows = shown.len().div_ceil(cols) as f32;
        let max_scroll = (rows * (cell_h + gap) - grid.h).max(0.0);
        if let Some(current) = &mut self.gif_picker {
            current.scroll = current.scroll.clamp(0.0, max_scroll);
        }
        let scroll = self.gif_picker.as_ref().map(|p| p.scroll).unwrap_or(0.0);

        let old_clip = paint.clip;
        paint.clip = Some(grid);
        if !picker.saved && picker.loading {
            paint.text_in(Rect::new(grid.x, grid.y, grid.w, 28.0), "loading GIFs...", 12.0, self.theme.text_muted, false, grid.w);
        } else if shown.is_empty() {
            let text = if picker.saved {
                "no saved GIFs - hover a GIF and click the star"
            } else if picker.results.is_empty() && picker.query.text.is_empty() {
                "no GIFs loaded - click Trending to retry"
            } else {
                "no GIFs found"
            };
            paint.text_in(Rect::new(grid.x, grid.y, grid.w, 28.0), text, 12.0, self.theme.text_muted, false, grid.w);
        }
        for (index, gif) in shown.iter().enumerate() {
            let col = index % cols;
            let row = index / cols;
            let rect = Rect::new(
                grid.x + col as f32 * (cell_w + gap),
                grid.y + row as f32 * (cell_h + gap) - scroll,
                cell_w,
                cell_h,
            );
            if rect.bottom() < grid.y || rect.y > grid.bottom() {
                continue;
            }
            if hovered(self.mouse, rect) {
                paint.rounded(rect, 6.0, self.theme.background_hover);
            }
            if picker.nav_active && picker.selected == index {
                paint.bordered(rect, 6.0, [0.0; 4], 2.0, self.theme.accent);
            }
            let id = crate::media::url_id(gif.media_url());
            self.media.request(id, gif.media_url().to_string(), 200);
            if let Some(image) = self.media.get(id) {
                let (w, h, rgba) = (image.width, image.height, image.rgba.clone());
                let scale = (rect.w / w as f32).min(rect.h / h as f32);
                let draw = Rect::new(
                    rect.x + (rect.w - w as f32 * scale) / 2.0,
                    rect.y + (rect.h - h as f32 * scale) / 2.0,
                    w as f32 * scale,
                    h as f32 * scale,
                );
                paint.image(id, draw, w, h, rgba, [1.0; 4], 4.0);
            } else {
                paint.centered_text(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0 - 6.0, "loading", 10.0, self.theme.text_muted, false);
            }
            // Star toggles the local saved list.
            let star = Rect::new(rect.right() - 22.0, rect.y + 4.0, 18.0, 18.0);
            let is_saved = self.config.saved_gifs.iter().any(|saved| saved.media_url() == gif.media_url());
            paint.rounded(star, 9.0, with_alpha(self.theme.background_primary, 0.75));
            if is_saved {
                icon(paint, star, ICON_STAR, 12.0, self.theme.warning);
            } else {
                icon(paint, star, ICON_STAR, 12.0, self.theme.text_muted);
            }
            self.hit.gif_stars.push((gif.clone(), star));
            self.hit.gif_cells.push((gif.media_url().to_string(), rect));
        }
        paint.clip = old_clip;
    }

    /// Add-server dialog: join by invite or browse the public directory.
    fn draw_add_server(&mut self, paint: &mut Paint, screen: Rect) {
        let Some(panel_state) = self.add_server.clone() else { return };
        paint.rect(screen, [0.0, 0.0, 0.0, 0.45]);
        let width = 520.0f32.min(screen.w - 32.0);
        let height = 540.0f32.min(screen.h - 64.0);
        let panel = Rect::new(
            screen.x + (screen.w - width) / 2.0,
            screen.y + (screen.h - height) / 2.0,
            width,
            height,
        );
        self.hit.add_server_panel = panel;
        paint.rounded(panel, 10.0, self.theme.background_tertiary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        paint.text_top(panel.x + 18.0, panel.y + 14.0, "Add a server", 17.0, self.theme.text_bright, false);

        let close = Rect::new(panel.right() - 38.0, panel.y + 12.0, 26.0, 26.0);
        if hovered(self.mouse, close) {
            paint.rounded(close, 5.0, self.theme.background_hover);
        }
        icon(paint, close, ICON_CLOSE, 14.0, self.theme.text_normal);
        self.hit.add_server_close = close;

        // Invite / Discover tabs.
        let mut tab_x = panel.x + 16.0;
        for (tab, label) in [(AddServerTab::Invite, "Join with invite"), (AddServerTab::Discover, "Discover servers")] {
            let tab_width = text_width(label, 12.0, false) + 20.0;
            let rect = Rect::new(tab_x, panel.y + 44.0, tab_width, 26.0);
            tab_x += tab_width + 6.0;
            let active = panel_state.tab == tab;
            paint.rounded(
                rect,
                6.0,
                if active {
                    with_alpha(self.theme.accent, 0.32)
                } else if hovered(self.mouse, rect) {
                    self.theme.background_hover
                } else {
                    [0.0; 4]
                },
            );
            paint.text_in(rect, label, 12.0, if active { self.theme.text_bright } else { self.theme.text_muted }, false, tab_width);
            self.hit.add_server_tabs.push((tab, rect));
        }
        paint.rect(
            Rect::new(panel.x + 16.0, panel.y + 76.0, panel.w - 32.0, 1.0),
            with_alpha(self.theme.border, 0.6),
        );

        match panel_state.tab {
            AddServerTab::Invite => {
                let input = Rect::new(panel.x + 16.0, panel.y + 92.0, panel.w - 32.0 - 92.0, 34.0);
                paint.rounded(input, 6.0, self.theme.background_input);
                paint.bordered(input, 6.0, [0.0; 4], 1.0, with_alpha(self.theme.accent, 0.6));
                if panel_state.invite.text.is_empty() {
                    paint.text_in(input, "Paste an invite link, e.g. discord.gg/abc", 12.0, with_alpha(self.theme.text_muted, 0.8), false, input.w - 20.0);
                } else {
                    paint.text_in(input, &panel_state.invite.text, 13.0, self.theme.text_normal, false, input.w - 20.0);
                }
                self.hit.add_server_input = input;
                let resolve = Rect::new(input.right() + 8.0, input.y, 84.0, 34.0);
                paint.rounded(resolve, 6.0, if hovered(self.mouse, resolve) { lighten(self.theme.accent, 0.1) } else { self.theme.accent });
                paint.centered_text(resolve.x + resolve.w / 2.0, resolve.y + 9.0, "Look up", 12.0, [1.0; 4], false);
                self.hit.add_server_resolve = resolve;

                let mut y = input.bottom() + 12.0;
                if let Some(error) = &panel_state.error {
                    paint.text_top(panel.x + 18.0, y, error, 12.0, self.theme.danger, false);
                    y += 22.0;
                }
                if panel_state.loading {
                    paint.text_top(panel.x + 18.0, y, "looking up invite...", 12.0, self.theme.text_muted, false);
                } else if let Some(preview) = &panel_state.preview {
                    let card_h = (panel.bottom() - y - 16.0).clamp(120.0, 190.0);
                    let card = Rect::new(panel.x + 16.0, y, panel.w - 32.0, card_h);
                    paint.rounded(card, 8.0, self.theme.background_secondary);
                    if let Some(guild) = &preview.guild {
                        let mut text_y = card.y + 14.0;
                        let icon_rect = Rect::new(card.x + 14.0, card.y + 14.0, 56.0, 56.0);
                        let mut drew_icon = false;
                        if let Some(hash) = &guild.icon {
                            let url = format!("https://cdn.discordapp.com/icons/{}/{}.png?size=64", guild.id, hash);
                            let id = crate::media::url_id(&url);
                            self.media.request(id, url, 64);
                            if let Some(image) = self.media.get(id) {
                                let (w, h, rgba) = (image.width, image.height, image.rgba.clone());
                                paint.image(id, icon_rect, w, h, rgba, [1.0; 4], 12.0);
                                drew_icon = true;
                            }
                        }
                        if !drew_icon {
                            paint.rounded(icon_rect, 12.0, with_alpha(self.theme.accent, 0.4));
                            paint.centered_text(icon_rect.x + 28.0, icon_rect.y + 18.0, &guild.name.chars().take(2).collect::<String>().to_uppercase(), 16.0, [1.0; 4], false);
                        }
                        let text_x = icon_rect.right() + 14.0;
                        let text_w = card.right() - text_x - 14.0;
                        paint.text_in(Rect::new(text_x, text_y, text_w, 22.0), &guild.name, 16.0, self.theme.text_bright, false, text_w);
                        text_y += 24.0;
                        let members = preview.approximate_member_count.unwrap_or(0);
                        let online = preview.approximate_presence_count.unwrap_or(0);
                        paint.text_in(Rect::new(text_x, text_y, text_w, 18.0), &format!("{members} members - {online} online"), 11.0, self.theme.success, false, text_w);
                        text_y += 20.0;
                        if let Some(description) = &guild.description {
                            for line in wrap_text(&display_text(description), text_w, 11.0, false).into_iter().take(3) {
                                paint.text_top(text_x, text_y, &line, 11.0, self.theme.text_muted, false);
                                text_y += 15.0;
                            }
                        }
                        let join = Rect::new(card.right() - 126.0, card.bottom() - 42.0, 112.0, 30.0);
                        paint.rounded(join, 6.0, if hovered(self.mouse, join) { lighten(self.theme.success, 0.1) } else { self.theme.success });
                        paint.centered_text(join.x + join.w / 2.0, join.y + 8.0, "Join server", 12.0, [1.0; 4], false);
                        self.hit.add_server_join = join;
                    } else {
                        paint.text_in(card, "This invite is not for a server.", 12.0, self.theme.text_muted, false, card.w - 20.0);
                    }
                } else {
                    paint.text_top(panel.x + 18.0, y, "Paste an invite from Discord to preview and join a server.", 12.0, self.theme.text_muted, false);
                }
            }
            AddServerTab::Discover => {
                let list = Rect::new(panel.x + 12.0, panel.y + 86.0, panel.w - 24.0, panel.h - 98.0);
                paint.text_top(list.x + 6.0, list.y, &format!("{} public servers", panel_state.discover_total), 11.0, self.theme.text_muted, false);
                if panel_state.discover_loading {
                    paint.text_top(list.x + 6.0, list.y + 22.0, "loading servers...", 12.0, self.theme.text_muted, false);
                    return;
                }
                let row_h = 50.0;
                let mut y = list.y + 20.0;
                let old_clip = paint.clip;
                paint.clip = Some(list);
                for guild in panel_state.guilds.iter() {
                    if y + row_h > list.bottom() {
                        break;
                    }
                    let row = Rect::new(list.x, y, list.w, row_h - 4.0);
                    if hovered(self.mouse, row) {
                        paint.rounded(row, 6.0, self.theme.background_hover);
                    }
                    let icon_rect = Rect::new(row.x + 8.0, row.y + 6.0, 32.0, 32.0);
                    let mut drew_icon = false;
                    if let Some(hash) = &guild.icon {
                        let url = format!("https://cdn.discordapp.com/icons/{}/{}.png?size=32", guild.id, hash);
                        let id = crate::media::url_id(&url);
                        self.media.request(id, url, 32);
                        if let Some(image) = self.media.get(id) {
                            let (w, h, rgba) = (image.width, image.height, image.rgba.clone());
                            paint.image(id, icon_rect, w, h, rgba, [1.0; 4], 8.0);
                            drew_icon = true;
                        }
                    }
                    if !drew_icon {
                        paint.rounded(icon_rect, 8.0, with_alpha(self.theme.accent, 0.4));
                        paint.centered_text(icon_rect.x + 16.0, icon_rect.y + 9.0, &guild.name.chars().take(1).collect::<String>().to_uppercase(), 13.0, [1.0; 4], false);
                    }
                    let text_w = row.w - 120.0 - 80.0;
                    paint.text_in(Rect::new(row.x + 48.0, row.y + 5.0, text_w, 20.0), &guild.name, 13.0, self.theme.text_bright, false, text_w);
                    let members = guild.approximate_member_count.unwrap_or(0);
                    let online = guild.approximate_presence_count.unwrap_or(0);
                    paint.text_in(Rect::new(row.x + 48.0, row.y + 23.0, text_w, 16.0), &format!("{members} members - {online} online"), 10.0, self.theme.text_muted, false, text_w);
                    let join = Rect::new(row.right() - 70.0, row.y + 8.0, 62.0, 26.0);
                    paint.rounded(join, 6.0, if hovered(self.mouse, join) { lighten(self.theme.success, 0.1) } else { self.theme.success });
                    paint.centered_text(join.x + join.w / 2.0, join.y + 6.0, "Join", 11.0, [1.0; 4], false);
                    self.hit.add_server_rows.push((guild.id, join));
                    y += row_h;
                }
                paint.clip = old_clip;
            }
        }
    }

    /// Full-window image viewer (click an image attachment to open it).
    fn draw_viewer(&mut self, paint: &mut Paint, screen: Rect) {
        let Some(viewer) = self.viewer.clone() else { return };
        paint.rect(screen, [0.0, 0.0, 0.0, 0.82]);
        // The inline attachment is cached at thumbnail size; the viewer needs
        // its own full-quality copy under a separate id.
        let view_id = crate::media::url_id(&format!("{}#viewer", viewer.url));
        let loaded = self.media.get(view_id).map(|img| (img.width, img.height, img.rgba.clone()));
        match loaded {
            Some((w, h, rgba)) => {
                if let Some(current) = &mut self.viewer {
                    current.view_w = w as f32;
                    current.view_h = h as f32;
                }
                let area = screen.inset(48.0);
                let fit = (area.w / w as f32).min(area.h / h as f32).max(0.05);
                let scale = viewer.zoom.unwrap_or(fit);
                let draw = Rect::new(
                    area.x + (area.w - w as f32 * scale) / 2.0 + viewer.pan.0,
                    area.y + (area.h - h as f32 * scale) / 2.0 + viewer.pan.1,
                    w as f32 * scale,
                    h as f32 * scale,
                );
                paint.image(view_id, draw, w, h, rgba, [1.0; 4], 4.0);
            }
            None => {
                // Must fit the GPU image atlas or the backend drops it.
                let max = yhandi_engine::backend::IMAGE_ATLAS_SIZE.saturating_sub(36);
                self.media.request(view_id, viewer.url.clone(), max);
                paint.centered_text(
                    screen.x + screen.w / 2.0,
                    screen.y + screen.h / 2.0,
                    "loading image...",
                    14.0,
                    [1.0; 4],
                    false,
                );
            }
        }
        let zoom_hint = match viewer.zoom {
            Some(z) => format!(" ({}% - scroll or drag to pan, 0 resets)", (z * 100.0).round() as u32),
            None => " (scroll to zoom)".to_string(),
        };
        let footer = if viewer.siblings.len() > 1 {
            format!(
                "{} ({}/{}) - click or Esc to close, arrows to browse{zoom_hint}",
                viewer.filename,
                viewer.index + 1,
                viewer.siblings.len()
            )
        } else {
            format!("{} - click or Esc to close{zoom_hint}", viewer.filename)
        };
        paint.centered_text(
            screen.x + screen.w / 2.0,
            screen.y + screen.h - 32.0,
            &footer,
            12.0,
            [0.85, 0.85, 0.9, 1.0],
            false,
        );
    }

    /// Video playback overlay: the newest decoded frame, drawn as a texture
    /// that is re-uploaded whenever the decoder publishes a new generation.
    fn draw_video(&mut self, paint: &mut Paint, screen: Rect) {
        let Some(video) = &self.video else { return };
        let (texture_id, name, paused) = (video.texture_id, video.name.clone(), video.paused);
        let (frame, position_sec, duration_sec, finished) = match video.slot.lock() {
            Ok(shared) => (
                shared.frame.clone(),
                shared.position_sec,
                shared.duration_sec,
                shared.finished,
            ),
            Err(_) => (None, 0.0, 0.0, false),
        };
        paint.rect(screen, [0.0, 0.0, 0.0, 0.92]);
        let mut bar_area: Option<Rect> = None;
        if let Some(frame) = &frame {
            let area = screen.inset(56.0);
            let scale = (area.w / frame.width as f32).min(area.h / frame.height as f32);
            let draw = Rect::new(
                area.x + (area.w - frame.width as f32 * scale) / 2.0,
                area.y + (area.h - frame.height as f32 * scale) / 2.0,
                frame.width as f32 * scale,
                frame.height as f32 * scale,
            );
            // The generation lets the backend re-upload only when the
            // decoder actually produced a new frame.
            paint.image_frame(
                texture_id,
                draw,
                frame.width,
                frame.height,
                frame.rgba.clone(),
                [1.0; 4],
                4.0,
                frame.generation,
            );
            bar_area = Some(draw);
            if let Some(video) = &mut self.video {
                video.generation = frame.generation;
            }
        } else {
            paint.centered_text(screen.x + screen.w / 2.0, screen.y + screen.h / 2.0, "loading video...", 14.0, [1.0; 4], false);
        }
        paint.text_top(16.0, 14.0, &name, 13.0, [1.0; 4], false);
        if duration_sec > 0.0 {
            let time = format!("{} / {}", fmt_elapsed(position_sec), fmt_elapsed(duration_sec));
            paint.text_top(16.0, 36.0, &time, 11.0, self.theme.text_muted, false);
        }
        let stop = Rect::new(screen.right() - 96.0, 14.0, 82.0, 26.0);
        paint.rounded(stop, 5.0, with_alpha(self.theme.danger, 0.85));
        paint.text_in(stop, "stop", 11.0, [1.0; 4], false, stop.w);
        self.hit.video_stop = stop;
        let pause = Rect::new(screen.right() - 96.0 - 90.0, 14.0, 82.0, 26.0);
        paint.rounded(pause, 5.0, self.theme.background_tertiary);
        let pause_label = if finished {
            "replay"
        } else if paused {
            "play"
        } else {
            "pause"
        };
        paint.text_in(pause, pause_label, 11.0, [1.0; 4], false, pause.w);
        self.hit.video_pause = pause;
        // Volume slider for media playback (shared with voice messages).
        let vol_bar = Rect::new(screen.right() - 276.0, 24.0, 90.0, 6.0);
        paint.text_top(vol_bar.x - 30.0, 20.0, "vol", 11.0, self.theme.text_muted, false);
        paint.rounded(vol_bar, 3.0, self.theme.background_tertiary);
        let vol_frac = self.config.media_volume.clamp(0.0, 1.0);
        if vol_frac > 0.0 {
            paint.rounded(
                Rect::new(vol_bar.x, vol_bar.y, vol_bar.w * vol_frac, vol_bar.h),
                3.0,
                self.theme.accent,
            );
        }
        paint.circle(
            Vec2::new(vol_bar.x + vol_bar.w * vol_frac, vol_bar.y + 3.0),
            5.0,
            [1.0, 1.0, 1.0, 1.0],
        );
        self.hit.video_volume = Rect::new(vol_bar.x, vol_bar.y - 6.0, vol_bar.w, 18.0);
        self.hit.video_seek = Rect::default();
        if let Some(area) = bar_area {
            if duration_sec > 0.0 {
                let bar = Rect::new(area.x, area.bottom() + 12.0, area.w, 6.0);
                paint.rounded(bar, 3.0, self.theme.background_tertiary);
                let frac = (position_sec / duration_sec).clamp(0.0, 1.0) as f32;
                if frac > 0.0 {
                    paint.rounded(
                        Rect::new(bar.x, bar.y, bar.w * frac, bar.h),
                        3.0,
                        self.theme.accent,
                    );
                }
                paint.circle(
                    Vec2::new(bar.x + bar.w * frac, bar.y + 3.0),
                    5.0,
                    [1.0, 1.0, 1.0, 1.0],
                );
                self.hit.video_seek = Rect::new(bar.x, bar.y - 6.0, bar.w, 18.0);
            }
        }
    }

    /// Highlight the whole window while files are dragged over it.
    fn draw_drop_overlay(&mut self, paint: &mut Paint, screen: Rect) {
        if !self.drag_hover {
            return;
        }
        paint.rect(screen, with_alpha(self.theme.accent, 0.18));
        paint.bordered(screen.inset(8.0), 10.0, [0.0; 4], 2.0, self.theme.accent);
        paint.centered_text(
            screen.x + screen.w / 2.0,
            screen.y + screen.h / 2.0 - 12.0,
            "Drop files to attach",
            22.0,
            self.theme.text_bright,
            false,
        );
        paint.centered_text(
            screen.x + screen.w / 2.0,
            screen.y + screen.h / 2.0 + 18.0,
            "images and files, up to 5 per message",
            13.0,
            self.theme.text_muted,
            false,
        );
    }

    // ---------------------------------------------------------------- login

    fn draw_login(&mut self, paint: &mut Paint, screen: Rect) {
        paint.rect(screen, self.theme.background_rail);
        paint.rect(Rect::new(screen.x, screen.y, screen.w, 3.0), self.theme.accent);

        let account_count = self.config.accounts.len().min(4);
        let accounts_h = if account_count > 0 { 30.0 + account_count as f32 * 42.0 } else { 0.0 };
        let card_w = 480.0f32.min(screen.w - 40.0);
        let card_h = (660.0 + accounts_h).min(screen.h - 40.0);
        let card = Rect::new(
            screen.x + (screen.w - card_w) / 2.0,
            screen.y + (screen.h - card_h) / 2.0,
            card_w,
            card_h,
        );
        paint.rounded(card, 14.0, self.theme.background_primary);
        paint.bordered(card, 14.0, [0.0; 4], 1.0, with_alpha(self.theme.text_muted, 0.25));
        // Compact spacing on short windows so the whole form stays inside
        // the card instead of overflowing its bottom edge.
        let compact = screen.h < 700.0;
        let old_clip = paint.clip;
        paint.clip = Some(card);

        paint.text_top(card.x + 28.0, card.y + if compact { 14.0 } else { 22.0 }, "wcord", if compact { 24.0 } else { 30.0 }, self.theme.text_bright, false);
        paint.text_top(card.x + 28.0, card.y + if compact { 46.0 } else { 60.0 }, "Sign in to Discord", 13.0, self.theme.text_muted, false);

        // Login method tabs.
        let mut tab_x = card.x + 28.0;
        for (mode, label) in [(LoginMode::Password, "Log in"), (LoginMode::Qr, "QR code")] {
            let tab = Rect::new(tab_x, card.y + if compact { 70.0 } else { 86.0 }, 96.0, 30.0);
            let selected = self.login_mode == mode;
            let color = if selected {
                self.theme.accent
            } else if hovered(self.mouse, tab) {
                self.theme.background_hover
            } else {
                self.theme.background_input
            };
            paint.rounded(tab, 6.0, color);
            paint.centered_text(
                tab.x + tab.w / 2.0,
                tab.y + 8.0,
                label,
                12.0,
                if selected { [1.0; 4] } else { self.theme.text_normal },
                false,
            );
            self.hit.login_mode_tabs.push((mode, tab));
            tab_x += 104.0;
        }

        let content_y = card.y + if compact { 112.0 } else { 132.0 };
        let panel_y = match self.login_mode {
            LoginMode::Password => self.draw_password_form(paint, card, content_y, compact),
            LoginMode::Qr => self.draw_qr_panel(paint, card, content_y, compact),
        };

        if account_count > 0 {
            let mut y = panel_y + 8.0;
            paint.text_top(card.x + 28.0, y, "Saved sessions", 11.0, self.theme.text_muted, false);
            y += 20.0;
            let accounts: Vec<(usize, String, Option<u64>)> = self
                .config
                .accounts
                .iter()
                .enumerate()
                .take(4)
                .map(|(index, account)| (index, account.label(), account.id))
                .collect();
            for (index, label, id) in accounts {
                let row = Rect::new(card.x + 20.0, y, card.w - 40.0, 38.0);
                if hovered(self.mouse, row) {
                    paint.rounded(row, 6.0, self.theme.background_hover);
                }
                let active = self.config.active_account == Some(index);
                paint.circle(Vec2::new(row.x + 19.0, row.y + 19.0), 13.0, avatar_color(id.unwrap_or(index as u64 + 1)));
                let initials: String = label.chars().take(2).collect::<String>().to_uppercase();
                paint.centered_text(row.x + 19.0, row.y + 16.0, &initials, 10.0, [1.0; 4], false);
                paint.text_in(Rect::new(row.x + 40.0, row.y, row.w - 90.0, row.h), &label, 13.0, self.theme.text_normal, false, row.w - 90.0);
                if active {
                    paint.text_top(row.right() - 50.0, row.y + 11.0, "active", 10.0, self.theme.accent, false);
                }
                self.hit.login_accounts.push((index, row));
                y += 42.0;
            }
        }
        paint.clip = old_clip;
    }

    /// Email/password (and optional MFA) form. Returns the y after the form.
    fn draw_password_form(&mut self, paint: &mut Paint, card: Rect, y: f32, compact: bool) -> f32 {
        let field_w = card.w - 56.0;
        let mut y = y;
        let (label_gap, field_h, step) = if compact { (12.0, 34.0, 62.0) } else { (16.0, 38.0, 76.0) };

        self.draw_login_field(
            paint,
            Rect::new(card.x + 28.0, y + label_gap, field_w, field_h),
            LoginField::Email,
            "Email or phone",
            false,
            "you@example.com",
        );
        y += step;
        self.draw_login_field(
            paint,
            Rect::new(card.x + 28.0, y + label_gap, field_w, field_h),
            LoginField::Password,
            "Password",
            true,
            "your password",
        );
        y += step;
        if self.login_mfa_ticket.is_some() {
            let label = if self.login_mfa_methods.iter().any(|m| m == "totp") {
                "Authenticator code"
            } else {
                "Two-factor code"
            };
            self.draw_login_field(
                paint,
                Rect::new(card.x + 28.0, y + label_gap, field_w, field_h),
                LoginField::Mfa,
                label,
                false,
                "6-digit code",
            );
            y += step;
        }

        let submit = Rect::new(card.x + 28.0, y + 8.0, field_w, 38.0);
        let label = if self.login_busy {
            "Signing in..."
        } else if self.login_mfa_ticket.is_some() {
            "Verify"
        } else {
            "Log in"
        };
        let color = if hovered(self.mouse, submit) {
            lighten(self.theme.accent, 0.1)
        } else {
            self.theme.accent
        };
        paint.rounded(submit, 6.0, color);
        paint.centered_text(submit.x + submit.w / 2.0, submit.y + 11.0, label, 13.0, [1.0; 4], false);
        self.hit.login_submit = submit;
        y += 54.0;

        if let Some(error) = self.login_error.clone() {
            for line in wrap_text(&error, field_w, 11.0, false).into_iter().take(3) {
                paint.text_top(card.x + 28.0, y, &line, 11.0, self.theme.danger, false);
                y += 15.0;
            }
        }
        y
    }

    /// QR code panel. Returns the y after the panel.
    fn draw_qr_panel(&mut self, paint: &mut Paint, card: Rect, y: f32, compact: bool) -> f32 {
        let qr_cap: f32 = if compact { 170.0 } else { 240.0 };
        let qr_size = qr_cap.min(card.w - 80.0).min((card.h - 190.0).max(110.0));
        let qr_area = Rect::new(card.x + (card.w - qr_size) / 2.0, y, qr_size, qr_size);
        paint.rounded(qr_area.inset(-8.0), 10.0, [1.0, 1.0, 1.0, 1.0]);
        let qr_url = self.qr_url.clone();
        match &qr_url {
            Some(url) => self.draw_qr(paint, url, qr_area),
            None => {
                let dots = ".".repeat(((now_millis() / 400) % 4) as usize);
                paint.centered_text(
                    qr_area.x + qr_area.w / 2.0,
                    qr_area.y + qr_area.h / 2.0,
                    &format!("waiting for Discord{dots}"),
                    13.0,
                    [0.35, 0.35, 0.4, 1.0],
                    false,
                );
            }
        }

        let mut text_y = qr_area.bottom() + 18.0;
        if let Some(user) = &self.qr_user {
            paint.text_top(card.x + 28.0, text_y, &format!("Approving as {user}"), 13.0, self.theme.accent, false);
        } else {
            paint.text_top(card.x + 28.0, text_y, "Scan with the Discord mobile app", 13.0, self.theme.text_normal, false);
        }
        text_y += 20.0;
        paint.text_top(card.x + 28.0, text_y, &self.qr_status, 11.0, self.theme.text_muted, false);
        text_y += 18.0;
        if let Some(url) = &self.qr_url {
            paint.text_top(card.x + 28.0, text_y, &url.replace("https://", ""), 10.0, with_alpha(self.theme.text_muted, 0.8), true);
            text_y += 15.0;
        }
        if let Some(error) = self.login_error.clone() {
            for line in wrap_text(&error, card.w - 56.0, 11.0, false).into_iter().take(3) {
                paint.text_top(card.x + 28.0, text_y, &line, 11.0, self.theme.danger, false);
                text_y += 15.0;
            }
        }

        let retry = Rect::new(card.x + 28.0, text_y + 8.0, 130.0, 30.0);
        let retry_color = if hovered(self.mouse, retry) { lighten(self.theme.accent, 0.1) } else { self.theme.accent };
        paint.rounded(retry, 6.0, retry_color);
        paint.centered_text(retry.x + retry.w / 2.0, retry.y + 8.0, "New QR code", 12.0, [1.0; 4], false);
        self.hit.login_retry = retry;

        let cancel = Rect::new(retry.right() + 10.0, retry.y, 90.0, 30.0);
        if hovered(self.mouse, cancel) {
            paint.rounded(cancel, 6.0, self.theme.background_hover);
        }
        paint.centered_text(cancel.x + cancel.w / 2.0, cancel.y + 8.0, "Cancel", 12.0, self.theme.text_muted, false);
        self.hit.login_cancel = cancel;
        retry.bottom()
    }

    /// One labeled input box on the login card.
    fn draw_login_field(
        &mut self,
        paint: &mut Paint,
        rect: Rect,
        field: LoginField,
        label: &str,
        masked: bool,
        placeholder: &str,
    ) {
        paint.text_top(rect.x, rect.y - 16.0, label, 11.0, self.theme.text_muted, false);
        let focused = self.login_focus == field;
        paint.rounded(rect, 6.0, self.theme.background_input);
        if focused {
            paint.bordered(rect, 6.0, [0.0; 4], 1.0, self.theme.accent);
        }
        let input = match field {
            LoginField::Email => &self.login_email,
            LoginField::Password => &self.login_password,
            LoginField::Mfa => &self.login_mfa,
        };
        let shown = if masked {
            "•".repeat(input.text.chars().count())
        } else {
            input.text.clone()
        };
        if shown.is_empty() {
            paint.text_top(rect.x + 10.0, rect.y + 10.0, placeholder, 14.0, with_alpha(self.theme.text_muted, 0.7), false);
        } else {
            paint.text_in(Rect::new(rect.x + 10.0, rect.y, rect.w - 20.0, rect.h), &shown, 14.0, self.theme.text_normal, false, rect.w - 20.0);
        }
        if focused {
            let prefix: String = if masked {
                "•".repeat(input.cursor.min(input.text.chars().count()))
            } else {
                input.text.chars().take(input.cursor).collect()
            };
            let col = text_width(&prefix, 14.0, false);
            paint.rect(Rect::new(rect.x + 10.0 + col + 1.0, rect.y + 10.0, 1.5, 18.0), self.theme.accent);
        }
        self.hit.login_fields.push((field, rect));
    }

    fn draw_qr(&mut self, paint: &mut Paint, url: &str, area: Rect) {
        use qrcode::types::Color as QrColor;
        let Ok(code) = qrcode::QrCode::new(url.as_bytes()) else { return };
        let width = code.width();
        let colors = code.to_colors();
        let layout = qr_layout(width, area.x, area.y, area.w, area.h);
        // White quiet zone behind the modules.
        let left = layout.origin_x - layout.module * 4.0;
        let top = layout.origin_y - layout.module * 4.0;
        paint.rounded(Rect::new(left, top, layout.total, layout.total), 4.0, [1.0, 1.0, 1.0, 1.0]);
        for row in 0..width {
            for col in 0..width {
                if colors[row * width + col] == QrColor::Dark {
                    paint.rect(
                        Rect::new(
                            layout.origin_x + col as f32 * layout.module,
                            layout.origin_y + row as f32 * layout.module,
                            layout.module,
                            layout.module,
                        ),
                        [0.03, 0.03, 0.04, 1.0],
                    );
                }
            }
        }
    }

    // ----------------------------------------------------------------- main

    fn draw_main(&mut self, paint: &mut Paint, screen: Rect) {
        // Panels float on the frame surface with gaps between them, like
        // real Discord: rail, sidebar, chat and members are separate
        // rounded panels inset FRAME_GAP from the window edges.
        let content_h = screen.h - FRAME_GAP * 2.0;
        let rail = Rect::new(FRAME_GAP, FRAME_GAP, RAIL_W, content_h);
        // Keep the chat usable on narrow windows by shrinking the panels.
        let sidebar_w = (screen.w * SIDEBAR_FRACTION)
            .clamp(180.0, 340.0)
            .min((screen.w - RAIL_W - 160.0).max(180.0));
        let sidebar = Rect::new(rail.right() + FRAME_GAP, FRAME_GAP, sidebar_w, content_h);
        let members_visible = self.config.show_member_list
            && self.active_guild.is_some()
            && screen.w > 860.0;
        let member_w = (screen.w * MEMBER_FRACTION)
            .clamp(170.0, 310.0)
            .min((screen.w - RAIL_W - sidebar_w - 240.0).max(0.0));
        let members = if members_visible && member_w >= 180.0 {
            Some(Rect::new(screen.w - FRAME_GAP - member_w, FRAME_GAP, member_w, content_h))
        } else {
            None
        };
        let right = members.map(|m| m.x - FRAME_GAP).unwrap_or(screen.w - FRAME_GAP);
        let chat = Rect::new(sidebar.right() + FRAME_GAP, FRAME_GAP, right - sidebar.right() - FRAME_GAP, content_h);

        paint.rect(screen, self.theme.background_tertiary);
        paint.rounded(rail, PANEL_RADIUS, self.theme.background_rail);
        paint.rounded(sidebar, PANEL_RADIUS, self.theme.background_secondary);
        if let Some(members) = members {
            paint.rounded(members, PANEL_RADIUS, self.theme.background_secondary);
        }
        // The chat column paints its own header/messages panels in
        // draw_chat so the gap between them shows the frame colour.

        self.hit.rail_area = rail;
        self.hit.sidebar_area = sidebar;
        self.draw_guild_rail(paint, rail);
        self.draw_sidebar(paint, sidebar);
        self.draw_chat(paint, chat);

        if let Some(members) = members {
            self.hit.members_area = members;
            self.draw_members(paint, members);
        }
    }

    /// One guild icon in the rail (normal or expanded-folder member size).
    fn draw_rail_guild(&mut self, paint: &mut Paint, rail: Rect, rect: Rect, guild_id: Snowflake) {
        let mouse = self.mouse;
        let Some((initials, icon_url)) = self
            .state
            .guilds
            .get(&guild_id)
            .map(|guild| (guild.initials(), crate::media::guild_icon_url(guild, crate::media::AVATAR_SIZE)))
        else {
            return;
        };
        let (unread, mentions) = self.guild_unread(guild_id);
        let selected = self.active_guild == Some(guild_id);
        let hover = hovered(mouse, rect);
        let size = rect.w;
        let bg = if selected {
            self.theme.accent
        } else if hover {
            mix(self.theme.background_secondary, self.theme.accent, 0.35)
        } else {
            self.theme.background_secondary
        };
        paint.circle(Vec2::new(rect.x + size / 2.0, rect.y + size / 2.0), size / 2.0, bg);
        let inner = Rect::new(rect.x + 2.0, rect.y + 2.0, size - 4.0, size - 4.0);
        if !self.try_draw_avatar_image(paint, inner, icon_url, inner.w / 2.0) {
            paint.centered_text(rect.x + size / 2.0, rect.y + size * 0.35, &initials, (size * 0.32).min(16.0), [1.0; 4], false);
        }
        if self.is_guild_muted(guild_id) {
            paint.circle(Vec2::new(rect.x + size / 2.0, rect.y + size / 2.0), size / 2.0, [0.0, 0.0, 0.0, 0.35]);
        }
        if selected {
            paint.rounded(Rect::new(rail.x, rect.y + 12.0, 4.0, 24.0), 2.0, self.theme.text_bright);
        } else if unread > 0 {
            paint.rounded(Rect::new(rail.x + 1.0, rect.y + 18.0, 3.0, 12.0), 1.5, self.theme.text_bright);
        }
        if mentions > 0 {
            let badge = Rect::new(rect.right() - 14.0, rect.y - 2.0, 18.0, 16.0);
            paint.rounded(badge, 8.0, self.theme.danger);
            paint.centered_text(badge.x + badge.w / 2.0, badge.y + 3.0, &mentions.min(99).to_string(), 10.0, [1.0; 4], false);
        }
        if self.dragging_guild && hovered(mouse, rect) {
            paint.bordered(rect, size / 2.0, [0.0; 4], 2.0, self.theme.accent);
        }
        self.hit.guild_buttons.push((Some(guild_id), rect));
    }

    fn draw_guild_rail(&mut self, paint: &mut Paint, rail: Rect) {
        let old_clip = paint.clip;
        paint.clip = Some(rail);
        let mouse = self.mouse;
        let size = 48.0;
        let step = size + 8.0;
        let x = rail.x + (rail.w - size) / 2.0;
        self.hit.rail_rect = rail;
        // Scroll height counts rendered entries: an ungrouped guild is one
        // slot; a folder is one slot, plus one per member when expanded.
        let entry_count = {
            let mut count = 0.0f32;
            let mut seen_folders = std::collections::HashSet::new();
            for guild_id in &self.state.guild_order {
                match self.folder_index_of(*guild_id) {
                    Some(fidx) => {
                        if seen_folders.insert(fidx) {
                            count += step;
                            if self.folder_is_open(fidx) {
                                count += self.config.server_folders[fidx].guild_ids.len() as f32 * (40.0 + 8.0);
                                if !self.config.server_folders[fidx].name.is_empty() {
                                    count += 16.0;
                                }
                            }
                        }
                    }
                    None => count += step,
                }
            }
            count
        };
        let total = 12.0 + step + entry_count + step + 12.0;
        self.max_guild_scroll = (total - rail.h).max(0.0);
        self.guild_scroll = self.guild_scroll.clamp(0.0, self.max_guild_scroll);
        let mut y = 12.0 - self.guild_scroll;

        // Direct messages button.
        let dm_rect = Rect::new(x, y, size, size);
        if dm_rect.y >= rail.y && dm_rect.bottom() <= rail.bottom() {
            let selected = self.active_guild.is_none();
            let hover = hovered(mouse, dm_rect);
            let bg = if selected || hover {
                self.theme.accent
            } else {
                self.theme.background_secondary
            };
            paint.circle(Vec2::new(dm_rect.x + size / 2.0, dm_rect.y + size / 2.0), size / 2.0, bg);
            icon(paint, dm_rect, ICON_CHAT, 24.0, [1.0; 4]);
            if selected {
                paint.rounded(Rect::new(rail.x, dm_rect.y + 12.0, 4.0, 24.0), 2.0, self.theme.text_bright);
            }
            // Total mention badge across all DMs/GCs, like Discord's rail.
            let dm_mentions: u32 = self
                .state
                .dm_channels()
                .iter()
                .filter(|id| !self.is_channel_muted(**id))
                .map(|id| self.state.mentions(*id))
                .sum();
            if dm_mentions > 0 {
                let badge = Rect::new(dm_rect.right() - 14.0, dm_rect.y - 2.0, 18.0, 16.0);
                paint.rounded(badge, 8.0, self.theme.danger);
                paint.centered_text(badge.x + badge.w / 2.0, badge.y + 3.0, &dm_mentions.min(99).to_string(), 10.0, [1.0; 4], false);
            }
            self.hit.guild_buttons.push((None, dm_rect));
        }
        y += step;

        let guild_ids = self.state.guild_order.clone();
        let mut rendered_folders = std::collections::HashSet::new();
        for guild_id in guild_ids {
            // Folder members render once, as a stacked folder icon at the
            // slot of their first member (plus member rows when expanded).
            if let Some(fidx) = self.folder_index_of(guild_id) {
                if !rendered_folders.insert(fidx) {
                    continue;
                }
                let folder = self.config.server_folders[fidx].clone();
                let rect = Rect::new(x, y, size, size);
                y += step;
                if rect.y >= rail.y && rect.bottom() <= rail.bottom() {
                    let contains_active = folder.guild_ids.iter().any(|id| Some(*id) == self.active_guild);
                    let mentions: u32 = folder.guild_ids.iter().map(|id| self.guild_unread(*id).1).sum();
                    let bg = if contains_active {
                        self.theme.accent
                    } else if hovered(mouse, rect) {
                        mix(self.theme.background_secondary, self.theme.accent, 0.35)
                    } else {
                        self.theme.background_secondary
                    };
                    paint.rounded(rect, 14.0, bg);
                    // 2x2 stack of the first four members' icons.
                    let pad = 7.0;
                    let cell = (size - pad * 2.0) / 2.0;
                    for (i, member) in folder.guild_ids.iter().take(4).enumerate() {
                        let mini = Rect::new(
                            rect.x + pad + (i % 2) as f32 * cell,
                            rect.y + pad + (i / 2) as f32 * cell,
                            cell - 2.0,
                            cell - 2.0,
                        );
                        let (initials, icon_url) = self
                            .state
                            .guilds
                            .get(member)
                            .map(|g| (g.initials(), crate::media::guild_icon_url(g, crate::media::AVATAR_SIZE)))
                            .unwrap_or_default();
                        if !self.try_draw_avatar_image(paint, mini, icon_url, mini.w / 2.0) {
                            paint.circle(Vec2::new(mini.x + mini.w / 2.0, mini.y + mini.h / 2.0), mini.w / 2.0, avatar_color(*member));
                            paint.centered_text(mini.x + mini.w / 2.0, mini.y + mini.h * 0.35, &initials, 8.0, [1.0; 4], false);
                        }
                    }
                    if mentions > 0 {
                        let badge = Rect::new(rect.right() - 14.0, rect.y - 2.0, 18.0, 16.0);
                        paint.rounded(badge, 8.0, self.theme.danger);
                        paint.centered_text(badge.x + badge.w / 2.0, badge.y + 3.0, &mentions.min(99).to_string(), 10.0, [1.0; 4], false);
                    }
                    if (self.dragging_guild || self.dragging_folder) && hovered(mouse, rect) {
                        paint.bordered(rect, 14.0, [0.0; 4], 2.0, self.theme.accent);
                    }
                    self.hit.folder_buttons.push((fidx, rect));
                }
                if self.folder_is_open(fidx) {
                    if !folder.name.is_empty() {
                        let name_w = text_width(&folder.name, 9.0, true).min(rail.w - 8.0);
                        paint.text_clipped(
                            rect.x + rect.w / 2.0 - name_w / 2.0,
                            y + 11.0 * ASCENT,
                            &folder.name,
                            9.0,
                            self.theme.text_muted,
                            true,
                            rail.w - 8.0,
                        );
                        y += 16.0;
                    }
                    for member in &folder.guild_ids {
                        let mrect = Rect::new(x + 6.0, y, 40.0, 40.0);
                        y += 48.0;
                        if mrect.y < rail.y || mrect.bottom() > rail.bottom() {
                            continue;
                        }
                        self.draw_rail_guild(paint, rail, mrect, *member);
                    }
                }
                continue;
            }
            let rect = Rect::new(x, y, size, size);
            y += step;
            if rect.y < rail.y || rect.bottom() > rail.bottom() {
                continue;
            }
            self.draw_rail_guild(paint, rail, rect, guild_id);
        }

        // Ghost of the server being dragged.
        if self.dragging_guild {
            if let (Some((guild_id, _)), Some(mouse)) = (self.drag_guild, self.mouse) {
                let ghost = self.state.guilds.get(&guild_id).map(|guild| {
                    (guild.initials(), crate::media::guild_icon_url(guild, crate::media::AVATAR_SIZE))
                });
                if let Some((initials, icon_url)) = ghost {
                    let rect = Rect::new(mouse.x - size / 2.0, mouse.y - size / 2.0, size, size);
                    paint.circle(Vec2::new(mouse.x, mouse.y), size / 2.0, self.theme.background_selected);
                    let inner = rect.inset(2.0);
                    if !self.try_draw_avatar_image(paint, inner, icon_url, inner.w / 2.0) {
                        paint.centered_text(mouse.x, mouse.y - 7.0, &initials, 15.0, [1.0; 4], false);
                    }
                }
            }
        }

        // Add-server button, like Discord's green plus.
        let add = Rect::new(x, y, size, size);
        if add.y >= rail.y && add.bottom() <= rail.bottom() {
            let hover = hovered(mouse, add);
            let bg = if hover { lighten(self.theme.success, 0.1) } else { self.theme.success };
            paint.circle(Vec2::new(add.x + size / 2.0, add.y + size / 2.0), size / 2.0, bg);
            icon(paint, add, ICON_ADD, 24.0, [1.0; 4]);
            self.hit.add_server_button = add;
        }
        paint.clip = old_clip;
    }

    pub(crate) fn guild_unread(&self, guild_id: Snowflake) -> (u32, u32) {
        if self.is_guild_muted(guild_id) {
            return (0, 0);
        }
        let Some(guild) = self.state.guilds.get(&guild_id) else { return (0, 0) };
        let mut unread = 0;
        let mut mentions = 0;
        for channel in &guild.channels {
            if self.config.muted_channels.contains(&channel.id) {
                continue;
            }
            unread += self.state.unread(channel.id);
            mentions += self.state.mentions(channel.id);
        }
        (unread, mentions)
    }

    fn draw_sidebar(&mut self, paint: &mut Paint, sidebar: Rect) {
        let old_clip = paint.clip;
        paint.clip = Some(sidebar);
        let mouse = self.mouse;
        let title = match self.active_guild {
            Some(guild_id) => self
                .state
                .guilds
                .get(&guild_id)
                .map(|g| g.name.clone())
                .unwrap_or_else(|| "Server".into()),
            None => "Direct Messages".into(),
        };
        // The sidebar panel itself is painted by draw_main (rounded, on
        // the frame colour); only its contents are drawn here.
        //
        // A guild with a banner gets the tall banner header (name over
        // the image, channel list below it) like real Discord; the DM
        // sidebar gets the "Find or start a conversation" pill.
        let banner_hash = match self.active_guild {
            Some(guild_id) => self
                .state
                .guilds
                .get(&guild_id)
                .and_then(|g| g.banner.clone())
                .map(|hash| (guild_id, hash)),
            None => None,
        };
        let header_h = if let Some((guild_id, hash)) = &banner_hash {
            let banner_h = (sidebar.w * 0.44).clamp(84.0, 156.0);
            let banner_rect = Rect::new(sidebar.x, sidebar.y, sidebar.w, banner_h);
            paint.rounded(banner_rect, PANEL_RADIUS, self.theme.background_tertiary);
            let url = crate::media::guild_banner_url(*guild_id, hash, 600);
            let id = crate::media::url_id(&url);
            if let Some(image) = self.media.get(id) {
                let (w, h, rgba) = (image.width, image.height, image.rgba.clone());
                paint.image(id, banner_rect, w, h, rgba, [1.0; 4], PANEL_RADIUS);
            } else {
                self.media.request(id, url, 600);
            }
            banner_h
        } else if self.active_guild.is_none() {
            let pill = Rect::new(sidebar.x + 10.0, sidebar.y + 8.0, sidebar.w - 20.0, 32.0);
            paint.rounded(pill, 6.0, self.theme.background_input);
            paint.centered_text(
                pill.x + pill.w / 2.0,
                pill.y + 10.0,
                "Find or start a conversation",
                12.0,
                self.theme.text_muted,
                false,
            );
            self.hit.dm_search = pill;
            HEADER_H
        } else {
            HEADER_H
        };
        if self.active_guild.is_some() {
            paint.text_top(sidebar.x + 16.0, sidebar.y + 15.0, &title, 15.0, self.theme.text_bright, false);
        }

        // Bottom user panel (avatar, name, status, settings), separated
        // from the channel list by a frame-colour gap like real Discord.
        let panel_h = 54.0;
        let in_call = self.voice_channel.is_some();
        // While in a call, a "Voice Connected" panel (status, channel,
        // leave + device buttons) sits above the user panel, like
        // real Discord; the channel list ends above it.
        let voice_h = if in_call { 92.0 } else { 0.0 };
        let user_y = sidebar.bottom() - FRAME_GAP - panel_h;
        let strip_top = if in_call { user_y - FRAME_GAP - voice_h } else { user_y };
        let content_bottom = strip_top - FRAME_GAP;
        let mut y = header_h + 8.0 - self.channel_scroll;
        let row_width = sidebar.w - 16.0;
        let mut max_y = header_h;
        match self.active_guild {
            Some(guild_id) => {
                let rows = self.ordered_sidebar_rows(guild_id);
                if rows.is_empty() {
                    paint.text_top(sidebar.x + 16.0, y + 4.0, "No text channels", SMALL_FONT, self.theme.text_muted, false);
                }
                let mut collapsed = false;
                for row in rows {
                    match row {
                        wcord_core::SidebarRow::Category { id, name } => {
                            collapsed = self.collapsed_categories.contains(&id);
                            let header = Rect::new(sidebar.x + 8.0, y, row_width, 24.0);
                            if y < header_h || y + 24.0 > content_bottom {
                                y += 24.0;
                                max_y = max_y.max(y);
                                continue;
                            }
                            if hovered(mouse, header) {
                                paint.rounded(header, 4.0, self.theme.background_hover);
                            }
                            if self.dragging_category && hovered(mouse, header) {
                                paint.bordered(header, 4.0, [0.0; 4], 2.0, self.theme.accent);
                            }
                            paint.text_top(
                                sidebar.x + 12.0,
                                y + 8.0,
                                if collapsed { ">" } else { "v" },
                                10.0,
                                self.theme.text_muted,
                                false,
                            );
                            paint.text_top(
                                sidebar.x + 24.0,
                                y + 8.0,
                                &name.to_uppercase(),
                                11.0,
                                self.theme.text_muted,
                                false,
                            );
                            self.hit.category_rows.push((id, header));
                            y += 24.0;
                        }
                        wcord_core::SidebarRow::Channel { id } => {
                            // A collapsed category hides its channels entirely.
                            if collapsed {
                                continue;
                            }
                            let is_thread = self
                                .state
                                .channel(id)
                                .map(|c| c.is_thread())
                                .unwrap_or(false);
                            let indent = if is_thread { 14.0 } else { 0.0 };
                            let rect = Rect::new(sidebar.x + 8.0, y, row_width, ROW_H);
                            if rect.y < header_h || rect.bottom() > content_bottom {
                                y += ROW_H;
                                max_y = max_y.max(rect.bottom());
                                continue;
                            }
                            let selected = self.active_channel == Some(id);
                            let hover = hovered(mouse, rect);
                            if selected {
                                paint.rounded(rect, 5.0, self.theme.background_selected);
                            } else if hover {
                                paint.rounded(rect, 5.0, self.theme.background_hover);
                            }
                            let unread = self.state.unread(id);
                            let mentions = self.state.mentions(id);
                            let name = self.state.channel_name(id);
                            let is_dm = self.state.channel(id).map(|c| c.is_dm()).unwrap_or(false);
                            let is_voice = self.state.channel(id).map(|c| c.is_voice_like()).unwrap_or(false);
                            let is_forum = self
                                .state
                                .channel(id)
                                .map(|c| c.kind == wcord_core::discord::model::CHANNEL_FORUM)
                                .unwrap_or(false);
                            let in_voice = is_voice && self.voice_channel == Some(id);
                            let muted = self.is_channel_muted(id);
                            let color = if muted {
                                self.theme.text_muted
                            } else if unread > 0 || selected {
                                self.theme.text_bright
                            } else {
                                self.theme.text_muted
                            };
                            if is_thread {
                                // Chat-bubble mark so nested threads are
                                // distinguishable from real channels.
                                icon(paint, Rect::new(sidebar.x + 9.0, y + 8.0, 14.0, 14.0), ICON_CHAT, 13.0, with_alpha(color, 0.8));
                            }
                            if is_voice {
                                let mark = Rect::new(sidebar.x + 14.0 + indent, y + 7.0, 16.0, 16.0);
                                // Green once connected, amber while joining.
                                let voice_color = if in_voice {
                                    if self.voice_connected { self.theme.success } else { self.theme.warning }
                                } else {
                                    color
                                };
                                icon(paint, mark, ICON_VOLUME, 15.0, voice_color);
                            } else if is_forum {
                                let mark = Rect::new(sidebar.x + 14.0 + indent, y + 7.0, 16.0, 16.0);
                                icon(paint, mark, ICON_FORUM, 15.0, color);
                            } else {
                                let marker = if is_dm { "@" } else { "#" };
                                paint.text_top(sidebar.x + 18.0 + indent, y + 8.0, marker, 14.0, color, false);
                            }
                            paint.text_in(
                                Rect::new(sidebar.x + 32.0 + indent, y, row_width - 60.0 - indent, ROW_H),
                                &name,
                                14.0,
                                color,
                                unread > 0 && !muted,
                                row_width - 60.0 - indent,
                            );
                            if mentions > 0 && !muted {
                                let badge_w = ((mentions.min(99).to_string().len() as f32) * 7.0 + 12.0).max(20.0);
                                let badge = Rect::new(rect.right() - badge_w - 8.0, y + 7.0, badge_w, 16.0);
                                paint.rounded(badge, 8.0, self.theme.danger);
                                paint.centered_text(badge.x + badge.w / 2.0, badge.y + 2.0, &mentions.min(99).to_string(), 10.0, [1.0; 4], false);
                            } else if unread > 0 && !muted {
                                paint.circle(Vec2::new(rect.right() - 16.0, y + ROW_H / 2.0), 4.0, self.theme.text_bright);
                            }
                            if self.dragging_channel && hovered(mouse, rect) {
                                paint.bordered(rect, 5.0, [0.0; 4], 2.0, self.theme.accent);
                            }
                            self.hit.channel_rows.push((id, rect));
                            max_y = max_y.max(rect.bottom());
                            y += ROW_H;
                            if is_voice {
                                // Who is in the channel, like Discord's nested
                                // member rows under a voice channel.
                                for (user_id, name, initials, mute, deaf) in self.voice_participants(id) {
                                    if y + VOICE_MEMBER_H > content_bottom {
                                        break;
                                    }
                                    let dot = Vec2::new(sidebar.x + 50.0, y + VOICE_MEMBER_H / 2.0);
                                    if self.is_speaking(user_id) {
                                        paint.circle(dot, 10.0, self.theme.success);
                                    }
                                    let avatar_rect = Rect::new(dot.x - 8.0, dot.y - 8.0, 16.0, 16.0);
                                    let avatar = self
                                        .state
                                        .user(user_id)
                                        .and_then(|user| crate::media::avatar_url(user, crate::media::AVATAR_SIZE));
                                    if !self.try_draw_avatar_image(paint, avatar_rect, avatar, 8.0) {
                                        paint.circle(dot, 8.0, avatar_color(user_id));
                                        paint.centered_text(dot.x, dot.y - 4.5, &initials, 9.0, [1.0; 4], false);
                                    }
                                    paint.text_in(
                                        Rect::new(sidebar.x + 64.0, y, row_width - 112.0, VOICE_MEMBER_H),
                                        &name,
                                        12.0,
                                        self.theme.text_normal,
                                        false,
                                        row_width - 112.0,
                                    );
                                    if mute || deaf {
                                        let mark = Rect::new(sidebar.x + row_width - 24.0, y + 4.0, 14.0, 14.0);
                                        icon(
                                            paint,
                                            mark,
                                            if deaf { ICON_HEADPHONES } else { ICON_MIC_OFF },
                                            11.0,
                                            self.theme.danger,
                                        );
                                    }
                                    y += VOICE_MEMBER_H;
                                    max_y = max_y.max(y);
                                }
                                // Live streams running in this channel.
                                let me = self.state.me.as_ref().map(|user| user.id);
                                let mut live: Vec<(String, String)> = self
                                    .streams
                                    .values()
                                    .filter(|stream| {
                                        stream.channel_id() == Some(id) && stream.owner_id() != me
                                    })
                                    .map(|stream| {
                                        let name = stream
                                            .owner_id()
                                            .and_then(|owner| self.state.user(owner))
                                            .map(|user| user.display_name().to_string())
                                            .unwrap_or_else(|| "someone".into());
                                        (stream.stream_key.clone(), name)
                                    })
                                    .collect();
                                live.sort();
                                for (key, name) in live {
                                    if y + VOICE_MEMBER_H > content_bottom {
                                        break;
                                    }
                                    let chip = Rect::new(sidebar.x + 44.0, y + 2.0, row_width - 60.0, 18.0);
                                    paint.rounded(chip, 4.0, with_alpha(self.theme.danger, 0.22));
                                    paint.text_in(
                                        chip,
                                        &format!("LIVE - {name}"),
                                        10.0,
                                        self.theme.danger,
                                        false,
                                        chip.w - 54.0,
                                    );
                                    let watch = Rect::new(chip.right() - 50.0, chip.y + 2.0, 46.0, 14.0);
                                    paint.rounded(watch, 3.0, self.theme.danger);
                                    paint.centered_text(
                                        watch.x + watch.w / 2.0,
                                        watch.y + 1.0,
                                        "watch",
                                        9.0,
                                        [1.0; 4],
                                        false,
                                    );
                                    self.hit.stream_watch.push((key, watch));
                                    y += VOICE_MEMBER_H;
                                    max_y = max_y.max(y);
                                }
                            }
                        }
                    }
                }
            }
            None => {
                let friends = Rect::new(sidebar.x + 8.0, y, row_width, 34.0);
                if friends.bottom() <= content_bottom {
                    if self.friends_open {
                        paint.rounded(friends, 5.0, self.theme.background_selected);
                    } else if hovered(mouse, friends) {
                        paint.rounded(friends, 5.0, self.theme.background_hover);
                    }
                    paint.text_in(Rect::new(friends.x + 10.0, friends.y, friends.w - 40.0, friends.h), "Friends", 14.0, self.theme.text_bright, false, friends.w - 40.0);
                    let pending = self
                        .relationships
                        .iter()
                        .filter(|r| r.kind == wcord_core::discord::model::RELATIONSHIP_INCOMING)
                        .count();
                    if pending > 0 {
                        paint.centered_text(friends.right() - 22.0, friends.y + 10.0, &pending.to_string(), 10.0, self.theme.danger, false);
                    }
                    self.hit.friends_button = friends;
                    max_y = max_y.max(friends.bottom());
                }
                y += 38.0;
                let dms = self.ordered_dms();
                if dms.is_empty() {
                    paint.text_top(sidebar.x + 16.0, y + 4.0, "No direct messages", SMALL_FONT, self.theme.text_muted, false);
                }
                for id in dms {
                    let rect = Rect::new(sidebar.x + 8.0, y, row_width, 40.0);
                    if rect.y < header_h || rect.bottom() > content_bottom {
                        y += 42.0;
                        max_y = max_y.max(rect.bottom());
                        continue;
                    }
                    let selected = self.active_channel == Some(id);
                    let hover = hovered(mouse, rect);
                    if selected {
                        paint.rounded(rect, 5.0, self.theme.background_selected);
                    } else if hover {
                        paint.rounded(rect, 5.0, self.theme.background_hover);
                    }
                    let name = self.state.channel_name(id);
                    let unread = self.state.unread(id);
                    let muted = self.is_channel_muted(id);
                    let color = if muted {
                        self.theme.text_muted
                    } else if unread > 0 || selected {
                        self.theme.text_bright
                    } else {
                        self.theme.text_normal
                    };
                    let is_group = self
                        .state
                        .channel(id)
                        .map(|c| c.kind == wcord_core::discord::model::CHANNEL_GROUP_DM)
                        .unwrap_or(false);
                    let initials = if is_group {
                        name.chars().filter(|c| !c.is_whitespace()).take(2).collect::<String>().to_uppercase()
                    } else {
                        self.state
                            .channel(id)
                            .and_then(|c| c.recipients.first())
                            .map(|u| u.initials())
                            .unwrap_or_else(|| "?".into())
                    };
                    let avatar_url = self.state.channel(id).and_then(|c| {
                        if c.kind == wcord_core::discord::model::CHANNEL_GROUP_DM {
                            crate::media::group_dm_icon_url(c, crate::media::AVATAR_SIZE)
                        } else {
                            c.recipients
                                .first()
                                .and_then(|u| crate::media::avatar_url(u, crate::media::AVATAR_SIZE))
                        }
                    });
                    let avatar_rect = Rect::new(rect.x + 10.0, rect.y + 6.0, 28.0, 28.0);
                    if !self.try_draw_avatar_image(paint, avatar_rect, avatar_url, 14.0) {
                        paint.circle(Vec2::new(rect.x + 24.0, rect.y + 20.0), 14.0, avatar_color(id));
                        paint.centered_text(rect.x + 24.0, rect.y + 15.0, &initials, 11.0, [1.0; 4], false);
                    }
                    // Presence dot for 1:1 DMs, like Discord's list.
                    if !is_group {
                        if let Some(recipient) = self.state.channel(id).and_then(|c| c.recipients.first()) {
                            let dot = Vec2::new(avatar_rect.right() - 1.0, avatar_rect.bottom() - 1.0);
                            paint.circle(dot, 6.5, self.theme.background_secondary);
                            paint.circle(dot, 4.5, dot_color(&self.theme, &self.state.status_of(recipient.id)));
                        }
                    }
                    paint.text_in(Rect::new(rect.x + 46.0, rect.y - 4.0, row_width - 60.0, 24.0), &name, 14.0, color, unread > 0 && !muted, row_width - 60.0);
                    // Second line: group size, live call, or what the
                    // other person is playing, as in real Discord.
                    let subline: Option<(String, Color)> = if is_group {
                        let n = self.state.channel(id).map(|c| c.recipients.len()).unwrap_or(0);
                        Some((format!("{n} Members"), self.theme.text_muted))
                    } else if self.voice_channel == Some(id) {
                        Some(("In a call".into(), self.theme.success))
                    } else {
                        self.state
                            .channel(id)
                            .and_then(|c| c.recipients.first())
                            .and_then(|u| {
                                self.state
                                    .custom_status_of(u.id)
                                    .or_else(|| self.state.activity_of(u.id))
                            })
                            .map(|a| (a, self.theme.text_muted))
                    };
                    if let Some((sub, sub_color)) = subline {
                        paint.text_clipped(rect.x + 46.0, rect.y + 20.0 + 11.0 * ASCENT, &sub, 11.0, sub_color, false, row_width - 60.0);
                    }
                    if unread > 0 && !selected && !muted {
                        paint.circle(Vec2::new(rect.right() - 14.0, rect.y + 20.0), 4.0, self.theme.text_bright);
                    }
                    if self.dragging_dm && hovered(mouse, rect) {
                        paint.bordered(rect, 5.0, [0.0; 4], 2.0, self.theme.accent);
                    }
                    self.hit.dm_rows.push((id, rect));
                    self.hit.channel_rows.push((id, rect));
                    max_y = max_y.max(rect.bottom());
                    y += 42.0;
                }
            }
        }
        self.max_channel_scroll = (max_y + self.channel_scroll - content_bottom + 12.0).max(0.0);
        self.channel_scroll = self.channel_scroll.clamp(0.0, self.max_channel_scroll);

        // Ghost of the DM/GC, channel, or category being dragged.
        let ghost_label: Option<String> = if self.dragging_folder {
            self.drag_folder.and_then(|(index, _)| {
                self.config.server_folders.get(index).map(|folder| {
                    if folder.name.is_empty() {
                        "Folder".to_string()
                    } else {
                        folder.name.clone()
                    }
                })
            })
        } else if self.dragging_dm {
            self.drag_dm.map(|(dm_id, _)| {
                let name = self.state.channel_name(dm_id);
                name.chars().filter(|c| !c.is_whitespace()).take(2).collect::<String>().to_uppercase()
            })
        } else if self.dragging_channel {
            self.drag_channel.map(|(id, _)| self.state.channel_name(id))
        } else if self.dragging_category {
            self.drag_category.map(|(id, _)| self.state.channel_name(id))
        } else {
            None
        };
        if let (Some(label), Some(mouse)) = (ghost_label, self.mouse) {
            let gw = (text_width(&label, 11.0, false) + 24.0).min(180.0);
            let ghost = Rect::new(mouse.x - gw / 2.0, mouse.y - 14.0, gw, 28.0);
            paint.rounded(ghost, 6.0, self.theme.background_selected);
            paint.text_clipped(ghost.x + 8.0, ghost.y + 8.0 + 11.0 * ASCENT, &label, 11.0, self.theme.text_bright, false, gw - 16.0);
        }

        // Bottom user panel, like Discord's: avatar, name, status, settings.
        let panel = Rect::new(
            sidebar.x + FRAME_GAP,
            user_y,
            sidebar.w - FRAME_GAP * 2.0,
            panel_h,
        );
        paint.rounded(panel, 8.0, self.theme.background_rail);
        let me = self.state.me.clone();
        let (name, id, avatar_url, initials) = match &me {
            Some(user) => (
                user.display_name().to_string(),
                user.id,
                crate::media::avatar_url(user, crate::media::AVATAR_SIZE),
                user.initials(),
            ),
            None => ("Not signed in".into(), 0, None, "?".into()),
        };
        let avatar_rect = Rect::new(panel.x + 10.0, panel.y + 10.0, 34.0, 34.0);
        if !self.try_draw_avatar_image(paint, avatar_rect, avatar_url, 17.0) {
            paint.circle(Vec2::new(panel.x + 27.0, panel.y + 27.0), 17.0, avatar_color(id));
            paint.centered_text(panel.x + 27.0, panel.y + 21.0, &initials, 12.0, [1.0; 4], false);
        }
        // In a call the device buttons live in the voice panel, so the
        // user panel only reserves room for the settings gear.
        let controls_w = if in_call { 52.0 } else { 132.0 };
        paint.text_in(Rect::new(panel.x + 52.0, panel.y + 8.0, panel.w - controls_w, 20.0), &name, 14.0, self.theme.text_bright, false, panel.w - controls_w);
        paint.circle(Vec2::new(panel.x + 56.0, panel.y + 36.0), 3.0, self.status_color(&self.config.status));
        // Second line: transient notes (rate limits, voice joins, network
        // log lines) win over the configured presence text.
        let subline = if !self.status_line.is_empty() {
            self.status_line.clone()
        } else {
            match self.state.connection {
                Connection::Online => {
                    if self.config.custom_status.is_empty() {
                        self.config.status.clone()
                    } else {
                        self.config.custom_status.clone()
                    }
                }
                Connection::Connecting => "connecting".into(),
                Connection::Reconnecting => "reconnecting".into(),
                Connection::Fatal => "error".into(),
                Connection::Offline => "offline".into(),
            }
        };
        paint.text_in(Rect::new(panel.x + 64.0, panel.y + 27.0, panel.w - controls_w - 12.0, 18.0), &subline, 11.0, self.theme.text_muted, false, panel.w - controls_w - 12.0);

        // Device controls: inside the voice panel while in a call,
        // otherwise in the user panel (leave/screen only exist in a call).
        let (mic, deaf, screen_opt);
        if in_call {
            let vp = Rect::new(panel.x, strip_top, panel.w, voice_h);
            paint.rounded(vp, 8.0, self.theme.background_rail);
            let (label, color) = if self.voice_connected {
                ("Voice Connected", self.theme.success)
            } else {
                ("Connecting...", self.theme.warning)
            };
            let chan = self.voice_channel.map(|id| self.state.channel_name(id)).unwrap_or_default();
            icon(paint, Rect::new(vp.x + 10.0, vp.y + 10.0, 18.0, 18.0), ICON_VOLUME, 16.0, color);
            paint.text_top(vp.x + 34.0, vp.y + 11.0, label, 13.0, color, true);
            paint.text_top(vp.x + 34.0, vp.y + 28.0, &chan, 11.0, self.theme.text_muted, false);
            let leave = Rect::new(vp.right() - 40.0, vp.y + 8.0, 32.0, 26.0);
            if hovered(mouse, leave) {
                paint.rounded(leave, 5.0, self.theme.background_hover);
            }
            icon(paint, leave, ICON_CALL_END, 17.0, self.theme.danger);
            self.hit.voice_leave = leave;

            let btn_w = (vp.w - 16.0 - 12.0) / 3.0;
            let btn_y = vp.y + 46.0;
            let screen_r = Rect::new(vp.x + 8.0, btn_y, btn_w, 34.0);
            let mic_r = Rect::new(screen_r.right() + 6.0, btn_y, btn_w, 34.0);
            let deaf_r = Rect::new(mic_r.right() + 6.0, btn_y, btn_w, 34.0);
            for rect in [screen_r, mic_r, deaf_r] {
                paint.rounded(
                    rect,
                    5.0,
                    if hovered(mouse, rect) {
                        self.theme.background_hover
                    } else {
                        with_alpha(self.theme.background_hover, 0.5)
                    },
                );
            }
            icon(paint, screen_r, ICON_SCREEN_SHARE, 18.0, if self.screen_sharing { self.theme.success } else { self.theme.text_muted });
            self.hit.voice_screen = screen_r;
            mic = mic_r;
            deaf = deaf_r;
            screen_opt = Some(screen_r);
        } else {
            mic = Rect::new(panel.right() - 114.0, panel.y + 14.0, 32.0, 26.0);
            deaf = Rect::new(panel.right() - 78.0, panel.y + 14.0, 32.0, 26.0);
            screen_opt = None;
            for rect in [mic, deaf] {
                if hovered(mouse, rect) {
                    paint.rounded(rect, 5.0, self.theme.background_hover);
                }
            }
        }
        let _ = screen_opt;
        let gear = Rect::new(panel.right() - 42.0, panel.y + 14.0, 32.0, 26.0);
        if hovered(mouse, gear) {
            paint.rounded(gear, 5.0, self.theme.background_hover);
        }
        icon(
            paint,
            mic,
            if self.self_mute { ICON_MIC_OFF } else { ICON_MIC },
            18.0,
            if self.self_mute { self.theme.danger } else { self.theme.text_muted },
        );
        icon(
            paint,
            deaf,
            ICON_HEADPHONES,
            18.0,
            if self.self_deaf { self.theme.danger } else { self.theme.text_muted },
        );
        icon(paint, gear, ICON_SETTINGS, 18.0, self.theme.text_muted);
        self.hit.voice_mute = mic;
        self.hit.voice_deaf = deaf;
        self.hit.settings_buttons.push(gear);
        self.hit.own_avatar = avatar_rect;

        // Presence status menu, anchored above the user panel.
        if self.status_menu {
            let labels: [(&str, &str); 4] = [
                ("online", "Online"),
                ("idle", "Idle"),
                ("dnd", "Do Not Disturb"),
                ("invisible", "Invisible"),
            ];
            let mw = 220.0f32.min(panel.w);
            let mh = labels.len() as f32 * 34.0 + 8.0 + 34.0 + 68.0 + if self.status_custom_focus { 40.0 } else { 0.0 };
            let menu = Rect::new(panel.x, (panel.y - mh - 8.0).max(8.0), mw, mh);
            paint.rounded(menu, 8.0, self.theme.background_secondary);
            paint.bordered(menu, 8.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
            for (i, (status, label)) in labels.iter().enumerate() {
                let row = Rect::new(menu.x + 4.0, menu.y + 4.0 + i as f32 * 34.0, menu.w - 8.0, 34.0);
                if hovered(self.mouse, row) {
                    paint.rounded(row, 5.0, self.theme.background_hover);
                }
                paint.circle(Vec2::new(row.x + 16.0, row.y + 17.0), 5.0, self.status_color(*status));
                paint.text_in(
                    Rect::new(row.x + 28.0, row.y, row.w - 56.0, row.h),
                    label,
                    13.0,
                    self.theme.text_normal,
                    false,
                    row.w - 56.0,
                );
                if self.config.status == *status {
                    icon(paint, Rect::new(row.right() - 26.0, row.y + 7.0, 20.0, 20.0), ICON_CHECK, 15.0, self.theme.text_bright);
                }
                self.hit.status_rows.push((status.to_string(), row));
            }
            // Custom status row + inline editor.
            let crow = Rect::new(menu.x + 4.0, menu.y + 4.0 + labels.len() as f32 * 34.0, menu.w - 8.0, 34.0);
            if hovered(self.mouse, crow) {
                paint.rounded(crow, 5.0, self.theme.background_hover);
            }
            let custom_label = if self.config.custom_status.is_empty() {
                "Set custom status…".to_string()
            } else {
                display_text(&self.config.custom_status)
            };
            paint.text_in(
                Rect::new(crow.x + 12.0, crow.y, crow.w - 20.0, crow.h),
                &custom_label,
                12.0,
                if self.config.custom_status.is_empty() { self.theme.text_muted } else { self.theme.text_bright },
                false,
                crow.w - 20.0,
            );
            self.hit.status_custom_row = crow;
            if self.status_custom_focus {
                let field = Rect::new(menu.x + 12.0, crow.bottom() + 4.0, menu.w - 24.0, 30.0);
                paint.rounded(field, 6.0, self.theme.background_input);
                paint.bordered(field, 6.0, [0.0; 4], 1.0, self.theme.accent);
                let shown = display_text(&self.status_custom_input.text);
                if shown.is_empty() {
                    paint.text_top(field.x + 10.0, field.y + 8.0, "What's happening?", 12.0, self.theme.text_muted, false);
                } else {
                    paint.text_clipped(field.x + 10.0, field.y + 8.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, field.w - 20.0);
                    let before: String = shown.chars().take(self.status_custom_input.cursor).collect();
                    let cx = field.x + 10.0 + text_width(&before, 12.0, false);
                    paint.rounded(Rect::new(cx, field.y + 7.0, 2.0, 16.0), 1.0, self.theme.accent);
                }
                self.hit.status_custom_field = field;
            }
            // Edit Profile / Switch Accounts rows (Discord's profile panel).
            let extra_y = crow.bottom() + if self.status_custom_focus { 40.0 } else { 0.0 };
            let profile_row = Rect::new(menu.x + 4.0, extra_y, menu.w - 8.0, 34.0);
            if hovered(self.mouse, profile_row) {
                paint.rounded(profile_row, 5.0, self.theme.background_hover);
            }
            icon(paint, Rect::new(profile_row.x + 8.0, profile_row.y + 8.0, 18.0, 18.0), ICON_EDIT, 15.0, self.theme.text_muted);
            paint.text_in(Rect::new(profile_row.x + 34.0, profile_row.y, profile_row.w - 40.0, profile_row.h), "Edit Profile", 13.0, self.theme.text_normal, false, profile_row.w - 40.0);
            self.hit.status_profile_row = profile_row;
            let switch_row = Rect::new(menu.x + 4.0, extra_y + 34.0, menu.w - 8.0, 34.0);
            if hovered(self.mouse, switch_row) {
                paint.rounded(switch_row, 5.0, self.theme.background_hover);
            }
            icon(paint, Rect::new(switch_row.x + 8.0, switch_row.y + 8.0, 18.0, 18.0), ICON_PEOPLE, 15.0, self.theme.text_muted);
            paint.text_in(Rect::new(switch_row.x + 34.0, switch_row.y, switch_row.w - 40.0, switch_row.h), "Switch Accounts", 13.0, self.theme.text_normal, false, switch_row.w - 40.0);
            self.hit.status_switch_row = switch_row;
        }

        paint.clip = old_clip;
    }

    fn draw_chat(&mut self, paint: &mut Paint, chat: Rect) {
        if self.friends_open {
            self.draw_friends(paint, chat);
            return;
        }
        // Header is its own rounded panel; the frame-colour gap below it
        // separates it from the messages panel.
        paint.rounded(
            Rect::new(chat.x, chat.y, chat.w, HEADER_H),
            PANEL_RADIUS,
            self.theme.background_primary,
        );

        // Right-aligned controls, Discord order: icon buttons chained
        // leftwards from the people toggle, search pill at the far right.
        let search_w = (chat.w * 0.20).clamp(110.0, 210.0);
        let search = Rect::new(chat.right() - 12.0 - search_w, chat.y + 10.0, search_w, 28.0);
        paint.rounded(search, 6.0, self.theme.background_input);
        paint.text_top(search.x + 10.0, search.y + 8.0, "Search", 12.0, self.theme.text_muted, false);
        icon(paint, Rect::new(search.right() - 26.0, search.y + 5.0, 18.0, 18.0), ICON_SEARCH, 15.0, self.theme.text_muted);
        self.hit.header_search = search;

        let toggle = Rect::new(search.x - 38.0, chat.y + 12.0, 30.0, 24.0);
        if hovered(self.mouse, toggle) {
            paint.rounded(toggle, 5.0, self.theme.background_hover);
        }
        let members_on = self.config.show_member_list && self.active_guild.is_some();
        icon(paint, toggle, ICON_PEOPLE, 16.0, if members_on { self.theme.text_bright } else { self.theme.text_muted });
        self.hit.member_toggle = toggle;

        let pins_x = toggle.x - 38.0;
        let threads_x = pins_x - 38.0;

        // Voice calls are only possible in DMs for now.
        if self
            .active_channel
            .and_then(|id| self.state.channel(id))
            .map(|channel| channel.is_dm())
            .unwrap_or(false)
        {
            let call = Rect::new(threads_x - 40.0, chat.y + 12.0, 32.0, 24.0);
            if hovered(self.mouse, call) {
                paint.rounded(call, 5.0, self.theme.background_hover);
            }
            icon(paint, call, ICON_CALL, 16.0, self.theme.success);
            self.hit.call_button = call;
        }

        // Single-line title like Discord: muted "#" marker, bold name,
        // then the topic inline after a bullet when there is room.
        let title = self.channel_title();
        let left_x = chat.x + 16.0;
        let avail_right = search.x - 16.0;
        let active_kind = self.active_channel.and_then(|id| self.state.channel(id)).map(|c| c.kind);
        let is_voice_view = matches!(
            active_kind,
            Some(wcord_core::discord::model::CHANNEL_VOICE) | Some(wcord_core::discord::model::CHANNEL_STAGE)
        );
        let header_glyph = match active_kind {
            Some(wcord_core::discord::model::CHANNEL_VOICE) | Some(wcord_core::discord::model::CHANNEL_STAGE) => {
                Some(ICON_VOLUME)
            }
            Some(wcord_core::discord::model::CHANNEL_FORUM) => Some(ICON_FORUM),
            _ => None,
        };
        let (hash_w, name) = match title.strip_prefix("# ") {
            Some(rest) => {
                if let Some(glyph) = header_glyph {
                    icon(paint, Rect::new(left_x, chat.y + 14.0, 18.0, 18.0), glyph, 16.0, self.theme.text_muted);
                    (24.0, rest.to_string())
                } else {
                    paint.text_clipped(left_x, chat.y + 21.0, "#", 16.0, self.theme.text_muted, false, 20.0);
                    (text_width("#", 16.0, false) + 6.0, rest.to_string())
                }
            }
            None => {
                if let Some(glyph) = header_glyph {
                    icon(paint, Rect::new(left_x, chat.y + 14.0, 18.0, 18.0), glyph, 16.0, self.theme.text_muted);
                    (24.0, title.clone())
                } else {
                    (0.0, title.clone())
                }
            }
        };
        let name_x = left_x + hash_w;
        let name_w = text_width(&name, 16.0, true).min((avail_right - name_x).max(40.0));
        paint.text_clipped(name_x, chat.y + 21.0, &name, 16.0, self.theme.text_bright, true, name_w);
        if let Some(topic) = self.channel_topic() {
            let sep_x = name_x + name_w + 10.0;
            if sep_x < avail_right - 30.0 {
                paint.text_clipped(sep_x, chat.y + 20.0, "\u{2022}", 12.0, self.theme.text_muted, false, 14.0);
                let topic_x = sep_x + text_width("\u{2022}", 12.0, false) + 6.0;
                paint.text_clipped(topic_x, chat.y + 20.0, &topic, 12.0, self.theme.text_muted, false, avail_right - topic_x);
            }
        }

        if self.active_channel.is_none() {
            let area = Rect::new(chat.x, chat.y + HEADER_H, chat.w, chat.h - HEADER_H);
            paint.text_top(
                area.x + 24.0,
                area.y + 24.0,
                "Select a channel on the left to start.",
                15.0,
                self.theme.text_muted,
                false,
            );
            paint.text_top(
                area.x + 24.0,
                area.y + 48.0,
                "Ctrl+, opens settings - themes and plugins live there.",
                12.0,
                with_alpha(self.theme.text_muted, 0.8),
                false,
            );
            return;
        }

        // Voice channels are stages, not message lists: no composer,
        // no history, just the call (or an invitation to join it).
        if is_voice_view {
            self.draw_voice_view(paint, chat);
            return;
        }

        // Forums list their posts (threads) instead of messages.
        if active_kind == Some(wcord_core::discord::model::CHANNEL_FORUM) {
            self.draw_forum_view(paint, chat);
            return;
        }

        let pins = Rect::new(pins_x, chat.y + 12.0, 30.0, 24.0);
        if hovered(self.mouse, pins) {
            paint.rounded(pins, 5.0, self.theme.background_hover);
        }
        icon(paint, pins, ICON_PIN, 15.0, if self.pins_open { self.theme.text_bright } else { self.theme.text_muted });
        self.hit.pins_button = pins;
        let threads = Rect::new(threads_x, chat.y + 12.0, 30.0, 24.0);
        if hovered(self.mouse, threads) {
            paint.rounded(threads, 5.0, self.theme.background_hover);
        }
        icon(paint, threads, ICON_FORUM, 15.0, if self.threads_open { self.theme.text_bright } else { self.theme.text_muted });
        self.hit.threads_button = threads;

        if self.active_guild.is_some() {
            let events = Rect::new(threads_x - 70.0, chat.y + 12.0, 62.0, 24.0);
            if hovered(self.mouse, events) {
                paint.rounded(events, 5.0, self.theme.background_hover);
            }
            paint.centered_text(events.x + events.w / 2.0, events.y + 7.0, "Events", 11.0, if self.events_open { self.theme.text_bright } else { self.theme.text_muted }, false);
            self.hit.events_button = events;
        }

        let call_h = self.draw_call_bar(paint, chat);

        // Composer size depends on wrapped lines.
        let inner_width = chat.w - 24.0 - 24.0;
        let display_composer = display_text(&self.composer.text);
        let composer_lines = wrap_text(&display_composer, inner_width, MSG_FONT, false)
            .len()
            .clamp(1, 5) as f32;
        let banners = (if self.reply_to.is_some() { 18.0 } else { 0.0 }
            + if self.editing.is_some() { 18.0 } else { 0.0 }
            + self.attachments.len() as f32 * 18.0) as f32;
        let composer_h = (12.0 + banners + composer_lines * MSG_LINE_H + 10.0).max(46.0);
        let composer = Rect::new(chat.x + 16.0, chat.bottom() - FRAME_GAP - composer_h, chat.w - 32.0, composer_h);
        let typing = self.state.typing_names(self.active_channel.unwrap());
        let typing_h = if typing.is_empty() { 0.0 } else { 18.0 };
        // With no call bar, the messages panel still clears the header
        // panel by one frame gap.
        let messages_top = chat.y + HEADER_H + call_h + if call_h == 0.0 { FRAME_GAP } else { 0.0 };
        let poll_panel_h = if self.poll_compose { 280.0 } else { 0.0 };
        let messages = Rect::new(
            chat.x,
            messages_top,
            chat.w,
            composer.y - FRAME_GAP - typing_h - poll_panel_h - messages_top,
        );
        self.hit.messages_area = messages;
        self.hit.composer = composer;
        paint.rounded(messages, PANEL_RADIUS, self.theme.background_primary);
        self.draw_messages(paint, messages);
        self.draw_voice_video(paint, messages);
        self.draw_composer(paint, composer, inner_width, banners);
        self.draw_mentions(paint, composer);
        self.draw_slashes(paint, composer);
        if self.poll_compose {
            let panel = Rect::new(chat.x + 16.0, composer.y - FRAME_GAP - poll_panel_h, chat.w - 32.0, poll_panel_h);
            self.draw_poll_compose(paint, panel);
        }
        if !typing.is_empty() {
            let dots = ".".repeat(((now_millis() / 500) % 4) as usize);
            let names = typing.join(", ");
            paint.text_clipped(
                composer.x + 4.0,
                composer.y - 16.0 + 12.0 * 0.8,
                &format!("{names} is typing{dots}"),
                12.0,
                self.theme.text_muted,
                false,
                chat.w - 32.0,
            );
        }
        if self.pins_open {
            self.draw_pins(paint, chat);
        }
        if self.threads_open {
            self.draw_threads(paint, chat);
        }
    }

    /// Active-threads browser, floating like the pins panel.
    fn draw_threads(&mut self, paint: &mut Paint, chat: Rect) {
        let width = 300.0f32.min(chat.w - 24.0);
        let panel = Rect::new(chat.right() - width - 8.0, HEADER_H + 8.0, width, chat.h - HEADER_H - 24.0);
        if panel.w < 120.0 {
            return;
        }
        let old_clip = paint.clip;
        paint.clip = Some(panel);
        paint.rounded(panel, 8.0, self.theme.background_secondary);
        paint.bordered(panel, 8.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        let title = if self.threads_show_archived { "Archived threads" } else { "Active threads" };
        paint.text_top(panel.x + 14.0, panel.y + 12.0, title, 14.0, self.theme.text_bright, false);
        let toggle = Rect::new(panel.right() - 118.0, panel.y + 8.0, 78.0, 24.0);
        if hovered(self.mouse, toggle) {
            paint.rounded(toggle, 5.0, self.theme.background_hover);
        }
        let toggle_label = if self.threads_show_archived { "Active" } else { "Archived" };
        paint.centered_text(toggle.x + toggle.w / 2.0, toggle.y + 5.0, toggle_label, 11.0, self.theme.text_muted, false);
        self.hit.threads_toggle = toggle;
        self.hit.threads_more = Rect::default();
        let close = Rect::new(panel.right() - 32.0, panel.y + 8.0, 24.0, 24.0);
        if hovered(self.mouse, close) {
            paint.rounded(close, 5.0, self.theme.background_hover);
        }
        icon(paint, close, ICON_CLOSE, 13.0, self.theme.text_muted);
        self.hit.threads_close = close;
        let list = Rect::new(panel.x, panel.y + 42.0, panel.w, panel.h - 46.0);
        paint.clip = Some(list);
        self.hit.threads_rows.clear();
        let shown_threads: Vec<wcord_core::discord::model::Channel> = if self.threads_show_archived {
            self.archived_threads.clone()
        } else {
            self.active_threads.clone()
        };
        let loading = if self.threads_show_archived {
            self.archived_loading
        } else {
            self.threads_loading
        };
        if loading && shown_threads.is_empty() {
            paint.text_top(list.x + 14.0, list.y + 8.0, "Loading...", 12.0, self.theme.text_muted, false);
        } else if shown_threads.is_empty() {
            let empty = if self.threads_show_archived {
                "No archived threads here."
            } else {
                "No active threads here."
            };
            paint.text_top(list.x + 14.0, list.y + 8.0, empty, 12.0, self.theme.text_muted, false);
        }
        let mut y = list.y + 4.0 - self.threads_scroll;
        for thread in shown_threads {
            let row = Rect::new(list.x + 6.0, y, list.w - 12.0, 52.0);
            y += 56.0;
            if row.bottom() < list.y || row.y > list.bottom() {
                continue;
            }
            if hovered(self.mouse, row) {
                paint.rounded(row, 6.0, self.theme.background_hover);
            }
            let name = thread.name.clone().unwrap_or_else(|| "thread".into());
            paint.text_top(row.x + 10.0, row.y + 8.0, &name, 13.0, self.theme.text_bright, false);
            let replies = thread.message_count.unwrap_or(0);
            let members = thread.member_count.unwrap_or(0);
            let meta = format!("{replies} messages - {members} members");
            paint.text_top(row.x + 10.0, row.y + 28.0, &meta, 10.0, self.theme.text_muted, false);
            icon(paint, Rect::new(row.right() - 28.0, row.y + 14.0, 20.0, 20.0), ICON_FORUM, 14.0, self.theme.text_muted);
            self.hit.threads_rows.push((thread.id, row));
        }
        if self.threads_show_archived && self.archived_has_more {
            let btn = Rect::new(list.x + 6.0, y + 2.0, list.w - 12.0, 30.0);
            if btn.bottom() <= list.bottom() {
                let bg = if hovered(self.mouse, btn) {
                    self.theme.background_hover
                } else {
                    self.theme.background_tertiary
                };
                paint.rounded(btn, 6.0, bg);
                let label = if self.archived_loading {
                    "Loading more..."
                } else {
                    "Load more archived threads"
                };
                paint.centered_text(btn.x + btn.w / 2.0, btn.y + 8.0, label, 12.0, self.theme.text_normal, false);
                self.hit.threads_more = btn;
            }
            y += 36.0;
        }
        self.max_threads_scroll = (y + self.threads_scroll - list.bottom()).max(0.0);
        paint.clip = old_clip;
        self.hit.threads_panel = panel;
    }

    /// Pinned messages popout, floating over the right of the chat.
    fn draw_pins(&mut self, paint: &mut Paint, chat: Rect) {
        let width = 300.0f32.min(chat.w - 24.0);
        let panel = Rect::new(chat.right() - width - 8.0, HEADER_H + 8.0, width, chat.h - HEADER_H - 24.0);
        if panel.w < 120.0 {
            return;
        }
        let old_clip = paint.clip;
        paint.clip = Some(panel);
        paint.rounded(panel, 8.0, self.theme.background_secondary);
        paint.bordered(panel, 8.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        paint.text_top(panel.x + 14.0, panel.y + 12.0, "Pinned messages", 14.0, self.theme.text_bright, false);
        let close = Rect::new(panel.right() - 32.0, panel.y + 8.0, 24.0, 24.0);
        if hovered(self.mouse, close) {
            paint.rounded(close, 5.0, self.theme.background_hover);
        }
        icon(paint, close, ICON_CLOSE, 13.0, self.theme.text_muted);
        self.hit.pins_close = close;
        let list = Rect::new(panel.x, panel.y + 42.0, panel.w, panel.h - 46.0);
        paint.clip = Some(list);
        self.hit.pins_unpin.clear();
        self.hit.pins_jump.clear();
        if self.pins_loading {
            paint.text_top(list.x + 14.0, list.y + 8.0, "Loading...", 12.0, self.theme.text_muted, false);
        } else if self.pinned.is_empty() {
            paint.text_top(list.x + 14.0, list.y + 8.0, "Nothing pinned here yet.", 12.0, self.theme.text_muted, false);
        }
        let mut y = list.y + 4.0 - self.pins_scroll;
        for message in self.pinned.clone() {
            let row = Rect::new(list.x + 6.0, y, list.w - 12.0, 66.0);
            y += 70.0;
            if row.bottom() < list.y || row.y > list.bottom() {
                continue;
            }
            if hovered(self.mouse, row) {
                paint.rounded(row, 6.0, self.theme.background_hover);
            }
            let author = message.author.display_name().to_string();
            paint.text_top(row.x + 10.0, row.y + 8.0, &author, 12.0, self.theme.text_bright, false);
            let content = display_text(&message.content);
            for (index, line) in wrap_text(&content, row.w - 44.0, 11.0, false).iter().take(2).enumerate() {
                paint.text_top(row.x + 10.0, row.y + 26.0 + index as f32 * 15.0, line, 11.0, self.theme.text_normal, false);
            }
            let stamp = message_time(&message.timestamp);
            paint.text_top(row.right() - 52.0, row.y + 8.0, &stamp, 10.0, self.theme.text_muted, false);
            let unpin = Rect::new(row.right() - 26.0, row.y + 28.0, 20.0, 20.0);
            if hovered(self.mouse, unpin) {
                paint.rounded(unpin, 4.0, with_alpha(self.theme.danger, 0.25));
            }
            icon(paint, unpin, ICON_CLOSE, 11.0, self.theme.danger);
            self.hit.pins_unpin.push((message.id, unpin));
            self.hit.pins_jump.push((message.id, row));
        }
        self.max_pins_scroll = (y + self.pins_scroll - list.bottom()).max(0.0);
        paint.clip = old_clip;
        self.hit.pins_panel = panel;
    }

    /// Slash-command suggestions, floating above the composer.
    fn draw_slashes(&mut self, paint: &mut Paint, composer: Rect) {
        if !self.slash_open {
            return;
        }
        let row_h = 28.0;
        let height = self.slash_results.len() as f32 * row_h + 8.0;
        let width = 420.0f32.min(composer.w - 8.0);
        let panel = Rect::new(composer.x, composer.y - height - 4.0, width, height);
        paint.rounded(panel, 6.0, self.theme.background_secondary);
        paint.bordered(panel, 6.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.slash_rows.clear();
        let mut y = panel.y + 4.0;
        for (index, candidate) in self.slash_results.clone().iter().enumerate() {
            let row = Rect::new(panel.x + 4.0, y, panel.w - 8.0, row_h);
            if index == self.slash_selected {
                paint.rounded(row, 4.0, with_alpha(self.theme.accent, 0.3));
            } else if hovered(self.mouse, row) {
                paint.rounded(row, 4.0, self.theme.background_hover);
            }
            let color = if index == self.slash_selected { self.theme.text_bright } else { self.theme.text_normal };
            paint.text_in(Rect::new(row.x + 10.0, row.y, 150.0, row.h), &candidate.label, 12.0, color, true, 150.0);
            let desc_x = row.x + 166.0;
            paint.text_in(
                Rect::new(desc_x, row.y, row.right() - desc_x - 8.0, row.h),
                &candidate.description,
                11.0,
                self.theme.text_muted,
                false,
                row.right() - desc_x - 8.0,
            );
            self.hit.slash_rows.push((index, row));
            y += row_h;
        }
    }

    /// @-mention suggestions, floating above the composer.
    fn draw_mentions(&mut self, paint: &mut Paint, composer: Rect) {
        if !self.mention_open {
            return;
        }
        let row_h = 26.0;
        let height = self.mention_results.len() as f32 * row_h + 8.0;
        let width = 260.0f32.min(composer.w - 8.0);
        let panel = Rect::new(composer.x, composer.y - height - 4.0, width, height);
        paint.rounded(panel, 6.0, self.theme.background_secondary);
        paint.bordered(panel, 6.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.mention_rows.clear();
        let mut y = panel.y + 4.0;
        for (index, (user_id, name)) in self.mention_results.clone().iter().enumerate() {
            let row = Rect::new(panel.x + 4.0, y, panel.w - 8.0, row_h);
            if index == self.mention_selected {
                paint.rounded(row, 4.0, with_alpha(self.theme.accent, 0.3));
            } else if hovered(self.mouse, row) {
                paint.rounded(row, 4.0, self.theme.background_hover);
            }
            paint.circle(Vec2::new(row.x + 14.0, row.y + 13.0), 8.0, avatar_color(*user_id));
            paint.text_in(Rect::new(row.x + 28.0, row.y, row.w - 32.0, row.h), name, 12.0, self.theme.text_normal, false, row.w - 32.0);
            self.hit.mention_rows.push((index, row));
            y += row_h;
        }
    }

    /// Quick switcher: a floating jump list with a filter field.
    fn draw_quick_switcher(&mut self, paint: &mut Paint, screen: Rect) {
        if !self.quick_open {
            return;
        }
        paint.rect(screen, [0.0, 0.0, 0.0, 0.45]);
        let width = (screen.w * 0.42).clamp(320.0, 560.0);
        let rows = self.quick_results.len() as f32;
        let height = 60.0 + rows * 30.0;
        let panel = Rect::new((screen.w - width) / 2.0, 80.0, width, height);
        self.hit.quick_panel = panel;
        paint.rounded(panel, 10.0, self.theme.background_secondary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        let input = Rect::new(panel.x + 12.0, panel.y + 12.0, panel.w - 24.0, 34.0);
        paint.rounded(input, 6.0, self.theme.background_input);
        paint.bordered(input, 6.0, [0.0; 4], 1.0, with_alpha(self.theme.accent, 0.6));
        if self.quick.text.is_empty() {
            paint.text_in(input, "Where would you like to go?", 13.0, with_alpha(self.theme.text_muted, 0.8), false, input.w - 16.0);
        } else {
            paint.text_in(input, &self.quick.text, 13.0, self.theme.text_normal, false, input.w - 16.0);
        }
        self.hit.quick_rows.clear();
        let mut y = input.bottom() + 6.0;
        for (index, (_, label)) in self.quick_results.clone().iter().enumerate() {
            let row = Rect::new(panel.x + 8.0, y, panel.w - 16.0, 28.0);
            if index == self.quick_selected {
                paint.rounded(row, 5.0, with_alpha(self.theme.accent, 0.3));
            } else if hovered(self.mouse, row) {
                paint.rounded(row, 5.0, self.theme.background_hover);
            }
            let color = if index == self.quick_selected { self.theme.text_bright } else { self.theme.text_normal };
            paint.text_in(Rect::new(row.x + 10.0, row.y, row.w - 20.0, row.h), label, 12.0, color, false, row.w - 20.0);
            self.hit.quick_rows.push((index, row));
            y += 30.0;
        }
        if self.quick_results.is_empty() {
            paint.text_top(panel.x + 18.0, y + 4.0, "Nothing matches.", 12.0, self.theme.text_muted, false);
        }
    }

    /// Best-known display name for an audit-log target id (channel,
    /// role, then user), falling back to the raw id.
    fn audit_target_name(&self, guild_id: Snowflake, target_id: Snowflake) -> String {
        if let Some(channel) = self.state.channel(target_id) {
            return channel.display_name(self.state.me.as_ref());
        }
        if let Some(guild) = self.state.guilds.get(&guild_id) {
            if let Some(role) = guild.roles.iter().find(|r| r.id == target_id) {
                return role.name.clone();
            }
        }
        if self.state.users.contains_key(&target_id) {
            return self.state.user_name(target_id);
        }
        target_id.to_string()
    }

    /// Server settings overlay: overview, channels, roles, invites, bans, audit log.
    fn draw_server_settings(&mut self, paint: &mut Paint, screen: Rect) {
        let Some(settings) = self.server_settings.clone() else { return };
        paint.rect(screen, [0.0, 0.0, 0.0, 0.5]);
        let panel = screen.inset(28.0);
        self.hit.server_settings_panel = panel;
        paint.rounded(panel, 10.0, self.theme.background_primary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.text_muted, 0.3));

        let nav_w = (screen.w * 0.17).clamp(200.0, 260.0);
        let nav = Rect::new(panel.x, panel.y, nav_w, panel.h);
        paint.rounded(nav, 10.0, self.theme.background_secondary);
        paint.text_top(nav.x + 20.0, nav.y + 18.0, "Server settings", 17.0, self.theme.text_bright, false);
        let guild_name = self.state.guilds.get(&settings.guild_id).map(|g| g.name.clone()).unwrap_or_default();
        paint.text_top(nav.x + 20.0, nav.y + 40.0, &guild_name, 11.0, self.theme.text_muted, false);

        let close = Rect::new(panel.right() - 42.0, panel.y + 14.0, 28.0, 28.0);
        if hovered(self.mouse, close) {
            paint.rounded(close, 6.0, self.theme.background_hover);
        }
        icon(paint, close, ICON_CLOSE, 14.0, self.theme.text_normal);
        self.hit.server_settings_close = close;

        self.hit.server_settings_tabs.clear();
        let tabs = [
            (ServerSettingsTab::Overview, "Overview"),
            (ServerSettingsTab::Channels, "Channels"),
            (ServerSettingsTab::Roles, "Roles"),
            (ServerSettingsTab::Invites, "Invites"),
            (ServerSettingsTab::Bans, "Bans"),
            (ServerSettingsTab::AuditLog, "Audit Log"),
            (ServerSettingsTab::Emojis, "Emojis"),
            (ServerSettingsTab::Members, "Members"),
            (ServerSettingsTab::Webhooks, "Webhooks"),
            (ServerSettingsTab::Stickers, "Stickers"),
            (ServerSettingsTab::AutoMod, "AutoMod"),
        ];
        let mut tab_y = nav.y + 66.0;
        for (tab, label) in tabs {
            let rect = Rect::new(nav.x + 10.0, tab_y, nav.w - 20.0, 34.0);
            let active = settings.tab == tab;
            if active {
                paint.rounded(rect, 6.0, with_alpha(self.theme.accent, 0.28));
            } else if hovered(self.mouse, rect) {
                paint.rounded(rect, 6.0, self.theme.background_hover);
            }
            paint.text_in(Rect::new(rect.x + 12.0, rect.y, rect.w - 12.0, rect.h), label, 13.0, if active { self.theme.text_bright } else { self.theme.text_normal }, false, rect.w - 12.0);
            self.hit.server_settings_tabs.push((tab, rect));
            tab_y += 38.0;
        }

        let body = Rect::new(nav.right(), panel.y, panel.right() - nav.right(), panel.h);
        let heading = match settings.tab {
            ServerSettingsTab::Overview => "Overview",
            ServerSettingsTab::Channels => "Channels",
            ServerSettingsTab::Roles => "Roles",
            ServerSettingsTab::Invites => "Invites",
            ServerSettingsTab::Bans => "Bans",
            ServerSettingsTab::AuditLog => "Audit Log",
            ServerSettingsTab::Emojis => "Emojis",
            ServerSettingsTab::Members => "Members",
            ServerSettingsTab::Webhooks => "Webhooks",
            ServerSettingsTab::Stickers => "Stickers",
            ServerSettingsTab::AutoMod => "AutoMod",
        };
        paint.text_top(body.x + 32.0, body.y + 20.0, heading, 17.0, self.theme.text_bright, false);
        paint.rect(Rect::new(body.x + 32.0, body.y + 52.0, body.w - 64.0, 1.0), with_alpha(self.theme.border, 0.8));
        let content_w = (body.w - 64.0).min(740.0);
        let content = Rect::new(body.x + (body.w - content_w) / 2.0, body.y + 68.0, content_w, body.h - 88.0);
        let old_clip = paint.clip;
        paint.clip = Some(content);
        self.hit.server_settings_rows.clear();
        let mut y = content.y - settings.scroll;
        let mut max_y = content.y;

        match settings.tab {
            ServerSettingsTab::Overview => {
                paint.text_top(content.x + 4.0, y, "Server name", 12.0, self.theme.text_muted, false);
                y += 20.0;
                let input = Rect::new(content.x, y, (content.w - 120.0).max(120.0), 32.0);
                paint.rounded(input, 6.0, self.theme.background_input);
                paint.bordered(input, 6.0, [0.0; 4], 1.0, if settings.name_focused { self.theme.accent } else { with_alpha(self.theme.border, 0.8) });
                paint.text_in(Rect::new(input.x + 10.0, input.y, input.w - 20.0, input.h), &settings.name.text, 13.0, self.theme.text_normal, false, input.w - 20.0);
                self.hit.server_name_input = input;
                self.hit.server_settings_rows.push((ServerSettingsAction::FocusName, input));
                let save = Rect::new(input.right() + 10.0, y, 100.0, 32.0);
                paint.rounded(save, 6.0, if hovered(self.mouse, save) { lighten(self.theme.accent, 0.1) } else { self.theme.accent });
                paint.centered_text(save.x + save.w / 2.0, save.y + 8.0, "Save", 12.0, [1.0; 4], false);
                self.hit.server_settings_rows.push((ServerSettingsAction::SaveName, save));
                y += 52.0;
                // Guild icon preview + change (data-URI PATCH).
                let icon_rect = Rect::new(content.x + 4.0, y, 48.0, 48.0);
                let guild_icon = self.state.guilds.get(&settings.guild_id).and_then(|g| crate::media::guild_icon_url(g, 128));
                if !self.try_draw_avatar_image(paint, icon_rect, guild_icon, 24.0) {
                    let center = Vec2::new(icon_rect.x + 24.0, icon_rect.y + 24.0);
                    paint.circle(center, 24.0, self.theme.background_hover);
                    let initials = self
                        .state
                        .guilds
                        .get(&settings.guild_id)
                        .map(|g| g.initials())
                        .unwrap_or_else(|| "?".to_string());
                    paint.centered_text(center.x, center.y - 6.0, &initials, 15.0, [1.0; 4], false);
                }
                paint.text_top(icon_rect.right() + 12.0, y + 4.0, "Server icon", 13.0, self.theme.text_bright, false);
                let change = Rect::new(icon_rect.right() + 12.0, y + 24.0, 116.0, 30.0);
                paint.rounded(change, 6.0, self.theme.background_selected);
                paint.centered_text(change.x + change.w / 2.0, change.y + 19.0, "Change icon", 12.0, self.theme.text_normal, false);
                self.hit.server_settings_rows.push((ServerSettingsAction::ChangeGuildIcon, change));
                y += 64.0;
                // Guild banner preview + change (data-URI PATCH).
                let banner_rect = Rect::new(content.x + 4.0, y, 120.0, 54.0);
                let guild_banner = self
                    .state
                    .guilds
                    .get(&settings.guild_id)
                    .and_then(|g| g.banner.as_ref().map(|hash| crate::media::guild_banner_url(settings.guild_id, hash, 320)));
                if !self.try_draw_avatar_image(paint, banner_rect, guild_banner, 6.0) {
                    paint.rounded(banner_rect, 6.0, self.theme.background_hover);
                }
                paint.text_top(banner_rect.right() + 12.0, y + 4.0, "Server banner", 13.0, self.theme.text_bright, false);
                let change_banner = Rect::new(banner_rect.right() + 12.0, y + 24.0, 116.0, 30.0);
                paint.rounded(change_banner, 6.0, self.theme.background_selected);
                paint.centered_text(change_banner.x + change_banner.w / 2.0, change_banner.y + 19.0, "Change banner", 12.0, self.theme.text_normal, false);
                self.hit.server_settings_rows.push((ServerSettingsAction::ChangeGuildBanner, change_banner));
                y += 64.0;
                let members = self.state.guilds.get(&settings.guild_id).map(|g| g.members.len()).unwrap_or(0);
                let channels = self.state.guild_channels(settings.guild_id).len();
                paint.text_top(content.x + 4.0, y, &format!("Server ID: {}", settings.guild_id), 12.0, self.theme.text_normal, false);
                y += 24.0;
                paint.text_top(content.x + 4.0, y, &format!("{members} members - {channels} channels"), 12.0, self.theme.text_normal, false);
                y += 24.0;
                if let Some(guild) = self.state.guilds.get(&settings.guild_id) {
                    let tier = guild.premium_tier;
                    let boosts = guild.premium_subscription_count;
                    if tier > 0 || boosts > 0 {
                        let level_text = if tier > 0 { format!("Level {tier}") } else { "No level yet".to_string() };
                        let next_at = match tier {
                            0 => Some(2),
                            1 => Some(7),
                            2 => Some(14),
                            _ => None,
                        };
                        let boost_text = match next_at {
                            Some(needed) => format!("{level_text} · {boosts} boosts ({needed} for next level)"),
                            None => format!("{level_text} · {boosts} boosts"),
                        };
                        paint.text_top(content.x + 4.0, y, &boost_text, 12.0, self.theme.premium, false);
                        y += 24.0;
                    }
                }
                // Guild safety settings (MANAGE_GUILD): click value to cycle.
                if self.can_manage_guild(settings.guild_id) {
                    const VERIFICATION: [&str; 5] = ["None", "Low", "Medium", "High", "Very high"];
                    const CONTENT_FILTER: [&str; 3] = ["Don't scan", "No-media members", "All members"];
                    const NOTIFICATIONS: [&str; 2] = ["All messages", "Mentions only"];
                    let guild_now = self.state.guilds.get(&settings.guild_id);
                    let rows_spec: [(ServerSettingsAction, &str, String); 3] = [
                        (
                            ServerSettingsAction::CycleVerification,
                            "Verification level",
                            VERIFICATION[guild_now.map(|g| g.verification_level as usize).unwrap_or(0).min(4)].to_string(),
                        ),
                        (
                            ServerSettingsAction::CycleContentFilter,
                            "Explicit content filter",
                            CONTENT_FILTER[guild_now.map(|g| g.explicit_content_filter as usize).unwrap_or(0).min(2)].to_string(),
                        ),
                        (
                            ServerSettingsAction::CycleNotifications,
                            "Default notifications",
                            NOTIFICATIONS[guild_now.map(|g| g.default_message_notifications as usize).unwrap_or(0).min(1)].to_string(),
                        ),
                    ];
                    for (action, label, value) in rows_spec {
                        let row = Rect::new(content.x, y, content.w, 34.0);
                        max_y = max_y.max(row.bottom());
                        if row.bottom() >= content.y && row.y <= content.bottom() {
                            if hovered(self.mouse, row) {
                                paint.rounded(row, 5.0, self.theme.background_hover);
                            }
                            paint.text_top(row.x + 4.0, row.y + 9.0, label, 12.0, self.theme.text_normal, false);
                            let pill_w = (text_width(&value, 12.0, false) + 28.0).max(110.0);
                            let pill = Rect::new(row.right() - pill_w, row.y + 3.0, pill_w, 28.0);
                            paint.rounded(pill, 6.0, self.theme.background_selected);
                            paint.centered_text(pill.x + pill.w / 2.0 - 6.0, pill.y + 19.0, &value, 12.0, self.theme.text_normal, false);
                            paint.text_top(pill.right() - 20.0, pill.y + 8.0, ">", 13.0, self.theme.text_muted, false);
                            self.hit.server_settings_rows.push((action, row));
                        }
                        y += 38.0;
                    }
                }
            }
            ServerSettingsTab::Channels => {
                paint.text_top(content.x + 4.0, y, "New channel", 12.0, self.theme.text_muted, false);
                y += 20.0;
                let input = Rect::new(content.x, y, (content.w - 270.0).max(120.0), 32.0);
                paint.rounded(input, 6.0, self.theme.background_input);
                paint.bordered(input, 6.0, [0.0; 4], 1.0, if settings.channel_focused { self.theme.accent } else { with_alpha(self.theme.border, 0.8) });
                paint.text_in(Rect::new(input.x + 10.0, input.y, input.w - 20.0, input.h), &settings.channel_name.text, 13.0, self.theme.text_normal, false, input.w - 20.0);
                self.hit.server_channel_input = input;
                self.hit.server_settings_rows.push((ServerSettingsAction::FocusChannel, input));
                let text_button = Rect::new(input.right() + 8.0, y, 120.0, 32.0);
                paint.rounded(text_button, 6.0, if hovered(self.mouse, text_button) { lighten(self.theme.accent, 0.1) } else { self.theme.accent });
                paint.centered_text(text_button.x + text_button.w / 2.0, text_button.y + 8.0, "Create text", 12.0, [1.0; 4], false);
                self.hit.server_settings_rows.push((ServerSettingsAction::CreateText, text_button));
                let voice_button = Rect::new(text_button.right() + 8.0, y, 120.0, 32.0);
                paint.rounded(voice_button, 6.0, if hovered(self.mouse, voice_button) { self.theme.background_hover } else { self.theme.background_selected });
                paint.centered_text(voice_button.x + voice_button.w / 2.0, voice_button.y + 8.0, "Create voice", 12.0, self.theme.text_normal, false);
                self.hit.server_settings_rows.push((ServerSettingsAction::CreateVoice, voice_button));
                y += 46.0;
                if let Some(edit_id) = settings.editing_channel {
                    let voice_edit = self.state.channel(edit_id).map(|c| c.is_voice_like()).unwrap_or(false);
                    // Roles offered in the permission-overwrite editor.
                    let mut ow_roles: Vec<(Snowflake, String, u32)> = self
                        .state
                        .guilds
                        .get(&settings.guild_id)
                        .map(|g| {
                            let mut roles: Vec<&wcord_core::discord::model::Role> = g.roles.iter().collect();
                            roles.sort_by_key(|r| std::cmp::Reverse(r.position));
                            roles
                                .into_iter()
                                .take(8)
                                .map(|r| (r.id, r.name.clone(), r.color))
                                .collect()
                        })
                        .unwrap_or_default();
                    if ow_roles.is_empty() {
                        ow_roles.push((settings.guild_id, "@everyone".into(), 0));
                    }
                    let ow_extra = 34.0
                        + if settings.edit_overwrites_open {
                            ow_roles.len() as f32 * 26.0 + 6.0 + 18.0 + 12.0 * 26.0 + 8.0
                        } else {
                            0.0
                        };
                    let panel_h = (if voice_edit { 166.0 } else { 252.0 }) + ow_extra;
                    let panel = Rect::new(content.x, y, content.w, panel_h);
                    paint.rounded(panel, 8.0, self.theme.background_secondary);
                    let mut ey = y + 10.0;
                    let field = |paint: &mut Paint, fy: f32, label: &str, value: &str, focused: bool, rect: Rect| {
                        paint.text_top(rect.x, fy, label, 11.0, self.theme.text_muted, false);
                        paint.rounded(rect, 6.0, self.theme.background_input);
                        paint.bordered(rect, 6.0, [0.0; 4], 1.0, if focused { self.theme.accent } else { with_alpha(self.theme.border, 0.8) });
                        paint.text_in(Rect::new(rect.x + 10.0, rect.y, rect.w - 20.0, rect.h), value, 13.0, self.theme.text_normal, false, rect.w - 20.0);
                    };
                    let name_rect = Rect::new(panel.x + 12.0, ey + 16.0, 320.0, 30.0);
                    field(paint, ey, "Name", &settings.edit_name.text, settings.edit_focus == 1, name_rect);
                    self.hit.server_settings_rows.push((ServerSettingsAction::FocusEditName, name_rect));
                    ey += 52.0;
                    if !voice_edit {
                        let topic_rect = Rect::new(panel.x + 12.0, ey + 16.0, 420.0, 30.0);
                        field(paint, ey, "Topic", &settings.edit_topic.text, settings.edit_focus == 2, topic_rect);
                        self.hit.server_settings_rows.push((ServerSettingsAction::FocusEditTopic, topic_rect));
                        ey += 52.0;
                        let rate_rect = Rect::new(panel.x + 12.0, ey + 16.0, 140.0, 30.0);
                        field(paint, ey, "Slowmode (seconds)", &settings.edit_rate.text, settings.edit_focus == 3, rate_rect);
                        self.hit.server_settings_rows.push((ServerSettingsAction::FocusEditRate, rate_rect));
                        ey += 52.0;
                        // NSFW toggle (text channels).
                        let nsfw_row = Rect::new(panel.x + 12.0, ey, 280.0, 26.0);
                        let checkbox = Rect::new(nsfw_row.x, nsfw_row.y + 3.0, 18.0, 18.0);
                        paint.rounded(checkbox, 4.0, if settings.edit_nsfw { self.theme.accent } else { self.theme.background_tertiary });
                        paint.bordered(checkbox, 4.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
                        if settings.edit_nsfw {
                            icon(paint, checkbox, ICON_CHECK, 12.0, [1.0; 4]);
                        }
                        paint.text_top(nsfw_row.x + 26.0, nsfw_row.y + 6.0, "Age-restricted (NSFW)", 12.0, self.theme.text_normal, false);
                        self.hit.server_settings_rows.push((ServerSettingsAction::ToggleEditNsfw, nsfw_row));
                        ey += 34.0;
                    } else {
                        // Voice channels: user limit (empty = unlimited).
                        let limit_rect = Rect::new(panel.x + 12.0, ey + 16.0, 140.0, 30.0);
                        field(paint, ey, "User limit (blank = none)", &settings.edit_user_limit.text, settings.edit_focus == 4, limit_rect);
                        self.hit.server_settings_rows.push((ServerSettingsAction::FocusEditUserLimit, limit_rect));
                        ey += 52.0;
                    }
                    // Permission overwrites (per-role allow/deny grid).
                    {
                        use wcord_core::discord::model as m;
                        const OW_PERMS: [(&str, u64); 12] = [
                            ("Administrator", m::PERM_ADMINISTRATOR),
                            ("Manage Server", m::PERM_MANAGE_GUILD),
                            ("Manage Channels", m::PERM_MANAGE_CHANNELS),
                            ("Manage Roles", m::PERM_MANAGE_ROLES),
                            ("Kick Members", m::PERM_KICK_MEMBERS),
                            ("Ban Members", m::PERM_BAN_MEMBERS),
                            ("View Channels", m::PERM_VIEW_CHANNEL),
                            ("Send Messages", m::PERM_SEND_MESSAGES),
                            ("Manage Messages", m::PERM_MANAGE_MESSAGES),
                            ("Mention @everyone", m::PERM_MENTION_EVERYONE),
                            ("Connect", m::PERM_CONNECT),
                            ("Speak", m::PERM_SPEAK_MEMBERS),
                        ];
                        let trow = Rect::new(panel.x + 12.0, ey + 4.0, 220.0, 24.0);
                        paint.text_top(
                            trow.x,
                            trow.y + 4.0,
                            if settings.edit_overwrites_open { "Permissions  -" } else { "Permissions  +" },
                            12.0,
                            self.theme.text_bright,
                            true,
                        );
                        self.hit.server_settings_rows.push((ServerSettingsAction::ToggleOverwrites, trow));
                        ey += 34.0;
                        if settings.edit_overwrites_open {
                            for (role_id, role_name, rcolor) in &ow_roles {
                                let row = Rect::new(panel.x + 12.0, ey, 320.0, 24.0);
                                let selected = settings.edit_overwrite_role == Some(*role_id);
                                if selected {
                                    paint.rounded(row, 5.0, with_alpha(self.theme.accent, 0.28));
                                } else if hovered(self.mouse, row) {
                                    paint.rounded(row, 5.0, self.theme.background_hover);
                                }
                                let dot = if *rcolor != 0 { role_color(*rcolor) } else { self.theme.text_muted };
                                paint.circle(Vec2::new(row.x + 10.0, row.y + 12.0), 4.0, dot);
                                paint.text_clipped(row.x + 20.0, row.y + 5.0, role_name, 12.0, self.theme.text_normal, false, row.w - 24.0);
                                self.hit.server_settings_rows.push((ServerSettingsAction::SelectOverwriteRole(*role_id), row));
                                ey += 26.0;
                            }
                            ey += 6.0;
                            let selected_id = settings.edit_overwrite_role.unwrap_or(settings.guild_id);
                            let entry = settings
                                .edit_overwrites
                                .iter()
                                .find(|ow| ow.kind == 0 && ow.id == selected_id);
                            let (allow, deny) = entry.map(|ow| (ow.allow, ow.deny)).unwrap_or((0, 0));
                            paint.text_top(panel.right() - 120.0, ey, "Deny", 10.0, self.theme.text_muted, true);
                            paint.text_top(panel.right() - 52.0, ey, "Allow", 10.0, self.theme.text_muted, true);
                            ey += 18.0;
                            for (label, bit) in OW_PERMS {
                                let by = ey;
                                paint.text_top(panel.x + 12.0, by + 4.0, label, 12.0, self.theme.text_normal, false);
                                let deny_box = Rect::new(panel.right() - 128.0, by + 2.0, 18.0, 18.0);
                                let allow_box = Rect::new(panel.right() - 60.0, by + 2.0, 18.0, 18.0);
                                for (on, bx, color) in [(deny & bit != 0, deny_box, self.theme.danger), (allow & bit != 0, allow_box, self.theme.accent)] {
                                    paint.rounded(bx, 4.0, if on { color } else { self.theme.background_tertiary });
                                    paint.bordered(bx, 4.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
                                    if on {
                                        icon(paint, bx, ICON_CHECK, 12.0, [1.0; 4]);
                                    }
                                }
                                self.hit.server_settings_rows.push((ServerSettingsAction::ToggleOverwriteDeny(bit), Rect::new(deny_box.x - 4.0, by, 26.0, 24.0)));
                                self.hit.server_settings_rows.push((ServerSettingsAction::ToggleOverwriteAllow(bit), Rect::new(allow_box.x - 4.0, by, 26.0, 24.0)));
                                ey += 26.0;
                            }
                            ey += 8.0;
                        }
                    }
                    let save = Rect::new(panel.x + 12.0, ey + 12.0, 90.0, 30.0);
                    paint.rounded(save, 6.0, if hovered(self.mouse, save) { lighten(self.theme.accent, 0.1) } else { self.theme.accent });
                    paint.centered_text(save.x + save.w / 2.0, save.y + 8.0, "Save", 12.0, [1.0; 4], false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::SaveChannelEdit, save));
                    let cancel = Rect::new(save.right() + 8.0, ey + 12.0, 90.0, 30.0);
                    paint.rounded(cancel, 6.0, if hovered(self.mouse, cancel) { self.theme.background_hover } else { self.theme.background_selected });
                    paint.centered_text(cancel.x + cancel.w / 2.0, cancel.y + 8.0, "Cancel", 12.0, self.theme.text_normal, false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::CancelChannelEdit, cancel));
                    y += panel_h + 10.0;
                    max_y = max_y.max(y);
                }
                for channel_id in self.state.guild_channels(settings.guild_id) {
                    let Some(channel) = self.state.channel(channel_id) else { continue };
                    if channel.kind == 4 {
                        continue;
                    }
                    let voice = channel.is_voice_like();
                    let name = channel.name.clone().unwrap_or_default();
                    let row = Rect::new(content.x, y, content.w, 30.0);
                    y += 32.0;
                    max_y = max_y.max(row.bottom());
                    if row.bottom() < content.y || row.y > content.bottom() {
                        continue;
                    }
                    if hovered(self.mouse, row) {
                        paint.rounded(row, 5.0, self.theme.background_hover);
                    }
                    if voice {
                        icon(paint, Rect::new(row.x + 6.0, row.y, 20.0, row.h), ICON_VOLUME, 13.0, self.theme.text_muted);
                    } else {
                        paint.text_top(row.x + 12.0, row.y + 6.0, "#", 13.0, self.theme.text_muted, false);
                    }
                    paint.text_in(Rect::new(row.x + 34.0, row.y, row.w - 140.0, row.h), &name, 13.0, self.theme.text_normal, false, row.w - 140.0);
                    let edit = Rect::new(row.right() - 92.0, row.y + 4.0, 56.0, 22.0);
                    if hovered(self.mouse, edit) {
                        paint.rounded(edit, 4.0, self.theme.background_hover);
                    }
                    paint.centered_text(edit.x + edit.w / 2.0, edit.y + 6.0, "Edit", 11.0, self.theme.text_normal, false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::EditChannel(channel_id), edit));
                    let delete = Rect::new(row.right() - 28.0, row.y + 4.0, 22.0, 22.0);
                    if hovered(self.mouse, delete) {
                        paint.rounded(delete, 4.0, with_alpha(self.theme.danger, 0.25));
                    }
                    icon(paint, delete, ICON_DELETE, 12.0, self.theme.danger);
                    self.hit.server_settings_rows.push((ServerSettingsAction::DeleteChannel(channel_id), delete));
                }
            }
            ServerSettingsTab::Roles => {
                use wcord_core::discord::model as m;
                const ROLE_PERMS: [(&str, u64); 12] = [
                    ("Administrator", m::PERM_ADMINISTRATOR),
                    ("Manage Server", m::PERM_MANAGE_GUILD),
                    ("Manage Channels", m::PERM_MANAGE_CHANNELS),
                    ("Manage Roles", m::PERM_MANAGE_ROLES),
                    ("Kick Members", m::PERM_KICK_MEMBERS),
                    ("Ban Members", m::PERM_BAN_MEMBERS),
                    ("View Channels", m::PERM_VIEW_CHANNEL),
                    ("Send Messages", m::PERM_SEND_MESSAGES),
                    ("Manage Messages", m::PERM_MANAGE_MESSAGES),
                    ("Mention @everyone", m::PERM_MENTION_EVERYONE),
                    ("Connect", m::PERM_CONNECT),
                    ("Speak", m::PERM_SPEAK_MEMBERS),
                ];
                let create = Rect::new(content.x, y, 140.0, 32.0);
                paint.rounded(create, 6.0, if hovered(self.mouse, create) { lighten(self.theme.accent, 0.1) } else { self.theme.accent });
                paint.centered_text(create.x + create.w / 2.0, create.y + 8.0, "Create role", 12.0, [1.0; 4], false);
                self.hit.server_settings_rows.push((ServerSettingsAction::CreateRole, create));
                y += 44.0;

                // Role editor panel (create or edit).
                if settings.creating_role || settings.editing_role.is_some() {
                    let panel_h = 404.0;
                    let panel = Rect::new(content.x, y, content.w, panel_h);
                    paint.rounded(panel, 8.0, self.theme.background_secondary);
                    let mut ey = y + 10.0;
                    let field = |paint: &mut Paint, fy: f32, label: &str, value: &str, focused: bool, rect: Rect| {
                        paint.text_top(rect.x, fy, label, 11.0, self.theme.text_muted, false);
                        paint.rounded(rect, 6.0, self.theme.background_input);
                        paint.bordered(rect, 6.0, [0.0; 4], 1.0, if focused { self.theme.accent } else { with_alpha(self.theme.border, 0.8) });
                        paint.text_in(Rect::new(rect.x + 10.0, rect.y, rect.w - 20.0, rect.h), value, 13.0, self.theme.text_normal, false, rect.w - 20.0);
                    };
                    let name_rect = Rect::new(panel.x + 12.0, ey + 16.0, 320.0, 30.0);
                    field(paint, ey, "Name", &settings.role_name.text, settings.role_focus == 1, name_rect);
                    self.hit.server_settings_rows.push((ServerSettingsAction::FocusRoleName, name_rect));
                    ey += 52.0;
                    let color_rect = Rect::new(panel.x + 12.0, ey + 16.0, 160.0, 30.0);
                    field(paint, ey, "Color (RRGGBB)", &settings.role_color.text, settings.role_focus == 2, color_rect);
                    self.hit.server_settings_rows.push((ServerSettingsAction::FocusRoleColor, color_rect));
                    // Live swatch of the typed color.
                    let swatch = Rect::new(color_rect.right() + 10.0, ey + 16.0, 30.0, 30.0);
                    let parsed = u32::from_str_radix(settings.role_color.text.trim().trim_start_matches('#'), 16).ok().filter(|v| *v != 0);
                    paint.rounded(swatch, 6.0, parsed.map(role_color).unwrap_or(self.theme.background_tertiary));
                    paint.bordered(swatch, 6.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.8));
                    ey += 52.0;
                    // Hoist + mentionable checkboxes.
                    let checkbox = |paint: &mut Paint, on: bool, rect: Rect| {
                        paint.rounded(rect, 4.0, if on { self.theme.accent } else { self.theme.background_tertiary });
                        paint.bordered(rect, 4.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
                        if on {
                            icon(paint, rect, ICON_CHECK, 12.0, [1.0; 4]);
                        }
                    };
                    let hoist_box = Rect::new(panel.x + 12.0, ey + 2.0, 18.0, 18.0);
                    checkbox(paint, settings.role_hoist, hoist_box);
                    paint.text_top(hoist_box.right() + 8.0, ey + 4.0, "Display role separately", 12.0, self.theme.text_normal, false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::ToggleRoleHoist, Rect::new(hoist_box.x, ey, 240.0, 24.0)));
                    ey += 26.0;
                    let mention_box = Rect::new(panel.x + 12.0, ey + 2.0, 18.0, 18.0);
                    checkbox(paint, settings.role_mentionable, mention_box);
                    paint.text_top(mention_box.right() + 8.0, ey + 4.0, "Allow anyone to @mention this role", 12.0, self.theme.text_normal, false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::ToggleRoleMentionable, Rect::new(mention_box.x, ey, 320.0, 24.0)));
                    ey += 34.0;
                    // Role icon: preview + upload/remove.
                    {
                        let existing_icon = settings.editing_role.and_then(|role_id| {
                            self.state
                                .guilds
                                .get(&settings.guild_id)
                                .and_then(|g| g.roles.iter().find(|r| r.id == role_id))
                                .and_then(|r| r.icon.clone())
                                .filter(|h| !h.is_empty())
                                .map(|hash| format!("https://cdn.discordapp.com/role-icons/{role_id}/{hash}.png?size=64"))
                        });
                        let preview = Rect::new(panel.x + 12.0, ey, 30.0, 30.0);
                        let has_existing = existing_icon.is_some();
                        if settings.role_icon_uri.is_some() {
                            paint.rounded(preview, 6.0, with_alpha(self.theme.accent, 0.5));
                            paint.bordered(preview, 6.0, [0.0; 4], 1.0, self.theme.accent);
                        } else if !settings.role_icon_cleared && has_existing {
                            if !self.try_draw_avatar_image(paint, preview, existing_icon, 6.0) {
                                paint.rounded(preview, 6.0, self.theme.background_tertiary);
                            }
                        } else {
                            paint.rounded(preview, 6.0, self.theme.background_tertiary);
                            paint.bordered(preview, 6.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.8));
                        }
                        paint.text_top(preview.right() + 10.0, ey + 9.0, "Role icon", 12.0, self.theme.text_normal, false);
                        let upload = Rect::new(preview.right() + 90.0, ey + 2.0, 110.0, 26.0);
                        paint.rounded(upload, 6.0, self.theme.background_selected);
                        paint.centered_text(upload.x + upload.w / 2.0, upload.y + 17.0, "Upload icon", 11.0, self.theme.text_normal, false);
                        self.hit.server_settings_rows.push((ServerSettingsAction::UploadRoleIcon, upload));
                        let has_icon = settings.role_icon_uri.is_some()
                            || (has_existing && !settings.role_icon_cleared);
                        if has_icon {
                            let remove = Rect::new(upload.right() + 8.0, ey + 2.0, 110.0, 26.0);
                            paint.rounded(remove, 6.0, self.theme.background_selected);
                            paint.centered_text(remove.x + remove.w / 2.0, remove.y + 17.0, "Remove icon", 11.0, self.theme.danger, false);
                            self.hit.server_settings_rows.push((ServerSettingsAction::RemoveRoleIcon, remove));
                        }
                    }
                    ey += 40.0;
                    paint.text_top(panel.x + 12.0, ey, "Permissions", 11.0, self.theme.text_muted, false);
                    ey += 18.0;
                    for (i, (label, bit)) in ROLE_PERMS.iter().enumerate() {
                        let col = (i % 2) as f32;
                        let row_i = (i / 2) as f32;
                        let bx = panel.x + 12.0 + col * 300.0;
                        let by = ey + row_i * 26.0;
                        let on = settings.role_perms & bit != 0;
                        let perm_box = Rect::new(bx, by + 2.0, 18.0, 18.0);
                        paint.rounded(perm_box, 4.0, if on { self.theme.accent } else { self.theme.background_tertiary });
                        paint.bordered(perm_box, 4.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
                        if on {
                            icon(paint, perm_box, ICON_CHECK, 12.0, [1.0; 4]);
                        }
                        paint.text_top(bx + 26.0, by + 4.0, label, 12.0, if on { self.theme.text_bright } else { self.theme.text_normal }, false);
                        self.hit.server_settings_rows.push((ServerSettingsAction::ToggleRolePerm(*bit), Rect::new(bx, by, 290.0, 24.0)));
                    }
                    ey += 6.0 * 26.0 + 8.0;
                    let save = Rect::new(panel.x + 12.0, ey, 90.0, 30.0);
                    paint.rounded(save, 6.0, if hovered(self.mouse, save) { lighten(self.theme.accent, 0.1) } else { self.theme.accent });
                    paint.centered_text(save.x + save.w / 2.0, save.y + 8.0, "Save", 12.0, [1.0; 4], false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::SaveRole, save));
                    let cancel = Rect::new(save.right() + 8.0, ey, 90.0, 30.0);
                    paint.rounded(cancel, 6.0, if hovered(self.mouse, cancel) { self.theme.background_hover } else { self.theme.background_selected });
                    paint.centered_text(cancel.x + cancel.w / 2.0, cancel.y + 8.0, "Cancel", 12.0, self.theme.text_normal, false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::CancelRoleEdit, cancel));
                    y += panel_h + 12.0;
                    max_y = max_y.max(y);
                }

                // Role list, highest position first (like Discord).
                let Some(guild) = self.state.guilds.get(&settings.guild_id) else { return };
                let mut sorted_refs: Vec<&m::Role> = guild.roles.iter().collect();
                sorted_refs.sort_by_key(|r| std::cmp::Reverse(r.position));
                let roles: Vec<(Snowflake, String, u32, bool, Option<String>)> = sorted_refs
                    .iter()
                    .map(|r| (r.id, r.name.clone(), r.color, r.managed, r.icon.clone()))
                    .collect();
                let members_snapshot: Vec<Vec<Snowflake>> = guild.members.iter().map(|mem| mem.roles.clone()).collect();
                for role in &roles {
                    let (role_id, role_name, role_color_value, role_managed, role_icon) = (role.0, &role.1, role.2, role.3, &role.4);
                    let row = Rect::new(content.x, y, content.w, 34.0);
                    y += 38.0;
                    max_y = max_y.max(row.bottom());
                    if row.bottom() < content.y || row.y > content.bottom() {
                        continue;
                    }
                    if hovered(self.mouse, row) {
                        paint.rounded(row, 5.0, self.theme.background_hover);
                    }
                    let dot_color = if role_color_value != 0 { role_color(role_color_value) } else { self.theme.text_muted };
                    let role_icon_url = role_icon
                        .as_deref()
                        .filter(|hash| !hash.is_empty())
                        .map(|hash| format!("https://cdn.discordapp.com/role-icons/{}/{}.png?size=64", role_id, hash));
                    if role_icon_url.is_some() {
                        let icon_rect = Rect::new(row.x + 6.0, row.y + 5.0, 24.0, 24.0);
                        if !self.try_draw_avatar_image(paint, icon_rect, role_icon_url, 6.0) {
                            paint.circle(Vec2::new(row.x + 14.0, row.y + 17.0), 6.0, dot_color);
                        }
                    } else {
                        paint.circle(Vec2::new(row.x + 14.0, row.y + 17.0), 6.0, dot_color);
                    }
                    let name_color = if role_color_value != 0 { role_color(role_color_value) } else { self.theme.text_normal };
                    paint.text_clipped(row.x + 28.0, row.y + 9.0, role_name, 13.0, name_color, false, row.w - 220.0);
                    let count = members_snapshot.iter().filter(|roles_of| roles_of.contains(&role_id)).count();
                    let managed_note = if role_managed { " (managed)" } else { "" };
                    paint.text_top(row.right() - 210.0, row.y + 10.0, &format!("{count} members{managed_note}"), 11.0, self.theme.text_muted, false);
                    let edit = Rect::new(row.right() - 92.0, row.y + 6.0, 56.0, 22.0);
                    if hovered(self.mouse, edit) {
                        paint.rounded(edit, 4.0, self.theme.background_hover);
                    }
                    paint.centered_text(edit.x + edit.w / 2.0, edit.y + 6.0, "Edit", 11.0, self.theme.text_normal, false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::EditRole(role_id), edit));
                    if role_id != settings.guild_id && !role_managed {
                        let delete = Rect::new(row.right() - 28.0, row.y + 6.0, 22.0, 22.0);
                        if hovered(self.mouse, delete) {
                            paint.rounded(delete, 4.0, with_alpha(self.theme.danger, 0.25));
                        }
                        icon(paint, delete, ICON_DELETE, 12.0, self.theme.danger);
                        self.hit.server_settings_rows.push((ServerSettingsAction::DeleteRole(role_id), delete));
                    }
                }
            }
            ServerSettingsTab::Invites => {
                let create = Rect::new(content.x, y, 140.0, 30.0);
                paint.rounded(create, 6.0, if hovered(self.mouse, create) { lighten(self.theme.accent, 0.1) } else { self.theme.accent });
                paint.centered_text(create.x + create.w / 2.0, create.y + 7.0, "Create invite", 12.0, [1.0; 4], false);
                self.hit.server_settings_rows.push((ServerSettingsAction::CreateInvite, create));
                let refresh = Rect::new(create.right() + 8.0, y, 100.0, 30.0);
                paint.rounded(refresh, 6.0, if hovered(self.mouse, refresh) { self.theme.background_hover } else { self.theme.background_selected });
                paint.centered_text(refresh.x + refresh.w / 2.0, refresh.y + 7.0, "Refresh", 12.0, self.theme.text_normal, false);
                self.hit.server_settings_rows.push((ServerSettingsAction::FetchInvites, refresh));
                y += 42.0;
                if settings.invites_loading {
                    paint.text_top(content.x + 4.0, y, "Loading...", 12.0, self.theme.text_muted, false);
                    y += 22.0;
                } else if settings.invites.is_empty() {
                    paint.text_top(content.x + 4.0, y, "No invites loaded.", 12.0, self.theme.text_muted, false);
                    y += 22.0;
                }
                for invite in &settings.invites {
                    let row = Rect::new(content.x, y, content.w, 32.0);
                    y += 34.0;
                    max_y = max_y.max(row.bottom());
                    if row.bottom() < content.y || row.y > content.bottom() {
                        continue;
                    }
                    if hovered(self.mouse, row) {
                        paint.rounded(row, 5.0, self.theme.background_hover);
                    }
                    let channel = invite.channel.as_ref().map(|c| c.name.clone()).unwrap_or_default();
                    paint.text_top(row.x + 8.0, row.y + 4.0, &format!("discord.gg/{}", invite.code), 13.0, self.theme.text_bright, false);
                    let meta = format!(
                        "#{channel} - {} uses{}",
                        invite.uses,
                        invite.expires_at.as_ref().map(|e| format!(" - expires {}", e.get(0..10).unwrap_or(e))).unwrap_or_else(|| " - never expires".into())
                    );
                    paint.text_top(row.x + 8.0, row.y + 18.0, &meta, 10.0, self.theme.text_muted, false);
                    let revoke = Rect::new(row.right() - 28.0, row.y + 5.0, 22.0, 22.0);
                    if hovered(self.mouse, revoke) {
                        paint.rounded(revoke, 4.0, with_alpha(self.theme.danger, 0.25));
                    }
                    icon(paint, revoke, ICON_DELETE, 12.0, self.theme.danger);
                    self.hit.server_settings_rows.push((ServerSettingsAction::RevokeInvite(invite.code.clone()), revoke));
                }
            }
            ServerSettingsTab::Bans => {
                let refresh = Rect::new(content.x, y, 100.0, 30.0);
                paint.rounded(refresh, 6.0, self.theme.background_hover);
                paint.centered_text(refresh.x + refresh.w / 2.0, refresh.y + 7.0, "Refresh", 12.0, self.theme.text_normal, false);
                self.hit.server_settings_rows.push((ServerSettingsAction::FetchBans, refresh));
                y += 42.0;
                if settings.bans_loading {
                    paint.text_top(content.x + 4.0, y, "Loading...", 12.0, self.theme.text_muted, false);
                    y += 22.0;
                } else if settings.bans.is_empty() {
                    paint.text_top(content.x + 4.0, y, "No banned users.", 12.0, self.theme.text_muted, false);
                    y += 22.0;
                }
                for ban in &settings.bans {
                    let row = Rect::new(content.x, y, content.w, 44.0);
                    y += 46.0;
                    max_y = max_y.max(row.bottom());
                    if row.bottom() < content.y || row.y > content.bottom() {
                        continue;
                    }
                    if hovered(self.mouse, row) {
                        paint.rounded(row, 5.0, self.theme.background_hover);
                    }
                    let avatar_rect = Rect::new(row.x + 8.0, row.y + 6.0, 32.0, 32.0);
                    let avatar = crate::media::avatar_url(&ban.user, 64);
                    if !self.try_draw_avatar_image(paint, avatar_rect, avatar, 16.0) {
                        paint.circle(Vec2::new(avatar_rect.x + 16.0, avatar_rect.y + 16.0), 16.0, avatar_color(ban.user.id));
                    }
                    paint.text_top(row.x + 50.0, row.y + 5.0, ban.user.display_name(), 13.0, self.theme.text_bright, false);
                    if let Some(reason) = &ban.reason {
                        if !reason.is_empty() {
                            paint.text_clipped(row.x + 50.0, row.y + 24.0, reason, 11.0, self.theme.text_muted, false, row.w - 160.0);
                        }
                    }
                    let unban = Rect::new(row.right() - 84.0, row.y + 8.0, 76.0, 28.0);
                    paint.rounded(unban, 6.0, self.theme.background_selected);
                    paint.centered_text(unban.x + unban.w / 2.0, unban.y + 19.0, "Unban", 12.0, self.theme.text_normal, false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::UnbanMember(ban.user.id), unban));
                }
                if settings.bans.len() >= 100 && !settings.bans_loading {
                    let more = Rect::new(content.x, y, 130.0, 30.0);
                    paint.rounded(more, 6.0, self.theme.background_selected);
                    paint.centered_text(more.x + more.w / 2.0, more.y + 20.0, "Load more", 12.0, self.theme.text_normal, false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::LoadMoreBans, more));
                    max_y = max_y.max(more.bottom());
                    y += 38.0;
                }
            }
            ServerSettingsTab::AuditLog => {
                let refresh = Rect::new(content.x, y, 100.0, 30.0);
                paint.rounded(refresh, 6.0, self.theme.background_hover);
                paint.centered_text(refresh.x + refresh.w / 2.0, refresh.y + 7.0, "Refresh", 12.0, self.theme.text_normal, false);
                self.hit.server_settings_rows.push((ServerSettingsAction::FetchAuditLog, refresh));
                let filter_label = crate::app::AUDIT_ACTION_FILTERS
                    .get(settings.audit_filter_idx as usize)
                    .map(|(_, label)| *label)
                    .unwrap_or("All actions");
                let filter_text = format!("Action: {filter_label} >");
                let filter_w = (text_width(&filter_text, 11.0, false) + 16.0).max(120.0);
                let filter = Rect::new(refresh.right() + 8.0, y, filter_w, 30.0);
                paint.rounded(filter, 6.0, self.theme.background_selected);
                paint.centered_text(filter.x + filter.w / 2.0, filter.y + 20.0, &filter_text, 11.0, self.theme.text_normal, false);
                self.hit.server_settings_rows.push((ServerSettingsAction::CycleAuditFilter, filter));
                let user_label = settings
                    .audit_user
                    .map(|user_id| self.state.user_name(user_id))
                    .unwrap_or_else(|| "Anyone".to_string());
                let user_text = format!("User: {user_label} >");
                let user_w = (text_width(&user_text, 11.0, false) + 16.0).max(110.0);
                let user_filter = Rect::new(filter.right() + 8.0, y, user_w, 30.0);
                paint.rounded(user_filter, 6.0, self.theme.background_selected);
                paint.centered_text(user_filter.x + user_filter.w / 2.0, user_filter.y + 20.0, &user_text, 11.0, self.theme.text_normal, false);
                self.hit.server_settings_rows.push((ServerSettingsAction::CycleAuditUser, user_filter));
                y += 42.0;
                if settings.audit_loading {
                    paint.text_top(content.x + 4.0, y, "Loading...", 12.0, self.theme.text_muted, false);
                    y += 22.0;
                } else if settings.audit_entries.is_empty() {
                    paint.text_top(content.x + 4.0, y, "No audit entries.", 12.0, self.theme.text_muted, false);
                    y += 22.0;
                }
                let entry_count = settings.audit_entries.len();
                for entry in &settings.audit_entries {
                    let row = Rect::new(content.x, y, content.w, 52.0);
                    y += 54.0;
                    max_y = max_y.max(row.bottom());
                    if row.bottom() < content.y || row.y > content.bottom() {
                        continue;
                    }
                    if hovered(self.mouse, row) {
                        paint.rounded(row, 5.0, self.theme.background_hover);
                    }
                    let actor = entry.user_id.and_then(|id| self.state.user(id));
                    let avatar_rect = Rect::new(row.x + 8.0, row.y + 10.0, 32.0, 32.0);
                    let avatar_url = actor.and_then(|u| crate::media::avatar_url(u, 64));
                    if !self.try_draw_avatar_image(paint, avatar_rect, avatar_url, 16.0) {
                        paint.circle(Vec2::new(avatar_rect.x + 16.0, avatar_rect.y + 16.0), 16.0, avatar_color(entry.user_id.unwrap_or(0)));
                    }
                    let actor_name = entry.user_id.map(|id| self.state.user_name(id)).unwrap_or_else(|| "Someone".to_string());
                    let target = entry.target_id.map(|id| self.audit_target_name(settings.guild_id, id)).unwrap_or_default();
                    let action = audit_action_text(entry.action_type);
                    let headline = if target.is_empty() {
                        format!("{actor_name} {action}")
                    } else {
                        format!("{actor_name} {action} {target}")
                    };
                    paint.text_clipped(row.x + 50.0, row.y + 5.0, &headline, 13.0, self.theme.text_normal, false, row.w - 160.0);
                    let summary = audit_changes_summary(entry);
                    if !summary.is_empty() {
                        paint.text_clipped(row.x + 50.0, row.y + 26.0, &summary, 11.0, self.theme.text_muted, false, row.w - 160.0);
                    }
                    let when = snowflake_time(entry.id);
                    let tw = text_width(&when, 10.0, false);
                    paint.text_top(row.right() - tw - 8.0, row.y + 6.0, &when, 10.0, self.theme.text_muted, false);
                }
                if entry_count >= 50 && !settings.audit_loading {
                    let more = Rect::new(content.x, y, 130.0, 30.0);
                    paint.rounded(more, 6.0, self.theme.background_selected);
                    paint.centered_text(more.x + more.w / 2.0, more.y + 20.0, "Load more", 12.0, self.theme.text_normal, false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::LoadMoreAudit, more));
                    max_y = max_y.max(more.bottom());
                    y += 38.0;
                }
            }
            ServerSettingsTab::Emojis => {
                let emojis: Vec<(Snowflake, String, bool, Option<bool>)> = self
                    .state
                    .guilds
                    .get(&settings.guild_id)
                    .map(|g| g.emojis.iter().map(|e| (e.id, e.name.clone(), e.animated, e.available)).collect())
                    .unwrap_or_default();
                let moderator = self.can_manage_emojis(settings.guild_id);
                paint.text_top(content.x + 4.0, y + 4.0, &format!("{} emojis", emojis.len()), 12.0, self.theme.text_muted, false);
                if moderator {
                    let upload = Rect::new(content.x + 110.0, y, 120.0, 28.0);
                    paint.rounded(upload, 6.0, self.theme.accent);
                    paint.centered_text(upload.x + upload.w / 2.0, upload.y + 18.0, "Upload emoji", 11.0, [1.0; 4], true);
                    self.hit.server_settings_rows.push((ServerSettingsAction::UploadEmoji, upload));
                }
                y += 36.0;
                if emojis.is_empty() {
                    paint.text_top(content.x + 4.0, y, "No custom emojis yet.", 12.0, self.theme.text_muted, false);
                    y += 22.0;
                }
                for (emoji_id, name, animated, available) in &emojis {
                    let row = Rect::new(content.x, y, content.w, 44.0);
                    y += 46.0;
                    max_y = max_y.max(row.bottom());
                    if row.bottom() < content.y || row.y > content.bottom() {
                        continue;
                    }
                    if hovered(self.mouse, row) {
                        paint.rounded(row, 5.0, self.theme.background_hover);
                    }
                    let icon_rect = Rect::new(row.x + 8.0, row.y + 6.0, 32.0, 32.0);
                    let url = crate::media::custom_emoji_url(*emoji_id, *animated);
                    if !self.try_draw_avatar_image(paint, icon_rect, Some(url), 4.0) {
                        paint.rounded(icon_rect, 4.0, self.theme.background_selected);
                    }
                    let label = format!(":{name}:");
                    let label_color = if *available == Some(false) {
                        self.theme.text_muted
                    } else {
                        self.theme.text_normal
                    };
                    paint.text_top(row.x + 50.0, row.y + 6.0, &label, 13.0, label_color, false);
                    if *animated {
                        paint.text_top(row.x + 50.0, row.y + 25.0, "animated", 11.0, self.theme.text_muted, false);
                    }
                    if moderator {
                        let delete = Rect::new(row.right() - 84.0, row.y + 8.0, 76.0, 28.0);
                        paint.rounded(delete, 6.0, self.theme.background_selected);
                        paint.centered_text(delete.x + delete.w / 2.0, delete.y + 19.0, "Delete", 12.0, self.theme.danger, true);
                        self.hit.server_settings_rows.push((ServerSettingsAction::DeleteEmoji(*emoji_id), delete));
                    }
                }
            }
            ServerSettingsTab::Members => {
                // Search field (focused via FocusMemberQuery).
                let query_rect = Rect::new(content.x, y, (content.w - 160.0).max(160.0), 32.0);
                paint.rounded(query_rect, 6.0, self.theme.background_input);
                paint.bordered(
                    query_rect,
                    6.0,
                    [0.0; 4],
                    1.0,
                    if settings.member_query_focused { self.theme.accent } else { with_alpha(self.theme.border, 0.8) },
                );
                let shown = display_text(&settings.member_query.text);
                if shown.is_empty() {
                    paint.text_top(query_rect.x + 10.0, query_rect.y + 9.0, "Search members", 12.0, self.theme.text_muted, false);
                } else {
                    paint.text_clipped(query_rect.x + 10.0, query_rect.y + 9.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, query_rect.w - 20.0);
                    if settings.member_query_focused {
                        let before: String = shown.chars().take(settings.member_query.cursor).collect();
                        let cx = query_rect.x + 10.0 + text_width(&before, 12.0, false);
                        paint.rounded(Rect::new(cx, query_rect.y + 8.0, 2.0, 16.0), 1.0, self.theme.accent);
                    }
                }
                self.hit.server_settings_rows.push((ServerSettingsAction::FocusMemberQuery, query_rect));
                y += 40.0;

                let query = settings.member_query.text.trim().to_lowercase();
                let all_rows = self.state.member_rows(settings.guild_id);
                let total = all_rows.len();
                let rows: Vec<_> = all_rows
                    .into_iter()
                    .filter(|row| query.is_empty() || row.name.to_lowercase().contains(&query))
                    .collect();
                paint.text_top(content.x + 4.0, y + 2.0, &format!("{} members", rows.len()), 12.0, self.theme.text_muted, false);
                let _ = total;
                y += 24.0;
                if rows.is_empty() {
                    paint.text_top(content.x + 4.0, y, "No members match.", 12.0, self.theme.text_muted, false);
                    y += 22.0;
                }
                for row_data in &rows {
                    let row = Rect::new(content.x, y, content.w, 44.0);
                    y += 46.0;
                    max_y = max_y.max(row.bottom());
                    if row.bottom() < content.y || row.y > content.bottom() {
                        continue;
                    }
                    if hovered(self.mouse, row) {
                        paint.rounded(row, 5.0, self.theme.background_hover);
                    }
                    let (can_kick, can_ban, _) = self.moderation_power(settings.guild_id, row_data.user_id);
                    // Moderator buttons first (first-match dispatch).
                    if can_ban {
                        let ban = Rect::new(row.right() - 84.0, row.y + 8.0, 76.0, 28.0);
                        paint.rounded(ban, 6.0, self.theme.background_selected);
                        paint.centered_text(ban.x + ban.w / 2.0, ban.y + 19.0, "Ban", 12.0, self.theme.danger, true);
                        self.hit.server_settings_rows.push((ServerSettingsAction::BanMember(row_data.user_id), ban));
                    }
                    if can_kick {
                        let kick = Rect::new(row.right() - 168.0, row.y + 8.0, 76.0, 28.0);
                        paint.rounded(kick, 6.0, self.theme.background_selected);
                        paint.centered_text(kick.x + kick.w / 2.0, kick.y + 19.0, "Kick", 12.0, self.theme.text_normal, false);
                        self.hit.server_settings_rows.push((ServerSettingsAction::KickMember(row_data.user_id), kick));
                    }
                    let button_w = (if can_ban { 84.0 } else { 0.0 }) + (if can_kick { 84.0 } else { 0.0 });
                    self.hit.server_settings_rows.push((ServerSettingsAction::ViewMember(row_data.user_id), Rect::new(row.x, row.y, row.w - button_w, row.h)));
                    let avatar_rect = Rect::new(row.x + 8.0, row.y + 6.0, 32.0, 32.0);
                    let avatar = self.state.user(row_data.user_id).and_then(|u| crate::media::avatar_url(u, 64));
                    if !self.try_draw_avatar_image(paint, avatar_rect, avatar, 16.0) {
                        paint.circle(Vec2::new(avatar_rect.x + 16.0, avatar_rect.y + 16.0), 16.0, avatar_color(row_data.user_id));
                    }
                    paint.circle(Vec2::new(avatar_rect.right() - 1.0, avatar_rect.bottom() - 1.0), 5.0, dot_color(&self.theme, &row_data.status));
                    let name_color = if row_data.color != 0 { role_color(row_data.color) } else { self.theme.text_normal };
                    paint.text_clipped(row.x + 50.0, row.y + 7.0, &row_data.name, 13.0, name_color, false, row.w - 60.0 - button_w);
                    let mut sub = String::new();
                    if row_data.bot {
                        sub.push_str("BOT");
                    }
                    if row_data.timed_out {
                        if !sub.is_empty() {
                            sub.push_str(" · ");
                        }
                        sub.push_str("timed out");
                    }
                    if !sub.is_empty() {
                        paint.text_top(row.x + 50.0, row.y + 26.0, &sub, 11.0, self.theme.text_muted, false);
                    }
                }
            }
            ServerSettingsTab::Webhooks => {
                let moderator = self.can_manage_webhooks(settings.guild_id);
                if settings.webhook_picking {
                    if let Some(channel_id) = settings.webhook_channel {
                        // Name step: picked channel + name field + create.
                        let channel_name = self.state.channel_name(channel_id);
                        paint.text_top(content.x + 4.0, y + 2.0, &format!("Channel: {channel_name}"), 12.0, self.theme.text_normal, false);
                        y += 30.0;
                        let name_rect = Rect::new(content.x, y, (content.w - 160.0).max(160.0), 32.0);
                        paint.rounded(name_rect, 6.0, self.theme.background_input);
                        paint.bordered(
                            name_rect,
                            6.0,
                            [0.0; 4],
                            1.0,
                            if settings.webhook_name_focused { self.theme.accent } else { with_alpha(self.theme.border, 0.8) },
                        );
                        let shown = display_text(&settings.webhook_name.text);
                        if shown.is_empty() {
                            paint.text_top(name_rect.x + 10.0, name_rect.y + 9.0, "Webhook name", 12.0, self.theme.text_muted, false);
                        } else {
                            paint.text_clipped(name_rect.x + 10.0, name_rect.y + 9.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, name_rect.w - 20.0);
                        }
                        self.hit.server_settings_rows.push((ServerSettingsAction::FocusWebhookName, name_rect));
                        let create_btn = Rect::new(name_rect.right() + 8.0, y, 120.0, 32.0);
                        paint.rounded(create_btn, 6.0, self.theme.accent);
                        paint.centered_text(create_btn.x + create_btn.w / 2.0, create_btn.y + 21.0, "Create", 12.0, [1.0; 4], true);
                        self.hit.server_settings_rows.push((ServerSettingsAction::SubmitWebhookCreate, create_btn));
                        max_y = max_y.max(create_btn.bottom());
                        y += 44.0;
                        let back = Rect::new(content.x, y, 100.0, 28.0);
                        paint.rounded(back, 6.0, self.theme.background_selected);
                        paint.centered_text(back.x + back.w / 2.0, back.y + 18.0, "Back", 12.0, self.theme.text_normal, false);
                        self.hit.server_settings_rows.push((ServerSettingsAction::CancelWebhookCreate, back));
                        max_y = max_y.max(back.bottom());
                        y += 36.0;
                    } else {
                        // Channel picker step.
                        paint.text_top(content.x + 4.0, y + 2.0, "Pick a channel for the webhook:", 12.0, self.theme.text_muted, false);
                        y += 28.0;
                        let channels: Vec<(Snowflake, String)> = self
                            .state
                            .guild_channels(settings.guild_id)
                            .into_iter()
                            .filter_map(|cid| {
                                self.state
                                    .channel(cid)
                                    .filter(|c| matches!(c.kind, wcord_core::discord::model::CHANNEL_TEXT | wcord_core::discord::model::CHANNEL_ANNOUNCEMENT | wcord_core::discord::model::CHANNEL_FORUM))
                                    .map(|c| (cid, c.display_name(self.state.me.as_ref())))
                            })
                            .collect();
                        if channels.is_empty() {
                            paint.text_top(content.x + 4.0, y, "No text channels available.", 12.0, self.theme.text_muted, false);
                            y += 22.0;
                        }
                        for (channel_id, label) in &channels {
                            let row = Rect::new(content.x, y, (content.w - 120.0).max(160.0), 30.0);
                            y += 33.0;
                            max_y = max_y.max(row.bottom());
                            if row.bottom() < content.y || row.y > content.bottom() {
                                continue;
                            }
                            if hovered(self.mouse, row) {
                                paint.rounded(row, 5.0, self.theme.background_hover);
                            }
                            paint.text_clipped(row.x + 10.0, row.y + 8.0, label, 12.0, self.theme.text_normal, false, row.w - 20.0);
                            self.hit.server_settings_rows.push((ServerSettingsAction::PickWebhookChannel(*channel_id), row));
                        }
                        let back = Rect::new(content.x, y, 100.0, 28.0);
                        paint.rounded(back, 6.0, self.theme.background_selected);
                        paint.centered_text(back.x + back.w / 2.0, back.y + 18.0, "Back", 12.0, self.theme.text_normal, false);
                        self.hit.server_settings_rows.push((ServerSettingsAction::CancelWebhookCreate, back));
                        max_y = max_y.max(back.bottom());
                        y += 36.0;
                    }
                } else {
                    let refresh = Rect::new(content.x, y, 100.0, 30.0);
                    paint.rounded(refresh, 6.0, self.theme.background_hover);
                    paint.centered_text(refresh.x + refresh.w / 2.0, refresh.y + 7.0, "Refresh", 12.0, self.theme.text_normal, false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::FetchWebhooks, refresh));
                    if moderator {
                        let create = Rect::new(content.x + 108.0, y, 130.0, 30.0);
                        paint.rounded(create, 6.0, self.theme.accent);
                        paint.centered_text(create.x + create.w / 2.0, create.y + 19.0, "Create webhook", 12.0, [1.0; 4], true);
                        self.hit.server_settings_rows.push((ServerSettingsAction::StartWebhookCreate, create));
                    }
                    y += 42.0;
                    if settings.webhooks_loading {
                        paint.text_top(content.x + 4.0, y, "Loading...", 12.0, self.theme.text_muted, false);
                        y += 22.0;
                    } else if settings.webhooks.is_empty() {
                        paint.text_top(content.x + 4.0, y, "No webhooks.", 12.0, self.theme.text_muted, false);
                        y += 22.0;
                    }
                    for webhook in &settings.webhooks {
                        let row = Rect::new(content.x, y, content.w, 48.0);
                        y += 50.0;
                        max_y = max_y.max(row.bottom());
                        if row.bottom() < content.y || row.y > content.bottom() {
                            continue;
                        }
                        if hovered(self.mouse, row) {
                            paint.rounded(row, 5.0, self.theme.background_hover);
                        }
                        let avatar_rect = Rect::new(row.x + 8.0, row.y + 8.0, 32.0, 32.0);
                        let avatar_url = webhook.avatar.as_ref().map(|a| format!("https://cdn.discordapp.com/avatars/{}/{}.png?size=64", webhook.id, a));
                        if !self.try_draw_avatar_image(paint, avatar_rect, avatar_url, 16.0) {
                            paint.circle(Vec2::new(avatar_rect.x + 16.0, avatar_rect.y + 16.0), 16.0, avatar_color(webhook.id));
                        }
                        let name = webhook.name.clone().unwrap_or_else(|| format!("Webhook {}", webhook.id));
                        paint.text_clipped(row.x + 50.0, row.y + 7.0, &name, 13.0, self.theme.text_bright, false, row.w - 240.0);
                        let channel_label = webhook.channel_id.map(|cid| self.state.channel_name(cid)).unwrap_or_default();
                        let type_label = match webhook.r#type {
                            2 => "channel following",
                            3 => "GitHub",
                            4 => "Bluesky",
                            _ => "incoming",
                        };
                        let sub = if channel_label.is_empty() {
                            type_label.to_string()
                        } else {
                            format!("{channel_label} · {type_label}")
                        };
                        paint.text_clipped(row.x + 50.0, row.y + 27.0, &sub, 11.0, self.theme.text_muted, false, row.w - 240.0);
                        if webhook.token.is_some() {
                            let copy = Rect::new(row.right() - 168.0, row.y + 10.0, 76.0, 28.0);
                            paint.rounded(copy, 6.0, self.theme.background_selected);
                            paint.centered_text(copy.x + copy.w / 2.0, copy.y + 19.0, "Copy URL", 12.0, self.theme.text_normal, false);
                            self.hit.server_settings_rows.push((ServerSettingsAction::CopyWebhookUrl(webhook.id), copy));
                        }
                        if moderator {
                            let delete = Rect::new(row.right() - 84.0, row.y + 10.0, 76.0, 28.0);
                            paint.rounded(delete, 6.0, self.theme.background_selected);
                            paint.centered_text(delete.x + delete.w / 2.0, delete.y + 19.0, "Delete", 12.0, self.theme.danger, true);
                            self.hit.server_settings_rows.push((ServerSettingsAction::DeleteWebhook(webhook.id), delete));
                        }
                    }
                }
            }
            ServerSettingsTab::Stickers => {
                let moderator = self.can_manage_emojis(settings.guild_id);
                if let Some(form) = &settings.sticker_form {
                    let form = form.clone();
                    let field = |paint: &mut Paint, y: &mut f32, label: &str, input: &TextInput, focus: u8, hits: &mut Vec<(ServerSettingsAction, Rect)>| {
                        paint.text_top(content.x + 4.0, *y + 2.0, label, 11.0, self.theme.text_muted, false);
                        *y += 18.0;
                        let rect = Rect::new(content.x, *y, (content.w - 160.0).max(160.0), 32.0);
                        paint.rounded(rect, 6.0, self.theme.background_input);
                        paint.bordered(rect, 6.0, [0.0; 4], 1.0, if focus == form.focus { self.theme.accent } else { with_alpha(self.theme.border, 0.8) });
                        let shown = display_text(&input.text);
                        if !shown.is_empty() {
                            paint.text_clipped(rect.x + 10.0, rect.y + 9.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, rect.w - 20.0);
                            if focus == form.focus {
                                let before: String = shown.chars().take(input.cursor).collect();
                                let cx = rect.x + 10.0 + text_width(&before, 12.0, false);
                                paint.rounded(Rect::new(cx, rect.y + 8.0, 2.0, 16.0), 1.0, self.theme.accent);
                            }
                        }
                        hits.push((ServerSettingsAction::FocusStickerField(focus), rect));
                        *y += 44.0;
                    };
                    paint.text_top(content.x + 4.0, y + 2.0, "New sticker", 13.0, self.theme.text_bright, true);
                    y += 30.0;
                    field(paint, &mut y, "Name", &form.name, 0, &mut self.hit.server_settings_rows);
                    field(paint, &mut y, "Description", &form.description, 1, &mut self.hit.server_settings_rows);
                    field(paint, &mut y, "Tags (comma separated)", &form.tags, 2, &mut self.hit.server_settings_rows);
                    let file_label = form.file.file_name().and_then(|n| n.to_str()).unwrap_or("sticker").to_string();
                    paint.text_top(content.x + 4.0, y + 2.0, &format!("File: {file_label}"), 11.0, self.theme.text_muted, false);
                    y += 28.0;
                    let create = Rect::new(content.x, y, 120.0, 32.0);
                    paint.rounded(create, 6.0, self.theme.accent);
                    paint.centered_text(create.x + create.w / 2.0, create.y + 21.0, "Create sticker", 12.0, [1.0; 4], true);
                    self.hit.server_settings_rows.push((ServerSettingsAction::SubmitStickerCreate, create));
                    let cancel = Rect::new(create.right() + 8.0, y, 100.0, 32.0);
                    paint.rounded(cancel, 6.0, self.theme.background_selected);
                    paint.centered_text(cancel.x + cancel.w / 2.0, cancel.y + 21.0, "Cancel", 12.0, self.theme.text_normal, false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::CancelStickerCreate, cancel));
                    max_y = max_y.max(cancel.bottom());
                    y += 44.0;
                } else {
                    let stickers: Vec<(Snowflake, String, u8, bool, Option<String>)> = self
                        .state
                        .guilds
                        .get(&settings.guild_id)
                        .map(|g| g.stickers.iter().map(|s| (s.id, s.name.clone(), s.format_type, s.available, s.tags.clone())).collect())
                        .unwrap_or_default();
                    paint.text_top(content.x + 4.0, y + 4.0, &format!("{} stickers", stickers.len()), 12.0, self.theme.text_muted, false);
                    if moderator {
                        let upload = Rect::new(content.x + 120.0, y, 140.0, 28.0);
                        paint.rounded(upload, 6.0, self.theme.accent);
                        paint.centered_text(upload.x + upload.w / 2.0, upload.y + 18.0, "Upload sticker", 11.0, [1.0; 4], true);
                        self.hit.server_settings_rows.push((ServerSettingsAction::StartStickerCreate, upload));
                    }
                    y += 36.0;
                    if stickers.is_empty() {
                        paint.text_top(content.x + 4.0, y, "No stickers yet.", 12.0, self.theme.text_muted, false);
                        y += 22.0;
                    }
                    for (sticker_id, name, format_type, available, tags) in &stickers {
                        let row = Rect::new(content.x, y, content.w, 48.0);
                        y += 50.0;
                        max_y = max_y.max(row.bottom());
                        if row.bottom() < content.y || row.y > content.bottom() {
                            continue;
                        }
                        if hovered(self.mouse, row) {
                            paint.rounded(row, 5.0, self.theme.background_hover);
                        }
                        let icon_rect = Rect::new(row.x + 8.0, row.y + 8.0, 32.0, 32.0);
                        let url = crate::media::sticker_url(*sticker_id, *format_type, 64);
                        if !self.try_draw_avatar_image(paint, icon_rect, url, 4.0) {
                            paint.rounded(icon_rect, 4.0, self.theme.background_selected);
                        }
                        let name_color = if *available { self.theme.text_normal } else { self.theme.text_muted };
                        paint.text_clipped(row.x + 50.0, row.y + 7.0, name, 13.0, name_color, false, row.w - 180.0);
                        let format_label = match format_type {
                            2 => "APNG",
                            3 => "Lottie",
                            4 => "GIF",
                            _ => "PNG",
                        };
                        let sub = match tags {
                            Some(tags) if !tags.is_empty() => format!("{format_label} · {tags}"),
                            _ => format_label.to_string(),
                        };
                        paint.text_clipped(row.x + 50.0, row.y + 27.0, &sub, 11.0, self.theme.text_muted, false, row.w - 180.0);
                        if moderator {
                            let delete = Rect::new(row.right() - 84.0, row.y + 10.0, 76.0, 28.0);
                            paint.rounded(delete, 6.0, self.theme.background_selected);
                            paint.centered_text(delete.x + delete.w / 2.0, delete.y + 19.0, "Delete", 12.0, self.theme.danger, true);
                            self.hit.server_settings_rows.push((ServerSettingsAction::DeleteSticker(*sticker_id), delete));
                        }
                    }
                }
            }
            ServerSettingsTab::AutoMod => {
                let moderator = self.can_manage_guild(settings.guild_id);
                if let Some(form) = &settings.automod_form {
                    let form = form.clone();
                    let (trigger_type, preset_label, _) = crate::app::AUTOMOD_PRESETS[form.preset as usize % crate::app::AUTOMOD_PRESETS.len()];
                    let _ = trigger_type;
                    paint.text_top(content.x + 4.0, y + 2.0, "New AutoMod rule", 13.0, self.theme.text_bright, true);
                    y += 30.0;
                    // Preset cycle pill.
                    let preset_text = format!("{preset_label} >");
                    let preset_w = (text_width(&preset_text, 11.0, false) + 16.0).max(140.0);
                    let preset_btn = Rect::new(content.x, y, preset_w, 30.0);
                    paint.rounded(preset_btn, 6.0, self.theme.background_selected);
                    paint.centered_text(preset_btn.x + preset_btn.w / 2.0, preset_btn.y + 20.0, &preset_text, 11.0, self.theme.text_normal, false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::CycleAutoModPreset, preset_btn));
                    y += 42.0;
                    let field = |paint: &mut Paint, y: &mut f32, label: &str, input: &TextInput, focus: u8, hits: &mut Vec<(ServerSettingsAction, Rect)>| {
                        paint.text_top(content.x + 4.0, *y + 2.0, label, 11.0, self.theme.text_muted, false);
                        *y += 18.0;
                        let rect = Rect::new(content.x, *y, (content.w - 160.0).max(160.0), 32.0);
                        paint.rounded(rect, 6.0, self.theme.background_input);
                        paint.bordered(rect, 6.0, [0.0; 4], 1.0, if focus == form.focus { self.theme.accent } else { with_alpha(self.theme.border, 0.8) });
                        let shown = display_text(&input.text);
                        if !shown.is_empty() {
                            paint.text_clipped(rect.x + 10.0, rect.y + 9.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, rect.w - 20.0);
                            if focus == form.focus {
                                let before: String = shown.chars().take(input.cursor).collect();
                                let cx = rect.x + 10.0 + text_width(&before, 12.0, false);
                                paint.rounded(Rect::new(cx, rect.y + 8.0, 2.0, 16.0), 1.0, self.theme.accent);
                            }
                        }
                        hits.push((ServerSettingsAction::FocusAutoModField(focus), rect));
                        *y += 44.0;
                    };
                    field(paint, &mut y, "Rule name", &form.name, 0, &mut self.hit.server_settings_rows);
                    match form.preset {
                        0 => field(paint, &mut y, "Keywords (comma separated)", &form.keywords, 1, &mut self.hit.server_settings_rows),
                        1 => field(paint, &mut y, "Max unique mentions (1-50)", &form.limit, 1, &mut self.hit.server_settings_rows),
                        _ => {
                            paint.text_top(content.x + 4.0, y + 2.0, "Blocks Discord's profanity preset wordset.", 11.0, self.theme.text_muted, false);
                            y += 28.0;
                        }
                    }
                    let create = Rect::new(content.x, y, 120.0, 32.0);
                    paint.rounded(create, 6.0, self.theme.accent);
                    paint.centered_text(create.x + create.w / 2.0, create.y + 21.0, "Create rule", 12.0, [1.0; 4], true);
                    self.hit.server_settings_rows.push((ServerSettingsAction::SubmitAutoModCreate, create));
                    let cancel = Rect::new(create.right() + 8.0, y, 100.0, 32.0);
                    paint.rounded(cancel, 6.0, self.theme.background_selected);
                    paint.centered_text(cancel.x + cancel.w / 2.0, cancel.y + 21.0, "Cancel", 12.0, self.theme.text_normal, false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::CancelAutoModCreate, cancel));
                    max_y = max_y.max(cancel.bottom());
                    y += 44.0;
                } else {
                    let refresh = Rect::new(content.x, y, 100.0, 30.0);
                    paint.rounded(refresh, 6.0, self.theme.background_hover);
                    paint.centered_text(refresh.x + refresh.w / 2.0, refresh.y + 7.0, "Refresh", 12.0, self.theme.text_normal, false);
                    self.hit.server_settings_rows.push((ServerSettingsAction::FetchAutoMod, refresh));
                    if moderator {
                        let create = Rect::new(content.x + 108.0, y, 120.0, 30.0);
                        paint.rounded(create, 6.0, self.theme.accent);
                        paint.centered_text(create.x + create.w / 2.0, create.y + 19.0, "Create rule", 12.0, [1.0; 4], true);
                        self.hit.server_settings_rows.push((ServerSettingsAction::StartAutoModCreate, create));
                    }
                    y += 42.0;
                    let rules: Vec<(Snowflake, String, u8, bool, String)> = self
                        .state
                        .automod_rules
                        .get(&settings.guild_id)
                        .map(|list| {
                            list.iter()
                                .map(|rule| {
                                    let type_label = match rule.trigger_type {
                                        1 => "Keywords",
                                        3 => "Spam",
                                        4 => "Keyword preset",
                                        5 => "Mention spam",
                                        6 => "Member profile",
                                        _ => "AutoMod",
                                    };
                                    let detail = match rule.trigger_type {
                                        1 | 6 => {
                                            let count = rule.trigger_metadata.as_ref().map(|m| m.keyword_filter.len()).unwrap_or(0);
                                            format!("{count} keywords")
                                        }
                                        5 => format!(
                                            "max {} mentions",
                                            rule.trigger_metadata.as_ref().and_then(|m| m.mention_total_limit).unwrap_or(0)
                                        ),
                                        4 => "profanity preset".to_string(),
                                        _ => String::new(),
                                    };
                                    (rule.id, rule.name.clone(), rule.trigger_type, rule.enabled, format!("{type_label} · {detail}"))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if settings.automod_loading {
                        paint.text_top(content.x + 4.0, y, "Loading...", 12.0, self.theme.text_muted, false);
                        y += 22.0;
                    } else if rules.is_empty() {
                        paint.text_top(content.x + 4.0, y, "No AutoMod rules.", 12.0, self.theme.text_muted, false);
                        y += 22.0;
                    }
                    for (rule_id, name, _trigger, enabled, sub) in &rules {
                        let row = Rect::new(content.x, y, content.w, 44.0);
                        y += 46.0;
                        max_y = max_y.max(row.bottom());
                        if row.bottom() < content.y || row.y > content.bottom() {
                            continue;
                        }
                        if hovered(self.mouse, row) {
                            paint.rounded(row, 5.0, self.theme.background_hover);
                        }
                        let dot = if *enabled { self.theme.success } else { self.theme.text_muted };
                        paint.circle(Vec2::new(row.x + 14.0, row.y + 22.0), 5.0, dot);
                        let name_color = if *enabled { self.theme.text_normal } else { self.theme.text_muted };
                        paint.text_clipped(row.x + 28.0, row.y + 7.0, name, 13.0, name_color, false, row.w - 180.0);
                        paint.text_clipped(row.x + 28.0, row.y + 26.0, &sub, 11.0, self.theme.text_muted, false, row.w - 180.0);
                        if moderator {
                            let delete = Rect::new(row.right() - 84.0, row.y + 8.0, 76.0, 28.0);
                            paint.rounded(delete, 6.0, self.theme.background_selected);
                            paint.centered_text(delete.x + delete.w / 2.0, delete.y + 19.0, "Delete", 12.0, self.theme.danger, true);
                            self.hit.server_settings_rows.push((ServerSettingsAction::DeleteAutoModRule(*rule_id), delete));
                        }
                    }
                }
            }
        }

        paint.clip = old_clip;
        max_y = max_y.max(y);
        if let Some(open) = &mut self.server_settings {
            open.max_scroll = (max_y + open.scroll - content.bottom() + 8.0).max(0.0);
            open.scroll = open.scroll.clamp(0.0, open.max_scroll);
        }
    }

    /// Right-click menu for messages, users, channels and servers.
    fn draw_context_menu(&mut self, paint: &mut Paint, screen: Rect) {
        let Some(menu) = self.context_menu.clone() else { return };
        const ENTRY_H: f32 = 30.0;
        const SLIDER_H: f32 = 52.0;
        let entry_h = |entry: &crate::app::ContextEntry| match entry.action {
            crate::app::ContextAction::UserVolume(_) => SLIDER_H,
            _ => ENTRY_H,
        };
        let width = 216.0;
        let height: f32 = menu.entries.iter().map(|e| entry_h(e)).sum::<f32>() + 8.0;
        let x = menu.x.min(screen.right() - width - 8.0).max(8.0);
        let y = menu.y.min(screen.bottom() - height - 8.0).max(8.0);
        let panel = Rect::new(x, y, width, height);
        paint.rounded(panel, 8.0, self.theme.background_secondary);
        paint.bordered(panel, 8.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.context_rows.clear();
        let mut row_y = y + 4.0;
        self.hit.context_slider = None;
        for (index, entry) in menu.entries.iter().enumerate() {
            let h = entry_h(entry);
            let row = Rect::new(x + 4.0, row_y, width - 8.0, h);
            if hovered(self.mouse, row) {
                paint.rounded(row, 5.0, self.theme.background_hover);
            }
            let color = if entry.danger { self.theme.danger } else { self.theme.text_normal };
            if let Some(crate::app::ContextAction::UserVolume(user)) = Some(&entry.action) {
                let vol = self.user_volume(*user);
                if let Some(glyph) = context_icon(entry.icon) {
                    icon(paint, Rect::new(row.x + 6.0, row.y, 22.0, 22.0), glyph, 14.0, color);
                }
                paint.text_in(
                    Rect::new(row.x + 34.0, row.y, row.w - 80.0, 22.0),
                    &entry.label,
                    12.0,
                    color,
                    false,
                    row.w - 80.0,
                );
                paint.text_top(row.right() - 44.0, row.y + 5.0, &format!("{}%", (vol * 100.0).round() as u32), 10.0, self.theme.text_muted, false);
                let track = Rect::new(row.x + 14.0, row.y + 36.0, row.w - 28.0, 6.0);
                paint.rounded(track, 3.0, with_alpha(self.theme.text_muted, 0.4));
                let frac = (vol / 2.0).clamp(0.0, 1.0);
                if frac > 0.0 {
                    paint.rounded(Rect::new(track.x, track.y, track.w * frac, track.h), 3.0, self.theme.accent);
                }
                let knob = Vec2::new(track.x + track.w * frac, track.y + 3.0);
                paint.circle(knob, 6.0, [1.0; 4]);
                self.hit.context_slider = Some((*user, Rect::new(track.x, row.y + 26.0, track.w, 24.0)));
            } else {
                if let Some(glyph) = context_icon(entry.icon) {
                    icon(paint, Rect::new(row.x + 6.0, row.y, 22.0, row.h), glyph, 14.0, color);
                }
                paint.text_in(
                    Rect::new(row.x + 34.0, row.y, row.w - 40.0, row.h),
                    &entry.label,
                    12.0,
                    color,
                    false,
                    row.w - 40.0,
                );
            }
            self.hit.context_rows.push((index, row));
            row_y += h;
        }
    }

    /// Screen-share source chooser: the screen and each visible window.
    fn draw_screen_picker(&mut self, paint: &mut Paint, screen: Rect) {
        let Some(sources) = self.screen_picker.clone() else { return };
        paint.rect(screen, [0.0, 0.0, 0.0, 0.6]);
        let panel_h = 92.0 + (sources.len() as f32 + 1.0) * 30.0;
        let panel = Rect::new(
            screen.x + (screen.w - 480.0) / 2.0,
            screen.y + ((screen.h - panel_h) / 2.0).max(12.0),
            480.0,
            panel_h,
        );
        paint.rounded(panel, 10.0, self.theme.background_secondary);
        paint.text_top(panel.x + 16.0, panel.y + 14.0, "Share your screen", 15.0, self.theme.text_bright, false);
        let close = Rect::new(panel.right() - 34.0, panel.y + 10.0, 24.0, 24.0);
        paint.rounded(close, 4.0, self.theme.background_hover);
        icon(paint, close, ICON_CLOSE, 14.0, self.theme.text_muted);
        self.hit.screen_picker_close = close;
        self.hit.screen_picker_panel = panel;
        self.hit.screen_picker_rows.clear();
        let mut y = panel.y + 44.0;
        // The portal row opens the compositor's own picker (PipeWire).
        let portal_row = Rect::new(panel.x + 10.0, y, panel.w - 20.0, 26.0);
        if hovered(self.mouse, portal_row) {
            paint.rounded(portal_row, 5.0, self.theme.background_hover);
        }
        paint.text_in(
            Rect::new(portal_row.x + 10.0, portal_row.y, portal_row.w - 140.0, portal_row.h),
            "System picker (PipeWire)",
            12.0,
            self.theme.text_normal,
            false,
            portal_row.w - 140.0,
        );
        paint.text_in(
            Rect::new(portal_row.right() - 120.0, portal_row.y, 110.0, portal_row.h),
            "monitor / window",
            10.0,
            self.theme.text_muted,
            false,
            110.0,
        );
        self.hit.screen_picker_portal = portal_row;
        y += 30.0;
        // Frame rate selector (applies to both capture paths).
        paint.text_top(panel.x + 20.0, y + 5.0, "Frame rate", 11.0, self.theme.text_muted, false);
        for (fps, label, xoff) in [(30u32, "30 FPS", 0.0f32), (60u32, "60 FPS", 74.0f32)] {
            let btn = Rect::new(panel.x + 90.0 + xoff, y, 66.0, 24.0);
            let selected = self.config.share_fps == fps;
            paint.rounded(
                btn,
                6.0,
                if selected {
                    self.theme.accent
                } else if hovered(self.mouse, btn) {
                    self.theme.background_hover
                } else {
                    self.theme.background_selected
                },
            );
            paint.centered_text(btn.x + btn.w / 2.0, btn.y + 7.0, label, 11.0, if selected { [1.0; 4] } else { self.theme.text_normal }, true);
        }
        self.hit.share_fps30 = Rect::new(panel.x + 90.0, y, 66.0, 24.0);
        self.hit.share_fps60 = Rect::new(panel.x + 164.0, y, 66.0, 24.0);
        y += 36.0;
        for (index, source) in sources.iter().enumerate() {
            let row = Rect::new(panel.x + 10.0, y, panel.w - 20.0, 26.0);
            if hovered(self.mouse, row) {
                paint.rounded(row, 5.0, self.theme.background_hover);
            }
            paint.text_in(
                Rect::new(row.x + 10.0, row.y, row.w - 140.0, row.h),
                &source.name,
                12.0,
                self.theme.text_normal,
                false,
                row.w - 140.0,
            );
            paint.text_in(
                Rect::new(row.right() - 120.0, row.y, 110.0, row.h),
                &format!("{}x{}", source.width, source.height),
                10.0,
                self.theme.text_muted,
                false,
                110.0,
            );
            self.hit.screen_picker_rows.push((index, row));
            y += 30.0;
        }
    }

    /// Picture-in-picture tiles for live video from call participants.
    /// Participants already shown on the call stage are skipped here so
    /// their video is not drawn twice.
    fn draw_voice_video(&mut self, paint: &mut Paint, area: Rect) {
        if self.voice_video.is_empty() {
            return;
        }
        let on_stage = match self.active_channel {
            Some(channel_id)
                if self.voice_channel == Some(channel_id)
                    && self
                        .state
                        .channel(channel_id)
                        .map(|c| c.is_dm() || c.is_voice_like())
                        .unwrap_or(false) =>
            {
                self.voice_participants(channel_id).iter().map(|(id, ..)| *id).collect::<std::collections::HashSet<_>>()
            }
            _ => std::collections::HashSet::new(),
        };
        let mut tiles: Vec<(u64, crate::app::VoiceVideo)> = self
            .voice_video
            .iter()
            .filter(|(user, _)| !on_stage.contains(user))
            .map(|(user, video)| (*user, video.clone()))
            .collect();
        tiles.sort_by_key(|(user, _)| *user);
        let mut bottom = area.bottom() - 10.0;
        for (user_id, video) in tiles {
            let scale = (220.0 / video.frame.width.max(1) as f32)
                .min(124.0 / video.frame.height.max(1) as f32);
            let w = video.frame.width as f32 * scale;
            let h = video.frame.height as f32 * scale;
            let rect = Rect::new(area.right() - w - 12.0, bottom - h, w, h);
            bottom = rect.y - 8.0;
            paint.image_frame(
                video.texture_id,
                rect,
                video.frame.width,
                video.frame.height,
                video.frame.rgba,
                [1.0; 4],
                8.0,
                video.frame.generation,
            );
            let name = self
                .state
                .user(user_id)
                .map(|user| user.display_name().to_string())
                .unwrap_or_default();
            if !name.is_empty() {
                let chip = Rect::new(rect.x + 6.0, rect.bottom() - 20.0, (name.len() as f32 * 6.6 + 12.0).min(rect.w - 12.0), 15.0);
                paint.rounded(chip, 4.0, [0.0, 0.0, 0.0, 0.65]);
                paint.text_in(chip, &name, 10.0, [1.0; 4], false, chip.w);
            }
        }
    }

    /// Call stage under the header. While viewing the DM the call is in,
    /// this is the full stage from real Discord: black panel, participant
    /// avatars/video tiles with speaking rings and mute badges, and a
    /// centered control bar. From anywhere else it is the compact bar.
    /// Returns the space it occupies so messages start below it.
    fn draw_call_bar(&mut self, paint: &mut Paint, chat: Rect) -> f32 {
        let incoming = self.incoming_caller();
        let active_call = self.voice_channel.filter(|id| {
            self.state.channel(*id).map(|channel| channel.is_dm()).unwrap_or(false)
        });
        if incoming.is_none() && active_call.is_none() {
            return 0.0;
        }
        let viewing_call = active_call.is_some() && active_call == self.active_channel;
        let viewing_incoming = incoming.is_some()
            && self.call.as_ref().map(|call| call.channel_id) == self.active_channel;
        if viewing_call || viewing_incoming {
            return self.draw_call_stage(paint, chat, incoming, active_call);
        }
        // Compact bar: the call is in another DM than the one on screen.
        let bar = Rect::new(chat.x + 12.0, chat.y + HEADER_H + 6.0, chat.w - 24.0, 38.0);
        paint.rounded(bar, 8.0, self.theme.background_secondary);
        if let Some(caller) = incoming {
            paint.text_in(
                Rect::new(bar.x + 12.0, bar.y, bar.w - 180.0, bar.h),
                &format!("{} is calling", caller.display_name()),
                13.0,
                self.theme.text_bright,
                false,
                bar.w - 180.0,
            );
            let accept = Rect::new(bar.right() - 150.0, bar.y + 6.0, 64.0, 26.0);
            let decline = Rect::new(bar.right() - 78.0, bar.y + 6.0, 64.0, 26.0);
            paint.rounded(accept, 6.0, self.theme.success);
            paint.rounded(decline, 6.0, self.theme.danger);
            icon(paint, accept, ICON_CALL, 15.0, [1.0; 4]);
            icon(paint, decline, ICON_CALL_END, 15.0, [1.0; 4]);
            self.hit.call_accept = accept;
            self.hit.call_decline = decline;
        } else if let Some(channel) = active_call {
            let name = self.state.channel_name(channel);
            let participants = self
                .call
                .as_ref()
                .filter(|call| call.channel_id == channel)
                .map(|call| call.voice_states.len())
                .unwrap_or(0);
            let label = if participants > 1 {
                format!("In call - {name} ({participants})")
            } else {
                format!("In call - {name}")
            };
            paint.text_in(
                Rect::new(bar.x + 12.0, bar.y, bar.w - 70.0, bar.h),
                &label,
                13.0,
                self.theme.success,
                false,
                bar.w - 70.0,
            );
            let hangup = Rect::new(bar.right() - 46.0, bar.y + 6.0, 34.0, 26.0);
            paint.rounded(hangup, 6.0, self.theme.danger);
            icon(paint, hangup, ICON_CALL_END, 15.0, [1.0; 4]);
            self.hit.call_hangup = hangup;
        }
        50.0
    }

    /// Forum channel view: the post list, plus an inline create-post
    /// composer (title field + message box) when composing.
    fn draw_forum_view(&mut self, paint: &mut Paint, chat: Rect) {
        let Some(forum_id) = self.active_channel else { return };
        let panel = Rect::new(
            chat.x + FRAME_GAP,
            chat.y + HEADER_H + FRAME_GAP,
            chat.w - FRAME_GAP * 2.0,
            chat.h - HEADER_H - FRAME_GAP * 2.0,
        );
        paint.rounded(panel, PANEL_RADIUS, self.theme.background_primary);

        // Snapshot post data first: drawing takes &mut self.
        #[allow(clippy::type_complexity)]
        let posts: Vec<(Snowflake, String, Option<Snowflake>, u32, bool, Option<Snowflake>, String, String)> = self
            .state
            .forum_posts(forum_id)
            .iter()
            .map(|post| {
                let tags = post
                    .applied_tags
                    .iter()
                    .filter_map(|tag_id| {
                        self.state
                            .channel(forum_id)
                            .and_then(|forum| forum.available_tags.iter().find(|t| t.id == *tag_id))
                            .map(|t| t.name.clone())
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let snippet = self
                    .state
                    .messages(post.id)
                    .next()
                    .map(|m| {
                        let line = m.content.lines().next().unwrap_or("");
                        truncate_width(&display_text(line), 220.0, SMALL_FONT, false)
                    })
                    .unwrap_or_default();
                (
                    post.id,
                    post.name.clone().unwrap_or_default(),
                    post.owner_id,
                    post.message_count.unwrap_or(0),
                    post.thread_metadata.as_ref().map(|t| t.locked).unwrap_or(false),
                    post.last_message_id,
                    snippet,
                    tags,
                )
            })
            .collect();

        paint.text_top(
            panel.x + 16.0,
            panel.y + 14.0,
            &format!("{} posts", posts.len()),
            13.0,
            self.theme.text_muted,
            false,
        );
        if !self.forum_create {
            let btn = Rect::new(panel.right() - 128.0, panel.y + 8.0, 112.0, 32.0);
            paint.rounded(btn, 8.0, self.theme.accent);
            if hovered(self.mouse, btn) {
                paint.rounded(btn, 8.0, self.theme.background_hover);
            }
            paint.centered_text(btn.x + btn.w / 2.0, btn.y + 18.0, "Create Post", 13.0, [1.0; 4], true);
            self.hit.forum_create_button = btn;
        }

        let forum_tags = if self.forum_create { self.forum_visible_tags(forum_id) } else { Vec::new() };
        let compose_h = if self.forum_create && !forum_tags.is_empty() { 124.0 + 40.0 } else { 124.0 };
        let list_bottom = if self.forum_create { panel.bottom() - compose_h } else { panel.bottom() - 8.0 };
        let mut y = panel.y + 48.0;
        if posts.is_empty() && !self.forum_create {
            paint.text_top(panel.x + 16.0, y + 8.0, "No posts yet - create the first one.", 13.0, self.theme.text_muted, false);
        }
        for (post_id, name, owner_id, count, locked, last_id, snippet, tags) in &posts {
            let row = Rect::new(panel.x + 8.0, y, panel.w - 16.0, 58.0);
            if row.bottom() > list_bottom {
                break;
            }
            if hovered(self.mouse, row) {
                paint.rounded(row, 6.0, self.theme.background_hover);
            }
            let avatar_rect = Rect::new(row.x + 10.0, row.y + 11.0, 36.0, 36.0);
            let avatar_url = owner_id
                .and_then(|id| self.state.user(id))
                .and_then(|user| crate::media::avatar_url(user, 64));
            let center = Vec2::new(avatar_rect.x + 18.0, avatar_rect.y + 18.0);
            if !self.try_draw_avatar_image(paint, avatar_rect, avatar_url, 18.0) {
                paint.circle(center, 18.0, avatar_color(owner_id.unwrap_or(0)));
                paint.centered_text(center.x, center.y + 4.0, "?", 13.0, [1.0; 4], false);
            }
            let unread = match (self.state.last_read(*post_id), last_id) {
                (Some(read), Some(last)) => *last > read,
                _ => false,
            };
            let text_x = row.x + 58.0;
            paint.text_clipped(
                text_x,
                row.y + 14.0,
                name,
                15.0,
                if unread { self.theme.text_bright } else { self.theme.text_normal },
                unread,
                row.right() - text_x - 12.0,
            );
            let author = owner_id.map(|id| self.state.user_name(id)).unwrap_or_else(|| "unknown".into());
            let mut sub = format!("{author} - {count} messages");
            if *locked {
                sub.push_str(" - Locked");
            }
            if !tags.is_empty() {
                sub.push_str(&format!(" - {tags}"));
            }
            if !snippet.is_empty() {
                sub.push_str(&format!(" - {snippet}"));
            }
            paint.text_clipped(text_x, row.y + 36.0, &sub, SMALL_FONT, self.theme.text_muted, false, row.right() - text_x - 12.0);
            self.hit.forum_post_rows.push((*post_id, row));
            y += 62.0;
        }

        if self.forum_create {
            let title_field = Rect::new(panel.x + 16.0, panel.bottom() - compose_h, panel.w - 32.0, 38.0);
            if !forum_tags.is_empty() {
                let cy = title_field.y - 40.0;
                let mut cx = panel.x + 16.0;
                for tag in &forum_tags {
                    let mut chip_w = text_width(&tag.name, 12.0, true) + 20.0;
                    if tag.emoji_id.is_some() || tag.emoji_name.is_some() {
                        chip_w += 18.0;
                    }
                    if cx + chip_w > panel.right() - 16.0 {
                        break;
                    }
                    let rect = Rect::new(cx, cy, chip_w, 28.0);
                    let selected = self.forum_tags.contains(&tag.id);
                    paint.rounded(rect, 14.0, if selected { with_alpha(self.theme.accent, 0.35) } else { self.theme.background_secondary });
                    paint.bordered(rect, 14.0, [0.0; 4], 1.0, if selected { self.theme.accent } else { with_alpha(self.theme.border, 0.9) });
                    let mut lx = rect.x + 10.0;
                    if let Some(emoji_id) = tag.emoji_id {
                        let url = crate::media::custom_emoji_url(emoji_id, false);
                        let id = crate::media::url_id(&url);
                        self.media.request(id, url, 36);
                        if let Some(image) = self.media.get(id) {
                            paint.image(id, Rect::new(lx, rect.y + 6.0, 16.0, 16.0), image.width, image.height, image.rgba.clone(), [1.0; 4], 0.0);
                        }
                        lx += 18.0;
                    } else if let Some(emoji_name) = &tag.emoji_name {
                        paint.text_top(lx, rect.y + 7.0, emoji_name, 12.0, self.theme.text_normal, false);
                        lx += text_width(emoji_name, 12.0, false) + 4.0;
                    }
                    paint.text_clipped(lx, rect.y + 8.0, &tag.name, 12.0, if selected { self.theme.text_bright } else { self.theme.text_muted }, true, rect.right() - lx - 8.0);
                    self.hit.forum_tag_chips.push((tag.id, rect));
                    cx += chip_w + 8.0;
                }
            }
            paint.rounded(
                title_field,
                8.0,
                if self.forum_title_focus {
                    self.theme.background_input
                } else {
                    with_alpha(self.theme.background_input, 0.7)
                },
            );
            let shown = display_text(&self.forum_title.text);
            if shown.is_empty() {
                paint.text_top(title_field.x + 12.0, title_field.y + 12.0, "Post title", 14.0, self.theme.text_muted, false);
            } else {
                paint.text_clipped(title_field.x + 12.0, title_field.y + 12.0, &shown, 14.0, self.theme.text_bright, false, title_field.w - 24.0);
                if self.forum_title_focus {
                    let before: String = shown.chars().take(self.forum_title.cursor).collect();
                    let cx = title_field.x + 12.0 + text_width(&before, 14.0, false);
                    paint.rounded(Rect::new(cx, title_field.y + 9.0, 2.0, 20.0), 1.0, self.theme.accent);
                }
            }
            self.hit.forum_title_field = title_field;

            let inner_width = panel.w - 32.0 - 48.0;
            let display_composer = display_text(&self.composer.text);
            let lines = wrap_text(&display_composer, inner_width, MSG_FONT, false).len().clamp(1, 3) as f32;
            let composer_h = (12.0 + lines * MSG_LINE_H + 10.0).max(46.0).min(compose_h - 46.0);
            let composer = Rect::new(panel.x + 16.0, title_field.bottom() + 8.0, panel.w - 32.0, composer_h);
            self.hit.composer = composer;
            self.draw_composer(paint, composer, inner_width, 0.0);
            self.draw_mentions(paint, composer);
        self.draw_slashes(paint, composer);
        }
    }

    /// Poll creation panel above the composer: question, up to four
    /// answers, and the multiple-choice toggle.
    fn draw_poll_compose(&mut self, paint: &mut Paint, panel: Rect) {
        paint.rounded(panel, 8.0, self.theme.background_secondary);
        paint.bordered(panel, 8.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        paint.text_top(panel.x + 12.0, panel.y + 10.0, "Create a poll", 13.0, self.theme.text_bright, true);
        paint.text_top(panel.right() - 190.0, panel.y + 12.0, "Enter: next / send • Esc: cancel", 10.0, self.theme.text_muted, false);

        let field = |paint: &mut Paint, rect: Rect, value: &str, cursor: usize, focused: bool, placeholder: &str| {
            paint.rounded(rect, 6.0, self.theme.background_input);
            paint.bordered(rect, 6.0, [0.0; 4], 1.0, if focused { self.theme.accent } else { with_alpha(self.theme.border, 0.8) });
            let shown = display_text(value);
            if shown.is_empty() {
                paint.text_top(rect.x + 10.0, rect.y + 10.0, placeholder, 12.0, self.theme.text_muted, false);
            } else {
                paint.text_clipped(rect.x + 10.0, rect.y + 10.0, &shown, 12.0, self.theme.text_normal, false, rect.w - 20.0);
                if focused {
                    let before: String = shown.chars().take(cursor).collect();
                    let cx = rect.x + 10.0 + text_width(&before, 12.0, false);
                    paint.rounded(Rect::new(cx, rect.y + 9.0, 2.0, 18.0), 1.0, self.theme.accent);
                }
            }
        };

        let mut y = panel.y + 34.0;
        let qrect = Rect::new(panel.x + 12.0, y, panel.w - 24.0, 34.0);
        field(paint, qrect, &self.poll_question.text, self.poll_question.cursor, self.poll_focus == 1, "Question");
        self.hit.poll_question_field = qrect;
        y += 40.0;
        self.hit.poll_answer_fields.clear();
        for i in 0..4 {
            let arect = Rect::new(panel.x + 12.0, y, panel.w - 24.0, 34.0);
            let placeholder = if i < 2 { format!("Answer {} (required)", i + 1) } else { format!("Answer {} (optional)", i + 1) };
            let input = &self.poll_answers[i];
            field(paint, arect, &input.text, input.cursor, self.poll_focus == (i as u8 + 2), &placeholder);
            self.hit.poll_answer_fields.push(arect);
            y += 40.0;
        }
        let multi_row = Rect::new(panel.x + 12.0, y + 2.0, 280.0, 24.0);
        let mbox = Rect::new(multi_row.x, multi_row.y + 3.0, 18.0, 18.0);
        paint.rounded(mbox, 4.0, if self.poll_multiselect { self.theme.accent } else { self.theme.background_tertiary });
        paint.bordered(mbox, 4.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        if self.poll_multiselect {
            icon(paint, mbox, ICON_CHECK, 12.0, [1.0; 4]);
        }
        paint.text_top(mbox.right() + 8.0, multi_row.y + 5.0, "Allow multiple answers", 12.0, self.theme.text_normal, false);
        self.hit.poll_multi_toggle = multi_row;
    }

    /// Full-height voice channel view: the stage fills the chat column
    /// while connected; otherwise a join invitation.
    fn draw_voice_view(&mut self, paint: &mut Paint, chat: Rect) {
        let Some(channel_id) = self.active_channel else { return };
        let panel = Rect::new(
            chat.x + FRAME_GAP,
            chat.y + HEADER_H + FRAME_GAP,
            chat.w - FRAME_GAP * 2.0,
            chat.h - HEADER_H - FRAME_GAP * 2.0,
        );
        if self.voice_channel == Some(channel_id) {
            paint.rounded(panel, PANEL_RADIUS, [0.0, 0.0, 0.0, 1.0]);
            self.draw_stage_contents(paint, panel, channel_id);
            return;
        }
        paint.rounded(panel, PANEL_RADIUS, self.theme.background_primary);
        let cx = panel.x + panel.w / 2.0;
        let cy = panel.y + panel.h / 2.0;
        icon(paint, Rect::new(cx - 24.0, cy - 74.0, 48.0, 48.0), ICON_VOLUME, 40.0, self.theme.text_muted);
        let name = self.state.channel_name(channel_id);
        paint.centered_text(cx, cy - 8.0, &name, 18.0, self.theme.text_bright, true);
        paint.centered_text(cx, cy + 16.0, "You are not connected to this voice channel", 13.0, self.theme.text_muted, false);
        let join = Rect::new(cx - 75.0, cy + 36.0, 150.0, 38.0);
        paint.rounded(join, 8.0, self.theme.accent);
        if hovered(self.mouse, join) {
            paint.rounded(join, 8.0, self.theme.background_hover);
        }
        paint.centered_text(cx, cy + 55.0, "Join Voice", 14.0, [1.0; 4], true);
        self.hit.voice_join = join;
    }

    /// Full-width black stage panel for the DM call being viewed.
    fn draw_call_stage(
        &mut self,
        paint: &mut Paint,
        chat: Rect,
        incoming: Option<wcord_core::discord::model::User>,
        active_call: Option<Snowflake>,
    ) -> f32 {
        let ringing = incoming.is_some() && active_call.is_none();
        let stage_h = if ringing {
            148.0
        } else if chat.h < 520.0 {
            176.0
        } else {
            220.0
        };
        let panel = Rect::new(
            chat.x + FRAME_GAP,
            chat.y + HEADER_H + FRAME_GAP,
            chat.w - FRAME_GAP * 2.0,
            stage_h,
        );
        paint.rounded(panel, PANEL_RADIUS, [0.0, 0.0, 0.0, 1.0]);

        if ringing {
            let caller = incoming.unwrap();
            let d = 72.0;
            let avatar_rect = Rect::new(panel.x + 24.0, panel.y + (stage_h - d) / 2.0, d, d);
            let center = Vec2::new(avatar_rect.x + d / 2.0, avatar_rect.y + d / 2.0);
            let url = crate::media::avatar_url(&caller, 128);
            if !self.try_draw_avatar_image(paint, avatar_rect, url, d / 2.0) {
                paint.circle(center, d / 2.0, avatar_color(caller.id));
                paint.centered_text(center.x, center.y - 10.0, &caller.initials(), 22.0, [1.0; 4], false);
            }
            let text_x = avatar_rect.right() + 20.0;
            paint.text_clipped(
                text_x,
                panel.y + stage_h / 2.0 - 24.0,
                &format!("{} is calling", caller.display_name()),
                17.0,
                [1.0; 4],
                true,
                panel.right() - text_x - 190.0,
            );
            paint.text_clipped(
                text_x,
                panel.y + stage_h / 2.0 + 4.0,
                "Answer to join the voice call",
                12.0,
                self.theme.text_muted,
                false,
                panel.right() - text_x - 190.0,
            );
            let accept = Rect::new(panel.right() - 176.0, panel.y + stage_h / 2.0 - 19.0, 80.0, 38.0);
            let decline = Rect::new(accept.right() + 8.0, accept.y, 80.0, 38.0);
            paint.rounded(accept, 8.0, self.theme.success);
            paint.rounded(decline, 8.0, self.theme.danger);
            icon(paint, accept, ICON_CALL, 18.0, [1.0; 4]);
            icon(paint, decline, ICON_CALL_END, 18.0, [1.0; 4]);
            self.hit.call_accept = accept;
            self.hit.call_decline = decline;
            return stage_h + FRAME_GAP * 2.0;
        }

        let channel = active_call.unwrap();
        self.draw_stage_contents(paint, panel, channel);
        stage_h + FRAME_GAP * 2.0
    }

    /// Header, participant row and control bar inside a stage panel.
    /// Shared by the DM call stage and the guild voice channel view;
    /// taller panels get larger tiles.
    fn draw_stage_contents(&mut self, paint: &mut Paint, panel: Rect, channel: Snowflake) {
        let mouse = self.mouse;
        let name = self.state.channel_name(channel);
        // Header row: partner name, then the call state in green.
        paint.text_in(
            Rect::new(panel.x + 16.0, panel.y + 2.0, panel.w * 0.45, 36.0),
            &name,
            14.0,
            [1.0; 4],
            true,
            panel.w * 0.45,
        );
        let state_x = panel.x + 16.0 + text_width(&name, 14.0, true).min(panel.w * 0.45) + 14.0;
        icon(paint, Rect::new(state_x, panel.y + 11.0, 16.0, 16.0), ICON_CALL, 13.0, self.theme.success);
        let state = if self.voice_connected { "In a call" } else { "Connecting..." };
        paint.text_top(state_x + 20.0, panel.y + 11.0, state, 12.0, self.theme.success, false);

        // Stage channels: topic text by the header state, and for
        // moderators a Start/End stage button at the top right.
        let is_stage = self.state.channel(channel).map(|c| c.kind == wcord_core::discord::model::CHANNEL_STAGE).unwrap_or(false);
        if is_stage {
            let moderator = self
                .state
                .channel(channel)
                .and_then(|c| c.guild_id)
                .map(|g| self.can_moderate_stage(g))
                .unwrap_or(false);
            let instance = self
                .stage_instance
                .as_ref()
                .filter(|(ch, _, _)| *ch == channel)
                .cloned();
            if let Some((_, _, topic)) = &instance {
                if !topic.is_empty() {
                    let topic_x = state_x + 20.0 + text_width(state, 12.0, false) + 10.0;
                    let reserve = if moderator { 206.0 } else { 16.0 };
                    paint.text_clipped(topic_x, panel.y + 11.0, topic, 12.0, self.theme.text_muted, false, (panel.right() - topic_x - reserve).max(40.0));
                }
            }
            if moderator {
                if instance.is_some() {
                    let end = Rect::new(panel.right() - 104.0, panel.y + 8.0, 92.0, 28.0);
                    paint.rounded(end, 6.0, with_alpha(self.theme.danger, 0.85));
                    paint.centered_text(end.x + end.w / 2.0, end.y + 19.0, "End stage", 11.0, [1.0; 4], true);
                    self.hit.stage_end = end;
                    let edit = Rect::new(panel.right() - 200.0, panel.y + 8.0, 88.0, 28.0);
                    paint.rounded(edit, 6.0, self.theme.background_hover);
                    paint.bordered(edit, 6.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
                    paint.centered_text(edit.x + edit.w / 2.0, edit.y + 19.0, "Edit topic", 11.0, self.theme.text_normal, true);
                    self.hit.stage_edit_topic = edit;
                } else {
                    let start = Rect::new(panel.right() - 104.0, panel.y + 8.0, 92.0, 28.0);
                    paint.rounded(start, 6.0, self.theme.accent);
                    paint.centered_text(start.x + start.w / 2.0, start.y + 19.0, "Start stage", 11.0, [1.0; 4], true);
                    self.hit.stage_start = start;
                }
            }
        }

        // Participants: video tiles for people on camera/sharing, big
        // avatar circles for everyone else, centered as a row.
        let controls_y = panel.bottom() - 52.0;
        let area = Rect::new(panel.x + 16.0, panel.y + 40.0, panel.w - 32.0, controls_y - 8.0 - (panel.y + 40.0));
        let participants = self.voice_participants(channel);
        if participants.is_empty() {
            paint.centered_text(
                panel.x + panel.w / 2.0,
                panel.y + panel.h / 2.0 + 4.0,
                "Connecting...",
                14.0,
                self.theme.text_muted,
                false,
            );
        } else {
            #[allow(clippy::type_complexity)]
            let mut items: Vec<(Snowflake, String, String, bool, bool, Option<crate::app::VoiceVideo>, f32, f32)> = Vec::new();
            for (user_id, uname, initials, mute, deaf) in &participants {
                match self.voice_video.get(user_id).cloned() {
                    Some(video) => {
                        let fw = video.frame.width.max(1) as f32;
                        let fh = video.frame.height.max(1) as f32;
                        let max_h = if panel.h > 300.0 { (area.h - 8.0).min(360.0) } else { 136.0 };
                        let h = (area.h - 8.0).min(max_h).max(40.0);
                        let w = (h * fw / fh).min(320.0);
                        items.push((*user_id, uname.clone(), initials.clone(), *mute, *deaf, Some(video), w, w * fh / fw));
                    }
                    None => {
                        let cap: f32 = if panel.h > 300.0 { 160.0 } else { 76.0 };
                        let d = cap.min(area.h - 8.0).max(40.0);
                        items.push((*user_id, uname.clone(), initials.clone(), *mute, *deaf, None, d, d));
                    }
                }
            }
            // Pack tiles into centered rows (a grid in busy voice
            // channels), then shrink uniformly only if the whole grid
            // still does not fit the stage.
            let gap = 16.0;
            let mut rows: Vec<Vec<usize>> = Vec::new();
            let mut row_w = 0.0f32;
            for (i, item) in items.iter().enumerate() {
                let add = if row_w > 0.0 { gap + item.6 } else { item.6 };
                if row_w > 0.0 && row_w + add > area.w {
                    rows.push(Vec::new());
                    row_w = 0.0;
                }
                if rows.is_empty() {
                    rows.push(Vec::new());
                }
                if row_w > 0.0 {
                    row_w += gap;
                }
                row_w += item.6;
                rows.last_mut().unwrap().push(i);
            }
            let row_gaps = gap * (rows.len().saturating_sub(1)) as f32;
            let grid_h: f32 = rows
                .iter()
                .map(|row| row.iter().map(|&i| items[i].7).fold(0.0f32, f32::max))
                .sum::<f32>()
                + row_gaps * 0.75;
            let mut scale = 1.0f32;
            if grid_h > area.h {
                scale = scale.min(area.h / grid_h);
            }
            for row in &rows {
                let w: f32 = row.iter().map(|&i| items[i].6).sum::<f32>() + gap * (row.len().saturating_sub(1)) as f32;
                if w * scale > area.w {
                    scale = scale.min(area.w / w);
                }
            }
            let mut rects: Vec<Rect> = vec![Rect::default(); items.len()];
            let total_h = grid_h * scale;
            let mut y = area.y + ((area.h - total_h) / 2.0).max(0.0);
            for row in &rows {
                let row_h = row.iter().map(|&i| items[i].7).fold(0.0f32, f32::max) * scale;
                let row_w: f32 =
                    (row.iter().map(|&i| items[i].6).sum::<f32>() + gap * (row.len().saturating_sub(1)) as f32) * scale;
                let mut x = area.x + ((area.w - row_w) / 2.0).max(0.0);
                for &i in row {
                    let (w, h) = (items[i].6 * scale, items[i].7 * scale);
                    rects[i] = Rect::new(x, y + (row_h - h) / 2.0, w, h);
                    x += w + gap * scale;
                }
                y += row_h + gap * 0.75 * scale;
            }
            for ((user_id, uname, initials, mute, deaf, video, _, _), rect) in items.iter().zip(rects.iter().copied()) {
                let (w, h) = (rect.w, rect.h);
                if let Some(video) = video {
                    paint.image_frame(
                        video.texture_id,
                        rect,
                        video.frame.width,
                        video.frame.height,
                        video.frame.rgba.clone(),
                        [1.0; 4],
                        8.0,
                        video.frame.generation,
                    );
                    if self.is_speaking(*user_id) {
                        paint.bordered(rect, 8.0, [0.0, 0.0, 0.0, 0.0], 2.0, self.theme.success);
                    }
                    if !uname.is_empty() && w > 70.0 {
                        let requested = self
                            .state
                            .channel(channel)
                            .and_then(|c| c.guild_id)
                            .and_then(|gid| self.state.guilds.get(&gid))
                            .and_then(|g| g.voice_states.iter().find(|v| v.user_id == *user_id))
                            .map(|v| v.request_to_speak_timestamp.is_some())
                            .unwrap_or(false);
                        let label = if requested { format!("{uname} - requested") } else { uname.clone() };
                        let chip = Rect::new(rect.x + 6.0, rect.bottom() - 20.0, (label.len() as f32 * 6.6 + 12.0).min(rect.w - 12.0), 15.0);
                        paint.rounded(chip, 4.0, [0.0, 0.0, 0.0, 0.65]);
                        paint.text_in(chip, &label, 10.0, [1.0; 4], false, chip.w);
                    }
                } else {
                    let center = Vec2::new(rect.x + w / 2.0, rect.y + h / 2.0);
                    if self.is_speaking(*user_id) {
                        paint.circle(center, w / 2.0 + 3.0, self.theme.success);
                    }
                    let url = self
                        .state
                        .user(*user_id)
                        .and_then(|user| crate::media::avatar_url(user, 128));
                    if !self.try_draw_avatar_image(paint, rect, url, w / 2.0) {
                        paint.circle(center, w / 2.0, avatar_color(*user_id));
                        let font = (w * 0.32).min(26.0);
                        paint.centered_text(center.x, center.y - font * 0.45, initials, font, [1.0; 4], false);
                    }
                    if *mute || *deaf {
                        let badge = Vec2::new(rect.right() - 7.0, rect.bottom() - 7.0);
                        paint.circle(badge, 10.0, self.theme.danger);
                        icon(
                            paint,
                            Rect::new(badge.x - 8.0, badge.y - 8.0, 16.0, 16.0),
                            if *deaf { ICON_HEADPHONES } else { ICON_MIC_OFF },
                            12.0,
                            [1.0; 4],
                        );
                    } else if self.camera_on
                        && self.state.me.as_ref().map(|me| me.id) == Some(*user_id)
                    {
                        // Own tile while publishing the camera (no local
                        // preview yet): mark it so the state is visible.
                        let badge = Vec2::new(rect.right() - 7.0, rect.bottom() - 7.0);
                        paint.circle(badge, 10.0, self.theme.success);
                        icon(paint, Rect::new(badge.x - 8.0, badge.y - 8.0, 16.0, 16.0), ICON_VIDEOCAM, 12.0, [1.0; 4]);
                    }
                }
            }
        }

        // Centered control bar: mic, screen share, then the wide
        // red hangup button standing apart, like real Discord. On
        // stage channels the audience gets a wide request-to-speak
        // button at the front of the bar.
        let btn_h = 40.0;
        let is_stage = self.state.channel(channel).map(|c| c.kind == wcord_core::discord::model::CHANNEL_STAGE).unwrap_or(false);
        let my_voice = self.state.me.as_ref().and_then(|me| {
            let guild_id = self.state.channel(channel).and_then(|c| c.guild_id)?;
            self.state
                .guilds
                .get(&guild_id)
                .and_then(|g| g.voice_states.iter().find(|v| v.user_id == me.id && v.channel_id == Some(channel)).cloned())
        });
        let show_request = is_stage
            && self.voice_channel == Some(channel)
            && my_voice.as_ref().map(|v| v.suppress).unwrap_or(false);
        let group_w = 48.0 + 8.0 + 48.0 + 8.0 + 48.0 + 8.0 + 48.0 + 14.0 + 68.0 + if show_request { 158.0 } else { 0.0 };
        let gx = panel.x + (panel.w - group_w) / 2.0;
        let mut cur_x = gx;
        if show_request {
            let req = Rect::new(cur_x, controls_y, 150.0, btn_h);
            paint.rounded(req, 8.0, if self.requesting_speak { with_alpha(self.theme.accent, 0.85) } else { with_alpha(self.theme.background_hover, 0.55) });
            if hovered(mouse, req) && !self.requesting_speak {
                paint.rounded(req, 8.0, self.theme.background_hover);
            }
            paint.centered_text(
                req.x + req.w / 2.0,
                req.y + 26.0,
                if self.requesting_speak { "Cancel request" } else { "Request to speak" },
                12.0,
                [1.0; 4],
                true,
            );
            self.hit.stage_request_speak = req;
            cur_x += 158.0;
        }
        let mic = Rect::new(cur_x, controls_y, 48.0, btn_h);
        let camera = Rect::new(mic.right() + 8.0, controls_y, 48.0, btn_h);
        let share = Rect::new(camera.right() + 8.0, controls_y, 48.0, btn_h);
        let sound = Rect::new(share.right() + 8.0, controls_y, 48.0, btn_h);
        let hangup = Rect::new(sound.right() + 14.0, controls_y, 68.0, btn_h);
        let ctrl_bg = with_alpha(self.theme.background_hover, 0.55);
        paint.rounded(mic, 8.0, if self.self_mute { self.theme.danger } else { ctrl_bg });
        if hovered(mouse, mic) && !self.self_mute {
            paint.rounded(mic, 8.0, self.theme.background_hover);
        }
        icon(paint, mic, if self.self_mute { ICON_MIC_OFF } else { ICON_MIC }, 18.0, [1.0; 4]);
        self.hit.stage_mute = mic;
        paint.rounded(camera, 8.0, if self.camera_on { with_alpha(self.theme.success, 0.85) } else { ctrl_bg });
        if hovered(mouse, camera) && !self.camera_on {
            paint.rounded(camera, 8.0, self.theme.background_hover);
        }
        icon(
            paint,
            camera,
            if self.camera_on { ICON_VIDEOCAM } else { ICON_VIDEOCAM_OFF },
            18.0,
            if self.camera_on { [1.0; 4] } else { self.theme.text_muted },
        );
        self.hit.stage_camera = camera;
        paint.rounded(share, 8.0, if self.screen_sharing { with_alpha(self.theme.success, 0.85) } else { ctrl_bg });
        if hovered(mouse, share) && !self.screen_sharing {
            paint.rounded(share, 8.0, self.theme.background_hover);
        }
        icon(paint, share, ICON_SCREEN_SHARE, 18.0, [1.0; 4]);
        self.hit.stage_screen = share;
        let sound_open = self.soundboard_picker.is_some();
        paint.rounded(sound, 8.0, if sound_open { with_alpha(self.theme.accent, 0.85) } else { ctrl_bg });
        if hovered(mouse, sound) && !sound_open {
            paint.rounded(sound, 8.0, self.theme.background_hover);
        }
        icon(paint, sound, ICON_MUSIC, 18.0, [1.0; 4]);
        self.hit.stage_sound = sound;
        paint.rounded(hangup, 8.0, self.theme.danger);
        icon(paint, hangup, ICON_CALL_END, 18.0, [1.0; 4]);
        self.hit.call_hangup = hangup;
    }

    fn draw_messages(&mut self, paint: &mut Paint, area: Rect) {
        let Some(channel_id) = self.active_channel else { return };
        let old_clip = paint.clip;
        paint.clip = Some(area);
        let mouse = self.mouse;
        let width = (area.w - 32.0 - AVATAR - 12.0 - 12.0).max(80.0);
        let mut plans: Vec<MsgPlan> = Vec::with_capacity(64);
        let mut total = 0.0f32;
        let mut previous: Option<&Message> = None;
        // Author identity (nickname + role color) is refreshed on every
        // plan, cached or not: member lists and role edits can arrive
        // after a plan was cached. Resolve once per author per frame.
        let guild_id = self.state.guild_id_for_channel(channel_id);
        let mut identities: std::collections::HashMap<Snowflake, Option<(String, u32)>> = std::collections::HashMap::new();
        for message in self.state.messages(channel_id) {
            let previous_id = previous.map(|prev| prev.id).unwrap_or(0);
            let key = (channel_id, message.id, previous_id, width.to_bits());
            let editable = self.message_overrides.contains_key(&(channel_id, message.id));
            let cached = if editable { None } else { self.plan_cache.borrow().get(&key).cloned() };
            let mut plan = match cached {
                Some(plan) => plan,
                None => {
                    let plan = self.plan_message(message, previous, width);
                    if !editable {
                        let mut cache = self.plan_cache.borrow_mut();
                        // Bound the cache; layouts are cheap to rebuild.
                        if cache.len() > 256 {
                            cache.clear();
                        }
                        cache.insert(key, plan.clone());
                    }
                    plan
                }
            };
            if let Some(guild_id) = guild_id {
                let identity = identities
                    .entry(plan.author_id)
                    .or_insert_with(|| self.state.member_identity(guild_id, plan.author_id));
                if let Some((nick, raw)) = identity {
                    plan.author = nick.clone();
                    plan.author_color = if *raw != 0 { role_color(*raw) } else { self.theme.text_bright };
                }
            }
            total += plan.height;
            plans.push(plan);
            previous = Some(message);
        }
        let max_scroll = (total - area.h).max(0.0);
        // A search result asks us to reveal a specific message.
        if let Some((channel, message_id)) = self.pending_jump {
            if channel == channel_id {
                if let Some(index) = plans.iter().position(|plan| plan.id == message_id) {
                    let before: f32 = plans[..index].iter().map(|plan| plan.height).sum();
                    let top_offset = (before - 12.0).clamp(0.0, max_scroll);
                    self.scroll.insert(channel_id, (max_scroll - top_offset).max(0.0));
                    self.pending_jump = None;
                }
                // Not loaded yet (server search hit): keep the jump
                // pending; the around-fetch lands it in a later frame.
            }
        }
        self.max_scroll.insert(channel_id, max_scroll);
        let scroll = self.scroll.get(&channel_id).copied().unwrap_or(0.0).clamp(0.0, max_scroll);
        self.scroll.insert(channel_id, scroll);
        let top_offset = (total - area.h).max(0.0) - scroll;

        // "N new messages since HH:MM" bar, shown while scrolled up in a
        // channel that had unread messages when it was opened.
        if scroll > 1.0 {
            if let Some((read_id, last_id)) = self.unread_anchor.get(&channel_id).copied() {
                let mut count = 0u32;
                let mut first_time = String::new();
                for message in self.state.messages(channel_id) {
                    if message.id > read_id && message.id <= last_id {
                        count += 1;
                        if first_time.is_empty() {
                            first_time = message_time(&message.timestamp);
                        }
                    }
                }
                if count > 0 {
                    let bar = Rect::new(area.x + 8.0, area.y + 8.0, area.w - 16.0, 28.0);
                    paint.rounded(bar, 6.0, [0.10, 0.62, 0.95, 1.0]);
                    let label = if count >= 10 {
                        format!("10+ new messages since {first_time}")
                    } else if count == 1 {
                        format!("1 new message since {first_time}")
                    } else {
                        format!("{count} new messages since {first_time}")
                    };
                    paint.text_in(
                        Rect::new(bar.x + 12.0, bar.y, (bar.w - 150.0).max(40.0), bar.h),
                        &label,
                        12.0,
                        [1.0; 4],
                        true,
                        (bar.w - 150.0).max(40.0),
                    );
                    let w = text_width("Mark As Read", 12.0, true);
                    let btn = Rect::new(bar.right() - w - 12.0, bar.y, w + 12.0, bar.h);
                    paint.text_in(btn, "Mark As Read", 12.0, [1.0; 4], true, w + 12.0);
                    self.hit.mark_read_bar = btn;
                }
            }
        }

        if plans.is_empty() {
            let text = if self.state.channel(channel_id).is_some() {
                "No messages yet - say hi!"
            } else {
                "Loading messages..."
            };
            paint.text_top(area.x + 24.0, area.y + 20.0, text, 14.0, self.theme.text_muted, false);
        }

        let mut cumulative = 0.0f32;
        let me_id = self.state.me.as_ref().map(|m| m.id).unwrap_or(0);
        for mut plan in plans.into_iter() {
            plan.y = area.y + cumulative - top_offset;
            cumulative += plan.height;
            if plan.y + plan.height < area.y {
                continue;
            }
            if plan.y > area.bottom() {
                break;
            }
            let row = Rect::new(area.x, plan.y, area.w, plan.height);
            let visible_row = Rect::new(
                row.x,
                row.y.max(area.y),
                row.w,
                (row.bottom().min(area.bottom()) - row.y.max(area.y)).max(0.0),
            );
            let hover = hovered(mouse, visible_row);
            if hover {
                paint.rounded(visible_row, 4.0, with_alpha(self.theme.background_message_hover, 0.7));
            }
            if plan.mentioned {
                paint.rounded(visible_row, 4.0, with_alpha(self.theme.mention_bg, 0.55));
            }
            if let Some(highlight) = plan.highlight {
                paint.rounded(visible_row, 4.0, highlight);
            }

            let mut line_y = plan.y + 6.0;
            let avatar_x = area.x + 16.0;
            if let Some(label) = &plan.date_label {
                if line_y >= area.y && line_y + 22.0 <= area.bottom() {
                    let cy = line_y + 11.0;
                    let line = Rect::new(area.x + 16.0, cy - 0.5, area.w - 32.0, 1.0);
                    paint.rounded(line, 0.5, self.theme.background_hover);
                    let w = text_width(label, 11.0, true);
                    let pill = Rect::new(area.x + area.w / 2.0 - w / 2.0 - 10.0, cy - 9.0, w + 20.0, 18.0);
                    paint.rounded(pill, 9.0, self.theme.background_primary);
                    paint.centered_text(area.x + area.w / 2.0, cy + 4.0, label, 11.0, self.theme.text_muted, true);
                }
                line_y += 22.0;
            }
            if !plan.compact {
                if line_y >= area.y && line_y + 36.0 <= area.bottom() {
                    let avatar_rect = Rect::new(avatar_x, line_y - 4.0, AVATAR, AVATAR);
                    let center = Vec2::new(avatar_rect.x + AVATAR / 2.0, avatar_rect.y + AVATAR / 2.0);
                    if !self.try_draw_avatar_image(paint, avatar_rect, plan.avatar_url.clone(), AVATAR / 2.0) {
                        paint.circle(center, AVATAR / 2.0, plan.avatar);
                        paint.centered_text(center.x, center.y - 6.0, &plan.initials, 13.0, [1.0; 4], false);
                    }
                    let author_x = avatar_x + AVATAR + 12.0;
                    let time_color = if plan.pending {
                        with_alpha(self.theme.text_muted, 0.6)
                    } else {
                        self.theme.text_muted
                    };
                    paint.text_top(author_x, line_y, &plan.author, 15.0, plan.author_color, false);
                    let author_w = text_width(&plan.author, 15.0, false);
                    let mut time_x = author_x + author_w + 8.0;
                    if plan.bot {
                        let chip_w = text_width("BOT", 9.0, true) + 8.0;
                        let chip = Rect::new(author_x + author_w + 6.0, line_y + 3.0, chip_w, 14.0);
                        paint.rounded(chip, 3.0, self.theme.accent);
                        paint.centered_text(chip.x + chip.w / 2.0, chip.y + 11.0, "BOT", 9.0, [1.0; 4], true);
                        time_x = chip.right() + 6.0;
                    }
                    paint.text_top(time_x, line_y + 2.0, &plan.time, 11.0, time_color, false);
                    if plan.pending {
                        let pending_x = time_x + text_width(&plan.time, 11.0, false) + 6.0;
                        paint.text_top(pending_x, line_y + 2.0, "sending...", 11.0, time_color, false);
                    }
                    // Hover actions: threads for every message, edit/delete
                    // only for the account's own messages.
                    if hover {
                        let reply = Rect::new(area.right() - 226.0, line_y, 40.0, 16.0);
                        paint.rounded(reply, 4.0, self.theme.background_selected);
                        icon(paint, reply, ICON_REPLY, 13.0, self.theme.text_normal);
                        self.hit.reply_buttons.push((channel_id, plan.id, reply));
                        let react = Rect::new(area.right() - 180.0, line_y, 40.0, 16.0);
                        paint.rounded(react, 4.0, self.theme.background_selected);
                        icon(paint, react, ICON_REACT, 13.0, self.theme.text_normal);
                        self.hit.react_buttons.push((channel_id, plan.id, react));
                        let thread = Rect::new(area.right() - 134.0, line_y, 40.0, 16.0);
                        paint.rounded(thread, 4.0, self.theme.background_selected);
                        icon(paint, thread, ICON_FORUM, 13.0, self.theme.text_normal);
                        self.hit.thread_buttons.push((channel_id, plan.id, thread));
                        if plan.author_id == me_id {
                            let edit = Rect::new(area.right() - 88.0, line_y, 34.0, 16.0);
                            let delete = Rect::new(area.right() - 46.0, line_y, 34.0, 16.0);
                            paint.rounded(edit, 4.0, self.theme.background_selected);
                            paint.rounded(delete, 4.0, self.theme.background_selected);
                            icon(paint, edit, ICON_EDIT, 13.0, self.theme.text_normal);
                            icon(paint, delete, ICON_DELETE, 13.0, self.theme.danger);
                            self.hit.edit_buttons.push((channel_id, plan.id, edit));
                            self.hit.delete_buttons.push((channel_id, plan.id, delete));
                        }
                    }
                }
                line_y += 20.0;
            } else {
                line_y += 2.0;
            }
            if let Some(reply) = &plan.reply {
                if line_y >= area.y && line_y + 17.0 <= area.bottom() {
                    let reply = reply.clone();
                    let reply_x = avatar_x + AVATAR + 12.0;
                    let jump_rect = Rect::new(reply_x, line_y, width, 17.0);
                    if let Some(target) = plan.reply_target {
                        self.hit.reply_jumps.push((target.0, target.1, jump_rect));
                        if hovered(mouse, jump_rect) {
                            paint.rounded(jump_rect, 4.0, with_alpha(self.theme.background_hover, 0.6));
                        }
                    }
                    self.draw_emoji_text(
                        paint,
                        reply_x,
                        line_y + 11.0,
                        &reply,
                        11.0,
                        self.theme.text_muted,
                        false,
                        width,
                    );
                }
                line_y += 17.0;
            }
            let text_x = avatar_x + AVATAR + 12.0;
            let content_color = if plan.pending {
                with_alpha(self.theme.text_normal, 0.55)
            } else {
                self.theme.text_normal
            };
            let mut last_content_y = line_y;
            for line in &plan.content {
                if line_y >= area.y && line_y + MSG_LINE_H <= area.bottom() {
                    let line = line.clone();
                    self.draw_content_line(paint, text_x, line_y + 13.0, &line, content_color, &plan, width);
                }
                last_content_y = line_y;
                line_y += MSG_LINE_H;
            }
            if plan.edited && !plan.content.is_empty() {
                let (ex, ey) = if plan.edited_fits {
                    let last_w = plan.content.last().map(|l| text_width(l, MSG_FONT, false)).unwrap_or(0.0);
                    (text_x + last_w + 6.0, last_content_y + 5.0)
                } else {
                    (text_x, last_content_y + MSG_LINE_H + 2.0)
                };
                if ey >= area.y && ey + 12.0 <= area.bottom() {
                    paint.text_top(ex, ey, "(edited)", 10.0, self.theme.text_muted, false);
                }
            }
            // Forwarded-message snapshot cards, between the forwarder's
            // own text and its attachments.
            let mut spoiler_ord = 0u32;
            for snap in &plan.snapshots {
                let card = Rect::new(text_x, line_y, width.min(420.0), snap.height);
                if line_y + snap.height >= area.y && line_y <= area.bottom() {
                    paint.rounded(card, 8.0, with_alpha(self.theme.background_secondary, 0.92));
                    paint.bordered(card, 8.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
                    paint.text_top(card.x + 14.0, card.y + 8.0, "Forwarded message", 11.0, self.theme.text_muted, true);
                    let tw = text_width(&snap.time, 11.0, false);
                    paint.text_top(card.right() - 14.0 - tw, card.y + 8.0, &snap.time, 11.0, self.theme.text_muted, false);
                }
                let inner_x = text_x + 14.0;
                let inner_w = (width.min(420.0) - 28.0).max(60.0);
                let mut cy = line_y + 30.0;
                for line in &snap.lines {
                    if cy >= area.y && cy + MSG_LINE_H <= area.bottom() {
                        let line = line.clone();
                        self.draw_content_line(paint, inner_x, cy + 13.0, &line, content_color, &plan, inner_w);
                    }
                    cy += MSG_LINE_H;
                }
                for attachment in &snap.attachments {
                    if cy >= area.y && cy + 17.0 <= area.bottom() {
                        paint.text_clipped(inner_x, cy + 12.0, &attachment.label, SMALL_FONT, self.theme.text_link, false, inner_w);
                    }
                    cy += 17.0;
                }
                for image in &snap.images {
                    if cy >= area.y && cy + image.slot_h <= area.bottom() {
                        let rect = Rect::new(inner_x, cy, inner_w.min(360.0), (image.slot_h - 4.0).max(40.0));
                        self.draw_block_image(paint, channel_id, plan.id, image, rect);
                    }
                    cy += image.slot_h;
                }
                for embed in &snap.embeds {
                    self.draw_embed_card(paint, channel_id, &plan, inner_x, cy, inner_w, embed, area, &mut spoiler_ord);
                    cy += embed_card_height(embed) + 4.0;
                }
                for block in &snap.blocks {
                    self.draw_block(paint, channel_id, &plan, block, inner_x, cy, inner_w, area, &mut spoiler_ord);
                    cy += block_height(block, inner_w) + 4.0;
                }
                line_y += snap.height + 6.0;
            }
            for attachment in &plan.attachments {
                if line_y >= area.y && line_y + 17.0 <= area.bottom() {
                    let has_button = attachment.media != MediaKind::Other;
                    let text_w = if has_button { width - 46.0 } else { width };
                    paint.text_clipped(text_x, line_y + 12.0, &attachment.label, SMALL_FONT, self.theme.text_link, false, text_w);
                    if has_button {
                        let button = Rect::new(text_x + width - 40.0, line_y + 2.0, 36.0, 14.0);
                        paint.rounded(button, 4.0, self.theme.background_selected);
                        let playing = attachment.media == MediaKind::Audio
                            && self.playing_audio.as_deref() == Some(attachment.filename.as_str());
                        if playing {
                            icon(paint, button, ICON_STOP, 12.0, self.theme.danger);
                        } else {
                            icon(paint, button, ICON_PLAY, 12.0, self.theme.success);
                        }
                        self.hit.attachment_buttons.push((
                            attachment.url.clone(),
                            attachment.filename.clone(),
                            attachment.media,
                            button,
                        ));
                    }
                }
                line_y += 17.0;
            }
            for image in &plan.images {
                let slot_h = image.slot_h;
                if line_y >= area.y && line_y + slot_h <= area.bottom() {
                    let rect = Rect::new(text_x, line_y, width.min(360.0), (slot_h - 4.0).max(40.0));
                    let loaded = self.media.get(image.id).map(|img| (img.width, img.height, img.rgba.clone()));
                    match loaded {
                        Some((w, h, rgba)) => {
                            let scale = (rect.w / w as f32).min(rect.h / h as f32);
                            let draw = Rect::new(rect.x, rect.y, w as f32 * scale, h as f32 * scale);
                            paint.image(image.id, draw, w, h, rgba, [1.0; 4], 6.0);
                            self.hit.image_buttons.push((image.id, image.url.clone(), image.filename.clone(), draw, channel_id, plan.id));
                        }
                        None => {
                            self.media.request(image.id, image.url.clone(), 384);
                            paint.rounded(Rect::new(rect.x, rect.y, 240.0, 60.0), 6.0, self.theme.background_tertiary);
                            paint.text_top(rect.x + 10.0, rect.y + 10.0, &format!("loading {}", image.filename), 12.0, self.theme.text_muted, false);
                        }
                    }
                }
                line_y += slot_h;
            }
            for embed in &plan.embeds {
                self.draw_embed_card(paint, channel_id, &plan, text_x, line_y, width, embed, area, &mut spoiler_ord);
                line_y += embed_card_height(embed) + 4.0;
            }
            if let Some(poll) = &plan.poll {
                let card = Rect::new(text_x, line_y, width.min(420.0), poll_card_height(poll));
                if line_y >= area.y && card.bottom() <= area.bottom() {
                    paint.rounded(card, 8.0, with_alpha(self.theme.background_secondary, 0.92));
                    paint.bordered(card, 8.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
                    let mut py = card.y + 10.0;
                    for qline in &poll.question_lines {
                        paint.text_top(card.x + 12.0, py + 2.0, qline, 15.0, self.theme.text_bright, true);
                        py += 19.0;
                    }
                    py += 4.0;
                    for (answer_id, label, emoji_url, count, voted) in &poll.answers {
                        let row = Rect::new(card.x + 10.0, py, card.w - 20.0, 30.0);
                        let clickable = !poll.ended;
                        if clickable && hovered(mouse, row) {
                            paint.rounded(row, 6.0, self.theme.background_hover);
                        }
                        if poll.has_results && poll.total_votes > 0 {
                            let frac = *count as f32 / poll.total_votes as f32;
                            if frac > 0.0 {
                                paint.rounded(Rect::new(row.x, row.y, row.w * frac, row.h), 6.0, with_alpha(self.theme.accent, 0.28));
                            }
                        }
                        // Radio (single) or checkbox (multi) marker.
                        let marker = Vec2::new(row.x + 12.0, row.y + 15.0);
                        if poll.allow_multiselect {
                            let mrect = Rect::new(marker.x - 7.0, marker.y - 7.0, 14.0, 14.0);
                            paint.rounded(mrect, 3.0, if *voted { self.theme.accent } else { self.theme.background_tertiary });
                            paint.bordered(mrect, 3.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
                            if *voted {
                                icon(paint, mrect, ICON_CHECK, 11.0, [1.0; 4]);
                            }
                        } else if *voted {
                            paint.circle(marker, 7.0, self.theme.accent);
                            paint.circle(marker, 3.0, [1.0; 4]);
                        } else {
                            paint.circle(marker, 7.0, self.theme.background_tertiary);
                            paint.bordered(Rect::new(marker.x - 7.0, marker.y - 7.0, 14.0, 14.0), 7.0, [0.0; 4], 1.5, with_alpha(self.theme.border, 0.9));
                        }
                        let mut lx = row.x + 26.0;
                        if let Some(url) = emoji_url {
                            let id = crate::media::url_id(url);
                            self.media.request(id, url.clone(), 36);
                            if let Some(image) = self.media.get(id) {
                                paint.image(id, Rect::new(lx, row.y + 6.0, 18.0, 18.0), image.width, image.height, image.rgba.clone(), [1.0; 4], 0.0);
                            }
                            lx += 22.0;
                        }
                        if !label.is_empty() {
                            paint.text_clipped(lx, row.y + 8.0, label, 13.0, self.theme.text_normal, false, row.right() - lx - 52.0);
                        }
                        if poll.has_results {
                            let pct = if poll.total_votes > 0 {
                                (*count as f32 * 100.0 / poll.total_votes as f32).round() as u32
                            } else {
                                0
                            };
                            paint.text_top(row.right() - 44.0, row.y + 8.0, &format!("{pct}%"), 12.0, self.theme.text_muted, true);
                        }
                        if clickable {
                            self.hit.poll_answers.push((channel_id, plan.id, *answer_id, row));
                        }
                        py += 36.0;
                    }
                    let footer = if poll.ended {
                        format!("Poll ended • {} votes", poll.total_votes)
                    } else {
                        format!("{} votes", poll.total_votes)
                    };
                    paint.text_top(card.x + 12.0, py + 4.0, &footer, 10.0, self.theme.text_muted, false);
                }
                line_y += card.h + 4.0;
            }
            for row in &plan.reaction_rows {
                let mut x = text_x;
                for reaction in row {
                    let pill_w = reaction_pill_width(reaction);
                    let pill = Rect::new(x, line_y + 2.0, pill_w, 20.0);
                    if line_y + 24.0 >= area.y && line_y + 24.0 <= area.bottom() {
                        paint.rounded(
                            pill,
                            10.0,
                            if reaction.me {
                                with_alpha(self.theme.accent, 0.30)
                            } else {
                                self.theme.background_hover
                            },
                        );
                        let emoji_rect = Rect::new(pill.x + 5.0, pill.y + 3.0, 14.0, 14.0);
                        let url = crate::media::emoji_url(&reaction.emoji);
                        if !self.try_draw_avatar_image(paint, emoji_rect, url, 0.0) {
                            let name = reaction.emoji.name.clone().unwrap_or_default();
                            let fallback = if name.is_empty() { "?".to_string() } else { name };
                            paint.text_top(pill.x + 5.0, pill.y + 3.0, &fallback, 11.0, self.theme.text_normal, false);
                        }
                        paint.text_top(
                            pill.x + 23.0,
                            pill.y + 4.0,
                            &reaction.count.to_string(),
                            11.0,
                            if reaction.me { self.theme.text_bright } else { self.theme.text_muted },
                            false,
                        );
                        self.hit.reaction_buttons.push((
                            channel_id,
                            plan.id,
                            reaction.emoji.api_name(),
                            reaction.me,
                            pill,
                        ));
                    }
                    x += pill_w + 4.0;
                }
                line_y += 24.0;
            }
            for block in &plan.blocks {
                self.draw_block(paint, channel_id, &plan, block, text_x, line_y, width, area, &mut spoiler_ord);
                line_y += block_height(block, width) + 4.0;
            }
            self.hit.message_rows.push((channel_id, plan.id, visible_row));
        }

        if scroll > 1.0 {
            let button = Rect::new(area.right() - 118.0, area.bottom() - 30.0, 104.0, 22.0);
            paint.rounded(button, 6.0, self.theme.accent);
            paint.centered_text(button.x + button.w / 2.0, button.y + 5.0, "jump to bottom", 11.0, [1.0; 4], false);
            self.hit.jump_bottom = button;
        }

        if self.state.connection != Connection::Online && self.state.gateway_ready {
            let note = if self.state.connection_note.is_empty() {
                self.state.connection.label().to_string()
            } else {
                self.state.connection_note.clone()
            };
            paint.text_top(area.x + 24.0, area.y + 8.0, &format!("[{}] {note}", self.state.connection.label()), 11.0, self.theme.warning, false);
        }
        self.draw_select_popup(paint, area);
        self.draw_menu_popup(paint, area);
        paint.clip = old_clip;
    }


    /// Width and label for a button/select bar at the given available
    /// width (selects stretch to fill, buttons shrink-wrap).
    fn component_bar(component: &ComponentPlan, width: f32) -> (f32, String) {
        // Overflow menus render as a compact "..." button.
        if component.component_type == 25 {
            return (40.0, "...".to_string());
        }
        let is_select = component.component_type != 2;
        let bar_label = if is_select {
            let picked: Vec<String> = component
                .default_values
                .iter()
                .filter_map(|value| {
                    component
                        .options
                        .iter()
                        .find(|(_, v, _)| v == value)
                        .map(|(label, _, _)| label.clone())
                })
                .collect();
            if !picked.is_empty() {
                picked.join(", ")
            } else if !component.placeholder.is_empty() {
                component.placeholder.clone()
            } else if !component.label.is_empty() && component.label != component.custom_id {
                component.label.clone()
            } else {
                "Select an option".to_string()
            }
        } else {
            component.label.clone()
        };
        let mut btn_w = text_width(&bar_label, 13.0, true) + 28.0;
        if component.emoji_url.is_some() {
            btn_w += 20.0;
        }
        if is_select {
            btn_w = btn_w.max(width.min(480.0));
        } else {
            btn_w = btn_w.clamp(64.0, width.max(64.0));
        }
        (btn_w, bar_label)
    }

    /// Draw one button/select bar into `rect` and record its hitbox.
    fn draw_component_button(&mut self, paint: &mut Paint, channel_id: Snowflake, plan: &MsgPlan, component: &ComponentPlan, rect: Rect, bar_label: &str) {
        let is_select = component.component_type != 2 && component.component_type != 25;
        let (mut bg, fg) = match component.style {
            1 => (self.theme.accent, [1.0, 1.0, 1.0, 1.0] as Color),
            3 => ([0.16, 0.62, 0.34, 1.0] as Color, [1.0, 1.0, 1.0, 1.0]),
            4 => (self.theme.danger, [1.0, 1.0, 1.0, 1.0]),
            _ => (self.theme.background_tertiary, self.theme.text_normal),
        };
        if !component.disabled && hovered(self.mouse, rect) {
            bg = mix(bg, [1.0, 1.0, 1.0, 1.0], 0.10);
        }
        if component.disabled {
            bg = with_alpha(bg, 0.45);
        }
        paint.rounded(rect, 8.0, bg);
        if matches!(component.style, 2 | 5) || is_select {
            paint.bordered(rect, 8.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        }
        let mut lx = rect.x + 12.0;
        if let Some(url) = &component.emoji_url {
            let id = crate::media::url_id(url);
            self.media.request(id, url.clone(), 36);
            if let Some(image) = self.media.get(id) {
                paint.image(id, Rect::new(lx, rect.y + 8.0, 16.0, 16.0), image.width, image.height, image.rgba.clone(), [1.0; 4], 0.0);
            }
            lx += 20.0;
        }
        let text_color = if component.disabled { with_alpha(fg, 0.6) } else { fg };
        paint.text_clipped(lx, rect.y + 8.0, bar_label, 13.0, text_color, !is_select, rect.right() - lx - if is_select { 28.0 } else { 12.0 });
        if is_select {
            paint.text_top(rect.right() - 22.0, rect.y + 11.0, "▼", 11.0, self.theme.text_muted, false);
            if let Some(state) = self.open_select.as_mut() {
                if state.message_id == plan.id && state.custom_id == component.custom_id {
                    state.anchor = rect;
                }
            }
        }
        if component.component_type == 25 {
            if let Some(menu) = self.open_menu.as_mut() {
                if menu.message_id == plan.id && menu.menu_ordinal == component.menu_ordinal {
                    menu.anchor = rect;
                }
            }
        }
        if !component.disabled {
            self.hit.component_buttons.push(crate::app::ComponentHit {
                channel_id,
                message_id: plan.id,
                application_id: plan.application_id,
                message_flags: plan.flags,
                custom_id: component.custom_id.clone(),
                component_type: component.component_type,
                url: component.url.clone(),
                options: component.options.clone(),
                placeholder: component.placeholder.clone(),
                min_values: component.min_values,
                max_values: component.max_values,
                default_values: component.default_values.clone(),
                rect,
                menu_ordinal: component.menu_ordinal,
                menu_groups: component
                    .menu_groups
                    .iter()
                    .map(|(label, items)| {
                        (
                            label.clone(),
                            items
                                .iter()
                                .map(|item| crate::app::MenuItemPlan {
                                    label: item.label.clone(),
                                    description: item.description.clone(),
                                    custom_id: item.custom_id.clone(),
                                    url: item.url.clone(),
                                    emoji_url: item.emoji_url.clone(),
                                    disabled: item.disabled,
                                    style: item.style,
                                })
                                .collect(),
                        )
                    })
                    .collect(),
            });
        }
    }

    /// Draw an image plan contained in `rect` (the message-images fit),
    /// recording the viewer hitbox. Falls back to a loading card.
    fn draw_block_image(&mut self, paint: &mut Paint, channel_id: Snowflake, message_id: Snowflake, image: &ImagePlan, rect: Rect) {
        let loaded = self.media.get(image.id).map(|img| (img.width, img.height, img.rgba.clone()));
        match loaded {
            Some((w, h, rgba)) => {
                let scale = (rect.w / w as f32).min(rect.h / h as f32);
                let draw = Rect::new(rect.x, rect.y, w as f32 * scale, h as f32 * scale);
                paint.image(image.id, draw, w, h, rgba, [1.0; 4], 6.0);
                self.hit.image_buttons.push((image.id, image.url.clone(), image.filename.clone(), draw, channel_id, message_id));
            }
            None => {
                self.media.request(image.id, image.url.clone(), 384);
                paint.rounded(Rect::new(rect.x, rect.y, 240.0f32.min(rect.w), 60.0f32.min(rect.h)), 6.0, self.theme.background_tertiary);
                paint.text_top(rect.x + 10.0, rect.y + 10.0, &format!("loading {}", image.filename), 12.0, self.theme.text_muted, false);
            }
        }
    }

    /// Draw one component block at (`x`, `y`) spanning `width`.
    /// Heights consumed always match `block_height`.
    #[allow(clippy::too_many_arguments)]
    fn draw_block(&mut self, paint: &mut Paint, channel_id: Snowflake, plan: &MsgPlan, block: &BlockPlan, x: f32, y: f32, width: f32, area: Rect, spoiler_ord: &mut u32) {
        let visible = |by: f32, bh: f32| by + bh >= area.y && by <= area.bottom();
        match block {
            BlockPlan::Text(lines) => {
                let color = if plan.pending { with_alpha(self.theme.text_normal, 0.55) } else { self.theme.text_normal };
                for (i, line) in lines.iter().enumerate() {
                    let ly = y + i as f32 * MSG_LINE_H;
                    if visible(ly, MSG_LINE_H) {
                        self.draw_content_line(paint, x, ly + 13.0, line, color, plan, width);
                    }
                }
            }
            BlockPlan::Buttons(row) => {
                if !visible(y, 36.0) {
                    return;
                }
                let mut cx = x;
                for component in row {
                    let (btn_w, bar_label) = Self::component_bar(component, width);
                    let rect = Rect::new(cx, y + 2.0, btn_w, 32.0);
                    self.draw_component_button(paint, channel_id, plan, component, rect, &bar_label);
                    cx += btn_w + 8.0;
                }
            }
            BlockPlan::Separator { divider, spacing } => {
                if *divider && visible(y, block_height(block, width)) {
                    let spacing_h = if *spacing == 2 { 16.0 } else { 8.0 };
                    paint.rect(Rect::new(x, y + spacing_h / 2.0, width, 1.0), with_alpha(self.theme.border, 0.9));
                }
            }
            BlockPlan::Image(image) => {
                if visible(y, image.slot_h) {
                    let rect = Rect::new(x, y, width.min(360.0), (image.slot_h - 4.0).max(40.0));
                    self.draw_block_image(paint, channel_id, plan.id, image, rect);
                }
            }
            BlockPlan::FileRow { filename, url } => {
                if visible(y, 24.0) {
                    let rect = Rect::new(x, y, width.min(420.0), 24.0);
                    paint.rounded(rect, 6.0, self.theme.background_tertiary);
                    paint.text_clipped(rect.x + 10.0, rect.y + 5.0, filename, SMALL_FONT, self.theme.text_link, false, rect.w - 20.0);
                    if !url.is_empty() {
                        self.hit.link_buttons.push((url.clone(), rect));
                    }
                }
            }
            BlockPlan::Section { texts, accessory, thumbnail, thumbnail_spoiler, .. } => {
                let side = accessory.is_some() || thumbnail.is_some();
                let text_w = if side { (width - 88.0).max(60.0) } else { width };
                let color = if plan.pending { with_alpha(self.theme.text_normal, 0.55) } else { self.theme.text_normal };
                let mut ty = y;
                for lines in texts {
                    for line in lines {
                        if visible(ty, MSG_LINE_H) {
                            self.draw_content_line(paint, x, ty + 13.0, line, color, plan, text_w);
                        }
                        ty += MSG_LINE_H;
                    }
                }
                if let Some(component) = accessory {
                    if visible(y, 36.0) {
                        let (btn_w, bar_label) = Self::component_bar(component, 88.0);
                        let rect = Rect::new(x + width - btn_w, y + 2.0, btn_w, 32.0);
                        self.draw_component_button(paint, channel_id, plan, component, rect, &bar_label);
                    }
                }
                if let Some(image) = thumbnail {
                    // Ordinal assigned in traversal order even off-screen,
                    // so reveal keys are stable across frames.
                    let spoiler_key = if *thumbnail_spoiler {
                        let ord = *spoiler_ord;
                        *spoiler_ord += 1;
                        Some((channel_id, plan.id, ord))
                    } else {
                        None
                    };
                    if visible(y, 80.0) {
                        let rect = Rect::new(x + width - 80.0, y, 80.0, 80.0);
                        match spoiler_key {
                            Some(key) if !self.revealed_spoilers.contains(&key) => {
                                paint.rounded(rect, 6.0, self.theme.background_tertiary);
                                paint.centered_text(rect.x + rect.w / 2.0, rect.y + 34.0, "SPOILER", 10.0, self.theme.text_muted, true);
                                self.hit.spoiler_blocks.push((key, rect));
                            }
                            _ => self.draw_block_image(paint, channel_id, plan.id, image, rect),
                        }
                    }
                }
            }
            BlockPlan::Container { accent, children } => {
                let h = block_height(block, width);
                if visible(y, h) {
                    let card = Rect::new(x, y, width, h);
                    paint.rounded(card, 8.0, self.theme.background_secondary);
                    paint.bordered(card, 8.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
                    if let Some(color) = accent {
                        paint.rounded(Rect::new(card.x + 4.0, card.y + 8.0, 4.0, (h - 16.0).max(0.0)), 2.0, *color);
                    }
                }
                let inner_w = (width - 24.0).max(40.0);
                let mut cy = y + 8.0;
                for (i, child) in children.iter().enumerate() {
                    if i > 0 {
                        cy += 8.0;
                    }
                    let child_h = block_height(child, inner_w);
                    self.draw_block(paint, channel_id, plan, child, x + 12.0, cy, inner_w, area, spoiler_ord);
                    cy += child_h;
                }
            }
            BlockPlan::Spoiler(inner) => {
                // Ordinal in traversal order (assigned even off-screen,
                // so reveal keys are stable as the list scrolls).
                let ord = *spoiler_ord;
                *spoiler_ord += 1;
                let key = (channel_id, plan.id, ord);
                if self.revealed_spoilers.contains(&key) {
                    self.draw_block(paint, channel_id, plan, inner, x, y, width, area, spoiler_ord);
                } else if visible(y, block_height(block, width)) {
                    let cover = Rect::new(x, y, width, block_height(block, width));
                    paint.rounded(cover, 6.0, self.theme.background_tertiary);
                    paint.centered_text(
                        cover.x + cover.w / 2.0,
                        cover.y + (cover.h / 2.0 - 6.0).max(4.0),
                        "SPOILER",
                        11.0,
                        self.theme.text_muted,
                        true,
                    );
                    self.hit.spoiler_blocks.push((key, cover));
                }
            }
            BlockPlan::Collapsible { id, label, description, expanded, children } => {
                let header_h = 24.0 + if description.is_some() { 16.0 } else { 0.0 };
                if visible(y, header_h) {
                    let chevron = if *expanded { "▼" } else { "▶" };
                    paint.text_top(x + 2.0, y + 5.0, chevron, 11.0, self.theme.text_muted, false);
                    paint.text_clipped(x + 20.0, y + 4.0, label, 13.0, self.theme.text_normal, true, width - 24.0);
                    if let Some(description) = description {
                        paint.text_clipped(x + 20.0, y + 24.0, description, 11.0, self.theme.text_muted, false, width - 24.0);
                    }
                    self.hit.collapsible_headers.push(((channel_id, plan.id, *id), Rect::new(x, y, width, header_h)));
                }
                if !children.is_empty() {
                    let inner_w = (width - 16.0).max(40.0);
                    let mut cy = y + header_h + 8.0;
                    for (i, child) in children.iter().enumerate() {
                        if i > 0 {
                            cy += 8.0;
                        }
                        let child_h = block_height(child, inner_w);
                        self.draw_block(paint, channel_id, plan, child, x + 16.0, cy, inner_w, area, spoiler_ord);
                        cy += child_h;
                    }
                }
            }
        }
    }

    /// Draw one embed card at (`x`, `y`); consumed height is
    /// `embed_card_height(embed)` (callers add their own gap).
    fn draw_embed_card(&mut self, paint: &mut Paint, channel_id: Snowflake, plan: &MsgPlan, x: f32, y: f32, width: f32, embed: &EmbedPlan, area: Rect, spoiler_ord: &mut u32) {
        let card = Rect::new(x, y, width.min(420.0), embed_card_height(embed));
        if y >= area.y && card.bottom() <= area.bottom() {
            paint.rounded(card, 5.0, with_alpha(self.theme.background_secondary, 0.92));
            let bar_color = embed.color.unwrap_or(self.theme.accent);
            paint.rounded(Rect::new(card.x + 1.0, card.y + 4.0, 3.0, (card.h - 8.0).max(0.0)), 1.5, bar_color);
            if !embed.blocks.is_empty() {
                // Component embed: the card body is the container's
                // blocks (drawn by the shared block renderer).
                let bw = card.w - 28.0;
                let mut by = card.y + 8.0;
                for block in &embed.blocks {
                    self.draw_block(paint, channel_id, plan, block, card.x + 14.0, by, bw, area, spoiler_ord);
                    by += block_height(block, bw) + 4.0;
                }
                if let Some(footer) = &embed.footer {
                    paint.text_top(card.x + 14.0, by + 2.0, footer, 10.0, self.theme.text_muted, false);
                }
                return;
            }
            let text_x0 = card.x + 14.0;
            let mut text_w = card.w - 28.0;
            if embed.thumbnail.is_some() {
                text_w -= 92.0;
            }
            let mut y = card.y + 8.0;
            if let Some(thumb) = &embed.thumbnail {
                let trect = Rect::new(card.right() - 92.0, y, 80.0, 80.0);
                if !self.try_draw_avatar_image(paint, trect, Some(thumb.url.clone()), 6.0) {
                    paint.rounded(trect, 6.0, self.theme.background_tertiary);
                }
            }
            if let Some(author) = &embed.author {
                paint.text_clipped(text_x0, y + 3.0, author, 12.0, self.theme.text_bright, true, text_w);
                y += 16.0;
            }
            if !embed.title.is_empty() {
                let title_color = if embed.url.is_some() { self.theme.text_link } else { self.theme.text_bright };
                paint.text_clipped(text_x0, y + 11.0, &embed.title, 13.0, title_color, false, text_w);
                if let Some(url) = &embed.url {
                    let tw = text_width(&embed.title, 13.0, false).min(text_w);
                    self.hit.link_buttons.push((url.clone(), Rect::new(text_x0, y, tw, 16.0)));
                }
                y += 18.0;
            }
            for line in &embed.lines {
                paint.text_clipped(text_x0, y + 11.0, line, 11.0, self.theme.text_muted, false, text_w);
                y += 15.0;
            }
            // Fields, two inline ones side by side like Discord.
            let full_w = card.w - 28.0;
            let mut i = 0;
            while i < embed.fields.len() {
                let field = &embed.fields[i];
                let draw_field = |paint: &mut Paint, fx: f32, fw: f32, field: &EmbedFieldPlan| {
                    paint.text_clipped(fx, y + 11.0, &field.name, 12.0, self.theme.text_bright, true, fw);
                    for (idx, vline) in field.lines.iter().enumerate() {
                        paint.text_clipped(fx, y + 15.0 + idx as f32 * 14.0 + 11.0, vline, 12.0, self.theme.text_muted, false, fw);
                    }
                };
                if field.inline && i + 1 < embed.fields.len() && embed.fields[i + 1].inline {
                    let col_w = (full_w - 12.0) / 2.0;
                    draw_field(paint, text_x0, col_w, field);
                    draw_field(paint, text_x0 + col_w + 12.0, col_w, &embed.fields[i + 1]);
                    y += embed_field_height(field).max(embed_field_height(&embed.fields[i + 1]));
                    i += 2;
                } else {
                    draw_field(paint, text_x0, full_w, field);
                    y += embed_field_height(field);
                    i += 1;
                }
            }
            if let Some(image) = &embed.image {
                let rect = Rect::new(card.x + 10.0, y + 4.0, card.w - 20.0, embed.image_h);
                match self.media.get(image.id) {
                    Some(img) => {
                        let scale = (rect.w / img.width.max(1) as f32).min(rect.h / img.height.max(1) as f32);
                        let draw = Rect::new(
                            rect.x + (rect.w - img.width as f32 * scale) / 2.0,
                            rect.y + (rect.h - img.height as f32 * scale) / 2.0,
                            img.width as f32 * scale,
                            img.height as f32 * scale,
                        );
                        paint.image(image.id, draw, img.width, img.height, img.rgba.clone(), [1.0; 4], 6.0);
                        self.hit.image_buttons.push((image.id, image.url.clone(), image.filename.clone(), draw, channel_id, plan.id));
                    }
                    None => {
                        self.media.request(image.id, image.url.clone(), 384);
                        paint.rounded(rect, 6.0, self.theme.background_tertiary);
                    }
                }
                y += embed.image_h + 8.0;
            }
            if let Some(footer) = &embed.footer {
                paint.text_clipped(text_x0, y + 11.0, footer, 10.0, self.theme.text_muted, false, full_w);
            }
        }
    }

    /// Popup for the open overflow menu (25), anchored to its button:
    /// grouped action items, link items opening their URL on click.
    fn draw_menu_popup(&mut self, paint: &mut Paint, area: Rect) {
        self.hit.menu_item_hits.clear();
        let Some(menu) = self.open_menu.clone() else { return };
        let width = 260.0f32.min((area.w - 16.0).max(160.0));
        let row_h = 36.0f32;
        let mut rows_h = 12.0f32;
        for (label, items) in &menu.groups {
            if label.is_some() {
                rows_h += 20.0;
            }
            rows_h += items.len() as f32 * row_h;
        }
        let height = rows_h.min((area.h * 0.7).max(row_h + 12.0));
        let mut x = menu.anchor.x.clamp(area.x + 4.0, (area.right() - width - 4.0).max(area.x + 4.0));
        if x.is_nan() {
            x = area.x + 4.0;
        }
        let mut y = menu.anchor.bottom() + 4.0;
        if y + height > area.bottom() {
            y = menu.anchor.y - height - 4.0;
        }
        y = y.clamp(area.y + 4.0, (area.bottom() - height - 4.0).max(area.y + 4.0));
        let panel = Rect::new(x, y, width, height);
        paint.rounded(panel, 6.0, self.theme.background_secondary);
        paint.bordered(panel, 6.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        self.hit.menu_panel = panel;
        let mut row_y = panel.y + 6.0;
        for (group_label, items) in &menu.groups {
            if let Some(label) = group_label {
                if row_y > panel.y + 6.0 {
                    paint.rect(Rect::new(panel.x + 10.0, row_y, panel.w - 20.0, 1.0), with_alpha(self.theme.border, 0.7));
                    row_y += 8.0;
                }
                paint.text_top(panel.x + 14.0, row_y + 3.0, label, 10.0, self.theme.text_muted, true);
                row_y += 20.0;
            }
            for item in items {
                let row = Rect::new(panel.x + 4.0, row_y, panel.w - 8.0, row_h);
                if row.bottom() > panel.bottom() - 2.0 {
                    break;
                }
                if !item.disabled && hovered(self.mouse, row) {
                    paint.rounded(row, 4.0, self.theme.background_hover);
                }
                let mut lx = row.x + 10.0;
                if let Some(url) = &item.emoji_url {
                    let id = crate::media::url_id(url);
                    self.media.request(id, url.clone(), 36);
                    if let Some(image) = self.media.get(id) {
                        paint.image(id, Rect::new(lx, row.y + 9.0, 18.0, 18.0), image.width, image.height, image.rgba.clone(), [1.0; 4], 0.0);
                    }
                    lx += 24.0;
                }
                let label_color = if item.disabled {
                    with_alpha(self.theme.text_muted, 0.6)
                } else if item.style == 2 {
                    self.theme.danger
                } else {
                    self.theme.text_normal
                };
                paint.text_clipped(lx, row.y + 5.0, &item.label, 12.0, label_color, false, row.right() - lx - 8.0);
                if !item.description.is_empty() {
                    paint.text_clipped(lx, row.y + 20.0, &item.description, 10.0, with_alpha(self.theme.text_muted, 0.8), false, row.right() - lx - 8.0);
                }
                if !item.disabled {
                    self.hit.menu_item_hits.push(crate::app::ComponentHit {
                        channel_id: menu.channel_id,
                        message_id: menu.message_id,
                        application_id: menu.application_id,
                        message_flags: menu.message_flags,
                        custom_id: item.custom_id.clone(),
                        component_type: 26,
                        url: item.url.clone(),
                        options: Vec::new(),
                        placeholder: String::new(),
                        min_values: 0,
                        max_values: 0,
                        default_values: Vec::new(),
                        rect: row,
                        menu_ordinal: menu.menu_ordinal,
                        menu_groups: Vec::new(),
                    });
                }
                row_y += row_h;
            }
        }
    }

    /// Popup for the open bot-message select menu, anchored to its bar.
    /// Rows past the panel height are not drawn (menus are usually short).
    fn draw_select_popup(&mut self, paint: &mut Paint, area: Rect) {
        self.hit.select_rows.clear();
        let Some(state) = self.open_select.clone() else { return };
        if state.options.is_empty() {
            return;
        }
        let row_h = 30.0;
        let width = state.anchor.w.max(240.0).min(area.w - 16.0);
        let height = (state.options.len() as f32 * row_h + 8.0).min((area.h * 0.7).max(row_h + 8.0));
        let mut x = state.anchor.x.clamp(area.x + 4.0, (area.right() - width - 4.0).max(area.x + 4.0));
        if x.is_nan() {
            x = area.x + 4.0;
        }
        let mut y = state.anchor.bottom() + 4.0;
        if y + height > area.bottom() {
            y = state.anchor.y - height - 4.0;
        }
        y = y.clamp(area.y + 4.0, (area.bottom() - height - 4.0).max(area.y + 4.0));
        let panel = Rect::new(x, y, width, height);
        paint.rounded(panel, 6.0, self.theme.background_secondary);
        paint.bordered(panel, 6.0, [0.0; 4], 1.0, with_alpha(self.theme.border, 0.9));
        let mut row_y = panel.y + 4.0;
        for (label, value, description) in &state.options {
            let row = Rect::new(panel.x + 4.0, row_y, panel.w - 8.0, row_h);
            if row.bottom() > panel.bottom() - 2.0 {
                break;
            }
            let picked = state.selected.contains(value);
            if picked {
                paint.rounded(row, 4.0, with_alpha(self.theme.accent, 0.30));
            } else if hovered(self.mouse, row) {
                paint.rounded(row, 4.0, self.theme.background_hover);
            }
            let mut lx = row.x + 10.0;
            if picked {
                icon(paint, Rect::new(lx, row.y + 8.0, 14.0, 14.0), ICON_CHECK, 12.0, self.theme.text_bright);
                lx += 18.0;
            }
            let text = if description.is_empty() {
                label.clone()
            } else {
                format!("{label} — {description}")
            };
            paint.text_clipped(lx, row.y + 8.0, &text, 12.0, self.theme.text_normal, false, row.right() - lx - 8.0);
            self.hit.select_rows.push((value.clone(), row));
            row_y += row_h;
        }
    }

    /// Draw a line of text, painting emoji codepoints as Twemoji images (the
    /// font atlas has no colour emoji glyphs).
    #[allow(clippy::too_many_arguments)]
    /// One content line with mention tokens colored like Discord:
    /// accent text for others, a highlighted pill for mentions of the
    /// account itself.
    fn draw_content_line(&mut self, paint: &mut Paint, x: f32, baseline: f32, line: &str, color: Color, plan: &MsgPlan, width: f32) {
        if plan.mentions.is_empty() && !line.contains("http") {
            self.draw_emoji_text(paint, x, baseline, line, MSG_FONT, color, false, width);
            return;
        }
        let mut tokens: Vec<(&String, bool)> = plan
            .mentions
            .iter()
            .map(|t| (t, plan.self_mentions.contains(t)))
            .collect();
        tokens.sort_by_key(|(t, _)| std::cmp::Reverse(t.len()));
        let mention_color = mix(self.theme.accent, self.theme.text_bright, 0.35);
        let mut cursor = x;
        let mut plain_start = 0usize;
        let mut i = 0usize;
        let bytes = line.as_bytes();
        while i < line.len() {
            // URLs linkify like Discord: link color plus a click target.
            let url_token: Option<&str> = if bytes[i] == b'h'
                && (i == 0
                    || line[..i]
                        .chars()
                        .last()
                        .map(|p| p.is_whitespace() || matches!(p, '(' | '[' | '{' | '"' | '\'' | '<'))
                        .unwrap_or(false))
            {
                let rest = &line[i..];
                if rest.starts_with("http://") || rest.starts_with("https://") {
                    let end = rest
                        .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\''))
                        .unwrap_or(rest.len());
                    let mut tok = &rest[..end];
                    while let Some(last) = tok.chars().last() {
                        if ".,;:!?".contains(last)
                            || (last == ')' && !tok.contains('('))
                            || (last == ']' && !tok.contains('['))
                        {
                            tok = &tok[..tok.len() - last.len_utf8()];
                        } else {
                            break;
                        }
                    }
                    (tok.len() > 8).then_some(tok)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(url) = url_token {
                if i > plain_start {
                    let seg = &line[plain_start..i];
                    self.draw_emoji_text(paint, cursor, baseline, seg, MSG_FONT, color, false, (width - (cursor - x)).max(0.0));
                    cursor += text_width(seg, MSG_FONT, false);
                }
                let w = text_width(url, MSG_FONT, false);
                self.draw_emoji_text(paint, cursor, baseline, url, MSG_FONT, self.theme.text_link, false, (width - (cursor - x)).max(0.0));
                let rect = Rect::new(cursor, baseline - MSG_FONT * 0.98, w, MSG_FONT * 1.22);
                self.hit.link_buttons.push((url.to_string(), rect));
                cursor += w;
                i += url.len();
                plain_start = i;
                continue;
            }
            let mut matched: Option<(&String, bool)> = None;
            if bytes[i] == b'@' || bytes[i] == b'#' {
                for (token, is_self) in &tokens {
                    if line[i..].starts_with(token.as_str()) {
                        matched = Some((token, *is_self));
                        break;
                    }
                }
            }
            match matched {
                Some((token, is_self)) => {
                    if i > plain_start {
                        let seg = &line[plain_start..i];
                        self.draw_emoji_text(paint, cursor, baseline, seg, MSG_FONT, color, false, (width - (cursor - x)).max(0.0));
                        cursor += text_width(seg, MSG_FONT, false);
                    }
                    let w = text_width(token, MSG_FONT, false);
                    if is_self {
                        let pill = Rect::new(cursor - 3.0, baseline - MSG_FONT * 0.98, w + 10.0, MSG_FONT * 1.22);
                        paint.rounded(pill, 4.0, with_alpha(self.theme.accent, 0.5));
                        self.draw_emoji_text(paint, cursor + 2.0, baseline, token, MSG_FONT, [1.0; 4], false, (width - (cursor - x)).max(0.0));
                        cursor += w + 10.0;
                    } else {
                        self.draw_emoji_text(paint, cursor, baseline, token, MSG_FONT, mention_color, false, (width - (cursor - x)).max(0.0));
                        cursor += w;
                    }
                    i += token.len();
                    plain_start = i;
                }
                None => {
                    i += line[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                }
            }
        }
        if plain_start < line.len() {
            let seg = &line[plain_start..];
            self.draw_emoji_text(paint, cursor, baseline, seg, MSG_FONT, color, false, (width - (cursor - x)).max(0.0));
        }
    }

    fn draw_emoji_text(
        &mut self,
        paint: &mut Paint,
        x: f32,
        baseline: f32,
        text: &str,
        size: f32,
        color: Color,
        mono: bool,
        max_width: f32,
    ) {
        let mut cursor = x;
        let mut run = String::new();
        let mut run_x = x;
        for c in text.chars() {
            if matches!(c, '\u{200D}' | '\u{FE0E}' | '\u{FE0F}') {
                continue;
            }
            if cursor - x > max_width {
                break;
            }
            let advance = text_width(&c.to_string(), size, mono);
            if crate::widgets::is_emoji(c) {
                if !run.is_empty() {
                    paint.text(run_x, baseline, &run, size, color, mono);
                    run.clear();
                }
                if let Some(url) = crate::media::twemoji_url(&c.to_string()) {
                    let id = crate::media::url_id(&url);
                    self.media.request(id, url, 36);
                    match self.media.get(id) {
                        Some(image) => {
                            let (w, h, rgba) = (image.width, image.height, image.rgba.clone());
                            paint.image(
                                id,
                                Rect::new(cursor, baseline - size * 0.92, size, size),
                                w,
                                h,
                                rgba,
                                [1.0; 4],
                                0.0,
                            );
                        }
                        // No Twemoji asset (new emoji, failed fetch): draw the
                        // character itself rather than leaving a blank hole.
                        // Paint::text drops emoji, so use a visible marker.
                        None => paint.text(cursor, baseline, "?", size, color, mono),
                    }
                } else {
                    paint.text(cursor, baseline, "?", size, color, mono);
                }
                cursor += advance;
                run_x = cursor;
            } else {
                if run.is_empty() {
                    run_x = cursor;
                }
                run.push(c);
                cursor += advance;
            }
        }
        if !run.is_empty() {
            paint.text(run_x, baseline, &run, size, color, mono);
        }
    }

    fn draw_composer(&mut self, paint: &mut Paint, composer: Rect, inner_width: f32, banners: f32) {
        if let Some(channel_id) = self.active_channel {
            if let Some(remaining) = self.slowmode_remaining(channel_id) {
                let bar = Rect::new(composer.x, composer.y, composer.w, composer.h.min(46.0));
                paint.rounded(bar, 8.0, with_alpha(self.theme.background_input, 0.6));
                let secs = remaining.as_secs_f32().ceil() as u64;
                paint.text_in(
                    bar,
                    &format!("Slowmode is enabled - try again in {secs}s"),
                    12.0,
                    self.theme.text_muted,
                    false,
                    bar.w - 20.0,
                );
                return;
            }
        }
        if !self.can_send_here() {
            let bar = Rect::new(composer.x, composer.y, composer.w, composer.h.min(46.0));
            paint.rounded(bar, 8.0, with_alpha(self.theme.background_input, 0.6));
            paint.text_in(
                bar,
                "You do not have permission to send messages in this channel.",
                12.0,
                self.theme.text_muted,
                false,
                bar.w - 20.0,
            );
            return;
        }
        paint.rounded(composer, 8.0, self.theme.background_input);
        let mut y = composer.y + 6.0;
        if banners > 0.0 {
            if let Some(reply) = &self.reply_to {
                paint.text_clipped(
                    composer.x + 12.0,
                    y + 11.0,
                    &format!("Replying to {} - Esc to cancel", reply.author),
                    11.0,
                    self.theme.text_muted,
                    false,
                    (inner_width - 96.0).max(40.0),
                );
                let chip = Rect::new(composer.right() - 92.0, y + 1.0, 82.0, 16.0);
                paint.rounded(chip, 8.0, if self.reply_mention { with_alpha(self.theme.accent, 0.30) } else { self.theme.background_secondary });
                paint.centered_text(
                    chip.x + chip.w / 2.0,
                    chip.y + 4.0,
                    if self.reply_mention { "@ping on" } else { "no ping" },
                    10.0,
                    if self.reply_mention { self.theme.text_bright } else { self.theme.text_muted },
                    false,
                );
                self.hit.reply_mention_toggle = chip;
                y += 18.0;
            }
            if self.editing.is_some() {
                paint.text_clipped(
                    composer.x + 12.0,
                    y + 11.0,
                    "Editing message - Enter saves, Esc cancels",
                    11.0,
                    self.theme.warning,
                    false,
                    inner_width,
                );
                y += 18.0;
            }
            if !self.attachments.is_empty() {
                let files: Vec<(usize, String, u64)> = self
                    .attachments
                    .iter()
                    .enumerate()
                    .map(|(index, path)| {
                        (
                            index,
                            path.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_string(),
                            std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
                        )
                    })
                    .collect();
                for (index, name, size) in files {
                    paint.text_clipped(
                        composer.x + 12.0,
                        y + 11.0,
                        &format!(
                            "[{}] {name} ({})",
                            match media_kind(&name, None) {
                                MediaKind::Audio => "audio",
                                MediaKind::Video => "video",
                                MediaKind::Other => "file",
                            },
                            human_size(size)
                        ),
                        11.0,
                        self.theme.text_link,
                        false,
                        inner_width - 30.0,
                    );
                    let remove = Rect::new(composer.right() - 30.0, y, 18.0, 16.0);
                    icon(paint, remove, ICON_CLOSE, 11.0, self.theme.danger);
                    self.hit.attachment_remove.push((index, remove));
                    y += 18.0;
                }
            }
            paint.rect(
                Rect::new(composer.x + 12.0, y - 3.0, composer.w - 24.0, 1.0),
                with_alpha(self.theme.text_muted, 0.2),
            );
            y += 4.0;
        }
        let text_y = y + 2.0;
        let display = display_text(&self.composer.text);
        if display.is_empty() {
            let placeholder = match self.active_channel {
                Some(id) => format!("Message {}", self.state.channel_name(id)),
                None => "Message".into(),
            };
            paint.text_top(composer.x + 12.0, text_y, &placeholder, MSG_FONT, with_alpha(self.theme.text_muted, 0.8), false);
        } else {
            let lines = wrap_text(&display, inner_width, MSG_FONT, false);
            for (i, line) in lines.iter().take(5).enumerate() {
                self.draw_emoji_text(
                    paint,
                    composer.x + 12.0,
                    text_y + i as f32 * MSG_LINE_H + MSG_FONT * ASCENT,
                    line,
                    MSG_FONT,
                    self.theme.text_normal,
                    false,
                    inner_width,
                );
            }
        }
        if self.composer_focused {
            let prefix = display_text(&self.composer.prefix());
            let prefix_lines = wrap_text(&prefix, inner_width, MSG_FONT, false);
            let line = (prefix_lines.len().saturating_sub(1)).min(4);
            let col = prefix_lines.last().map(|l| text_width(l, MSG_FONT, false)).unwrap_or(0.0);
            paint.rect(
                Rect::new(
                    composer.x + 12.0 + col + 1.0,
                    text_y + line as f32 * MSG_LINE_H + 1.0,
                    1.5,
                    MSG_LINE_H - 4.0,
                ),
                self.theme.accent,
            );
        }
        let emoji_button = Rect::new(composer.right() - 36.0, composer.bottom() - 26.0, 28.0, 20.0);
        if hovered(self.mouse, emoji_button) {
            paint.rounded(emoji_button, 5.0, self.theme.background_hover);
        }
        icon(paint, emoji_button, ICON_EMOJI, 16.0, self.theme.text_muted);
        self.hit.composer_emoji = emoji_button;
        let sticker_button = Rect::new(composer.right() - 138.0, composer.bottom() - 26.0, 28.0, 20.0);
        if hovered(self.mouse, sticker_button) {
            paint.rounded(sticker_button, 5.0, self.theme.background_hover);
        }
        icon(paint, sticker_button, ICON_STICKER, 16.0, self.theme.text_muted);
        self.hit.composer_sticker = sticker_button;
        let gif_button = Rect::new(composer.right() - 70.0, composer.bottom() - 26.0, 28.0, 20.0);
        if hovered(self.mouse, gif_button) {
            paint.rounded(gif_button, 5.0, self.theme.background_hover);
        }
        icon(paint, gif_button, ICON_GIF, 16.0, self.theme.text_muted);
        self.hit.composer_gif = gif_button;
        let poll_button = Rect::new(composer.right() - 172.0, composer.bottom() - 26.0, 28.0, 20.0);
        if hovered(self.mouse, poll_button) {
            paint.rounded(poll_button, 5.0, self.theme.background_hover);
        }
        icon(paint, poll_button, ICON_POLL, 16.0, if self.poll_compose { self.theme.accent } else { self.theme.text_muted });
        self.hit.composer_poll = poll_button;
        let file_button = Rect::new(composer.right() - 104.0, composer.bottom() - 26.0, 28.0, 20.0);
        if hovered(self.mouse, file_button) {
            paint.rounded(file_button, 5.0, self.theme.background_hover);
        }
        icon(paint, file_button, ICON_ATTACH, 16.0, self.theme.text_muted);
        self.hit.composer_file = file_button;
    }

    fn draw_members(&mut self, paint: &mut Paint, area: Rect) {
        if self.profile.is_some() {
            let old_layer = paint.layer;
            paint.layer = 1.0;
            self.draw_profile(paint, area);
            paint.layer = old_layer;
            return;
        }
        let Some(guild_id) = self.active_guild else { return };
        let old_clip = paint.clip;
        paint.clip = Some(area);
        let rows = self.state.member_rows(guild_id);
        let online = rows.iter().filter(|r| r.status != "offline").count();
        // Panel background is painted (rounded) by draw_main.
        paint.text_top(area.x + 16.0, area.y + 15.0, "Members", 15.0, self.theme.text_bright, false);
        paint.text_top(
            area.x + 16.0,
            area.y + 34.0,
            &format!("{online} online - {}", rows.len()),
            11.0,
            self.theme.text_muted,
            false,
        );
        paint.rect(
            Rect::new(area.x + 8.0, area.y + HEADER_H - 1.0, area.w - 16.0, 1.0),
            with_alpha(self.theme.border, 0.8),
        );
        let mouse = self.mouse;
        let mut y = HEADER_H + 8.0 - self.member_scroll;
        let mut max_y = HEADER_H;
        for row in &rows {
            let rect = Rect::new(area.x + 8.0, y, area.w - 16.0, 30.0);
            y += 30.0;
            max_y = max_y.max(rect.bottom());
            if rect.y < HEADER_H || rect.bottom() > area.bottom() {
                continue;
            }
            if hovered(mouse, rect) {
                paint.rounded(rect, 4.0, self.theme.background_hover);
            }
            let color = if row.status == "offline" {
                with_alpha(self.theme.text_muted, 0.8)
            } else if row.color != 0 {
                role_color(row.color)
            } else {
                self.theme.text_normal
            };
            let avatar_url = self
                .state
                .user(row.user_id)
                .and_then(|u| crate::media::avatar_url(u, 64));
            let avatar_rect = Rect::new(rect.x + 4.0, rect.y + 5.0, 20.0, 20.0);
            if self.is_speaking(row.user_id) {
                paint.circle(Vec2::new(rect.x + 14.0, rect.y + 15.0), 13.0, self.theme.success);
            }
            if !self.try_draw_avatar_image(paint, avatar_rect, avatar_url, 10.0) {
                paint.circle(Vec2::new(rect.x + 14.0, rect.y + 15.0), 10.0, avatar_color(row.user_id));
            }
            paint.circle(Vec2::new(rect.x + 22.0, rect.y + 22.0), 6.0, self.theme.background_secondary);
            paint.circle(Vec2::new(rect.x + 22.0, rect.y + 22.0), 4.5, dot_color(&self.theme, &row.status));
            paint.text_in(Rect::new(rect.x + 32.0, rect.y, rect.w - 40.0, rect.h), &row.name, 13.0, color, false, rect.w - 40.0);
            let mut chip_x = rect.x + 32.0 + text_width(&row.name, 13.0, false) + 6.0;
            if self.is_streaming(row.user_id) {
                let chip_w = text_width("LIVE", 9.0, true) + 8.0;
                let chip = Rect::new(chip_x, rect.y + 8.0, chip_w, 14.0);
                if chip.right() < rect.right() - 4.0 {
                    paint.rounded(chip, 3.0, self.theme.danger);
                    paint.centered_text(chip.x + chip.w / 2.0, chip.y + 11.0, "LIVE", 9.0, [1.0; 4], true);
                    // Clicking the chip watches the stream (same hit
                    // path as the voice sidebar's Watch button).
                    if let Some(key) = self.streams.values().find(|s| s.owner_id() == Some(row.user_id)).map(|s| s.stream_key.clone()) {
                        self.hit.stream_watch.push((key, chip));
                    }
                }
                chip_x += chip_w + 4.0;
            }
            if row.bot {
                let chip_w = text_width("BOT", 9.0, true) + 8.0;
                let chip = Rect::new(chip_x, rect.y + 8.0, chip_w, 14.0);
                if chip.right() < rect.right() - 4.0 {
                    paint.rounded(chip, 3.0, self.theme.accent);
                    paint.centered_text(chip.x + chip.w / 2.0, chip.y + 11.0, "BOT", 9.0, [1.0; 4], true);
                }
                chip_x += chip_w + 4.0;
            }
            if row.timed_out {
                let label = "Timed out";
                let chip_w = text_width(label, 9.0, true) + 8.0;
                let chip = Rect::new(chip_x, rect.y + 8.0, chip_w, 14.0);
                if chip.right() < rect.right() - 4.0 {
                    paint.rounded(chip, 3.0, with_alpha(self.theme.warning, 0.85));
                    paint.centered_text(chip.x + chip.w / 2.0, chip.y + 11.0, label, 9.0, [0.0, 0.0, 0.0, 1.0], true);
                }
            }
            self.hit.member_rows.push((row.user_id, rect));
        }
        self.max_member_scroll = (max_y + self.member_scroll - area.bottom() + 12.0).max(0.0);
        self.member_scroll = self.member_scroll.clamp(0.0, self.max_member_scroll);
        paint.clip = old_clip;
    }

    /// Friends list (Friends button in the DM sidebar).
    fn draw_friends(&mut self, paint: &mut Paint, chat: Rect) {
        use wcord_core::discord::model::{
            RELATIONSHIP_BLOCKED, RELATIONSHIP_FRIEND, RELATIONSHIP_INCOMING, RELATIONSHIP_OUTGOING,
        };
        let old_clip = paint.clip;
        paint.clip = Some(chat);
        paint.rounded(
            Rect::new(chat.x, chat.y, chat.w, HEADER_H),
            PANEL_RADIUS,
            self.theme.background_primary,
        );
        paint.rounded(
            Rect::new(chat.x, chat.y + HEADER_H + FRAME_GAP, chat.w, chat.h - HEADER_H - FRAME_GAP),
            PANEL_RADIUS,
            self.theme.background_primary,
        );
        paint.text_top(chat.x + 16.0, chat.y + 15.0, "Friends", 15.0, self.theme.text_bright, false);

        let relationships = self.relationships.clone();
        let sections: [(&str, u8); 4] = [
            ("Pending", RELATIONSHIP_INCOMING),
            ("Friends", RELATIONSHIP_FRIEND),
            ("Outgoing", RELATIONSHIP_OUTGOING),
            ("Blocked", RELATIONSHIP_BLOCKED),
        ];
        // Add friend by username, like Discord's friends header.
        let add_input = Rect::new(chat.x + 16.0, HEADER_H + 10.0, (chat.w - 32.0 - 92.0).max(80.0), 30.0);
        paint.rounded(add_input, 6.0, self.theme.background_input);
        paint.bordered(add_input, 6.0, [0.0; 4], 1.0, with_alpha(self.theme.accent, 0.6));
        if self.friend_input.text.is_empty() {
            paint.text_in(add_input, "Add friend by username", 12.0, with_alpha(self.theme.text_muted, 0.8), false, add_input.w - 16.0);
        } else {
            paint.text_in(add_input, &self.friend_input.text, 13.0, self.theme.text_normal, false, add_input.w - 16.0);
        }
        self.hit.friend_add_input = add_input;
        let add_button = Rect::new(add_input.right() + 8.0, add_input.y, 84.0, 30.0);
        paint.rounded(add_button, 6.0, if hovered(self.mouse, add_button) { lighten(self.theme.accent, 0.1) } else { self.theme.accent });
        paint.centered_text(add_button.x + add_button.w / 2.0, add_button.y + 7.0, "Add friend", 12.0, [1.0; 4], false);
        self.hit.friend_add_button = add_button;

        let mut y = add_input.bottom() + 12.0;
        for (title, kind) in sections {
            let mut entries: Vec<&wcord_core::discord::model::Relationship> =
                relationships.iter().filter(|r| r.kind == kind).collect();
            if entries.is_empty() {
                continue;
            }
            if kind == RELATIONSHIP_FRIEND {
                entries.sort_by_key(|r| {
                    (self.state.status_of(r.user.id) == "offline", r.user.display_name().to_lowercase())
                });
            }
            let color = match kind {
                RELATIONSHIP_INCOMING => self.theme.warning,
                RELATIONSHIP_BLOCKED => self.theme.danger,
                _ => self.theme.text_muted,
            };
            paint.text_top(chat.x + 16.0, y, &format!("{title} - {}", entries.len()), 12.0, color, false);
            if kind == RELATIONSHIP_INCOMING {
                let accept_all = Rect::new(chat.right() - 92.0, y - 2.0, 78.0, 18.0);
                paint.rounded(accept_all, 5.0, with_alpha(self.theme.success, if hovered(self.mouse, accept_all) { 0.42 } else { 0.22 }));
                paint.text_in(accept_all, "Accept all", 10.0, self.theme.success, false, 78.0);
                self.hit.friend_accept_all = accept_all;
            }
            y += 22.0;
            for relationship in entries {
                let rect = Rect::new(chat.x + 8.0, y, chat.w - 16.0, 44.0);
                y += 46.0;
                if rect.bottom() > chat.bottom() {
                    continue;
                }
                if hovered(self.mouse, rect) {
                    paint.rounded(rect, 6.0, self.theme.background_hover);
                }
                let user = &relationship.user;
                let avatar = crate::media::avatar_url(user, crate::media::AVATAR_SIZE);
                let avatar_rect = Rect::new(rect.x + 8.0, rect.y + 6.0, 32.0, 32.0);
                if !self.try_draw_avatar_image(paint, avatar_rect, avatar, 16.0) {
                    paint.circle(Vec2::new(rect.x + 24.0, rect.y + 22.0), 16.0, avatar_color(user.id));
                    paint.centered_text(rect.x + 24.0, rect.y + 16.0, &user.initials(), 12.0, [1.0; 4], false);
                }
                paint.circle(Vec2::new(avatar_rect.right() - 1.0, avatar_rect.bottom() - 1.0), 5.0, dot_color(&self.theme, &self.state.status_of(user.id)));
                paint.text_in(Rect::new(rect.x + 52.0, rect.y + 4.0, rect.w - 70.0, 20.0), user.display_name(), 14.0, self.theme.text_bright, false, rect.w - 70.0);
                let subtitle = match kind {
                    RELATIONSHIP_INCOMING => "incoming friend request".to_string(),
                    RELATIONSHIP_OUTGOING => "request sent".to_string(),
                    RELATIONSHIP_BLOCKED => "blocked".to_string(),
                    _ => {
                        if let Some(custom) = self.state.custom_status_of(user.id) {
                            custom
                        } else if let Some(activity) = self.state.rich_activity_of(user.id) {
                            let verb = match activity.kind {
                                1 => "Streaming",
                                2 => "Listening to",
                                3 => "Watching",
                                5 => "Competing in",
                                _ => "Playing",
                            };
                            match activity.details.as_deref() {
                                Some(details) if !details.is_empty() => format!("{verb} {} — {details}", activity.name),
                                _ => format!("{verb} {}", activity.name),
                            }
                        } else {
                            self.state.status_of(user.id)
                        }
                    }
                };
                paint.text_in(Rect::new(rect.x + 52.0, rect.y + 22.0, rect.w - 70.0, 18.0), &subtitle, 11.0, self.theme.text_muted, false, rect.w - 70.0);
                let actions: &[(&str, FriendAction)] = match kind {
                    RELATIONSHIP_INCOMING => &[("Accept", FriendAction::Accept), ("Ignore", FriendAction::Ignore)],
                    RELATIONSHIP_OUTGOING => &[("Cancel", FriendAction::Cancel)],
                    RELATIONSHIP_BLOCKED => &[("Unblock", FriendAction::Unblock)],
                    _ => &[("Remove", FriendAction::Remove), ("Block", FriendAction::Block)],
                };
                let mut x = rect.right() - 8.0;
                for (label, action) in actions.iter().rev() {
                    let is_icon = matches!(action, FriendAction::Accept | FriendAction::Ignore);
                    let width = if is_icon { 24.0 } else { text_width(label, 10.0, false) + 16.0 };
                    x -= width;
                    let button = Rect::new(x, rect.y + 12.0, width, 20.0);
                    let color = match action {
                        FriendAction::Accept => self.theme.success,
                        FriendAction::Block | FriendAction::Remove | FriendAction::Ignore => self.theme.danger,
                        FriendAction::Unblock => self.theme.warning,
                        _ => self.theme.text_muted,
                    };
                    let alpha = if hovered(self.mouse, button) { 0.45 } else { 0.22 };
                    paint.rounded(button, 5.0, with_alpha(color, alpha));
                    if is_icon {
                        let glyph = if *action == FriendAction::Accept { ICON_CHECK } else { ICON_CLOSE };
                        icon(paint, button, glyph, 12.0, color);
                    } else {
                        paint.text_in(button, label, 10.0, color, false, width);
                    }
                    self.hit.friend_actions.push((user.id, *action, button));
                    x -= 4.0;
                }
                self.hit.friend_rows.push((user.id, rect));
            }
            y += 8.0;
        }
        if relationships.is_empty() {
            paint.text_top(chat.x + 16.0, y, "No friends loaded yet.", 12.0, self.theme.text_muted, false);
        }
        paint.clip = old_clip;
    }

    /// Profile panel (right side, replaces the member list while open).
    fn draw_profile(&mut self, paint: &mut Paint, area: Rect) {
        let Some(view) = self.profile.clone() else { return };
        let old_clip = paint.clip;
        paint.clip = Some(area);
        paint.rect(area, self.theme.background_secondary);
        paint.rect(Rect::new(area.x, area.y, area.w, HEADER_H), self.theme.background_secondary);
        paint.text_top(area.x + 16.0, 15.0, "Profile", 15.0, self.theme.text_bright, false);
        let close = Rect::new(area.right() - 36.0, 12.0, 24.0, 24.0);
        if hovered(self.mouse, close) {
            paint.rounded(close, 5.0, self.theme.background_hover);
        }
        icon(paint, close, ICON_CLOSE, 13.0, self.theme.text_normal);
        self.hit.profile_close = close;
        paint.rect(
            Rect::new(area.x, area.y + HEADER_H - 1.0, area.w, 1.0),
            with_alpha(self.theme.border, 0.8),
        );

        let Some(profile) = view.data else {
            paint.text_top(area.x + 16.0, HEADER_H + 16.0, "loading profile...", 12.0, self.theme.text_muted, false);
            paint.clip = old_clip;
            return;
        };
        let user = &profile.user;
        let banner = profile.user_profile.as_ref().and_then(|d| d.banner.clone());
        let accent = profile
            .user_profile
            .as_ref()
            .and_then(|d| d.accent_color)
            .map(role_color)
            .unwrap_or(self.theme.accent);
        let banner_rect = Rect::new(area.x + 8.0, HEADER_H + 8.0, area.w - 16.0, 64.0);
        paint.rounded(banner_rect, 8.0, accent);
        if let Some(hash) = banner {
            let url = crate::media::banner_url(user.id, &hash, 600);
            let id = crate::media::url_id(&url);
            self.media.request(id, url, 600);
            if let Some(image) = self.media.get(id) {
                let (w, h, rgba) = (image.width, image.height, image.rgba.clone());
                paint.image(id, banner_rect, w, h, rgba, [1.0; 4], 8.0);
            }
        }
        let avatar_rect = Rect::new(area.x + 16.0, banner_rect.bottom() - 24.0, 64.0, 64.0);
        let avatar = crate::media::avatar_url(user, crate::media::AVATAR_SIZE);
        if !self.try_draw_avatar_image(paint, avatar_rect, avatar, 32.0) {
            paint.circle(Vec2::new(avatar_rect.x + 32.0, avatar_rect.y + 32.0), 32.0, avatar_color(user.id));
            paint.centered_text(avatar_rect.x + 32.0, avatar_rect.y + 24.0, &user.initials(), 18.0, [1.0; 4], false);
        }
        // Own profile: pencil button over the avatar's corner.
        if self.state.me.as_ref().map(|me| me.id) == Some(user.id) {
            let btn = Rect::new(avatar_rect.right() - 10.0, avatar_rect.bottom() - 10.0, 24.0, 24.0);
            let center = Vec2::new(btn.x + btn.w / 2.0, btn.y + btn.h / 2.0);
            let bg = if hovered(self.mouse, btn) {
                lighten(self.theme.accent, 0.1)
            } else {
                self.theme.accent
            };
            paint.circle(center, 12.0, bg);
            paint.circle(center, 12.0, self.theme.background_secondary);
            paint.rounded(Rect::new(center.x - 11.0, center.y - 11.0, 22.0, 22.0), 11.0, bg);
            icon(paint, Rect::new(center.x - 7.0, center.y - 7.0, 14.0, 14.0), ICON_EDIT, 11.0, [1.0; 4]);
            self.hit.profile_avatar_btn = btn;
        }
        let mut y = avatar_rect.bottom() + 6.0;
        paint.text_top(area.x + 16.0, y, user.display_name(), 18.0, self.theme.text_bright, false);
        y += 24.0;
        paint.text_top(area.x + 16.0, y, &format!("@{}", user.username), 12.0, self.theme.text_muted, false);
        y += 20.0;
        if let Some(custom) = self.state.custom_status_of(user.id) {
            paint.text_top(area.x + 16.0, y, &custom, 12.0, self.theme.text_normal, false);
            y += 18.0;
        }
        if let Some(activity) = self.state.rich_activity_of(user.id).cloned() {
            let verb = match activity.kind {
                1 => "STREAMING",
                2 => "LISTENING TO",
                3 => "WATCHING",
                5 => "COMPETING IN",
                _ => "PLAYING",
            };
            paint.text_top(area.x + 16.0, y, verb, 10.0, self.theme.text_muted, true);
            y += 16.0;
            paint.text_clipped(area.x + 16.0, y, &activity.name, 13.0, self.theme.text_bright, true, area.w - 32.0);
            y += 18.0;
            if let Some(details) = &activity.details {
                if !details.is_empty() {
                    paint.text_clipped(area.x + 16.0, y, details, 12.0, self.theme.text_muted, false, area.w - 32.0);
                    y += 16.0;
                }
            }
            if let Some(state_text) = &activity.state {
                if !state_text.is_empty() {
                    paint.text_clipped(area.x + 16.0, y, state_text, 12.0, self.theme.text_muted, false, area.w - 32.0);
                    y += 16.0;
                }
            }
            if let Some(start) = activity.timestamps.as_ref().and_then(|t| t.start) {
                let elapsed = now_millis().saturating_sub(start) / 1000;
                let h = elapsed / 3600;
                let m = (elapsed % 3600) / 60;
                let s = elapsed % 60;
                let label = if h > 0 { format!("{h}:{m:02}:{s:02} elapsed") } else { format!("{m}:{s:02} elapsed") };
                paint.text_top(area.x + 16.0, y, &label, 11.0, self.theme.text_muted, false);
                y += 16.0;
            }
            y += 4.0;
        }
        if self.can_edit_nickname(user.id) {
            paint.text_top(area.x + 16.0, y, "NICKNAME", 10.0, self.theme.text_muted, true);
            y += 16.0;
            let field = Rect::new(area.x + 16.0, y, area.w - 32.0, 32.0);
            paint.rounded(
                field,
                6.0,
                if view.nick_focus {
                    self.theme.background_input
                } else {
                    with_alpha(self.theme.background_input, 0.7)
                },
            );
            let shown = display_text(&view.nick.text);
            if shown.is_empty() {
                let hint = if view.nick_focus { "Type a nickname, Enter saves" } else { "Add a nickname" };
                paint.text_top(field.x + 10.0, field.y + 9.0, hint, 12.0, self.theme.text_muted, false);
            } else {
                paint.text_clipped(field.x + 10.0, field.y + 9.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, field.w - 20.0);
                if view.nick_focus {
                    let before: String = shown.chars().take(view.nick.cursor).collect();
                    let cx = field.x + 10.0 + text_width(&before, 12.0, false);
                    paint.rounded(Rect::new(cx, field.y + 8.0, 2.0, 16.0), 1.0, self.theme.accent);
                }
            }
            self.hit.profile_nick_field = field;
            y += 40.0;
        }
        if let Some(pronouns) = profile.user_profile.as_ref().and_then(|d| d.pronouns.clone()) {
            paint.text_top(area.x + 16.0, y, &pronouns, 12.0, self.theme.text_muted, false);
            y += 18.0;
        }

        // Role pills from the guild member. With Manage Roles (and
        // looking at someone else) every assignable role is listed
        // and clicking toggles it, like Discord's popout editor.
        if let (Some(member), Some(guild_id)) = (&profile.guild_member, self.active_guild) {
            if let Some(guild) = self.state.guilds.get(&guild_id) {
                let (can_manage, limit) = self.role_management(guild_id);
                let manageable = can_manage
                    && self.state.me.as_ref().map(|me| me.id) != Some(user.id);
                if manageable {
                    let mut assignable: Vec<&wcord_core::discord::model::Role> = guild
                        .roles
                        .iter()
                        .filter(|role| role.id != guild.id && !role.managed && role.position < limit)
                        .collect();
                    assignable.sort_by_key(|role| std::cmp::Reverse(role.position));
                    let mut x = area.x + 16.0;
                    let mut row_y = y;
                    let mut rows = 0;
                    for role in &assignable {
                        let w = text_width(&role.name, 10.0, false) + 14.0;
                        if x + w > area.right() - 12.0 {
                            x = area.x + 16.0;
                            row_y += 22.0;
                            rows += 1;
                            if rows > 2 {
                                break;
                            }
                        }
                        let assigned = member.roles.contains(&role.id);
                        let pill = Rect::new(x, row_y, w, 18.0);
                        let bg = if assigned {
                            with_alpha(role_color(role.color), 0.35)
                        } else {
                            self.theme.background_tertiary
                        };
                        paint.rounded(pill, 9.0, if hovered(self.mouse, pill) { lighten(bg, 0.15) } else { bg });
                        let text_color = if assigned { self.theme.text_normal } else { with_alpha(self.theme.text_muted, 0.75) };
                        paint.text_in(pill, &role.name, 10.0, text_color, false, w);
                        self.hit.profile_role_pills.push((role.id, pill));
                        x += w + 6.0;
                    }
                    if !assignable.is_empty() {
                        y = row_y + 26.0;
                    }
                } else {
                    let mut roles: Vec<&wcord_core::discord::model::Role> = guild
                        .roles
                        .iter()
                        .filter(|role| member.roles.contains(&role.id) && role.id != guild.id)
                        .collect();
                    roles.sort_by_key(|role| std::cmp::Reverse(role.position));
                    let mut x = area.x + 16.0;
                    let mut drawn = false;
                    for role in roles.iter().take(6) {
                        let w = text_width(&role.name, 10.0, false) + 14.0;
                        if x + w > area.right() - 12.0 {
                            break;
                        }
                        let pill = Rect::new(x, y, w, 18.0);
                        paint.rounded(pill, 9.0, with_alpha(role_color(role.color), 0.35));
                        paint.text_in(pill, &role.name, 10.0, self.theme.text_normal, false, w);
                        x += w + 6.0;
                        drawn = true;
                    }
                    if drawn {
                        y += 26.0;
                    }
                }
            }
        }

        if let Some(bio) = profile.user_profile.as_ref().and_then(|d| d.bio.clone()) {
            if !bio.trim().is_empty() {
                for line in wrap_text(&bio, area.w - 32.0, 12.0, false).into_iter().take(6) {
                    paint.text_top(area.x + 16.0, y, &line, 12.0, self.theme.text_normal, false);
                    y += 17.0;
                }
                y += 6.0;
            }
        }
        if !profile.mutual_guilds.is_empty() {
            paint.text_top(area.x + 16.0, y, &format!("{} mutual server(s)", profile.mutual_guilds.len()), 11.0, self.theme.text_muted, false);
            y += 16.0;
            for mutual in profile.mutual_guilds.iter().take(5) {
                let name = self
                    .state
                    .guilds
                    .get(&mutual.id)
                    .map(|guild| guild.name.clone())
                    .unwrap_or_else(|| mutual.id.to_string());
                paint.text_top(area.x + 16.0, y, &format!("- {name}"), 11.0, self.theme.text_muted, false);
                y += 15.0;
            }
            y += 6.0;
        }
        if let Some(joined) = profile.guild_member.as_ref().and_then(|m| m.joined_at.as_ref()) {
            let date = joined.split('T').next().unwrap_or(joined);
            paint.text_top(area.x + 16.0, y, &format!("Member since {date}"), 11.0, self.theme.text_muted, false);
            y += 18.0;
        }

        // Private note about this user (only visible to us), editable
        // in place like Discord's popout note field. Not shown on
        // our own profile.
        if self.state.me.as_ref().map(|me| me.id) != Some(user.id) {
        paint.text_top(area.x + 16.0, y, "NOTE", 10.0, self.theme.text_muted, true);
        y += 16.0;
        {
            let field = Rect::new(area.x + 16.0, y, area.w - 32.0, 32.0);
            paint.rounded(
                field,
                6.0,
                if view.note_focus {
                    self.theme.background_input
                } else {
                    with_alpha(self.theme.background_input, 0.7)
                },
            );
            let shown = display_text(&view.note.text);
            if shown.is_empty() {
                let hint = if view.note_focus { "Type a note, Enter saves" } else { "Click to add a note" };
                paint.text_top(field.x + 10.0, field.y + 9.0, hint, 12.0, self.theme.text_muted, false);
            } else {
                paint.text_clipped(field.x + 10.0, field.y + 9.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, field.w - 20.0);
                if view.note_focus {
                    let before: String = shown.chars().take(view.note.cursor).collect();
                    let cx = field.x + 10.0 + text_width(&before, 12.0, false);
                    paint.rounded(Rect::new(cx, field.y + 8.0, 2.0, 16.0), 1.0, self.theme.accent);
                }
            }
            self.hit.profile_note_field = field;
            y += 40.0;
        }
        } else {
            // Own profile: editable bio instead of the private note.
            paint.text_top(area.x + 16.0, y, "BIO", 10.0, self.theme.text_muted, true);
            y += 16.0;
            let field = Rect::new(area.x + 16.0, y, area.w - 32.0, 32.0);
            paint.rounded(
                field,
                6.0,
                if view.bio_focus {
                    self.theme.background_input
                } else {
                    with_alpha(self.theme.background_input, 0.7)
                },
            );
            let shown = display_text(&view.bio.text);
            if shown.is_empty() {
                let hint = if view.bio_focus { "Type a bio, Enter saves" } else { "Click to add a bio" };
                paint.text_top(field.x + 10.0, field.y + 9.0, hint, 12.0, self.theme.text_muted, false);
            } else {
                paint.text_clipped(field.x + 10.0, field.y + 9.0 + 12.0 * ASCENT, &shown, 12.0, self.theme.text_normal, false, field.w - 20.0);
                if view.bio_focus {
                    let before: String = shown.chars().take(view.bio.cursor).collect();
                    let cx = field.x + 10.0 + text_width(&before, 12.0, false);
                    paint.rounded(Rect::new(cx, field.y + 8.0, 2.0, 16.0), 1.0, self.theme.accent);
                }
            }
            self.hit.profile_bio_field = field;
            y += 40.0;
        }

        let message = Rect::new(area.x + 16.0, (area.bottom() - 46.0).max(y + 6.0), area.w - 32.0, 32.0);
        let color = if hovered(self.mouse, message) {
            lighten(self.theme.accent, 0.1)
        } else {
            self.theme.accent
        };
        paint.rounded(message, 6.0, color);
        paint.centered_text(message.x + message.w / 2.0, message.y + 8.0, "Message", 12.0, [1.0; 4], false);
        self.hit.profile_message = message;
        paint.clip = old_clip;
    }


    // -------------------------------------------------------------- search

    fn draw_search(&mut self, paint: &mut Paint, screen: Rect) {
        paint.rect(screen, [0.0, 0.0, 0.0, 0.5]);
        let panel_w = (screen.w - 40.0).min(560.0);
        let panel_h = (screen.h - 120.0).max(220.0);
        let panel = Rect::new(
            screen.x + (screen.w - panel_w) / 2.0,
            screen.y + 60.0,
            panel_w,
            panel_h,
        );
        paint.rounded(panel, 10.0, self.theme.background_primary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.text_muted, 0.35));
        self.hit.search_panel = panel;

        let input = Rect::new(panel.x + 16.0, panel.y + 16.0, panel.w - 32.0, 36.0);
        paint.rounded(input, 6.0, self.theme.background_input);
        paint.bordered(input, 6.0, [0.0; 4], 1.0, with_alpha(self.theme.accent, 0.7));
        self.hit.search_input = input;
        let display = display_text(&self.search.text);
        if display.is_empty() {
            paint.text_top(input.x + 12.0, input.y + 9.0, "Search cached messages", 14.0, with_alpha(self.theme.text_muted, 0.8), false);
        } else {
            paint.text_top(input.x + 12.0, input.y + 9.0, &display, 14.0, self.theme.text_normal, false);
        }
        let prefix = display_text(&self.search.prefix());
        paint.rect(
            Rect::new(input.x + 12.0 + text_width(&prefix, 14.0, false) + 1.0, input.y + 8.0, 1.5, 19.0),
            self.theme.accent,
        );

        paint.text_top(
            panel.x + 20.0,
            panel.y + 60.0,
            &format!("{} result(s)", self.search_results.len()),
            11.0,
            self.theme.text_muted,
            false,
        );

        let mut y = panel.y + 80.0;
        for (index, hit) in self.search_results.iter().enumerate() {
            let row = Rect::new(panel.x + 8.0, y, panel.w - 16.0, 40.0);
            if row.bottom() > panel.bottom() - 30.0 {
                break;
            }
            let selected = index == self.search_selected;
            if selected {
                paint.rounded(row, 5.0, with_alpha(self.theme.accent, 0.25));
            } else if hovered(self.mouse, row) {
                paint.rounded(row, 5.0, self.theme.background_hover);
            }
            paint.text_clipped(
                row.x + 10.0,
                row.y + 12.0,
                &format!("#{} - {}", hit.channel, hit.author),
                12.0,
                self.theme.text_bright,
                false,
                row.w - 70.0,
            );
            paint.text_clipped(
                row.x + 10.0,
                row.y + 27.0,
                &hit.snippet,
                11.0,
                self.theme.text_muted,
                false,
                row.w - 70.0,
            );
            paint.text_top(row.right() - 52.0, row.y + 10.0, &hit.timestamp, 10.0, self.theme.text_muted, false);
            self.hit.search_rows.push((index, row));
            y += 44.0;
        }
        paint.text_top(
            panel.x + 20.0,
            panel.bottom() - 20.0,
            "Enter jump - Up/Down select - Esc close",
            10.0,
            with_alpha(self.theme.text_muted, 0.8),
            false,
        );
    }

    // -------------------------------------------------------------- settings

    fn draw_settings(&mut self, paint: &mut Paint, screen: Rect) {
        // Discord-style full-window settings: vertical nav on the left,
        // content on the right.
        paint.rect(screen, [0.0, 0.0, 0.0, 0.5]);
        let panel = screen.inset(28.0);
        self.hit.settings_panel = panel;
        paint.rounded(panel, 10.0, self.theme.background_primary);
        paint.bordered(panel, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.text_muted, 0.3));

        let nav_w = (screen.w * 0.17).clamp(200.0, 260.0);
        let nav = Rect::new(panel.x, panel.y, nav_w, panel.h);
        paint.rounded(nav, 10.0, self.theme.background_secondary);
        // User header like Discord's settings nav: avatar, name, Edit Profiles.
        if let Some(me) = self.state.me.clone() {
            let avatar_c = Vec2::new(nav.x + 34.0, nav.y + 34.0);
            paint.circle(avatar_c, 17.0, avatar_color(me.id));
            paint.centered_text(avatar_c.x, avatar_c.y - 6.0, &me.initials(), 12.0, [1.0; 4], true);
            paint.text_top(nav.x + 60.0, nav.y + 20.0, me.display_name(), 14.0, self.theme.text_bright, true);
            let link = Rect::new(nav.x + 60.0, nav.y + 37.0, 110.0, 16.0);
            let link_color = if hovered(self.mouse, link) { self.theme.text_bright } else { self.theme.text_muted };
            paint.text_top(link.x, link.y + 2.0, "Edit Profiles", 11.0, link_color, false);
            self.hit.settings_profile_link = link;
        } else {
            paint.text_top(nav.x + 20.0, nav.y + 18.0, "Settings", 17.0, self.theme.text_bright, false);
        }

        // Nav search: filters the tab list below by label/aliases.
        let search = Rect::new(nav.x + 20.0, nav.y + 62.0, nav.w - 40.0, 30.0);
        paint.rounded(search, 6.0, self.theme.background_input);
        if self.settings_search_focus {
            paint.bordered(search, 6.0, [0.0; 4], 1.0, self.theme.accent);
        }
        icon(paint, Rect::new(search.x + 8.0, search.y + 7.0, 16.0, 16.0), ICON_SEARCH, 13.0, self.theme.text_muted);
        let query = display_text(&self.settings_search.text);
        if query.is_empty() {
            paint.text_top(search.x + 30.0, search.y + 8.0, "Search", 12.0, self.theme.text_muted, false);
        } else {
            paint.text_clipped(search.x + 30.0, search.y + 8.0 + 12.0 * ASCENT, &query, 12.0, self.theme.text_normal, false, search.w - 40.0);
            if self.settings_search_focus {
                let before: String = query.chars().take(self.settings_search.cursor).collect();
                let cx = search.x + 30.0 + text_width(&before, 12.0, false);
                paint.rounded(Rect::new(cx, search.y + 7.0, 2.0, 16.0), 1.0, self.theme.accent);
            }
        }
        self.hit.settings_search_field = search;

        let close = Rect::new(panel.right() - 42.0, panel.y + 14.0, 28.0, 28.0);
        if hovered(self.mouse, close) {
            paint.rounded(close, 6.0, self.theme.background_hover);
        }
        icon(paint, close, ICON_CLOSE, 15.0, self.theme.text_normal);
        self.hit.settings_close = close;

        let tabs = [
            (Some("User Settings"), SettingsTab::Account, "Account"),
            (None, SettingsTab::Voice, "Voice & Video"),
            (None, SettingsTab::Themes, "Appearance"),
            (Some("Vencord Settings"), SettingsTab::Plugins, "Plugins"),
        ];
        let visible: Vec<bool> = tabs.iter().map(|(_, tab, label)| self.settings_tab_visible(*tab, label)).collect();
        let mut tab_y = nav.y + 104.0;
        for (index, (caption, tab, label)) in tabs.iter().enumerate() {
            if !visible[index] {
                continue;
            }
            if let Some(caption) = caption {
                tab_y += 10.0;
                paint.text_top(nav.x + 22.0, tab_y, caption, 10.0, self.theme.text_muted, true);
                tab_y += 18.0;
            }
            let (tab, label) = (*tab, *label);
            let rect = Rect::new(nav.x + 10.0, tab_y, nav.w - 20.0, 34.0);
            let active = self.settings_tab == tab;
            if active {
                paint.rounded(rect, 6.0, self.theme.background_selected);
            } else if hovered(self.mouse, rect) {
                paint.rounded(rect, 6.0, self.theme.background_hover);
            }
            paint.text_in(
                Rect::new(rect.x + 12.0, rect.y, rect.w - 12.0, rect.h),
                label,
                13.0,
                if active { self.theme.text_bright } else { self.theme.text_normal },
                false,
                rect.w - 12.0,
            );
            self.hit.settings_tabs.push((tab, rect));
            tab_y += 38.0;
        }

        let body = Rect::new(nav.right(), panel.y, panel.right() - nav.right(), panel.h);
        let heading = match self.settings_tab {
            SettingsTab::Account => "Account",
            SettingsTab::Themes => "Appearance",
            SettingsTab::Plugins => "Plugins",
            SettingsTab::Voice => "Voice",
        };
        paint.text_top(body.x + 32.0, body.y + 20.0, heading, 17.0, self.theme.text_bright, false);
        paint.rect(
            Rect::new(body.x + 32.0, body.y + 52.0, body.w - 64.0, 1.0),
            with_alpha(self.theme.border, 0.8),
        );
        let content_w = (body.w - 64.0).min(740.0);
        let content = Rect::new(
            body.x + (body.w - content_w) / 2.0,
            body.y + 68.0,
            content_w,
            body.h - 88.0,
        );
        self.settings_entries.clear();
        let mut y = content.y - self.settings_scroll;
        let mut max_y = content.y;
        let mut row_index = 0usize;
        let old_clip = paint.clip;
        paint.clip = Some(content);

        match self.settings_tab {
            SettingsTab::Themes => {
                paint.text_top(content.x + 4.0, y + 2.0, "Theme", 13.0, self.theme.text_muted, false);
                y += 22.0;
                let builtins = Theme::builtins();
                for builtin in builtins {
                    let key = builtin.name.clone();
                    let active = self.config.theme == key;
                    self.settings_row(
                        paint,
                        content,
                        &mut y,
                        &mut max_y,
                        &mut row_index,
                        SettingsEntry::Theme { key: key.clone() },
                        &builtin.name,
                        "built-in",
                        active,
                    );
                }
                if !self.themes.is_empty() {
                    paint.text_top(content.x + 4.0, y + 2.0, "from themes/", 13.0, self.theme.text_muted, false);
                    y += 22.0;
                }
                let theme_files = self.themes.clone();
                for file in theme_files {
                    let active = self.config.theme == file.key;
                    let subtitle = file.path.display().to_string();
                    self.settings_row(
                        paint,
                        content,
                        &mut y,
                        &mut max_y,
                        &mut row_index,
                        SettingsEntry::Theme { key: file.key.clone() },
                        &file.name,
                        &subtitle,
                        active,
                    );
                }
                paint.text_top(
                    content.x + 4.0,
                    y + 4.0,
                    "Vencord / BetterDiscord .css themes can be dropped into the themes folder.",
                    11.0,
                    self.theme.text_muted,
                    false,
                );
                y += 20.0;
                paint.text_top(
                    content.x + 4.0,
                    y + 4.0,
                    &wcord_core::config::themes_dir().display().to_string(),
                    11.0,
                    with_alpha(self.theme.text_muted, 0.7),
                    false,
                );
                y += 20.0;
            }
            SettingsTab::Plugins => {
                let reload = Rect::new(content.x, y, 140.0, 30.0);
                if hovered(self.mouse, reload) {
                    paint.rounded(reload, 6.0, self.theme.background_hover);
                }
                paint.rounded(reload, 6.0, self.theme.background_input);
                paint.centered_text(reload.x + reload.w / 2.0, reload.y + 7.0, "Reload plugins", 12.0, self.theme.text_normal, false);
                self.hit.settings_rows.push((row_index, reload));
                self.settings_entries.push(SettingsEntry::ReloadPlugins);
                row_index += 1;
                y += 40.0;
                max_y = max_y.max(reload.bottom());

                let plugins: Vec<(String, String, String, String, bool)> = self
                    .plugins
                    .list()
                    .iter()
                    .map(|p| {
                        (
                            p.manifest.id.clone(),
                            p.manifest.name.clone(),
                            p.manifest.version.clone(),
                            p.manifest.description.clone(),
                            p.enabled,
                        )
                    })
                    .collect();
                if plugins.is_empty() {
                    paint.text_top(content.x + 4.0, y + 4.0, "No native plugins loaded.", 12.0, self.theme.text_muted, false);
                    y += 24.0;
                }
                for (id, name, version, description, enabled) in plugins {
                    let rect = Rect::new(content.x, y, content.w, 44.0);
                    if rect.y < content.bottom() && rect.bottom() > content.y {
                        if hovered(self.mouse, rect) {
                            paint.rounded(rect, 6.0, self.theme.background_hover);
                        }
                        paint.text_in(Rect::new(rect.x + 12.0, rect.y + 2.0, rect.w - 110.0, 22.0), &format!("{name}  v{version}"), 14.0, self.theme.text_bright, false, rect.w - 110.0);
                        paint.text_in(Rect::new(rect.x + 12.0, rect.y + 23.0, rect.w - 110.0, 18.0), &description, 11.0, self.theme.text_muted, false, rect.w - 110.0);
                        let pill = Rect::new(rect.right() - 70.0, rect.y + 12.0, 54.0, 20.0);
                        paint.rounded(pill, 10.0, if enabled { self.theme.success } else { self.theme.background_selected });
                        paint.centered_text(pill.x + pill.w / 2.0, pill.y + 4.0, if enabled { "on" } else { "off" }, 11.0, [1.0; 4], false);
                        self.hit.settings_rows.push((row_index, rect));
                        self.settings_entries.push(SettingsEntry::TogglePlugin { id });
                        row_index += 1;
                    }
                    max_y = max_y.max(rect.bottom());
                    y += 48.0;
                }

                y += 8.0;
                paint.text_top(content.x + 4.0, y, "Vencord compatibility", 13.0, self.theme.text_muted, false);
                y += 20.0;
                paint.text_top(
                    content.x + 4.0,
                    y,
                    "CSS themes: fully supported. JS plugins: listed when a Vencord dir is configured.",
                    11.0,
                    with_alpha(self.theme.text_muted, 0.8),
                    false,
                );
                y += 18.0;
                let vencord: Vec<(String, String, Option<&'static str>)> = self
                    .vencord_plugins
                    .iter()
                    .map(|p| (p.name.clone(), p.id.clone(), p.native))
                    .collect();
                let vencord_empty = vencord.is_empty();
                for (name, id, native) in vencord {
                    let status = native.unwrap_or("no native equivalent");
                    paint.text_clipped(content.x + 4.0, y + 11.0, &format!("{name} ({id}) - {status}"), 11.0, if native.is_some() { self.theme.success } else { self.theme.text_muted }, false, content.w - 8.0);
                    y += 18.0;
                    max_y = max_y.max(y);
                }
                if vencord_empty {
                    paint.text_top(content.x + 4.0, y, "Set vencord_dir in config.json to scan a Vencord checkout.", 11.0, with_alpha(self.theme.text_muted, 0.8), false);
                    y += 18.0;
                }
            }
            SettingsTab::Account => {
                let me = self.state.me.clone();
                if let Some(me) = me {
                    // Identity rows, matching Discord's Account page. Values
                    // come from the own-user payload (email/phone/mfa_enabled).
                    self.settings_kv_row(paint, content, &mut y, &mut max_y, &mut row_index,
                        "Username", &me.username, Some(("Edit", SettingsEntry::EditUsername)));
                    let (email_shown, has_email) = match &me.email {
                        Some(email) if self.email_revealed && !self.config.streamer_mode => (email.clone(), true),
                        Some(email) => {
                            let domain = email.rsplit_once('@').map(|(_, d)| d.to_string()).unwrap_or_default();
                            (if domain.is_empty() { "********".into() } else { format!("********@{domain}") }, true)
                        }
                        None => ("No email available".into(), false),
                    };
                    let email_rect = self.settings_kv_row(paint, content, &mut y, &mut max_y, &mut row_index,
                        "Email", &email_shown, Some(("Edit", SettingsEntry::EditEmail)));
                    if has_email && email_rect.w > 0.0 {
                        let reveal = if self.email_revealed { "Hide" } else { "Reveal" };
                        let vw = text_width(&email_shown, 13.0, false).min(email_rect.w);
                        let rw = text_width(reveal, 12.0, false);
                        let rx = email_rect.right() - vw - rw - 10.0;
                        if rx > email_rect.x {
                            paint.text_in(Rect::new(rx, email_rect.y, rw, email_rect.h), reveal, 12.0, self.theme.accent, false, rw);
                            self.hit.settings_rows.push((row_index, Rect::new(rx - 2.0, email_rect.y, rw + 4.0, email_rect.h)));
                            self.settings_entries.push(SettingsEntry::ToggleEmailReveal);
                            row_index += 1;
                        }
                    }
                    let phone_shown = me.phone.clone().filter(|p| !p.is_empty())
                        .unwrap_or_else(|| "You haven't added a phone number yet.".into());
                    self.settings_kv_row(paint, content, &mut y, &mut max_y, &mut row_index,
                        "Phone Number", &phone_shown, Some(("Add", SettingsEntry::EditPhone)));
                    self.settings_row(paint, content, &mut y, &mut max_y, &mut row_index, SettingsEntry::ToggleStreamerMode, "Streamer Mode", if self.config.streamer_mode { "On" } else { "Off" }, false);
                    paint.text_top(content.x + 4.0, y, "Hides your email and silences notifications and UI sounds.", 11.0, self.theme.text_muted, false);
                    y += 20.0;

                    y += 6.0;
                    paint.rect(Rect::new(content.x, y, content.w, 1.0), with_alpha(self.theme.border, 0.8));
                    y += 22.0;
                    paint.text_top(content.x + 4.0, y, "Password & Security", 18.0, self.theme.text_bright, false);
                    y += 34.0;
                    self.settings_kv_row(paint, content, &mut y, &mut max_y, &mut row_index,
                        "Password", "", Some(("Edit", SettingsEntry::EditPassword)));
                    let (mfa_value, mfa_button) = if me.mfa_enabled { ("Enabled", "Edit") } else { ("Not enabled", "Set up") };
                    self.settings_kv_row(paint, content, &mut y, &mut max_y, &mut row_index,
                        "Multi-Factor Authentication", mfa_value, Some((mfa_button, SettingsEntry::EditMfa)));
                    paint.text_top(content.x + 4.0, y, &format!("id {}", me.id), 11.0, self.theme.text_muted, false);
                    y += 22.0;
                }
                paint.text_top(content.x + 4.0, y, "Accounts", 13.0, self.theme.text_muted, false);
                y += 22.0;
                let accounts: Vec<(usize, String, Option<u64>, bool)> = self
                    .config
                    .accounts
                    .iter()
                    .enumerate()
                    .map(|(index, account)| (index, account.label(), account.id, self.config.active_account == Some(index)))
                    .collect();
                for (index, label, id, active) in accounts {
                    let rect = Rect::new(content.x, y, content.w, 40.0);
                    if rect.y >= content.y && rect.bottom() <= content.bottom() {
                        if hovered(self.mouse, rect) {
                            paint.rounded(rect, 6.0, self.theme.background_hover);
                        } else if active {
                            paint.rounded(rect, 6.0, with_alpha(self.theme.accent, 0.18));
                        }
                        paint.circle(Vec2::new(rect.x + 20.0, rect.y + 20.0), 13.0, avatar_color(id.unwrap_or(index as u64 + 1)));
                        let initials: String = label.chars().take(2).collect::<String>().to_uppercase();
                        paint.centered_text(rect.x + 20.0, rect.y + 15.0, &initials, 10.0, [1.0; 4], false);
                        paint.text_in(Rect::new(rect.x + 42.0, rect.y, rect.w - 150.0, rect.h), &label, 13.0, self.theme.text_normal, false, rect.w - 150.0);
                        if active {
                            paint.text_top(rect.right() - 86.0, rect.y + 12.0, "active", 10.0, self.theme.accent, false);
                        }
                        let remove = Rect::new(rect.right() - 30.0, rect.y + 11.0, 18.0, 18.0);
                        if hovered(self.mouse, remove) {
                            paint.rounded(remove, 4.0, with_alpha(self.theme.danger, 0.25));
                        }
                        icon(paint, remove, ICON_CLOSE, 12.0, self.theme.danger);
                        self.hit.settings_account_remove.push((index, remove));
                        self.hit.settings_rows.push((row_index, rect));
                        self.settings_entries.push(SettingsEntry::SwitchAccount { index });
                        row_index += 1;
                    }
                    max_y = max_y.max(rect.bottom());
                    y += 44.0;
                }
                let add = Rect::new(content.x, y, 200.0, 30.0);
                if add.y >= content.y && add.bottom() <= content.bottom() {
                    if hovered(self.mouse, add) {
                        paint.rounded(add, 6.0, self.theme.background_hover);
                    }
                    paint.rounded(add, 6.0, self.theme.background_input);
                    paint.centered_text(add.x + add.w / 2.0, add.y + 7.0, "Add account (QR)", 12.0, self.theme.text_normal, false);
                    self.hit.settings_rows.push((row_index, add));
                    self.settings_entries.push(SettingsEntry::AddAccount);
                    row_index += 1;
                }
                max_y = max_y.max(add.bottom());
                y += 42.0;

                paint.text_top(content.x + 4.0, y, "Presence", 13.0, self.theme.text_muted, false);
                y += 20.0;
                let statuses = [("online", "Online"), ("idle", "Idle"), ("dnd", "Do not disturb"), ("invisible", "Invisible")];
                let mut x = content.x;
                for (value, label) in statuses {
                    let rect = Rect::new(x, y, 120.0, 28.0);
                    let active = self.config.status == value;
                    if active {
                        paint.rounded(rect, 6.0, self.theme.accent);
                    } else if hovered(self.mouse, rect) {
                        paint.rounded(rect, 6.0, self.theme.background_hover);
                    }
                    paint.centered_text(rect.x + rect.w / 2.0, rect.y + 7.0, label, 11.0, if active { [1.0; 4] } else { self.theme.text_normal }, false);
                    self.hit.settings_rows.push((row_index, rect));
                    self.settings_entries.push(SettingsEntry::SetStatus { status: value.to_string() });
                    row_index += 1;
                    x += 126.0;
                }
                y += 40.0;
                max_y = max_y.max(y);
                let scale_row = Rect::new(content.x, y, content.w, 32.0);
                if scale_row.y >= content.y && scale_row.bottom() <= content.bottom() {
                    if hovered(self.mouse, scale_row) {
                        paint.rounded(scale_row, 6.0, self.theme.background_hover);
                    }
                    paint.text_in(Rect::new(scale_row.x + 8.0, scale_row.y, scale_row.w - 120.0, scale_row.h), "UI scale", 13.0, self.theme.text_normal, false, scale_row.w - 120.0);
                    let pill = Rect::new(scale_row.right() - 70.0, scale_row.y + 6.0, 54.0, 20.0);
                    paint.rounded(pill, 10.0, self.theme.background_selected);
                    paint.centered_text(pill.x + pill.w / 2.0, pill.y + 4.0, &format!("{:.2}x", self.config.ui_scale), 11.0, [1.0; 4], false);
                    self.hit.settings_rows.push((row_index, scale_row));
                    self.settings_entries.push(SettingsEntry::CycleUiScale);
                    row_index += 1;
                }
                max_y = max_y.max(scale_row.bottom());
                y += 38.0;
                let notif = Rect::new(content.x, y, content.w, 32.0);
                if notif.y >= content.y && notif.bottom() <= content.bottom() {
                    if hovered(self.mouse, notif) {
                        paint.rounded(notif, 6.0, self.theme.background_hover);
                    }
                    paint.text_in(Rect::new(notif.x + 8.0, notif.y, notif.w - 120.0, notif.h), "Desktop notifications", 13.0, self.theme.text_normal, false, notif.w - 120.0);
                    let pill = Rect::new(notif.right() - 70.0, notif.y + 6.0, 54.0, 20.0);
                    paint.rounded(pill, 10.0, if self.config.notifications { self.theme.success } else { self.theme.background_selected });
                    paint.centered_text(pill.x + pill.w / 2.0, pill.y + 4.0, if self.config.notifications { "on" } else { "off" }, 11.0, [1.0; 4], false);
                    self.hit.settings_rows.push((row_index, notif));
                    self.settings_entries.push(SettingsEntry::ToggleNotifications);
                    row_index += 1;
                }
                max_y = max_y.max(notif.bottom());
                y += 38.0;
                let logout = Rect::new(content.x, y, 140.0, 30.0);
                if hovered(self.mouse, logout) {
                    paint.rounded(logout, 6.0, self.theme.background_hover);
                }
                paint.rounded(logout, 6.0, with_alpha(self.theme.danger, 0.25));
                paint.centered_text(logout.x + logout.w / 2.0, logout.y + 7.0, "Log out", 12.0, self.theme.danger, false);
                self.hit.settings_rows.push((row_index, logout));
                self.settings_entries.push(SettingsEntry::Logout);
                row_index += 1;
                y += 42.0;
                max_y = max_y.max(logout.bottom());

                // Updates: current version, manual check, install, status.
                y += 10.0;
                paint.text_top(content.x + 4.0, y, "Updates", 13.0, self.theme.text_muted, false);
                y += 22.0;
                let upd_row = Rect::new(content.x, y, content.w, 38.0);
                if upd_row.y >= content.y && upd_row.bottom() <= content.bottom() {
                    if hovered(self.mouse, upd_row) {
                        paint.rounded(upd_row, 6.0, self.theme.background_hover);
                    }
                    paint.text_in(Rect::new(upd_row.x + 8.0, upd_row.y, 220.0, upd_row.h), "wcord version", 13.0, self.theme.text_normal, false, 220.0);
                    let status_text = if let Some(info) = &self.update_available {
                        format!("v{} available", info.version)
                    } else if self.update_status.is_empty() {
                        format!("v{APP_VERSION}")
                    } else {
                        self.update_status.clone()
                    };
                    paint.text_in(
                        Rect::new(upd_row.x + 230.0, upd_row.y, upd_row.w - 430.0, upd_row.h),
                        &status_text, 12.0, self.theme.text_muted, false, (upd_row.w - 430.0).max(40.0),
                    );
                    let check_btn = Rect::new(upd_row.right() - 196.0, upd_row.y + 5.0, 86.0, 28.0);
                    paint.rounded(check_btn, 6.0, if hovered(self.mouse, check_btn) { self.theme.background_hover } else { self.theme.background_selected });
                    paint.centered_text(check_btn.x + check_btn.w / 2.0, check_btn.y + 7.0, "Check now", 12.0, self.theme.text_normal, false);
                    self.hit.settings_rows.push((row_index, check_btn));
                    self.settings_entries.push(SettingsEntry::CheckForUpdates);
                    row_index += 1;
                    if self.update_available.is_some() {
                        let inst = Rect::new(upd_row.right() - 102.0, upd_row.y + 5.0, 94.0, 28.0);
                        paint.rounded(inst, 6.0, self.theme.accent);
                        paint.centered_text(inst.x + inst.w / 2.0, inst.y + 7.0, "Install", 12.0, [1.0; 4], true);
                        self.hit.settings_rows.push((row_index, inst));
                        self.settings_entries.push(SettingsEntry::InstallUpdate);
                        row_index += 1;
                    }
                    let auto_btn = Rect::new(upd_row.right() - 102.0, upd_row.y + 5.0, 94.0, 28.0);
                    if self.update_available.is_none() {
                        paint.rounded(auto_btn, 6.0, self.theme.background_selected);
                        paint.centered_text(auto_btn.x + auto_btn.w / 2.0, auto_btn.y + 7.0, if self.config.update_checks { "Auto: on" } else { "Auto: off" }, 11.0, self.theme.text_normal, false);
                        self.hit.settings_rows.push((row_index, auto_btn));
                        self.settings_entries.push(SettingsEntry::ToggleUpdateChecks);
                        row_index += 1;
                    }
                }
                max_y = max_y.max(upd_row.bottom());
                y += 46.0;
                paint.text_top(content.x + 4.0, y, &format!("wcord {APP_VERSION} - yhandi + winit + rustls"), 11.0, self.theme.text_muted, false);
                y += 18.0;
                paint.text_top(content.x + 4.0, y, &format!("config: {}", self.command_dir().display()), 11.0, with_alpha(self.theme.text_muted, 0.7), false);
                y += 18.0;
            }
            SettingsTab::Voice => {
                paint.text_top(content.x + 4.0, y + 2.0, "Devices", 13.0, self.theme.text_muted, false);
                y += 22.0;
                let output = self.config.audio_output.clone().unwrap_or_else(|| "System default".into());
                self.settings_row(paint, content, &mut y, &mut max_y, &mut row_index, SettingsEntry::CycleOutput, "Output device", &output, false);
                let input = self.config.audio_input.clone().unwrap_or_else(|| "System default".into());
                self.settings_row(paint, content, &mut y, &mut max_y, &mut row_index, SettingsEntry::CycleInput, "Input device", &input, false);
                let camera = self.config.camera.clone().unwrap_or_else(|| "First available".into());
                self.settings_row(paint, content, &mut y, &mut max_y, &mut row_index, SettingsEntry::CycleCamera, "Camera", &camera, false);
                self.settings_row(paint, content, &mut y, &mut max_y, &mut row_index, SettingsEntry::CycleCameraResolution, "Camera resolution", &format!("{}p", self.config.camera_height), false);
                let voice_mode_label = match self.config.voice_mode.as_str() {
                    "ptt" => "Push to talk",
                    "activity" => "Voice activity",
                    _ => "Open mic",
                };
                self.settings_row(paint, content, &mut y, &mut max_y, &mut row_index, SettingsEntry::CycleVoiceMode, "Voice mode", voice_mode_label, false);
                self.settings_row(paint, content, &mut y, &mut max_y, &mut row_index, SettingsEntry::ToggleNoiseSuppression, "Noise suppression", if self.config.noise_suppression { "On" } else { "Off" }, false);
                self.settings_row(paint, content, &mut y, &mut max_y, &mut row_index, SettingsEntry::ToggleAgc, "Automatic gain", if self.config.agc { "On" } else { "Off" }, false);
                if self.config.voice_mode == "activity" {
                    let sens_row = Rect::new(content.x, y, content.w, 36.0);
                    if sens_row.y >= content.y && sens_row.bottom() <= content.bottom() {
                        paint.text_in(
                            Rect::new(sens_row.x + 4.0, sens_row.y, 170.0, sens_row.h),
                            "Sensitivity",
                            14.0,
                            self.theme.text_normal,
                            false,
                            170.0,
                        );
                        let track = Rect::new(sens_row.x + 180.0, sens_row.y + 15.0, 220.0, 6.0);
                        paint.rounded(track, 3.0, self.theme.background_tertiary);
                        let frac = self.config.voice_threshold.clamp(0.0, 1.0);
                        if frac > 0.0 {
                            paint.rounded(Rect::new(track.x, track.y, track.w * frac, track.h), 3.0, self.theme.accent);
                        }
                        paint.circle(Vec2::new(track.x + track.w * frac, track.y + 3.0), 6.0, self.theme.text_bright);
                        paint.text_top(
                            track.right() + 12.0,
                            sens_row.y + 9.0,
                            &format!("{}%", (frac * 100.0).round() as u32),
                            12.0,
                            self.theme.text_muted,
                            false,
                        );
                        self.hit.settings_sensitivity = Rect::new(track.x, track.y - 8.0, track.w, 22.0);
                    }
                    max_y = max_y.max(sens_row.bottom());
                    y = sens_row.bottom() + 4.0;
                }
                if self.config.voice_mode == "ptt" {
                    let ptt_label = crate::app::PTT_KEYS
                        .iter()
                        .find(|(id, _)| *id == self.config.ptt_key)
                        .map(|(_, label)| *label)
                        .unwrap_or("Right Alt");
                    self.settings_row(paint, content, &mut y, &mut max_y, &mut row_index, SettingsEntry::CyclePttKey, "Push-to-talk key", ptt_label, false);
                    paint.text_top(content.x + 4.0, y + 2.0, &format!("Hold {ptt_label} to talk (works while wcord is focused)."), 11.0, self.theme.text_muted, false);
                    y += 22.0;
                }
                let counts = format!("{} outputs - {} inputs - {} cameras", self.audio_outputs.len(), self.audio_inputs.len(), self.cameras.len());
                self.settings_row(paint, content, &mut y, &mut max_y, &mut row_index, SettingsEntry::RefreshDevices, "Refresh device list", &counts, false);
                y += 4.0;
                // Media volume slider (videos + voice messages), click to set.
                let vol_row = Rect::new(content.x, y, content.w, 36.0);
                if vol_row.y >= content.y && vol_row.bottom() <= content.bottom() {
                    paint.text_in(
                        Rect::new(vol_row.x + 4.0, vol_row.y, 170.0, vol_row.h),
                        "Media volume",
                        14.0,
                        self.theme.text_normal,
                        false,
                        170.0,
                    );
                    let track = Rect::new(vol_row.x + 180.0, vol_row.y + 15.0, 220.0, 6.0);
                    paint.rounded(track, 3.0, self.theme.background_tertiary);
                    let frac = self.config.media_volume.clamp(0.0, 1.0);
                    if frac > 0.0 {
                        paint.rounded(
                            Rect::new(track.x, track.y, track.w * frac, track.h),
                            3.0,
                            self.theme.accent,
                        );
                    }
                    paint.circle(
                        Vec2::new(track.x + track.w * frac, track.y + 3.0),
                        6.0,
                        self.theme.text_bright,
                    );
                    paint.text_top(
                        track.right() + 12.0,
                        vol_row.y + 9.0,
                        &format!("{}%", (frac * 100.0).round() as u32),
                        12.0,
                        self.theme.text_muted,
                        false,
                    );
                    self.hit.settings_volume = Rect::new(track.x, track.y - 8.0, track.w, 22.0);
                }
                max_y = max_y.max(vol_row.bottom());
                y = vol_row.bottom() + 8.0;
                paint.text_top(content.x + 4.0, y, "Changes apply to the next voice connection.", 11.0, self.theme.text_muted, false);
                y += 20.0;
                // Sound effects: master toggle plus per-event custom
                // replacements (built-in synthesized defaults otherwise).
                y += 8.0;
                paint.text_top(content.x + 4.0, y + 2.0, "Sounds", 13.0, self.theme.text_muted, false);
                y += 22.0;
                self.settings_row(
                    paint, content, &mut y, &mut max_y, &mut row_index,
                    SettingsEntry::ToggleSounds, "Sound effects",
                    if self.config.sounds_enabled { "On" } else { "Off" },
                    self.config.sounds_enabled,
                );
                for (event, label) in wcord_core::sounds::SOUND_EVENTS {
                    let row = Rect::new(content.x, y, content.w, 36.0);
                    if row.y < content.y || row.bottom() > content.bottom() {
                        break;
                    }
                    paint.text_in(Rect::new(row.x + 4.0, row.y, 190.0, row.h), label, 14.0, self.theme.text_normal, false, 190.0);
                    let override_path = self.config.sound_overrides.get(*event);
                    let value = override_path
                        .and_then(|p| std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()))
                        .unwrap_or_else(|| "Default".to_string());
                    let buttons_x = row.right() - 204.0;
                    paint.text_clipped(row.x + 200.0, row.y + 9.0, &value, 12.0, self.theme.text_muted, false, (buttons_x - row.x - 210.0).max(40.0));
                    let mut bx = buttons_x;
                    let mut push_button = |paint: &mut Paint, text: &str, w: f32, entry: SettingsEntry, row_index: &mut usize, settings_entries: &mut Vec<SettingsEntry>, hits: &mut Vec<(usize, Rect)>| {
                        let btn = Rect::new(bx, row.y + 2.0, w, 32.0);
                        paint.rounded(btn, 6.0, self.theme.background_selected);
                        paint.centered_text(btn.x + btn.w / 2.0, btn.y + 20.0, text, 12.0, self.theme.text_normal, false);
                        hits.push((*row_index, btn));
                        settings_entries.push(entry);
                        *row_index += 1;
                        bx += w + 8.0;
                    };
                    push_button(paint, "Play", 48.0, SettingsEntry::SoundTest { event: event.to_string() }, &mut row_index, &mut self.settings_entries, &mut self.hit.settings_rows);
                    push_button(paint, "Choose", 72.0, SettingsEntry::SoundChoose { event: event.to_string() }, &mut row_index, &mut self.settings_entries, &mut self.hit.settings_rows);
                    if override_path.is_some() {
                        push_button(paint, "Reset", 60.0, SettingsEntry::SoundReset { event: event.to_string() }, &mut row_index, &mut self.settings_entries, &mut self.hit.settings_rows);
                    }
                    max_y = max_y.max(row.bottom());
                    y += 40.0;
                }
            }
        }
        let _ = row_index;

        paint.clip = old_clip;
        max_y = max_y.max(y);
        self.max_settings_scroll = (max_y + self.settings_scroll - content.bottom() + 8.0).max(0.0);
        self.settings_scroll = self.settings_scroll.clamp(0.0, self.max_settings_scroll);
    }

    /// Discord Account-style row: label left, value right, optional button.
    /// Returns the drawn value rect so callers can add a sub-target (Reveal).
    fn settings_kv_row(
        &mut self,
        paint: &mut Paint,
        content: Rect,
        y: &mut f32,
        max_y: &mut f32,
        row_index: &mut usize,
        label: &str,
        value: &str,
        button: Option<(&str, SettingsEntry)>,
    ) -> Rect {
        let rect = Rect::new(content.x, *y, content.w, 36.0);
        let mut value_rect = Rect::new(0.0, 0.0, 0.0, 0.0);
        if rect.y >= content.y && rect.bottom() <= content.bottom() {
            paint.text_in(Rect::new(rect.x + 4.0, rect.y, 170.0, rect.h), label, 14.0, self.theme.text_normal, false, 170.0);
            let btn_w = if button.is_some() { 84.0 } else { 0.0 };
            value_rect = Rect::new(rect.x + 180.0, rect.y, (rect.right() - btn_w - 12.0) - (rect.x + 180.0), rect.h);
            if value_rect.w > 0.0 && !value.is_empty() {
                let vw = text_width(value, 13.0, false).min(value_rect.w);
                paint.text_in(
                    Rect::new(value_rect.right() - vw, rect.y + 1.0, vw, rect.h - 2.0),
                    value, 13.0, self.theme.text_muted, false, vw,
                );
            }
            if let Some((btn_label, entry)) = button {
                let btn = Rect::new(rect.right() - 76.0, rect.y + 2.0, 76.0, 32.0);
                paint.rounded(btn, 6.0, if hovered(self.mouse, btn) { self.theme.background_hover } else { self.theme.background_selected });
                paint.centered_text(btn.x + btn.w / 2.0, btn.y + 8.0, btn_label, 12.0, self.theme.text_normal, false);
                self.hit.settings_rows.push((*row_index, btn));
                self.settings_entries.push(entry);
                *row_index += 1;
            }
        }
        *max_y = (*max_y).max(rect.bottom());
        *y += 46.0;
        value_rect
    }

    fn settings_row(
        &mut self,
        paint: &mut Paint,
        content: Rect,
        y: &mut f32,
        max_y: &mut f32,
        row_index: &mut usize,
        entry: SettingsEntry,
        title: &str,
        subtitle: &str,
        active: bool,
    ) {
        let rect = Rect::new(content.x, *y, content.w, 44.0);
        if rect.y >= content.y && rect.bottom() <= content.bottom() {
            if hovered(self.mouse, rect) {
                paint.rounded(rect, 6.0, self.theme.background_hover);
            } else if active {
                paint.rounded(rect, 6.0, with_alpha(self.theme.accent, 0.18));
            }
            paint.text_in(Rect::new(rect.x + 12.0, rect.y + 2.0, rect.w - 90.0, 22.0), title, 14.0, self.theme.text_bright, false, rect.w - 90.0);
            paint.text_in(Rect::new(rect.x + 12.0, rect.y + 23.0, rect.w - 90.0, 18.0), subtitle, 11.0, self.theme.text_muted, false, rect.w - 90.0);
            if active {
                paint.text_in(Rect::new(rect.right() - 66.0, rect.y + 12.0, 52.0, 20.0), "active", 11.0, self.theme.accent, false, 52.0);
            }
            self.hit.settings_rows.push((*row_index, rect));
            self.settings_entries.push(entry);
            *row_index += 1;
        }
        *max_y = (*max_y).max(rect.bottom());
        *y += 48.0;
    }

    /// Persistent "new version available" pill, top-center. Hidden once
    /// dismissed for this run (Settings → Account still shows the state).
    fn draw_update_banner(&mut self, paint: &mut Paint, screen: Rect) {
        self.hit.update_banner = Rect::new(0.0, 0.0, 0.0, 0.0);
        self.hit.update_install_btn = Rect::new(0.0, 0.0, 0.0, 0.0);
        self.hit.update_dismiss_btn = Rect::new(0.0, 0.0, 0.0, 0.0);
        if self.update_dismissed {
            return;
        }
        let Some(info) = self.update_available.clone() else { return };
        let w = 520.0f32.min(screen.w - 32.0);
        let bar = Rect::new((screen.w - w) / 2.0, screen.y + FRAME_GAP + 8.0, w, 42.0);
        paint.rounded(bar, 10.0, self.theme.background_secondary);
        paint.bordered(bar, 10.0, [0.0; 4], 1.0, with_alpha(self.theme.accent, 0.8));
        let label = format!("wcord v{} is available (you have v{})", info.version, wcord_core::update::VERSION);
        paint.text_clipped(bar.x + 14.0, bar.y + 13.0 + 14.0 * ASCENT, &label, 14.0, self.theme.text_normal, false, bar.w - 210.0);
        let install = Rect::new(bar.right() - 176.0, bar.y + 7.0, 92.0, 28.0);
        paint.rounded(install, 6.0, self.theme.accent);
        paint.centered_text(install.x + install.w / 2.0, install.y + 7.0, "Update", 12.0, [1.0; 4], true);
        let dismiss = Rect::new(bar.right() - 76.0, bar.y + 7.0, 68.0, 28.0);
        paint.rounded(dismiss, 6.0, if hovered(self.mouse, dismiss) { self.theme.background_hover } else { self.theme.background_selected });
        paint.centered_text(dismiss.x + dismiss.w / 2.0, dismiss.y + 7.0, "Later", 12.0, self.theme.text_normal, false);
        self.hit.update_banner = bar;
        self.hit.update_install_btn = install;
        self.hit.update_dismiss_btn = dismiss;
    }

    fn draw_toast(&mut self, paint: &mut Paint, screen: Rect) {
        let Some(toast) = &self.toast else { return };
        let width = (screen.w * 0.5).min(520.0);
        let lines = wrap_text(&toast.text, width - 24.0, 12.0, false);
        let height = 12.0 + lines.len().min(3) as f32 * 16.0;
        let rect = Rect::new(screen.w - width - 16.0 - FRAME_GAP, screen.h - height - 12.0 - FRAME_GAP, width, height);
        paint.rounded(rect, 8.0, self.theme.background_tertiary);
        paint.bordered(rect, 8.0, [0.0; 4], 1.0, with_alpha(self.theme.warning, 0.6));
        for (i, line) in lines.iter().take(3).enumerate() {
            paint.text_top(rect.x + 12.0, rect.y + 6.0 + i as f32 * 16.0, line, 12.0, self.theme.text_normal, false);
        }
    }
}

// ---------------------------------------------------------------- icons
// Monochrome glyphs from Material Symbols (a font fallback in yhandi), so
// buttons show real icons instead of words or hand-stacked rectangles.

const ICON_CHAT: char = '\u{e0cb}';
const ICON_MIC: char = '\u{e31d}';
const ICON_MIC_OFF: char = '\u{e02b}';
const ICON_HEADPHONES: char = '\u{f01f}';
const ICON_SETTINGS: char = '\u{e8b8}';
const ICON_PEOPLE: char = '\u{ea21}';
const ICON_EMOJI: char = '\u{ea22}';
const ICON_GIF: char = '\u{e908}';
const ICON_ATTACH: char = '\u{e226}';
const ICON_EDIT: char = '\u{f097}';
const ICON_DELETE: char = '\u{e92e}';
const ICON_PLAY: char = '\u{e037}';
const ICON_STOP: char = '\u{e047}';
const ICON_REACT: char = '\u{e1d3}';
const ICON_FORUM: char = '\u{e8af}';
const ICON_REPLY: char = '\u{e15e}';
const ICON_CHECK: char = '\u{e668}';
const ICON_CLOSE: char = '\u{e5cd}';
const ICON_ADD: char = '\u{e145}';
const ICON_CALL: char = '\u{f0d4}';
const ICON_CALL_END: char = '\u{f0bc}';
const ICON_VOLUME: char = '\u{e050}';
const ICON_SCREEN_SHARE: char = '\u{e0e2}';
const ICON_COPY: char = '\u{e14d}';
const ICON_MENTION: char = '\u{e935}';
const ICON_PIN: char = '\u{f10d}';
const ICON_STICKER: char = '\u{e707}';
const ICON_VIDEOCAM: char = '\u{e04b}';
const ICON_VIDEOCAM_OFF: char = '\u{e04c}';
const ICON_POLL: char = '\u{e801}';
const ICON_MUSIC: char = '\u{e405}';
const ICON_STAR: char = '\u{e838}';
const ICON_SEARCH: char = '\u{e8b6}';

/// The glyph for a context menu entry.
fn context_icon(icon: ContextIcon) -> Option<char> {
    Some(match icon {
        ContextIcon::Reply => ICON_REPLY,
        ContextIcon::Edit => ICON_EDIT,
        ContextIcon::Delete => ICON_DELETE,
        ContextIcon::Emoji => ICON_EMOJI,
        ContextIcon::Copy => ICON_COPY,
        ContextIcon::Profile => ICON_PEOPLE,
        ContextIcon::Message => ICON_CHAT,
        ContextIcon::Mention => ICON_MENTION,
        ContextIcon::Join => ICON_FORUM,
        ContextIcon::Pin => ICON_PIN,
        ContextIcon::Settings => ICON_SETTINGS,
        ContextIcon::MarkRead => ICON_CHECK,
        ContextIcon::Close => ICON_CLOSE,
        ContextIcon::Volume => ICON_VOLUME,
        ContextIcon::Check => ICON_CHECK,
    })
}

/// Center one icon glyph in a rectangle.
fn icon(paint: &mut Paint, area: Rect, glyph: char, size: f32, color: Color) {
    let text = glyph.to_string();
    let width = text_width(&text, size, false);
    let baseline = icon_baseline(area.y + area.h / 2.0, glyph, size, false);
    paint.text(area.x + (area.w - width) / 2.0, baseline, &text, size, color, false);
}

fn poll_card_height(poll: &PollPlan) -> f32 {
    14.0 + poll.question_lines.len() as f32 * 19.0 + poll.answers.len() as f32 * 36.0 + 26.0 + 4.0
}

fn embed_field_height(field: &EmbedFieldPlan) -> f32 {
    15.0 + field.lines.len() as f32 * 14.0
}

fn embed_card_height(embed: &EmbedPlan) -> f32 {
    if !embed.blocks.is_empty() {
        return 12.0 + embed.blocks_h + if embed.footer.is_some() { 14.0 } else { 0.0 };
    }
    let mut h = 12.0
        + if embed.author.is_some() { 16.0 } else { 0.0 }
        + if embed.title.is_empty() { 0.0 } else { 18.0 }
        + embed.lines.len() as f32 * 15.0;
    let mut i = 0;
    while i < embed.fields.len() {
        let field = &embed.fields[i];
        if field.inline && i + 1 < embed.fields.len() && embed.fields[i + 1].inline {
            h += embed_field_height(field).max(embed_field_height(&embed.fields[i + 1]));
            i += 2;
        } else {
            h += embed_field_height(field);
            i += 1;
        }
    }
    if embed.image.is_some() {
        h += embed.image_h + 8.0;
    }
    if embed.footer.is_some() {
        h += 14.0;
    }
    h
}

/// Host part of a URL, for the embed footer.
fn url_host(url: &str) -> String {
    url.split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .unwrap_or(url)
        .trim_start_matches("www.")
        .to_string()
}

/// How an attachment can be opened.
fn media_kind(filename: &str, content_type: Option<&str>) -> MediaKind {
    let content_type = content_type.unwrap_or("");
    let ext = filename.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if content_type.starts_with("audio/")
        || ["mp3", "m4a", "ogg", "wav", "flac", "opus"].contains(&ext.as_str())
    {
        MediaKind::Audio
    } else if content_type.starts_with("video/")
        || ["mp4", "webm", "mkv", "mov"].contains(&ext.as_str())
    {
        MediaKind::Video
    } else {
        MediaKind::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_slot_height_follows_aspect_ratio() {
        // 16:9 at width 360 -> 202.5 + padding.
        assert!((image_slot_h(Some(1920), Some(1080)) - 206.5).abs() < 0.01);
        // Square clamps to the 300 cap (+ padding).
        assert!((image_slot_h(Some(500), Some(500)) - 304.0).abs() < 0.01);
        // Very wide short image clamps to the 56 floor (+ padding).
        assert!((image_slot_h(Some(4000), Some(100)) - 60.0).abs() < 0.01);
        // Unknown dimensions keep the legacy slot.
        assert_eq!(image_slot_h(None, None), 184.0);
        assert_eq!(image_slot_h(Some(0), Some(100)), 184.0);
    }

    #[test]
    fn icon_glyphs_come_from_the_font_atlas() {
        let atlas = yhandi_engine::text::FontAtlas::load_system();
        for glyph in [
            ICON_CHAT, ICON_MIC, ICON_MIC_OFF, ICON_HEADPHONES, ICON_SETTINGS, ICON_PEOPLE,
            ICON_EMOJI, ICON_GIF, ICON_ATTACH, ICON_EDIT, ICON_DELETE, ICON_PLAY, ICON_STOP,
            ICON_REACT, ICON_FORUM, ICON_ADD, ICON_CALL, ICON_CALL_END, ICON_VOLUME,
            ICON_REPLY, ICON_CHECK, ICON_CLOSE, ICON_PIN, ICON_COPY, ICON_MENTION,
            ICON_STICKER, ICON_SEARCH, ICON_VIDEOCAM, ICON_VIDEOCAM_OFF, ICON_POLL, ICON_MUSIC, ICON_STAR,
        ] {
            assert!(
                atlas.glyphs.contains(glyph, FontType::SansSerif),
                "icon {glyph:?} (U+{:04X}) is missing from the atlas",
                glyph as u32
            );
        }
    }

    #[test]
    fn markdown_is_stripped() {
        assert_eq!(strip_markdown("**bold** and *italic*"), "bold and italic");
        assert_eq!(strip_markdown("`code` __under__ ~~strike~~ ||spoiler||"), "code under strike spoiler");
        assert_eq!(strip_markdown("[link](https://example.com)"), "link");
        assert_eq!(strip_markdown("> quoted\ntext"), "quoted\ntext");
        assert_eq!(strip_markdown("# heading"), "heading");
        assert_eq!(strip_markdown("snake_case stays"), "snake_case stays");
        assert_eq!(strip_markdown(r"\*literal\*"), "*literal*");
    }

    #[test]
    fn angle_tokens_are_replaced_or_kept() {
        let out = replace_angle_tokens("hi <@42> and <@&7> and <#9> and <t:1>", |kind, inner| {
            match (kind, inner) {
                ('@', "42") => Some("@alice".into()),
                ('@', "&7") => Some("@role".into()),
                ('#', "9") => Some("#general".into()),
                _ => None,
            }
        });
        assert_eq!(out, "hi @alice and @role and #general and <t:1>");
    }

    #[test]
    fn custom_emoji_become_names() {
        assert_eq!(replace_emoji("a <:cat:123> b <a:spin:456> c"), "a :cat: b :spin: c");
        assert_eq!(replace_emoji("keep <b> tags"), "keep <b> tags");
    }
}
