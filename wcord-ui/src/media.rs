//! Image loading for avatars, guild icons and attachments.
//!
//! One worker thread fetches and decodes images (ureq + the `image` crate),
//! with a small on-disk cache so a restart does not re-download everything.
//! The UI receives ready RGBA buffers through the event-loop waker and hands
//! them to yhandi's image atlas.

use std::collections::{HashMap, HashSet};use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;
use wcord_core::discord::model::{Channel, Guild, ReactionEmoji, User};
use wcord_core::Waker;

pub const AVATAR_SIZE: u16 = 64;

#[derive(Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

pub enum MediaRequest {
    Fetch { id: u32, url: String, max_dim: u32 },
    Stop,
}

pub enum MediaResponse {
    Loaded { id: u32, image: DecodedImage },
    Failed { id: u32, reason: String },
}

pub struct MediaCache {
    /// id -> (image, insertion order for eviction)
    entries: HashMap<u32, (DecodedImage, u64)>,
    bytes: usize,
    max_bytes: usize,
    clock: u64,
    requested: HashSet<u32>,
    failed: HashSet<u32>,
    tx: Sender<MediaRequest>,
    rx: Receiver<MediaResponse>,
    max_entries: usize,
}

impl MediaCache {
    pub fn spawn(waker: Waker) -> Self {
        let (tx, requests) = mpsc::channel();
        let (responses, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("wcord-media".into())
            .spawn(move || run_worker(requests, responses, waker))
            .expect("spawn media thread");
        Self {
            entries: HashMap::new(),
            bytes: 0,
            // Decoded RGBA is the biggest heap user: keep it bounded.
            max_bytes: 12 * 1024 * 1024,
            clock: 0,
            requested: HashSet::new(),
            failed: HashSet::new(),
            tx,
            rx,
            max_entries: 512,
        }
    }

    pub fn get(&self, id: u32) -> Option<&DecodedImage> {
        self.entries.get(&id).map(|(image, _)| image)
    }

    /// Ask for an image once. Cheap to call every frame.
    pub fn request(&mut self, id: u32, url: String, max_dim: u32) {
        if self.entries.contains_key(&id) || self.requested.contains(&id) || self.failed.contains(&id) {
            return;
        }
        self.requested.insert(id);
        if self.tx.send(MediaRequest::Fetch { id, url, max_dim }).is_err() {
            self.failed.insert(id);
        }
    }

    /// Collect finished downloads. Returns whether anything changed.
    pub fn drain(&mut self) -> bool {
        let mut changed = false;
        while let Ok(response) = self.rx.try_recv() {
            changed = true;
            match response {
                MediaResponse::Loaded { id, image } => {
                    self.clock += 1;
                    self.bytes += image_bytes(&image);
                    self.entries.insert(id, (image, self.clock));
                    self.trim();
                }
                MediaResponse::Failed { id, reason } => {
                    log::debug!("media: {id} failed: {reason}");
                    self.failed.insert(id);
                }
            }
        }
        changed
    }

    /// Drop the oldest decoded images until the cache fits its budget. Evicted
    /// ids become requestable again, so a still-visible image reloads from the
    /// disk cache instead of going blank forever.
    fn trim(&mut self) {
        while self.bytes > self.max_bytes || self.entries.len() > self.max_entries {
            let Some((&oldest, _)) = self.entries.iter().min_by_key(|(_, (_, used))| *used) else { break };
            if let Some((image, _)) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(image_bytes(&image));
                self.requested.remove(&oldest);
            }
        }
    }
}

fn image_bytes(image: &DecodedImage) -> usize {
    image.width as usize * image.height as usize * 4
}

fn run_worker(requests: Receiver<MediaRequest>, responses: Sender<MediaResponse>, waker: Waker) {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .user_agent("wcord/0.1 (native Discord client)")
        .build();
    while let Ok(request) = requests.recv() {
        match request {
            MediaRequest::Fetch { id, url, max_dim } => {
                let response = match load(&agent, id, &url, max_dim) {
                    Ok(image) => MediaResponse::Loaded { id, image },
                    Err(reason) => MediaResponse::Failed { id, reason },
                };
                let _ = responses.send(response);
                waker();
            }
            MediaRequest::Stop => break,
        }
    }
}

