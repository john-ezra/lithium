import SwiftUI

extension Look {
    /// The color the library tells something in, in this look's appearance.
    func color(_ ink: Ink) -> Color {
        Color(palette.mode == .dark ? ink.dark : ink.light)
    }

    /// The color the library tells something in by its tone.
    func color(_ tone: Tone) -> Color {
        color(ink(tone: tone))
    }
}

/// How much of its color a tag's ground is, as on the desktop.
private let tagGround = 0.13

/// A word that has to be seen among quiet ones, such as that a thread asks: in the color it is told in, on a ground
/// tinted with that color.
struct Tag: View {
    @Environment(\.look) private var look
    let said: Said
    var wraps = false

    var body: some View {
        let color = look.color(said.ink)
        Text(said.text)
            .font(.sans(Size.tag, relativeTo: .caption, face: .emphasis))
            .foregroundStyle(color)
            .lineLimit(wraps ? nil : 1)
            .fixedSize(horizontal: !wraps, vertical: true)
            .padding(.horizontal, Size.unit * 1.5)
            .padding(.vertical, Size.unit / 2)
            .background(color.opacity(tagGround), in: .rect(cornerRadius: Round.chip))
    }
}

/// Something said over the list until its user closes it.
struct Closing: View {
    @Environment(\.look) private var look
    let words: String
    let color: Color
    let close: () -> Void

    var body: some View {
        VStack(spacing: Size.unit * 2) {
            Text(words).foregroundStyle(color)
            Button(said.ok, action: close)
                .font(.sans(Size.small, relativeTo: .footnote, face: .emphasis))
                .tint(Color(look.palette.accent))
        }
        .font(.sans(Size.small, relativeTo: .footnote))
        .multilineTextAlignment(.center)
        .padding(Size.unit * 4)
        .background(Color(look.tones.float), in: .rect(cornerRadius: Round.float))
        .overlay {
            RoundedRectangle(cornerRadius: Round.float).strokeBorder(Color(look.tones.line), lineWidth: Size.hairline)
        }
        .padding(.horizontal, Size.margin)
        .padding(.bottom, Size.unit * 4)
    }
}

/// The head of a page over the list: the way back, whose page it is and where that is, and what stands at its end.
struct Head<Ends: View>: View {
    @Environment(\.look) private var look
    @Environment(\.dismiss) private var dismiss
    let title: String
    /// False where the title only says that there is none.
    let titled: Bool
    let on: String
    @ViewBuilder let ends: Ends

    var body: some View {
        HStack(spacing: Size.unit) {
            Button {
                dismiss()
            } label: {
                Icon(name: "Back", color: Color(look.palette.muted))
                    .frame(minWidth: Size.row, minHeight: Size.row)
                    .contentShape(.rect)
            }
            .accessibilityLabel(said.back)
            VStack(alignment: .leading, spacing: Size.unit / 2) {
                Text(title)
                    .font(.sans(Size.text, relativeTo: .headline, face: .emphasis))
                    .foregroundStyle(Color(titled ? look.palette.foreground : look.palette.muted))
                Text(on)
                    .font(.sans(Size.small, relativeTo: .footnote))
                    .foregroundStyle(Color(look.tones.note))
            }
            .lineLimit(1)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            Spacer(minLength: Size.unit * 2)
            ends
        }
        .padding(.leading, Size.unit)
        .padding(.trailing, Size.reading)
        .padding(.vertical, Size.unit * 1.5)
        .overlay(alignment: .bottom) { Color(look.tones.line).frame(height: Size.hairline) }
    }
}

/// A block set in what is read: a message, a card, a piece of code, on a ground of its own in a hairline.
struct InBlock: ViewModifier {
    @Environment(\.look) private var look
    let ground: Rgba
    var edge: Color?

    func body(content: Content) -> some View {
        content
            .background(Color(ground), in: .rect(cornerRadius: Round.block))
            .overlay {
                RoundedRectangle(cornerRadius: Round.block)
                    .strokeBorder(edge ?? Color(look.tones.line), lineWidth: Size.hairline)
            }
            .clipShape(.rect(cornerRadius: Round.block))
    }
}

