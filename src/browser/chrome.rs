//! The one headless Chrome a test binary shares, driven through the Chrome DevTools Protocol.
//!
//! Chrome runs with `--remote-debugging-pipe`, the transport Playwright and Puppeteer use: it reads commands from file
//! descriptor 3 and writes replies and events to 4, each message JSON ending in a NUL byte. When the test binary exits
//! the pipe closes and Chrome exits with it, so no browser is left running after a test run.
//!
//! Messages are read as [`serde_json::Value`] and nothing more. A typed client such as chromiumoxide connects only over
//! a WebSocket, so it would still need this launcher to stop Chrome with the test binary, and it measured heavier and
//! slower: a clean build of this crate 80% longer, 23 more crates, an 85 MB larger test binary and browser tests about
//! 13% slower.
//!
//! Each `#[laravel::test]` runs on a runtime of its own, which ends with the test, so nothing here belongs to a
//! runtime: a thread reads Chrome's output and answers callers through `oneshot` channels, which work from any
//! runtime, and commands are written straight to the pipe.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{BrowserError, lock};
use crate::settings::Settings;

/// Flags for a quiet, deterministic browser: the same pixels on every run and machine of a platform.
const ARGS: &[&str] = &[
    "--remote-debugging-pipe",
    "--headless",
    "--no-sandbox",
    "--no-first-run",
    "--no-default-browser-check",
    "--hide-scrollbars",
    "--force-color-profile=srgb",
    "--font-render-hinting=none",
    "--disable-lcd-text",
    "--disable-gpu",
    "--mute-audio",
    "--disable-extensions",
    "--disable-sync",
    "--disable-component-update",
    "--disable-background-networking",
    "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
    "--disable-dev-shm-usage",
    "--metrics-recording-only",
    "--password-store=basic",
    "--use-mock-keychain",
    "about:blank",
];

/// The shared Chrome.
pub(crate) struct Chrome {
    inner: Arc<Inner>,
}

struct Inner {
    input: Mutex<ChildStdin>,
    state: Mutex<State>,
    next_id: AtomicU64,
    log: PathBuf,
}

#[derive(Default)]
struct State {
    /// Callers waiting for the reply to a command, by the command's id.
    pending: HashMap<u64, oneshot::Sender<Result<Value, String>>>,
    /// Callers waiting for an event.
    waiters: Vec<Waiter>,
    /// Why Chrome stopped, once it has.
    closed: Option<String>,
}

struct Waiter {
    session: String,
    method: &'static str,
    frame: Option<String>,
    sender: oneshot::Sender<Value>,
}

impl Chrome {
    /// Start Chrome on first use; later calls get the same one, or the same error.
    pub(crate) fn get() -> Result<&'static Self, BrowserError> {
        static CHROME: OnceLock<Result<Chrome, String>> = OnceLock::new();
        CHROME.get_or_init(launch).as_ref().map_err(|message| BrowserError(message.clone()))
    }

    /// Send a command (to a page's session, or to the browser with `None`) and wait for its result.
    pub(crate) async fn call(&self, session: Option<&str>, method: &str, params: Value) -> Result<Value, String> {
        let (sender, receiver) = oneshot::channel();
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut state = lock(&self.inner.state);
            if let Some(reason) = &state.closed {
                return Err(reason.clone());
            }
            state.pending.insert(id, sender);
        }
        self.inner.write(id, session, method, &params);
        receiver.await.unwrap_or_else(|_| Err(self.inner.exited()))
    }

    /// Send a command without waiting for its result, from code that can't wait (`Drop`).
    pub(crate) fn send(&self, session: Option<&str>, method: &str, params: &Value) {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        self.inner.write(id, session, method, params);
    }

    /// Be told the next time a page's session sends an event, optionally only for one frame (by `frameId`). Ask
    /// before the step that causes it, so it can't be missed.
    pub(crate) fn event(&self, session: &str, method: &'static str, frame: Option<&str>) -> oneshot::Receiver<Value> {
        let (sender, receiver) = oneshot::channel();
        let mut state = lock(&self.inner.state);
        if state.closed.is_none() {
            state.waiters.push(Waiter { session: session.to_owned(), method, frame: frame.map(str::to_owned), sender });
        }
        receiver
    }
}

