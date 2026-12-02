//! Browser tests: headless Chrome against the test's own application, with screenshot assertions.

mod chrome;

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chromiumoxide::Page;
use chromiumoxide::cdp::browser_protocol::browser::BrowserContextId;
use chromiumoxide::cdp::browser_protocol::emulation::{
    MediaFeature, SetDeviceMetricsOverrideParams, SetLocaleOverrideParams, SetTimezoneOverrideParams,
};
use chromiumoxide::cdp::browser_protocol::page::CaptureScreenshotFormat;
use chromiumoxide::cdp::browser_protocol::target::{CreateBrowserContextParams, CreateTargetParams};
use chromiumoxide::cdp::js_protocol::runtime::EvaluateParams;
use chromiumoxide::page::ScreenshotParams;
use laravel::Application;

use crate::settings::Settings;
use crate::visualci::{self, Entry, VisualCi};

/// How long the `wait_for` methods wait.
const WAIT: Duration = Duration::from_secs(5);

/// A browser failure: Chrome couldn't start, an element wasn't found, an assertion failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserError(pub(crate) String);

impl std::fmt::Display for BrowserError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BrowserError {}

impl From<chromiumoxide::error::CdpError> for BrowserError {
    fn from(error: chromiumoxide::error::CdpError) -> Self {
        Self(format!("Chrome: {error}"))
    }
}

/// The result of a browser step.
pub type BrowserResult<T> = Result<T, BrowserError>;

/// How a browser opens: its viewport, colour scheme, time zone and screenshot platform.
#[derive(Clone, Debug)]
#[must_use]
pub struct BrowserOptions {
    width: u32,
    height: u32,
    dark: bool,
    timezone: String,
    locale: String,
    platform: Option<String>,
    threshold: f64,
}

impl Default for BrowserOptions {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 800,
            dark: false,
            timezone: "UTC".into(),
            locale: "en-US".into(),
            platform: None,
            threshold: 0.0,
        }
    }
}

impl BrowserOptions {
    /// The defaults: a 1280×800 viewport, light colour scheme, UTC and `en-US`, exact screenshot comparison.
    pub fn new() -> Self {
        Self::default()
    }

    /// The viewport's size in CSS pixels. Full-page screenshots are as tall as the page.
    pub fn viewport(mut self, width: u32, height: u32) -> Self {
        self.width = width;
        self.height = height;
        self
    }

    /// Ask for the dark colour scheme (`prefers-color-scheme: dark`).
    pub fn dark_mode(mut self) -> Self {
        self.dark = true;
        self
    }

    /// The time zone pages see, such as `Pacific/Auckland`. Defaults to `UTC`.
    pub fn timezone(mut self, timezone: impl Into<String>) -> Self {
        self.timezone = timezone.into();
        self
    }

    /// The locale pages see, such as `fr-FR`. Defaults to `en-US`.
    pub fn locale(mut self, locale: impl Into<String>) -> Self {
        self.locale = locale.into();
        self
    }

    /// The screenshot platform: baselines are kept per platform. Defaults to `SNAPSHOT_PLATFORM`, else
    /// `chromium-<os>` (`chromium-linux`, `chromium-mac`, `chromium-windows`).
    pub fn platform(mut self, platform: impl Into<String>) -> Self {
        self.platform = Some(platform.into());
        self
    }

    /// Pixelmatch's colour threshold (0..1) for this browser's screenshots, which also leaves anti-aliased pixels
    /// out. Defaults to 0: an exact match. Prefer making the page deterministic over raising this.
    pub fn threshold(mut self, threshold: f64) -> Self {
        self.threshold = threshold.clamp(0.0, 1.0);
        self
    }

    fn resolved_platform(&self) -> String {
        self.platform.clone().or_else(|| std::env::var("SNAPSHOT_PLATFORM").ok().filter(|p| !p.is_empty())).unwrap_or_else(
            || {
                let os = match std::env::consts::OS {
                    "macos" => "mac",
                    other => other,
                };
                format!("chromium-{os}")
            },
        )
    }
}

