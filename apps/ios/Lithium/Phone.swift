import SwiftUI
import UIKit

/// Every word the app says that names nothing of the machine, as the client library says it.
let said = words()

/// What the app holds: the pairing the phone keeps, the session with the machine it is paired with, and the page that
/// session last gave, which is all the app draws from. Pairing, forgetting and waking are the user's and the system's
/// doing; everything else is the library's.
@MainActor @Observable
final class Phone {
    /// How pairing goes, while the phone is not paired.
    enum Pairing: Equatable {
        case waiting
        case working
        /// Why the machine did not pair, as the library says it.
        case refused(String)
    }

    private(set) var page: Page?
    private(set) var pairing = Pairing.waiting
    /// A pairing link opened while the machine this phone is paired with still has it, waiting for its user to say
    /// whether to pair with the machine that made it instead.
    var replacing: String?
    private var session: Session?
    /// The page is being asked for again, so that a burst of changes asks once.
    private var asking = false

    init() {
        if let kept = Keychain.read() {
            begin(kept)
        }
    }

    /// A link the system opened the app with: where the phone works through a machine that still has it, its user is
    /// asked first; otherwise it pairs at once.
    func opened(_ url: URL) {
        let link = url.absoluteString
        if paired() {
            replacing = link
        } else {
            pairWith(link)
        }
    }

    /// Pairs with the machine that made `link`, away from the main thread, as the phone of the name iOS gives the app,
    /// and works through that machine from then on in place of any other.
    func pairWith(_ link: String) {
        replacing = nil
        pairing = .working
        let name = UIDevice.current.name
        Task {
            let paired = await Task.detached { Result { try pair(link: link, name: name) } }.value
            switch paired {
            case .success(let kept) where Keychain.write(kept):
                end()
                begin(kept)
                pairing = .waiting
            case .success:
                pairing = .refused(said.notKept)
            case .failure(let refused as Refused):
                pairing = .refused(refused.reason)
            case .failure(let error):
                pairing = .refused(error.localizedDescription)
            }
        }
    }

    /// Its user has read why the machine did not pair.
    func closeRefusal() {
        pairing = .waiting
    }

    /// The phone forgets the machine, and goes back to pairing.
    func forget() {
        Keychain.forget()
        end()
        replacing = nil
        pairing = .waiting
    }

    /// The app is in front again: what it shows is brought up to date at once.
    func woke() {
        session?.woke()
        changed()
    }

    func showSettled(_ open: Bool) {
        session?.showSettled(open: open)
    }

    /// Whether the machine the phone is paired with still has it, as far as the phone knows.
    private func paired() -> Bool {
        guard let page else { return false }
        if case .down(_, _, let outage) = page.connection, outage == .removed || outage == .refused {
            return false
        }
        return true
    }

    private func begin(_ kept: String) {
        session = Session(kept: kept, listener: Relay { [weak self] in Task { @MainActor in self?.changed() } })
        page = session?.page()
    }

    private func end() {
        session = nil
        page = nil
    }

    private func changed() {
        guard !asking else { return }
        asking = true
        Task {
            asking = false
            page = session?.page()
        }
    }
}

/// Hears from the library, on a thread of its own, that the page has changed.
private final class Relay: Listener {
    private let told: @Sendable () -> Void

    init(_ told: @escaping @Sendable () -> Void) {
        self.told = told
    }

    func changed() {
        told()
    }
}

extension Refused {
    var reason: String {
        switch self {
        case .Refused(let reason): reason
        }
    }
}
