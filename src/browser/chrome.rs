//! The one headless Chrome a test binary shares.
//!
//! Each `#[laravel::test]` runs on a runtime of its own, which ends with the test. Chrome's event loop has to outlive
//! every test, so it runs on a thread of its own with its own runtime, started the first time a test opens a browser.
//! Tests talk to it through chromiumoxide's channels, which work from any runtime.

use std::path::PathBuf;
use std::sync::OnceLock;

use chromiumoxide::browser::{Browser as Chrome, BrowserConfig};
use futures::StreamExt;
use tokio::runtime::Handle;

use super::BrowserError;

/// The shared Chrome, and a handle to the runtime its event loop runs on (for cleanup from `Drop`).
pub(crate) struct Shared {
    pub chrome: Chrome,
    pub runtime: Handle,
}

/// Start Chrome on first use; later calls get the same one, or the same error.
pub(crate) fn shared() -> Result<&'static Shared, BrowserError> {
    static CHROME: OnceLock<Result<Shared, String>> = OnceLock::new();
    CHROME.get_or_init(launch).as_ref().map_err(|message| BrowserError(message.clone()))
}

fn launch() -> Result<Shared, String> {
    let executable = executable()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("snapshot-testing-chrome".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = sender.send(Err(format!("starting Chrome's runtime: {error}")));
                    return;
                }
            };
            runtime.block_on(async move {
                let config = BrowserConfig::builder()
                    .chrome_executable(&executable)
                    .no_sandbox()
                    .viewport(None)
                    // Draw the same pixels on every run and machine of a platform.
                    .args([
                        "--hide-scrollbars",
                        "--force-color-profile=srgb",
                        "--font-render-hinting=none",
                        "--disable-lcd-text",
                        "--disable-gpu",
                        "--mute-audio",
                        "--disable-extensions",
                        "--disable-background-timer-throttling",
                        "--disable-renderer-backgrounding",
                    ])
                    .build()
                    .map_err(|error| format!("configuring Chrome: {error}"));
                let launched = match config {
                    Ok(config) => Chrome::launch(config)
                        .await
                        .map_err(|error| format!("starting Chrome ({}): {error}", executable.display())),
                    Err(error) => Err(error),
                };
                match launched {
                    Ok((chrome, mut handler)) => {
                        let _ = sender.send(Ok(Shared { chrome, runtime: Handle::current() }));
                        while handler.next().await.is_some() {}
                    }
                    Err(error) => {
                        let _ = sender.send(Err(error));
                    }
                }
            });
        })
        .map_err(|error| format!("starting Chrome's thread: {error}"))?;
    receiver.recv().map_err(|_| "Chrome's thread stopped before Chrome started".to_owned())?
}

/// Chrome's executable: `CHROME_PATH` or `CHROME`, then the newest Chromium that Playwright installed (a pinned
/// version, so screenshots match from machine to machine), then Chrome or Chromium where chromiumoxide looks for them.
fn executable() -> Result<PathBuf, String> {
    for variable in ["CHROME_PATH", "CHROME"] {
        if let Some(path) = std::env::var_os(variable).filter(|p| !p.is_empty()) {
            return Ok(PathBuf::from(path));
        }
    }
    if let Some(path) = playwright_chromium() {
        return Ok(path);
    }
    chromiumoxide::detection::default_executable(chromiumoxide::detection::DetectionOptions::default()).map_err(|_| {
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
                "chromium" => &[
                    "chrome-linux/chrome",
                    "chrome-linux64/chrome",
                    "chrome-mac/Chromium.app/Contents/MacOS/Chromium",
                ],
                _ => return None,
            };
            candidates.iter().map(|c| entry.path().join(c)).find(|p| p.is_file()).map(|p| (version, p))
        })
        .collect();
    builds.sort();
    builds.pop().map(|(_, path)| path)
}
