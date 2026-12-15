//! Managed Hugo child process for Live Preview in the system browser.

use std::collections::VecDeque;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use super::{command_diagnostic, development_command};

const LOOPBACK: Ipv4Addr = Ipv4Addr::LOCALHOST;
const FIRST_PORT: u16 = 1313;
const LAST_PORT: u16 = 1328;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_millis(40);
const PROBE_TIMEOUT: Duration = Duration::from_millis(150);
const DIAGNOSTIC_LINES: usize = 8;
const MAX_LOG_LINE_BYTES: u64 = 256 * 1024;
const MAX_ERROR_CHARS: usize = 4096;
const PAGE_TIMEOUT: Duration = Duration::from_secs(10);
const REBUILD_HISTORY: usize = 16;

pub struct HugoServer {
    child: Child,
    root: PathBuf,
    output: Arc<Mutex<HugoOutput>>,
    pub url: String,
}

#[derive(Default)]
struct HugoOutput {
    ready_path: Option<String>,
    port_in_use: bool,
    finished: bool,
    tail: VecDeque<String>,
    errors: VecDeque<String>,
    events: Vec<PathBuf>,
    rebuilding: Option<Rebuild>,
    rebuilds: VecDeque<Rebuild>,
}

struct Rebuild {
    started: Instant,
    started_at: SystemTime,
    paths: Vec<PathBuf>,
    error: Option<String>,
    full: bool,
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
        if complete {
            self.record_rebuild(line);
        }
        if line.starts_with("DEBUG ") || line.starts_with("INFO ") {
            return;
        }
        let (lines, limit) = if is_error_line(line) {
            (&mut self.errors, MAX_ERROR_CHARS)
        } else {
            (&mut self.tail, 512)
        };
        if lines.len() == DIAGNOSTIC_LINES {
            lines.pop_front();
        }
        lines.push_back(line.chars().take(limit).collect());
    }

    fn record_rebuild(&mut self, line: &str) {
        if let Some(events) = line.strip_prefix("DEBUG Received System Events:") {
            self.events = event_paths(events);
        } else if line.starts_with("Change")
            && line.contains("rebuilding site (#")
            && !line.starts_with("Change of Static files ")
        {
            self.rebuilding = Some(Rebuild {
                started: Instant::now(),
                started_at: SystemTime::now(),
                paths: std::mem::take(&mut self.events),
                error: None,
                full: false,
            });
        } else if let Some(rebuild) = self.rebuilding.as_mut() {
            if is_error_line(line) {
                rebuild.error = Some(line.chars().take(MAX_ERROR_CHARS).collect());
            }
            if line.starts_with("Total in ") || line.starts_with("Rebuilt in ") {
                let mut rebuild = self.rebuilding.take().expect("a build is running");
                rebuild.full = line.starts_with("Rebuilt in ");
                if self.rebuilds.len() == REBUILD_HISTORY {
                    self.rebuilds.pop_front();
                }
                self.rebuilds.push_back(rebuild);
            }
        }
    }

    fn describe(&self, mut message: String) -> String {
        if self.errors.iter().any(|line| {
            line.split_once("access denied: \"")
                .and_then(|(_, denied)| {
                    denied.split_once("\" is not whitelisted in policy \"security.exec.allow\"")
                })
                .and_then(|(command, _)| command.rsplit(['/', '\\']).next())
                .is_some_and(|name| {
                    matches!(name, "sass" | "dart-sass" | "sass.exe" | "dart-sass.exe")
                })
        }) {
            message.push_str("\nHugo blocked Dart Sass under security.exec.allow.");
            message.push_str(
                "\nWith Hugo's default policy, put Sass on PATH and set DART_SASS_BINARY=sass.",
            );
        }
        if self
            .errors
            .iter()
            .chain(&self.tail)
            .any(|line| line.contains("You need to install Dart Sass"))
        {
            message.push_str("\nThis site's styles require standalone Dart Sass (sass) on PATH.");
        }
        let lines = if self.errors.is_empty() {
            &self.tail
        } else {
            &self.errors
        };
        for line in lines {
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
        let child = development_command(site_root)
            .args([
                "server",
                "-D",
                "--disableFastRender",
                "--logLevel",
                "debug",
                "--bind",
                "127.0.0.1",
                "--port",
            ])
            .arg(port.to_string())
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
            root: site_root.to_path_buf(),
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

    /// A worker can resolve a page without taking ownership of the managed server.
    pub fn page_preview(&self) -> HugoPagePreview {
        HugoPagePreview {
            root: self.root.clone(),
            home: self.url.clone(),
            output: self.output.clone(),
        }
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
        return Err("Hugo Live Preview was cancelled.".to_string());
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
    http_status(addr, path).is_ok()
}

fn http_status(addr: SocketAddr, path: &str) -> io::Result<u16> {
    let mut stream = TcpStream::connect_timeout(&addr, PROBE_TIMEOUT)?;
    stream.set_read_timeout(Some(PROBE_TIMEOUT))?;
    stream.set_write_timeout(Some(PROBE_TIMEOUT))?;
    write!(
        stream,
        "HEAD {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )?;
    let mut status = String::new();
    BufReader::new(stream).take(1024).read_line(&mut status)?;
    let mut fields = status.split_ascii_whitespace();
    if fields
        .next()
        .is_some_and(|version| version.starts_with("HTTP/1."))
    {
        if let Some(code) = fields.next().and_then(|code| code.parse().ok()) {
            return Ok(code);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid HTTP status",
    ))
}

/// Capture immediately before a save to distinguish its build from older output.
#[derive(Clone, Copy, Debug)]
pub struct PreviewCheckpoint(Instant);

impl PreviewCheckpoint {
    pub fn before_write(started: Instant) -> Self {
        Self(started)
    }
}

#[derive(Clone)]
pub struct HugoPagePreview {
    root: PathBuf,
    home: String,
    output: Arc<Mutex<HugoOutput>>,
}

impl HugoPagePreview {
    #[cfg(test)]
    pub fn checkpoint(&self) -> PreviewCheckpoint {
        PreviewCheckpoint::before_write(Instant::now())
    }

    /// Resolve the saved document with Hugo and wait for its rendered local URL.
    pub fn resolve_page(
        &self,
        source: &Path,
        checkpoint: Option<PreviewCheckpoint>,
        cancelled: &AtomicBool,
    ) -> Result<String, String> {
        check_cancelled(cancelled)?;
        let canonical = source.canonicalize().map_err(|error| {
            format!(
                "Could not find {} for Live Preview: {error}",
                source.display()
            )
        })?;
        let modified = fs::metadata(&canonical)
            .and_then(|metadata| metadata.modified())
            .ok();
        let deadline = Instant::now() + PAGE_TIMEOUT;
        let output = list_content(&self.root, deadline, cancelled)?;
        let permalink = content_permalink(&output.stdout, &self.root, source, &canonical)?;
        let home = url::Url::parse(&self.home).map_err(|error| error.to_string())?;
        let addr = SocketAddr::from((
            LOOPBACK,
            home.port().ok_or("Hugo did not report a preview port.")?,
        ));
        let (request, url) = local_permalink(&home, &permalink)?;
        loop {
            check_cancelled(cancelled)?;
            if self.confirm_rebuild(source, &canonical, checkpoint, modified)? {
                match http_status(addr, &request) {
                    Ok(200..=299) => {
                        check_cancelled(cancelled)?;
                        return Ok(url);
                    }
                    Ok(status) => {
                        return Err(format!(
                            "Hugo could not serve the page for {} (HTTP {status}).",
                            source.display()
                        ));
                    }
                    Err(_) => {}
                }
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "Timed out waiting for Hugo to serve the saved page for {}.",
                    source.display()
                ));
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn confirm_rebuild(
        &self,
        source: &Path,
        canonical: &Path,
        checkpoint: Option<PreviewCheckpoint>,
        modified: Option<SystemTime>,
    ) -> Result<bool, String> {
        let output = self.output.lock().unwrap();
        if output.finished {
            return Err(output.describe("Hugo Live Preview stopped.".into()));
        }
        let Some(checkpoint) = checkpoint else {
            return Ok(true);
        };
        let build = output.rebuilds.iter().rev().find(|build| {
            build.started >= checkpoint.0
                && modified.is_none_or(|modified| build.started_at >= modified)
                && (build.full
                    || build
                        .paths
                        .iter()
                        .any(|path| path == source || path == canonical))
        });
        match build {
            Some(build) if build.error.is_some() => Err(format!(
                "Hugo could not rebuild the page for {}.\n{}",
                source.display(),
                build.error.as_deref().unwrap_or_default()
            )),
            Some(_) => Ok(true),
            None => Ok(false),
        }
    }
}

fn event_paths(events: &str) -> Vec<PathBuf> {
    // Hugo includes fsnotify's quoted absolute paths in each debug event batch.
    // Decode the quoted form so spaces and Windows path separators survive.
    let mut paths = Vec::new();
    let mut open = None;
    let mut escape = false;
    for (index, ch) in events.char_indices() {
        if escape {
            escape = false;
        } else if open.is_some() && ch == '\\' {
            escape = true;
        } else if ch == '"' {
            if let Some(start) = open.take() {
                if let Ok(path) = serde_json::from_str::<String>(&events[start..=index]) {
                    paths.push(PathBuf::from(path));
                }
            } else {
                open = Some(index);
            }
        }
    }
    paths
}

fn list_content(root: &Path, deadline: Instant, cancelled: &AtomicBool) -> Result<Output, String> {
    // File-backed output lets the worker poll a cancellable child without blocking on its pipes.
    let collect = || -> io::Result<Output> {
        let mut stdout = tempfile::tempfile()?;
        let mut stderr = tempfile::tempfile()?;
        let mut child = development_command(root)
            .args(["list", "all"])
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?)
            .spawn()?;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if !cancelled.load(Ordering::Relaxed) && Instant::now() < deadline => {
                    thread::sleep(POLL_INTERVAL);
                }
                result => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return match result {
                        Err(error) => Err(error),
                        Ok(_) if cancelled.load(Ordering::Relaxed) => Err(io::Error::new(
                            io::ErrorKind::Interrupted,
                            "Live Preview was cancelled",
                        )),
                        Ok(_) => Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "Hugo timed out listing content",
                        )),
                    };
                }
            }
        };
        stdout.rewind()?;
        stderr.rewind()?;
        let mut output = Output {
            status,
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        stdout.read_to_end(&mut output.stdout)?;
        stderr.read_to_end(&mut output.stderr)?;
        Ok(output)
    };
    let output = collect().map_err(|error| format!("Could not list pages with Hugo: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "Could not list pages with Hugo.\n{}",
            command_diagnostic(&output)
        ));
    }
    Ok(output)
}

