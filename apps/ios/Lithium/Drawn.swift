import SwiftUI
import UIKit

/// A row of a conversation, drawn by what it is. The words, and which rows there are, are the library's.
struct Drawn: View {
    @Environment(Phone.self) private var phone
    @Environment(\.dynamicTypeSize) private var typeSize
    let row: Row
    let first: Bool
    let showing: Showing

    var body: some View {
        drawn
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.top, first ? 0 : apart)
            .padding(.bottom, spares && row.stands == .apart ? -Size.unit * 2 : 0)
    }

    /// A line that stands alone is as high as a finger needs, which leaves room of its own about its words until those
    /// are large enough to fill it.
    private var spares: Bool {
        if case .line = row.shows { !typeSize.isAccessibilitySize } else { false }
    }

    @ViewBuilder private var drawn: some View {
        switch row.shows {
        case .message(let sentBy, let text, let carried, let waits, let word):
            Message(sentBy: sentBy, text: text, carried: carried, waits: waits, word: word)
        case .block(let block, let quiet, let copies):
            Reads(block: block, quiet: quiet, copies: copies)
                .padding(.leading, quiet ? Step.words : 0)
        case .carried(let said):
            Quiet(said: said)
        case .line(let line, let under, let opens):
            if opens {
                Button {
                    showing.toggle(row.id)
                } label: {
                    Step(line: line, under: under, stands: row.stands)
                }
                .buttonStyle(.plain)
            } else {
                Step(line: line, under: under, stands: row.stands)
            }
        case .whole(let given, let gave, let failed):
            Whole(given: given, gave: gave, failed: failed).padding(.leading, Step.words)
        case .tasks(let tasks):
            Tasks(tasks: tasks).padding(.leading, Step.words)
        case .note(let said, let tells):
            Told(said: said, tells: tells)
        case .asked(let mark, let text, let after, let asks, let held):
            Asked(mark: mark, text: text, after: after, asks: asks, held: held)
        case .card(let card):
            Delegated(card: card, open: phone.open)
        }
    }

    /// The room above it.
    private var apart: CGFloat {
        switch row.stands {
        case .apart: spares ? Size.unit : Size.unit * 4
        case .next: Size.unit * 2.5
        case .close: Size.unit * 1.25
        case .under: Size.unit / 2
        case .step: typeSize.isAccessibilitySize ? Size.unit * 2 : 0
        }
    }
}

/// A message, in a block of its own, quiet while it waits its turn.
private struct Message: View {
    @Environment(\.look) private var look
    let sentBy: String?
    let text: String
    let carried: [String]
    let waits: Bool
    let word: String

    var body: some View {
        VStack(alignment: .leading, spacing: Size.unit) {
            if let sentBy {
                Text(sentBy)
                    .font(.sans(Size.small, relativeTo: .footnote, face: .italic))
                    .foregroundStyle(Color(look.tones.note))
            }
            if !text.isEmpty {
                Text(verbatim: text).lineSpacing(Size.unit).textSelection(.enabled)
            }
            ForEach(Array(carried.enumerated()), id: \.offset) { Quiet(said: $1) }
            if !word.isEmpty {
                Text(word).font(.sans(Size.small, relativeTo: .footnote)).foregroundStyle(Color(look.tones.note))
            }
        }
        .font(.sans(Size.text, relativeTo: .body))
        .foregroundStyle(Color(waits ? look.palette.muted : look.palette.foreground))
        .padding(.horizontal, Size.unit * 3.5)
        .padding(.vertical, Size.unit * 2.5)
        .frame(maxWidth: .infinity, alignment: .leading)
        .modifier(InBlock(ground: look.tones.field))
    }
}

private struct Quiet: View {
    @Environment(\.look) private var look
    let said: String

    var body: some View {
        Text(verbatim: said)
            .font(.sans(Size.small, relativeTo: .footnote))
            .foregroundStyle(Color(look.palette.muted))
            .textSelection(.enabled)
    }
}

