//! Native Windows IMM32 IME switcher helper for Smart Switch (OpenIDEA).
//!
//! Zero external dependencies; links directly against user32.dll, imm32.dll, and kernel32.dll.
//! Strict foreground window PID/process-name isolation guarantees we never affect external
//! applications during IDE startup or when the IDE is unfocused.
//!
//! Interactive stdin/stdout protocol (one command per line):
//!   PING                    -> OK PONG
//!   STATUS                  -> OK EN | OK ZH | OK CAPS | SKIP ...
//!   SWITCH EN|ZH|CAPS       -> OK EN|ZH|CAPS | SKIP ...
//!   SET_HOST <substr>       -> OK HOST <substr>
//!   QUIT                    -> OK BYE (and exits)
//!
//! One-shot CLI mode:
//!   smart-switch-helper.exe status
//!   smart-switch-helper.exe switch en|zh|caps

use std::io::{self, BufRead, Write};

#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;
    use std::ptr;

    pub type HWND = *mut c_void;
    pub type HIMC = *mut c_void;
    pub type HANDLE = *mut c_void;
    pub type BOOL = i32;
    pub type DWORD = u32;
    pub type UINT = u32;
    pub type WPARAM = usize;
    pub type LPARAM = isize;
    pub type LRESULT = isize;
    pub type BYTE = u8;

    const WM_IME_CONTROL: UINT = 0x0283;
    const IMC_GETCONVERSIONMODE: WPARAM = 0x0001;
    const IMC_SETCONVERSIONMODE: WPARAM = 0x0002;
    const IMC_GETOPENSTATUS: WPARAM = 0x0005;
    const IMC_SETOPENSTATUS: WPARAM = 0x0006;

    const IME_CMODE_ALPHANUMERIC: DWORD = 0x0000;
    const IME_CMODE_NATIVE: DWORD = 0x0001;

    const VK_CAPITAL: i32 = 0x14;
    const KEYEVENTF_EXTENDEDKEY: DWORD = 0x0001;
    const KEYEVENTF_KEYUP: DWORD = 0x0002;
    const PROCESS_QUERY_LIMITED_INFORMATION: DWORD = 0x1000;

    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> HWND;
        fn GetWindowThreadProcessId(hwnd: HWND, lpdw_process_id: *mut DWORD) -> DWORD;
        fn GetCurrentThreadId() -> DWORD;
        fn AttachThreadInput(id_attach: DWORD, id_attach_to: DWORD, f_attach: BOOL) -> BOOL;
        fn GetFocus() -> HWND;
        fn SendMessageW(hwnd: HWND, msg: UINT, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
        fn GetKeyState(n_virt_key: i32) -> i16;
        fn keybd_event(b_vk: BYTE, b_scan: BYTE, dw_flags: DWORD, dw_extra_info: usize);
    }

    #[link(name = "imm32")]
    extern "system" {
        fn ImmGetDefaultIMEWnd(hwnd: HWND) -> HWND;
        fn ImmGetContext(hwnd: HWND) -> HIMC;
        fn ImmReleaseContext(hwnd: HWND, himc: HIMC) -> BOOL;
        fn ImmGetOpenStatus(himc: HIMC) -> BOOL;
        fn ImmSetOpenStatus(himc: HIMC, f_open: BOOL) -> BOOL;
        fn ImmGetConversionStatus(himc: HIMC, lpfdw_conversion: *mut DWORD, lpfdw_sentence: *mut DWORD) -> BOOL;
        fn ImmSetConversionStatus(himc: HIMC, fdw_conversion: DWORD, fdw_sentence: DWORD) -> BOOL;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(dw_desired_access: DWORD, b_inherit_handle: BOOL, dw_process_id: DWORD) -> HANDLE;
        fn CloseHandle(h_object: HANDLE) -> BOOL;
        fn QueryFullProcessImageNameW(h_process: HANDLE, dw_flags: DWORD, lp_exe_name: *mut u16, lpdw_size: *mut DWORD) -> BOOL;
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ImeTarget {
        English,
        Chinese,
        EnglishCaps,
    }

    impl ImeTarget {
        pub fn as_str(self) -> &'static str {
            match self {
                Self::English => "EN",
                Self::Chinese => "ZH",
                Self::EnglishCaps => "CAPS",
            }
        }
    }

    fn process_exe_name(pid: DWORD) -> Option<String> {
        if pid == 0 {
            return None;
        }
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            let mut buf = vec![0u16; 1024];
            let mut size = buf.len() as DWORD;
            let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size);
            CloseHandle(handle);
            if ok == 0 || size == 0 {
                return None;
            }
            let full = String::from_utf16_lossy(&buf[..size as usize]);
            let name = full.rsplit(['\\', '/']).next().unwrap_or(&full).to_owned();
            Some(name)
        }
    }

    fn is_caps_lock_on() -> bool {
        unsafe { (GetKeyState(VK_CAPITAL) & 1) != 0 }
    }

    fn set_caps_lock(desired: bool) {
        if is_caps_lock_on() == desired {
            return;
        }
        unsafe {
            keybd_event(VK_CAPITAL as BYTE, 0x45, KEYEVENTF_EXTENDEDKEY, 0);
            keybd_event(VK_CAPITAL as BYTE, 0x45, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP, 0);
        }
    }

    fn target_windows(fg: HWND, fg_thread: DWORD) -> Vec<HWND> {
        let mut windows = Vec::with_capacity(2);
        unsafe {
            let cur_thread = GetCurrentThreadId();
            let attached = if fg_thread != 0 && fg_thread != cur_thread {
                AttachThreadInput(cur_thread, fg_thread, 1) != 0
            } else {
                false
            };
            let focused = GetFocus();
            if attached {
                AttachThreadInput(cur_thread, fg_thread, 0);
            }
            if !focused.is_null() {
                windows.push(focused);
            }
        }
        if !windows.contains(&fg) {
            windows.push(fg);
        }
        windows
    }

    fn ensure_host_foreground(host_filter: &str) -> Result<(HWND, DWORD), String> {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() {
                return Err("SKIP NO_FG".to_owned());
            }
            let mut pid: DWORD = 0;
            let fg_thread = GetWindowThreadProcessId(fg, &mut pid);
            if pid == 0 {
                return Err("SKIP NO_PID".to_owned());
            }
            if !host_filter.is_empty() && host_filter != "*" {
                let exe = process_exe_name(pid).unwrap_or_default();
                if !exe.to_ascii_lowercase().contains(&host_filter.to_ascii_lowercase()) {
                    return Err(format!("SKIP NOT_HOST {exe}"));
                }
            }
            Ok((fg, fg_thread))
        }
    }

    pub fn query_status(host_filter: &str) -> String {
        let (fg, fg_thread) = match ensure_host_foreground(host_filter) {
            Ok(v) => v,
            Err(skip) => return skip,
        };
        if is_caps_lock_on() {
            return "OK CAPS".to_owned();
        }
        let windows = target_windows(fg, fg_thread);
        unsafe {
            for hwnd in &windows {
                let himc = ImmGetContext(*hwnd);
                if !himc.is_null() {
                    let open = ImmGetOpenStatus(himc) != 0;
                    let mut conv: DWORD = 0;
                    let mut sent: DWORD = 0;
                    let _ = ImmGetConversionStatus(himc, &mut conv, &mut sent);
                    ImmReleaseContext(*hwnd, himc);
                    return if open && (conv & IME_CMODE_NATIVE != 0) {
                        "OK ZH".to_owned()
                    } else if open {
                        "OK ZH".to_owned()
                    } else {
                        "OK EN".to_owned()
                    };
                }
            }
            for hwnd in &windows {
                let ime_wnd = ImmGetDefaultIMEWnd(*hwnd);
                if !ime_wnd.is_null() {
                    let open = SendMessageW(ime_wnd, WM_IME_CONTROL, IMC_GETOPENSTATUS, 0) != 0;
                    let conv = SendMessageW(ime_wnd, WM_IME_CONTROL, IMC_GETCONVERSIONMODE, 0) as DWORD;
                    return if open || (conv & IME_CMODE_NATIVE != 0) {
                        "OK ZH".to_owned()
                    } else {
                        "OK EN".to_owned()
                    };
                }
            }
        }
        "OK EN".to_owned()
    }

    pub fn switch_to(target: ImeTarget, host_filter: &str) -> String {
        let (fg, fg_thread) = match ensure_host_foreground(host_filter) {
            Ok(v) => v,
            Err(skip) => return skip,
        };

        let is_zh = matches!(target, ImeTarget::Chinese);
        let want_caps = matches!(target, ImeTarget::EnglishCaps);

        // Synchronize CapsLock state first.
        set_caps_lock(want_caps);

        let open_val: isize = if is_zh { 1 } else { 0 };
        let conv_val: DWORD = if is_zh { IME_CMODE_NATIVE } else { IME_CMODE_ALPHANUMERIC };

        let windows = target_windows(fg, fg_thread);
        unsafe {
            for hwnd in windows {
                // Channel 1: WM_IME_CONTROL on default IME window.
                let ime_wnd = ImmGetDefaultIMEWnd(hwnd);
                if !ime_wnd.is_null() {
                    SendMessageW(ime_wnd, WM_IME_CONTROL, IMC_SETOPENSTATUS, open_val);
                    SendMessageW(ime_wnd, WM_IME_CONTROL, IMC_SETCONVERSIONMODE, conv_val as isize);
                }

                // Channel 2: Direct HIMC context control.
                let himc = ImmGetContext(hwnd);
                if !himc.is_null() {
                    ImmSetOpenStatus(himc, if is_zh { 1 } else { 0 });
                    ImmSetConversionStatus(himc, conv_val, 0);
                    ImmReleaseContext(hwnd, himc);
                }
            }
        }

        // Prevent unused warning on ptr::null_mut if refactored later.
        let _ = ptr::null_mut::<c_void>();
        format!("OK {}", target.as_str())
    }
}