fn content_permalink(
    csv: &[u8],
    root: &Path,
    source: &Path,
    canonical: &Path,
) -> Result<String, String> {
    let mut reader = csv::Reader::from_reader(csv);
    let csv_error = |error| format!("Could not read the Hugo content listing: {error}");
    let header = reader.headers().map_err(csv_error)?;
    let column = |name| header.iter().position(|key| key.eq_ignore_ascii_case(name));
    let (Some(path_column), Some(permalink_column)) = (column("path"), column("permalink")) else {
        return Err("The Hugo content listing is missing its path or permalink column.".into());
    };
    for record in reader.records() {
        let record = record.map_err(csv_error)?;
        let Some(path) = record.get(path_column).map(|path| root.join(path)) else {
            continue;
        };
        if path == source
            || path == canonical
            || path.canonicalize().is_ok_and(|path| path == canonical)
        {
            if let Some(permalink) = record.get(permalink_column).filter(|url| !url.is_empty()) {
                return Ok(permalink.to_owned());
            }
        }
    }
    Err(format!(
        "Hugo did not list a preview page for {}.",
        source.display()
    ))
}

fn local_permalink(home: &url::Url, permalink: &str) -> Result<(String, String), String> {
    let permalink = home
        .join(permalink)
        .map_err(|error| format!("Hugo returned an invalid permalink: {error}"))?;
    if !matches!(permalink.scheme(), "http" | "https") {
        return Err("Hugo returned a permalink with an unsupported URL scheme.".into());
    }
    let base = home.path().trim_end_matches('/');
    let path = permalink.path();
    let mut request = if path == base
        || path
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with('/'))
    {
        path.to_owned()
    } else {
        format!("{base}{path}")
    };
    if let Some(query) = permalink.query() {
        request.push('?');
        request.push_str(query);
    }
    let mut url = format!("{}{request}", home.origin().ascii_serialization());
    if let Some(fragment) = permalink.fragment() {
        url.push('#');
        url.push_str(fragment);
    }
    Ok((request, url))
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
pub(crate) static HUGO_INTEGRATION_SERVER: Mutex<()> = Mutex::new(());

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
    fn startup_diagnostics_keep_the_sass_error_after_the_security_config_dump() {
        let mut output = HugoOutput::default();
        let lines = r#"
ERROR error building site: error calling toCSS: access denied: "/opt/dart-sass/sass" is not whitelisted in policy "security.exec.allow"; the current security configuration is:
    [security.exec]
      allow = ['^(dart-)?sass$']
    [security.funcs]
      getenv = ['^HUGO_', '^CI$']
    [security.http]
      methods = ['(?i)GET|POST']
    [security.node]
      allowRead = ['.']
      allowWrite = []
      disable = false
render of "/" failed: error calling toCSS: access denied
"#;
        for line in lines.lines() {
            output.record(line, 1313, true);
        }

        let diagnostic = output.describe("Hugo Live Preview exited during startup.".into());
        assert!(diagnostic.contains(r#"access denied: "/opt/dart-sass/sass""#));
        assert!(diagnostic.contains("security.exec.allow"));
        assert!(diagnostic.contains("DART_SASS_BINARY"));
        assert!(diagnostic.contains("PATH"));
        assert!(!diagnostic.contains("[security.node]"));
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

    #[test]
    fn resolves_csv_by_header_and_preserves_the_encoded_base_path() {
        let root = Path::new("/test/site");
        let source = root.join("articles/annual,report.md");
        let csv = b"title,permalink,path\n\"An, update\",https://example.test/blog/%D9%81/,\"articles/annual,report.md\"\n";
        let permalink = content_permalink(csv, root, &source, &source).unwrap();
        let home = url::Url::parse("http://127.0.0.1:1314/blog/").unwrap();
        assert_eq!(
            local_permalink(&home, &permalink).unwrap(),
            (
                "/blog/%D9%81/".into(),
                "http://127.0.0.1:1314/blog/%D9%81/".into()
            )
        );
        assert_eq!(
            local_permalink(&home, "https://example.test/blogging/a/?q=x#details").unwrap(),
            (
                "/blog/blogging/a/?q=x".into(),
                "http://127.0.0.1:1314/blog/blogging/a/?q=x#details".into()
            )
        );
    }

    #[test]
    fn a_rebuild_must_follow_the_checkpoint_and_include_the_exact_source() {
        let preview = HugoPagePreview {
            root: "/test/site".into(),
            home: "http://127.0.0.1:1313/".into(),
            output: Arc::default(),
        };
        let source = Path::new("/test/site/articles/with space.md");
        let other = Path::new("/test/site/persian/with space.md");
        let simulate = |path: &Path, complete| {
            let paths = format!(
                "DEBUG Received System Events: [CREATE {}]",
                serde_json::to_string(path).unwrap()
            );
            let mut output = preview.output.lock().unwrap();
            output.record(&paths, 1313, true);
            output.record(
                "Change of Static files detected, rebuilding site (#1).",
                1313,
                true,
            );
            output.record("Change detected, rebuilding site (#1).", 1313, true);
            if complete {
                output.record("Total in 1 ms", 1313, true);
            }
        };
        simulate(source, true);
        let checkpoint = Some(preview.checkpoint());
        simulate(other, true);
        assert!(
            !preview
                .confirm_rebuild(source, source, checkpoint, None)
                .unwrap()
        );
        simulate(source, false);
        assert!(
            !preview
                .confirm_rebuild(source, source, checkpoint, None)
                .unwrap()
        );
        preview
            .output
            .lock()
            .unwrap()
            .record("Total in 1 ms", 1313, true);
        assert!(
            preview
                .confirm_rebuild(source, source, checkpoint, None)
                .unwrap()
        );
    }

    fn integration_hugo_available() -> bool {
        let available = Command::new("hugo")
            .arg("version")
            .output()
            .is_ok_and(|output| output.status.success());
        if !available {
            assert_ne!(
                std::env::var("SANTURI_REQUIRE_HUGO").as_deref(),
                Ok("1"),
                "Hugo must be available for this fixture"
            );
            eprintln!("Skipping the Hugo integration fixture because Hugo is unavailable.");
        }
        available
    }

    fn fixture_file(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn rendered_page(url: &str) -> String {
        let url = url::Url::parse(url).unwrap();
        let addr = SocketAddr::from((LOOPBACK, url.port().unwrap()));
        let mut connection = TcpStream::connect_timeout(&addr, PROBE_TIMEOUT).unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        write!(
            connection,
            "GET {} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n",
            url.path()
        )
        .unwrap();
        let mut response = String::new();
        connection.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        response
    }

    #[test]
    fn hugo_integration_conventional_site_process_lifecycle() {
        if !integration_hugo_available() {
            return;
        }
        let _lock = HUGO_INTEGRATION_SERVER
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fixture_file(root, "hugo.toml", "baseURL = 'https://example.test/'\n");
        fixture_file(root, "layouts/_default/single.html", "{{ .Content }}");
        fixture_file(
            root,
            "content/posts/conventional.md",
            "---\ntitle: Conventional\ndraft: true\n---\nConventional draft content",
        );
        let project = super::super::resolve_project(root).unwrap().unwrap();
        assert_eq!(project.content_roots[0].path, project.root.join("content"));
        let cancelled = AtomicBool::new(false);
        let mut server = HugoServer::start(&project.root, &cancelled).unwrap();
        let preview = server.page_preview();
        let url = preview
            .resolve_page(
                &project.root.join("content/posts/conventional.md"),
                None,
                &cancelled,
            )
            .unwrap();
        assert!(rendered_page(&url).contains("Conventional draft content"));
        server.check_running().unwrap();
        drop(server);
        assert!(
            TcpStream::connect(SocketAddr::from((
                LOOPBACK,
                url::Url::parse(&url).unwrap().port().unwrap()
            )))
            .is_err()
        );
    }

    #[test]
    fn hugo_integration_effective_project_creation_and_preview() {
        use super::super::{NewEntryKind, resolve_project, scan_content_root};

        if !integration_hugo_available() {
            return;
        }
        let _lock = HUGO_INTEGRATION_SERVER
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fixture_file(
            root,
            "config/_default/hugo.toml",
            "baseURL = 'https://example.test/blog/'\ncontentDir = 'articles'\nstaticDir = ['media', 'extra']\n\
             defaultContentLanguage = 'en'\ndisableLanguages = ['de']\n\
             [languages.en]\nlabel = 'English'\nweight = 1\n\
             [languages.fa]\nlabel = 'فارسی'\ncontentDir = 'persian'\nweight = 2\n\
             [languages.de]\ncontentDir = 'german'\n\
             [permalinks.page]\nposts = '/notes/:slug/'\n",
        );
        fixture_file(
            root,
            "config/development/hugo.toml",
            "contentDir = 'articles-dev'\n",
        );
        fixture_file(root, "layouts/_default/single.html", "{{ .Content }}");
        fixture_file(
            root,
            "archetypes/posts.md",
            "---\ntitle: 'A, {{ .Name | title }}'\ndraft: false\ncustom: preserve\ndate: {{ .Date }}\n---\nExpanded {{ .Name }} body\n",
        );
        fixture_file(
            root,
            "archetypes/guides/index.md",
            "---\ntitle: 'Bundle {{ .Name }}'\ndraft: false\n---\nBundle body\n",
        );
        fixture_file(root, "archetypes/guides/resource.txt", "Bundle resource");
        fixture_file(root, "archetypes/broken.md", "{{ missingFunction }}");
        fs::create_dir_all(root.join("articles-dev/guides")).unwrap();
        fs::create_dir_all(root.join("articles-dev/broken")).unwrap();
        fs::create_dir_all(root.join("persian/posts")).unwrap();

        let project = resolve_project(root).unwrap().unwrap();
        let root = &project.root;
        assert_eq!(project.base_path, "/blog/");
        assert_eq!(project.static_dir, root.join("media"));
        assert_eq!(project.content_roots.len(), 2);
        let en = &project.content_roots[0];
        let fa = &project.content_roots[1];
        assert_eq!(en.path, root.join("articles-dev"));
        assert_eq!(en.language_labels, ["English"]);
        assert_eq!(fa.path, root.join("persian"));
        assert_eq!(fa.language_labels, ["فارسی"]);
        assert!(!root.join("content").exists());

        let mut post = project
            .create_entry(
                &fa.path,
                Path::new("posts"),
                "spring trip",
                NewEntryKind::File,
            )
            .unwrap()
            .unwrap();
        assert_eq!(post.path, fa.path.join("posts/spring trip.md"));
        assert!(post.title.starts_with("A, Spring"), "{}", post.title);
        assert_eq!(post.fm.get_bool("draft"), Some(true));
        assert_eq!(post.fm.get_str("custom").as_deref(), Some("preserve"));
        assert!(post.fm.get_str("date").is_some());
        assert!(
            post.body.contains("Expanded spring trip body"),
            "{}",
            post.body
        );
        post.fm.set_str("slug", "مسیر").unwrap();
        post.save().unwrap();

        let file_bundle = project
            .create_entry(
                &fa.path,
                Path::new("posts"),
                "from-file.v2",
                NewEntryKind::Bundle,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            file_bundle.path,
            fa.path.join("posts/from-file.v2/index.md")
        );
        assert!(file_bundle.body.contains("Expanded"));
        assert_eq!(file_bundle.fm.get_bool("draft"), Some(true));

        let bundle = project
            .create_entry(
                &en.path,
                Path::new("guides"),
                "spring.v2",
                NewEntryKind::Bundle,
            )
            .unwrap()
            .unwrap();
        assert_eq!(bundle.path, en.path.join("guides/spring.v2/index.md"));
        assert_eq!(bundle.fm.get_bool("draft"), Some(true));
        assert_eq!(
            fs::read_to_string(en.path.join("guides/spring.v2/resource.txt")).unwrap(),
            "Bundle resource"
        );
        assert!(
            project
                .create_entry(
                    &en.path,
                    Path::new("guides"),
                    "spring.v2",
                    NewEntryKind::Bundle
                )
                .is_err()
        );
        let error = project
            .create_entry(
                &en.path,
                Path::new("broken"),
                "template",
                NewEntryKind::File,
            )
            .unwrap_err();
        assert!(error.contains("missingFunction"), "{error}");
        assert!(error.contains("template.md"), "{error}");
        let (files, _) = scan_content_root(fa);
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|file| file.draft));

        let _fallback = TcpListener::bind((LOOPBACK, FIRST_PORT)).ok();
        let cancelled = AtomicBool::new(false);
        let server = HugoServer::start(root, &cancelled).unwrap();
        assert!(!server.url.contains(&format!(":{FIRST_PORT}/")));
        let preview = server.page_preview();
        let first = preview.resolve_page(&post.path, None, &cancelled).unwrap();
        assert!(
            first.ends_with("/blog/fa/notes/%D9%85%D8%B3%DB%8C%D8%B1/"),
            "{first}"
        );
        assert!(rendered_page(&first).contains("Expanded spring trip body"));
        let bundle_url = preview
            .resolve_page(&bundle.path, None, &cancelled)
            .unwrap();
        assert!(rendered_page(&bundle_url).contains("Bundle body"));

        let checkpoint = preview.checkpoint();
        post.body = "Updated content at the existing permalink.\n".into();
        post.save().unwrap();
        let updated = preview
            .resolve_page(&post.path, Some(checkpoint), &cancelled)
            .unwrap();
        assert_eq!(updated, first);
        assert!(rendered_page(&updated).contains("Updated content at the existing permalink"));

        let checkpoint = preview.checkpoint();
        post.fm.set_str("slug", "the-new-slug").unwrap();
        post.save().unwrap();
        let moved = preview
            .resolve_page(&post.path, Some(checkpoint), &cancelled)
            .unwrap();
        assert!(moved.ends_with("/blog/fa/notes/the-new-slug/"), "{moved}");
        assert!(rendered_page(&moved).contains("Updated content at the existing permalink"));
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
            root: PathBuf::new(),
            output: Arc::default(),
            url: String::new(),
        };
        thread::scope(|scope| {
            scope.spawn(|| {
                while !finished.load(Ordering::Relaxed) {
                    if let Ok((mut stream, _)) = listener.accept() {
                        stream.set_nonblocking(false).unwrap();
                        let mut request = [0; 1024];
                        let _ = stream.read(&mut request);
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
