//! Manages the persistent `smart-switch-helper` child process over stdin/stdout.

use openidea_plugin::host::{self, Child, Command};

pub struct ImeHelper {
    child: Option<Child>,
    host_filter: String,
    last_sent: Option<String>,
}

impl Default for ImeHelper {
    fn default() -> Self {
        Self {
            child: None,
            host_filter: "openidea".to_owned(),
            last_sent: None,
        }
    }
}

impl ImeHelper {
    pub fn set_host_filter(&mut self, filter: &str) {
        let Some(clean) = crate::config::sanitize_host_filter(filter) else {
            return;
        };
        if clean == self.host_filter {
            return;
        }
        self.host_filter = clean;
        if self.child.is_some() {
            let _ = self.send_and_read(&format!("SET_HOST {}", self.host_filter));
        }
    }

    pub fn restart(&mut self) -> Result<String, String> {
        self.stop();
        self.ensure_started()?;
        self.send_and_read("PING")
    }

    pub fn stop(&mut self) {
        if let Some(child) = self.child.take() {
            let _ = child.write("QUIT\n");
            let _ = child.kill();
        }
        self.last_sent = None;
    }

    pub fn switch(&mut self, mode: &str, force: bool) -> Result<String, String> {
        if !force && self.last_sent.as_deref() == Some(mode) {
            return Ok(format!("OK {mode} (cached)"));
        }
        let resp = self.send_and_read(&format!("SWITCH {mode}"))?;
        if resp.starts_with("OK ") {
            self.last_sent = Some(mode.to_owned());
        }
        Ok(resp)
    }

    pub fn status(&mut self) -> Result<String, String> {
        self.send_and_read("STATUS")
    }

    fn ensure_started(&mut self) -> Result<(), String> {
        if self.child.is_some() {
            return Ok(());
        }
        let cmd = Command::new("smart-switch-helper")
            .args(["--host", &self.host_filter]);
        let child = host::start(&cmd, None).map_err(|e| format!("failed to start smart-switch-helper: {e}"))?;
        self.child = Some(child);
        self.last_sent = None;
        Ok(())
    }

    fn send_and_read(&mut self, line: &str) -> Result<String, String> {
        self.ensure_started()?;
        let write_err = self
            .child
            .as_ref()
            .ok_or("helper not running")?
            .write(&format!("{line}\n"))
            .err();
        if let Some(e) = write_err {
            // Restart once if the previous child died.
            self.child = None;
            self.ensure_started()?;
            self.child
                .as_ref()
                .ok_or("helper restart failed")?
                .write(&format!("{line}\n"))
                .map_err(|e2| format!("write failed: {e}; retry failed: {e2}"))?;
        }
        // Poll briefly for the single-line response (helper responds in <1ms).
        for _ in 0..8 {
            let chunk = self
                .child
                .as_ref()
                .ok_or("helper not running")?
                .wait(15)
                .map_err(|e| format!("helper read error: {e}"))?;
            let out = chunk.stdout.trim();
            if !out.is_empty() {
                let first = out.lines().last().unwrap_or(out).trim().to_owned();
                return Ok(first);
            }
            if chunk.status.is_some() {
                self.child = None;
                return Err(format!("helper exited: {}", chunk.stderr.trim()));
            }
        }
        Ok("OK".to_owned())
    }
}
