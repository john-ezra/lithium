import SwiftUI

/// The new thread's page while it is open: its message box, with what the page says around it, and the chooser that shows
/// over it. Where the thread starts, on what, and what each chooser lists are the library's.
@MainActor @Observable
final class Starting: Identifiable {
    private(set) var draft: Draft?
    /// The chooser that shows, if one does.
    var picking: Picking?
    @ObservationIgnored private var thread: NewThread?
    /// Told of the thread it became.
    @ObservationIgnored private let began: (Starting, ThreadAt) -> Void

    init(in session: Session, began: @escaping (Starting, ThreadAt) -> Void) {
        self.began = began
        let thread = session.newThread(listener: Relay { [weak self] in Task { @MainActor in self?.changed() } })
        self.thread = thread
        draft = Draft(thread.writer())
    }

    func choose(_ what: Chooses) {
        guard picking == nil, let choosing = thread?.choose(what: what) else { return }
        picking = Picking(choosing)
    }

    private func changed() {
        draft?.follow()
        picking?.follow()
        if let at = thread?.started() {
            thread = nil
            began(self, at)
        }
    }
}

extension Starting: Hashable {
    nonisolated static func == (one: Starting, other: Starting) -> Bool { one === other }
    nonisolated func hash(into hasher: inout Hasher) { hasher.combine(ObjectIdentifier(self)) }
}

/// The page a new thread starts from, as the desktop app's: what to build, asked with the project it would be in, which a
/// tap changes, and the message box, with what the thread would run on and where, each of which a tap changes too.
struct NewThreadPage: View {
    @Environment(\.look) private var look
    @Environment(Phone.self) private var phone
    @Bindable var starting: Starting

    var body: some View {
        VStack(spacing: 0) {
            if let draft = starting.draft, let starts = draft.box?.starts {
                Head(title: starts.title, titled: true, on: starts.on) {}
                if let page = phone.page, case .down = page.connection {
                    LinkStanding(connection: page.connection).padding(.top, Size.unit * 3)
                } else if let away = starts.away {
                    AwayStanding(away: away).padding(.top, Size.unit * 3)
                }
                asks(starts).frame(maxWidth: .infinity, maxHeight: .infinity)
                VStack(spacing: 0) {
                    Writing(draft: draft, send: { _ = draft.send(queued: $0) }, choose: { starting.choose($0) })
                    under(starts)
                }
                .padding(.horizontal, Size.reading)
                .layoutPriority(1)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .background(Color(look.tones.pane))
        .toolbarVisibility(.hidden, for: .navigationBar)
        .sheet(item: $starting.picking) { Chooser(picking: $0) }
    }

    /// The project is what the line is about and what a tap on it changes, so the words around it step back.
    private func asks(_ starts: Starts) -> some View {
        let bright = Color(look.palette.foreground)
        let around = starts.project == nil ? bright : Color(look.palette.muted)
        let asks = Text(starts.asks).foregroundStyle(around)
        let project = Text(starts.project ?? "").font(.sans(Size.headline, relativeTo: .title2, face: .title))
            .foregroundStyle(bright)
        let after = Text(starts.asksAfter).foregroundStyle(around)
        let line = Text("\(asks)\(project)\(after)")
            .font(.sans(Size.headline, relativeTo: .title2, face: SansFace.future ? .title : .regular))
            .multilineTextAlignment(.center)
            .frame(minHeight: Size.row)
        return InRoom {
            Group {
                if starts.choosesProject {
                    Button {
                        starting.choose(.project)
                    } label: {
                        line.contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                } else {
                    line
                }
            }
            .padding(.horizontal, Size.margin)
            .padding(.vertical, Size.unit * 2)
        }
    }

    /// The row under the box: the machine at its left, where there is more than one it could be, and the permissions at
    /// its right. Where the two do not fit on a line, each has its own, so that both are read whole.
    private func under(_ starts: Starts) -> some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: Size.unit * 4) {
                parts(starts.left)
                Spacer(minLength: 0)
                parts(starts.right)
            }
            VStack(alignment: .leading, spacing: 0) {
                parts(starts.left)
                parts(starts.right)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, Size.unit * 3)
    }

    private func parts(_ parts: [Opens]) -> some View {
        ForEach(parts, id: \.what) { part in
            Button {
                starting.choose(part.what)
            } label: {
                Text(part.said)
                    .font(.sans(Size.small, relativeTo: .footnote))
                    .foregroundStyle(Color(look.tones.note))
                    .lineLimit(1)
                    .frame(minHeight: Size.row)
                    .contentShape(.rect)
            }
            .buttonStyle(.plain)
        }
    }
}