/// Something over the message box or in its place, no higher than it takes, which scrolls where it is taller than the room
/// it has or than `atMost`, as at the largest text sizes with the keyboard up, so that what stands under it stays in sight.
///
/// It is one view either way. Offered as two to choose from, SwiftUI made the one that scrolls only as it was first
/// needed, on a thread of its own while something moved, and what the app draws there ends it.
struct InRoom<Content: View>: View {
    var atMost = CGFloat.infinity
    @ViewBuilder let content: Content

    var body: some View {
        AtMost(height: atMost) {
            ScrollView { content }.scrollBounceBehavior(.basedOnSize)
        }
    }
}

/// Its one part, as high as what it holds and no higher than `height` or the room there is.
private struct AtMost: Layout {
    let height: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let part = subviews.first else { return .zero }
        let whole = part.sizeThatFits(.init(width: proposal.width, height: nil))
        return CGSize(width: whole.width, height: min(whole.height, height, proposal.height ?? .infinity))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(at: bounds.origin, proposal: .init(bounds.size))
    }
}

/// One of the app's icons, in `color`, as large as the words beside it.
struct Icon: View {
    @ScaledMetric private var side: CGFloat
    let name: String
    let color: Color

    init(name: String, color: Color, side: CGFloat = Size.icon) {
        _side = ScaledMetric(wrappedValue: side, relativeTo: .body)
        self.name = name
        self.color = color
    }

    var body: some View {
        Image(name)
            .resizable()
            .frame(width: side, height: side)
            .foregroundStyle(color)
            .accessibilityHidden(true)
    }
}

/// The mark of how a thread stands, drawn as the desktop app draws it: a ring with an arc turning on it while the
/// thread works, an ellipsis that fades and comes back while it waits, a dot for a reply not yet read, and an icon of
/// its own for each standing that wants the user. A thread with nothing to tell leaves the mark's room empty, so that
/// what follows stays in line. Every mark that moves moves on the same clock, so that all of them move in step.
struct ThreadMark: View {
    @Environment(\.look) private var look
    @ScaledMetric(relativeTo: .body) private var side = Size.icon
    let mark: Mark
    let ink: Ink

    var body: some View {
        let color = look.color(ink)
        switch mark {
        case .idle:
            Color.clear.frame(width: side, height: side)
        case .working:
            TimelineView(.animation(minimumInterval: look.marks.turn / 10)) { now in
                let turned = now.date.timeIntervalSinceReferenceDate / look.marks.turn
                ZStack {
                    Icon(name: "Ring", color: Color(look.tones.edge))
                    Icon(name: "Arc", color: Color(look.palette.accent))
                        .rotationEffect(.degrees(turned.truncatingRemainder(dividingBy: 1) * 360))
                }
            }
        case .waiting:
            TimelineView(.animation(minimumInterval: look.marks.turn / 10)) { now in
                Icon(name: "Waiting", color: color).opacity(faded(now.date))
            }
        case .unread: Icon(name: "Unread", color: color)
        case .asking: Icon(name: "Asking", color: color)
        case .failed: Icon(name: "Failed", color: color)
        case .unknown: Icon(name: "Unknown", color: color)
        case .blocked: Icon(name: "Blocked", color: color)
        case .terminal: Icon(name: "Terminal", color: color)
        case .deleting: Icon(name: "Deleting", color: color)
        }
    }

    /// From whole to faint and back, easing in and out at each end.
    private func faded(_ date: Date) -> Double {
        let phase = (date.timeIntervalSinceReferenceDate / look.marks.fade).truncatingRemainder(dividingBy: 2)
        let along = phase < 1 ? phase : 2 - phase
        let eased = along * along * (3 - 2 * along)
        return 1 - (1 - Double(look.marks.faint)) * eased
    }
}
