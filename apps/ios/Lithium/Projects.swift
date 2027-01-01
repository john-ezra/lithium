import SwiftUI

/// The projects of the machine the phone is paired with and their threads, as the desktop app's projects column lists
/// them, under a head that names the machine and says how the link to it stands. Every row, word and mark is the
/// library's; the page draws them. A thread's row opens its conversation, a swipe on it settles the thread, and holding
/// it opens the menu a right click opens on the desktop.
struct Projects: View {
    @Environment(\.look) private var look
    @Environment(Phone.self) private var phone
    @State private var forgetting = false
    let page: Page

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            head
            LinkStanding(connection: page.connection, forget: forget)
            switch page.connection {
            case .linking(let linking):
                Note(lines: [linking], working: true)
            case .up, .dropped, .down:
                if page.empty.isEmpty {
                    rows
                } else {
                    Note(lines: page.empty, working: false)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .background(Color(look.tones.base))
        .confirmationDialog(page.forgetAsked, isPresented: $forgetting, titleVisibility: .visible) {
            Button(said.forgetConfirm, role: .destructive) { phone.forget() }
            Button(said.cancel, role: .cancel) {}
        } message: {
            Text(page.forgetSays)
        }
        .modifier(Asking(asks: page.asks))
        .overlay(alignment: .bottom) {
            if let told = page.said {
                ActionTold(told: told, close: phone.closeSaid)
            }
        }
    }

    /// The heading, how many threads ask, the machine's name and each other machine of its group that is down, the button
    /// that opens the new thread's page, and the menu that opens the connection log and forgets the machine.
    private var head: some View {
        VStack(alignment: .leading, spacing: Size.unit) {
            HStack(spacing: Size.unit * 2) {
                Text(page.heading)
                    .font(.sans(Size.headline, relativeTo: .title2, face: .title))
                    .foregroundStyle(Color(look.palette.foreground))
                if let asking = page.asking {
                    Tag(said: asking)
                }
                Spacer()
                if let start = page.newThread {
                    Button {
                        phone.startThread()
                    } label: {
                        Icon(name: "New", color: Color(look.palette.foreground))
                            .frame(minWidth: Size.row, minHeight: Size.row)
                            .contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(start)
                }
                Menu {
                    Button(said.log) { phone.showLog() }
                    Button(said.forget, role: .destructive) { forget() }
                } label: {
                    Icon(name: "More", color: Color(look.palette.muted))
                        .frame(minWidth: Size.row, minHeight: Size.row)
                        .contentShape(.rect)
                }
                .accessibilityLabel(said.menu)
            }
            Text(page.machine)
                .font(.sans(Size.small, relativeTo: .footnote))
                .foregroundStyle(Color(look.tones.note))
            if !page.down.isEmpty {
                FlowingTags(tags: page.down)
            }
        }
        .padding(.leading, Size.margin)
        .padding(.trailing, Size.margin - Size.unit * 3)
        .padding(.top, Size.unit * 2)
        .padding(.bottom, Size.unit * 3)
    }

    /// A list of the system's, which alone gives a row its swipe, with nothing of how it draws one.
    private var rows: some View {
        List {
            ForEach(Array(page.rows.enumerated()), id: \.element.id) { at, row in
                Listed(row: row, settled: phone.showSettled, open: phone.open)
                    .listRowInsets(
                        EdgeInsets(
                            top: parted(row, at) ? Size.unit * 4 : 0, leading: Size.margin - Size.unit * 2, bottom: 0,
                            trailing: Size.margin - Size.unit * 2)
                    )
                    .listRowSeparator(.hidden)
                    .listRowBackground(Color.clear)
            }
        }
        .listStyle(.plain)
        .listRowSpacing(0)
        .scrollContentBackground(.hidden)
        .contentMargins(.bottom, Size.unit * 6, for: .scrollContent)
        .environment(\.defaultMinListRowHeight, 0)
        .animation(.default, value: page.rows.map(\.id))
    }

    /// Where the pairing still works, its user is asked first; where it does not, the phone forgets at once and goes
    /// back to pairing.
    private func forget() {
        if case .down(_, _, let over, _) = page.connection, over {
            phone.forget()
        } else {
            forgetting = true
        }
    }

    /// Whether a row starts a group that stands apart from the rows before it, as on the desktop.
    private func parted(_ row: ListRow, _ at: Int) -> Bool {
        switch row {
        case .settled: true
        case .project: at > 0
        case .thread: false
        }
    }
}

/// How the link to the machine stands, where it is down: the library's word, and once it has one to give, why and a way
/// out. Where nothing but pairing again brings the machine back, the way out pairs again; elsewhere it forgets the
/// machine.
struct LinkStanding: View {
    @Environment(\.look) private var look
    let connection: Connection
    /// None where the page offers no way out, as a conversation leaves that to the list.
    var forget: (() -> Void)?

    var body: some View {
        switch connection {
        case .linking, .up:
            EmptyView()
        case .dropped(let word):
            block { Tag(said: word) }
        case .down(let word, let why, _, let leave):
            block {
                Tag(said: word)
                Text(why)
                    .font(.sans(Size.small, relativeTo: .footnote))
                    .foregroundStyle(Color(look.palette.muted))
                    .lineSpacing(Size.unit / 2)
                    .fixedSize(horizontal: false, vertical: true)
                if let forget {
                    Button(action: forget) {
                        Text(leave)
                            .frame(minHeight: Size.row, alignment: .leading)
                            .contentShape(.rect)
                    }
                    .font(.sans(Size.small, relativeTo: .footnote, face: .emphasis))
                    .tint(Color(look.palette.accent))
                    .padding(.vertical, -Size.unit * 3)
                }
            }
        }
    }

    private func block(@ViewBuilder _ says: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: Size.unit * 2, content: says)
            .padding(Size.unit * 4)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color(look.tones.pane), in: .rect(cornerRadius: Round.block))
            .overlay {
                RoundedRectangle(cornerRadius: Round.block)
                    .strokeBorder(Color(look.tones.line), lineWidth: Size.hairline)
            }
            .padding(.horizontal, Size.margin - Size.unit * 2)
            .padding(.bottom, Size.unit * 3)
    }
}

