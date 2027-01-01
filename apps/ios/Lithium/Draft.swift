import SwiftUI

/// What the message box of a page holds, and the box as the library last said it stands.
@MainActor @Observable
final class Draft {
    /// What its field holds, which is there before the library has it.
    private(set) var text = ""
    /// None until the library has its machine.
    private(set) var box: MessageBox?
    @ObservationIgnored private let writer: Writer

    init(_ writer: Writer) {
        self.writer = writer
        follow()
    }

    func type(_ words: String) {
        guard words != text else { return }
        text = words
        writer.typed(text: words)
        follow()
    }

    /// Whether what it holds is on its way, so that it holds nothing now.
    func send(queued: Bool) -> Bool {
        guard writer.send(text: text, queued: queued) else { return false }
        text = ""
        follow()
        return true
    }

    func stop() {
        writer.stop()
    }

    func resumeRun() {
        writer.resumeRun()
    }

    func closeUntaken() {
        writer.closeUntaken()
    }

    /// The field takes what the library put in the box, and the buttons stand as what it holds has them.
    func follow() {
        let now = writer.messageBox(holds: text)
        if let words = now?.text {
            text = words
        }
        if now != box {
            box = now
        }
    }
}