impl Inner {
    fn write(&self, id: u64, session: Option<&str>, method: &str, params: &Value) {
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session {
            message["sessionId"] = Value::String(session.to_owned());
        }
        let mut bytes = message.to_string().into_bytes();
        bytes.push(0);
        let mut input = lock(&self.input);
        if input.write_all(&bytes).and_then(|()| input.flush()).is_err() {
            drop(input);
            self.close();
        }
    }

    /// Read Chrome's messages until the pipe closes.
    fn read(&self, output: ChildStdout) {
        let mut reader = BufReader::new(output);
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            match reader.read_until(0, &mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if buffer.last() == Some(&0) {
                buffer.pop();
            }
            if let Ok(message) = serde_json::from_slice::<Value>(&buffer) {
                self.dispatch(&message);
            }
        }
        self.close();
    }

    fn dispatch(&self, message: &Value) {
        if let Some(id) = message.get("id").and_then(Value::as_u64) {
            let Some(sender) = lock(&self.state).pending.remove(&id) else { return };
            let reply = match message.get("error") {
                Some(error) => Err(describe(error)),
                None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = sender.send(reply);
            return;
        }
        let Some(method) = message.get("method").and_then(Value::as_str) else { return };
        let session = message.get("sessionId").and_then(Value::as_str).unwrap_or_default();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        if method == "Page.javascriptDialogOpening" {
            // An `alert()` or `confirm()` would block the page until a person answers it: accept it.
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            self.write(id, Some(session), "Page.handleJavaScriptDialog", &json!({ "accept": true }));
        }
        let frame = params.get("frameId").and_then(Value::as_str);
        let mut state = lock(&self.state);
        state.waiters.retain(|waiter| !waiter.sender.is_closed());
        let matched: Vec<Waiter> = state
            .waiters
            .extract_if(.., |waiter| {
                waiter.session == session
                    && waiter.method == method
                    && waiter.frame.as_deref().is_none_or(|f| Some(f) == frame)
            })
            .collect();
        drop(state);
        for waiter in matched {
            let _ = waiter.sender.send(params.clone());
        }
    }

    /// Chrome has gone: fail everything waiting on it, and everything after.
    fn close(&self) {
        let reason = self.exited();
        let mut state = lock(&self.state);
        if state.closed.is_some() {
            return;
        }
        state.closed = Some(reason.clone());
        for (_, sender) in state.pending.drain() {
            let _ = sender.send(Err(reason.clone()));
        }
        state.waiters.clear();
    }

    /// Why Chrome stopped, with the end of its log.
    fn exited(&self) -> String {
        let log = std::fs::read_to_string(&self.log).unwrap_or_default();
        let lines: Vec<&str> = log.lines().filter(|line| !line.trim().is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(10)..].join("\n  ");
        if tail.is_empty() {
            format!("Chrome exited (its log is {})", self.log.display())
        } else {
            format!("Chrome exited. The end of its log ({}):\n  {tail}", self.log.display())
        }
    }
}

/// A protocol error as one line: `"No node with given id found (-32000)"`.
fn describe(error: &Value) -> String {
    let message = error.get("message").and_then(Value::as_str).unwrap_or("unknown error");
    let data = error.get("data").and_then(Value::as_str).map(|d| format!(": {d}")).unwrap_or_default();
    match error.get("code").and_then(Value::as_i64) {
        Some(code) => format!("{message}{data} ({code})"),
        None => format!("{message}{data}"),
    }
}

fn launch() -> Result<Chrome, String> {
    if !cfg!(unix) {
        return Err("browser tests run on Linux and macOS for now".to_owned());
    }
    let executable = executable()?;
    let log = Settings::get().artifacts.join("chrome.log");
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir).map_err(|error| format!("creating {}: {error}", dir.display()))?;
    }
    let log_file = std::fs::File::create(&log).map_err(|error| format!("creating {}: {error}", log.display()))?;
    // The shell gives Chrome our pipes as the descriptors it expects (3 for commands, 4 for replies) and then becomes
    // Chrome, so no process sits in between.
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(r#"exec "$0" "$@" 3<&0 4>&1 0</dev/null 1>/dev/null"#)
        .arg(&executable)
        .args(ARGS)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log_file)
        .spawn()
        .map_err(|error| format!("starting Chrome ({}): {error}", executable.display()))?;
    let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
        return Err("starting Chrome: its pipes weren't opened".to_owned());
    };
    let inner = Arc::new(Inner { input: Mutex::new(input), state: Mutex::default(), next_id: AtomicU64::new(1), log });
    let reader = Arc::clone(&inner);
    std::thread::Builder::new()
        .name("snapshot-testing-chrome".into())
        .spawn(move || reader.read(output))
        .map_err(|error| format!("starting Chrome's reader thread: {error}"))?;
    Ok(Chrome { inner })
}

