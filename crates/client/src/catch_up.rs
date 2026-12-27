//! A thread number names a thread only within one daemon's state: a daemon that comes back on the same socket with
//! other state numbers its threads from the same start. So a thread is the one held only if it carries the same random
//! start identifier. One kept before starts were named carries none, and is taken as the one held.

use lithium_protocol::Thread;

pub fn same(held: &Thread, sent: &Thread) -> bool {
    match (held.started_by, sent.started_by) {
        (Some(held_by), Some(sent_by)) => held_by == sent_by,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_protocol::{ItemId, SendId, ThreadEvent, ThreadId};

    #[test]
    fn a_thread_named_by_its_start_is_the_one_held_by_that_name_alone() {
        let empty = Thread { started_by: Some(SendId::new().unwrap()), ..Thread::new(ThreadId(1), "test", "/srv/p") };
        let elsewhere = Thread { started_by: Some(SendId::new().unwrap()), ..empty.clone() };
        let mut sent_meanwhile = empty.clone();
        sent_meanwhile.apply(&ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(0),
            text: "From elsewhere".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        });

        assert!(same(&empty, &sent_meanwhile), "the thread held, sent its first message meanwhile");
        assert!(same(&sent_meanwhile, &empty), "the thread held, as it came back after losing what it held");
        assert!(!same(&empty, &elsewhere), "another state's thread of the same number, as empty");
    }
}
