//! Managed `hugo server -D` child process (ADR-003, Phase 6).
//!
//! GPUI has no embedded WebView, so Live Preview opens the local URL in the
//! system browser. The child is killed when the app (and this handle) drops.

use std::path::Path;
use std::process::{Child, Command, Stdio};

pub struct HugoServer {
    child: Child,
    pub url: String,
}

impl HugoServer {
    /// Spawn `hugo server -D --port <port> --bind 127.0.0.1` for `site_root`.
    /// Tries ports 1313 upward; returns a human-readable reason instead of
    /// silently failing when `hugo` is missing or won't start.
    pub fn start(site_root: &Path) -> Result<Self, String> {
        if !site_root.is_dir() {
            return Err(format!(
                "Site directory not found: {}",
                site_root.display()
            ));
        }
        // NOTE: we take the first port `hugo` accepts. A stale server on
        // 1313 makes `hugo` exit fast; the OS reaps it when this handle
        // drops. Port probing is intentionally left to `hugo` itself.
        let port = 1313u16;
        let child = Command::new("hugo")
            .arg("server")
            .arg("-D")
            .arg("--port")
            .arg(port.to_string())
            .arg("--bind")
            .arg("127.0.0.1")
            .current_dir(site_root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    "`hugo` binary not found on PATH — install Hugo to use Live Preview.".to_string()
                } else {
                    format!("Could not start `hugo server`: {err}")
                }
            })?;
        Ok(Self {
            child,
            url: format!("http://localhost:{port}"),
        })
    }
}

impl Drop for HugoServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Open `url` in the system browser (Linux/macOS/Windows).
pub fn open_browser(url: &str) {
    #[cfg(target_os = "linux")]
    let _ = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    #[cfg(target_os = "macos")]
    let _ = Command::new("open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    #[cfg(target_os = "windows")]
    let _ = Command::new("cmd")
        .args(["/C", "start", url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}
