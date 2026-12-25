//! Plugin settings reader with safe defaults.

use openidea_plugin::host;

#[derive(Clone, Debug)]
pub struct PluginConfig {
    pub enabled: bool,
    pub show_inline_line_hint: bool,
    pub inline_hint_only_on_change: bool,
    pub inline_hint_style: String,
    pub hint_duration_ms: u64,
    pub chinese_hint_color: String,
    pub english_hint_color: String,
    pub show_bubble_tip: bool,
    pub comment_default_chinese: bool,
    pub string_default_chinese: bool,
    pub triple_slash_wait_ms: u64,
    pub vim_integration: bool,
    pub host_process_filter: String,
}

impl Default for PluginConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            show_inline_line_hint: true,
            inline_hint_only_on_change: true,
            inline_hint_style: "full".to_owned(),
            hint_duration_ms: 3000,
            chinese_hint_color: "#ff5c5c".to_owned(),
            english_hint_color: "#9aa3b2".to_owned(),
            show_bubble_tip: false,
            comment_default_chinese: true,
            string_default_chinese: false,
            triple_slash_wait_ms: 500,
            vim_integration: true,
            host_process_filter: "openidea".to_owned(),
        }
    }
}

pub fn valid_hex_color(value: String, fallback: String) -> String {
    let s = value.trim();
    let hex = s.strip_prefix('#').unwrap_or("");
    if (hex.len() == 6 || hex.len() == 8) && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        format!("#{hex}")
    } else {
        fallback
    }
}

/// Validates a process-name substring used to isolate IME switching to the host IDE window.
/// Rejects wildcards, whitespace, control characters, and protocol delimiters.
pub fn sanitize_host_filter(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s == "*" || s.len() > 64 {
        return None;
    }
    if s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
        Some(s.to_owned())
    } else {
        None
    }
}

impl PluginConfig {
    pub const STORAGE_ZH_COLOR: &'static str = "palette.zhColor";
    pub const STORAGE_EN_COLOR: &'static str = "palette.enColor";
    pub const STORAGE_HOST_FILTER: &'static str = "security.hostProcessFilter";

    pub fn load() -> Self {
        let defaults = Self::default();
        let stored_zh = host::storage::get(Self::STORAGE_ZH_COLOR)
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());
        let stored_en = host::storage::get(Self::STORAGE_EN_COLOR)
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());
        Self {
            enabled: host::setting_bool("enabled").unwrap_or(defaults.enabled),
            show_inline_line_hint: host::setting_bool("showInlineLineHint")
                .unwrap_or(defaults.show_inline_line_hint),
            inline_hint_only_on_change: host::setting_bool("inlineHintOnlyOnChange")
                .unwrap_or(defaults.inline_hint_only_on_change),
            inline_hint_style: host::setting_string("inlineHintStyle")
                .filter(|s| s == "full" || s == "badge")
                .unwrap_or(defaults.inline_hint_style),
            hint_duration_ms: host::setting_number("hintDurationMs")
                .map(|v| v.clamp(0.0, 60000.0) as u64)
                .unwrap_or(defaults.hint_duration_ms),
            chinese_hint_color: stored_zh
                .or_else(|| host::setting_string("chineseHintColor"))
                .map(|s| valid_hex_color(s, defaults.chinese_hint_color.clone()))
                .unwrap_or(defaults.chinese_hint_color),
            english_hint_color: stored_en
                .or_else(|| host::setting_string("englishHintColor"))
                .map(|s| valid_hex_color(s, defaults.english_hint_color.clone()))
                .unwrap_or(defaults.english_hint_color),
            show_bubble_tip: host::setting_bool("showBubbleTip").unwrap_or(defaults.show_bubble_tip),
            comment_default_chinese: host::setting_bool("commentDefaultChinese")
                .unwrap_or(defaults.comment_default_chinese),
            string_default_chinese: host::setting_bool("stringDefaultChinese")
                .unwrap_or(defaults.string_default_chinese),
            triple_slash_wait_ms: host::setting_number("tripleSlashWaitMs")
                .map(|v| v.clamp(0.0, 2000.0) as u64)
                .unwrap_or(defaults.triple_slash_wait_ms),
            vim_integration: host::setting_bool("vimIntegration").unwrap_or(defaults.vim_integration),
            // Security boundary: read host process isolation filter from user-controlled storage only,
            // never from project-overridable settings.
            host_process_filter: host::storage::get(Self::STORAGE_HOST_FILTER)
                .ok()
                .flatten()
                .and_then(|s| sanitize_host_filter(&s))
                .unwrap_or(defaults.host_process_filter),
        }
    }
}
