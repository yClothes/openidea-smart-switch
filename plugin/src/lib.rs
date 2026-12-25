//! Smart Switch for OpenIDEA.
//!
//! Reacts to `caret-moved`, `editor-focused`, `document-changed`, `input-mode-changed`,
//! and `settings-changed`, resolves the target input method (EN / ZH), switches Windows IME
//! through the companion `smart-switch-helper` native process (with strict foreground PID isolation),
//! updates the status bar indicator, and pushes non-focus-stealing bubble hints to the overlay.

mod config;
mod context;
mod helper;

use config::PluginConfig;
use context::{analyze_caret, normalize_lang, ImeMode, SceneDecision};
use helper::ImeHelper;
use openidea_plugin::host;
use openidea_plugin::views::{View, ViewEvent, Viewport, Views};
use openidea_plugin::{
    register_plugin, Context, DecorationColors, Error, Event, EventKind, Invocation, LogLevel,
    NotificationLevel, Plugin, Position, Range, StatusItem, StyledDecoration,
};
use serde::Deserialize;
use serde_json::json;
use std::time::{Duration, Instant};

const STATUS_ID: &str = "state";
const BUBBLE_VIEW_ID: &str = "bubble";
const PALETTE_VIEW_ID: &str = "palette";
const INLINE_DECORATION_SET: &str = "ime-inline-hint";

#[derive(Default)]
pub struct SmartSwitch {
    config: PluginConfig,
    helper: ImeHelper,
    initialized: bool,
    vim_normal: bool,
    last_mode: Option<ImeMode>,
    last_scene_key: &'static str,
    last_path: Option<String>,
    last_line: usize,
    last_line_len_u16: u32,
    inline_hint_shown_at: Option<Instant>,
    inline_hint_visible: bool,
    inline_hint_gen: u64,
    last_slash_event_path: Option<String>,
    pending_slash: bool,
}

#[derive(Deserialize)]
struct CaretMovedPayload {
    path: String,
    line: usize,
    col: usize,
    #[serde(default)]
    settled: bool,
}

#[derive(Deserialize)]
struct InputModePayload {
    #[allow(dead_code)]
    path: Option<String>,
    mode: String,
    #[allow(dead_code)]
    sub: Option<String>,
}

impl SmartSwitch {
    fn ensure_init(&mut self) {
        if self.initialized {
            return;
        }
        self.initialized = true;
        self.config = PluginConfig::load();
        self.helper.set_host_filter(&self.config.host_process_filter);
        let _ = host::subscribe(EventKind::CaretMoved);
        let _ = host::subscribe(EventKind::EditorFocused);
        let _ = host::subscribe(EventKind::DocumentChanged);
        let _ = host::subscribe(EventKind::InputModeChanged);
        let _ = host::subscribe(EventKind::SettingsChanged);
        self.update_status_bar();
    }

    fn update_status_bar(&self) {
        let (text, tooltip) = if !self.config.enabled {
            ("暂停".to_owned(), "Smart Switch 已暂停（点击恢复）".to_owned())
        } else {
            match self.last_mode {
                Some(ImeMode::Chinese) => ("中".to_owned(), "Smart Switch: 中文（点击暂停）".to_owned()),
                _ => ("EN".to_owned(), "Smart Switch: 英文（点击暂停）".to_owned()),
            }
        };
        let item = StatusItem {
            text,
            tooltip: Some(tooltip),
            command: Some("toggle".to_owned()),
        };
        host::set_status_item(STATUS_ID, &item);
    }

    fn show_bubble(&self, decision: &SceneDecision) {
        if !self.config.show_bubble_tip {
            return;
        }
        let duration = if self.config.hint_duration_ms == 0 {
            3000
        } else {
            self.config.hint_duration_ms
        };
        let payload = json!({
            "mode": decision.mode.as_cmd_arg(),
            "label": decision.label,
            "durationMs": duration,
        });
        if let Err(err) = host::post_view_message(BUBBLE_VIEW_ID, &payload.to_string()) {
            host::log(LogLevel::Warn, &format!("气泡提示发送失败: {err}"));
        }
    }

