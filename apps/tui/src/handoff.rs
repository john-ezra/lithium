//! The handoff's rules are the client library's, in [`lithium_client::handoff`].

pub use lithium_client::handoff::{Briefing, REQUEST, briefing, draft};

#[cfg(test)]
mod tests {
    use crate::testing::*;
    use lithium_protocol::{ClientMessage, ItemId, ItemKind, Thread, ThreadEvent, ThreadId, request};
    use opentui::testing::TestApp;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn handoff_draft() -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = listing(80, 30, vec![earlier().summary()]);
        app.type_text("/handoff");
        app.press("enter");
        let request = sent
            .borrow()
            .iter()
            .find_map(|message| match message {
                ClientMessage::Send(asked) => Some(asked.clone()),
                _ => None,
            })
            .unwrap();
        for message in [
            event(ThreadEvent::MessageWaiting {
                agent: None,
                item: ItemId(2),
                text: request.text,
                send_id: Some(request.send_id),
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
                scheduled_task: None,
            }),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::AssistantText, "Continue here"),
            event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
            event(ThreadEvent::TurnCompleted { at: None }),
        ] {
            app.proxy().send(message).unwrap();
        }
        settled(&app);
        (app, sent)
    }

    #[test]
    fn a_new_thread_after_clearing_a_briefing_starts_in_the_project() {
        let (app, sent) = handoff_draft();
        app.press("ctrl+u");
        crate::testing::shortcut(&app, "v l");
        crate::testing::shortcut(&app, "t n");
        app.type_text("Unrelated task");
        app.press("enter");
        assert!(
            sent.borrow()
                .iter()
                .any(|message| matches!(message, ClientMessage::Start(start) if start.folder == PROJECT))
        );
    }

    #[test]
    fn the_handoff_waits_for_the_user_to_edit_and_send_the_briefing() {
        let (app, sent) = handoff_draft();
        let frame = settled(&app);
        assert!(frame.contains("Continue here"), "{frame}");
        assert!(!sent.borrow().iter().any(|message| matches!(message, ClientMessage::Handoff(_))));
        app.type_text(" after review");
        app.press("enter");
        assert!(
            sent.borrow()
                .iter()
                .any(|message| matches!(message, ClientMessage::Handoff(request::Handoff { thread: THREAD, .. }))),
            "{frame}"
        );
        app.proxy()
            .send(thread_given(Thread { id: ThreadId(2), items: Vec::new(), turns: Vec::new(), ..earlier() }))
            .unwrap();
        settled(&app);
        let messages: Vec<_> = sent
            .borrow()
            .iter()
            .filter_map(|message| match message {
                ClientMessage::Send(asked) if asked.thread == ThreadId(2) => Some(asked.text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(messages, ["Continue here after review"]);
    }
}
