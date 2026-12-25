//! Context-aware input method parser for Smart Switch (OpenIDEA).
//!
//! Supported rules:
//! - Multi-language comment detection (//, ///, /* */, #, --, <!-- -->, continuation *)
//! - Multi-language string literal detection with backslash-escape handling
//! - C# / Rust `//` vs `///` smart wait window (space or 3rd `/` switches immediately to Chinese;
//!   freshly typed isolated `//` waits briefly for the 3rd `/`)
//! - Character-level proximity comment language resolution:
//!   - Chinese adjacent on either side -> Chinese
//!   - Strictly between English letters -> English
//!   - Otherwise -> Comment default (Chinese)

use crate::config::PluginConfig;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImeMode {
    English,
    Chinese,
}

impl ImeMode {
    pub fn as_cmd_arg(self) -> &'static str {
        match self {
            Self::English => "EN",
            Self::Chinese => "ZH",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneDecision {
    pub mode: ImeMode,
    pub label: String,
    pub scene_key: &'static str,
}

/// Normalizes a file extension or OpenIDEA language id into a canonical short key.
pub fn normalize_lang(language: &str, path: &str) -> String {
    let ext = path
        .rsplit('.')
        .next()
        .filter(|_| path.contains('.'))
        .unwrap_or("")
        .to_ascii_lowercase();
    let lang = language.to_ascii_lowercase();
    if !ext.is_empty() {
        return match ext.as_str() {
            "cs" | "csharp" => "cs".to_owned(),
            "rs" | "rust" => "rs".to_owned(),
            "py" | "python" => "py".to_owned(),
            "js" | "mjs" | "cjs" => "js".to_owned(),
            "ts" | "mts" | "cts" => "ts".to_owned(),
            "jsx" => "jsx".to_owned(),
            "tsx" => "tsx".to_owned(),
            "java" => "java".to_owned(),
            "kt" | "kts" | "kotlin" => "kt".to_owned(),
            "go" | "golang" => "go".to_owned(),
            "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" => ext,
            "sql" => "sql".to_owned(),
            "lua" => "lua".to_owned(),
            "sh" | "bash" | "zsh" => "sh".to_owned(),
            "yml" | "yaml" => "yml".to_owned(),
            "html" | "htm" | "xml" | "jsp" | "vue" => ext,
            "md" | "markdown" => "md".to_owned(),
            "json" | "jsonc" => ext,
            _ => ext,
        };
    }
    match lang.as_str() {
        "csharp" | "c#" => "cs".to_owned(),
        "rust" => "rs".to_owned(),
        "python" => "py".to_owned(),
        "javascript" => "js".to_owned(),
        "typescript" => "ts".to_owned(),
        "kotlin" => "kt".to_owned(),
        "markdown" => "md".to_owned(),
        other => other.to_owned(),
    }
}

/// Converts a 0-based UTF-16 column index into a safe byte index inside `line`.
pub fn utf16_col_to_byte(line: &str, col_utf16: usize) -> usize {
    let mut u16_count = 0;
    for (byte_idx, ch) in line.char_indices() {
        if u16_count >= col_utf16 {
            return byte_idx;
        }
        u16_count += ch.len_utf16();
    }
    line.len()
}

/// Resolves the target IME mode at `(line_idx, col_utf16)` inside `doc`.
pub fn analyze_caret(
    doc: &str,
    lang: &str,
    line_idx: usize,
    col_utf16: usize,
    just_typed_slash: bool,
    cfg: &PluginConfig,
) -> SceneDecision {
    // Markdown / plain text files default to Chinese or keep context.
    if matches!(lang, "md" | "txt") {
        return SceneDecision {
            mode: ImeMode::Chinese,
            label: format!("{lang} 文档默认中文"),
            scene_key: "doc-default",
        };
    }

    let lines: Vec<&str> = doc.split('\n').collect();
    let Some(raw_line) = lines.get(line_idx) else {
        return default_code_scene(lang);
    };
    let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let byte_col = utf16_col_to_byte(line, col_utf16);
    let left_text = &line[..byte_col];
    let right_text = &line[byte_col..];

    // 1. Check string literal first.
    if is_inside_quotes(left_text, lang) {
        let mode = if lang == "sql" || cfg.string_default_chinese {
            ImeMode::Chinese
        } else {
            ImeMode::English
        };
        let label = if mode == ImeMode::Chinese {
            "字符串默认切换为中文"
        } else {
            "字符串默认切换为英文"
        };
        return SceneDecision {
            mode,
            label: label.to_owned(),
            scene_key: "string",
        };
    }

    // 2. C#/Rust isolated `//` just typed on an empty line: wait briefly so user can finish `///`.
    let is_isolated_double_slash = matches!(lang, "cs" | "rs")
        && left_text.trim_start() == "//"
        && right_text.trim().is_empty()
        && just_typed_slash
        && cfg.triple_slash_wait_ms > 0;

    if is_isolated_double_slash {
        return SceneDecision {
            mode: ImeMode::English,
            label: "等待三斜杠文档注释 (///)".to_owned(),
            scene_key: "slash-wait",
        };
    }

    // 3. Check comment context (single-line, block comment, XML/HTML comment).
    let in_comment = is_comment_in_line(left_text, lang)
        || is_inside_block_comment(&lines, line_idx, left_text, right_text);

    if in_comment {
        return resolve_comment_scene(left_text, right_text, cfg);
    }

    // 4. Default code area -> English.
    default_code_scene(lang)
}

fn default_code_scene(lang: &str) -> SceneDecision {
    let label = if lang.is_empty() {
        "代码区默认切换为英文".to_owned()
    } else {
        format!("{lang}文件默认切换为英文")
    };
    SceneDecision {
        mode: ImeMode::English,
        label,
        scene_key: "code-default",
    }
}

fn resolve_comment_scene(left_text: &str, right_text: &str, cfg: &PluginConfig) -> SceneDecision {
    let comment_left = strip_comment_leader(left_text);
    let left_char = trailing_non_ws(comment_left);
    let right_char = leading_non_ws(right_text);

    // Rule 1: Adjacent to any Chinese char / punctuation -> Chinese.
    if left_char.is_some_and(is_chinese_char) || right_char.is_some_and(is_chinese_char) {
        return SceneDecision {
            mode: ImeMode::Chinese,
            label: "注释切换为中文".to_owned(),
            scene_key: "comment-zh",
        };
    }

    // Rule 2: Strictly between ASCII English letters -> English.
    if left_char.is_some_and(|c| c.is_ascii_alphabetic())
        && right_char.is_some_and(|c| c.is_ascii_alphabetic())
    {
        return SceneDecision {
            mode: ImeMode::English,
            label: "注释英文区间切换为英文".to_owned(),
            scene_key: "comment-en",
        };
    }

    // Default comment language.
    if cfg.comment_default_chinese {
        SceneDecision {
            mode: ImeMode::Chinese,
            label: "注释切换为中文".to_owned(),
            scene_key: "comment-zh",
        }
    } else {
        SceneDecision {
            mode: ImeMode::English,
            label: "注释切换为英文".to_owned(),
            scene_key: "comment-en",
        }
    }
}

fn is_inside_quotes(line_prefix: &str, lang: &str) -> bool {
    let quotes: &[char] = match lang {
        "py" | "sh" | "yml" => &['"', '\''],
        "sql" => &['\''],
        "js" | "ts" | "jsx" | "tsx" | "vue" => &['"', '\'', '`'],
        _ => &['"'],
    };

    let mut in_quote: Option<char> = None;
    let mut backslashes = 0usize;
    for c in line_prefix.chars() {
        if let Some(q) = in_quote {
            if c == q && backslashes % 2 == 0 {
                in_quote = None;
            }
            if c == '\\' {
                backslashes += 1;
            } else {
                backslashes = 0;
            }
        } else {
            if quotes.contains(&c) && backslashes % 2 == 0 {
                in_quote = Some(c);
            }
            if c == '\\' {
                backslashes += 1;
            } else {
                backslashes = 0;
            }
        }
    }
    in_quote.is_some()
}

fn is_comment_in_line(line_prefix: &str, lang: &str) -> bool {
    if line_prefix.is_empty() {
        return false;
    }
    let trimmed = line_prefix.trim_start();
    if trimmed.starts_with('*') && !trimmed.starts_with("*/") {
        return true;
    }

    let single = match lang {
        "py" | "sh" | "yml" => "#",
        "sql" | "lua" => "--",
        _ => "//",
    };

    if let Some(idx) = line_prefix.find(single) {
        let before = &line_prefix[..idx];
        let quotes = before.chars().filter(|&c| c == '"' || c == '\'').count();
        if quotes % 2 == 0 {
            return true;
        }
    }

    if let (Some(s), e) = (line_prefix.rfind("/*"), line_prefix.rfind("*/")) {
        if e.is_none_or(|end| s > end) {
            return true;
        }
    }

    if matches!(lang, "html" | "htm" | "xml" | "jsp" | "vue") {
        if let (Some(s), e) = (line_prefix.rfind("<!--"), line_prefix.rfind("-->")) {
            if e.is_none_or(|end| s > end) {
                return true;
            }
        }
    }

    false
}

fn is_inside_block_comment(
    lines: &[&str],
    line_idx: usize,
    left_text: &str,
    right_text: &str,
) -> bool {
    // Search backwards up to 400 lines for an unclosed `/*`.
    let start_line = line_idx.saturating_sub(400);
    let mut found_open = false;
    for i in (start_line..=line_idx).rev() {
        let seg = if i == line_idx {
            left_text
        } else {
            lines[i].strip_suffix('\r').unwrap_or(lines[i])
        };
        let open = seg.rfind("/*");
        let close = seg.rfind("*/");
        match (open, close) {
            (Some(o), Some(c)) if o > c => {
                found_open = true;
                break;
            }
            (Some(_), Some(_)) => return false,
            (Some(_), None) => {
                found_open = true;
                break;
            }
            (None, Some(_)) => return false,
            (None, None) => continue,
        }
    }
    if !found_open {
        return false;
    }

    // Confirm a closing `*/` exists ahead (up to 400 lines).
    if right_text.contains("*/") {
        return true;
    }
    let end_line = (line_idx + 400).min(lines.len().saturating_sub(1));
    for line in &lines[(line_idx + 1).min(lines.len())..=end_line] {
        if line.contains("*/") {
            return true;
        }
    }
    false
}

fn strip_comment_leader(text: &str) -> &str {
    for token in ["///", "//", "/*", "*/", "<!--", "--", "#"] {
        if let Some(idx) = text.rfind(token) {
            return &text[idx + token.len()..];
        }
    }
    let s = text.trim_start();
    s.strip_prefix('*').unwrap_or(s)
}

fn trailing_non_ws(s: &str) -> Option<char> {
    s.chars().rev().find(|c| !c.is_whitespace())
}

fn leading_non_ws(s: &str) -> Option<char> {
    s.chars().find(|c| !c.is_whitespace())
}

fn is_chinese_char(c: char) -> bool {
    matches!(c as u32, 0x4E00..=0x9FA5 | 0x3000..=0x303F | 0xFF00..=0xFFEF)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> PluginConfig {
        PluginConfig::default()
    }

    #[test]
    fn cs_double_slash_switches_to_zh_when_not_just_typed() {
        let doc = "    //";
        let d = analyze_caret(doc, "cs", 0, 6, false, &cfg());
        assert_eq!(d.mode, ImeMode::Chinese);
    }

    #[test]
    fn cs_double_slash_waits_when_just_typed() {
        let doc = "    //";
        let d = analyze_caret(doc, "cs", 0, 6, true, &cfg());
        assert_eq!(d.mode, ImeMode::English);
        assert_eq!(d.scene_key, "slash-wait");
    }

    #[test]
    fn cs_triple_slash_switches_immediately_to_zh() {
        let doc = "    ///";
        let d = analyze_caret(doc, "cs", 0, 7, true, &cfg());
        assert_eq!(d.mode, ImeMode::Chinese);
    }

    #[test]
    fn cs_double_slash_space_switches_immediately_to_zh() {
        let doc = "    // ";
        let d = analyze_caret(doc, "cs", 0, 7, true, &cfg());
        assert_eq!(d.mode, ImeMode::Chinese);
    }

    #[test]
    fn comment_between_english_letters_stays_en() {
        let doc = "// hello world";
        let d = analyze_caret(doc, "cs", 0, 5, false, &cfg());
        assert_eq!(d.mode, ImeMode::English);
    }

    #[test]
    fn comment_between_chinese_or_empty_is_zh() {
        let doc = "// 你好 world";
        assert_eq!(analyze_caret(doc, "cs", 0, 4, false, &cfg()).mode, ImeMode::Chinese);
        assert_eq!(analyze_caret("// ", "java", 0, 3, false, &cfg()).mode, ImeMode::Chinese);
    }

    #[test]
    fn code_area_and_strings() {
        let doc = r#"var s = "hello";"#;
        assert_eq!(analyze_caret(doc, "cs", 0, 4, false, &cfg()).mode, ImeMode::English);
        assert_eq!(analyze_caret(doc, "cs", 0, 11, false, &cfg()).mode, ImeMode::English);
    }

    #[test]
    fn block_comment_detected() {
        let doc = "/*\n  comment line\n*/";
        // Before English word (not strictly between letters) -> Chinese.
        assert_eq!(analyze_caret(doc, "java", 1, 2, false, &cfg()).mode, ImeMode::Chinese);
        // Strictly between English letters -> English.
        assert_eq!(analyze_caret(doc, "java", 1, 5, false, &cfg()).mode, ImeMode::English);
    }
}
