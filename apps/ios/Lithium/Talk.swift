import SwiftUI

/// A thread's conversation: who and where it is at its head, what has been said, which follows the thread live, and at
/// its foot what the agent is doing, what it asks where it asks something, and the message box.
///
/// Every row is there from the start, so scrolling back never inserts rows above what the reader sees.
struct Talk: View {
    @Environment(\.look) private var look
    @Bindable var showing: Showing
    /// Where the conversation's room ends on the screen, and where what stands over its foot begins.
    @State private var ends: CGFloat = 0
    @State private var footed: CGFloat = 0
    /// The part of a point by which the conversation's room is higher than whole points, as larger text in the head can
    /// leave it. iOS 27 loses the end as a reply grows where what scrolls has such a height.
    @State private var spare: CGFloat = 0
    /// The steps of the workflow it runs are listed.
    @State private var listed = false
    /// How much of the conversation's room its foot covers, and the keyboard with it.
    private var covered: CGFloat { max(0, ends - footed) }
    /// On iOS 26 the list can animate scrolling to a taller last row, but clamps its offset as soon as that row
    /// shrinks. Give new cover to the row first, then move that space outside the list so it can grow back smoothly.
    @State private var reserved: CGFloat = 0
    private var below: CGFloat { min(reserved, covered) }

