import SwiftUI

/// A thread's conversation: who and where it is at its head, what has been said, which follows the thread live, and at
/// its foot what the agent is doing, what it asks where it asks something, and the message box.
///
/// Every row is there from the start, and only those in sight are laid out. So nothing is ever added above what its
/// reader sees as they scroll up, which SwiftUI would move them for.
///
/// The foot, and the keyboard that lifts it, stand over the conversation, which goes on under them and leaves them room
/// under its last row. Were its room to shrink instead, iOS 26 would work out anew how high the rows out of sight are,
/// and move its reader by as much.
struct Talk: View {
    @Environment(\.look) private var look
    @Environment(\.dismiss) private var dismiss
    @Environment(Phone.self) private var phone
    @Bindable var showing: Showing
    /// Where the conversation's room ends on the screen, and where what stands over its foot begins.
    @State private var ends: CGFloat = 0
    @State private var footed: CGFloat = 0
    /// How much of the conversation's room its foot covers, and the keyboard with it.
    private var covered: CGFloat { max(0, ends - footed) }

    var body: some View {
        VStack(spacing: 0) {
            head
            if let page = phone.page, case .down = page.connection {
                LinkStanding(connection: page.connection).padding(.top, Size.unit * 3)
            } else if let away = showing.around?.away {
                AwayStanding(away: away).padding(.top, Size.unit * 3)
            }
            ZStack(alignment: .bottom) {
                Group {
                    if let said = showing.around?.said {
                        Note(lines: [said], working: showing.around?.opening == true)
                            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                            .padding(.top, Size.unit * 2)
                    } else {
                        conversation
                    }
                }
                .onGeometryChange(for: CGFloat.self) {
                    $0.frame(in: .global).maxY
                } action: {
                    ends = $0
                }
                .ignoresSafeArea(edges: .bottom)
                foot
                    .background(Color(look.tones.pane))
                    .onGeometryChange(for: CGFloat.self) {
                        $0.frame(in: .global).minY
                    } action: {
                        footed = $0
                    }
            }
        }
        // The keyboard follows a finger that drags the conversation down over it, or what is said over the message box.
        .scrollDismissesKeyboard(.interactively)
        // What is read stands on a pane's ground, as on the desktop, and wells are sunk in it.
        .background(Color(look.tones.pane))
        .toolbarVisibility(.hidden, for: .navigationBar)
    }

    private var head: some View {
        let around = showing.around
        return HStack(spacing: Size.unit) {
            Button {
                dismiss()
            } label: {
                Icon(name: "Back", color: Color(look.palette.muted))
                    .frame(minWidth: Size.row, minHeight: Size.row)
                    .contentShape(.rect)
            }
            .accessibilityLabel(said.back)
            VStack(alignment: .leading, spacing: Size.unit / 2) {
                Text(around?.title ?? "")
                    .font(.sans(Size.text, relativeTo: .headline))
                    .fontWeight(.emphasis)
                    .foregroundStyle(Color(around?.titled == false ? look.palette.muted : look.palette.foreground))
                Text(around?.on ?? "")
                    .font(.sans(Size.small, relativeTo: .footnote))
                    .foregroundStyle(Color(look.tones.note))
            }
            .lineLimit(1)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            Spacer(minLength: Size.unit * 2)
            if let stands = around?.stands {
                ThreadMark(mark: stands.mark, ink: stands.ink)
                    .accessibilityElement()
                    .accessibilityLabel(stands.word)
            }
        }
        .padding(.leading, Size.unit)
        .padding(.trailing, Size.reading)
        .padding(.vertical, Size.unit * 1.5)
        .overlay(alignment: .bottom) { Color(look.tones.line).frame(height: Size.hairline) }
    }

    private var conversation: some View {
        ScrollView {
            VStack(spacing: 0) {
                LazyVStack(alignment: .leading, spacing: 0) {
                    // The room over the first row and under the last stands among the rows. As padding about them, iOS 26
                    // scrolls past it in a conversation shorter than the page.
                    Color.clear.frame(height: Size.unit * 4)
                    ForEach(showing.lines) { line in
                        Drawn(row: line.row, first: line.id == showing.lines.first?.id, showing: showing)
                            .padding(.horizontal, Size.reading)
                            .onGeometryChange(for: CGRect.self) {
                                $0.frame(in: .scrollView)
                            } action: {
                                showing.stands(line.id, at: $0)
                            }
                            .onDisappear { showing.gone(line.id) }
                    }
                    Color.clear.frame(height: Size.unit * 4)
                }
                .scrollTargetLayout()
                // Apart from the rows, whose heights SwiftUI guesses as one comes: it would guess this one far too low,
                // and move the conversation by as much.
                Color.clear.frame(height: covered)
            }
        }
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .defaultScrollAnchor(.top, for: .alignment)
        .defaultScrollAnchor(showing.follows ? .bottom : .top, for: .sizeChanges)
        .scrollPosition($showing.position)
        .contentMargins(.bottom, covered, for: .scrollIndicators)
        .onChange(of: covered) { showing.footed() }
        .onScrollGeometryChange(for: Bool.self) {
            $0.contentSize.height + $0.contentInsets.bottom - $0.visibleRect.maxY < Size.row
        } action: { _, end in
            showing.reached(end: end)
        }
        .onScrollPhaseChange { _, now in
            if now == .idle { showing.rested() } else { showing.scrolls() }
        }
        .onGeometryChange(for: CGFloat.self) {
            $0.size.height
        } action: {
            showing.height = $0
        }
        .overlay(alignment: .bottomTrailing) {
            // At the largest text sizes the foot can leave the conversation no room, and the button none.
            if !showing.atEnd, showing.height - covered > Size.row * 2 {
                Button {
                    // At once: on the way through thousands of rows, SwiftUI can measure them without end.
                    showing.followEnd()
                } label: {
                    Icon(name: "ToEnd", color: Color(look.palette.foreground))
                        .frame(width: Size.row, height: Size.row)
                        .background(Color(look.tones.float), in: .circle)
                        .overlay { Circle().strokeBorder(Color(look.tones.line), lineWidth: Size.hairline) }
                }
                .accessibilityLabel(said.toEnd)
                .padding(Size.unit * 3)
                .padding(.bottom, covered)
            }
        }
    }

