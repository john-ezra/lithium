import SwiftUI

/// The message box under a conversation: its field, and under that what the next message runs on beside the button that
/// sends it. Over it stands why the last message was not taken, until its user closes that or sends the next.
///
/// The return key starts a new line, as a phone's keyboard has no other key for one, and the button sends.
struct Writing: View {
    @Environment(\.look) private var look
    @Environment(\.dynamicTypeSize) private var typeSize
    @FocusState private var keyed: Bool
    let showing: Showing

    var body: some View {
        if let box = showing.box {
            VStack(alignment: .leading, spacing: Size.unit * 2) {
                if let untaken = box.untaken {
                    InRoom { Untaken(why: untaken, close: showing.closeUntaken) }
                }
                VStack(alignment: .leading, spacing: Size.unit * 2) {
                    field(box)
                    line(box)
                }
                .padding(Size.unit * 3)
                .background(Color(look.tones.messageBox), in: .rect(cornerRadius: Round.pane))
                .overlay {
                    RoundedRectangle(cornerRadius: Round.pane)
                        .strokeBorder(Color(keyed ? look.tones.keyed : look.tones.edge), lineWidth: Size.hairline)
                }
                // All of it but its buttons is the field to a finger.
                .contentShape(.rect(cornerRadius: Round.pane))
                .onTapGesture { keyed = true }
                .layoutPriority(1)
            }
            .padding(.bottom, Size.unit * 2)
        }
    }

    private func field(_ box: MessageBox) -> some View {
        TextField(
            box.placeholder, text: Binding(get: { showing.text }, set: { showing.type($0) }),
            prompt: Text(box.placeholder).foregroundStyle(Color(look.tones.note)), axis: .vertical
        )
        .focused($keyed)
        .lineLimit(1...(typeSize.isAccessibilitySize ? 3 : 8))
        .font(.sans(Size.text, relativeTo: .body, face: .regular))
        .foregroundStyle(Color(look.palette.foreground))
        .tint(Color(look.palette.accent))
    }

    private func icon(_ does: Does) -> String {
        switch does {
        case .resume: "Resume"
        case .save: "Check"
        case .send, .steer, .queue, .nothing: "Send"
        }
    }

    /// At the largest text sizes the buttons stand under the words, which need the width, and the words give their room
    /// to what is typed while the keyboard is up.
    private func line(_ box: MessageBox) -> some View {
        let runs = Text(box.runsOn)
            .font(.sans(Size.small, relativeTo: .footnote))
            .foregroundStyle(Color(look.tones.note))
            .lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
            .truncationMode(.middle)
        let buttons = HStack(spacing: Size.unit * 2) {
            if let queue = box.queue {
                Press(word: queue, look: .outlined) { showing.send(queued: true) }
            }
            Press(word: box.send, icon: icon(box.does), look: box.does == .nothing ? .off : .filled) {
                showing.send(queued: false)
            }
            .keyboardShortcut(.return, modifiers: .command)
        }
        return Group {
            if typeSize.isAccessibilitySize {
                VStack(alignment: .leading, spacing: Size.unit * 2) {
                    if !keyed {
                        runs
                    }
                    buttons
                }
            } else {
                HStack(spacing: Size.unit * 2) {
                    runs.frame(maxWidth: .infinity, alignment: .leading)
                    buttons
                }
            }
        }
    }
}

/// A button of the box or of the line over it, as the desktop's are: filled as what is done next, outlined beside that,
/// and quiet where it does nothing as things stand. A finger finds it past its edge.
struct Press: View {
    enum Stands { case filled, outlined, off }

    @Environment(\.look) private var look
    let word: String
    var icon: String?
    /// The color of its icon, where that is not its word's.
    var tint: Color?
    let stands: Stands
    /// The least height it is drawn at, where it is to be as high as a finger needs.
    var high: CGFloat?
    let does: () -> Void

    init(
        word: String, icon: String? = nil, tint: Color? = nil, look: Stands, high: CGFloat? = nil,
        does: @escaping () -> Void
    ) {
        (self.word, self.icon, self.tint, self.stands, self.high, self.does) = (word, icon, tint, look, high, does)
    }

    private var face: SansFace {
        if SansFace.future { return .interface }
        return stands == .filled ? .strong : .regular
    }

    var body: some View {
        Button(action: does) {
            HStack(spacing: Size.unit) {
                if let icon {
                    Icon(name: icon, color: tint ?? ink, side: Size.small)
                }
                Text(word)
                    .font(.sans(Size.small, relativeTo: .footnote, face: face))
                    .foregroundStyle(ink)
                    .lineLimit(high == nil ? 1 : nil)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: high == nil, vertical: true)
            }
            .padding(.horizontal, Size.unit * 3)
            .padding(.vertical, Size.unit * 1.75)
            .frame(minHeight: high)
            .background(stands == .filled ? Color(look.palette.fill) : .clear, in: .rect(cornerRadius: Round.row))
            .overlay {
                RoundedRectangle(cornerRadius: Round.row).strokeBorder(edge, lineWidth: Size.hairline)
            }
            .contentShape(.rect.inset(by: high == nil ? -Size.unit * 1.5 : 0))
        }
        .buttonStyle(.plain)
        .disabled(stands == .off)
    }

    private var ink: Color {
        switch stands {
        case .filled: Color(look.palette.onFill)
        case .outlined: Color(look.palette.foreground)
        case .off: Color(look.tones.note)
        }
    }

    private var edge: Color {
        switch stands {
        case .filled: Color(look.palette.fill)
        case .outlined: Color(look.tones.edge)
        case .off: Color(look.tones.line)
        }
    }
}

/// Why the last message was not sent or not taken, whose words are back in the box.
private struct Untaken: View {
    @Environment(\.look) private var look
    let why: String
    let close: () -> Void

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Size.unit * 2) {
            Icon(name: "Failed", color: Color(look.palette.error)).alignmentGuide(.firstTextBaseline) {
                $0.height * 0.8
            }
            Text(why)
                .font(.sans(Size.step, relativeTo: .subheadline))
                .foregroundStyle(Color(look.palette.foreground))
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button(action: close) {
                Icon(name: "Close", color: Color(look.palette.muted))
                    .contentShape(.rect.inset(by: -Size.unit * 3))
            }
            .buttonStyle(.plain)
            .alignmentGuide(.firstTextBaseline) { $0.height * 0.8 }
            .accessibilityLabel(said.close)
        }
        .padding(Size.unit * 3)
        .modifier(InBlock(ground: look.tones.field, edge: Color(look.palette.error)))
    }
}