    fn update_inline_hint(&mut self, path: &str, line: usize, eol_u16: u32, decision: &SceneDecision, changed: bool) {
        if !self.config.show_inline_line_hint || !self.config.enabled {
            self.clear_inline_hint();
            return;
        }

        // If configured to show only on scene change, auto-hide once duration elapses.
        if self.config.inline_hint_only_on_change && !changed {
            if self.inline_hint_visible && self.config.hint_duration_ms > 0 {
                if let Some(shown_at) = self.inline_hint_shown_at {
                    if shown_at.elapsed() >= Duration::from_millis(self.config.hint_duration_ms) {
                        self.clear_inline_hint();
                    }
                }
            }
            return;
        }

        let (badge, fg) = match decision.mode {
            ImeMode::Chinese => ("中", self.config.chinese_hint_color.as_str()),
            ImeMode::English => ("EN", self.config.english_hint_color.as_str()),
        };
        let after_text = if self.config.inline_hint_style == "badge" {
            format!("  {badge}")
        } else {
            format!("  {badge} · {}", decision.label)
        };
        let pos = Position::new(line as u32, eol_u16);
        let item = StyledDecoration {
            range: Range::new(pos, pos),
            style: String::new(),
            hover: Some(format!("Smart Switch：{badge} · {}", decision.label)),
            after: Some(after_text),
            markdown_hover: None,
            colors: Some(DecorationColors {
                foreground: Some(fg.to_owned()),
                background: None,
            }),
        };
        let _ = host::clear_decorations(INLINE_DECORATION_SET);
        match host::set_styled_decorations(path, INLINE_DECORATION_SET, &[item]) {
            Ok(()) => {
                self.inline_hint_visible = true;
                self.inline_hint_shown_at = Some(Instant::now());
                self.inline_hint_gen = self.inline_hint_gen.wrapping_add(1);
                if self.config.hint_duration_ms > 0 {
                    let timer_msg = json!({
                        "op": "arm-clear",
                        "gen": self.inline_hint_gen,
                        "delayMs": self.config.hint_duration_ms,
                    });
                    let _ = host::post_view_message(BUBBLE_VIEW_ID, &timer_msg.to_string());
                } else {
                    let cancel_msg = json!({ "op": "cancel-clear" });
                    let _ = host::post_view_message(BUBBLE_VIEW_ID, &cancel_msg.to_string());
                }
            }
            Err(err) => {
                host::log(LogLevel::Warn, &format!("行尾内联提示渲染失败: {err}"));
            }
        }
    }

    fn clear_inline_hint(&mut self) {
        if self.inline_hint_visible {
            let _ = host::clear_decorations(INLINE_DECORATION_SET);
            self.inline_hint_visible = false;
            self.inline_hint_shown_at = None;
        }
    }

    fn expire_inline_hint_if_due(&mut self) {
        if !self.inline_hint_visible || self.config.hint_duration_ms == 0 {
            return;
        }
        if let Some(shown_at) = self.inline_hint_shown_at {
            if shown_at.elapsed() >= Duration::from_millis(self.config.hint_duration_ms) {
                self.clear_inline_hint();
            }
        }
    }

    fn apply_decision(&mut self, decision: SceneDecision, force: bool, inline_target: Option<(&str, usize, u32)>) {
        let changed = self.last_mode != Some(decision.mode) || self.last_scene_key != decision.scene_key;
        self.last_mode = Some(decision.mode);
        self.last_scene_key = decision.scene_key;
        self.update_status_bar();

        let show_now = changed || force;
        if let Some((path, line, eol_u16)) = inline_target {
            self.update_inline_hint(path, line, eol_u16, &decision, show_now);
        } else if let Some(path) = self.last_path.clone() {
            self.update_inline_hint(&path, self.last_line, self.last_line_len_u16, &decision, show_now);
        }

        if show_now {
            match self.helper.switch(decision.mode.as_cmd_arg(), force) {
                Ok(resp) => {
                    if resp.starts_with("OK ") && changed {
                        self.show_bubble(&decision);
                    }
                }
                Err(err) => {
                    host::log(LogLevel::Warn, &format!("IME switch failed: {err}"));
                }
            }
        }
    }

    fn evaluate_editor(&mut self, path: &str, line: usize, col: usize, just_typed_slash: bool) {
        if !self.config.enabled {
            self.clear_inline_hint();
            return;
        }

        let Some(project) = host::project_of(path) else {
            return;
        };
        let Ok(doc) = project.document(path) else {
            return;
        };
        let eol_u16 = doc
            .text
            .split('\n')
            .nth(line)
            .map(|s| s.strip_suffix('\r').unwrap_or(s).encode_utf16().count() as u32)
            .unwrap_or(0);
        self.last_path = Some(path.to_owned());
        self.last_line = line;
        self.last_line_len_u16 = eol_u16;

        if self.config.vim_integration && self.vim_normal {
            self.apply_decision(
                SceneDecision {
                    mode: ImeMode::English,
                    label: "Vim Normal 切换为英文".to_owned(),
                    scene_key: "vim-normal",
                },
                false,
                Some((path, line, eol_u16)),
            );
            return;
        }

        let lang_raw = host::open_editors()
            .ok()
            .and_then(|list| list.into_iter().find(|e| e.path == path).map(|e| e.language))
            .unwrap_or_default();
        let lang = normalize_lang(&lang_raw, path);

        let decision = analyze_caret(&doc.text, &lang, line, col, just_typed_slash, &self.config);
        self.apply_decision(decision, false, Some((path, line, eol_u16)));
    }