/// Chrome's executable: `CHROME_PATH` or `CHROME`, then the newest Chromium that Playwright installed (a pinned
/// version, so screenshots match from machine to machine), then an installed Chrome or Chromium.
fn executable() -> Result<PathBuf, String> {
    for variable in ["CHROME_PATH", "CHROME"] {
        if let Some(path) = std::env::var_os(variable).filter(|p| !p.is_empty()) {
            return Ok(PathBuf::from(path));
        }
    }
    playwright_chromium().or_else(installed_chrome).ok_or_else(|| {
        "no Chrome or Chromium was found. Install a pinned one with `npx playwright@1.65.2 install \
         chromium-headless-shell` (screenshots change between Chrome versions), or set CHROME to a browser's path"
            .to_owned()
    })
}

/// The newest Chromium in Playwright's cache (`~/.cache/ms-playwright`, or `PLAYWRIGHT_BROWSERS_PATH`).
fn playwright_chromium() -> Option<PathBuf> {
    let cache = std::env::var_os("PLAYWRIGHT_BROWSERS_PATH").map(PathBuf::from).or_else(|| {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        Some(if cfg!(target_os = "macos") {
            home.join("Library/Caches/ms-playwright")
        } else {
            home.join(".cache/ms-playwright")
        })
    })?;
    let mut builds: Vec<(u32, PathBuf)> = std::fs::read_dir(&cache)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let (kind, version) = name.rsplit_once('-')?;
            let version = version.parse().ok()?;
            let candidates: &[&str] = match kind {
                "chromium_headless_shell" => &[
                    "chrome-linux/headless_shell",
                    "chrome-headless-shell-linux64/chrome-headless-shell",
                    "chrome-mac/headless_shell",
                    "chrome-headless-shell-mac-arm64/chrome-headless-shell",
                    "chrome-headless-shell-mac-x64/chrome-headless-shell",
                ],
                "chromium" => {
                    &["chrome-linux/chrome", "chrome-linux64/chrome", "chrome-mac/Chromium.app/Contents/MacOS/Chromium"]
                }
                _ => return None,
            };
            candidates.iter().map(|c| entry.path().join(c)).find(|p| p.is_file()).map(|p| (version, p))
        })
        .collect();
    builds.sort();
    builds.pop().map(|(_, path)| path)
}

/// Chrome or Chromium installed on the machine.
fn installed_chrome() -> Option<PathBuf> {
    let apps = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ];
    if let Some(app) = apps.iter().map(Path::new).find(|p| p.is_file()) {
        return Some(app.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    ["google-chrome-stable", "google-chrome", "chromium", "chromium-browser", "chrome"]
        .iter()
        .flat_map(|name| std::env::split_paths(&path).map(move |dir| dir.join(name)))
        .find(|candidate| candidate.is_file())
}
