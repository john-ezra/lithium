import SwiftUI
import UIKit

/// Lithium on an iPhone. The client library knows the daemons and everything else that is not drawing, and the app
/// reaches it through the bridge UniFFI writes; the app draws and takes input.
@main
struct LithiumApp: App {
    @State private var phone = Phone()

    var body: some Scene {
        WindowGroup {
            InLook {
                Root()
            }
            .environment(phone)
        }
    }
}

/// The page the phone is on: pairing until it is paired, and then the machine's projects. A pairing link the system
/// opens the app with goes to the phone, and so does the app's coming back to the front.
private struct Root: View {
    @Environment(Phone.self) private var phone
    @Environment(\.scenePhase) private var phase

    var body: some View {
        @Bindable var phone = phone
        Group {
            if let page = phone.page {
                NavigationStack(path: $phone.open) {
                    Projects(page: page)
                        .toolbarVisibility(.hidden, for: .navigationBar)
                        .background { SwipesBack() }
                        .navigationDestination(for: Phone.Opened.self) { opened in
                            switch opened {
                            case .conversation(let showing): Talk(showing: showing)
                            case .new(let starting): NewThreadPage(starting: starting)
                            }
                        }
                }
                .overlay(alignment: .bottom) { Replacing(pairing: phone.pairing, untold: phone.untold) }
            } else {
                Pairing()
            }
        }
        .confirmationDialog(
            said.replaceAsked, isPresented: replacing, titleVisibility: .visible, presenting: phone.replacing
        ) { link in
            Button(said.replaceConfirm) { phone.pairWith(link) }
            Button(said.cancel, role: .cancel) {}
        } message: { _ in
            Text(phone.page?.replaceSays ?? "")
        }
        .overlay {
            if phase == .background, phone.page != nil {
                Cover()
            }
        }
        .onOpenURL { phone.opened($0) }
        .onChange(of: phase) { _, now in
            switch now {
            case .active: phone.woke()
            case .background: phone.left()
            default: break
            }
        }
    }

    private var replacing: Binding<Bool> {
        Binding(get: { phone.replacing != nil }, set: { if !$0 { phone.replacing = nil } })
    }
}

/// Over what the app shows from the moment it goes to the background, which iOS says is before it takes the picture of
/// the app's screen that it keeps on the phone for the app switcher. So that picture holds nothing a machine said.
private struct Cover: View {
    @Environment(\.look) private var look

    var body: some View {
        Image("Mark")
            .resizable()
            .frame(width: 52, height: 52)
            .foregroundStyle(Color(look.palette.foreground))
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Color(look.tones.base))
            .ignoresSafeArea()
            .accessibilityHidden(true)
    }
}

/// How pairing with another machine goes, while the phone still works through the one it is paired with: a word while
/// the machine is asked, and why it did not pair, or that the machine it left could not be told, until its user closes
/// it.
private struct Replacing: View {
    @Environment(\.look) private var look
    @Environment(Phone.self) private var phone
    let pairing: Phone.Pairing
    let untold: String?

    var body: some View {
        switch pairing {
        case .waiting:
            if let untold {
                Closing(words: untold, ink: look.palette.muted) { phone.closeUntold() }
            }
        case .working:
            HStack(spacing: Size.unit * 2) {
                ProgressView().tint(Color(look.palette.muted))
                Text(said.pairing).foregroundStyle(Color(look.palette.muted))
            }
            .font(.sans(Size.small, relativeTo: .footnote))
            .padding(Size.unit * 3)
            .background(Color(look.tones.float), in: .rect(cornerRadius: Round.float))
            .padding(.bottom, Size.unit * 4)
        case .refused(let reason):
            Closing(words: reason, ink: look.palette.error) { phone.closeRefusal() }
        }
    }
}

/// Something said over the list until its user closes it.
private struct Closing: View {
    @Environment(\.look) private var look
    let words: String
    let ink: Rgb
    let close: () -> Void

    var body: some View {
        VStack(spacing: Size.unit * 2) {
            Text(words).foregroundStyle(Color(ink))
            Button(said.ok, action: close)
                .fontWeight(.emphasis)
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

/// Sets the look in force from the system's appearance, for every view under it.
private struct InLook<Content: View>: View {
    @Environment(\.colorScheme) private var scheme
    @ViewBuilder let content: Content

    var body: some View {
        content.environment(\.look, Look.of(scheme))
    }
}

/// Lets a swipe from the left edge go back, as it does under the system's own title bar, which every page hides for a
/// head of its own and which takes the swipe away with it. It stands in the first page of the stack, which is there for
/// as long as the stack is, so that the swipe is never left with nothing to say whether there is a page to go back to.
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
