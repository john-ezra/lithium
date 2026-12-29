import UIKit
import XCTest

/// One whole run of the app against a scratch daemon that bin/check-ios started and seeded: pairing from a link the
/// system opens the app with, the daemon's threads listed, a thread started from another interface appearing without
/// a refresh, forgetting the machine, which takes the app back to pairing, and pairing again from a new link pasted. The
/// link comes in `LITHIUM_LINK`, and `LITHIUM_STARTED` names the thread bin/check-ios starts once the phone has paired.
/// The new link is copied for the app only once the machine lists the phone no more, as forgetting tells it to.
final class PairsAndLists: XCTestCase {
    @MainActor
    func testPairsListsAndForgets() throws {
        let asked = ProcessInfo.processInfo.environment
        let link = try XCTUnwrap(asked["LITHIUM_LINK"].flatMap(URL.init(string:)), "LITHIUM_LINK names no link")
        let started = try XCTUnwrap(asked["LITHIUM_STARTED"], "LITHIUM_STARTED names no thread")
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

        let copied = UIPasteboard.general.changeCount
        app.buttons["More"].tap()
        app.buttons["Forget this machine"].tap()
        app.buttons["Forget"].firstMatch.tap()
        XCTAssert(
            app.staticTexts["Pair this phone"].waitForExistence(timeout: 10), "forgetting did not return to pairing")

        let anew = XCTNSPredicateExpectation(
            predicate: NSPredicate { _, _ in MainActor.assumeIsolated { UIPasteboard.general.changeCount != copied } },
            object: nil)
        XCTAssertEqual(
            XCTWaiter.wait(for: [anew], timeout: 60), .completed, "the machine still listed the phone it forgot")
        app.buttons["Paste"].tap()
        XCTAssert(shown(app, "Draw the first page", within: 30), "pairing again from a pasted link did not list")
    }

    /// Whether something the app shows says `words` within so many seconds, as a row whose parts read as one does.
    @MainActor
    private func shown(_ app: XCUIApplication, _ words: String, within seconds: TimeInterval) -> Bool {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", words)).firstMatch
            .waitForExistence(timeout: seconds)
    }
}