fn cache_path(id: u32) -> PathBuf {
    wcord_core::config::cache_dir().join("media").join(format!("{id}.rgba"))
}

fn read_cache(id: u32) -> Option<DecodedImage> {
    let raw = std::fs::read(cache_path(id)).ok()?;
    if raw.len() < 8 {
        return None;
    }
    let width = u32::from_le_bytes(raw[0..4].try_into().ok()?);
    let height = u32::from_le_bytes(raw[4..8].try_into().ok()?);
    let expected = width as usize * height as usize * 4;
    if raw.len() != 8 + expected {
        return None;
    }
    Some(DecodedImage { width, height, rgba: Arc::from(&raw[8..]) })
}

fn write_cache(id: u32, image: &DecodedImage) {
    let path = cache_path(id);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("tmp");
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(&image.width.to_le_bytes())?;
        file.write_all(&image.height.to_le_bytes())?;
        file.write_all(&image.rgba)?;
        std::fs::rename(&tmp, &path)
    })();
    if let Err(error) = result {
        log::debug!("media cache write failed: {error}");
    }
}

fn load(agent: &ureq::Agent, id: u32, url: &str, max_dim: u32) -> Result<DecodedImage, String> {
    if let Some(image) = read_cache(id) {
        return Ok(image);
    }
    let response = agent
        .get(url)
        .call()
        .map_err(|e| format!("fetch {url}: {e}"))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read {url}: {e}"))?;
    let image = decode(&bytes, max_dim)?;
    write_cache(id, &image);
    Ok(image)
}

pub fn decode(bytes: &[u8], max_dim: u32) -> Result<DecodedImage, String> {
    if bytes.starts_with(b"GIF8") {
        return decode_gif(bytes, max_dim);
    }
    let decoded = image::load_from_memory(bytes).map_err(|e| format!("decode: {e}"))?;
    let decoded = if decoded.width() > max_dim || decoded.height() > max_dim {
        decoded.thumbnail(max_dim, max_dim)
    } else {
        decoded
    };
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    Ok(DecodedImage { width, height, rgba: Arc::from(rgba.into_raw()) })
}

/// Decode the first frame of a GIF (GIF87a/89a) into RGBA.
///
/// `image`'s GIF support is an optional feature and animation needs a frame
/// loop anyway, so this small decoder keeps GIF attachments visible. Only the
/// first frame is drawn.
fn decode_gif(bytes: &[u8], max_dim: u32) -> Result<DecodedImage, String> {
    let screen_w = u16::from_le_bytes([bytes[6], bytes[7]]) as usize;
    let screen_h = u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
    if screen_w == 0 || screen_h == 0 {
        return Err("empty gif".into());
    }
    let packed = bytes[10];
    let mut pos = 13;
    let mut global_palette: Option<Vec<[u8; 3]>> = None;
    if packed & 0x80 != 0 {
        let size = 3 * (1 << ((packed & 0x07) + 1));
        global_palette = Some(read_palette(bytes.get(pos..pos + size).ok_or("truncated gif")?));
        pos += size;
    }
    let mut transparent: Option<u8> = None;
    loop {
        match bytes.get(pos).copied() {
            Some(0x21) => {
                let label = *bytes.get(pos + 1).ok_or("truncated gif")?;
                if label == 0xF9 {
                    let block = bytes.get(pos + 2..pos + 8).ok_or("truncated gif")?;
                    if block[1] & 0x01 != 0 {
                        transparent = Some(block[4]);
                    }
                }
                pos = skip_sub_blocks(bytes, pos + 2)?;
            }
            Some(0x2C) => {
                let desc = bytes.get(pos..pos + 10).ok_or("truncated gif")?;
                let w = u16::from_le_bytes([desc[5], desc[6]]) as usize;
                let h = u16::from_le_bytes([desc[7], desc[8]]) as usize;
                let flags = desc[9];
                let mut pos = pos + 10;
                let palette = if flags & 0x80 != 0 {
                    let size = 3 * (1 << ((flags & 0x07) + 1));
                    let palette = read_palette(bytes.get(pos..pos + size).ok_or("truncated gif")?);
                    pos += size;
                    palette
                } else {
                    global_palette.clone().ok_or("gif has no colour table")?
                };
                let min_code = *bytes.get(pos).ok_or("truncated gif")?;
                pos += 1;
                let mut data = Vec::new();
                loop {
                    let len = *bytes.get(pos).ok_or("truncated gif")? as usize;
                    pos += 1;
                    if len == 0 {
                        break;
                    }
                    data.extend_from_slice(bytes.get(pos..pos + len).ok_or("truncated gif")?);
                    pos += len;
                }
                let indices = lzw_decode(min_code, &data);
                if indices.len() < w * h {
                    return Err("short gif frame".into());
                }
                // Rows of interlaced GIFs are stored in four passes.
                let row_order: Vec<usize> = if flags & 0x40 != 0 {
                    let mut rows = Vec::with_capacity(h);
                    for (start, step) in [(0, 8), (4, 8), (2, 4), (1, 2)] {
                        let mut row = start;
                        while row < h {
                            rows.push(row);
                            row += step;
                        }
                    }
                    rows
                } else {
                    (0..h).collect()
                };
                let mut canvas = vec![0u8; screen_w * screen_h * 4];
                for (stored_row, row) in row_order.iter().take(h).enumerate() {
                    let row = *row;
                    if row >= screen_h {
                        continue;
                    }
                    for col in 0..w.min(screen_w) {
                        let index = indices[stored_row * w + col];
                        if Some(index) == transparent {
                            continue;
                        }
                        let color = palette.get(index as usize).copied().unwrap_or([0, 0, 0]);
                        let at = (row * screen_w + col) * 4;
                        canvas[at..at + 4].copy_from_slice(&[color[0], color[1], color[2], 255]);
                    }
                }
                let frame = image::RgbaImage::from_raw(screen_w as u32, screen_h as u32, canvas)
                    .ok_or("bad gif canvas")?;
                let frame = if frame.width() > max_dim || frame.height() > max_dim {
                    image::imageops::thumbnail(&frame, max_dim, max_dim)
                } else {
                    frame
                };
                let (width, height) = frame.dimensions();
                return Ok(DecodedImage { width, height, rgba: Arc::from(frame.into_raw()) });
            }
            Some(0x3B) | None => return Err("gif has no frame".into()),
            Some(_) => return Err("bad gif block".into()),
        }
    }
}