/// A line among the agent's steps: its icon, what it says, what it acted on in monospace, and
/// after them how it stands where it is not simply done.
private struct Step: View {
    @Environment(\.look) private var look
    @Environment(\.dynamicTypeSize) private var typeSize
    @ScaledMetric(relativeTo: .body) private var icon = Size.icon
    let line: StepLine
    let under: String?
    let stands: Stands

    /// How far in the words of a line start, past its icon, under which what it opens to stands.
    static let words = Size.icon + Size.unit * 2.5

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: Size.unit * 2.5) {
                Icon(name: drawn, color: words)
                    .overlay(alignment: .top) { rail }
                says
                if line.opened {
                    Icon(name: "Unfolded", color: aside, side: Size.small)
                }
                if line.atWork {
                    ThreadMark(mark: .working, ink: ink(tone: .foreground)).scaleEffect(0.8)
                }
                if line.failed {
                    HStack(spacing: Size.unit) {
                        Icon(name: "Failed", color: Color(look.palette.error), side: Size.small)
                        if !line.countsFailed {
                            Text(said.failed).font(.sans(Size.small, relativeTo: .footnote)).fixedSize()
                        }
                    }
                    .foregroundStyle(Color(look.palette.error))
                }
                Spacer(minLength: 0)
            }
            .frame(minHeight: least)
            if let under, !under.isEmpty {
                Text(verbatim: under)
                    .foregroundStyle(Color(look.palette.muted))
                    .lineLimit(2)
                    .multilineTextAlignment(.leading)
                    .padding(.leading, icon + Size.unit * 2.5)
            }
        }
        .font(.sans(Size.step, relativeTo: .subheadline))
        .foregroundStyle(words)
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(.rect)
        .accessibilityElement(children: .combine)
    }

    /// Side by side, and one over the other at the sizes at which a line has no room for both.
    private var says: some View {
        let large = typeSize.isAccessibilitySize
        let set = large ? AnyLayout(VStackLayout(alignment: .leading)) : AnyLayout(HStackLayout(spacing: Size.unit * 2))
        return set {
            if !line.said.isEmpty {
                Text(verbatim: line.said).layoutPriority(1)
            }
            if !line.on.isEmpty {
                Text(verbatim: line.on)
                    .font(.mono(Size.written, relativeTo: .subheadline))
                    .foregroundStyle(line.said.isEmpty ? words : aside)
            }
            if !line.aside.isEmpty {
                Text(verbatim: line.aside).font(.sans(Size.small, relativeTo: .footnote)).foregroundStyle(aside)
            }
        }
        .lineLimit(large ? 3 : 1)
    }

    private var drawn: String {
        switch line.leads {
        case .folded: "Folded"
        case .unfolded: "Unfolded"
        case .thought: "Thought"
        case .command: "Command"
        case .edit: "Edit"
        case .tool: "Tool"
        case .tasks: "Tasks"
        }
    }

    private var words: Color { Color(line.bright ? look.tones.rest : Rgba(color: look.palette.muted, alpha: 1)) }
    private var aside: Color { line.bright ? Color(look.palette.muted) : Color(look.tones.note) }

    private var least: CGFloat {
        if case .step = stands { Size.joined } else { Size.row }
    }

    /// Joins a step to the one before it in its run, between their icons.
    @ViewBuilder private var rail: some View {
        if case .step(let joined) = stands, joined {
            let long = least - Size.icon - Size.unit * 2
            Color(look.tones.edge).frame(width: Size.hairline, height: long).offset(y: -long - Size.unit)
        }
    }
}