    fn handle_other(&mut self, kind: &str, data: &str, ctx: &Invocation) {
        match kind {
            "settings-changed" => {
                self.config = PluginConfig::load();
                self.helper.set_host_filter(&self.config.host_process_filter);
                if !self.config.enabled || !self.config.show_inline_line_hint {
                    self.clear_inline_hint();
                }
                self.update_status_bar();
            }
            "input-mode-changed" => {
                if let Ok(payload) = serde_json::from_str::<InputModePayload>(data) {
                    let is_normal = payload.mode.eq_ignore_ascii_case("normal")
                        || payload.mode.eq_ignore_ascii_case("visual")
                        || payload.mode.eq_ignore_ascii_case("command");
                    self.vim_normal = is_normal;
                    if self.config.enabled && self.config.vim_integration && is_normal {
                        self.apply_decision(
                            SceneDecision {
                                mode: ImeMode::English,
                                label: "Vim Normal 切换为英文".to_owned(),
                                scene_key: "vim-normal",
                            },
                            true,
                            None,
                        );
                    }
                }
            }
            "caret-moved" => {
                if let Ok(payload) = serde_json::from_str::<CaretMovedPayload>(data) {
                    let just_slash = self.pending_slash
                        && !payload.settled
                        && self.last_slash_event_path.as_deref() == Some(payload.path.as_str());
                    if payload.settled {
                        self.pending_slash = false;
                    }
                    self.evaluate_editor(&payload.path, payload.line, payload.col, just_slash);
                }
                let _ = ctx;
            }
            _ => {}
        }
    }
}

impl Plugin for SmartSwitch {
    fn activate(&mut self, _ctx: &Context) -> Result<(), Error> {
        self.ensure_init();
        Ok(())
    }

    fn run_command(&mut self, id: &str, ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
        self.ensure_init();
        match id {
            "toggle" => {
                self.config.enabled = !self.config.enabled;
                if !self.config.enabled {
                    self.clear_inline_hint();
                }
                self.update_status_bar();
                let msg = if self.config.enabled {
                    "Smart Switch 已恢复自动切换"
                } else {
                    "Smart Switch 已暂停自动切换"
                };
                host::notify(NotificationLevel::Info, "Smart Switch", msg);
                Ok(Some(msg.to_owned()))
            }
            "switch-en" => {
                self.apply_decision(
                    SceneDecision {
                        mode: ImeMode::English,
                        label: "手动切换为英文".to_owned(),
                        scene_key: "manual-en",
                    },
                    true,
                    None,
                );
                Ok(Some("EN".to_owned()))
            }
            "switch-zh" => {
                self.apply_decision(
                    SceneDecision {
                        mode: ImeMode::Chinese,
                        label: "手动切换为中文".to_owned(),
                        scene_key: "manual-zh",
                    },
                    true,
                    None,
                );
                Ok(Some("ZH".to_owned()))
            }
            "status" => {
                let helper_status = self
                    .helper
                    .status()
                    .unwrap_or_else(|e| format!("错误: {e}"));
                let msg = format!(
                    "自动切换={}, 当前状态={:?}, 场景={}, 助手={}",
                    self.config.enabled, self.last_mode, self.last_scene_key, helper_status
                );
                host::notify(NotificationLevel::Info, "Smart Switch 状态", &msg);
                Ok(Some(msg))
            }
            "open-palette" => {
                if let Err(err) = host::reveal_view(PALETTE_VIEW_ID) {
                    return Err(err);
                }
                let state_msg = json!({
                    "op": "palette-state",
                    "zhColor": self.config.chinese_hint_color,
                    "enColor": self.config.english_hint_color,
                });
                let _ = host::post_view_message(PALETTE_VIEW_ID, &state_msg.to_string());
                Ok(None)
            }
            "restart-helper" => match self.helper.restart() {
                Ok(r) => {
                    let msg = format!("输入法助手已重启: {r}");
                    host::notify(NotificationLevel::Info, "Smart Switch", &msg);
                    Ok(Some(msg))
                }
                Err(e) => Err(Error::Failed(e)),
            },
            _ => {
                let _ = ctx;
                Err(Error::NotFound(format!("command {id}")))
            }
        }
    }

