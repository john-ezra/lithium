import UIKit
import XCTest

/// One whole run of the app against a scratch daemon that bin/check-ios started and seeded: pairing from a link the
/// system opens the app with, the daemon's threads listed, a thread started from another interface appearing without
/// a refresh, a conversation read and written in, forgetting the machine, which takes the app back to pairing, and pairing again from a
/// new link pasted. The link comes in `LITHIUM_LINK`, and `LITHIUM_STARTED` names the thread bin/check-ios starts once
/// the phone has paired.
/// `LITHIUM_READ` names a seeded thread with a reply not yet read, whose agent worked before it answered: it opens, and
/// its work unfolds, which the run says by making the file `LITHIUM_UNFOLDED` names. Once that is there, and the daemon
/// has the thread read, bin/check-ios sends it `LITHIUM_SENT` from another interface, which
/// appears with its answer. Back on the list the thread is no longer marked. The run then writes there itself: it sends a
/// message and sees the reply, joins a turn that goes on until it is told something, stops another, allows what the agent
/// asks leave for, denies it, answers its question, and finds the words it left in the box when it comes back to them.
/// It then starts a thread, `LITHIUM_BEGUN`, in another project than the one the page opens on, on a model, an effort and
/// permissions it chooses, tapping Send twice, and sees it answered and listed. What was started, and that it was one
/// thread, bin/check-ios asks the daemon.
/// The new link is in the file `LITHIUM_ANEW` names, which bin/check-ios writes only once the machine lists the phone no
/// more, as forgetting tells it to. The run copies it, as its user would from wherever the link reached the phone.
final class PairsAndLists: XCTestCase {
    @MainActor
    func testPairsListsReadsAndForgets() throws {
        let asked = ProcessInfo.processInfo.environment
        let link = try XCTUnwrap(asked["LITHIUM_LINK"].flatMap(URL.init(string:)), "LITHIUM_LINK names no link")
        let started = try XCTUnwrap(asked["LITHIUM_STARTED"], "LITHIUM_STARTED names no thread")
        let read = try XCTUnwrap(asked["LITHIUM_READ"], "LITHIUM_READ names no thread")
        let unfolded = try XCTUnwrap(asked["LITHIUM_UNFOLDED"], "LITHIUM_UNFOLDED names no file")
        let sent = try XCTUnwrap(asked["LITHIUM_SENT"], "LITHIUM_SENT says nothing")
        let begun = try XCTUnwrap(asked["LITHIUM_BEGUN"], "LITHIUM_BEGUN names no thread")
        let anew = try XCTUnwrap(asked["LITHIUM_ANEW"], "LITHIUM_ANEW names no file")
        let app = XCUIApplication()
        app.launch()
        XCTAssert(app.staticTexts["Pair this phone"].waitForExistence(timeout: 10), "the app did not open on pairing")

        app.open(link)
        // iOS asks before a link opens an app, as it does when the Camera opens one.
        let open = XCUIApplication(bundleIdentifier: "com.apple.springboard").buttons["Open"]
        if open.waitForExistence(timeout: 5) {
            open.tap()
        }
        XCTAssert(shown(app, "Draw the first page", within: 30), "the seeded threads were not listed: \(says(app))")
        XCTAssert(shown(app, "Plan the next slice", within: 1), "a seeded project was not listed")
        XCTAssert(shown(app, started, within: 60), "the thread started elsewhere did not appear")

        button(app, read).tap()
        XCTAssert(shown(app, "nothing was run or changed", within: 30), "the reply was not shown")
        // Its line stands over the reply, which leaves it no room on a smaller phone.
        if !button(app, "Worked for").isHittable {
            app.swipeDown()
        }
        button(app, "Worked for").tap()
        XCTAssert(shown(app, "Ran 1 command", within: 10), "the turn's work did not unfold")
        button(app, "Ran 1 command").tap()
        XCTAssert(shown(app, "cargo test", within: 10), "the run did not open to its steps")
        try Data().write(to: URL(fileURLWithPath: unfolded))
        // What comes while its reader is away from the end is under what they see.
        if app.buttons["Go to the end"].exists {
            app.buttons["Go to the end"].tap()
        }
        XCTAssert(shown(app, sent, within: 60), "what was said elsewhere did not appear")
        XCTAssert(shown(app, "built-in test agent", within: 30), "its answer did not appear")
        app.buttons["Back"].tap()
        // A row reads as its title alone once nothing marks it.
        XCTAssert(app.buttons[read].waitForExistence(timeout: 30), "the thread read was still marked")

        app.buttons[read].tap()
        send(app, "Said from the phone", with: "Send")
        XCTAssert(shown(app, "Said from the phone", within: 10), "what was sent was not shown")
        XCTAssert(answered(app, "Said from the phone"), "what was sent was not answered")
        send(app, "Pretend to keep working", with: "Send")
        XCTAssert(app.buttons["Stop"].waitForExistence(timeout: 30), "the turn that goes on did not begin")
        send(app, "Said while it works", with: "Steer")
        XCTAssert(app.buttons["Stop"].waitForNonExistence(timeout: 30), "what was said during the turn was not taken")
        send(app, "Pretend to keep working", with: "Send")
        XCTAssert(app.buttons["Stop"].waitForExistence(timeout: 30), "the turn to stop did not begin")
        app.buttons["Stop"].tap()
        XCTAssert(shown(app, "You interrupted this turn", within: 30), "the turn was not stopped")
        answer(app, "Pretend to ask leave", with: "Allow once", hearing: "You allowed it once.")
        answer(app, "Pretend to ask leave", with: "Deny", hearing: "You denied it.")
        answer(app, "Pretend to ask a question", with: "Good morning", hearing: "You answered: Good morning.")
        box(app).tap()
        box(app).typeText("Words left behind")
        app.buttons["Back"].tap()
        button(app, read).tap()
        XCTAssert(box(app).waitForExistence(timeout: 10), "the conversation did not open again")
        XCTAssertEqual(box(app).value as? String, "Words left behind", "the box did not keep its words")
        app.buttons["Back"].tap()

        app.buttons["New thread"].tap()
        XCTAssert(shown(app, "What should we build in atlas?", within: 10), "the project last used was not offered")
        choose(app, "comet", from: "What should we build in atlas?")
        XCTAssert(shown(app, "What should we build in comet?", within: 10), "the project was not chosen")
        choose(app, "first", from: "Choose model")
        XCTAssert(app.buttons["High"].waitForExistence(timeout: 10), "the model chosen did not ask for its effort")
        app.buttons["High"].tap()
        XCTAssert(app.buttons["first"].waitForExistence(timeout: 10), "the model was not chosen")
        choose(app, "Supervised", from: "Full access")
        XCTAssert(button(app, "Supervised").waitForExistence(timeout: 10), "the permissions were not chosen")
        box(app).tap()
        box(app).typeText(begun)
        app.buttons["Send"].doubleTap()
        XCTAssert(answered(app, begun), "the first message was not answered")
        app.buttons["Back"].tap()
        XCTAssert(button(app, begun).waitForExistence(timeout: 10), "the thread started here was not listed")

        app.buttons["More"].tap()
        app.buttons["Forget this machine"].tap()
        app.buttons["Forget"].firstMatch.tap()
        XCTAssert(
            app.staticTexts["Pair this phone"].waitForExistence(timeout: 10), "forgetting did not return to pairing")

        let written = XCTNSPredicateExpectation(
            predicate: NSPredicate { _, _ in FileManager.default.fileExists(atPath: anew) }, object: nil)
        XCTAssertEqual(
            XCTWaiter.wait(for: [written], timeout: 60), .completed, "the machine still listed the phone it forgot")
        UIPasteboard.general.string = try String(contentsOfFile: anew, encoding: .utf8)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        app.buttons["Paste"].tap()
        allowPaste(until: row(app, "Draw the first page"))
        XCTAssert(
            shown(app, "Draw the first page", within: 30), "pairing again from a pasted link did not list: \(says(app))"
        )
    }

