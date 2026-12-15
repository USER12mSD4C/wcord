//! Theming.
//!
//! Themes are plain token sets. Native themes are JSON, and Vencord /
//! BetterDiscord CSS themes are understood by extracting their
//! `--discord-variable: value;` declarations and mapping the well-known
//! Discord variables onto wcord tokens. No CSS engine, no browser.

use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub type Color = [f32; 4];

#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub name: String,
    pub background_primary: Color,
    pub background_secondary: Color,
    pub background_rail: Color,
    pub background_tertiary: Color,
    pub background_input: Color,
    pub background_hover: Color,
    pub background_selected: Color,
    pub background_message_hover: Color,
    pub accent: Color,
    pub danger: Color,
    pub success: Color,
    pub warning: Color,
    pub text_normal: Color,
    pub text_muted: Color,
    pub text_bright: Color,
    pub text_link: Color,
    pub border: Color,
    pub status_online: Color,
    pub status_idle: Color,
    pub status_dnd: Color,
    pub status_offline: Color,
    pub mention_bg: Color,
    /// Boost/premium pink.
    pub premium: Color,
}

fn c(hex: u32) -> Color {
    let [r, g, b, a] = hex.to_be_bytes();
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a as f32 / 255.0]
}

impl Theme {
    pub fn midnight() -> Self {
        Self {
            name: "midnight".into(),
            // Palette measured from Discord's current dark theme:
            // #16181d base, #1c1f26 secondary surface, #23272f raised.
            background_primary: c(0x16181dff),
            background_secondary: c(0x16181dff),
            background_rail: c(0x16181dff),
            background_tertiary: c(0x1c1f26ff),
            background_input: c(0x1c1f26ff),
            background_hover: c(0x262a32ff),
            background_selected: c(0x2e333cff),
            background_message_hover: c(0x1b1e24ff),
            accent: c(0x5865f2ff),
            danger: c(0xf23f43ff),
            success: c(0x23a55aff),
            warning: c(0xf0b232ff),
            text_normal: c(0xdbdee1ff),
            text_muted: c(0x949ba4ff),
            text_bright: c(0xf2f3f5ff),
            text_link: c(0x00a8fcff),
            border: c(0x1c1f26ff),
            status_online: c(0x23a55aff),
            status_idle: c(0xf0b232ff),
            status_dnd: c(0xf23f43ff),
            status_offline: c(0x80848eff),
            mention_bg: c(0x2f3540ff),
            premium: c(0xf47fffff),
        }
    }

    pub fn light() -> Self {
        Self {
            name: "light".into(),
            background_primary: c(0xffffffff),
            background_secondary: c(0xf2f3f5ff),
            background_rail: c(0xe3e5e8ff),
            background_tertiary: c(0xe9eaecff),
            background_input: c(0xebedefff),
            background_hover: c(0xe6e8eaff),
            background_selected: c(0xd7d9dcff),
            background_message_hover: c(0xf6f7f8ff),
            accent: c(0x5865f2ff),
            danger: c(0xd83c3eff),
            success: c(0x248046ff),
            warning: c(0xb8890bff),
            text_normal: c(0x313338ff),
            text_muted: c(0x5c5e66ff),
            text_bright: c(0x060607ff),
            text_link: c(0x006ce7ff),
            border: c(0xdcdee1ff),
            status_online: c(0x23a55aff),
            status_idle: c(0xf0b232ff),
            status_dnd: c(0xf23f43ff),
            status_offline: c(0x80848eff),
            mention_bg: c(0xfff0b5ff),
            premium: c(0xf47fffff),
        }
    }

    pub fn amoled() -> Self {
        let mut theme = Self::midnight();
        theme.name = "amoled".into();
        theme.background_primary = c(0x000000ff);
        theme.background_secondary = c(0x050505ff);
        theme.background_rail = c(0x000000ff);
        theme.background_tertiary = c(0x0a0a0aff);
        theme.background_input = c(0x121212ff);
        theme.background_hover = c(0x141414ff);
        theme.background_selected = c(0x1d1d1dff);
        theme.background_message_hover = c(0x0c0c0cff);
        theme
    }

