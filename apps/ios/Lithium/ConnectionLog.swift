import SwiftUI

/// What became of the phone's connection to its machine since the app began, as the library wrote it: each entry's
/// time, in the phone's own, and its words in full. It opens at its end, where what happened last is, and stays there
/// as entries come while its reader is there. Where it is kept is said at its end, so that the head takes no more of
/// the page than any other's at the largest text sizes.
struct ConnectionLog: View {
    @Environment(\.look) private var look
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var position = ScrollPosition(edge: .bottom)
    /// Its reader is at its end, as when it opens, and stays there until they scroll away from it.
    @State private var follows = true
    let machine: String
    let entries: [Logged]

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Head(title: said.log, titled: true, on: machine) {}
            ScrollView {
                // Every entry is laid out, so that the page's height is known and its end is its end.
                VStack(alignment: .leading, spacing: Size.unit * 3) {
                    ForEach(Array(entries.enumerated()), id: \.offset) { at, entry in
                        day(at)
                        laid {
                            time(entry)
                            words(entry)
                        }
                        .accessibilityElement(children: .combine)
                    }
                    Text(said.logKept)
                        .font(.sans(Size.small, relativeTo: .footnote))
                        .foregroundStyle(Color(look.tones.note))
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.top, Size.unit * 3)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .overlay(alignment: .top) { Color(look.tones.line).frame(height: Size.hairline) }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, Size.reading)
                .padding(.vertical, Size.unit * 4)
            }
            .scrollPosition($position)
            // Its room changes after it opens, as the page slides in, and so does what it holds, as entries come.
            .onScrollGeometryChange(for: CGFloat.self) {
                $0.contentSize.height + $0.contentInsets.bottom - $0.containerSize.height
            } action: { _, _ in
                if follows { position.scrollTo(edge: .bottom) }
            }
            .onScrollPhaseChange { _, now, scrolled in
                let rest = scrolled.geometry
                follows =
                    now == .idle
                    && rest.contentSize.height + rest.contentInsets.bottom - rest.visibleRect.maxY < Size.row
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .background(Color(look.tones.pane))
        .toolbarVisibility(.hidden, for: .navigationBar)
    }

    /// An entry's time beside its words, or over them at the largest text sizes, where a line beside it would hold a
    /// word or two.
    private var laid: AnyLayout {
        typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: Size.unit))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: Size.unit * 3))
    }

    /// The day, over the first entry of each: the log goes on for as long as the app runs, which can be days.
    @ViewBuilder
    private func day(_ at: Int) -> some View {
        let day = Calendar.current.startOfDay(for: entries[at].date)
        if at == 0 || day != Calendar.current.startOfDay(for: entries[at - 1].date) {
            Text(day.formatted(date: .abbreviated, time: .omitted))
                .font(.sans(Size.small, relativeTo: .footnote, face: .emphasis))
                .foregroundStyle(Color(look.palette.muted))
                .padding(.top, at == 0 ? 0 : Size.unit * 3)
                .accessibilityAddTraits(.isHeader)
        }
    }

    /// Two digits to the hour, so that every time is as wide as the next and the words beside them stand in line.
    private func time(_ entry: Logged) -> some View {
        Text(entry.date.formatted(.dateTime.hour(.twoDigits(amPM: .abbreviated)).minute(.twoDigits).second(.twoDigits)))
            .font(.sans(Size.small, relativeTo: .footnote))
            .monospacedDigit()
            .foregroundStyle(Color(look.tones.note))
            .lineLimit(1)
            .fixedSize()
    }

    private func words(_ entry: Logged) -> some View {
        Text(entry.said)
            .font(.sans(Size.step, relativeTo: .subheadline))
            .foregroundStyle(Color(look.tones.rest))
            .fixedSize(horizontal: false, vertical: true)
    }
}

extension Logged {
    fileprivate var date: Date {
        Date(timeIntervalSince1970: Double(at) / 1000)
    }
}
