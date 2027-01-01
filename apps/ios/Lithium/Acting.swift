import SwiftUI

/// The menu of a thread's row: what the library offers of the thread as the menu opens.
struct ThreadMenu: View {
    @Environment(Phone.self) private var phone
    let thread: ThreadAt

    var body: some View {
        ForEach(phone.actions(thread), id: \.title) { action in
            Button(action.title, role: action.act == .delete ? .destructive : nil) { phone.act(thread, action.act) }
        }
    }
}

/// What the list asks before it acts on a thread: the title to give it, or whether to delete it. Each answer names the
/// thread it was asked of, and putting a question away answers nothing.
struct Asking: ViewModifier {
    @Environment(Phone.self) private var phone
    @State private var typed = ""
    let asks: ActionAsks?

    func body(content: Content) -> some View {
        content
            .alert(question, isPresented: shown(renames), presenting: asks) { asks in
                if case .rename(let thread, _, _, let confirm) = asks {
                    TextField("", text: $typed)
                    Button(confirm) { phone.rename(thread, typed) }
                    Button(said.cancel, role: .cancel) {}
                }
            }
            .alert(question, isPresented: shown(deletes), presenting: asks) { asks in
                if case .delete(let thread, _, _, let keep, let delete, let withWorktree) = asks {
                    Button(delete, role: .destructive) { phone.delete(thread, worktree: false) }
                    if let withWorktree {
                        Button(withWorktree, role: .destructive) { phone.delete(thread, worktree: true) }
                    }
                    Button(keep, role: .cancel) {}
                }
            } message: { asks in
                if case .delete(_, _, let says, _, _, _) = asks {
                    Text(says)
                }
            }
            .onChange(of: asks) { _, asks in
                if case .rename(_, _, let title, _) = asks {
                    typed = title
                }
            }
    }

    private var question: String {
        switch asks {
        case .rename(_, let question, _, _), .delete(_, let question, _, _, _, _): question
        case nil: ""
        }
    }

    private var renames: Bool {
        if case .rename = asks { true } else { false }
    }

    private var deletes: Bool {
        if case .delete = asks { true } else { false }
    }

    private func shown(_ asked: Bool) -> Binding<Bool> {
        Binding(get: { asked }, set: { if !$0 { phone.closeAsked() } })
    }
}

/// What came of the last action on a thread, over the foot of the list. What was not done stays until its user closes
/// it, and what was done goes by itself.
struct ActionTold: View {
    @Environment(\.look) private var look
    let told: ActionSaid
    let close: () -> Void

    var body: some View {
        Closing(words: told.said.text, color: look.color(told.said.ink), close: close)
            .task(id: told.said.text) {
                guard !told.stays, (try? await Task.sleep(for: .seconds(4))) != nil else { return }
                close()
            }
    }
}
