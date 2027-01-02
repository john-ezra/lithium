import SwiftUI

/// The line that says what an agent asks, or what waits for an answer, over the message box. A tap on it reviews the
/// request, which then stands in the box's place; where nothing can be answered from here, the line says why instead.
struct Waits: View {
    @Environment(\.look) private var look
    @Environment(\.dynamicTypeSize) private var typeSize
    let request: Request
    let review: () -> Void

    var body: some View {
        if let word = request.review {
            Button(action: review) { line(word) }.buttonStyle(.plain)
        } else {
            line(request.instead ?? "").accessibilityElement(children: .combine)
        }
    }

    private func line(_ aside: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: Size.unit * 2) {
            AskingMark().alignmentGuide(.firstTextBaseline) { $0.height * 0.8 }
            // At the largest text sizes what waits needs the width.
            let beside = AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: Size.unit * 2))
            let below = AnyLayout(VStackLayout(alignment: .leading, spacing: Size.unit / 2))
            (typeSize.isAccessibilitySize ? below : beside) {
                Text(request.waits)
                    .font(.sans(Size.step, relativeTo: .subheadline))
                    .foregroundStyle(Color(look.palette.foreground))
                    .lineLimit(3)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Text(aside)
                    .font(.sans(Size.small, relativeTo: .footnote))
                    .foregroundStyle(Color(look.palette.muted))
            }
        }
        .padding(Size.unit * 3)
        .frame(minHeight: Size.row)
        .modifier(Surface())
        .contentShape(.rect(cornerRadius: Round.pane))
    }
}

/// The request under review, in the message box's place: what it asks, and under that its answers, which stay in sight
/// however long what it asks is.
///
/// Every tap names the request it is drawn for. The whole is another view for another request, so that a finger already
/// down on this one touches nothing of the next.
struct Answering: View {
    @Environment(\.look) private var look
    @Environment(\.dynamicTypeSize) private var typeSize
    /// How far in the answers stand, under what is asked and not under its mark.
    @ScaledMetric(relativeTo: .body) private var under = Size.icon + Size.unit * 2
    let asks: Asks
    let request: Request
    let asked: RequestAsks

    var body: some View {
        VStack(alignment: .leading, spacing: Size.unit * 3) {
            HStack(alignment: .top, spacing: Size.unit * 2) {
                AskingMark()
                InRoom(atMost: 380) { said(of: asked).frame(maxWidth: .infinity, alignment: .leading) }
                Button {
                    asks.leave()
                } label: {
                    Icon(name: "Close", color: Color(look.palette.muted)).contentShape(.rect.inset(by: -Size.unit * 3))
                }
                .buttonStyle(.plain)
                .accessibilityLabel(Lithium.said.close)
            }
            if answered {
                answers.padding(.leading, typeSize.isAccessibilitySize ? 0 : under).layoutPriority(1)
            }
        }
        .padding(Size.unit * 3)
        .modifier(Surface())
        .padding(.bottom, Size.unit * 2)
    }

    /// Whether anything stands under what it asks: a question alone is answered by its rows.
    private var answered: Bool {
        if case .question(_, _, _, _, _, _, nil) = asked { request.writes != nil } else { true }
    }

    private func tap(_ tap: Tap) {
        asks.tap(request.number, tap)
    }