    fn handle_events(&mut self, events: &[Event], ctx: &Invocation) {
        self.ensure_init();
        self.expire_inline_hint_if_due();
        for event in events {
            match event {
                Event::DocumentChanged(dc) => {
                    let typed_slash = dc.changes.iter().any(|c| c.insert == "/");
                    self.pending_slash = typed_slash;
                    if typed_slash {
                        self.last_slash_event_path = Some(dc.path.clone());
                    }
                }
                Event::EditorFocused(Some(path)) => {
                    self.pending_slash = false;
                    if let Some(ed) = ctx.editor() {
                        if let Ok(sels) = ed.selections() {
                            if let Some(first) = sels.first() {
                                self.evaluate_editor(
                                    path,
                                    first.start.line as usize,
                                    first.start.character as usize,
                                    false,
                                );
                                continue;
                            }
                        }
                    }
                    self.evaluate_editor(path, 0, 0, false);
                }
                Event::Other { kind, data } => {
                    self.handle_other(kind, data, ctx);
                }
                _ => {}
            }
        }
    }
}

impl Views for SmartSwitch {
    fn render(&mut self, view: &str, _viewport: Option<Viewport>, _ctx: &Invocation) -> Result<View, Error> {
        if view != BUBBLE_VIEW_ID && view != PALETTE_VIEW_ID {
            return Err(Error::NotFound(view.to_owned()));
        }
        Ok(View::message("Smart Switch"))
    }

    fn handle(&mut self, view: &str, event: ViewEvent, _ctx: &Invocation) -> Result<(), Error> {
        if let ViewEvent::Message(msg) = event {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&msg) {
                match (view, v.get("op").and_then(|x| x.as_str())) {
                    (BUBBLE_VIEW_ID, Some("clear-inline")) => {
                        let msg_gen = v.get("gen").and_then(|x| x.as_u64());
                        if msg_gen == Some(self.inline_hint_gen) {
                            self.clear_inline_hint();
                        }
                    }
                    (PALETTE_VIEW_ID, Some("palette-init")) => {
                        let state_msg = json!({
                            "op": "palette-state",
                            "zhColor": self.config.chinese_hint_color,
                            "enColor": self.config.english_hint_color,
                        });
                        let _ = host::post_view_message(PALETTE_VIEW_ID, &state_msg.to_string());
                    }
                    (PALETTE_VIEW_ID, Some("palette-save")) => {
                        if let Some(zh) = v.get("zhColor").and_then(|x| x.as_str()) {
                            let valid = config::valid_hex_color(zh.to_owned(), self.config.chinese_hint_color.clone());
                            let _ = host::storage::set(PluginConfig::STORAGE_ZH_COLOR, &valid);
                            self.config.chinese_hint_color = valid;
                        }
                        if let Some(en) = v.get("enColor").and_then(|x| x.as_str()) {
                            let valid = config::valid_hex_color(en.to_owned(), self.config.english_hint_color.clone());
                            let _ = host::storage::set(PluginConfig::STORAGE_EN_COLOR, &valid);
                            self.config.english_hint_color = valid;
                        }
                        host::notify(
                            NotificationLevel::Info,
                            "Smart Switch",
                            "调色板颜色已保存并生效",
                        );
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

register_plugin!(SmartSwitch, views);

#[cfg(test)]
mod tests {
    use super::config;

    #[test]
    fn host_filter_rejects_wildcard_and_control_chars() {
        assert_eq!(config::sanitize_host_filter("openidea"), Some("openidea".to_owned()));
        assert_eq!(config::sanitize_host_filter("openidea.exe"), Some("openidea.exe".to_owned()));
        assert_eq!(config::sanitize_host_filter("*"), None);
        assert_eq!(config::sanitize_host_filter(""), None);
        assert_eq!(config::sanitize_host_filter("openidea\nSWITCH ZH"), None);
        assert_eq!(config::sanitize_host_filter("openidea;cmd"), None);
    }

    #[test]
    fn hex_color_validator_accepts_hex_only() {
        assert_eq!(config::valid_hex_color("#ff5c5c".into(), "#000000".into()), "#ff5c5c");
        assert_eq!(config::valid_hex_color("red;background:url(x)".into(), "#000000".into()), "#000000");
    }
}