/// What a step was given and what it gave back, as it was written, in a well under its line.
private struct Whole: View {
    @Environment(\.look) private var look
    let given: [Given]
    let gave: String
    let failed: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: Size.unit / 2) {
            ForEach(Array(given.enumerated()), id: \.offset) { _, line in
                Text(
                    "\(Text(verbatim: line.muted).foregroundStyle(Color(look.palette.muted)))\(Text(verbatim: line.rest))"
                )
                .foregroundStyle(Color(look.palette.foreground))
            }
            if !gave.isEmpty {
                Text(verbatim: gave).foregroundStyle(Color(failed ? look.palette.error : look.palette.muted))
            }
        }
        .font(.mono(Size.written, relativeTo: .subheadline))
        .lineSpacing(Size.unit / 2)
        .textSelection(.enabled)
        .padding(.horizontal, Size.unit * 3)
        .padding(.vertical, Size.unit * 2)
        .frame(maxWidth: .infinity, alignment: .leading)
        .modifier(InBlock(ground: look.tones.well))
        .padding(.bottom, Size.unit * 2)
    }
}

/// The agent's list of its work, each thing with a mark of how it stands.
private struct Tasks: View {
    @Environment(\.look) private var look
    let tasks: [ListedTask]

    var body: some View {
        VStack(alignment: .leading, spacing: Size.unit * 1.5) {
            ForEach(Array(tasks.enumerated()), id: \.offset) { _, task in
                HStack(alignment: .top, spacing: Size.unit * 2) {
                    Icon(name: mark(task.state), color: look.color(task.mark), side: Size.small + 2)
                    Text(verbatim: task.text).foregroundStyle(look.color(task.words))
                }
                .accessibilityElement(children: .combine)
            }
        }
        .font(.sans(Size.step, relativeTo: .subheadline))
        .padding(.bottom, Size.unit * 2)
    }

    private func mark(_ state: TodoState) -> String {
        switch state {
        case .done: "Check"
        case .inProgress: "Doing"
        case .pending: "Ring"
        }
    }
}

/// What the thread says of itself between its messages, led where it tells of something gone wrong by an icon, so that
/// the color alone never tells it.
private struct Told: View {
    @Environment(\.look) private var look
    let said: String
    let tells: Tells

    var body: some View {
        HStack(alignment: .top, spacing: Size.unit * 2) {
            switch tells {
            case .warning: Icon(name: "Blocked", color: Color(look.palette.warning))
            case .failure: Icon(name: "Failed", color: Color(look.palette.error))
            case .quiet, .quieter: EmptyView()
            }
            Text(verbatim: said).foregroundStyle(ink).textSelection(.enabled)
        }
        .font(.sans(Size.step, relativeTo: .subheadline))
        .accessibilityElement(children: .combine)
    }

    private var ink: Color {
        switch tells {
        case .quiet: Color(look.palette.muted)
        case .quieter: Color(look.tones.note)
        case .warning, .failure: Color(look.tones.rest)
        }
    }
}

/// What the agent asked, or asks, and how that stands or came out, with what it held or what was answered under it.
private struct Asked: View {
    @Environment(\.look) private var look
    let mark: String
    let text: String
    let after: String
    let asks: Bool
    let held: [String]

    var body: some View {
        HStack(alignment: .top, spacing: Size.unit * 2) {
            Icon(name: "Asking", color: asks ? Color(look.palette.warning) : Color(look.tones.note))
            VStack(alignment: .leading, spacing: Size.unit) {
                Text(
                    """
                    \(Text(verbatim: mark.isEmpty ? "" : mark + " ").foregroundStyle(Color(look.palette.muted)))\
                    \(Text(verbatim: text).foregroundStyle(Color(asks ? look.palette.foreground : look.palette.muted)))\
                    \(Text(verbatim: after.isEmpty ? "" : " · " + after).foregroundStyle(Color(look.tones.note)))
                    """)
                ForEach(Array(held.enumerated()), id: \.offset) { Quiet(said: $1) }
            }
        }
        .font(.sans(Size.step, relativeTo: .subheadline))
        .accessibilityElement(children: .combine)
    }
}

/// A task the agent delegated, whose thread a tap opens where it is known.
private struct Delegated: View {
    @Environment(\.look) private var look
    let card: Card
    let open: (ThreadAt) -> Void