    pub fn nord() -> Self {
        Self {
            name: "nord".into(),
            background_primary: c(0x2e3440ff),
            background_secondary: c(0x323a46ff),
            background_rail: c(0x272c36ff),
            background_tertiary: c(0x3b4252ff),
            background_input: c(0x3b4252ff),
            background_hover: c(0x434c5eff),
            background_selected: c(0x4c566aff),
            background_message_hover: c(0x353c48ff),
            accent: c(0x88c0d0ff),
            danger: c(0xbf616aff),
            success: c(0xa3be8cff),
            warning: c(0xebcb8bff),
            text_normal: c(0xd8dee9ff),
            text_muted: c(0x8f9baeff),
            text_bright: c(0xeceff4ff),
            text_link: c(0x8fbcbbff),
            border: c(0x242933ff),
            status_online: c(0xa3be8cff),
            status_idle: c(0xebcb8bff),
            status_dnd: c(0xbf616aff),
            status_offline: c(0x616e88ff),
            mention_bg: c(0x3f4859ff),
            premium: c(0xf47fffff),
        }
    }

    /// Built-in themes, always available.
    pub fn builtins() -> Vec<Theme> {
        vec![Self::midnight(), Self::amoled(), Self::nord(), Self::light()]
    }

    pub fn builtin(name: &str) -> Option<Self> {
        Self::builtins().into_iter().find(|t| t.name == name)
    }

    pub fn set_token(&mut self, token: &str, color: Color) -> bool {
        let slot = match token {
            "background_primary" => &mut self.background_primary,
            "background_secondary" => &mut self.background_secondary,
            "background_rail" => &mut self.background_rail,
            "background_tertiary" => &mut self.background_tertiary,
            "background_input" => &mut self.background_input,
            "background_hover" => &mut self.background_hover,
            "background_selected" => &mut self.background_selected,
            "background_message_hover" => &mut self.background_message_hover,
            "accent" => &mut self.accent,
            "danger" => &mut self.danger,
            "success" => &mut self.success,
            "warning" => &mut self.warning,
            "text_normal" => &mut self.text_normal,
            "text_muted" => &mut self.text_muted,
            "text_bright" => &mut self.text_bright,
            "text_link" => &mut self.text_link,
            "border" => &mut self.border,
            "status_online" => &mut self.status_online,
            "status_idle" => &mut self.status_idle,
            "status_dnd" => &mut self.status_dnd,
            "status_offline" => &mut self.status_offline,
            "mention_bg" => &mut self.mention_bg,
            "premium" => &mut self.premium,
            _ => return false,
        };
        *slot = color;
        true
    }

    pub fn token(&self, token: &str) -> Option<Color> {
        Some(match token {
            "background_primary" => self.background_primary,
            "background_secondary" => self.background_secondary,
            "background_rail" => self.background_rail,
            "background_tertiary" => self.background_tertiary,
            "background_input" => self.background_input,
            "background_hover" => self.background_hover,
            "background_selected" => self.background_selected,
            "background_message_hover" => self.background_message_hover,
            "accent" => self.accent,
            "danger" => self.danger,
            "success" => self.success,
            "warning" => self.warning,
            "text_normal" => self.text_normal,
            "text_muted" => self.text_muted,
            "text_bright" => self.text_bright,
            "text_link" => self.text_link,
            "border" => self.border,
            "status_online" => self.status_online,
            "status_idle" => self.status_idle,
            "status_dnd" => self.status_dnd,
            "status_offline" => self.status_offline,
            "mention_bg" => self.mention_bg,
            "premium" => self.premium,
            _ => return None,
        })
    }

    /// Load a native JSON theme. Unknown keys are theme tokens.
    pub fn from_json(value: &Value, base: &Theme) -> Theme {
        let mut theme = base.clone();
        if let Some(name) = value.get("name").and_then(|v| v.as_str()) {
            theme.name = name.to_string();
        }
        if let Some(base_name) = value.get("base").and_then(|v| v.as_str()) {
            if let Some(builtin) = Theme::builtin(base_name) {
                theme = builtin;
                theme.name = name_of(value).unwrap_or_else(|| base.name.clone());
            }
        }
        if let Some(map) = value.as_object() {
            for (key, value) in map {
                if key == "name" || key == "base" {
                    continue;
                }
                if let Some(color) = value.as_str().and_then(parse_color) {
                    theme.set_token(key, color);
                }
            }
        }
        theme
    }