extension Connection {
    /// Whether the page says anything of the link, as it does where it is down.
    var said: Bool {
        switch self {
        case .linking, .up: false
        case .dropped, .down: true
        }
    }
}

/// What the list says in place of its rows: a line in a row's own ink, and under it what follows from it, as a note.
struct Note: View {
    @Environment(\.look) private var look
    let lines: [String]
    let working: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: Size.unit) {
            ForEach(Array(lines.enumerated()), id: \.offset) { at, line in
                HStack(spacing: Size.unit * 2) {
                    if working && at == 0 {
                        ProgressView().tint(Color(look.palette.muted))
                    }
                    Text(line)
                        .font(.sans(at == 0 ? Size.text : Size.small, relativeTo: at == 0 ? .body : .footnote))
                        .foregroundStyle(Color(at == 0 ? look.tones.rest : look.tones.note))
                }
            }
        }
        .padding(.horizontal, Size.margin)
        .padding(.top, Size.unit * 2)
    }
}

/// The other machines of the group whose links are down, each a tag, as many to a line as fit.
private struct FlowingTags: View {
    let tags: [Said]

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: Size.unit * 2) { ForEach(tags, id: \.text) { Tag(said: $0) } }
            VStack(alignment: .leading, spacing: Size.unit) { ForEach(tags, id: \.text) { Tag(said: $0) } }
        }
    }
}

/// A row of the list.
private struct Listed: View {
    @Environment(\.look) private var look
    @Environment(Phone.self) private var phone
    let row: ListRow
    let settled: (Bool) -> Void
    let open: (ThreadAt) -> Void

    var body: some View {
        switch row {
        case .project(_, let title, let on, let removing):
            HStack(spacing: Size.unit * 2) {
                Icon(name: "Folder", color: Color(look.tones.note))
                label(title)
                if let on {
                    aside(on)
                }
                if let removing {
                    aside(removing)
                }
                Spacer(minLength: 0)
            }
            .frame(minHeight: Size.row)
            .padding(.horizontal, Size.unit * 2)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
        case .thread(
            _, let title, let titled, let unseen, let project, let at, let mark, let markInk, let word, let settling):
            Button {
                open(at)
            } label: {
                HStack(spacing: Size.unit * 2) {
                    ThreadMark(mark: mark, ink: markInk)
                    Text(title)
                        .font(.sans(Size.text, relativeTo: .body))
                        .foregroundStyle(ink(titled: titled, unseen: unseen))
                        .lineLimit(1)
                        .layoutPriority(1)
                    if let project {
                        aside(project)
                    }
                    Spacer(minLength: 0)
                    if let word {
                        Tag(said: word)
                    }
                }
                .frame(minHeight: Size.row)
                .padding(.horizontal, Size.unit * 2)
                .contentShape(.rect)
                .accessibilityElement(children: .combine)
            }
            .buttonStyle(Tapped())
            .swipeActions(edge: .trailing, allowsFullSwipe: true) {
                if let settling {
                    // The system writes its word in white in either appearance, so the dark look's ground is under it.
                    Button(settling.title) { phone.act(at, settling.act) }
                        .tint(Color(Look.dark.palette.raised))
                }
            }
            .contextMenu { ThreadMenu(thread: at) }
        case .settled(_, let title, let count, let open):
            Button {
                settled(!open)
            } label: {
                HStack(spacing: Size.unit * 2) {
                    Icon(name: open ? "Unfolded" : "Folded", color: Color(look.tones.note))
                    label(title)
                    aside(String(count)).monospacedDigit()
                    Spacer(minLength: 0)
                }
                .frame(minHeight: Size.row)
                .padding(.horizontal, Size.unit * 2)
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .accessibilityValue(String(count))
        }
    }

    /// The head of a group of rows: its name smaller and in the medium weight, as a label is.
    private func label(_ name: String) -> some View {
        Text(name)
            .font(.sans(Size.small, relativeTo: .subheadline, face: .emphasis))
            .foregroundStyle(Color(look.palette.muted))
            .lineLimit(1)
            .layoutPriority(1)
    }

    /// What is said beside a row's words, quieter than they are.
    private func aside(_ said: String) -> some View {
        Text(said)
            .font(.sans(Size.small, relativeTo: .footnote))
            .foregroundStyle(Color(look.tones.note))
            .lineLimit(1)
    }

    /// A thread with no title yet says so quietly, and a reply not yet read is drawn in the full ink.
    private func ink(titled: Bool, unseen: Bool) -> Color {
        switch (titled, unseen) {
        case (false, _): Color(look.tones.note)
        case (true, true): Color(look.palette.foreground)
        case (true, false): Color(look.tones.rest)
        }
    }
}

/// A button that takes only a tap. The system's own takes a finger that slid along it too, so that a swipe on a thread
/// that offers none would open it.
private struct Tapped: PrimitiveButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.onTapGesture(perform: configuration.trigger)
    }
}

extension ListRow {
    var id: String {
        switch self {
        case .project(let id, _, _, _), .thread(let id, _, _, _, _, _, _, _, _, _), .settled(let id, _, _, _): id
        }
    }
}
