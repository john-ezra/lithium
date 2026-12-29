import SwiftUI

/// Where the app begins until this phone is paired with a machine: the mark and the name, how to pair, and the
/// version at the foot. It says how pairing goes and does nothing yet.
struct Pairing: View {
    @Environment(\.look) private var look
    private let libraryVersion = version()

    var body: some View {
        VStack(spacing: 0) {
            Spacer()
            Image("Mark")
                .resizable()
                .frame(width: 52, height: 52)
                .foregroundStyle(Color(look.palette.foreground))
                .accessibilityHidden(true)
            Text("Lithium")
                .font(.sans(Size.headline, relativeTo: .title2))
                .fontWeight(.emphasis)
                .foregroundStyle(Color(look.palette.foreground))
                .padding(.top, Size.unit * 5)
            Text("To pair this phone with a machine, run this command there and scan the code it prints.")
                .font(.sans(Size.text, relativeTo: .body))
                .foregroundStyle(Color(look.palette.muted))
                .multilineTextAlignment(.center)
                .lineSpacing(Size.unit)
                .padding(.top, Size.unit * 4)
            Text(verbatim: "lithium pair --phone")
                .font(.mono(Size.code, relativeTo: .body))
                .foregroundStyle(Color(look.palette.foreground))
                .padding(.horizontal, Size.unit * 4)
                .padding(.vertical, Size.unit * 3)
                .background(Color(look.tones.field), in: .rect(cornerRadius: Round.block))
                .overlay {
                    RoundedRectangle(cornerRadius: Round.block)
                        .strokeBorder(Color(look.tones.line), lineWidth: Size.hairline)
                }
                .padding(.top, Size.unit * 6)
            Spacer()
            Text("Version \(libraryVersion)")
                .font(.sans(Size.small, relativeTo: .footnote))
                .foregroundStyle(Color(look.tones.note))
                .padding(.bottom, Size.unit * 2)
        }
        .padding(.horizontal, Size.margin)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color(look.tones.base))
    }
}
