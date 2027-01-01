#[cfg(unix)]
mod chromium;

#[cfg(unix)]
pub(super) use chromium::Engine;

#[cfg(windows)]
pub(super) struct Engine;

#[cfg(windows)]
impl Engine {
    pub(super) async fn start() -> Result<Self, String> {
        Err("Run the thread on Linux or macOS to use its browser.".into())
    }

    pub(super) async fn call(&mut self, _: &str, _: serde_json::Value) -> Result<serde_json::Value, String> {
        unreachable!()
    }

    pub(super) async fn event(&mut self) -> Result<serde_json::Value, String> {
        unreachable!()
    }
}