    /// Extract Discord/Vencord CSS variables and apply them on top of `base`.
    pub fn from_css(css: &str, base: &Theme, name: &str) -> Theme {
        let vars = parse_css_vars(css);
        let mut theme = base.clone();
        theme.name = name.to_string();
        for (var, raw) in &vars {
            let Some(token) = discord_var_token(var) else { continue };
            let resolved = resolve_value(raw, &vars, 0);
            if let Some(color) = parse_color(&resolved) {
                theme.set_token(token, color);
            }
        }
        // Native tokens can be set directly too: --wcord-accent: #f00;
        for (var, raw) in &vars {
            if let Some(token) = var.strip_prefix("--wcord-") {
                let resolved = resolve_value(raw, &vars, 0);
                if let Some(color) = parse_color(&resolved) {
                    theme.set_token(token, color);
                }
            }
        }
        theme
    }
}

fn name_of(value: &Value) -> Option<String> {
    value.get("name").and_then(|v| v.as_str()).map(str::to_string)
}

/// Strip `/* ... */` comments and collect `--name: value;` pairs.
pub fn parse_css_vars(css: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut cleaned = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        cleaned.push_str(&rest[..start]);
        match rest[start + 2..].find("*/") {
            Some(end) => rest = &rest[start + 2 + end + 2..],
            None => {
                rest = "";
                break;
            }
        }
    }
    cleaned.push_str(rest);

    let mut chars = cleaned.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if ch != '-' {
            continue;
        }
        // expect --name
        if !cleaned[start..].starts_with("--") {
            continue;
        }
        let Some(colon_rel) = cleaned[start..].find(':') else { break };
        let colon = start + colon_rel;
        let name = cleaned[start..colon].trim();
        if name.len() < 3 || name.contains('{') || name.contains('}') {
            continue;
        }
        // find the terminating semicolon, respecting parentheses
        let mut depth = 0i32;
        let mut end = None;
        for (idx, c) in cleaned[colon + 1..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                ';' if depth <= 0 => {
                    end = Some(colon + 1 + idx);
                    break;
                }
                '}' if depth <= 0 => {
                    end = Some(colon + 1 + idx);
                    break;
                }
                _ => {}
            }
        }
        let Some(end) = end else { break };
        let value = cleaned[colon + 1..end].trim();
        if !value.is_empty() {
            out.insert(name.to_string(), value.to_string());
        }
        // skip ahead
        while let Some((idx, _)) = chars.peek() {
            if *idx <= end {
                chars.next();
            } else {
                break;
            }
        }
    }
    out
}

fn resolve_value(value: &str, vars: &HashMap<String, String>, depth: u32) -> String {
    if depth > 6 {
        return value.to_string();
    }
    let Some(start) = value.find("var(") else { return value.trim().to_string() };
    let Some(rel_end) = value[start..].find(')') else { return value.trim().to_string() };
    let inner = &value[start + 4..start + rel_end];
    let mut parts = inner.splitn(2, ',');
    let name = parts.next().unwrap_or("").trim();
    let fallback = parts.next().unwrap_or("").trim();
    let replacement = vars
        .get(name)
        .map(|v| resolve_value(v, vars, depth + 1))
        .unwrap_or_else(|| fallback.to_string());
    let mut result = String::new();
    result.push_str(&value[..start]);
    result.push_str(&replacement);
    result.push_str(&value[start + rel_end + 1..]);
    resolve_value(&result, vars, depth + 1)
}

/// Maps Discord theme variables to wcord tokens.
pub fn discord_var_token(var: &str) -> Option<&'static str> {
    Some(match var {
        "--background-primary" | "--bg-primary" => "background_primary",
        "--background-secondary" => "background_secondary",
        "--background-secondary-alt" => "background_rail",
        "--background-tertiary" => "background_tertiary",
        "--background-accent" => "background_hover",
        "--background-mentioned" | "--background-mentioned-hover" => "mention_bg",
        "--channeltextarea-background" | "--input-background" => "background_input",
        "--interactive-hover" | "--background-modifier-hover" => "background_hover",
        "--interactive-active" | "--background-modifier-selected" => "background_selected",
        "--background-message-hover" => "background_message_hover",
        "--brand-experiment" | "--brand-500" | "--brand-experiment-560" => "accent",
        "--text-normal" | "--text-default" => "text_normal",
        "--text-muted" | "--text-secondary" => "text_muted",
        "--header-primary" | "--text-strong" => "text_bright",
        "--header-secondary" => "text_muted",
        "--text-link" => "text_link",
        "--status-online" | "--green-360" => "status_online",
        "--status-idle" | "--yellow-300" => "status_idle",
        "--status-dnd" | "--red-400" | "--danger" => "status_dnd",
        "--status-offline" | "--primary-400" => "status_offline",
        "--status-danger" | "--red-345" => "danger",
        "--status-positive" | "--green-330" => "success",
        "--status-warning" => "warning",
        "--background-modifier-accent" | "--border-subtle" => "border",
        _ => return None,
    })
}

