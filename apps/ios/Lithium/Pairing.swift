import SwiftUI

/// Where the app begins until this phone is paired with a machine: the mark, how to pair, a button that pastes a
/// pairing link, how pairing goes, and the version at the foot. A link scanned with the Camera opens the app with it,
/// and pairs as a pasted one does. The paste button is the system's, which pastes without asking leave, since it is
/// the user's own tap that pastes.
struct Pairing: View {
    @Environment(\.look) private var look
    @Environment(Phone.self) private var phone

    var body: some View {
        // At the larger text sizes the page is taller than the screen, and scrolls.
        GeometryReader { screen in
            ScrollView {
                page.frame(maxWidth: .infinity, minHeight: screen.size.height)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
        .background(Color(look.tones.base))
    }

    private var page: some View {
        VStack(spacing: 0) {
            Spacer()
            Image("Mark")
                .resizable()
                .frame(width: 52, height: 52)
                .foregroundStyle(Color(look.palette.foreground))
                .accessibilityHidden(true)
            Text(said.pair)
                .font(.sans(Size.headline, relativeTo: .title2))
                .fontWeight(.emphasis)
                .foregroundStyle(Color(look.palette.foreground))
                .multilineTextAlignment(.center)
                .padding(.top, Size.unit * 5)
            Text(said.pairHow)
                .font(.sans(Size.text, relativeTo: .body))
                .foregroundStyle(Color(look.palette.muted))
                .multilineTextAlignment(.center)
                .lineSpacing(Size.unit)
                .padding(.top, Size.unit * 4)
            Text(verbatim: said.pairCommand)
                .font(.mono(Size.code, relativeTo: .body))
                .lineLimit(1)
                .minimumScaleFactor(0.5)
                .foregroundStyle(Color(look.palette.foreground))
                .textSelection(.enabled)
                .padding(.horizontal, Size.unit * 4)
                .padding(.vertical, Size.unit * 3)
                .background(Color(look.tones.field), in: .rect(cornerRadius: Round.block))
                .overlay {
                    RoundedRectangle(cornerRadius: Round.block)
                        .strokeBorder(Color(look.tones.line), lineWidth: Size.hairline)
                }
                .padding(.top, Size.unit * 6)
            PasteButton(payloadType: String.self) { pasted in
                guard let link = pasted.first else { return }
                Task { @MainActor in phone.pairWith(link) }
            }
            .buttonBorderShape(.roundedRectangle(radius: Round.row))
            .tint(Color(look.palette.fill))
            .disabled(phone.pairing == .working)
            .padding(.top, Size.unit * 6)
            Going(pairing: phone.pairing, untold: phone.untold)
                .padding(.top, Size.unit * 5)
            Spacer()
            Text(said.version)
                .font(.sans(Size.small, relativeTo: .footnote))
                .foregroundStyle(Color(look.tones.note))
                .padding(.bottom, Size.unit * 2)
        }
        .padding(.horizontal, Size.margin)
    }
}

/// How pairing goes: while it waits for a link, nothing, or that the machine forgotten last could not be told; a word
/// while the machine is asked; and why it did not pair. The line keeps its room either way, so that the page does not
/// move as it changes.
private struct Going: View {
    @Environment(\.look) private var look
    let pairing: Phone.Pairing
    let untold: String?

    var body: some View {
        Group {
            switch pairing {
            case .waiting:
                Text(verbatim: untold ?? " ").foregroundStyle(Color(look.palette.muted))
            case .working:
                HStack(spacing: Size.unit * 2) {
                    ProgressView().tint(Color(look.palette.muted))
                    Text(said.pairing).foregroundStyle(Color(look.palette.muted))
                }
            case .refused(let reason):
                Text(reason).foregroundStyle(Color(look.palette.error))
            }
        }
        .font(.sans(Size.small, relativeTo: .footnote))
        .multilineTextAlignment(.center)
        .lineSpacing(Size.unit / 2)
        .accessibilityElement(children: .combine)
    }
}