    @ViewBuilder private func said(of asked: RequestAsks) -> some View {
        switch asked {
        case .approval(let text, _, let status, let retry, _):
            VStack(alignment: .leading, spacing: Size.unit * 2) {
                Title(text: text, face: .emphasis)
                if !asks.details.isEmpty {
                    Details(texts: asks.details)
                }
                if let status {
                    HStack(spacing: Size.unit * 3) {
                        Aside(text: status)
                        if let retry {
                            Press(word: retry, look: .outlined) { asks.readDetails() }
                        }
                    }
                }
            }
        case .question(let heading, let tabs, let tab, let text, let several, let rows, _):
            VStack(alignment: .leading, spacing: Size.unit * 2) {
                if !heading.isEmpty {
                    Aside(text: heading)
                }
                if !tabs.isEmpty {
                    Tabs(tabs: tabs, at: tab) { tap(.tab(tab: tab, to: $0)) }
                }
                Title(text: text, face: .regular)
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(rows.enumerated()), id: \.offset) { at, row in
                        if !(row.own && request.writes != nil) {
                            Button {
                                tap(.row(tab: tab, row: UInt32(at)))
                            } label: {
                                Answer(row: row, several: several)
                            }
                            .buttonStyle(.plain)
                            .accessibilityAddTraits(row.chosen ? .isSelected : [])
                        }
                    }
                }
            }
        case .answers(let heading, let tabs, let tab, let given, _):
            VStack(alignment: .leading, spacing: Size.unit * 2) {
                if !heading.isEmpty {
                    Aside(text: heading)
                }
                Tabs(tabs: tabs, at: tab) { tap(.tab(tab: tab, to: $0)) }
                ForEach(Array(given.enumerated()), id: \.offset) { _, given in
                    let beside = AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: Size.unit * 2))
                    let below = AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
                    (typeSize.isAccessibilitySize ? below : beside) {
                        Text("\(given.name):").foregroundStyle(Color(look.tones.note))
                        Text(given.answer).foregroundStyle(
                            Color(given.missing ? look.palette.warning : look.palette.foreground))
                    }
                    .font(.sans(Size.step, relativeTo: .subheadline))
                    .accessibilityElement(children: .combine)
                }
            }
        }
    }

    @ViewBuilder private var answers: some View {
        if let writes = request.writes {
            VStack(alignment: .leading, spacing: Size.unit * 2) {
                Line(asks: asks, placeholder: writes.placeholder)
                Flowing(spacing: Size.unit * 2) {
                    Choose(word: writes.give, look: writes.gives ? .filled : .off) { tap(.give) }
                    Choose(word: writes.back, look: .outlined) { tap(.back) }
                }
            }
        } else {
            Flowing(spacing: Size.unit * 2) {
                switch asked {
                case .approval(_, _, _, _, let offers):
                    ForEach(offers, id: \.word) { offer in
                        Choose(word: offer.word, look: .outlined) { tap(.decide(decision: offer.decision)) }
                    }
                case .question(_, _, let tab, _, _, _, let next):
                    if let next {
                        Choose(word: next, look: .outlined) { tap(.tab(tab: tab, to: tab + 1)) }
                    }
                case .answers(_, _, _, _, let submit):
                    Choose(word: submit, look: .filled) { tap(.submit) }
                }
            }
        }
    }
}

/// The mark of a request, in the warning.
private struct AskingMark: View {
    @Environment(\.look) private var look

    var body: some View { Icon(name: "Asking", color: Color(look.palette.warning)) }
}

/// What a request stands on: the message box's own ground, with its edge in the warning.
private struct Surface: ViewModifier {
    @Environment(\.look) private var look

    func body(content: Content) -> some View {
        content
            .background(Color(look.tones.messageBox), in: .rect(cornerRadius: Round.pane))
            .overlay {
                RoundedRectangle(cornerRadius: Round.pane)
                    .strokeBorder(Color(look.palette.warning), lineWidth: Size.hairline)
            }
    }
}

private struct Title: View {
    @Environment(\.look) private var look
    let text: String
    let face: SansFace

    var body: some View {
        Text(verbatim: text)
            .font(.sans(Size.text, relativeTo: .body, face: face))
            .foregroundStyle(Color(look.palette.foreground))
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityAddTraits(.isHeader)
    }
}

private struct Aside: View {
    @Environment(\.look) private var look
    let text: String

    var body: some View {
        Text(text)
            .font(.sans(Size.small, relativeTo: .footnote))
            .foregroundStyle(Color(look.tones.note))
    }
}

/// What an approval would run with, as it was written, in a well. Laid out by the line, since it can be long.
private struct Details: View {
    @Environment(\.look) private var look
    let texts: [String]

    var body: some View {
        let lines = texts.flatMap { $0.split(separator: "\n", omittingEmptySubsequences: false) }
        LazyVStack(alignment: .leading, spacing: Size.unit / 2) {
            ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                Text(verbatim: line.isEmpty ? " " : String(line)).fixedSize(horizontal: false, vertical: true)
            }
        }
        .font(.mono(Size.written, relativeTo: .footnote))
        .foregroundStyle(Color(look.palette.muted))
        .padding(.horizontal, Size.unit * 3)
        .padding(.vertical, Size.unit * 2)
        .frame(maxWidth: .infinity, alignment: .leading)
        .modifier(InBlock(ground: look.tones.well))
    }
}

/// The questions of a call, the answered ticked and the one shown set apart, and after them the review of them all.
private struct Tabs: View {
    @Environment(\.look) private var look
    let tabs: [QuestionTab]
    let at: UInt32
    let go: (UInt32) -> Void