fn read_palette(bytes: &[u8]) -> Vec<[u8; 3]> {
    bytes.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect()
}

fn skip_sub_blocks(bytes: &[u8], mut pos: usize) -> Result<usize, String> {
    loop {
        let len = *bytes.get(pos).ok_or("truncated gif")? as usize;
        pos += 1;
        if len == 0 {
            return Ok(pos);
        }
        pos += len;
    }
}

/// LZW decoding as used by GIF: variable code width, LSB-first packing.
fn lzw_decode(min_code_size: u8, data: &[u8]) -> Vec<u8> {
    let clear = 1usize << min_code_size;
    let end = clear + 1;
    let mut code_size = min_code_size as usize + 1;
    let mut next_code = end + 1;
    let mut prefix = vec![0usize; 4096];
    let mut suffix = vec![0u8; 4096];
    let mut out = Vec::new();
    let mut prev: Option<usize> = None;
    let total_bits = data.len() * 8;
    let mut bit = 0usize;
    while bit + code_size <= total_bits {
        let mut code = 0usize;
        for i in 0..code_size {
            let at = bit + i;
            let b = (data[at / 8] >> (at % 8)) & 1;
            code |= (b as usize) << i;
        }
        bit += code_size;
        if code == clear {
            code_size = min_code_size as usize + 1;
            next_code = end + 1;
            prev = None;
            continue;
        }
        if code == end {
            break;
        }
        let sequence = if code < next_code {
            expand_code(code, clear, &prefix, &suffix)
        } else if let Some(previous) = prev {
            // KwKwK: the code being defined right now.
            let mut sequence = expand_code(previous, clear, &prefix, &suffix);
            let first = sequence[0];
            sequence.push(first);
            sequence
        } else {
            break;
        };
        out.extend_from_slice(&sequence);
        if let Some(previous) = prev {
            if next_code < 4096 {
                prefix[next_code] = previous;
                suffix[next_code] = sequence[0];
                next_code += 1;
                if next_code == (1 << code_size) && code_size < 12 {
                    code_size += 1;
                }
            }
        }
        prev = Some(code);
    }
    out
}

