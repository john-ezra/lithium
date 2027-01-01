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
    /// Said once where a machine the phone let go of could not be told to remove it, as the library says it.
    private(set) var untold: String?
    /// A pairing link opened while the machine this phone is paired with still has it, waiting for its user to say
    /// whether to pair with the machine that made it instead.
    var replacing: String?
    /// A page open over the list.
    enum Opened: Hashable {
        case conversation(Showing)
        case new(Starting)
        case log
    }

    /// The pages open over the list, each opened from the one before it, of which the last shows.
    var open: [Opened] = []
    /// What became of the connection, as the library wrote it, oldest first, while the page that shows it is open.
    private(set) var logged: [Logged] = []
    private var session: Session?
    /// The app is in front, and what it shows is seen.
    private var front = false
    /// Counts what the user did last of pairing and forgetting, so that a pairing still under way when they did
    /// something else is dropped when it ends: the latest act wins.
    private var acted = 0
    /// The time iOS was asked for, while the app needs it.
    private var finishing = UIBackgroundTaskIdentifier.invalid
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
    /// and works through that machine from then on in place of any other, which is told to remove the phone.
    func pairWith(_ link: String) {
        replacing = nil
        pairing = .working
        untold = nil
        acted += 1
        let this = acted
        let name = UIDevice.current.name
        Task {
            let paired = await Task.detached { Result { try pair(link: link, name: name) } }.value
            guard this == acted else {
                if case .success(let kept) = paired {
                    Task.detached { _ = tellForgotten(kept: kept) }
                }
                return
            }
            let left = leaving()
            switch paired {
            case .success(let kept) where Keychain.write(kept):
                end()
                begin(kept)
                pairing = .waiting
                if let left {
                    tell(left)
                }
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

    /// The phone forgets the machine and goes back to pairing at once, telling the machine to remove it as it goes.
    func forget() {
        acted += 1
        let left = leaving()
        Keychain.forget()
        end()
        replacing = nil
        pairing = .waiting
        untold = nil
        if let left {
            tell(left)
        }
    }

    /// Its user has read that the machine could not be told.
    func closeUntold() {
        untold = nil
    }

    /// The app is in front again: what it shows is brought up to date at once.
    func woke() {
        front = true
        askForTime()
        session?.woke()
        changed()
    }

    /// The app went to the background, where nothing it shows is seen.
    func left() {
        front = false
        session?.left()
        askForTime()
    }

    /// In the background, iOS is asked for time to finish while something sent has yet to be taken, which is in the
    /// app's memory alone until then. It gives about half a minute, and then holds the app still until it is opened
    /// again, when what is left is sent.
    private func askForTime() {
        let wanted = !front && session?.sending() == true
        if wanted, finishing == .invalid {
            finishing = UIApplication.shared.beginBackgroundTask { [weak self] in self?.stopAskingForTime() }
        } else if !wanted {
            stopAskingForTime()
        }
    }

    private func stopAskingForTime() {
        guard finishing != .invalid else { return }
        UIApplication.shared.endBackgroundTask(finishing)
        finishing = .invalid
    }

    /// Opens the conversation of a thread the list or a card names.
    func open(_ thread: ThreadAt) {
        guard let session else { return }
        open.append(.conversation(Showing(thread, in: session)))
    }

    /// Opens the new thread's page, in whose place the thread's conversation opens once it is made.
    func startThread() {
        guard let session else { return }
        let starting = Starting(in: session) { [weak self] starting, thread in
            guard let self, open.last == .new(starting) else { return }
            open[open.count - 1] = .conversation(Showing(thread, in: session))
        }
        open.append(.new(starting))
    }

    func showLog() {
        open.append(.log)
        readLog()
    }

    func showSettled(_ open: Bool) {
        session?.showSettled(open: open)
    }

    /// The menu of a thread's row, as the thread stands. It is worked out from the page, as far as SwiftUI can tell: it
    /// makes a menu anew only as something the menu read changes, and it cannot see what the library reads.
    func actions(_ thread: ThreadAt) -> [ThreadAction] {
        guard page != nil else { return [] }
        return session?.actions(thread: thread) ?? []
    }

    func act(_ thread: ThreadAt, _ act: Act) {
        session?.act(thread: thread, act: act)
    }

    func rename(_ thread: ThreadAt, _ typed: String) {
        session?.rename(thread: thread, typed: typed)
    }

    func delete(_ thread: ThreadAt, worktree: Bool) {
        session?.delete(thread: thread, worktree: worktree)
    }

    /// What the list asked is answered or put away.
    func closeAsked() {
        session?.closeAsked()
    }

    /// What the list said has been read.
    func closeSaid() {
        session?.closeSaid()
    }

    /// Whether the machine the phone is paired with still has it, as far as the phone knows.
    private func paired() -> Bool {
        guard let page else { return false }
        if case .down(_, _, let over, _) = page.connection, over {
            return false
        }
        return true
    }

    /// The pairing the phone is letting go of, where the machine is still to be told to remove the phone.
    private func leaving() -> String? {
        paired() ? Keychain.read() : nil
    }

    /// Tells the machine of `kept` to remove the phone, away from the main thread, once the session through it has
    /// ended, and says so where it could not be told, unless the user has done something else since.
    private func tell(_ kept: String) {
        let this = acted
        Task {
            let said = await Task.detached { tellForgotten(kept: kept) }.value
            if this == acted {
                untold = said
            }
        }
    }

    private func begin(_ kept: String) {
        session = Session(kept: kept, listener: Relay { [weak self] in Task { @MainActor in self?.changed() } })
        if front {
            session?.woke()
        }
        page = session?.page()
    }

    private func end() {
        open = []
        session = nil
        page = nil
        readLog()
        askForTime()
    }

    private func changed() {
        guard !asking else { return }
        asking = true
        Task {
            asking = false
            askForTime()
            page = session?.page()
            // Nothing the machine said shows once the pairing is over.
            if page != nil, !paired() {
                open = []
            }
            readLog()
        }
    }

    /// Only while its page is open: the library tells of every change, as often as a conversation that streams has
    /// one, and each reading copies the whole log.
    private func readLog() {
        logged = open.contains(.log) ? session?.log() ?? [] : []
    }
}

/// Hears from the library, on a thread of its own, that what it gives has changed.
final class Relay: Listener {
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
