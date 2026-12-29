import SwiftUI
import UIKit

/// Stands over everything the app shows while it is in the background, in the picture of the app's screen that iOS keeps
/// on the phone for the app switcher. So that picture holds nothing a machine said.
///
/// The cover is a window of its own over the app's every other. What the app presents over a page, a sheet, a dialog or a
/// menu, stands over the view it is presented from, and so over any cover that view could hold.
@MainActor
final class Covering {
    private var window: UIWindow?

    /// From the moment the app has gone to the background. iOS takes the picture once every one told of that has returned,
    /// so the cover is laid out by then.
    func stand(in scene: UIWindowScene) {
        let window = UIWindow(windowScene: scene)
        window.windowLevel = .alert + 1
        window.rootViewController = UIHostingController(rootView: InLook { Cover() })
        window.isHidden = false
        window.layoutIfNeeded()
        self.window = window
    }

    func end() {
        window = nil
    }
}

extension View {
    /// Has `covering` stand over the app for as long as it is in the background.
    func covered(by covering: Covering) -> some View {
        let center = NotificationCenter.default
        return onReceive(center.publisher(for: UIScene.didEnterBackgroundNotification)) { told in
            if let scene = told.object as? UIWindowScene { covering.stand(in: scene) }
        }
        .onReceive(center.publisher(for: UIScene.willEnterForegroundNotification)) { _ in covering.end() }
    }
}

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