fn expand_code(mut code: usize, clear: usize, prefix: &[usize], suffix: &[u8]) -> Vec<u8> {
    let mut stack = Vec::new();
    while code >= clear + 2 {
        stack.push(suffix[code]);
        code = prefix[code];
    }
    stack.push(code as u8);
    stack.reverse();
    stack
}

/// FNV-1a: stable id for a URL, used as the cache and atlas key.
pub fn url_id(url: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in url.as_bytes() {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

pub fn avatar_url(user: &User, size: u16) -> Option<String> {
    if let Some(hash) = user.avatar.as_ref() {
        return Some(format!(
            "https://cdn.discordapp.com/avatars/{}/{}.png?size={size}",
            user.id, hash
        ));
    }
    // Discord's default controller avatar: index by discriminator for
    // legacy accounts, by snowflake bits for migrated ones.
    let index = match user.discriminator.as_deref() {
        Some(d) if d != "0" => d.parse::<u64>().unwrap_or(0) % 5,
        _ => (user.id >> 22) % 6,
    };
    Some(format!("https://cdn.discordapp.com/embed/avatars/{index}.png?size={size}"))
}

pub fn guild_icon_url(guild: &Guild, size: u16) -> Option<String> {
    let hash = guild.icon.as_ref()?;
    Some(format!(
        "https://cdn.discordapp.com/icons/{}/{}.png?size={size}",
        guild.id, hash
    ))
}

/// Guild banner image shown at the top of the channel sidebar.
pub fn guild_banner_url(guild_id: u64, banner: &str, size: u16) -> String {
    let ext = if banner.starts_with("a_") { "gif" } else { "png" };
    format!("https://cdn.discordapp.com/banners/{guild_id}/{banner}.{ext}?size={size}")
}

/// Profile banner image (animated banners are GIFs, first frame shown).
pub fn banner_url(user_id: u64, banner: &str, size: u16) -> String {
    let ext = if banner.starts_with("a_") { "gif" } else { "png" };
    format!("https://cdn.discordapp.com/banners/{user_id}/{banner}.{ext}?size={size}")
}

/// Group DM icon (Discord serves these from the channel-icons CDN).
pub fn group_dm_icon_url(channel: &Channel, size: u16) -> Option<String> {
    let hash = channel.icon.as_ref()?;
    Some(format!(
        "https://cdn.discordapp.com/channel-icons/{}/{}.png?size={size}",
        channel.id, hash
    ))
}

/// Image for a reaction emoji: Discord's CDN for custom emoji, Twemoji for
/// standard ones (the font atlas has no colour emoji glyphs).
/// CDN URL for a custom guild emoji image.
pub fn custom_emoji_url(id: u64, animated: bool) -> String {
    let extension = if animated { "gif" } else { "png" };
    format!("https://cdn.discordapp.com/emojis/{id}.{extension}?size=48")
}

pub fn emoji_url(emoji: &ReactionEmoji) -> Option<String> {
    if let Some(id) = emoji.id {
        return Some(format!("https://cdn.discordapp.com/emojis/{id}.png?size=32"));
    }
    twemoji_url(emoji.name.as_deref()?)
}

/// CDN URL for a sticker image; Lottie stickers have no static image.
pub fn sticker_url(id: u64, format_type: u8, size: u16) -> Option<String> {
    let extension = match format_type {
        1 | 2 => "png",
        4 => "gif",
        _ => return None,
    };
    Some(format!("https://media.discordapp.net/stickers/{id}.{extension}?size={size}"))
}

pub fn twemoji_url(emoji: &str) -> Option<String> {
    let mut codes = Vec::new();
    for ch in emoji.chars() {
        let cp = ch as u32;
        if cp == 0xFE0E || cp == 0xFE0F {
            continue;
        }
        codes.push(format!("{cp:x}"));
    }
    if codes.is_empty() {
        return None;
    }
    Some(format!(
        "https://cdn.jsdelivr.net/gh/jdecked/twemoji@15.0.3/assets/72x72/{}.png",
        codes.join("-")
    ))
}

/// Attachments that can be shown inline.
pub fn image_attachment(url: &str, content_type: Option<&str>) -> bool {
    let by_type = content_type
        .map(|t| t.starts_with("image/"))
        .unwrap_or(false);
    // Ignore query strings and fragments on CDN URLs.
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    let by_ext = [".png", ".jpg", ".jpeg", ".webp", ".gif"]
        .iter()
        .any(|ext| path.ends_with(ext));
    by_type || by_ext
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png() -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255]));
        let mut bytes = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn png_is_decoded() {
        let decoded = decode(&tiny_png(), 64).unwrap();
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 2);
        assert_eq!(&decoded.rgba[..4], &[10, 20, 30, 255]);
    }

    #[test]
    fn gif_first_frame_decodes() {
        // 4x4 solid #ff8800 GIF generated once and embedded here.
        const GIF: &[u8] = &[
            0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x04, 0x00, 0x04, 0x00, 0xf0, 0x00, 0x00, 0xff,
            0x88, 0x00, 0x00, 0x00, 0x00, 0x21, 0xf9, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2c,
            0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x04, 0x00, 0x00, 0x02, 0x04, 0x84, 0x8f, 0x09,
            0x05, 0x00, 0x3b,
        ];
        let image = decode(GIF, 720).unwrap();
        assert_eq!((image.width, image.height), (4, 4));
        for pixel in image.rgba.chunks_exact(4) {
            assert_eq!(pixel, &[0xff, 0x88, 0x00, 0xff]);
        }
    }

    #[test]
    fn large_images_are_thumbnailed() {
        let image = image::RgbaImage::from_pixel(400, 200, image::Rgba([1, 2, 3, 255]));
        let mut bytes = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let decoded = decode(&bytes, 100).unwrap();
        assert!(decoded.width <= 100 && decoded.height <= 100);
    }

    #[test]
    fn url_ids_are_stable_and_distinct() {
        assert_eq!(url_id("https://a/1.png"), url_id("https://a/1.png"));
        assert_ne!(url_id("https://a/1.png"), url_id("https://a/2.png"));
    }

    #[test]
    fn webp_images_decode() {
        // Discord serves many attachments and embeds as WebP.
        let bytes = include_bytes!("../tests/assets/tiny.webp");
        let decoded = decode(bytes, 100).unwrap();
        assert_eq!((decoded.width, decoded.height), (16, 16));
        assert_eq!(decoded.rgba.len(), 16 * 16 * 4);
    }

    #[test]
    fn avatar_url_needs_a_hash() {
        // No custom avatar: Discord's default controller avatar, indexed by
        // snowflake bits for migrated accounts ((5 >> 22) % 6 == 0).
        let user: User = serde_json::from_str(r#"{"id":"5","username":"a"}"#).unwrap();
        assert_eq!(avatar_url(&user, 96).unwrap(), "https://cdn.discordapp.com/embed/avatars/0.png?size=96");
        // Legacy discriminator accounts index by discriminator % 5.
        let legacy: User = serde_json::from_str(r#"{"id":"5","username":"a","discriminator":"7"}"#).unwrap();
        assert_eq!(avatar_url(&legacy, 96).unwrap(), "https://cdn.discordapp.com/embed/avatars/2.png?size=96");
        let user: User = serde_json::from_str(r#"{"id":"5","username":"a","avatar":"hash"}"#).unwrap();
        assert_eq!(avatar_url(&user, 96).unwrap(), "https://cdn.discordapp.com/avatars/5/hash.png?size=96");
    }

    #[test]
    fn attachment_detection() {
        assert!(image_attachment("https://x/y.png", None));
        assert!(image_attachment("https://x/y", Some("image/jpeg")));
        assert!(image_attachment("https://x/y.gif", Some("image/gif")));
        assert!(!image_attachment("https://x/y.txt", Some("text/plain")));
    }

    #[test]
    fn emoji_urls() {
        let unicode = ReactionEmoji { id: None, name: Some("😂".into()) };
        assert!(emoji_url(&unicode).unwrap().ends_with("1f602.png"));
        let custom = ReactionEmoji { id: Some(123), name: Some("cat".into()) };
        assert_eq!(emoji_url(&custom).unwrap(), "https://cdn.discordapp.com/emojis/123.png?size=32");
        assert_eq!(custom_emoji_url(123, false), "https://cdn.discordapp.com/emojis/123.png?size=48");
        assert_eq!(custom_emoji_url(123, true), "https://cdn.discordapp.com/emojis/123.gif?size=48");
        let text = ReactionEmoji { id: None, name: Some(":3".into()) };
        assert!(emoji_url(&text).is_some());
    }
}