    /// The line of what the agent is doing keeps its room where it has nothing to say, so that nothing moves as it does.
    private var foot: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let asks = showing.around?.asks {
                InRoom { Asking(asks: asks) }.padding(.top, Size.unit * 2)
            }
            Activity(doing: showing.around?.activity, stops: showing.box?.stop, stop: showing.stop)
                .layoutPriority(1)
            if showing.around?.writes == true {
                Writing(showing: showing).layoutPriority(1)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, Size.reading)
        .overlay(alignment: .top) { Color(look.tones.line).frame(height: Size.hairline) }
    }
}

/// What waits for an answer, and where it is answered.
private struct Asking: View {
    @Environment(\.look) private var look
    let asks: Asks

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Size.unit * 2) {
            Icon(name: "Asking", color: Color(look.palette.warning)).alignmentGuide(.firstTextBaseline) {
                $0.height * 0.8
            }
            VStack(alignment: .leading, spacing: Size.unit / 2) {
                Text(asks.said)
                    .font(.sans(Size.step, relativeTo: .subheadline))
                    .foregroundStyle(Color(look.palette.foreground))
                    .lineLimit(3)
                Text(asks.how)
                    .font(.sans(Size.small, relativeTo: .footnote))
                    .foregroundStyle(Color(look.palette.muted))
            }
        }
        .padding(Size.unit * 3)
        .frame(maxWidth: .infinity, alignment: .leading)
        .modifier(InBlock(ground: look.tones.field, edge: Color(look.palette.warning)))
        .accessibilityElement(children: .combine)
    }
}

/// What the agent is doing: its mark, in words where the mark does not say it, and how long the turn has run. What stops
/// it stands at the end of the line, where it is in reach whatever the message box holds.
private struct Activity: View {
    @Environment(\.look) private var look
    let doing: Doing?
    /// What the button that stops it says, where it can be stopped.
    let stops: String?
    let stop: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let preview = doing?.preview, !preview.isEmpty {
                Text(preview).lineLimit(2).padding(.top, Size.unit * 2)
            }
            HStack(spacing: Size.unit * 2) {
                HStack(spacing: Size.unit * 2) {
                    if let doing {
                        ThreadMark(mark: doing.mark, ink: doing.ink)
                        if !doing.said.isEmpty {
                            Text(doing.said).lineLimit(1)
                        }
                        if !doing.said.isEmpty, !doing.time.isEmpty {
                            Text(verbatim: "·").foregroundStyle(Color(look.tones.note))
                        }
                        if !doing.time.isEmpty {
                            Text(doing.time).monospacedDigit().lineLimit(1).fixedSize().foregroundStyle(
                                Color(look.tones.note))
                        }
                    }
                }
                .accessibilityElement(children: .combine)
                Spacer(minLength: 0)
                if let stops {
                    Press(word: stops, icon: "Stop", tint: Color(look.palette.error), look: .outlined, does: stop)
                }
            }
            .padding(.vertical, stops == nil ? 0 : Size.unit)
            .frame(minHeight: Size.row)
        }
        .font(.sans(Size.step, relativeTo: .subheadline))
        .foregroundStyle(Color(look.palette.muted))
    }
}

/// How the link to the thread's own machine stands, where that is another than the phone is paired with and it is down.
private struct AwayStanding: View {
    @Environment(\.look) private var look
    let away: Away

    var body: some View {
        VStack(alignment: .leading, spacing: Size.unit * 2) {
            Tag(said: away.word)
            Text(away.said)
                .font(.sans(Size.small, relativeTo: .footnote))
                .foregroundStyle(Color(look.palette.muted))
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(Size.unit * 4)
        .frame(maxWidth: .infinity, alignment: .leading)
        .modifier(InBlock(ground: look.tones.field))
        .padding(.horizontal, Size.reading)
    }
}
