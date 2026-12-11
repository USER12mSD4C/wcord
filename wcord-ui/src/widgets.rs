//! Small UI primitives: a text input model, word wrapping and text width
//! estimation that matches yhandi's per-glyph renderer closely enough for
//! layout.

use std::sync::OnceLock;
use yhandi_engine::ui::{FontType, TextMeasurer};

/// The engine's real font measurer, installed at startup. Layout (centering,
/// truncation, wrapping) must use the same advances the renderer draws with.
static MEASURER: OnceLock<TextMeasurer> = OnceLock::new();

pub fn set_global_measurer(measurer: TextMeasurer) {
    let _ = MEASURER.set(measurer);
}

/// Editable single/multi-line text with a char-indexed cursor.
#[derive(Debug, Clone, Default)]
pub struct TextInput {
    pub text: String,
    /// Cursor position in chars.
    pub cursor: usize,
}

impl TextInput {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor = text.chars().count();
        Self { text, cursor }
    }

    pub fn set(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.cursor = self.text.chars().count();
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    fn byte_index(&self, char_index: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_index)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len())
    }

    pub fn insert(&mut self, value: &str) {
        let at = self.byte_index(self.cursor);
        self.text.insert_str(at, value);
        self.cursor += value.chars().count();
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let end = self.byte_index(self.cursor);
        let start = self.byte_index(self.cursor - 1);
        self.text.replace_range(start..end, "");
        self.cursor -= 1;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.text.chars().count() {
            return;
        }
        let start = self.byte_index(self.cursor);
        let end = self.byte_index(self.cursor + 1);
        self.text.replace_range(start..end, "");
    }

    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.text.chars().count());
    }

    pub fn home(&mut self) {
        // Start of the current visual line.
        let prefix: String = self.text.chars().take(self.cursor).collect();
        self.cursor = match prefix.rfind('\n') {
            Some(byte) => prefix[..byte].chars().count() + 1,
            None => 0,
        };
    }

    pub fn end(&mut self) {
        // End of the current visual line.
        let rest: String = self.text.chars().skip(self.cursor).collect();
        self.cursor += rest.find('\n').unwrap_or(rest.chars().count());
    }

    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    /// Text before the cursor (used to place the caret).
    pub fn prefix(&self) -> &str {
        &self.text[..self.byte_index(self.cursor)]
    }

    pub fn line_and_column(&self) -> (usize, usize) {
        let prefix = self.prefix();
        let line = prefix.matches('\n').count();
        let column = prefix.rsplit('\n').next().unwrap_or("").chars().count();
        (line, column)
    }
}

/// Codepoints drawn as Twemoji images because the font atlas has no colour
/// emoji glyphs for them (the atlas only covers a small symbol range).
pub fn is_emoji(c: char) -> bool {
    let cp = c as u32;
    (0x1F000..=0x1FAFF).contains(&cp)   // emoji blocks, flags, symbols
        || (0x2620..=0x26FF).contains(&cp) // symbols beyond the atlas range
        || (0x2700..=0x27BF).contains(&cp) // dingbats
        || (0x2B00..=0x2BFF).contains(&cp)
}

/// Zero-width joiners and variation selectors carry no advance.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200D}' | '\u{FE0E}' | '\u{FE0F}')
}

/// Full-width scripts (CJK, kana, Hangul) whose glyphs are one em wide.
fn is_wide(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x20000..=0x3FFFD)
}

/// Emoji advance in multiples of the font size.
const EMOJI_ADVANCE: f32 = 1.15;

/// Advance width used for wrapping/hit-testing. Uses the engine's real font
/// metrics once they are installed; the fallback is a rough average for
/// headless tests. Emoji get a fixed square advance so text painted as images
/// matches the measured layout.
pub fn text_width(text: &str, size: f32, mono: bool) -> f32 {
    let mut width = 0.0;
    for c in text.chars() {
        if is_invisible(c) {
            continue;
        }
        if is_emoji(c) {
            width += size * EMOJI_ADVANCE;
            continue;
        }
        if is_wide(c) {
            width += size;
            continue;
        }
        width += char_width(c, size, mono);
    }
    width
}

/// Baseline that vertically centres a glyph's ink in a box. Uses the real
/// font bounds when the atlas measured the glyph, so icons sit centered.
pub fn icon_baseline(center_y: f32, c: char, size: f32, mono: bool) -> f32 {
    if let Some(measurer) = MEASURER.get() {
        let font = if mono { FontType::Monospace } else { FontType::SansSerif };
        if let Some((ymin, height)) = measurer.bounds(c, font) {
            let scale = size / 32.0;
            return center_y + (ymin + height / 2.0) * scale;
        }
    }
    center_y + size * 0.36
}

fn char_width(c: char, size: f32, mono: bool) -> f32 {
    if let Some(measurer) = MEASURER.get() {
        let font = if mono { FontType::Monospace } else { FontType::SansSerif };
        return measurer.measure(c.encode_utf8(&mut [0u8; 4]), size, font);
    }
    let factor = if mono { 0.62 } else { 0.55 };
    size * factor
}

