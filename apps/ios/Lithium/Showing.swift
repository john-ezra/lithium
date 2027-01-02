import SwiftUI

/// A conversation the app has open: the rows it draws, as the library last gave them, what stands around them, and where
/// its reader is among them. Holding it keeps its thread followed, and letting go of it lets the thread go.
///
/// The library says what changed as edits, one after another. They are asked for away from the main thread, one asking
/// at a time, so that what comes in the meantime comes with the next. Each row is an object of its own, so a word added
/// to a reply draws again the one block it is in, and the list and every other row stay as they are.
@MainActor @Observable
final class Showing {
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
    /// How many rows come before the last ones, which are laid out as one.
    private(set) var earlier = 0
    /// How many rows the last ones are as it opens. A row is at least a line of text, so this many fill the tallest iPhone.
    private static let last = 60
    private(set) var around: Around?
    /// What asks in it.
    private(set) var asks: Asks?
    /// Where the conversation is scrolled to.
    var position = ScrollPosition(idType: RowId.self, edge: .bottom)
    /// Whether what is added at its end is followed, as it is while its reader is there.
    private(set) var follows = true
    private(set) var atEnd = true
    /// Its message box.
    private(set) var draft: Draft?

    @ObservationIgnored private var conversation: Conversation?
    /// SwiftUI can keep an offscreen row's last frame long after a scroll. Measure from the start of the conversation
    /// so that a scroll changes only the bounds we compare those frames with.
    @ObservationIgnored private var places: [RowId: CGRect] = [:]
    @ObservationIgnored private(set) var viewport: CGRect = .zero
    /// The first surviving row in sight and its distance from the top of the page before the fold.
    @ObservationIgnored private var held: (row: RowId, y: CGFloat)?
    @ObservationIgnored private var scrolling = false
    /// The run it shows could be taken up again as the app last heard, by a button where the one that stops it stands.
    @ObservationIgnored private var resumed = false
    /// The conversation changed since it was last asked for.
    @ObservationIgnored private var stale = false
    @ObservationIgnored private var asking = false
    @ObservationIgnored private var counting: Task<Void, Never>?

    init(_ thread: ThreadAt, in session: Session) {
        let conversation = session.open(
            thread: thread, listener: Relay { [weak self] in Task { @MainActor in self?.changed() } })
        self.conversation = conversation
        draft = Draft(conversation.writer())
        asks = Asks(conversation)
        changed()
    }

    /// Its reader taps a row that opens to more, or shuts it.
    func toggle(_ row: RowId) {
        conversation?.toggle(row: row)
    }

    /// Sends what the box holds, and shows it on its way at the end of the conversation.
    func send(queued: Bool) {
        guard asks?.settling != true, draft?.send(queued: queued) == true else { return }
        followEnd()
    }

    func stop() {
        guard asks?.settling != true else { return }
        draft?.stop()
    }

    /// Takes up the run that failed again, which goes on at the end of the conversation.
    func resume() {
        guard asks?.settling != true else { return }
        draft?.resumeRun()
        asks?.settle()
        followEnd()
    }

    /// To the end, and following it from then on.
    func followEnd() {
        held = nil
        follows = true
        position.scrollTo(edge: .bottom)
    }

    func moved(_ geometry: ScrollGeometry, settled: Bool = false) {
        let reachedTop = viewport.minY > 0 && geometry.bounds.minY <= 0
        viewport = geometry.bounds
        let wasAtEnd = atEnd
        atEnd = geometry.contentSize.height + geometry.contentInsets.bottom - geometry.visibleRect.maxY < Size.row
        if #unavailable(iOS 27) {
            if settled || atEnd != wasAtEnd { follows = atEnd && !scrolling }
            return
        }
        // Tapping the clock scrolls to the top without a drag. A fold can also bring the top into sight, with the
        // whole conversation now on the page. In both cases we can tell whether to follow just as after a drag.
        if settled || (reachedTop && !scrolling) {
            if atEnd {
                followEnd()
            } else {
                follows = false
            }
        }
    }

    /// The end can move with the reply or the keyboard, but never against the reader's finger.
    var followsAtRest: Bool { follows && !scrolling }

    /// A fold can put the page at the end momentarily, so a change of scroll position alone need not resume following.
    func scroll(_ phase: ScrollPhase, at geometry: ScrollGeometry) {
        if phase == .interacting {
            held = nil
            scrolling = true
            if #unavailable(iOS 27) { follows = false }
        } else if phase == .idle, scrolling {
            scrolling = false
            moved(geometry, settled: true)
        }
    }

    func stands(_ row: RowId, at place: CGRect) {
        places[row] = place
        if let held, held.row == row {
            self.held = nil
            position.scrollTo(y: place.minY - held.y)
        }
    }

    func gone(_ row: RowId) {
        places[row] = nil
    }

    private func changed() {
        draft?.follow()
        let resumes = draft?.box?.resume != nil
        if resumes != resumed {
            resumed = resumes
            asks?.settle()
        }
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
        var shrinksRange = false
        for edit in update.edits {
            switch edit {
            case .replace(let at, let gone, let rows):
                if Int(gone) > rows.count { shrinksRange = true }
                now.replaceSubrange(Int(at)..<Int(at + gone), with: rows.map(Line.init))
                if at + gone <= earlier {
                    earlier += rows.count - Int(gone)
                } else {
                    earlier = min(earlier, Int(at))
                }
                moved = min(moved ?? Int(at), Int(at))
            case .redraw(let at, let row):
                now[Int(at)].row = row
            }
        }
        guard let moved else { return }
        if lines.isEmpty { earlier = max(0, now.count - Self.last) }
        if #available(iOS 27, *) {
            hold(update.toggled, from: moved, among: now)
        } else if update.toggled != nil {
            // A list keeps the tapped row under the finger itself, as long as we let go of the end.
            follows = false
        }
        if #unavailable(iOS 27), update.toggled == nil, !follows, shrinksRange {
            // Apply the deletion by row identity. Reloading the list leaves a different row at the old index.
            withAnimation(.linear(duration: 0)) { lines = now }
        } else {
            lines = now
        }
        if update.toggled != nil, !follows {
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
        if let toggled {
            anchor(toggled)
            return
        }
        guard !follows else { return }
        for (index, line) in now.enumerated() {
            guard let place = places[line.id], place.maxY > viewport.minY, place.minY < viewport.maxY else { continue }
            guard index >= moved else { return }
            // The lazy stack can find an earlier row by its ID. The last rows are one child of that stack, so wait for
            // the row's new frame inside it before restoring its position.
            if index < earlier {
                anchor(line.id)
            } else {
                held = (line.id, place.minY - viewport.minY)
            }
            return
        }
    }

    private func anchor(_ row: RowId) {
        held = nil
        guard let place = places[row], viewport.height != place.height else { return }
        follows = false
        // The point of the row, and of what shows, that stand at one place where the row is now.
        let y = (place.minY - viewport.minY) / (viewport.height - place.height)
        position.scrollTo(id: row, anchor: UnitPoint(x: 0, y: y))
    }
}

extension Showing: Hashable {
    nonisolated static func == (one: Showing, other: Showing) -> Bool { one === other }
    nonisolated func hash(into hasher: inout Hasher) { hasher.combine(ObjectIdentifier(self)) }
}
