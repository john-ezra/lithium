//! A single Chromium page. All coordinates, including those an agent sees, are viewport CSS pixels.

use super::AgentAction;
use super::engine::Engine;
use lithium_protocol::{BrowserAction, BrowserEvent, BrowserPointer, BrowserSize, Bytes};
use serde_json::{Value, json};

pub(super) struct Page {
    pub(super) engine: Engine,
    session: u64,
    size: BrowserSize,
    pub(super) requested: BrowserSize,
    target: String,
    main_frame: String,
    url: String,
    title: String,
    pub(super) agent_allowed: bool,
}

impl Page {
    pub(super) async fn start(session: u64, size: BrowserSize) -> Result<Self, String> {
        let mut engine = Engine::start().await?;
        engine.call("Page.enable", json!({})).await?;
        let info = engine.call("Target.getTargetInfo", json!({})).await?;
        let target = info["targetInfo"]["targetId"].as_str().ok_or("No browser tab.")?.to_owned();
        engine.call("Target.setDiscoverTargets", json!({"discover":true, "filter":[{"type":"page"}]})).await?;
        let mut page = Self {
            engine,
            session,
            target,
            requested: size,
            size: BrowserSize { width: 0, height: 0, scale_percent: 0 },
            main_frame: String::new(),
            url: String::new(),
            title: String::new(),
            agent_allowed: false,
        };
        page.resize(size).await?;
        page.stream(true).await?;
        Ok(page)
    }

    pub(super) fn state(&self) -> BrowserEvent {
        BrowserEvent::State {
            session: self.session,
            url: self.url.clone(),
            title: self.title.clone(),
            size: self.size,
            agent_allowed: self.agent_allowed,
        }
    }