/// Open a browser on a test's application.
pub trait BrowseApplication {
    /// Serve this application on a free local port and open a browser on it with the default
    /// [`BrowserOptions`]. The browser sees the test's own state: its database transaction, fakes and clock.
    fn browse(&self) -> impl Future<Output = BrowserResult<Browser>>;

    /// [`browse`](Self::browse) with options.
    fn browse_with(&self, options: BrowserOptions) -> impl Future<Output = BrowserResult<Browser>>;
}

impl BrowseApplication for Application {
    async fn browse(&self) -> BrowserResult<Browser> {
        self.browse_with(BrowserOptions::default()).await
    }

    async fn browse_with(&self, options: BrowserOptions) -> BrowserResult<Browser> {
        Browser::open(self, options).await
    }
}

/// A browser on the test's application: its own cookies and storage, so tests run in parallel.
///
/// Steps return a `Result`, so a test that returns `laravel::Result<()>` can use `?`. A step fails with a
/// [`BrowserError`] when Chrome reports an error, an element isn't found, a wait times out, or an assertion fails. Screenshot changes are
/// collected, and the test fails once when the browser is dropped, listing every change, so one run shows them all
/// (`SNAPSHOT_FAIL_FAST=1` fails at the first instead).
pub struct Browser {
    page: Page,
    context: BrowserContextId,
    base_url: String,
    options: BrowserOptions,
    platform: String,
    server: tokio::task::JoinHandle<()>,
    failures: Mutex<Vec<String>>,
    queued: Mutex<Vec<Entry>>,
}

impl std::fmt::Debug for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Browser").field("base_url", &self.base_url).field("platform", &self.platform).finish_non_exhaustive()
    }
}