pub fn parse_color(raw: &str) -> Option<Color> {
    let value = raw.trim().trim_end_matches('!').trim().to_ascii_lowercase();
    if value.is_empty() {
        return None;
    }
    if let Some(hex) = value.strip_prefix('#') {
        return parse_hex(hex);
    }
    if value.starts_with("rgb") {
        let inner = value[value.find('(')? + 1..value.rfind(')')?].replace('/', ",");
        let parts: Vec<&str> = inner
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect();
        if parts.len() < 3 {
            return None;
        }
        let r = parse_channel(parts[0], 255.0)?;
        let g = parse_channel(parts[1], 255.0)?;
        let b = parse_channel(parts[2], 255.0)?;
        let a = parts.get(3).and_then(|p| parse_alpha(p)).unwrap_or(1.0);
        return Some([r, g, b, a]);
    }
    if value.starts_with("hsl") {
        let inner = value[value.find('(')? + 1..value.rfind(')')?].replace('/', ",");
        let parts: Vec<&str> = inner
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect();
        if parts.len() < 3 {
            return None;
        }
        let hue = parts[0].trim_end_matches("deg").parse::<f32>().ok()?;
        let sat = parts[1].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
        let light = parts[2].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
        let a = parts.get(3).and_then(|p| parse_alpha(p)).unwrap_or(1.0);
        return Some(hsl_to_rgb(hue, sat, light, a));
    }
    let named = match value.as_str() {
        "white" => 0xffffffff,
        "black" => 0x000000ff,
        "transparent" => 0x00000000,
        "red" => 0xff0000ff,
        "green" => 0x00ff00ff,
        "blue" => 0x0000ffff,
        "yellow" => 0xffff00ff,
        "orange" => 0xffa500ff,
        "purple" => 0x800080ff,
        "pink" => 0xffc0cbff,
        "gray" | "grey" => 0x808080ff,
        _ => return None,
    };
    Some(c(named))
}

fn parse_hex(hex: &str) -> Option<Color> {
    let clean: String = hex.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    match clean.len() {
        3 => {
            let r = u8::from_str_radix(&clean[0..1].repeat(2), 16).ok()?;
            let g = u8::from_str_radix(&clean[1..2].repeat(2), 16).ok()?;
            let b = u8::from_str_radix(&clean[2..3].repeat(2), 16).ok()?;
            Some([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0])
        }
        4 => {
            let r = u8::from_str_radix(&clean[0..1].repeat(2), 16).ok()?;
            let g = u8::from_str_radix(&clean[1..2].repeat(2), 16).ok()?;
            let b = u8::from_str_radix(&clean[2..3].repeat(2), 16).ok()?;
            let a = u8::from_str_radix(&clean[3..4].repeat(2), 16).ok()?;
            Some([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a as f32 / 255.0])
        }
        6 | 8 => {
            let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
            let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
            let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
            let a = if clean.len() == 8 {
                u8::from_str_radix(&clean[6..8], 16).ok()?
            } else {
                255
            };
            Some([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a as f32 / 255.0])
        }
        _ => None,
    }
}

fn parse_channel(part: &str, max: f32) -> Option<f32> {
    let number = part.trim_end_matches('%').parse::<f32>().ok()?;
    Some((number / max).clamp(0.0, 1.0))
}

fn parse_alpha(part: &str) -> Option<f32> {
    let part = part.trim();
    if let Some(percent) = part.strip_suffix('%') {
        percent.parse::<f32>().ok().map(|v| (v / 100.0).clamp(0.0, 1.0))
    } else {
        part.parse::<f32>().ok().map(|v| v.clamp(0.0, 1.0))
    }
}

