//! Managed Hugo child process for Live Preview in the system browser.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const LOOPBACK: Ipv4Addr = Ipv4Addr::LOCALHOST;
const FIRST_PORT: u16 = 1313;
const LAST_PORT: u16 = 1328;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_millis(40);
const PROBE_TIMEOUT: Duration = Duration::from_millis(150);
const DIAGNOSTIC_LINES: usize = 8;
const MAX_LOG_LINE_BYTES: u64 = 4096;

pub struct HugoServer {
    child: Child,
    output: Arc<Mutex<HugoOutput>>,
    pub url: String,
}

#[derive(Default)]
struct HugoOutput {
    ready_path: Option<String>,
    port_in_use: bool,
    finished: bool,
    tail: VecDeque<String>,
}

impl HugoOutput {
    fn record(&mut self, line: &str, port: u16, complete: bool) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        if complete && self.ready_path.is_none() {
            self.ready_path = announced_path(line, port).map(str::to_string);
        }
        let lower = line.to_ascii_lowercase();
        self.port_in_use |= (lower.contains(&format!(":{port}:"))
            && (lower.contains("address already in use")
                || lower.contains("only one usage of each socket address")
                || lower.contains("access a socket in a way forbidden")))
            || (lower.starts_with("port ")
                && lower.contains("already in use, attempting to use an available port"))
            || lower.starts_with(&format!("error: port {port} already in use"));
        if self.tail.len() == DIAGNOSTIC_LINES {
            self.tail.pop_front();
        }
        let limit = if is_error_line(line) {
            MAX_LOG_LINE_BYTES as usize
        } else {
            512
        };
        self.tail.push_back(line.chars().take(limit).collect());
    }

    fn describe(&self, mut message: String) -> String {
        let has_error = self.tail.iter().any(|line| is_error_line(line));
        if self
            .tail
            .iter()
            .any(|line| line.contains("You need to install Dart Sass"))
        {
            message.push_str("\nThis site's styles require standalone Dart Sass (sass) on PATH.");
        }
        for line in &self.tail {
            if has_error && !is_error_line(line) {
                continue;
            }
            // Hugo prints Cobra's flag help on some config errors.
            if line.starts_with('-') || line.starts_with("Use \"hugo server [command] --help\"") {
                continue;
            }
            message.push('\n');
            message.push_str(line);
        }
        message
    }
}

fn is_error_line(line: &str) -> bool {
    line.starts_with("ERROR ") || line.starts_with("Error:")
}