    var body: some View {
        Button {
            if let thread = card.opens { open(thread) }
        } label: {
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: Size.unit * 2) {
                    ThreadMark(mark: card.mark, ink: ink(tone: card.markTone))
                    Text(verbatim: card.name)
                        .font(.sans(Size.step, relativeTo: .subheadline, face: .emphasis))
                        .foregroundStyle(Color(look.palette.foreground))
                        .lineLimit(1)
                    Spacer(minLength: 0)
                    if card.opens != nil {
                        Icon(name: "Folded", color: Color(look.tones.note), side: Size.small)
                    }
                }
                .padding(.horizontal, Size.unit * 3)
                .frame(minHeight: Size.row)
                .overlay(alignment: .bottom) { Color(look.tones.line).frame(height: Size.hairline) }
                VStack(alignment: .leading, spacing: Size.unit) {
                    Text(verbatim: card.standing).monospacedDigit()
                    Text(verbatim: card.runsOn)
                    if !card.detail.isEmpty {
                        Text(verbatim: card.detail)
                            .font(.sans(Size.step, relativeTo: .subheadline))
                            .foregroundStyle(Color(look.palette.muted))
                            .multilineTextAlignment(.leading)
                    }
                }
                .font(.sans(Size.small, relativeTo: .footnote))
                .foregroundStyle(Color(look.tones.note))
                .padding(.horizontal, Size.unit * 3)
                .padding(.vertical, Size.unit * 2)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .modifier(InBlock(ground: look.tones.pane))
            .contentShape(.rect)
            .accessibilityElement(children: .combine)
        }
        .buttonStyle(.plain)
        .disabled(card.opens == nil)
    }
}

/// One block of a reply's Markdown, or quiet, of a thought's.
private struct Reads: View {
    @Environment(\.look) private var look
    let block: Block
    let quiet: Bool
    let copies: Bool

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Size.unit * 2) {
            if block.depth > 0 {
                marker.frame(minWidth: Size.unit * 4, alignment: .trailing)
            }
            shows
        }
        .padding(.leading, CGFloat(max(block.depth, 1) - 1) * Size.unit * 5)
        .padding(.leading, CGFloat(block.quoted) * Size.unit * 3.5)
        .overlay(alignment: .leading) {
            HStack(spacing: Size.unit * 3.5 - 2) {
                ForEach(0..<Int(block.quoted), id: \.self) { _ in Color(look.tones.edge).frame(width: 2) }
            }
        }
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder private var marker: some View {
        let ink = Color(look.tones.note)
        switch block.marker {
        case .bullet: Text(verbatim: "•").foregroundStyle(ink).accessibilityHidden(true)
        case .number(let number): Text(verbatim: number).monospacedDigit().foregroundStyle(ink)
        case .task(let done):
            Icon(name: done ? "Ticked" : "Unticked", color: ink, side: Size.text)
                .alignmentGuide(.firstTextBaseline) { $0.height * 0.85 }
        case nil: Color.clear.frame(width: 1, height: 1)
        }
    }

    @ViewBuilder private var shows: some View {
        switch block.shows {
        case .text(let spans):
            text(spans, at: quiet ? Size.step : Size.text).lineSpacing(Size.unit)
        case .heading(let level, let spans):
            text(spans, at: quiet ? Size.step : Size.heading(level), face: .strong)
                .padding(.top, Size.unit)
                .accessibilityAddTraits(.isHeader)
        case .code(let language, let code):
            Code(language: language, code: code, copies: copies)
        case .table(let columns, let head, let rows):
            TableOf(columns: columns, head: head, rows: rows) { text($0, at: Size.step, face: $1) }
        case .rule:
            Color(look.tones.line).frame(height: Size.hairline).padding(.vertical, Size.unit * 2)
        }
    }

    private func text(_ spans: [Span], at size: CGFloat, face: SansFace = .regular) -> some View {
        Text(spans.reduce(into: AttributedString()) { $0 += written($1, at: size, face: face) })
            .foregroundStyle(Color(quiet || block.quoted > 0 ? look.palette.muted : look.palette.foreground))
            .textSelection(.enabled)
    }

    private func written(_ span: Span, at size: CGFloat, face: SansFace) -> AttributedString {
        var said = AttributedString(span.text)
        let weight: SansFace = span.strong ? .strong : face
        if span.code {
            var font = Font.mono(size - 2, relativeTo: .body)
            if weight == .strong { font = font.bold() }
            said.font = span.slanted ? font.italic() : font
            said.backgroundColor = Color(look.tones.chosen)
        } else {
            let italic: SansFace = weight == .strong ? .strongItalic : .italic
            said.font = Font.sans(size, relativeTo: .body, face: span.slanted ? italic : weight)
        }
        if span.struck { said.strikethroughStyle = .single }
        if let link = span.link.flatMap(URL.init(string:)) {
            said.link = link
            said.foregroundColor = Color(look.palette.accent)
            said.underlineStyle = .single
        }
        return said
    }
}

