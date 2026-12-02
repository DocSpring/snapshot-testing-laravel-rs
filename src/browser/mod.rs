//! Browser tests: headless Chrome against the test's own application, with screenshot assertions.

mod chrome;

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine as _;
use laravel::Application;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use self::chrome::Chrome;

use crate::settings::Settings;
use crate::visualci::{self, Entry, VisualCi};

/// How long the `wait_for` methods wait.
const WAIT: Duration = Duration::from_secs(5);

/// How long one call to Chrome may take before the step fails, so a stuck browser fails the test instead of hanging
/// it.
const STEP: Duration = Duration::from_secs(30);

/// How long after a click a new document must start loading for the click to count as opening a page.
const NAVIGATION_START: Duration = Duration::from_millis(100);

/// A browser failure: Chrome couldn't start, an element wasn't found, an assertion failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserError(pub(crate) String);

impl std::fmt::Display for BrowserError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BrowserError {}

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
        self.platform
            .clone()
            .or_else(|| std::env::var("SNAPSHOT_PLATFORM").ok().filter(|p| !p.is_empty()))
            .unwrap_or_else(|| {
                let os = match std::env::consts::OS {
                    "macos" => "mac",
                    other => other,
                };
                format!("chromium-{os}")
            })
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
    chrome: &'static Chrome,
    /// The page's protocol session.
    session: String,
    /// The page's target id, which is also its main frame's id.
    target: String,
    context: String,
    base_url: String,
    options: BrowserOptions,
    platform: String,
    server: tokio::task::JoinHandle<()>,
    failures: Mutex<Vec<String>>,
    queued: Mutex<Vec<Entry>>,
}