    var body: some View {
        Flowing(spacing: Size.unit * 4) {
            ForEach(Array(tabs.enumerated()), id: \.offset) { index, tab in
                let current = index == Int(at)
                let ink = Color(current ? look.palette.foreground : look.tones.note.color)
                Button {
                    go(UInt32(index))
                } label: {
                    HStack(spacing: Size.unit) {
                        if tab.answered {
                            Icon(name: "Check", color: ink, side: Size.small)
                        }
                        Text(tab.name).foregroundStyle(ink)
                    }
                    .font(.sans(Size.small, relativeTo: .footnote, face: current ? .emphasis : .interface))
                    .frame(minHeight: Size.row)
                    .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(current ? .isSelected : [])
            }
        }
        .padding(.vertical, -Size.unit * 2)
    }
}

/// One answer a question offers, or the user's own: a box ticked or not where it takes several, a check after the one
/// picked where it takes one, and what the agent says of it under its words.
private struct Answer: View {
    @Environment(\.look) private var look
    let row: QuestionRow
    let several: Bool

    var body: some View {
        let ink = Color(row.unwritten ? look.tones.note.color : look.palette.foreground)
        HStack(alignment: .firstTextBaseline, spacing: Size.unit * 2) {
            if several {
                Icon(name: row.chosen ? "Ticked" : "Unticked", color: row.chosen ? ink : Color(look.tones.note))
                    .alignmentGuide(.firstTextBaseline) { $0.height * 0.8 }
            }
            VStack(alignment: .leading, spacing: Size.unit / 2) {
                Text(row.text).font(.sans(Size.text, relativeTo: .body)).foregroundStyle(ink)
                if !row.description.isEmpty {
                    Aside(text: row.description)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if row.chosen, !several {
                Icon(name: "Check", color: ink).alignmentGuide(.firstTextBaseline) { $0.height * 0.8 }
            }
        }
        .padding(.vertical, Size.unit * 2)
        .frame(minHeight: Size.row)
        .contentShape(.rect)
    }
}

/// The line the user writes in, which has the keyboard while it shows.
private struct Line: View {
    @Environment(\.look) private var look
    @FocusState private var keyed: Bool
    let asks: Asks
    let placeholder: String

    var body: some View {
        TextField(
            placeholder, text: Binding(get: { asks.line }, set: { asks.wrote($0) }),
            prompt: Text(placeholder).foregroundStyle(Color(look.tones.note)), axis: .vertical
        )
        .focused($keyed)
        .lineLimit(1...4)
        .font(.sans(Size.text, relativeTo: .body, face: .regular))
        .foregroundStyle(Color(look.palette.foreground))
        .tint(Color(look.palette.accent))
        .padding(.horizontal, Size.unit * 3)
        .padding(.vertical, Size.unit * 2.5)
        .background(Color(look.tones.field), in: .rect(cornerRadius: Round.row))
        .overlay {
            RoundedRectangle(cornerRadius: Round.row).strokeBorder(Color(look.tones.keyed), lineWidth: Size.hairline)
        }
        .onAppear { keyed = true }
    }
}

/// An answer's button, as high as a finger needs, so that no two of them are reached by one touch.
private struct Choose: View {
    let word: String
    let look: Press.Stands
    let does: () -> Void

    var body: some View {
        Press(word: word, look: look, high: Size.row, does: does)
    }
}

/// Its parts one after another, on as many lines as they take.
struct Flowing: Layout {
    let spacing: CGFloat
    let rowSpacing: CGFloat

    init(spacing: CGFloat, rowSpacing: CGFloat? = nil) {
        self.spacing = spacing
        self.rowSpacing = rowSpacing ?? spacing
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let placed = places(of: subviews, in: proposal.width ?? .infinity)
        let wide = placed.map(\.maxX).max() ?? 0
        return CGSize(width: min(wide, proposal.width ?? wide), height: placed.map(\.maxY).max() ?? 0)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for (view, place) in zip(subviews, places(of: subviews, in: proposal.width ?? .infinity)) {
            view.place(
                at: CGPoint(x: bounds.minX + place.minX, y: bounds.minY + place.minY), proposal: .init(place.size))
        }
    }

    private func places(of subviews: Subviews, in width: CGFloat) -> [CGRect] {
        var (x, y, high): (CGFloat, CGFloat, CGFloat) = (0, 0, 0)
        return subviews.map { view in
            let size = view.sizeThatFits(.init(width: width, height: nil))
            if x > 0, x + size.width > width {
                (x, y, high) = (0, y + high + rowSpacing, 0)
            }
            defer { (x, high) = (x + size.width + spacing, max(high, size.height)) }
            return CGRect(origin: CGPoint(x: x, y: y), size: size)
        }
    }
}