/// Word-wrap `text` into lines no wider than `max_width`.
pub fn wrap_text(text: &str, max_width: f32, size: f32, mono: bool) -> Vec<String> {
    let max_width = max_width.max(size);
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        if paragraph.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        for word in paragraph.split(' ') {
            // Very long words are hard-split.
            let mut word = word.to_string();
            while text_width(&word, size, mono) > max_width {
                let mut cut = word.chars().count();
                while cut > 1 && text_width(&word.chars().take(cut).collect::<String>(), size, mono) > max_width {
                    cut -= 1;
                }
                let head: String = word.chars().take(cut).collect();
                if current.is_empty() {
                    lines.push(head);
                } else {
                    lines.push(std::mem::take(&mut current));
                    lines.push(head);
                }
                word = word.chars().skip(cut).collect();
            }
            let candidate = if current.is_empty() { word.clone() } else { format!("{current} {word}") };
            if text_width(&candidate, size, mono) <= max_width {
                current = candidate;
            } else {
                if !current.is_empty() {
                    lines.push(std::mem::take(&mut current));
                }
                current = word;
            }
        }
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

pub fn truncate_width(text: &str, max_width: f32, size: f32, mono: bool) -> String {
    if text_width(text, size, mono) <= max_width {
        return text.to_string();
    }
    let ellipsis = "...";
    let budget = (max_width - text_width(ellipsis, size, mono)).max(0.0);
    let mut out = String::new();
    for ch in text.chars() {
        let candidate = format!("{out}{ch}");
        if text_width(&candidate, size, mono) > budget {
            break;
        }
        out.push(ch);
    }
    out.push_str(ellipsis);
    out
}

/// Geometry for a QR code: integer module size, 4-module quiet zone and a
/// centred origin. Scanners are picky about the quiet zone, so it is part of
/// the layout instead of being left to the caller.
#[derive(Debug, Clone, Copy)]
pub struct QrLayout {
    pub module: f32,
    /// Top-left of the first (non-quiet) module.
    pub origin_x: f32,
    pub origin_y: f32,
    /// Full size including the quiet zone.
    pub total: f32,
}

pub fn qr_layout(modules: usize, area_x: f32, area_y: f32, area_w: f32, area_h: f32) -> QrLayout {
    let quiet = 4usize;
    let grid = (modules + quiet * 2) as f32;
    let module = ((area_w.min(area_h)) / grid).floor().max(1.0);
    let total = module * grid;
    let left = area_x + (area_w - total) / 2.0;
    let top = area_y + (area_h - total) / 2.0;
    QrLayout {
        module,
        // Integer alignment keeps every module on a pixel boundary.
        origin_x: (left + module * quiet as f32).round(),
        origin_y: (top + module * quiet as f32).round(),
        total,
    }
}

/// Normalise text for the renderer: expand tabs, drop control characters and
/// emoji that the glyph atlas cannot represent. Everything else (Cyrillic,
/// Greek, accented Latin, punctuation...) is passed through unchanged.
pub fn display_text(input: &str) -> String {
    normalize_text(input, false)
}

/// Like [`display_text`], but keeps emoji characters: the message renderer
/// draws them as Twemoji images, so stripping them would make them vanish.
pub fn display_text_keep_emoji(input: &str) -> String {
    normalize_text(input, true)
}

fn normalize_text(input: &str, keep_emoji: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            '\r' => {}
            '✓' | '✔' => out.push('+'),
            '×' => out.push('x'),
            '\u{FE0E}' | '\u{FE0F}' | '\u{200D}' | '\u{20E3}' => {}
            '\u{1F000}'..='\u{1FAFF}' | '\u{2600}'..='\u{27BF}' if !keep_emoji => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

pub fn format_iso(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let rem = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000000+00:00",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

pub fn now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_iso(secs)
}

/// ISO timestamp `add_secs` from now (member timeout deadlines).
pub fn iso_after_secs(add_secs: u64) -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_iso(secs + add_secs as i64)
}

/// Discord timestamps look like `2026-12-08T15:51:20.123000+00:00`.
pub fn iso_parts(timestamp: &str) -> Option<(&str, &str)> {
    let t = timestamp.find('T')?;
    let time = &timestamp[t + 1..];
    let time = &time[..time.len().min(5)];
    Some((&timestamp[..t], time))
}

pub fn message_time(timestamp: &str) -> String {
    iso_parts(timestamp).map(|(_, time)| time.to_string()).unwrap_or_default()
}

pub fn message_date(timestamp: &str) -> String {
    iso_parts(timestamp).map(|(date, _)| date.to_string()).unwrap_or_default()
}

/// `2026-12-08` -> `December 8, 2026`, for date dividers. Input that
/// does not parse is returned unchanged.
pub fn pretty_date(date: &str) -> String {
    let parts: Vec<&str> = date.split('-').collect();
    if parts.len() != 3 {
        return date.to_string();
    }
    let month: u32 = parts[1].parse().unwrap_or(0);
    let day: u32 = parts[2].parse().unwrap_or(0);
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September",
        "October", "November", "December",
    ];
    match MONTHS.get((month as usize).checked_sub(1).unwrap_or(usize::MAX)) {
        Some(name) if day >= 1 => format!("{} {}, {}", name, day, parts[0]),
        _ => date.to_string(),
    }
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn utc_today() -> (i64, i64, i64) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    civil_from_days(secs.div_euclid(86_400))
}