/// Code, as a card whose head names its language and copies it, which scrolls sideways where its lines are long.
private struct Code: View {
    @Environment(\.look) private var look
    @State private var copied = false
    let language: String
    let code: String
    let copies: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(verbatim: language)
                Spacer()
                if copies {
                    Button {
                        UIPasteboard.general.string = code
                        copied = true
                    } label: {
                        HStack(spacing: Size.unit * 1.5) {
                            Icon(name: copied ? "Check" : "Copy", color: Color(look.palette.muted), side: Size.small)
                            Text(copied ? said.copied : said.copy)
                        }
                        .frame(minHeight: Size.joined)
                        .contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                }
            }
            .font(.sans(Size.small, relativeTo: .footnote))
            .foregroundStyle(Color(look.palette.muted))
            .padding(.horizontal, Size.unit * 3)
            .frame(minHeight: Size.joined)
            .overlay(alignment: .bottom) { Color(look.tones.line).frame(height: Size.hairline) }
            ScrollView(.horizontal) {
                Text(verbatim: code)
                    .font(.mono(Size.written, relativeTo: .body))
                    .lineSpacing(Size.unit)
                    .foregroundStyle(Color(look.palette.foreground))
                    .textSelection(.enabled)
                    .fixedSize()
                    .padding(Size.unit * 3)
            }
            .scrollIndicators(.hidden)
            .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        }
        .modifier(InBlock(ground: look.tones.well))
    }
}

/// A table, which scrolls sideways where it is wider than the page.
private struct TableOf<Words: View>: View {
    @Environment(\.look) private var look
    let columns: [Side]
    let head: [Cell]
    let rows: [Cells]
    let words: ([Span], SansFace) -> Words

    var body: some View {
        ScrollView(.horizontal) {
            Grid(alignment: .topLeading, horizontalSpacing: 0, verticalSpacing: 0) {
                row(head, on: look.tones.hover, face: .emphasis)
                ForEach(Array(rows.enumerated()), id: \.offset) { _, cells in
                    Color(look.tones.line).frame(height: Size.hairline).gridCellUnsizedAxes(.horizontal)
                    row(cells.cells, on: look.tones.pane)
                }
            }
            .fixedSize()
            .modifier(InBlock(ground: look.tones.pane))
        }
        .scrollIndicators(.hidden)
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
    }

    private func row(_ cells: [Cell], on ground: Rgba, face: SansFace = .regular) -> some View {
        GridRow {
            ForEach(Array(cells.enumerated()), id: \.offset) { at, cell in
                words(cell.spans, face)
                    .frame(maxWidth: widest, alignment: side(at))
                    .padding(.horizontal, Size.unit * 3)
                    .padding(.vertical, Size.unit * 1.5)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: side(at))
                    .background { Rectangle().fill(Color(ground)) }
            }
        }
    }

    /// The widest a column is before its words wrap.
    private let widest: CGFloat = 240

    private func side(_ at: Int) -> Alignment {
        switch at < columns.count ? columns[at] : .leading {
        case .leading: .topLeading
        case .middle: .top
        case .trailing: .topTrailing
        }
    }
}