#[cfg(not(windows))]
mod win32 {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ImeTarget {
        English,
        Chinese,
        EnglishCaps,
    }
    pub fn query_status(_host_filter: &str) -> String {
        "ERR UNSUPPORTED_OS".to_owned()
    }
    pub fn switch_to(_target: ImeTarget, _host_filter: &str) -> String {
        "ERR UNSUPPORTED_OS".to_owned()
    }
}

fn parse_target(s: &str) -> Option<win32::ImeTarget> {
    match s.trim().to_ascii_uppercase().as_str() {
        "EN" | "ENGLISH" => Some(win32::ImeTarget::English),
        "ZH" | "CN" | "CHINESE" | "MOTHER_TONGUE" => Some(win32::ImeTarget::Chinese),
        "CAPS" | "ENGLISH_CAPS_LOCK" => Some(win32::ImeTarget::EnglishCaps),
        _ => None,
    }
}

fn handle_line(line: &str, host_filter: &mut String) -> (String, bool) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return (String::new(), false);
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("").to_ascii_uppercase();
    let arg = parts.next().unwrap_or("").trim();

    match cmd.as_str() {
        "PING" => ("OK PONG".to_owned(), false),
        "STATUS" => (win32::query_status(host_filter), false),
        "SWITCH" => match parse_target(arg) {
            Some(target) => (win32::switch_to(target, host_filter), false),
            None => (format!("ERR UNKNOWN_TARGET {arg}"), false),
        },
        "SET_HOST" => {
            if arg.is_empty() {
                ("ERR EMPTY_HOST".to_owned(), false)
            } else {
                *host_filter = arg.to_owned();
                (format!("OK HOST {host_filter}"), false)
            }
        }
        "QUIT" | "EXIT" => ("OK BYE".to_owned(), true),
        _ => (format!("ERR UNKNOWN_CMD {cmd}"), false),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut host_filter = "openidea".to_owned();

    // Parse optional --host <substring> flag.
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--host" {
            if let Some(v) = args.get(i + 1) {
                host_filter = v.clone();
                i += 2;
                continue;
            }
        }
        positional.push(args[i].as_str());
        i += 1;
    }

    // One-shot CLI mode.
    if !positional.is_empty() {
        let cmd_line = positional.join(" ");
        let (resp, _) = handle_line(&cmd_line, &mut host_filter);
        println!("{resp}");
        return;
    }

    // Interactive stdin/stdout loop for OpenIDEA plugin host.
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let (resp, quit) = handle_line(&line, &mut host_filter);
        if !resp.is_empty() {
            let _ = writeln!(stdout, "{resp}");
            let _ = stdout.flush();
        }
        if quit {
            break;
        }
    }
}
