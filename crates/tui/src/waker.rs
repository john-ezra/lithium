//! What the client library's links hear wakes the screen as the app's own message, which then takes everything that
//! waits from the library on the app's thread.

use lithium_client::inbox::Waker;
use opentui::app::AppProxy;

pub struct Wake;

pub struct AppWaker(pub AppProxy);

impl Waker for AppWaker {
    /// A full queue refusing this wake misses nothing while it holds another, as in use it always does, since nothing
    /// else fills it; a closed queue is an app that has ended.
    fn wake(&self) {
        let _ = self.0.send(Wake);
    }
}
