import UIKit
import XCTest

/// One whole run of the app against a scratch daemon that bin/check-ios started and seeded: pairing from a link the
/// system opens the app with, the daemon's threads listed, a thread started from another interface appearing without
/// a refresh, a conversation read, forgetting the machine, which takes the app back to pairing, and pairing again from a
/// new link pasted. The link comes in `LITHIUM_LINK`, and `LITHIUM_STARTED` names the thread bin/check-ios starts once
/// the phone has paired.
/// `LITHIUM_READ` names a seeded thread with a reply not yet read, whose agent worked before it answered: it opens, its
/// work unfolds, and once the daemon has it read, bin/check-ios sends it `LITHIUM_SENT` from another interface, which
/// appears with its answer. Back on the list the thread is no longer marked.
/// The new link is in the file `LITHIUM_ANEW` names, which bin/check-ios writes only once the machine lists the phone no
/// more, as forgetting tells it to. The run copies it, as its user would from wherever the link reached the phone.
final class PairsAndLists: XCTestCase {
    @MainActor
    func testPairsListsReadsAndForgets() throws {
        let asked = ProcessInfo.processInfo.environment
        let link = try XCTUnwrap(asked["LITHIUM_LINK"].flatMap(URL.init(string:)), "LITHIUM_LINK names no link")
        let started = try XCTUnwrap(asked["LITHIUM_STARTED"], "LITHIUM_STARTED names no thread")
        let read = try XCTUnwrap(asked["LITHIUM_READ"], "LITHIUM_READ names no thread")
        let sent = try XCTUnwrap(asked["LITHIUM_SENT"], "LITHIUM_SENT says nothing")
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
        XCTAssert(shown(app, "Draw the first page", within: 30), "the seeded threads were not listed")
        XCTAssert(shown(app, "Plan the next slice", within: 1), "a seeded project was not listed")
        XCTAssert(shown(app, started, within: 60), "the thread started elsewhere did not appear")

        button(app, read).tap()
        XCTAssert(shown(app, "nothing was run or changed", within: 30), "the reply was not shown")
        button(app, "Worked for").tap()
        XCTAssert(shown(app, "Ran 1 command", within: 10), "the turn's work did not unfold")
        button(app, "Ran 1 command").tap()
        XCTAssert(shown(app, "cargo test", within: 10), "the run did not open to its steps")
        // What comes while its reader is away from the end is under what they see.
        if app.buttons["Go to the end"].exists {
            app.buttons["Go to the end"].tap()
        }
        XCTAssert(shown(app, sent, within: 60), "what was said elsewhere did not appear")
        XCTAssert(shown(app, "built-in test agent", within: 30), "its answer did not appear")
        app.buttons["Back"].tap()
        // A row reads as its title alone once nothing marks it.
        XCTAssert(app.buttons[read].waitForExistence(timeout: 30), "the thread read was still marked")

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
        XCTAssert(shown(app, "Draw the first page", within: 30), "pairing again from a pasted link did not list")
    }

    /// The first button that says `words`, as a row whose parts read as one does.
    @MainActor
    private func button(_ app: XCUIApplication, _ words: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label CONTAINS %@", words)).firstMatch
    }

    /// Whether something the app shows says `words` within so many seconds, as a row whose parts read as one does.
    @MainActor
    private func shown(_ app: XCUIApplication, _ words: String, within seconds: TimeInterval) -> Bool {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", words)).firstMatch
            .waitForExistence(timeout: seconds)
    }
}
