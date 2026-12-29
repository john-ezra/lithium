import SwiftUI
import UIKit

/// A thread's conversation: who and where it is at its head, what has been said, which follows the thread live, and at
/// its foot what the agent is doing, and what it asks where it asks something.
///
/// Every row is there from the start, and only those in sight are laid out. So nothing is ever added above what its
/// reader sees as they scroll up, which SwiftUI would move them for.
struct Talk: View {
    @Environment(\.look) private var look
    @Environment(\.dismiss) private var dismiss
    @Environment(Phone.self) private var phone
    @Bindable var showing: Showing

    var body: some View {
        VStack(spacing: 0) {
            head
            if let page = phone.page, case .down = page.connection {
                LinkStanding(connection: page.connection).padding(.top, Size.unit * 3)
            } else if let away = showing.around?.away {
                AwayStanding(away: away).padding(.top, Size.unit * 3)
            }
            if let said = showing.around?.said {
                Note(lines: [said], working: showing.around?.opening == true)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                    .padding(.top, Size.unit * 2)
            } else {
                conversation
            }
            foot
        }
        // What is read stands on a pane's ground, as on the desktop, and wells are sunk in it.
        .background(Color(look.tones.pane))
        .toolbarVisibility(.hidden, for: .navigationBar)
        .background { SwipesBack() }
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
            LazyVStack(alignment: .leading, spacing: 0) {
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
            }
            .scrollTargetLayout()
            .padding(.vertical, Size.unit * 4)
        }
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .defaultScrollAnchor(.top, for: .alignment)
        .defaultScrollAnchor(showing.follows ? .bottom : .top, for: .sizeChanges)
        .scrollPosition($showing.position)
        .onScrollGeometryChange(for: Bool.self) {
            $0.contentSize.height + $0.contentInsets.bottom - $0.visibleRect.maxY < Size.row
        } action: { _, end in
            showing.reached(end: end)
        }
        .onScrollPhaseChange { _, now in
            if now == .idle { showing.rested() }
        }
        .onGeometryChange(for: CGFloat.self) {
            $0.size.height
        } action: {
            showing.height = $0
        }
        .overlay(alignment: .bottomTrailing) {
            if !showing.atEnd {
                Button {
                    withAnimation { showing.followEnd() }
                } label: {
                    Icon(name: "ToEnd", color: Color(look.palette.foreground))
                        .frame(width: Size.row, height: Size.row)
                        .background(Color(look.tones.float), in: .circle)
                        .overlay { Circle().strokeBorder(Color(look.tones.line), lineWidth: Size.hairline) }
                }
                .accessibilityLabel(said.toEnd)
                .padding(Size.unit * 3)
            }
        }
    }

    /// The line of what the agent is doing keeps its room where it has nothing to say, so that nothing moves as it does.
    private var foot: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let asks = showing.around?.asks {
                Asking(asks: asks).padding(.top, Size.unit * 2)
            }
            Activity(doing: showing.around?.activity)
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

/// What the agent is doing: its mark, in words where the mark does not say it, and how long the turn has run.
private struct Activity: View {
    @Environment(\.look) private var look
    let doing: Doing?

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let preview = doing?.preview, !preview.isEmpty {
                Text(preview).lineLimit(2).padding(.top, Size.unit * 2)
            }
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
            .frame(minHeight: Size.row)
            .accessibilityElement(children: .combine)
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

/// Lets a swipe from the left edge go back, as it does under the system's own title bar, which the page hides for a
/// head of its own and which takes the swipe away with it.
private struct SwipesBack: UIViewControllerRepresentable {
    func makeUIViewController(context: Context) -> Within { Within() }
    func updateUIViewController(_ within: Within, context: Context) {}

    final class Within: UIViewController, UIGestureRecognizerDelegate {
        override func viewWillAppear(_ animated: Bool) {
            super.viewWillAppear(animated)
            navigationController?.interactivePopGestureRecognizer?.delegate = self
            navigationController?.interactivePopGestureRecognizer?.isEnabled = true
        }

        func gestureRecognizerShouldBegin(_ gesture: UIGestureRecognizer) -> Bool {
            (navigationController?.viewControllers.count ?? 0) > 1
        }
    }
}