// Every step fails the same ways, described once on `Browser`.
#[allow(clippy::missing_errors_doc)]
impl Browser {
    async fn open(app: &Application, options: BrowserOptions) -> BrowserResult<Self> {
        app.boot().await.map_err(|error| BrowserError(format!("the application failed to boot: {error}")))?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|error| BrowserError(format!("binding a local port: {error}")))?;
        let address = listener.local_addr().map_err(|error| BrowserError(error.to_string()))?;
        let router = app.clone().into_router();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>()).await;
        });

        let shared = chrome::shared()?;
        let context = shared.chrome.create_browser_context(CreateBrowserContextParams::default()).await?;
        let page = shared
            .chrome
            .new_page(CreateTargetParams::builder().url("about:blank").browser_context_id(context.clone()).build().map_err(BrowserError)?)
            .await?;

        let browser = Self {
            page,
            context,
            base_url: format!("http://{address}"),
            platform: options.resolved_platform(),
            options,
            server,
            failures: Mutex::new(Vec::new()),
            queued: Mutex::new(Vec::new()),
        };
        browser.emulate().await?;
        Ok(browser)
    }

    async fn emulate(&self) -> BrowserResult<()> {
        let o = &self.options;
        self.page
            .execute(SetDeviceMetricsOverrideParams::new(i64::from(o.width), i64::from(o.height), 1.0, false))
            .await?;
        self.page
            .emulate_media_features(vec![
                MediaFeature::new("prefers-color-scheme", if o.dark { "dark" } else { "light" }),
                MediaFeature::new("prefers-reduced-motion", "reduce"),
            ])
            .await?;
        self.page.execute(SetTimezoneOverrideParams::new(o.timezone.clone())).await?;
        self.page.execute(SetLocaleOverrideParams::builder().locale(o.locale.clone()).build()).await?;
        Ok(())
    }

    /// The application's address, such as `http://127.0.0.1:49152`.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// The page's path and query, such as `/posts?page=2`.
    pub async fn path(&self) -> BrowserResult<String> {
        self.script_string("location.pathname + location.search").await
    }

    /// Go to a path of the application (`/pricing`) or a full URL, and wait for the page to load.
    pub async fn visit(&self, path: &str) -> BrowserResult<&Self> {
        let url = if path.starts_with("http://") || path.starts_with("https://") {
            path.to_owned()
        } else {
            format!("{}/{}", self.base_url, path.trim_start_matches('/'))
        };
        self.page.goto(url).await?;
        self.settle().await?;
        Ok(self)
    }

    /// Change the viewport's size.
    pub async fn resize(&self, width: u32, height: u32) -> BrowserResult<&Self> {
        self.page
            .execute(SetDeviceMetricsOverrideParams::new(i64::from(width), i64::from(height), 1.0, false))
            .await?;
        self.settle().await?;
        Ok(self)
    }

    /// Click the first element matching a CSS selector.
    pub async fn click(&self, selector: &str) -> BrowserResult<&Self> {
        self.page.find_element(selector).await.map_err(|_| not_found(selector))?.click().await?;
        self.settle().await?;
        Ok(self)
    }

    /// Click the link whose text is `text`.
    pub async fn click_link(&self, text: &str) -> BrowserResult<&Self> {
        self.click_by_text("a", text).await
    }

    /// Press the button whose text (or `value`, for an `<input type="submit">`) is `text`.
    pub async fn press(&self, text: &str) -> BrowserResult<&Self> {
        self.click_by_text("button, input[type=submit], input[type=button], [role=button]", text).await
    }

    async fn click_by_text(&self, selector: &str, text: &str) -> BrowserResult<&Self> {
        let script = format!(
            "(() => {{ const want = {text}; const el = [...document.querySelectorAll({selector})].find(e => \
             (e.innerText || e.value || '').trim() === want); if (!el) return false; el.click(); return true; }})()",
            text = json(text),
            selector = json(selector),
        );
        if !self.script_bool(&script).await? {
            return Err(BrowserError(format!("no `{selector}` element with the text `{text}` on {}", self.path().await?)));
        }
        self.settle().await?;
        Ok(self)
    }

    /// Type into a field, found by its `name` or by a CSS selector, replacing what's there.
    pub async fn type_into(&self, field: &str, text: &str) -> BrowserResult<&Self> {
        let selector = self.field_selector(field).await?;
        let element = self.page.find_element(&selector).await.map_err(|_| not_found(field))?;
        element.call_js_fn("function() { this.focus(); this.value = ''; }", false).await?;
        element.type_str(text).await?;
        Ok(self)
    }

    /// Choose an option of a `<select>`, found by its `name` or a CSS selector, by the option's value.
    pub async fn select(&self, field: &str, value: &str) -> BrowserResult<&Self> {
        let selector = self.field_selector(field).await?;
        let script = format!(
            "(() => {{ const el = document.querySelector({selector}); if (!el) return false; el.value = {value}; \
             el.dispatchEvent(new Event('input', {{bubbles: true}})); el.dispatchEvent(new Event('change', \
             {{bubbles: true}})); return true; }})()",
            selector = json(&selector),
            value = json(value),
        );
        if !self.script_bool(&script).await? {
            return Err(not_found(field));
        }
        Ok(self)
    }

    async fn field_selector(&self, field: &str) -> BrowserResult<String> {
        let by_name = format!("[name={}]", json(field));
        let found = self
            .script_bool(&format!("document.querySelector({}) !== null", json(&by_name)))
            .await
            .unwrap_or(false);
        Ok(if found { by_name } else { field.to_owned() })
    }

    /// The visible text of the first element matching a CSS selector.
    pub async fn text(&self, selector: &str) -> BrowserResult<String> {
        let script = format!("(() => {{ const el = document.querySelector({}); return el ? el.innerText : null; }})()", json(selector));
        let value = self.script(&script).await?;
        value.as_str().map(str::to_owned).ok_or_else(|| not_found(selector))
    }

    /// Run JavaScript in the page and return its result as JSON. Promises are awaited.
    pub async fn script(&self, expression: &str) -> BrowserResult<serde_json::Value> {
        let params = EvaluateParams::builder()
            .expression(expression)
            .await_promise(true)
            .return_by_value(true)
            .build()
            .map_err(BrowserError)?;
        let result = self.page.evaluate(params).await?;
        Ok(result.value().cloned().unwrap_or(serde_json::Value::Null))
    }

    async fn script_bool(&self, expression: &str) -> BrowserResult<bool> {
        Ok(self.script(expression).await?.as_bool().unwrap_or(false))
    }

    async fn script_string(&self, expression: &str) -> BrowserResult<String> {
        Ok(self.script(expression).await?.as_str().unwrap_or_default().to_owned())
    }

    /// Assert that the page shows the text.
    pub async fn assert_see(&self, text: &str) -> BrowserResult<&Self> {
        if !self.sees(text).await? {
            return Err(BrowserError(format!("expected {} to show `{text}`", self.path().await?)));
        }
        Ok(self)
    }

    /// Assert that the page doesn't show the text.
    pub async fn assert_dont_see(&self, text: &str) -> BrowserResult<&Self> {
        if self.sees(text).await? {
            return Err(BrowserError(format!("expected {} not to show `{text}`", self.path().await?)));
        }
        Ok(self)
    }

    /// Assert that the page's path (and query) is `path`.
    pub async fn assert_path_is(&self, path: &str) -> BrowserResult<&Self> {
        let actual = self.path().await?;
        if actual != path {
            return Err(BrowserError(format!("expected the path to be `{path}`, but it's `{actual}`")));
        }
        Ok(self)
    }

    async fn sees(&self, text: &str) -> BrowserResult<bool> {
        self.script_bool(&format!("(document.body ? document.body.innerText : '').includes({})", json(text))).await
    }

    /// Wait up to five seconds for the page to show the text.
    pub async fn wait_for_text(&self, text: &str) -> BrowserResult<&Self> {
        let started = Instant::now();
        while !self.sees(text).await? {
            if started.elapsed() > WAIT {
                return Err(BrowserError(format!("waited {WAIT:?} for {} to show `{text}`", self.path().await?)));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(self)
    }

    /// Wait up to five seconds for an element matching a CSS selector.
    pub async fn wait_for(&self, selector: &str) -> BrowserResult<&Self> {
        let started = Instant::now();
        let script = format!("document.querySelector({}) !== null", json(selector));
        while !self.script_bool(&script).await? {
            if started.elapsed() > WAIT {
                return Err(BrowserError(format!("waited {WAIT:?} for `{selector}` on {}", self.path().await?)));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(self)
    }

    /// Wait for the page to finish loading and painting after a step: the document loaded, web fonts ready, no
    /// animations running, and two frames drawn.
    async fn settle(&self) -> BrowserResult<()> {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let started = Instant::now();
        while self.script_string("document.readyState").await.unwrap_or_default() != "complete" {
            if started.elapsed() > WAIT {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        self.script(SETTLE_SCRIPT).await?;
        Ok(())
    }

    /// Take a full-page screenshot and save it under `target/snapshot-testing/screenshots/<name>.png`, for looking
    /// at while writing a test. It isn't compared with anything: see [`assert_screenshot`](Self::assert_screenshot).
    pub async fn screenshot(&self, name: &str) -> BrowserResult<PathBuf> {
        crate::name::validate(name).map_err(BrowserError)?;
        let png = self.capture().await?;
        let path = Settings::get().artifacts.join("screenshots").join(format!("{name}.png"));
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| BrowserError(e.to_string()))?;
        }
        std::fs::write(&path, png).map_err(|e| BrowserError(e.to_string()))?;
        Ok(path)
    }

    /// Compare a full-page screenshot with its baseline, `tests/__screenshots__/<name>.<platform>.png`.
    ///
    /// A change doesn't stop the test: it's reported, with every other change, when the browser is dropped.
    pub async fn assert_screenshot(&self, name: &str) -> BrowserResult<&Self> {
        let png = self.capture().await?;
        self.check_screenshot(name, &png)?;
        Ok(self)
    }

    async fn capture(&self) -> BrowserResult<Vec<u8>> {
        self.settle().await?;
        Ok(self
            .page
            .screenshot(ScreenshotParams::builder().format(CaptureScreenshotFormat::Png).full_page(true).build())
            .await?)
    }

    /// The first element matching a CSS selector, for a screenshot of just that element.
    pub async fn element(&self, selector: &str) -> BrowserResult<Element<'_>> {
        self.page.find_element(selector).await.map_err(|_| not_found(selector))?;
        Ok(Element { browser: self, selector: selector.to_owned() })
    }

    fn check_screenshot(&self, name: &str, png: &[u8]) -> BrowserResult<()> {
        crate::name::validate(name).map_err(BrowserError)?;
        let settings = Settings::get();
        let threshold = self.options.threshold;
        if settings.visualci {
            let client = VisualCi::get(&settings.artifacts);
            let path = client.stage("screenshot.png", png).map_err(BrowserError)?;
            let entry = Entry {
                name: name.to_owned(),
                path,
                platform: self.platform.clone(),
                threshold: (threshold > 0.0).then_some(threshold),
                format: None,
                ignore: None,
            };
            if settings.fail_fast {
                let changed = client.send(&self.platform, &[entry]).map_err(BrowserError)?;
                if !changed.is_empty() {
                    return Err(BrowserError(visualci::changed_message(&changed)));
                }
            } else {
                lock(&self.queued).push(entry);
            }
            return Ok(());
        }
        if let Err(message) = crate::screenshot::compare_with_baseline(settings, name, &self.platform, png, threshold) {
            if settings.fail_fast {
                return Err(BrowserError(message));
            }
            lock(&self.failures).push(message);
        }
        Ok(())
    }

    /// Send queued VisualCI snapshots and return every failure so far, emptying both lists.
    fn take_failures(&self) -> Vec<String> {
        let mut failures = std::mem::take(&mut *lock(&self.failures));
        let queued = std::mem::take(&mut *lock(&self.queued));
        if !queued.is_empty() {
            let client = VisualCi::get(&Settings::get().artifacts);
            match client.send(&self.platform, &queued) {
                Ok(changed) if !changed.is_empty() => failures.push(visualci::changed_message(&changed)),
                Ok(_) => {}
                Err(error) => failures.push(error),
            }
        }
        failures
    }

    /// Check the screenshots now instead of when the browser is dropped, returning every change as one error.
    ///
    /// # Errors
    ///
    /// When any screenshot changed.
    pub fn finish(&self) -> BrowserResult<()> {
        let failures = self.take_failures();
        if failures.is_empty() { Ok(()) } else { Err(BrowserError(failures.join("\n\n"))) }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.server.abort();
        if let Ok(shared) = chrome::shared() {
            let context = self.context.clone();
            shared.runtime.spawn(async move {
                let _ = shared.chrome.dispose_browser_context(context).await;
            });
        }
        if std::thread::panicking() {
            return;
        }
        let failures = self.take_failures();
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    }
}

/// One element of the page.
#[derive(Debug)]
pub struct Element<'a> {
    browser: &'a Browser,
    selector: String,
}

#[allow(clippy::missing_errors_doc)]
impl Element<'_> {
    /// Compare a screenshot of just this element with its baseline. See [`Browser::assert_screenshot`].
    pub async fn assert_screenshot(&self, name: &str) -> BrowserResult<&Self> {
        self.browser.settle().await?;
        let element = self.browser.page.find_element(&self.selector).await.map_err(|_| not_found(&self.selector))?;
        let png = element.screenshot(CaptureScreenshotFormat::Png).await?;
        self.browser.check_screenshot(name, &png)?;
        Ok(self)
    }

    /// The element's visible text.
    pub async fn text(&self) -> BrowserResult<String> {
        self.browser.text(&self.selector).await
    }
}

/// Freeze what moves, hide the caret, and wait for fonts and two frames.
const SETTLE_SCRIPT: &str = r"(async () => {
  if (!document.getElementById('__snapshot_testing')) {
    const style = document.createElement('style');
    style.id = '__snapshot_testing';
    style.textContent = '*, *::before, *::after { animation-duration: 0s !important; animation-delay: 0s !important; \
transition: none !important; caret-color: transparent !important; scroll-behavior: auto !important; }';
    (document.head || document.documentElement).appendChild(style);
  }
  for (const animation of document.getAnimations ? document.getAnimations() : []) {
    try { animation.finish(); } catch (_) { animation.cancel(); }
  }
  if (document.fonts) await document.fonts.ready;
  await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  return true;
})()";

fn not_found(what: &str) -> BrowserError {
    BrowserError(format!("no element matches `{what}`"))
}

/// A string as a JavaScript literal.
fn json(value: &str) -> String {
    serde_json::Value::String(value.to_owned()).to_string()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
