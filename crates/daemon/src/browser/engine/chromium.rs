//! A private pair of pipes to Chromium. A debugging port would let any program on the host inspect the page.

use lithium_protocol::{SendId, private_folder, program_in};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::pipe::{self, Receiver, Sender};
use tokio::sync::oneshot;
use tokio::time::timeout;

const CLOSED: &str = "Chromium closed. Reopen the browser to start a new session.";
const UNREADABLE: &str = "Chromium sent an unreadable reply.";
const MISSING: &str = "The thread's machine needs Chromium or Google Chrome installed to open a browser.";

pub(crate) struct Engine {
    requests: Sender,
    replies: BufReader<Receiver>,
    _close: oneshot::Sender<()>,
    next: u64,
    session: Option<String>,
    // A select! can stop part way through reading a frame or sending a command.
    outgoing: VecDeque<u8>,
    partial: Vec<u8>,
    events: VecDeque<Value>,
}

impl Engine {
    pub(crate) async fn start() -> Result<Self, String> {
        let program = browser().ok_or(MISSING)?;
        let (requests, replies, close) = launch(&program).map_err(|e| format!("Cannot start Chromium: {e}"))?;
        let mut engine = Self {
            requests,
            replies: BufReader::new(replies),
            _close: close,
            next: 0,
            session: None,
            outgoing: VecDeque::new(),
            partial: Vec::new(),
            events: VecDeque::new(),
        };
        // Only the off-the-record page has a route to the network. The browser's own services (component and
        // account checks in particular) still try to run with --disable-background-networking alone.
        let context = engine
            .call("Target.createBrowserContext", json!({"disposeOnDetach":true,"proxyServer":"direct://"}))
            .await?;
        let context = context["browserContextId"].as_str().ok_or(UNREADABLE)?;
        engine.call("Browser.setDownloadBehavior", json!({"behavior":"deny","browserContextId":context})).await?;
        let target =
            engine.call("Target.createTarget", json!({"url":"about:blank","browserContextId":context})).await?;
        let target = target["targetId"].as_str().ok_or(UNREADABLE)?;
        let attached = engine.call("Target.attachToTarget", json!({"targetId":target,"flatten":true})).await?;
        engine.session = Some(attached["sessionId"].as_str().ok_or(UNREADABLE)?.to_owned());
        Ok(engine)
    }

    pub(crate) async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        timeout(Duration::from_secs(10), self.exchange(method, params))
            .await
            .map_err(|_| format!("Chromium did not answer {method} in 10 seconds."))?
    }

    async fn exchange(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next += 1;
        let mut request = json!({"id":self.next, "method":method, "params":params});
        if let Some(session) = &self.session {
            request["sessionId"] = json!(session);
        }
        serde_json::to_writer(&mut self.outgoing, &request).map_err(|_| "Cannot encode the browser command.")?;
        self.outgoing.push_back(0);
        self.requests.write_all_buf(&mut self.outgoing).await.map_err(|_| CLOSED)?;
        loop {
            let mut message = self.read().await?;
            if message["id"] == self.next {
                // A browser error can quote the page or its address. Only name the operation here.
                return message.get_mut("result").map(Value::take).ok_or_else(|| format!("Chromium refused {method}."));
            }
            if message["method"].is_string() {
                self.events.push_back(message);
            }
        }
    }

    pub(crate) async fn event(&mut self) -> Result<Value, String> {
        if let Some(event) = self.events.pop_front() {
            return Ok(event);
        }
        loop {
            let message = self.read().await?;
            if message["method"].is_string() {
                return Ok(message);
            }
        }
    }

    async fn read(&mut self) -> Result<Value, String> {
        // CDP's pipe transport terminates each JSON object with a zero byte.
        const LIMIT: usize = 64 * 1024 * 1024;
        loop {
            let mut reader = (&mut self.replies).take((LIMIT - self.partial.len()) as u64);
            reader.read_until(0, &mut self.partial).await.map_err(|_| CLOSED)?;
            if self.partial.pop() != Some(0) {
                return Err(CLOSED.into());
            }
            let message: Value = serde_json::from_slice(&self.partial).map_err(|_| UNREADABLE)?;
            self.partial.clear();
            if message["method"] == "Target.detachedFromTarget" || message["method"] == "Inspector.targetCrashed" {
                return Err(CLOSED.into());
            }
            if message["id"].is_number()
                || self.session.is_some() && message["sessionId"].as_str() == self.session.as_deref()
            {
                return Ok(message);
            }
        }
    }
}

