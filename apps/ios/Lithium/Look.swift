import SwiftUI

/// The client library's palette and the Panel look's tones, which it works out for every app alike, so that the phone
/// and the desktop cannot drift apart. They are asked of it once for each appearance.
extension Look {
    static let light = look(mode: .light)
    static let dark = look(mode: .dark)

    static func of(_ scheme: ColorScheme) -> Look {
        scheme == .dark ? dark : light
    }
}

extension EnvironmentValues {
    /// The look in force, in the system's appearance.
    @Entry var look = Look.dark
}

extension Color {
    init(_ color: Rgb) {
        self.init(.sRGB, red: Double(color.r) / 255, green: Double(color.g) / 255, blue: Double(color.b) / 255)
    }

    /// A tone laid over what is under it, as thin as the library says.
    init(_ tone: Rgba) {
        self = Color(tone.color).opacity(Double(tone.alpha))
    }
}

/// The weights, radii and hairline are the desktop app's, so that the two apps look alike. The sizes are a phone's,
/// which is held closer than a screen and touched, and each follows the reader's text size as the system style it is
/// given beside does.
enum Size {
    /// The app's words: what a page says, a row, a button.
    static let text: CGFloat = 16
    /// A note: what is said under or beside the words, such as the version.
    static let small: CGFloat = 14
    /// What the user types elsewhere, in monospace, a step under the words, since monospace reads the larger at one
    /// size.
    static let code: CGFloat = 15
    /// A line among the agent's steps, a step under what is read.
    static let step: CGFloat = 15
    /// Code, output and what a step acted on, where a conversation is read.
    static let written: CGFloat = 13
    /// The one large line of a page.
    static let headline: CGFloat = 24
    /// A tag's word, a step under a note.
    static let tag: CGFloat = 12
    /// An icon, and a thread's mark, as large as a line of the words beside it.
    static let icon: CGFloat = 18
    /// The least height of a row, which a finger finds.
    static let row: CGFloat = 44
    /// The least height of a step among others of its run, closer than a row that stands alone.
    static let joined: CGFloat = 36
    /// The unit every space is counted in.
    static let unit: CGFloat = 4
    /// The page's margin at each side.
    static let margin: CGFloat = 24
    /// The margin where a conversation is read, which needs the width.
    static let reading: CGFloat = 16
    /// A hairline: the edge of a block, a rule between two things.
    static let hairline: CGFloat = 1
}

/// How round a corner is, by what it is the corner of. Nothing is rounder than what floats.
enum Round {
    /// A key's chip.
    static let chip: CGFloat = 4
    /// A row, a button and a pill.
    static let row: CGFloat = 6
    /// A block set in what is read: a message, a card, a piece of code.
    static let block: CGFloat = 8
    /// A pane's panel, and what is as large within one.
    static let pane: CGFloat = 10
    /// What floats over the page: a menu, a list, a confirmation.
    static let float: CGFloat = 12
}

extension Font {
    /// Inter, which the app carries as the desktop app does, so that every phone draws the same look.
    static func sans(_ size: CGFloat, relativeTo style: TextStyle) -> Font {
        .custom("Inter", size: size, relativeTo: style)
    }

    /// Menlo, the monospace face the desktop app sets code in on a Mac, which every iPhone has.
    static func mono(_ size: CGFloat, relativeTo style: TextStyle) -> Font {
        .custom("Menlo", size: size, relativeTo: style)
    }
}

extension Size {
    /// A heading in what is read, by its level, from the largest: a step over the words, as on the desktop.
    static func heading(_ level: UInt8) -> CGFloat {
        switch level {
        case 1: 21
        case 2: 19
        case 3: 17
        default: text
        }
    }
}

extension Font.Weight {
    /// What sets words apart from those around them: a title, a heading, the chosen row. The face carried has no
    /// heavier weight than ``strong``, so nothing is set bolder than that.
    static let emphasis = Font.Weight.medium
    /// Words on a fill, which have to carry against it: a button's label.
    static let strong = Font.Weight.semibold
}