impl HugoServer {
    /// Build and probe the site off the UI thread. Cancellation reaps any pending child.
    pub fn start(site_root: &Path, cancelled: &AtomicBool) -> Result<Self, String> {
        if !site_root.is_dir() {
            return Err(format!("Site directory not found: {}", site_root.display()));
        }

        let deadline = Instant::now() + STARTUP_TIMEOUT;
        let mut last_collision = None;
        for port in FIRST_PORT..=LAST_PORT {
            check_cancelled(cancelled)?;
            if Instant::now() >= deadline {
                return Err(last_collision.unwrap_or_else(|| startup_timeout(port)));
            }
            let addr = SocketAddr::from((LOOPBACK, port));
            // Hugo must bind this port itself. Catch a competing bind after this
            // preflight through the specific child's output and exit status.
            match TcpListener::bind(addr) {
                Ok(listener) => drop(listener),
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                    ) =>
                {
                    continue;
                }
                Err(err) => return Err(format!("Could not check local port {port}: {err}")),
            }
            let mut server = Self::spawn(site_root, port)?;
            if let Some(path) = server.wait_until_ready(addr, deadline, cancelled)? {
                server.url = format!("http://{addr}{path}");
                return Ok(server);
            }
            last_collision = Some(server.describe(format!("Hugo could not bind at port {port}.")));
        }
        let message = format!(
            "No port in the range {FIRST_PORT}–{LAST_PORT} was available for Hugo Live Preview."
        );
        Err(match last_collision {
            Some(detail) => format!("{message}\n{detail}"),
            None => message,
        })
    }

    fn spawn(site_root: &Path, port: u16) -> Result<Self, String> {
        let monitoring_error = |err| format!("Could not capture Hugo output: {err}");
        let (reader, writer) = io::pipe().map_err(monitoring_error)?;
        let stderr = writer.try_clone().map_err(monitoring_error)?;
        let child = Command::new("hugo")
            .args(["server", "-D", "--bind", "127.0.0.1", "--port"])
            .arg(port.to_string())
            .env("NO_COLOR", "1")
            .current_dir(site_root)
            .stdin(Stdio::null())
            .stdout(writer)
            .stderr(stderr)
            .spawn()
            .map_err(|err| {
                if err.kind() == io::ErrorKind::NotFound {
                    "`hugo` binary not found on PATH. Install Hugo to use Live Preview.".to_string()
                } else {
                    format!("Could not start `hugo server`: {err}")
                }
            })?;
        let server = Self {
            child,
            output: Arc::new(Mutex::new(HugoOutput::default())),
            url: String::new(),
        };
        let output = server.output.clone();
        thread::Builder::new()
            .name("hugo-output".into())
            .spawn(move || {
                let mut reader = BufReader::new(reader);
                let mut bytes = Vec::new();
                while let Ok(1..) = reader
                    .by_ref()
                    .take(MAX_LOG_LINE_BYTES)
                    .read_until(b'\n', &mut bytes)
                {
                    let complete =
                        bytes.len() as u64 != MAX_LOG_LINE_BYTES || bytes.ends_with(b"\n");
                    let line = String::from_utf8_lossy(&bytes);
                    output.lock().unwrap().record(&line, port, complete);
                    if !complete && reader.skip_until(b'\n').is_err() {
                        break;
                    }
                    bytes.clear();
                }
                output.lock().unwrap().finished = true;
            })
            .map_err(monitoring_error)?;
        Ok(server)
    }

    /// `Ok(None)` means the child reported a bind collision. Try the next port.
    fn wait_until_ready(
        &mut self,
        addr: SocketAddr,
        deadline: Instant,
        cancelled: &AtomicBool,
    ) -> Result<Option<String>, String> {
        loop {
            check_cancelled(cancelled)?;
            if let Some(status) = self.try_wait()? {
                // The exited child may still have final diagnostics in the pipe.
                let drain_deadline = Instant::now() + PROBE_TIMEOUT;
                while Instant::now() < drain_deadline && !self.output.lock().unwrap().finished {
                    thread::sleep(POLL_INTERVAL);
                }
                let output = self.output.lock().unwrap();
                if output.port_in_use {
                    return Ok(None);
                }
                return Err(output.describe(format!(
                    "Hugo Live Preview exited during startup ({status})."
                )));
            }
            if Instant::now() >= deadline {
                return Err(self.describe(startup_timeout(addr.port())));
            }
            let path = {
                let output = self.output.lock().unwrap();
                // A multihost fallback can override --bind for a secondary port.
                if output.port_in_use {
                    return Ok(None);
                }
                output.ready_path.clone()
            };
            // A listener can exist before Hugo has built the site, and a
            // competing service can respond without this child's announcement.
            if let Some(path) = path
                && responds_to_http(addr, &path)
            {
                check_cancelled(cancelled)?;
                self.check_running()?;
                return Ok(Some(path));
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn try_wait(&mut self) -> Result<Option<std::process::ExitStatus>, String> {
        self.child
            .try_wait()
            .map_err(|err| format!("Could not check the Hugo preview process: {err}"))
    }

    /// A nonblocking process check for an already-running preview.
    pub fn check_running(&mut self) -> Result<(), String> {
        match self.try_wait()? {
            Some(status) => Err(self.describe(format!("Hugo Live Preview stopped ({status})."))),
            None => Ok(()),
        }
    }

    fn describe(&self, message: String) -> String {
        self.output.lock().unwrap().describe(message)
    }
}

impl Drop for HugoServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Relaxed) {
        return Err("Hugo Live Preview startup was cancelled.".to_string());
    }
    Ok(())
}

fn startup_timeout(port: u16) -> String {
    format!(
        "Hugo Live Preview did not become ready at {LOOPBACK}:{port} within {STARTUP_TIMEOUT:?}."
    )
}

fn announced_path(line: &str, port: u16) -> Option<&str> {
    let url = line
        .strip_prefix("Web Server is available at ")?
        .split_ascii_whitespace()
        .next()?;
    let authority = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("//"))?;
    let (host_port, path) = authority.split_at(authority.find('/').unwrap_or(authority.len()));
    let (host, announced_port) = host_port.rsplit_once(':')?;
    if !matches!(host, "localhost" | "127.0.0.1") || announced_port.parse::<u16>().ok()? != port {
        return None;
    }
    Some(if path.is_empty() { "/" } else { path })
}

fn responds_to_http(addr: SocketAddr, path: &str) -> bool {
    let request = || -> io::Result<bool> {
        let mut stream = TcpStream::connect_timeout(&addr, PROBE_TIMEOUT)?;
        stream.set_read_timeout(Some(PROBE_TIMEOUT))?;
        stream.set_write_timeout(Some(PROBE_TIMEOUT))?;
        let (path, _) = path.split_once('#').unwrap_or((path, ""));
        write!(
            stream,
            "HEAD {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        )?;
        let mut prefix = [0; 7];
        stream.read_exact(&mut prefix)?;
        Ok(&prefix == b"HTTP/1.")
    };
    request().unwrap_or(false)
}

/// Open the ready local preview and surface launcher errors.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn open_browser(url: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let opener = "xdg-open";
    #[cfg(target_os = "macos")]
    let opener = "open";

    let launch_url = url.to_owned();
    let (sender, receiver) = std::sync::mpsc::channel();
    let launch_error = |detail: &dyn std::fmt::Display| {
        format!("Could not open Live Preview in the browser: {detail}. Open {url} manually.")
    };
    thread::Builder::new()
        .name("preview-browser".into())
        .spawn(move || {
            let result = Command::new(opener)
                .arg(launch_url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = sender.send(result);
        })
        .map_err(|err| launch_error(&err))?;
    // xdg-open can stay attached to the browser. The thread still reaps it.
    use std::sync::mpsc::RecvTimeoutError;
    match receiver.recv_timeout(Duration::from_millis(500)) {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Ok(status)) => Err(launch_error(&format_args!("{opener} returned {status}"))),
        Ok(Err(err)) => Err(launch_error(&err)),
        Err(RecvTimeoutError::Timeout) => Ok(()),
        Err(err) => Err(launch_error(&err)),
    }
}

