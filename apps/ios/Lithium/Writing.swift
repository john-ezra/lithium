import SwiftUI

/// The message box, under a conversation or on the new thread's page: its field, and under that what the next message runs
/// on beside the button that sends it. Over it stands why the last message was not taken, until its user closes that or
/// sends the next.
///
/// The return key starts a new line, as a phone's keyboard has no other key for one, and the button sends.
struct Writing: View {
    @Environment(\.look) private var look
    @Environment(\.dynamicTypeSize) private var typeSize
    @FocusState private var keyed: Bool
    let draft: Draft
    /// Sends what the box holds, to wait for a turn of its own where this says so.
    let send: (Bool) -> Void
    /// Opens the chooser of what a pill says, on the page where that is chosen.
    var choose: (Chooses) -> Void = { _ in }

    var body: some View {
        if let box = draft.box {
            VStack(alignment: .leading, spacing: Size.unit * 2) {
                if let untaken = box.untaken {
                    InRoom { Untaken(why: untaken) { draft.closeUntaken() } }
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
        }
    }

    private func field(_ box: MessageBox) -> some View {
        TextField(
            box.placeholder, text: Binding(get: { draft.text }, set: { draft.type($0) }),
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
    /// to what is typed while the keyboard is up, but not where a thread is yet to start on what they say.
    private func line(_ box: MessageBox) -> some View {
        let runs = Group {
            if box.chooses.isEmpty {
                Text(box.runsOn)
                    .font(.sans(Size.small, relativeTo: .footnote))
                    .foregroundStyle(Color(look.tones.note))
                    .lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
                    .truncationMode(.middle)
            } else {
                // Where room runs out the model's name gives way, the longest of them, and at the largest text sizes each
                // has a line of its own while the keyboard leaves room for one.
                let row = HStackLayout(spacing: Size.unit * 1.5)
                let lines = VStackLayout(alignment: .leading, spacing: Size.unit * 1.5)
                let laid = typeSize.isAccessibilitySize && !keyed ? AnyLayout(lines) : AnyLayout(row)
                laid {
                    ForEach(box.chooses, id: \.what) { part in
                        Pill(said: part.said) { choose(part.what) }.layoutPriority(part.what == .model ? 0 : 1)
                    }
                }
            }
        }
        let buttons = HStack(spacing: Size.unit * 2) {
            if let queue = box.queue {
                Press(word: queue, look: .outlined) { send(true) }
            }
            Press(word: box.send, icon: icon(box.does), look: box.does == .nothing ? .off : .filled) {
                send(false)
            }
            .keyboardShortcut(.return, modifiers: .command)
        }
        return Group {
            if typeSize.isAccessibilitySize {
                VStack(alignment: .leading, spacing: Size.unit * 2) {
                    if !keyed || !box.chooses.isEmpty {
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

/// A few quiet words in an outline, which a tap opens the chooser of.
struct Pill: View {
    @Environment(\.look) private var look
    let said: String
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            Text(said)
                .font(.sans(Size.small, relativeTo: .footnote))
                .foregroundStyle(Color(look.palette.muted))
                .lineLimit(1)
                .padding(.horizontal, Size.unit * 2)
                .padding(.vertical, Size.unit * 1.75)
                .overlay {
                    RoundedRectangle(cornerRadius: Round.row)
                        .strokeBorder(Color(look.tones.line), lineWidth: Size.hairline)
                }
                .contentShape(.rect.inset(by: -Size.unit * 1.5))
        }
        .buttonStyle(.plain)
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