    /// Waits until the paste has been taken, which `taken` shows, or iOS asks leave for it, which is given. iOS pastes on
    /// a tap on its own button without asking, but only where it judges that the button was plain to see as it was
    /// tapped. Its judgment is of what was drawn, which nothing the run can read tells, and no app hears that it asks.
    @MainActor
    private func allowPaste(until taken: XCUIElement) {
        let allow = XCUIApplication(bundleIdentifier: "com.apple.springboard").buttons["Allow Paste"]
        let either = NSPredicate { _, _ in MainActor.assumeIsolated { allow.exists || taken.exists } }
        _ = XCTWaiter.wait(for: [XCTNSPredicateExpectation(predicate: either, object: nil)], timeout: 30)
        if allow.exists {
            print("PairsAndLists: iOS asked before it pasted, and was given leave")
            allow.tap()
        }
    }

    /// What the app says where it did not pair, which is where the page says why.
    @MainActor
    private func says(_ app: XCUIApplication) -> [String] {
        app.staticTexts.allElementsBoundByIndex.map(\.label)
    }

    /// The message box's field.
    @MainActor
    private func box(_ app: XCUIApplication) -> XCUIElement {
        app.textFields.firstMatch
    }

    /// Whether the test agent's reply comes under the message that says `words`.
    @MainActor
    private func answered(_ app: XCUIApplication, _ words: String) -> Bool {
        let replies = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "built-in test agent"))
        let under = NSPredicate { _, _ in
            MainActor.assumeIsolated {
                let asked = app.staticTexts[words].firstMatch
                guard asked.exists else { return false }
                return replies.allElementsBoundByIndex.contains { $0.exists && $0.frame.minY >= asked.frame.maxY }
            }
        }
        let comes = XCTNSPredicateExpectation(predicate: under, object: nil)
        return XCTWaiter.wait(for: [comes], timeout: 30) == .completed
    }

    /// Has the agent ask with `words`, reviews what it asks, taps the answer that says `answer`, and sees the agent go on
    /// with what it then says.
    @MainActor
    private func answer(
        _ app: XCUIApplication, _ words: String, with answer: String, hearing said: String
    ) {
        send(app, words, with: "Send")
        // A tap right after buttons have changed place is taken as meant for what stood there.
        XCTAssert(button(app, "waiting ·").waitForExistence(timeout: 30), "nothing asked after \(words)")
        sleep(1)
        button(app, "waiting ·").tap()
        XCTAssert(button(app, answer).waitForExistence(timeout: 10), "\(answer) was not offered")
        sleep(1)
        button(app, answer).tap()
        XCTAssert(shown(app, said, within: 30), "the agent did not go on after \(answer)")
    }

    /// Opens the chooser behind what says `opens`, and takes the choice that says `words`.
    @MainActor
    private func choose(_ app: XCUIApplication, _ words: String, from opens: String) {
        app.buttons[opens].tap()
        let choice = button(app, words)
        XCTAssert(choice.waitForExistence(timeout: 10), "\(words) was not offered")
        choice.tap()
    }

    /// Types `words` in the message box and taps the button that says `button`.
    @MainActor
    private func send(_ app: XCUIApplication, _ words: String, with button: String) {
        box(app).tap()
        box(app).typeText(words)
        app.buttons[button].tap()
    }

    /// The first button that says `words`, as a row whose parts read as one does.
    @MainActor
    private func button(_ app: XCUIApplication, _ words: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label CONTAINS %@", words)).firstMatch
    }

    /// Whether something the app shows says `words` within so many seconds, as a row whose parts read as one does.
    @MainActor
    private func shown(_ app: XCUIApplication, _ words: String, within seconds: TimeInterval) -> Bool {
        row(app, words).waitForExistence(timeout: seconds)
    }

    /// The first of what the app shows that says `words`.
    @MainActor
    private func row(_ app: XCUIApplication, _ words: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", words)).firstMatch
    }
}