fn hsl_to_rgb(h: f32, s: f32, l: f32, a: f32) -> Color {
    let h = (h.rem_euclid(360.0)) / 360.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    if s == 0.0 {
        return [l, l, l, a];
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let hue = |mut t: f32| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    [hue(h + 1.0 / 3.0), hue(h), hue(h - 1.0 / 3.0), a]
}

#[derive(Debug, Clone)]
pub struct ThemeFile {
    pub key: String,
    pub name: String,
    pub path: PathBuf,
}

impl ThemeFile {
    pub fn load(&self, base: &Theme) -> Option<Theme> {
        let raw = std::fs::read_to_string(&self.path).ok()?;
        if self.path.extension().and_then(|e| e.to_str()) == Some("json") {
            let value: Value = serde_json::from_str(&raw).ok()?;
            Some(Theme::from_json(&value, base))
        } else {
            Some(Theme::from_css(&raw, base, &self.name))
        }
    }
}

/// Discover `.css` and `.json` themes in a directory.
pub fn discover(dir: &Path) -> Vec<ThemeFile> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return out };
    for entry in entries.flatten() {
        let path = entry.path();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext != "css" && ext != "json" {
            continue;
        }
        let key = path.file_stem().and_then(|s| s.to_str()).unwrap_or("theme").to_string();
        out.push(ThemeFile { name: key.clone(), key, path });
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_colors() {
        assert_eq!(parse_color("#fff").unwrap(), [1.0, 1.0, 1.0, 1.0]);
        let [r, g, b, a] = parse_color("#5865f2").unwrap();
        assert!((r - 88.0 / 255.0).abs() < 1e-6);
        assert!((g - 101.0 / 255.0).abs() < 1e-6);
        assert!((b - 242.0 / 255.0).abs() < 1e-6);
        assert_eq!(a, 1.0);
        assert_eq!(parse_color("#00000000").unwrap()[3], 0.0);
    }

    #[test]
    fn rgb_and_hsl_colors() {
        assert_eq!(parse_color("rgb(255, 0, 0)").unwrap(), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(parse_color("rgba(0,0,0,0.5)").unwrap(), [0.0, 0.0, 0.0, 0.5]);
        let [r, g, b, _] = parse_color("hsl(120, 100%, 50%)").unwrap();
        assert!(r < 0.01 && (g - 1.0).abs() < 0.01 && b < 0.01);
    }

    #[test]
    fn css_vars_are_collected() {
        let css = r#"
            /* --ignored: #fff; */
            :root {
                --background-primary: #313338;
                --text-normal: var(--my-text, #dbdee1);
                --my-text: #ffffff;
            }
            .x { --accent: rgba(88, 101, 242, 1); }
        "#;
        let vars = parse_css_vars(css);
        assert_eq!(vars.get("--background-primary").unwrap(), "#313338");
        assert_eq!(vars.get("--my-text").unwrap(), "#ffffff");
        assert!(!vars.contains_key("--ignored"));
    }

    #[test]
    fn vencord_theme_maps_discord_variables() {
        let css = r#"
            :root {
                --background-primary: #101010;
                --background-secondary: #202020;
                --brand-500: #ff00ff;
                --text-normal: #eeeeee;
                --status-online: #00ff00;
            }
        "#;
        let base = Theme::midnight();
        let theme = Theme::from_css(css, &base, "test");
        assert_eq!(theme.name, "test");
        assert_eq!(theme.background_primary, [16.0 / 255.0, 16.0 / 255.0, 16.0 / 255.0, 1.0]);
        assert_eq!(theme.accent, [1.0, 0.0, 1.0, 1.0]);
        // untouched token keeps the base value
        assert_eq!(theme.background_input, base.background_input);
    }

    #[test]
    fn var_references_are_resolved() {
        let css = ":root { --a: #ff0000; --b: var(--a); --background-primary: var(--b); }";
        let vars = parse_css_vars(css);
        let theme = Theme::from_css(css, &Theme::midnight(), "x");
        assert_eq!(vars.get("--b").unwrap(), "var(--a)");
        assert_eq!(theme.background_primary, [1.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn native_json_theme_works() {
        let value: Value = serde_json::from_str(
            r##"{"name":"mine","base":"midnight","accent":"#ff0000","background_primary":"#000"}"##,
        )
        .unwrap();
        let theme = Theme::from_json(&value, &Theme::midnight());
        assert_eq!(theme.name, "mine");
        assert_eq!(theme.accent, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(theme.background_primary, [0.0, 0.0, 0.0, 1.0]);
    }
}
