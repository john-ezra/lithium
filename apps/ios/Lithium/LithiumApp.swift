import SwiftUI

/// Lithium on an iPhone. The client library knows the daemons and everything else that is not drawing, and the app
/// reaches it through the bridge UniFFI writes; the app draws and takes input.
@main
struct LithiumApp: App {
    var body: some Scene {
        WindowGroup {
            InLook {
                Pairing()
            }
        }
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
