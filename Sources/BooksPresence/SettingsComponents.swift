import SwiftUI

private struct SettingsIndexWidthKey: EnvironmentKey {
    static let defaultValue: CGFloat? = nil
}

extension EnvironmentValues {
    var settingsIndexWidth: CGFloat? {
        get { self[SettingsIndexWidthKey.self] }
        set { self[SettingsIndexWidthKey.self] = newValue }
    }
}

/// Wide pages use a margin for group titles. Both layouts retain the same field identities.
/// Groups and rows are set apart by space alone; the page carries no rules between them.
struct SettingsGroup<Content: View>: View {
    let title: String
    let content: Content
    @Environment(\.settingsIndexWidth) private var indexWidth

    init(_ title: String, @ViewBuilder content: () -> Content) {
        self.title = title
        self.content = content()
    }

    var body: some View {
        let layout = indexWidth == nil
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 5))
            : AnyLayout(HStackLayout(alignment: .top, spacing: 20))
        layout {
            Text(title)
                .font(.system(size: 19, weight: .medium, design: .serif))
                .frame(width: indexWidth, alignment: .leading)
                .padding(.top, 6)
                .accessibilityAddTraits(.isHeader)
            content.frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

/// One setting: a title, an optional description under it, and the control on the
/// trailing edge. Every settings card is a stack of these, so labels, descriptions
/// and controls line up the same way on every page. Rows have no rule between them;
/// their vertical padding is what separates one from the next.
struct SettingsRow<Control: View>: View {
    let title: String
    var description: String? = nil
    @ViewBuilder let control: () -> Control

    var body: some View {
        HStack(alignment: .center, spacing: ReadingMetrics.Space.l) {
            VStack(alignment: .leading, spacing: 3) {
                Text(title).font(.body.weight(.medium))
                if let description, !description.isEmpty {
                    Text(description).font(.callout).foregroundStyle(ReadingPalette.secondaryInk)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            control().fixedSize()
        }
        .anchorPreference(key: SettingsRowFramesKey.self, value: .bounds) { [SettingsRowFrame(title: title, content: $0, row: $0)] }
        .padding(.vertical, ReadingMetrics.Space.m)
        .frame(minHeight: 48)
        // A row is always as tall as its content. `minHeight` alone lets it shrink to
        // 48 pt when offered less. The page's stack is placed at its ideal height and
        // then shares that height out in equal parts, most flexible group last, so the
        // three Help rows on the Data page were offered too little and drew at 48 pt.
        .fixedSize(horizontal: false, vertical: true)
        .transformAnchorPreference(key: SettingsRowFramesKey.self, value: .bounds) { rows, row in
            rows = rows.map { SettingsRowFrame(title: $0.title, content: $0.content, row: row) }
        }
    }
}

/// Where a row and its text and control were placed, so the UI smoke can check that
/// every group keeps the same row rhythm. Only the UI smoke reads them.
struct SettingsRowFrame {
    let title: String
    let content: Anchor<CGRect>
    let row: Anchor<CGRect>
}

struct SettingsRowFramesKey: PreferenceKey {
    static let defaultValue: [SettingsRowFrame] = []
    static func reduce(value: inout [SettingsRowFrame], nextValue: () -> [SettingsRowFrame]) { value += nextValue() }
}

/// A line of dynamic status under a row, such as the Discord connection state.
struct SettingsStatus<Trailing: View>: View {
    let text: String
    let systemImage: String
    var warning = false
    @ViewBuilder let trailing: () -> Trailing

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: systemImage).accessibilityHidden(true)
            Text(text).fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
            trailing()
        }
        .font(.callout)
        .foregroundStyle(warning ? ReadingPalette.warning : ReadingPalette.secondaryInk)
        .padding(.bottom, ReadingMetrics.Space.m)
    }
}

extension SettingsStatus where Trailing == EmptyView {
    init(text: String, systemImage: String, warning: Bool = false) {
        self.init(text: text, systemImage: systemImage, warning: warning) { EmptyView() }
    }
}

/// A category change slides the new page a short way in the direction of travel
/// while it fades up. Nothing outgoing is kept, so there is no stacked layout and
/// no jump; Reduce Motion shows the page at once.
struct SettingsCategoryEntrance: ViewModifier {
    /// +1 when the new category is to the right of the old one, -1 when to the left, 0 for the first.
    let direction: CGFloat
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.nativePreviewReduceMotion) private var previewReduceMotion
    @State private var appeared = false

    func body(content: Content) -> some View {
        let still = previewReduceMotion ?? reduceMotion
        content
            .opacity(still || appeared ? 1 : 0)
            .offset(x: still || appeared ? 0 : direction * 16)
            .animation(still ? nil : ReadingMotion.entrance, value: appeared)
            .onAppear { appeared = true }
    }
}
