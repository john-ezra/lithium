//! Whether a thread the daemon sends is the one the interface holds a copy of, under the same number.
//!
//! A thread number names a thread only within one daemon's state: a daemon that comes back on the same socket with
//! other state numbers its own threads from the same start. A thread carries the identifier of the start that made
//! it, which is random, so it is the thread held if, and only if, it carries the one the copy carries, whatever either
//! holds. A thread kept before starts were named carries none, and is taken as the one held.

use nullcode_protocol::Thread;

/// Whether `sent`, the daemon's thread as a new connection opens it, is the thread `held` is the interface's copy of:
/// by the identifier of the start that made it, where both carry one.
pub fn same(held: &Thread, sent: &Thread) -> bool {
    match (held.started_by, sent.started_by) {
        (Some(held_by), Some(sent_by)) => held_by == sent_by,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nullcode_protocol::{ItemId, SendId, ThreadEvent, ThreadId};

    /// A thread named by its start is the thread held if, and only if, it carries the identifier the copy carries,
    /// whatever either holds: one of another state, of the same number, agent, and folder, and empty as the copy is,
    /// is another; the thread held, to which another client sent its first message while the link was down, is the
    /// one held.
    #[test]
    fn a_thread_named_by_its_start_is_the_one_held_by_that_name_alone() {
        let empty = Thread { started_by: Some(SendId::new().unwrap()), ..Thread::new(ThreadId(1), "test", "/srv/p") };
        let elsewhere = Thread { started_by: Some(SendId::new().unwrap()), ..empty.clone() };
        let mut sent_meanwhile = empty.clone();
        sent_meanwhile.apply(&ThreadEvent::MessageWaiting {
            item: ItemId(0),
            text: "From elsewhere".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        });

        assert!(same(&empty, &sent_meanwhile), "the thread held, sent its first message meanwhile");
        assert!(same(&sent_meanwhile, &empty), "the thread held, as it came back after losing what it held");
        assert!(!same(&empty, &elsewhere), "another state's thread of the same number, as empty");
    }
}
