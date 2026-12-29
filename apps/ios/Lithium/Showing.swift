import SwiftUI

/// A conversation the app has open: the rows it draws, as the library last gave them, what stands around them, and where
/// its reader is among them. Holding it keeps its thread followed, and letting go of it lets the thread go.
///
/// The library says what changed as edits, one after another. They are asked for away from the main thread, one asking
/// at a time, so that what comes in the meantime comes with the next. Each row is an object of its own, so a word added
/// to a reply draws again the one block it is in, and the list and every other row stay as they are.
@MainActor @Observable
final class Showing: Identifiable {
    /// A row, which stays the same object for as long as it shows.
    @MainActor @Observable
    final class Line: Identifiable {
        nonisolated let id: RowId
        fileprivate(set) var row: Row

        fileprivate init(_ row: Row) {
            id = row.id
            self.row = row
        }
    }

    private(set) var lines: [Line] = []
    private(set) var around: Around?
    /// What asks in it.
    private(set) var asks: Asks?
    /// Where the conversation is scrolled to.
    var position = ScrollPosition(idType: RowId.self, edge: .bottom)
    /// Whether what is added at its end is followed, as it is while its reader is there.
    private(set) var follows = true
    private(set) var atEnd = true
    /// What the message box's field holds, which is there before the library has it.
    private(set) var text = ""
    /// The message box as the library last said it stands; none where the thread is no longer there to write to.
    private(set) var box: MessageBox?

    @ObservationIgnored private var conversation: Conversation?
    /// Where each row in sight stands, by the top of what shows of the conversation.
    @ObservationIgnored private var places: [RowId: CGRect] = [:]
    /// How high what shows of the conversation is.
    @ObservationIgnored var height: CGFloat = 0
    @ObservationIgnored private var scrolling = false
    /// Its reader scrolled away from the end, and rests there.
    @ObservationIgnored private var left = false
    /// The conversation changed since it was last asked for.
    @ObservationIgnored private var stale = false
    @ObservationIgnored private var asking = false
    @ObservationIgnored private var counting: Task<Void, Never>?

    init(_ thread: ThreadAt, in session: Session) {
        let conversation = session.open(
            thread: thread, listener: Relay { [weak self] in Task { @MainActor in self?.changed() } })
        self.conversation = conversation
        asks = Asks(conversation)
        changed()
    }

    /// Its reader taps a row that opens to more, or shuts it.
    func toggle(_ row: RowId) {
        conversation?.toggle(row: row)
    }

    /// Its reader types in the message box.
    func type(_ words: String) {
        guard words != text else { return }
        text = words
        conversation?.typed(text: words)
        followBox()
    }

    /// Sends what the box holds, and shows it on its way at the end of the conversation.
    func send(queued: Bool) {
        guard asks?.settling != true, conversation?.send(text: text, queued: queued) == true else { return }
        text = ""
        followBox()
        followEnd()
    }

    func stop() {
        guard asks?.settling != true else { return }
        conversation?.stop()
    }

    func closeUntaken() {
        conversation?.closeUntaken()
    }

    /// The field takes what the library put in the box, and the buttons stand as what it holds has them.
    private func followBox() {
        let now = conversation?.messageBox(holds: text)
        if let words = now?.text {
            text = words
        }
        if now != box {
            box = now
        }
    }

    /// To the end, and following it from then on.
    func followEnd() {
        follows = true
        left = false
        position.scrollTo(edge: .bottom)
    }

    /// Whether the end is in sight, as its reader scrolls or the conversation grows.
    func reached(end: Bool) {
        atEnd = end
        if end { follows = true }
    }

    /// What stands over its foot covers more of it, or less. SwiftUI can lose the end as the message box grows, where it
    /// was followed.
    func footed() {
        if follows, !left, !scrolling { followEnd() }
    }

    /// The conversation scrolls, by its reader's finger or on its way to the end.
    func scrolls() {
        scrolling = true
    }

    /// The scrolling came to rest: at the end, which is followed from then on, or away from it, where its reader stays.
    func rested() {
        scrolling = false
        left = !atEnd
        if atEnd { followEnd() }
    }

    func stands(_ row: RowId, at place: CGRect) {
        places[row] = place
    }

    func gone(_ row: RowId) {
        places[row] = nil
    }

    private func changed() {
        followBox()
        stale = true
        asks?.follow()
        guard !asking, let conversation else { return }
        asking = true
        counting?.cancel()
        Task {
            var again: UInt32?
            while stale {
                stale = false
                let update = await Task.detached { conversation.update() }.value
                take(update)
                again = update.again
            }
            asking = false
            if let again {
                count(again)
            }
        }
    }

    /// Asks again as a time that counts says the next second.
    private func count(_ again: UInt32) {
        counting = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(Int(again)))
            if !Task.isCancelled { self?.changed() }
        }
    }

    private func take(_ update: Update) {
        around = update.around
        guard !update.edits.isEmpty else { return }
        var now = lines
        // The first row that comes or goes, before which nothing moves.
        var moved: Int?
        for edit in update.edits {
            switch edit {
            case .replace(let at, let gone, let rows):
                now.replaceSubrange(Int(at)..<Int(at + gone), with: rows.map(Line.init))
                moved = min(moved ?? Int(at), Int(at))
            case .redraw(let at, let row):
                now[Int(at)].row = row
            }
        }
        guard let moved else { return }
        hold(update.toggled, from: moved, among: now)
        lines = now
        if atEnd, !follows {
            // What its reader shut may have left them at the end.
            Task {
                try? await Task.sleep(for: .milliseconds(100))
                if atEnd { followEnd() }
            }
        }
    }

    /// Keeps the reader's place as rows come and go: the row they opened or shut stays under their finger, and away from
    /// the end the first row they see stays where it is, whatever changes above it. At the end, the end is followed.
    private func hold(_ toggled: RowId?, from moved: Int, among now: [Line]) {
        let held: RowId?
        if let toggled {
            held = toggled
        } else if !follows, lines.prefix(moved).allSatisfy({ (places[$0.id]?.maxY ?? 0) <= 0 }) {
            let stays = Set(now.map(\.id))
            held =
                places.filter { $0.value.maxY > 0 && stays.contains($0.key) }.min { $0.value.minY < $1.value.minY }?.key
        } else {
            held = nil
        }
        guard let held, let place = places[held], height != place.height else { return }
        follows = false
        // The point of the row, and of what shows, that stand at one place where the row is now.
        position.scrollTo(id: held, anchor: UnitPoint(x: 0, y: place.minY / (height - place.height)))
    }
}

extension Showing: Hashable {
    nonisolated static func == (one: Showing, other: Showing) -> Bool { one === other }
    nonisolated func hash(into hasher: inout Hasher) { hasher.combine(ObjectIdentifier(self)) }
}
