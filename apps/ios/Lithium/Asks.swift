import SwiftUI

/// What asks in a conversation, or waits for an answer, as the library last said it stands, and what its reader writes in
/// answer to it.
@MainActor @Observable
final class Asks {
    private(set) var request: Request?
    /// What an approval under review would run with.
    private(set) var details: [String] = []
    /// What the line holds where its reader writes an answer.
    private(set) var line = ""
    @ObservationIgnored private let conversation: Conversation
    /// Which of its states `details` are.
    @ObservationIgnored private var detailed: UInt64?
    @ObservationIgnored private var stood = ""
    /// What stands at the conversation's foot was replaced at this moment, before which a finger may have been on its way
    /// to what stood there.
    @ObservationIgnored private var replaced = ContinuousClock.now

    init(_ conversation: Conversation) {
        self.conversation = conversation
        follow()
    }

    /// Whether other buttons came to the foot so lately that a tap was meant for those that stood there. Asked as a tap
    /// is taken, since a view told to take no touches still takes one for a frame or two.
    var settling: Bool { ContinuousClock.now - replaced < .milliseconds(400) }

    /// As [`settling`], of the button at the end of the line over the message box, which stops a run and then takes it up
    /// again. Once it is tapped too, so that a second tap of the same finger does nothing more.
    func settle() {
        replaced = .now
    }

    /// Its reader opens what asks, to answer it.
    func review() {
        guard !settling, let request else { return }
        conversation.review(number: request.number)
        follow()
    }

    /// Back to the message box, keeping what was begun of the answer.
    func leave() {
        conversation.leaveReview()
        follow()
    }

    /// A tap on the request drawn as `number`, whichever asks by now.
    func tap(_ number: UInt64, _ tap: Tap) {
        guard !settling else { return }
        conversation.tap(number: number, tap: tap)
        follow()
    }

    func wrote(_ words: String) {
        guard words != line else { return }
        line = words
        conversation.wrote(line: words)
        follow()
    }

    func readDetails() {
        conversation.readDetails()
        follow()
    }

    func follow() {
        let now = conversation.request()
        if now?.line ?? "" != line {
            line = now?.line ?? ""
        }
        let version: UInt64? = if case .approval(_, let version, _, _, _) = now?.asked { version } else { nil }
        if version != detailed {
            detailed = version
            details = version == nil ? [] : conversation.details()
        }
        // What asks, whether it is reviewed, which of its questions shows and whether its reader writes: where any of
        // that changes, other buttons stand where some just were.
        let tab: UInt32? =
            switch now?.asked {
            case .question(_, _, let tab, _, _, _, _), .answers(_, _, let tab, _, _): tab
            case .approval, nil: nil
            }
        let stands = "\(String(describing: now?.number)) \(now?.asked != nil) \(tab ?? 0) \(now?.writes != nil)"
        if stands != stood {
            (stood, replaced) = (stands, .now)
        }
        if now != request {
            request = now
        }
    }
}
