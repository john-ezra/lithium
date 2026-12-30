//! Each thread reports its own work. A thread listing can cover several machines, or say
//! "working" for a pull request waiting on a reviewer.

use tokio::sync::watch;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform;

pub(crate) struct Work {
    count: watch::Sender<usize>,
    active: bool,
}

impl Work {
    pub(crate) fn new(count: watch::Sender<usize>) -> Self {
        Self { count, active: false }
    }

    pub(crate) fn active(&self) -> bool {
        self.active
    }

    pub(crate) fn set(&mut self, active: bool) {
        if self.active != active {
            self.active = active;
            self.count.send_modify(|count| {
                if active {
                    *count += 1;
                } else {
                    *count -= 1;
                }
            });
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        self.set(false);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) async fn run(daemon: std::sync::Arc<crate::daemon::Daemon>) {
    use std::time::Duration;
    use tokio::time::{sleep, timeout};

    async fn request(count: watch::Receiver<usize>) {
        let mut retry = Duration::from_secs(5);
        while let Err(error) = platform::hold().await {
            if retry == Duration::from_secs(5) {
                eprintln!("lithiumd: could not keep the machine awake: {error}");
            }
            sleep(retry).await;
            // Only extend a request across a gap if the system actually granted it.
            if *count.borrow() == 0 {
                return;
            }
            retry = (2 * retry).min(Duration::from_secs(300));
        }
    }

    // Keep the same request across handoffs, even if the system's idle timeout has already elapsed.
    async fn finished(count: &mut watch::Receiver<usize>) {
        while count.wait_for(|n| *n == 0).await.is_ok() {
            if timeout(Duration::from_secs(60), count.changed()).await.is_err() {
                return;
            }
        }
    }

    let mut settings = daemon.remembered().follow_defaults();
    let mut count = daemon.follow_work();
    loop {
        if *count.borrow_and_update() == 0 || !settings.borrow_and_update().keep_awake {
            tokio::select! {
                _ = count.changed() => (),
                _ = settings.changed() => (),
            }
            continue;
        }
        let activity = count.clone();
        tokio::select! {
            _ = settings.wait_for(|s| !s.keep_awake) => (),
            () = finished(&mut count) => (),
            () = request(activity) => (),
        }
    }
}
