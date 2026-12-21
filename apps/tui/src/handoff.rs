//! Only the reply to the requested turn can become a draft. Other turns may finish before the next frame.

use lithium_client::data::{ItemKind, ItemState, SendId, Thread};
use lithium_client::new_thread::{Handoff, NewThread};
use lithium_client::unsent::Draft;

pub const REQUEST: &str = "Write a concise briefing for a fresh agent continuing this work in the same folder. \
Return only the editable first message for that agent. Do not use tools, change files or continue the work. \
Include the goal, relevant issue, pull request and spec or intent locations, decisions and constraints, \
what is done and verified, what failed or was ruled out, what remains, pitfalls and the next concrete step. \
Flag anything the next agent must verify. Omit secrets and personal data.";

pub enum Briefing {
    Waiting,
    Failed,
    Ready(String),
}

pub fn briefing(thread: &Thread, request: SendId) -> Briefing {
    let Some(start) = thread.items.iter().rposition(|item| item.send_id == Some(request)) else {
        return Briefing::Failed;
    };
    let turn = thread.items[start].id;
    if thread.running_turn == Some(turn) {
        return Briefing::Waiting;
    }
    let Some(index) = thread.turns.iter().rposition(|id| *id == turn) else {
        return Briefing::Failed;
    };
    let next = thread.turns.get(index + 1);
    let mut reply = None;
    for item in thread.items[start + 1..].iter().take_while(|item| Some(&item.id) != next) {
        match item.kind {
            ItemKind::UserMessage | ItemKind::Failure | ItemKind::Interruption => return Briefing::Failed,
            ItemKind::AssistantText if item.state == ItemState::Complete && !item.text.trim().is_empty() => {
                reply = Some(&item.text);
            }
            _ => {}
        }
    }
    reply.map_or(Briefing::Failed, |text| Briefing::Ready(text.clone()))
}

pub fn draft(thread: &Thread, project: String, text: String) -> (NewThread, Draft) {
    let mut new = NewThread::named(Some(thread.agent.clone()), project);
    new.handoff = Some(Handoff { source: thread.id, folder: thread.folder.clone() });
    if let Some(choice) = &thread.selection {
        new.choice = Some(choice.clone());
        new.mode = Some(choice.mode);
        new.plan = Some(choice.plan);
    }
    (new, Draft { text, ..Draft::default() })
}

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
        app.press("alt+l");
        app.press("n");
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