impl std::fmt::Debug for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Browser")
            .field("base_url", &self.base_url)
            .field("platform", &self.platform)
            .finish_non_exhaustive()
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

        let chrome = Chrome::get()?;
        let created = step(
            "create a browser context",
            chrome.call(None, "Target.createBrowserContext", json!({ "disposeOnDetach": true })),
        )
        .await?;
        let context = field(&created, "browserContextId")?;
        let page = async {
            let created = step(
                "open a page",
                chrome.call(None, "Target.createTarget", json!({ "url": "about:blank", "browserContextId": context })),
            )
            .await?;
            let target = field(&created, "targetId")?;
            let attached = step(
                "attach to the page",
                chrome.call(None, "Target.attachToTarget", json!({ "targetId": target, "flatten": true })),
            )
            .await?;
            Ok::<_, BrowserError>((target, field(&attached, "sessionId")?))
        };
        let (target, session) = match page.await {
            Ok(page) => page,
            Err(error) => {
                chrome.send(None, "Target.disposeBrowserContext", &json!({ "browserContextId": context }));
                return Err(error);
            }
        };

        let browser = Self {
            chrome,
            session,
            target,
            context,
            base_url: format!("http://{address}"),
            platform: options.resolved_platform(),
            options,
            server,
            failures: Mutex::new(Vec::new()),
            queued: Mutex::new(Vec::new()),
        };
        browser.cdp("enable page events", "Page.enable", json!({})).await?;
        browser.emulate().await?;
        Ok(browser)
    }

    /// Send a command to the page and wait for its result, failing after [`STEP`].
    async fn cdp(&self, what: &str, method: &str, params: Value) -> BrowserResult<Value> {
        step(what, self.chrome.call(Some(&self.session), method, params)).await
    }

    async fn emulate(&self) -> BrowserResult<()> {
        let o = &self.options;
        self.set_viewport(o.width, o.height).await?;
        let scheme = if o.dark { "dark" } else { "light" };
        let features = json!({ "features": [
            { "name": "prefers-color-scheme", "value": scheme },
            { "name": "prefers-reduced-motion", "value": "reduce" },
        ] });
        self.cdp("set the media features", "Emulation.setEmulatedMedia", features).await?;
        self.cdp("set the time zone", "Emulation.setTimezoneOverride", json!({ "timezoneId": o.timezone })).await?;
        self.cdp("set the locale", "Emulation.setLocaleOverride", json!({ "locale": o.locale })).await?;
        Ok(())
    }

    async fn set_viewport(&self, width: u32, height: u32) -> BrowserResult<()> {
        let metrics = json!({ "width": width, "height": height, "deviceScaleFactor": 1, "mobile": false });
        self.cdp("set the viewport", "Emulation.setDeviceMetricsOverride", metrics).await?;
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
        let loaded = self.chrome.event(&self.session, "Page.loadEventFired", None);
        let result = self.cdp("load the page", "Page.navigate", json!({ "url": url })).await?;
        if let Some(error) = result.get("errorText").and_then(Value::as_str) {
            return Err(BrowserError(format!("couldn't load {url}: {error}")));
        }
        // A new document has a loader; a jump to an anchor of this one doesn't, and fires no load event.
        if result.get("loaderId").is_some() {
            step("load the page", async { loaded.await.map_err(|_| "Chrome closed the page".to_owned()) }).await?;
        }
        self.settle().await?;
        Ok(self)
    }

    /// Change the viewport's size.
    pub async fn resize(&self, width: u32, height: u32) -> BrowserResult<&Self> {
        self.set_viewport(width, height).await?;
        self.settle().await?;
        Ok(self)
    }

    /// Click the first element matching a CSS selector.
    pub async fn click(&self, selector: &str) -> BrowserResult<&Self> {
        let found = format!("document.querySelector({})", json(selector));
        self.click_element(&found, &format!("`{selector}`")).await
    }

    /// Click the element `expression` finds with the mouse, like a person: scroll it into view, check nothing covers
    /// it, press and release at its centre, then wait for any page it opens to load.
    async fn click_element(&self, expression: &str, description: &str) -> BrowserResult<&Self> {
        let script = format!(
            "(() => {{ const el = {expression}; if (!el) return null; el.scrollIntoView({{block: 'center', inline: \
             'center'}}); const r = el.getBoundingClientRect(); if (r.width === 0 || r.height === 0) return \
             {{hidden: true}}; const x = r.left + r.width / 2, y = r.top + r.height / 2; const hit = \
             document.elementFromPoint(x, y); if (hit && hit !== el && !el.contains(hit)) return {{covered: \
             hit.outerHTML.slice(0, 120)}}; return {{x, y}}; }})()"
        );
        let point = self.script(&script).await?;
        if point.is_null() {
            return Err(BrowserError(format!("no element matches {description} on {}", self.path().await?)));
        }
        if point.get("hidden").is_some() {
            return Err(BrowserError(format!("{description} isn't visible, so it can't be clicked")));
        }
        if let Some(cover) = point.get("covered").and_then(Value::as_str) {
            return Err(BrowserError(format!("{description} is covered by `{cover}`, so it can't be clicked")));
        }
        let (x, y) = (number(&point, "x"), number(&point, "y"));
        let navigation = self.expect_navigation();
        for (kind, button) in [("mouseMoved", "none"), ("mousePressed", "left"), ("mouseReleased", "left")] {
            let event = json!({ "type": kind, "x": x, "y": y, "button": button, "clickCount": 1 });
            self.cdp("click", "Input.dispatchMouseEvent", event).await?;
        }
        self.after_input(navigation).await?;
        Ok(self)
    }

    /// Listen for the page starting to load a new document, before a step that might.
    fn expect_navigation(&self) -> (oneshot::Receiver<Value>, oneshot::Receiver<Value>) {
        let started = self.chrome.event(&self.session, "Page.frameStartedLoading", Some(&self.target));
        let loaded = self.chrome.event(&self.session, "Page.loadEventFired", None);
        (started, loaded)
    }

    /// After a click or key press: if a new document started loading soon after it, wait for it to load. Then let
    /// the page settle.
    async fn after_input(
        &self,
        (started, loaded): (oneshot::Receiver<Value>, oneshot::Receiver<Value>),
    ) -> BrowserResult<()> {
        if matches!(tokio::time::timeout(NAVIGATION_START, started).await, Ok(Ok(_))) {
            step("load the next page", async { loaded.await.map_err(|_| "Chrome closed the page".to_owned()) }).await?;
        }
        self.settle().await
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
        let found = format!(
            "[...document.querySelectorAll({selector})].find(e => (e.innerText || e.value || '').trim() === {text})",
            text = json(text),
            selector = json(selector),
        );
        self.click_element(&found, &format!("a `{selector}` element with the text `{text}`")).await
    }

    /// Type into a field, found by its `name` or by a CSS selector, replacing what's there.
    pub async fn type_into(&self, field: &str, text: &str) -> BrowserResult<&Self> {
        let selector = self.field_selector(field).await?;
        let script = format!(
            "(() => {{ const el = document.querySelector({}); if (!el) return false; el.focus(); el.value = ''; \
             el.dispatchEvent(new Event('input', {{bubbles: true}})); return true; }})()",
            json(&selector)
        );
        if !self.script_bool(&script).await? {
            return Err(not_found(field));
        }
        self.cdp("type", "Input.insertText", json!({ "text": text })).await?;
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
        let found =
            self.script_bool(&format!("document.querySelector({}) !== null", json(&by_name))).await.unwrap_or(false);
        Ok(if found { by_name } else { field.to_owned() })
    }

    /// The visible text of the first element matching a CSS selector.
    pub async fn text(&self, selector: &str) -> BrowserResult<String> {
        let script = format!(
            "(() => {{ const el = document.querySelector({}); return el ? el.innerText : null; }})()",
            json(selector)
        );
        let value = self.script(&script).await?;
        value.as_str().map(str::to_owned).ok_or_else(|| not_found(selector))
    }

    /// Run JavaScript in the page and return its result as JSON. Promises are awaited.
    pub async fn script(&self, expression: &str) -> BrowserResult<serde_json::Value> {
        let params = json!({ "expression": expression, "awaitPromise": true, "returnByValue": true });
        let result = self.cdp("run a script", "Runtime.evaluate", params).await?;
        if let Some(exception) = result.get("exceptionDetails") {
            let message = exception
                .pointer("/exception/description")
                .or_else(|| exception.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("an exception");
            return Err(BrowserError(format!("the script threw {message}")));
        }
        Ok(result.pointer("/result/value").cloned().unwrap_or(Value::Null))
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
        // A script that starts as a new document replaces this one fails ("Execution context was destroyed"): try
        // again on the new one.
        loop {
            match self.script(SETTLE_SCRIPT).await {
                Ok(_) => return Ok(()),
                Err(error) if started.elapsed() > WAIT => return Err(error),
                Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
            }
        }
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
        let metrics = self.cdp("measure the page", "Page.getLayoutMetrics", json!({})).await?;
        let size = metrics.get("cssContentSize").cloned().unwrap_or(Value::Null);
        let clip =
            json!({ "x": 0, "y": 0, "width": number(&size, "width"), "height": number(&size, "height"), "scale": 1 });
        self.png(clip).await
    }

    /// A PNG of part of the page, in CSS pixels from the top left of the document.
    async fn png(&self, clip: Value) -> BrowserResult<Vec<u8>> {
        let params = json!({ "format": "png", "captureBeyondViewport": true, "clip": clip });
        let shot = self.cdp("take a screenshot", "Page.captureScreenshot", params).await?;
        let data = field(&shot, "data")?;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|error| BrowserError(format!("Chrome sent a screenshot that isn't base64: {error}")))
    }

    /// The first element matching a CSS selector, for a screenshot of just that element.
    pub async fn element(&self, selector: &str) -> BrowserResult<Element<'_>> {
        if !self.script_bool(&format!("document.querySelector({}) !== null", json(selector))).await? {
            return Err(not_found(selector));
        }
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
        self.chrome.send(None, "Target.disposeBrowserContext", &json!({ "browserContextId": self.context }));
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
        let script = format!(
            "(() => {{ const el = document.querySelector({}); if (!el) return null; el.scrollIntoView({{block: \
             'nearest', inline: 'nearest'}}); const r = el.getBoundingClientRect(); return {{x: r.left + \
             window.scrollX, y: r.top + window.scrollY, width: r.width, height: r.height}}; }})()",
            json(&self.selector)
        );
        let rect = self.browser.script(&script).await?;
        if rect.is_null() {
            return Err(not_found(&self.selector));
        }
        if number(&rect, "width") == 0.0 || number(&rect, "height") == 0.0 {
            return Err(BrowserError(format!("`{}` isn't visible, so it has no screenshot", self.selector)));
        }
        let clip = json!({
            "x": number(&rect, "x"), "y": number(&rect, "y"),
            "width": number(&rect, "width"), "height": number(&rect, "height"), "scale": 1,
        });
        let png = self.browser.png(clip).await?;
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

/// Await one call to Chrome, failing after [`STEP`].
async fn step<T>(what: &str, call: impl Future<Output = Result<T, String>>) -> BrowserResult<T> {
    match tokio::time::timeout(STEP, call).await {
        Ok(result) => result.map_err(|error| BrowserError(format!("Chrome couldn't {what}: {error}"))),
        Err(_) => Err(BrowserError(format!("Chrome didn't {what} within {STEP:?}"))),
    }
}

/// A string field of a protocol result.
fn field(result: &Value, name: &str) -> BrowserResult<String> {
    result
        .get(name)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| BrowserError(format!("Chrome's reply has no `{name}`: {result}")))
}

/// A number field of a script or protocol result, 0 if it's missing.
fn number(value: &Value, name: &str) -> f64 {
    value.get(name).and_then(Value::as_f64).unwrap_or(0.0)
}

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