    var body: some View {
        VStack(spacing: 0) {
            head
            PageStanding(away: showing.around?.away)
            ZStack(alignment: .bottom) {
                Group {
                    if let said = showing.around?.said {
                        Note(lines: [said], working: showing.around?.opening == true)
                            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                            .padding(.top, Size.unit * 2)
                    } else {
                        conversation.padding(.top, spare)
                    }
                }
                .onGeometryChange(for: CGFloat.self) {
                    $0.frame(in: .global).maxY
                } action: {
                    ends = $0
                }
                .onGeometryChange(for: CGFloat.self) {
                    $0.size.height.truncatingRemainder(dividingBy: 1)
                } action: {
                    spare = $0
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
        return Head(title: around?.title ?? "", titled: around?.titled != false, on: around?.on ?? "") {
            if let stands = around?.stands {
                ThreadMark(mark: stands.mark, ink: stands.ink)
                    .accessibilityElement()
                    .accessibilityLabel(stands.word)
            }
        }
    }

    @ViewBuilder private var conversation: some View {
        if #available(iOS 27, *) {
            stack.overlay(alignment: .bottomTrailing) { toEnd(covered: covered) }
        } else {
            GeometryReader { room in
                list
                    .overlay(alignment: .bottomTrailing) { toEnd(covered: covered - below) }
                    .contentMargins(.bottom, covered - below, for: .scrollIndicators)
                    .frame(height: max(0, room.size.height - below))
            }
        }
    }

    @ViewBuilder private func toEnd(covered: CGFloat) -> some View {
        // At the largest text sizes the foot can leave the conversation no room, and the button none.
        if !showing.atEnd, showing.viewport.height - covered > Size.row * 2 {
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

    private var stack: some View {
        ScrollView {
            VStack(spacing: 0) {
                LazyVStack(alignment: .leading, spacing: 0) {
                    Color.clear.frame(height: Size.unit * 4)
                    rows(showing.lines[..<showing.earlier])
                    last
                }
                .scrollTargetLayout()
            }
            .coordinateSpace(.named("rows"))
        }
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .defaultScrollAnchor(.top, for: .alignment)
        .defaultScrollAnchor(showing.follows ? .bottom : .top, for: .sizeChanges)
        .scrollPosition($showing.position)
        .contentMargins(.bottom, covered, for: .scrollIndicators)
        .onChange(of: covered) { if showing.followsAtRest { showing.followEnd() } }
        .onScrollGeometryChange(for: ScrollGeometry.self) {
            $0
        } action: { _, geometry in
            showing.moved(geometry)
        }
        .onScrollPhaseChange { _, phase, context in
            showing.scroll(phase, at: context.geometry)
        }
    }

    /// On iOS 26, a lazy stack revises its estimate of the older rows' height as the reader scrolls, which can move
    /// the page against their finger. A list keeps the visible rows in place as it measures the others.
    private var list: some View {
        ScrollViewReader { proxy in
            List {
                Group {
                    Section {
                        Color.clear.frame(height: Size.unit * 4)
                        ForEach(showing.lines) { line in row(line) }
                    }
                    // A scroll requested before a fold can run after it. Keep the target at the same index path
                    // or UIKit can try to scroll to a row that no longer exists.
                    Section {
                        Color.clear.frame(height: Size.unit * 4 + covered - below).id(Edge.bottom)
                    }
                }
                .listSectionSeparator(.hidden)
                .listRowInsets(EdgeInsets())
                .listRowSeparator(.hidden)
                .listRowBackground(Color.clear)
            }
            .listStyle(.plain)
            .listSectionSpacing(0)
            .listRowSpacing(0)
            .scrollContentBackground(.hidden)
            .environment(\.defaultMinListRowHeight, 0)
            .onChange(of: covered) {
                if showing.followsAtRest { proxy.scrollTo(Edge.bottom, anchor: .bottom) }
                reserved = covered
            }
            .onChange(of: showing.follows ? showing.lines.last?.row : nil, initial: true) { _, last in
                if last != nil { proxy.scrollTo(Edge.bottom, anchor: .bottom) }
            }
            .onGeometryChange(for: CGFloat.self) {
                $0.size.height
            } action: { before, now in
                // During opening the list briefly has no height. A pending scroll from that layout can undo
                // the first tap on the status bar.
                guard now > 0, now < before else { return }
                // The list still scrolls in its old bounds until the new height has been laid out.
                Task { @MainActor in
                    if showing.followsAtRest { proxy.scrollTo(Edge.bottom, anchor: .bottom) }
                }
            }
            .onScrollGeometryChange(for: ScrollGeometry.self) {
                $0
            } action: { before, now in
                let gap = now.contentSize.height + now.contentInsets.bottom - now.visibleRect.maxY
                // While measuring a tall last row, the list can move toward the end and still fall short.
                // Scrolling toward the top can also change the estimate. Leave that scroll alone.
                let taller = now.contentSize.height > before.contentSize.height
                let smaller = now.containerSize.height < before.containerSize.height
                if showing.followsAtRest, gap > 0, now.contentOffset.y >= before.contentOffset.y, taller || smaller {
                    proxy.scrollTo(Edge.bottom, anchor: .bottom)
                } else {
                    showing.moved(now)
                }
            }
            .onScrollPhaseChange { _, phase, context in
                showing.scroll(phase, at: context.geometry)
            }
        }
    }

    /// The last rows, laid out as one that fills the page, with the room that what stands over the foot takes. The lazy
    /// stack guesses how high the rows out of sight are from those it has laid out. Among rows of uneven height, going to
    /// the end lays out others, which moves the end again, until SwiftUI leaves the page where no row is.
    private var last: some View {
        VStack(alignment: .leading, spacing: 0) {
            rows(showing.lines[showing.earlier...])
            Color.clear.frame(height: Size.unit * 4 + covered)
        }
        .scrollTargetLayout()
    }

    private func row(_ line: Showing.Line) -> some View {
        Drawn(row: line.row, first: line.id == showing.lines.first?.id, showing: showing)
            .padding(.horizontal, Size.reading)
    }

    private func rows(_ lines: ArraySlice<Showing.Line>) -> some View {
        ForEach(lines) { line in
            row(line)
                .onGeometryChange(for: CGRect.self) {
                    $0.frame(in: .named("rows"))
                } action: {
                    showing.stands(line.id, at: $0)
                }
                .onDisappear { showing.gone(line.id) }
        }
    }

    /// The line of what the agent is doing keeps its room where it has nothing to say, so that nothing moves as it does.
    private var foot: some View {
        VStack(alignment: .leading, spacing: 0) {
            if listed, let steps = showing.around?.steps {
                // What asks, and the message box, take the room they need before the steps do.
                InRoom(atMost: 172) {
                    Tasks(tasks: steps.tasks)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.top, Size.unit * 3)
                }
                .layoutPriority(-1)
            }
            Activity(
                doing: showing.around?.activity, steps: showing.around?.steps, listed: $listed,
                stops: showing.draft?.box?.stop, stop: showing.stop,
                resumes: showing.draft?.box?.resume, resume: showing.resume
            )
            .layoutPriority(1)
            if showing.around?.writes == true, let draft = showing.draft {
                if let asks = showing.asks, let request = asks.request, let asked = request.asked {
                    Answering(asks: asks, request: request, asked: asked).id(request.number)
                } else {
                    if let asks = showing.asks, let request = asks.request {
                        InRoom { Waits(request: request) { asks.review() } }.padding(.bottom, Size.unit * 2)
                    }
                    Writing(draft: draft) { showing.send(queued: $0) }
                        .padding(.bottom, Size.unit * 2)
                        .layoutPriority(1)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, Size.reading)
        .overlay(alignment: .top) { Color(look.tones.line).frame(height: Size.hairline) }
    }
}

/// What the agent is doing: its mark, in words where the mark does not say it, and how long the turn has run. What stops
/// it stands at the end of the line, where it is in reach whatever the message box holds.
///
/// Of a workflow the line says the step at hand, or the one its run failed in, and a tap anywhere on it but on the button
/// at its end lists every step over it, so that the line stays under the finger that shuts them again. What takes a
/// failed run up again stands where what stops it stood.
private struct Activity: View {
    @Environment(\.look) private var look
    @Environment(\.dynamicTypeSize) private var typeSize
    let doing: Doing?
    let steps: Steps?
    @Binding var listed: Bool
    /// What the button that stops it says, where it can be stopped.
    let stops: String?
    let stop: () -> Void
    /// What the button that takes its failed run up again says, where it can be.
    let resumes: String?
    let resume: () -> Void

    private var failed: ListedTask? { steps?.tasks.first { $0.state == .failed } }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let preview = doing?.preview, !preview.isEmpty {
                Text(preview).lineLimit(2).padding(.top, Size.unit * 2)
            }
            HStack(spacing: Size.unit * 2) {
                if steps != nil {
                    Button {
                        listed.toggle()
                    } label: {
                        line
                            .padding(.vertical, Size.unit)
                            .frame(maxWidth: .infinity, minHeight: Size.row, alignment: .leading)
                            .contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                } else {
                    line
                    Spacer(minLength: 0)
                }
                if let stops {
                    Press(word: stops, icon: "Stop", tint: Color(look.palette.error), look: .outlined, does: stop)
                        .padding(.vertical, Size.unit)
                } else if let resumes {
                    // Longer than the word that stops it, it gives its icon's room to the step at the largest text sizes.
                    Press(
                        word: resumes, icon: typeSize.isAccessibilitySize ? nil : "Resume", look: .outlined,
                        does: resume
                    )
                    .padding(.vertical, Size.unit)
                }
            }
            .frame(minHeight: Size.row)
        }
        .font(.sans(Size.step, relativeTo: .subheadline))
        .foregroundStyle(Color(look.palette.muted))
    }

    private var line: some View {
        HStack(spacing: Size.unit * 2) {
            // At the largest text sizes the count and the step need its room, and the page's head has the mark.
            if steps != nil, typeSize.isAccessibilitySize {
                EmptyView()
            } else if let failed {
                Icon(name: "Failed", color: look.color(failed.mark))
            } else if let doing {
                ThreadMark(mark: doing.mark, ink: doing.ink)
            } else if steps != nil {
                Icon(name: "Tasks", color: Color(look.palette.muted))
            }
            if let steps {
                words(steps.line)
            } else if let doing {
                if !doing.said.isEmpty {
                    Text(doing.said).lineLimit(1)
                }
                time(after: !doing.said.isEmpty)
            }
        }
        .accessibilityElement(children: .combine)
    }

    /// At the largest text sizes the count and the step stand one over the other, and are all the line has room for. What
    /// asks needs the step's room there, and a question says the step itself.
    @ViewBuilder private func words(_ line: StepLine) -> some View {
        if typeSize.isAccessibilitySize {
            VStack(alignment: .leading, spacing: 0) {
                Text(verbatim: line.said)
                if let failed {
                    HStack(spacing: Size.unit * 2) {
                        Icon(name: "Failed", color: look.color(failed.mark), side: Size.small)
                        Text(verbatim: failed.text).foregroundStyle(look.color(failed.words))
                    }
                } else if !line.aside.isEmpty, doing?.mark != .asking {
                    Text(verbatim: line.aside)
                }
            }
            .lineLimit(1)
            .minimumScaleFactor(0.6)
        } else {
            Text(verbatim: line.said).lineLimit(1).layoutPriority(1)
            if !line.aside.isEmpty {
                Text(verbatim: line.aside)
                    .foregroundStyle(look.color(failed?.words ?? .muted))
                    .lineLimit(1)
            }
            time(after: true)
            if listed {
                Icon(name: "Unfolded", color: Color(look.palette.muted), side: Size.small)
            }
        }
    }

    /// How long the turn has run, set apart from what it stands after.
    @ViewBuilder private func time(after: Bool) -> some View {
        if let time = doing?.time, !time.isEmpty {
            if after {
                Text(verbatim: "·").foregroundStyle(Color(look.tones.note))
            }
            Text(time).monospacedDigit().lineLimit(1).fixedSize().foregroundStyle(Color(look.tones.note))
        }
    }
}

/// How the links a page relies on stand, where either is down: the phone's own link to its paired machine first, and
/// otherwise the link to the page's machine where that is another.
struct PageStanding: View {
    @Environment(Phone.self) private var phone
    let away: Away?

    var body: some View {
        if let page = phone.page, page.connection.said {
            LinkStanding(connection: page.connection).padding(.top, Size.unit * 3)
        } else if let away {
            AwayStanding(away: away).padding(.top, Size.unit * 3)
        }
    }
}

/// How the link to a page's own machine stands, where that is another than the phone is paired with and it is down.
private struct AwayStanding: View {
    @Environment(\.look) private var look
    let away: Away

    var body: some View {
        VStack(alignment: .leading, spacing: Size.unit * 2) {
            Tag(said: away.word)
            if let said = away.said {
                Text(said)
                    .font(.sans(Size.small, relativeTo: .footnote))
                    .foregroundStyle(Color(look.palette.muted))
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(Size.unit * 4)
        .frame(maxWidth: .infinity, alignment: .leading)
        .modifier(InBlock(ground: look.tones.field))
        .padding(.horizontal, Size.reading)
    }
}
