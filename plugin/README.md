# Smart Switch for OpenIDEA

Context-aware input method switcher for **OpenIDEA (Plugin API 1.18)**, built as a sandboxed Rust WebAssembly Component with an optional Windows native IMM32 helper.

## Features

- Automatically switches between English and Chinese input methods based on caret context:
  - Code areas default to English
  - Multi-language comments (`//`, `///`, `/* */`, `#`, `--`, `<!-- -->`) and continuation `*` lines
  - Character-level proximity rules inside comments (adjacent Chinese → Chinese; strictly between English letters → English)
  - C# / Rust `//` vs `///` smart wait window (space or 3rd `/` switches immediately to Chinese)
  - String literals (SQL defaults to Chinese; configurable for other languages)
  - Vim mode integration (Normal / Visual / Command → English)
- Status bar indicator (`EN` / `中` / `暂停`, click to pause or resume)
- Colored end-of-line inline hint (`set_styled_decorations`) with customizable palette dialog
- Non-focus-stealing top-right bubble overlay
- Strict foreground window process isolation so external apps are never affected when OpenIDEA is unfocused

## Capabilities & Why Each Is Required

| Capability | Kind | Purpose |
| --- | --- | --- |
| `events` | required | Subscribe to `caret-moved`, `editor-focused`, `document-changed`, `input-mode-changed`, and `settings-changed`. |
| `events.input` | required | Observe editor caret position and Vim input mode changes to decide EN/ZH automatically. |
| `editor.read` | required | Read the active document text and language ID around the caret to classify code/comment/string context. |
| `project.read` | required | Read open document content and display end-of-line inline status decorations. |
| `storage` | required | Persist user-chosen palette colors and optional host process filter outside project settings. |
| `process:smart-switch-helper` | required | Launch the companion open-source Windows IMM32 helper (`helper/Program.cs`, built to `helper/dist/smart-switch-helper.exe`) over stdin/stdout to query and switch the OS IME only when OpenIDEA is the foreground window. No shell execution, no network access, and wildcard/control-character host filters are rejected. |

## Project Layout

- `plugin/` — Rust WASM Component (`yclothes.smart-switch`)
  - `plugin.toml` — Plugin manifest (`engines.openidea = "^1.18"`)
  - `src/context.rs` — Multi-language context classification engine
  - `src/helper.rs` — Managed stdin/stdout IPC client for `smart-switch-helper`
  - `src/config.rs` — Settings loader and input validators (`valid_hex_color`, `sanitize_host_filter`)
  - `src/lib.rs` — Event handling, status bar, inline hints, palette & bubble views
  - `web/bubble.html`, `web/palette.html` — Overlay and color palette UI
  - `dist/plugin.wasm` — Built WebAssembly Component
- `helper/` — Open-source native Windows IMM32 helper
  - `Program.cs` — Zero-dependency C# P/Invoke implementation
  - `src/main.rs` — Equivalent Rust implementation
  - `dist/smart-switch-helper.exe` — Compiled helper binary

## Build & Check

```powershell
# 1. Build and test the plugin component
cd plugin
cargo test --lib
cargo build --release --target wasm32-wasip2
Copy-Item -Force target\wasm32-wasip2\release\smart_switch_openidea.wasm dist\plugin.wasm
openidea-plugin check .

# 2. Build the Windows helper (from open-source helper/Program.cs)
C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe /nologo /optimize+ /target:exe `
  /out:helper\dist\smart-switch-helper.exe `
  helper\Program.cs
```

## Current Platform API Notes

- Caret color customization and low-level raw `Shift`/`Ctrl` key hooks are not currently exposed by OpenIDEA Plugin API 1.18.
- Non-editor text fields (such as Git commit boxes or global search dialogs) do not currently emit editor caret focus events.

## License

[MIT License](LICENSE) © 2026 Clothes