    pub(super) async fn resize(&mut self, size: BrowserSize) -> Result<bool, String> {
        // The agent may be about to click a coordinate from its last inspection.
        self.requested = size;
        if self.agent_allowed {
            return Ok(false);
        }
        let size = BrowserSize {
            width: size.width.clamp(1, 4096),
            height: size.height.clamp(1, 4096),
            scale_percent: size.scale_percent.clamp(100, 200),
        };
        if size == self.size {
            return Ok(false);
        }
        self.engine
            .call(
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width":size.width, "height":size.height, "mobile":false,
                    "deviceScaleFactor":f64::from(size.scale_percent)/100.0,
                }),
            )
            .await?;
        self.size = size;
        Ok(true)
    }

    pub(super) async fn stream(&mut self, visible: bool) -> Result<(), String> {
        if visible {
            self.engine
                .call(
                    "Page.startScreencast",
                    json!({
                        "format":"jpeg", "quality":92, "maxWidth":4096, "maxHeight":4096,
                    }),
                )
                .await?;
        } else {
            self.engine.call("Page.stopScreencast", json!({})).await?;
        }
        Ok(())
    }

    // Read the complete event before dispatching. Only the read can be interrupted by a client command.
    pub(super) async fn event(&mut self, event: Value) -> Result<Option<BrowserEvent>, String> {
        let params = &event["params"];
        match event["method"].as_str().unwrap_or_default() {
            "Page.screencastFrame" => {
                self.engine.call("Page.screencastFrameAck", json!({"sessionId":params["sessionId"]})).await?;
                let jpeg = picture(params)?;
                Ok(Some(BrowserEvent::Frame { jpeg }))
            }
            "Page.frameNavigated" if params["frame"]["parentId"].is_null() => {
                let frame = &params["frame"];
                self.main_frame = frame["id"].as_str().unwrap_or_default().to_owned();
                // Chromium commits its own error document when a dev server isn't listening yet.
                self.url = match frame["unreachableUrl"].as_str() {
                    Some(address) => address.to_owned(),
                    None => {
                        let url = frame["url"].as_str().unwrap_or_default();
                        let fragment = frame["urlFragment"].as_str().unwrap_or_default();
                        if url == "about:blank" { String::new() } else { format!("{url}{fragment}") }
                    }
                };
                self.title.clear();
                Ok(Some(self.state()))
            }
            "Page.navigatedWithinDocument" if params["frameId"] == self.main_frame => {
                self.url = params["url"].as_str().unwrap_or_default().to_owned();
                Ok(Some(self.state()))
            }
            "Target.targetCreated" => {
                let info = &params["targetInfo"];
                if info["type"] == "page" && info["targetId"] != self.target {
                    // A popup must not keep running unseen with the tab's sign-ins.
                    let _ = self.engine.call("Target.closeTarget", json!({"targetId":info["targetId"]})).await;
                    return Ok(Some(BrowserEvent::Problem("This browser has one tab. A popup was closed.".into())));
                }
                Ok(None)
            }
            "Page.frameStoppedLoading" if params["frameId"] == self.main_frame => {
                // The target may already be changing again. Its title is optional.
                let Ok(info) = self.engine.call("Target.getTargetInfo", json!({})).await else {
                    return Ok(None);
                };
                let current = &info["targetInfo"];
                if current["url"] != self.url {
                    return Ok(None);
                }
                self.title = current["title"].as_str().unwrap_or_default().to_owned();
                Ok(Some(self.state()))
            }
            "Page.javascriptDialogOpening" => {
                // A modal dialog would block every subsequent command, including taking back control.
                let _ = self.engine.call("Page.handleJavaScriptDialog", json!({"accept":false})).await;
                Ok(Some(BrowserEvent::Problem("A page dialog was dismissed.".into())))
            }
            _ => Ok(None),
        }
    }

    pub(super) async fn input(&mut self, action: BrowserAction) -> Result<(), String> {
        use BrowserAction::*;
        let (method, params) = match action {
            Navigate(address) => ("Page.navigate", json!({"url": web_url(&address)?})),
            Back | Forward => {
                let history = self.engine.call("Page.getNavigationHistory", json!({})).await?;
                let step = if action == Back { -1 } else { 1 };
                let index = history["currentIndex"].as_i64().unwrap_or(0) + step;
                let Some(id) = history["entries"][index as usize]["id"].as_i64() else { return Ok(()) };
                ("Page.navigateToHistoryEntry", json!({"entryId":id}))
            }
            Reload => ("Page.reload", json!({})),
            Pointer { kind, x, y, buttons, modifiers, clicks } => {
                let (event, button) = match kind {
                    BrowserPointer::Down => ("mousePressed", "left"),
                    BrowserPointer::Up => ("mouseReleased", "left"),
                    BrowserPointer::Move => ("mouseMoved", "none"),
                };
                (
                    "Input.dispatchMouseEvent",
                    json!({
                        "type":event,"x":x,"y":y,"button":button,"buttons":buttons,
                        "modifiers":modifiers,"clickCount":clicks,
                    }),
                )
            }
            Wheel { x, y, dx, dy, modifiers } => (
                "Input.dispatchMouseEvent",
                json!({
                    "type":"mouseWheel","x":x,"y":y,"deltaX":dx,"deltaY":dy,"modifiers":modifiers,
                }),
            ),
            Key { key, code, text, modifiers } => {
                let mut data = json!({
                    "type": if text.is_empty() { "rawKeyDown" } else { "keyDown" },
                    "text":text, "key":key, "code":code, "windowsVirtualKeyCode":key_number(&key), "modifiers":modifiers,
                });
                self.engine.call("Input.dispatchKeyEvent", data.clone()).await?;
                data["type"] = json!("keyUp");
                data["text"] = json!("");
                ("Input.dispatchKeyEvent", data)
            }
            Insert(text) => ("Input.insertText", json!({"text":text})),
            _ => return Err("This action is not a page input.".into()),
        };
        let result = self.engine.call(method, params).await?;
        if let Some(error) = result["errorText"].as_str() {
            return Err(format!("Could not open page ({error})."));
        }
        Ok(())
    }

    pub(super) async fn act(&mut self, action: AgentAction) -> Result<Value, String> {
        match action {
            AgentAction::Inspect => return self.evaluate(include_str!("inspect.js")).await,
            AgentAction::Click { x, y } => {
                for (kind, buttons) in [(BrowserPointer::Down, 1), (BrowserPointer::Up, 0)] {
                    self.input(BrowserAction::Pointer { kind, x, y, buttons, modifiers: 0, clicks: 1 }).await?;
                }
            }
            AgentAction::Input(action) => self.input(action).await?,
            AgentAction::Release => unreachable!(),
        }
        Ok(json!({"performed":true}))
    }

    async fn evaluate(&mut self, expression: &str) -> Result<Value, String> {
        // Run only Lithium's fixed inspections, with clean DOM prototypes even when the app overrides them.
        let frames = self.engine.call("Page.getFrameTree", json!({})).await?;
        let world = self
            .engine
            .call(
                "Page.createIsolatedWorld",
                json!({
                    "frameId":frames["frameTree"]["frame"]["id"], "worldName":"Lithium",
                }),
            )
            .await?;
        let mut reply = self
            .engine
            .call(
                "Runtime.evaluate",
                json!({
                    "expression":expression,"contextId":world["executionContextId"],"returnByValue":true,
                }),
            )
            .await?;
        let value = reply["result"]["value"].take();
        if value.is_null() { Err("Could not inspect the page. Try again after it loads.".into()) } else { Ok(value) }
    }

    pub(super) async fn pick(&mut self, point: Option<(i32, i32)>) -> Result<BrowserEvent, String> {
        let args = point.map(|(x, y)| format!("{x},{y}")).unwrap_or_default();
        let script = format!("({})({args})", include_str!("pick.js"));
        let picked = self.evaluate(&script).await?;
        let description = picked["description"].as_str().ok_or("No element here.")?.to_owned();
        let capture = self
            .engine
            .call(
                "Page.captureScreenshot",
                json!({
                    "format":"png","clip":picked["clip"], "captureBeyondViewport":false,
                }),
            )
            .await?;
        Ok(BrowserEvent::Picked { description, png: picture(&capture)? })
    }
}

fn picture(params: &Value) -> Result<Bytes, String> {
    params["data"].as_str().and_then(Bytes::from_base64).ok_or_else(|| "Chromium returned an invalid picture.".into())
}

fn web_url(address: &str) -> Result<String, String> {
    let address = address.trim();
    let invalid = "Enter an HTTP or HTTPS address.";
    let (scheme, rest) = if let Some((scheme, rest)) = address.split_once("://") {
        match scheme.to_ascii_lowercase().as_str() {
            "http" => ("http", rest),
            "https" => ("https", rest),
            _ => return Err(invalid.into()),
        }
    } else {
        let host = address.split([':', '/', '?', '#']).next().unwrap_or_default();
        let local = host.eq_ignore_ascii_case("localhost") || host.starts_with("127.") || address.starts_with("[::1]");
        (if local { "http" } else { "https" }, address)
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains(['@', '\\']) || authority.contains(char::is_whitespace) {
        return Err(invalid.into());
    }
    Ok(format!("{scheme}://{rest}"))
}

fn key_number(key: &str) -> u8 {
    match key {
        "Backspace" => 8,
        "Tab" => 9,
        "Enter" => 13,
        "Escape" => 27,
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Delete" => 46,
        _ if key.len() == 1 => key.as_bytes()[0].to_ascii_uppercase(),
        _ => 0,
    }
}