fn browser() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    for directory in
        [Some(PathBuf::from("/Applications")), lithium_protocol::home().map(|path| path.join("Applications"))]
            .into_iter()
            .flatten()
    {
        for name in ["Google Chrome", "Chromium"] {
            if let Some(path) = program_in(&directory, format!("{name}.app/Contents/MacOS/{name}")) {
                return Some(path);
            }
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).filter(|dir| dir.is_absolute()).find_map(|dir| {
        ["chromium", "chromium-browser", "google-chrome", "google-chrome-stable"]
            .into_iter()
            .find_map(|name| program_in(&dir, name))
    })
}

struct Browser {
    child: Option<Child>,
    home: PathBuf,
}

impl Drop for Browser {
    fn drop(&mut self) {
        // Chromium exits on pipe EOF. Wait for its final writes even if the daemon shuts down and cancels its tasks.
        if let Some(child) = &mut self.child {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while matches!(child.try_wait(), Ok(None)) {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn launch(program: &Path) -> io::Result<(Sender, Receiver, oneshot::Sender<()>)> {
    let home = std::path::absolute(std::env::temp_dir())?.join(format!("lithium-browser-{}", SendId::new()?));
    private_folder().create(&home)?;
    let mut browser = Browser { child: None, home };
    let mut profile = OsString::from("--user-data-dir=");
    profile.push(browser.home.join("profile"));
    let (requests, input) = pipe::pipe()?;
    let (output, replies) = pipe::pipe()?;
    let mut command = Command::new(program);
    command
        .current_dir(&browser.home)
        .env_clear()
        .env("HOME", &browser.home)
        .env("XDG_CONFIG_HOME", browser.home.join("config"))
        .env("XDG_CACHE_HOME", browser.home.join("cache"))
        .stdin(Stdio::from(input.into_blocking_fd()?))
        .stdout(Stdio::from(output.into_blocking_fd()?))
        .stderr(Stdio::null())
        .arg(profile)
        .args([
            "--headless",
            "--remote-debugging-pipe",
            "--no-startup-window",
            "--no-first-run",
            "--no-default-browser-check",
            "--proxy-server=http://idle.invalid",
            "--host-resolver-rules=MAP idle.invalid ~NOTFOUND",
            "--proxy-bypass-list=<-loopback>",
            "--disable-background-networking",
            "--disable-component-extensions-with-background-pages",
            "--disable-component-update",
            "--disable-domain-reliability",
            "--disable-client-side-phishing-detection",
            "--disable-default-apps",
            "--disable-sync",
            "--disable-extensions",
            "--disable-breakpad",
            "--disable-crash-reporter",
            "--no-pings",
            "--password-store=basic",
            "--use-mock-keychain",
            "--metrics-recording-only",
            "--mute-audio",
            "--disable-features=OptimizationHints,MediaRouter,AutofillServerCommunication,Translate,\
             InterestFeedContentSuggestions,AimEnabled,AimEligibilityComponentExtension,SearchEnginePreconnect2,\
             PreconnectToSearch,NetworkTimeServiceQuerying",
        ]);
    for name in ["PATH", "LANG", "LC_ALL"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    // SAFETY: dup2 is async-signal-safe. Only the forked child sees descriptors 3 and 4, which Chromium reserves for
    // its debugging pipes. Nothing written to ordinary stdout, even by a launcher script, can reach the protocol.
    unsafe {
        command.pre_exec(|| {
            for (from, to) in [(0, 3), (1, 4), (2, 0), (2, 1)] {
                if libc::dup2(from, to) == -1 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    browser.child = Some(command.spawn()?);
    let (close, closed) = oneshot::channel();
    tokio::spawn(async move {
        let _ = closed.await;
        tokio::task::spawn_blocking(move || drop(browser));
    });
    Ok((requests, replies, close))
}