/// Human label for a `YYYY-MM-DD` date.
pub fn date_label(date: &str) -> String {
    let mut parts = date.split('-');
    let y = parts.next().and_then(|p| p.parse::<i64>().ok());
    let m = parts.next().and_then(|p| p.parse::<i64>().ok());
    let d = parts.next().and_then(|p| p.parse::<i64>().ok());
    let (Some(y), Some(m), Some(d)) = (y, m, d) else { return date.to_string() };
    let (ty, tm, td) = utc_today();
    let today = days_from_civil(ty, tm, td);
    let that = days_from_civil(y, m, d);
    match today - that {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => date.to_string(),
    }
}

// ------------------------------------------------------------------ colors

pub fn with_alpha(color: [f32; 4], alpha: f32) -> [f32; 4] {
    [color[0], color[1], color[2], alpha]
}

pub fn mix(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

pub fn darken(color: [f32; 4], amount: f32) -> [f32; 4] {
    mix(color, [0.0, 0.0, 0.0, color[3]], amount)
}

pub fn lighten(color: [f32; 4], amount: f32) -> [f32; 4] {
    mix(color, [1.0, 1.0, 1.0, color[3]], amount)
}

pub fn role_color(raw: u32) -> [f32; 4] {
    if raw == 0 {
        return [0.85, 0.86, 0.88, 1.0];
    }
    [
        ((raw >> 16) & 0xff) as f32 / 255.0,
        ((raw >> 8) & 0xff) as f32 / 255.0,
        (raw & 0xff) as f32 / 255.0,
        1.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_formatting() {
        assert_eq!(format_iso(0), "1970-01-01T00:00:00.000000+00:00");
        assert_eq!(format_iso(86_400), "1970-01-02T00:00:00.000000+00:00");
        assert_eq!(format_iso(1_700_000_000), "2023-11-14T22:13:20.000000+00:00");
        assert!(iso_after_secs(3600) > now_iso());
    }

    #[test]
    fn pretty_dates() {
        assert_eq!(pretty_date("2026-12-08"), "December 8, 2026");
        assert_eq!(pretty_date("2026-01-01"), "January 1, 2026");
        assert_eq!(pretty_date("2026-11-30"), "November 30, 2026");
        assert_eq!(pretty_date("garbage"), "garbage");
        assert_eq!(pretty_date("2026-13-40"), "2026-13-40");
    }

    #[test]
    fn input_editing() {
        let mut input = TextInput::new("hello");
        input.left();
        input.backspace();
        assert_eq!(input.text, "helo");
        assert_eq!(input.cursor, 3);
        input.insert("l");
        assert_eq!(input.text, "hello");
        input.home();
        assert_eq!(input.cursor, 0);
        input.delete();
        assert_eq!(input.text, "ello");
    }

    #[test]
    fn multiline_cursor() {
        let mut input = TextInput::new("ab\ncd");
        assert_eq!(input.line_and_column(), (1, 2));
        input.home();
        assert_eq!(input.cursor, 3);
        input.end();
        assert_eq!(input.cursor, 5);
    }

    #[test]
    fn wrapping_respects_width() {
        let lines = wrap_text("the quick brown fox jumps over the lazy dog", 120.0, 15.0, false);
        assert!(lines.len() > 1);
        for line in &lines {
            assert!(text_width(line, 15.0, false) <= 120.0 + 0.01);
        }
    }

    #[test]
    fn long_words_are_split() {
        let word = "a".repeat(200);
        let lines = wrap_text(&word, 100.0, 15.0, false);
        assert!(lines.len() > 1);
    }

    #[test]
    fn non_ascii_is_preserved() {
        assert_eq!(display_text("привет"), "привет");
        assert_eq!(display_text("Привет, мир!"), "Привет, мир!");
        assert_eq!(display_text("a😀b"), "ab");
        assert_eq!(display_text_keep_emoji("a😀b"), "a😀b");
        assert_eq!(display_text_keep_emoji("ok\u{FE0F}"), "ok");
        assert_eq!(display_text("“quoted”"), "“quoted”");
        assert_eq!(display_text("tab\there"), "tab    here");
    }

    #[test]
    fn time_extraction() {
        let ts = "2026-12-08T15:51:20.123000+00:00";
        assert_eq!(message_time(ts), "15:51");
        assert_eq!(message_date(ts), "2026-12-08");
    }
}
