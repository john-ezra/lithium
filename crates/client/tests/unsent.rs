//! What the user typed and no daemon has taken, held by the library with no app around it: a stand-in link records what
//! is sent, and what the daemon says is heard as the links would hear it.

mod mock;

use lithium_client::comments::{Comment, MessageContext, QuotedLine, Rows, Sign};
use lithium_client::drafts::Drafts;
use lithium_client::link::{Disconnected, Heard, Opened};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::new_thread::NewThread;
use lithium_client::unsent::DraftOf;
use lithium_protocol::request;
use lithium_protocol::{ClientMessage, RequestId, SendId, Thread, ThreadId, ThreadUpdate};
use lithium_testing::TestFolder;
use mock::Client;

const PROJECT: &str = "/work/project";

#[test]
fn a_thread_starting_as_the_link_drops_is_started_by_the_same_start_asked_again_once_the_link_is_back() {
    let mut client = Client::new(Drafts::none());
    client.daemons.open_new_thread(NewThread::named(Some("test".to_owned()), PROJECT.to_owned()));
    client.daemons.type_into(DraftOf::New, "Hello".to_owned());
    client.daemons.start(Machine::HERE, false).unwrap();
    client.hear(Heard::Dropped(Disconnected {
        reason: "the daemon closed the connection".to_owned(),
        retrying: true,
        untried: false,
    }));
    client.hear(Heard::Reconnected);
    let asked = client.last_id();
    client.hear_line(lithium_testing::reply(asked, Ok(())));
    let thread = Box::new(Thread::new(ThreadId(7), "test", PROJECT));
    client.hear_line(lithium_testing::whole(asked, 1, &ThreadUpdate::Snapshot { thread }));

    let sent = client.messages();
    // Each connection follows the workspace and the group first.
    let [
        ClientMessage::Workspace(_),
        ClientMessage::Group(_),
        start,
        ClientMessage::Workspace(_),
        ClientMessage::Group(_),
        again,
        ClientMessage::Send(request::Send { thread: ThreadId(7), text, .. }),
    ] = &sent[..]
    else {
        panic!("{sent:?}");
    };
    assert!(matches!(start, ClientMessage::Start(request::Start { .. })), "{start:?}");
    assert_eq!(start, again, "the start was sent again by another name");
    assert_eq!(text, "Hello");
    assert!(client.daemons.unsent().draft(DraftOf::New).is_empty(), "the first message is back in the box");
}

/// A comment's words, file, and lines are what the agent is told the code is, and they are the user's own work.
#[test]
fn a_threads_draft_and_its_comments_outlast_the_app_until_sent() {
    let folder = TestFolder::new("lithium-unsent", 0);
    let id = ThreadAt::new(Machine::HERE, ThreadId(3));
    let thread = Thread { started_by: Some(SendId::new().unwrap()), ..Thread::new(id.id, "test", PROJECT) };
    let line = QuotedLine { sign: Sign::Added, old: None, new: Some(2), text: "    run();".to_owned() };
    let comment = Comment::new("src/lib.rs", "Changes", Rows { first: 1, last: 1 }, &[line], "Call it once").unwrap();
    let opened = || {
        let mut client = Client::new(Drafts::in_state(folder.path()));
        client.daemons.follow(id, Opened { thread: thread.clone(), stream: RequestId(1), number: 1 });
        client
    };

    let mut first = opened();
    first.daemons.type_into(DraftOf::Thread(id), "Half a thought".to_owned());
    first.daemons.add_comment(DraftOf::Thread(id), comment.clone());
    drop(first);
    let mut again = opened();
    let kept = again.daemons.unsent().draft(DraftOf::Thread(id)).clone();
    again.daemons.send_draft(id, None).unwrap();
    let sent = again.messages();
    drop(again.daemons);
    let reopened = opened().daemons.unsent().draft(DraftOf::Thread(id)).clone();

    assert_eq!((kept.text.as_str(), &kept.contexts[..]), ("Half a thought", &[MessageContext::Comment(comment)][..]));
    let [ClientMessage::Workspace(_), ClientMessage::Group(_), ClientMessage::Send(request::Send { text, .. })] =
        &sent[..]
    else {
        panic!("{sent:?}")
    };
    for told in ["Half a thought", "src/lib.rs", "Call it once", "+    run();"] {
        assert!(text.contains(told), "{told:?} is not in what the agent is sent:\n{text}");
    }
    assert!(reopened.is_empty(), "what was sent is back: {reopened:?}");
}
