import SwiftUI

/// A chooser that shows over the new thread's page: what it lists, as the library last said, and what is typed to find
/// among that.
@MainActor @Observable
final class Picking: Identifiable {
    private(set) var choices: Choices?
    private(set) var typed = ""
    /// A choice was taken that leaves nothing more to choose here.
    private(set) var done = false
    @ObservationIgnored private let choosing: Choosing

    init(_ choosing: Choosing) {
        self.choosing = choosing
        follow()
    }

    func type(_ words: String) {
        guard words != typed else { return }
        typed = words
        follow()
    }

    func choose(_ id: String) {
        done = choosing.choose(id: id)
        // Another list may show now, which nothing is typed for yet.
        typed = ""
        follow()
    }

    func follow() {
        let now = choosing.choices(typed: typed)
        if now != choices {
            choices = now
        }
    }
}

/// The desktop app's choosers as a sheet: the title, a field where what is listed can be found by typing, and the rows,
/// each as high as a finger needs, with the choice in force marked.
struct Chooser: View {
    @Environment(\.look) private var look
    @Environment(\.dismiss) private var dismiss
    let picking: Picking

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let choices = picking.choices {
                head(choices.title)
                if let finds = choices.finds {
                    field(finds)
                    Color(look.tones.line).frame(height: Size.hairline)
                }
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        ForEach(Listed.of(choices.rows)) { drawn($0.row) }
                    }
                    .padding(.top, Size.unit)
                    .padding(.bottom, Size.unit * 6)
                }
                .scrollDismissesKeyboard(.interactively)
            }
        }
        .frame(maxHeight: .infinity, alignment: .top)
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        .presentationBackground(Color(look.tones.float))
        .onChange(of: picking.done) { _, done in
            if done { dismiss() }
        }
    }

    private func head(_ title: String) -> some View {
        HStack(spacing: Size.unit * 2) {
            Text(title)
                .font(.sans(Size.small, relativeTo: .headline))
                .fontWeight(.emphasis)
                .foregroundStyle(Color(look.palette.muted))
                .lineLimit(1)
                .accessibilityAddTraits(.isHeader)
            Spacer(minLength: 0)
            Button {
                dismiss()
            } label: {
                Icon(name: "Close", color: Color(look.palette.muted))
                    .frame(minWidth: Size.row, minHeight: Size.row, alignment: .trailing)
                    .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(said.close)
        }
        .padding(.horizontal, Size.margin)
        .padding(.top, Size.unit * 4)
    }

    private func field(_ finds: String) -> some View {
        HStack(spacing: Size.unit * 2.5) {
            Icon(name: "Search", color: Color(look.palette.muted))
            TextField(
                finds, text: Binding(get: { picking.typed }, set: { picking.type($0) }),
                prompt: Text(finds).foregroundStyle(Color(look.tones.note))
            )
            .font(.sans(Size.text, relativeTo: .body))
            .foregroundStyle(Color(look.palette.foreground))
            .tint(Color(look.palette.accent))
            .autocorrectionDisabled()
            .textInputAutocapitalization(.never)
            .submitLabel(.done)
            .frame(minHeight: Size.row)
        }
        .padding(.horizontal, Size.margin)
        .padding(.bottom, Size.unit)
    }

    @ViewBuilder
    private func drawn(_ row: ChoiceRow) -> some View {
        switch row {
        case .heading(let said): label(said, Color(look.tones.note)).padding(.leading, Size.margin)
        case .under(let said): label(said, Color(look.palette.muted)).padding(.leading, setIn)
        case .said(let said):
            Text(said)
                .font(.sans(Size.text, relativeTo: .body))
                .foregroundStyle(Color(look.palette.muted))
                .fixedSize(horizontal: false, vertical: true)
                .padding(.vertical, Size.unit * 3)
                .padding(.leading, setIn)
                .padding(.trailing, Size.margin)
        case .choice(let id, let name, let description, let beside, let chosen):
            Button {
                picking.choose(id)
            } label: {
                HStack(spacing: Size.unit * 2) {
                    Icon(name: "Check", color: chosen ? Color(look.palette.accent) : .clear)
                    VStack(alignment: .leading, spacing: Size.unit / 2) {
                        Text(name)
                            .font(.sans(Size.text, relativeTo: .body))
                            .foregroundStyle(Color(look.palette.foreground))
                        if !description.isEmpty {
                            aside(description)
                        }
                    }
                    Spacer(minLength: Size.unit * 2)
                    if !beside.isEmpty {
                        aside(beside).lineLimit(1)
                    }
                }
                .multilineTextAlignment(.leading)
                .padding(.vertical, Size.unit * 2)
                .frame(minHeight: Size.row)
                .padding(.horizontal, Size.margin)
                .contentShape(.rect)
                .accessibilityElement(children: .combine)
            }
            .buttonStyle(.plain)
            .accessibilityAddTraits(chosen ? .isSelected : [])
        }
    }

    /// How far in the names of choices begin, past the mark of the one in force.
    private var setIn: CGFloat { Size.margin + Size.icon + Size.unit * 2 }

    private func label(_ said: String, _ color: Color) -> some View {
        Text(said)
            .font(.sans(Size.small, relativeTo: .subheadline))
            .fontWeight(.emphasis)
            .foregroundStyle(color)
            .padding(.top, Size.unit * 3)
            .padding(.bottom, Size.unit)
            .accessibilityAddTraits(.isHeader)
    }

    private func aside(_ said: String) -> some View {
        Text(said)
            .font(.sans(Size.small, relativeTo: .footnote))
            .foregroundStyle(Color(look.tones.note))
    }
}

/// A row where it stands: a choice stays the same row wherever it moves, and any other is told by its place.
private struct Listed: Identifiable {
    let id: String
    let row: ChoiceRow

    static func of(_ rows: [ChoiceRow]) -> [Listed] {
        rows.enumerated().map { at, row in
            guard case .choice(let id, _, _, _, _) = row else { return Listed(id: "\(at)", row: row) }
            return Listed(id: id, row: row)
        }
    }
}