#[cfg(target_os = "windows")]
pub fn open_browser(url: &str) -> Result<(), String> {
    use std::ffi::c_void;
    use std::ptr::null;

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const SW_SHOWNORMAL: i32 = 1;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *const c_void, mode: u32) -> i32;
        fn CoUninitialize();
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            window: *const c_void,
            verb: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> isize;
    }

    let wide_url: Vec<_> = url.encode_utf16().chain([0]).collect();
    // Shell handlers may use COM. The null-terminated URL stays live through the call.
    let result = unsafe {
        let initialized = CoInitializeEx(null(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let result = ShellExecuteW(
            null(),
            null(),
            wide_url.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
        if initialized >= 0 {
            CoUninitialize();
        }
        result
    };
    if result > 32 {
        return Ok(());
    }
    Err(format!(
        "Could not open Live Preview in the browser (Windows shell error {result}). Open {url} manually."
    ))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn open_browser(url: &str) -> Result<(), String> {
    Err(format!("Open {url} in your browser to view Live Preview."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announcement_matches_the_requested_port_and_preserves_the_base_path() {
        let line =
            "Web Server is available at http://localhost:1314/blog/ (bind address 127.0.0.1)";
        assert_eq!(announced_path(line, 1314), Some("/blog/"));
        assert_eq!(announced_path(line, 1313), None);
        assert_eq!(
            announced_path("Web Server is available at //localhost:1314/", 1314),
            Some("/")
        );
        assert_eq!(
            announced_path("Web Server is available at http://example.org:1314/", 1314),
            None
        );
    }

    #[test]
    fn startup_output_distinguishes_build_errors_and_bind_collisions() {
        let mut output = HugoOutput::default();
        output.record("Error: failed to load config: invalid TOML", 1313, true);
        assert!(!output.port_in_use);
        assert!(output.describe(String::new()).contains("invalid TOML"));
        output.record(
            "Error: server startup failed: listen tcp 127.0.0.1:1313: bind: address already in use",
            1313,
            true,
        );
        assert!(output.port_in_use);

        let mut output = HugoOutput::default();
        output.record(
            "port 1314 already in use, attempting to use an available port",
            1313,
            true,
        );
        assert!(output.port_in_use);
    }

    #[test]
    fn startup_diagnostics_preserve_the_cause_of_a_long_render_error() {
        let render_error = format!(
            "ERROR error building site: {} TOCSS-DART: You need to install Dart Sass.",
            "/path/to/a/template.html ".repeat(45)
        );
        let mut output = HugoOutput::default();
        output.record("Watching for changes in content", 1313, true);
        output.record("Built in 13 ms", 1313, true);
        output.record(&render_error, 1313, true);

        let diagnostic = output.describe("Hugo Live Preview exited during startup.".into());
        assert!(diagnostic.contains("You need to install Dart Sass"));
        assert!(!diagnostic.contains("Watching for changes"));
        assert!(!diagnostic.contains("Built in"));
    }

    #[test]
    fn diagnostics_keep_only_the_recent_bounded_output() {
        let mut output = HugoOutput::default();
        output.record("Earlier message", 1313, true);
        for _ in 0..DIAGNOSTIC_LINES {
            output.record(&"ض".repeat(800), 1313, true);
        }
        let diagnostic = output.describe(String::new());
        assert!(!diagnostic.contains("Earlier message"));
        assert_eq!(diagnostic.chars().count(), DIAGNOSTIC_LINES * 513);
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_http_server_cannot_satisfy_readiness() {
        let listener = TcpListener::bind((LOOPBACK, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let finished = AtomicBool::new(false);
        let mut server = HugoServer {
            child: Command::new("sleep").arg("3").spawn().unwrap(),
            output: Arc::default(),
            url: String::new(),
        };
        thread::scope(|scope| {
            scope.spawn(|| {
                while !finished.load(Ordering::Relaxed) {
                    if let Ok((mut stream, _)) = listener.accept() {
                        stream.set_nonblocking(false).unwrap();
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
                    }
                    thread::sleep(Duration::from_millis(1));
                }
            });
            let other_server_is_available = responds_to_http(addr, "/");
            let deadline = Instant::now() + PROBE_TIMEOUT;
            let result = server.wait_until_ready(addr, deadline, &AtomicBool::new(false));
            finished.store(true, Ordering::Relaxed);
            assert!(other_server_is_available);
            assert!(result.unwrap_err().contains("did not become ready"));
        });
    }
}
