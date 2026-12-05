//! What the client library's links hear wakes the screen as the app's own message, which then takes what waits from
//! the library on the app's thread.

use lithium_client::inbox::Waker;
use opentui::app::AppProxy;

pub struct Wake;

pub struct AppWaker(pub AppProxy);

impl Waker for AppWaker {
    fn wake(&self) -> bool {
        self.0.send(Wake).is_ok()
    }
}
