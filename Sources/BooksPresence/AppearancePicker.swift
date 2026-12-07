import SwiftUI
import BooksCore

@MainActor
struct AppearancePicker: View {
    @ObservedObject var store: ThemeStore
    let goal: DailyGoalProgress
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.nativePreviewReduceMotion) private var previewReduceMotion
    /// Appearance and Vine motion share one segment width, so the two controls line up
    /// in the trailing column. It fits "System" with its symbol.
    private static let segmentWidth: CGFloat = 90
    /// Each swatch registers its frame here; the row's one ring takes the chosen swatch's frame.
    @Namespace private var rings

    var body: some View {
        let dark = colorScheme == .dark
        let motionOff = previewReduceMotion ?? reduceMotion
        // With motion off each swatch draws its own ring and a short ease crossfades them;
        // otherwise one ring per row travels between swatches, above every swatch it crosses.
        let ringMotion = motionOff ? ReadingMotion.hover : ReadingMotion.selection
        let travelling: Namespace.ID? = motionOff ? nil : rings
        VStack(alignment: .leading, spacing: ReadingMetrics.Space.xl) {
            gardenPreview
            appearanceGroup("Color & display") {
                SettingsRow(title: "Theme", description: store.theme.name) {
                    // The supported dashboard widths fit all six palettes on one line.
                    HStack(spacing: 2) {
                        ForEach(ReadingTheme.all) { theme in
                            ThemeDot(theme: theme, dark: dark, selected: store.themeID == theme.id, ring: travelling) {
                                store.select(theme: theme.id)
                            }
                        }
                    }
                    .overlay {
                        if let travelling, ReadingTheme.all.contains(where: { $0.id == store.themeID }) {
                            SelectionRing().matchedGeometryEffect(id: ThemeDot.ringID(store.themeID), in: travelling, isSource: false)
                        }
                    }
                    .animation(ringMotion, value: store.themeID)
                }
                SettingsRow(title: "Accent color", description: store.accent?.name ?? "Theme default") {
                    HStack(spacing: 2) {
                        AccentDot(name: "Theme default", color: ReadingPalette.fixed(store.theme.colors(dark: dark, accent: nil).accent),
                                  selected: store.accentID == nil, showsDefaultMark: true, ring: travelling) { store.select(accent: nil) }
                        ForEach(AccentPreset.all) { accent in
                            AccentDot(name: accent.name, color: ReadingPalette.fixed(dark ? accent.dark : accent.light),
                                      selected: store.accentID == accent.id, ring: travelling) { store.select(accent: accent.id) }
                        }
                    }
                    .overlay {
                        if let travelling, store.accentID == nil || store.accent != nil {
                            SelectionRing().matchedGeometryEffect(id: AccentDot.ringID(store.accent?.name ?? "Theme default"),
                                                                  in: travelling, isSource: false)
                        }
                    }
                    .animation(ringMotion, value: store.accentID)
                    .help("Tints buttons, selections and the vines.")
                }
                SettingsRow(title: "Appearance", description: "System follows your Mac.") {
                    GlassSegmentedControl(
                        label: "Display mode", options: DashboardAppearance.allCases,
                        selection: Binding(get: { store.appearanceMode }, set: { store.select(appearance: $0) }),
                        title: { $0.label }, systemImage: { $0.symbol }, style: .raised,
                        minSegmentWidth: Self.segmentWidth)
                        .accessibilityIdentifier("dashboard-appearance-mode")
                }
            }
            appearanceGroup("Garden") {
                SettingsRow(title: "Vine motion", description: "Reduce Motion and Low Power use still vines.") {
                    GlassSegmentedControl(
                        label: "Garden", options: GardenMode.allCases,
                        selection: Binding(get: { store.gardenMode }, set: { store.select(garden: $0) }),
                        title: { $0.label }, style: .raised, minSegmentWidth: Self.segmentWidth)
                        .accessibilityIdentifier("dashboard-garden-mode")
                }
            }
        }
    }

    private func appearanceGroup<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            Text(title).font(ReadingType.sectionTitle).accessibilityAddTraits(.isHeader)
            VStack(alignment: .leading, spacing: 0) { content() }
        }
    }

    private var gardenPreview: some View {
        let mode = store.effectiveGardenMode(reduceMotion: previewReduceMotion ?? reduceMotion)
        return HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 5) {
                Text("Dashboard preview").font(.caption.weight(.semibold)).foregroundStyle(ReadingPalette.secondaryInk)
                Text("Reading garden").font(.system(size: 32, design: .serif))
                Text(goal.target == nil ? "\(goal.displayValue) \(goal.todayLabel)" : "\(goal.displayValue) of \(goal.targetText) today")
                    .font(.callout).foregroundStyle(ReadingPalette.secondaryInk)
                if goal.target != nil {
                    Capsule().fill(ReadingPalette.track)
                        .frame(width: 100, height: 4)
                        .overlay(alignment: .leading) {
                            Capsule().fill(ReadingPalette.accent)
                                .frame(width: 100 * min(1, max(0, goal.fraction)))
                        }
                        .accessibilityHidden(true)
                }
            }
            .padding(.leading, 22)
            Spacer(minLength: 8)
            if mode != .off {
                FieldGuideFronds(ink: ReadingPalette.accent, wash: ReadingPalette.elevated,
                                 animated: mode == .animated && GardenClock.frozenTime == nil)
                    .frame(maxWidth: 310)
                    .accessibilityHidden(true)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .frame(height: 126)
        .background(ReadingPalette.surface, in: RoundedRectangle(cornerRadius: 10))
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .accessibilityElement(children: .combine)
    }
}

private extension DashboardAppearance {
    var symbol: String {
        switch self {
        case .system: return "circle.lefthalf.filled"
        case .light: return "sun.max"
        case .dark: return "moon"
        }
    }
}

/// One theme as a small round swatch: its accent across one half, its raised surface
/// and its page colour across the other, turned to a diagonal. The name lives once in
/// the row's description and in the tooltip, not under every swatch.
private struct ThemeDot: View {
    let theme: ReadingTheme
    let dark: Bool
    let selected: Bool
    /// Given a namespace the swatch only reports its frame, and the row draws the ring.
    let ring: Namespace.ID?
    let choose: () -> Void
    @State private var hovering = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.nativePreviewReduceMotion) private var previewReduceMotion

    static func ringID(_ themeID: String) -> String { "theme-\(themeID)" }

    var body: some View {
        let colors = theme.colors(dark: dark, accent: nil)
        let motionOff = previewReduceMotion ?? reduceMotion
        Button(action: choose) {
            HStack(spacing: 0) {
                ReadingPalette.fixed(colors.accent)
                VStack(spacing: 0) {
                    ReadingPalette.fixed(colors.elevated)
                    ReadingPalette.fixed(colors.canvas)
                }
            }
            // A square turned about its centre still covers the circle it is clipped to.
            .rotationEffect(.degrees(-45))
            .frame(width: 24, height: 24)
            .clipShape(Circle())
            // Keeps a dark theme's page colour from melting into a dark page.
            .overlay(Circle().strokeBorder(ReadingPalette.ink.opacity(0.12), lineWidth: 1))
            .padding(3)
            .contentShape(Circle())
        }
        .buttonStyle(SwatchButtonStyle(hovering: hovering, motionOff: motionOff))
        .modifier(SwatchRing(selected: selected, id: Self.ringID(theme.id), namespace: ring))
        .onHover { hovering = $0 }
        .help(theme.name)
        .accessibilityLabel("Theme: \(theme.name)")
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// The ring around the chosen swatch.
struct SelectionRing: View {
    var body: some View {
        Circle().stroke(ReadingPalette.ink, lineWidth: 2)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
    }
}

/// Without a namespace a swatch draws its own ring when chosen. With one it only lends
/// its frame to the namespace, and the row draws a single ring that travels on top.
private struct SwatchRing: ViewModifier {
    let selected: Bool
    let id: String
    let namespace: Namespace.ID?

    @ViewBuilder func body(content: Content) -> some View {
        if let namespace {
            content.matchedGeometryEffect(id: id, in: namespace, isSource: true)
        } else {
            content.overlay { if selected { SelectionRing() } }
        }
    }
}

/// A swatch grows a touch under the pointer and gives under a press.
private struct SwatchButtonStyle: ButtonStyle {
    let hovering: Bool
    let motionOff: Bool

    func makeBody(configuration: Configuration) -> some View {
        let scale: CGFloat = motionOff ? 1 : (configuration.isPressed ? 0.9 : (hovering ? 1.08 : 1))
        return configuration.label
            .scaleEffect(scale)
            .animation(motionOff ? nil : ReadingMotion.press, value: configuration.isPressed)
            .animation(motionOff ? nil : ReadingMotion.hover, value: hovering)
    }
}

struct ThemeSwatch: View {
    let theme: ReadingTheme
    let dark: Bool
    let selected: Bool
    let choose: () -> Void
    @State private var hovering = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let colors = theme.colors(dark: dark, accent: nil)
        Button(action: choose) {
            VStack(alignment: .leading, spacing: 8) {
                ZStack(alignment: .topLeading) {
                    RoundedRectangle(cornerRadius: 12, style: .continuous).fill(ReadingPalette.fixed(colors.canvas))
                    HStack(spacing: 0) {
                        Rectangle().fill(ReadingPalette.fixed(colors.canvas)).frame(width: 34)
                        Rectangle().fill(ReadingPalette.fixed(colors.border)).frame(width: 1)
                        VStack(alignment: .leading, spacing: 6) {
                            Capsule().fill(ReadingPalette.fixed(colors.ink)).frame(width: 56, height: 7)
                            Capsule().fill(ReadingPalette.fixed(colors.secondaryInk)).frame(width: 78, height: 4)
                            RoundedRectangle(cornerRadius: 6, style: .continuous).fill(ReadingPalette.fixed(colors.surface))
                                .frame(height: 30)
                                .overlay(alignment: .leading) {
                                    HStack(spacing: 5) {
                                        Capsule().fill(ReadingPalette.fixed(colors.accent)).frame(width: 34, height: 6)
                                        Capsule().fill(ReadingPalette.fixed(colors.chart[1])).frame(width: 14, height: 6)
                                    }.padding(.leading, 8)
                                }
                        }
                        .padding(10)
                    }
                    VStack(alignment: .leading, spacing: 5) {
                        ForEach(0..<3, id: \.self) { index in
                            RoundedRectangle(cornerRadius: 2).fill(ReadingPalette.fixed(index == 0 ? colors.accent : colors.secondaryInk).opacity(index == 0 ? 1 : 0.5))
                                .frame(width: 16, height: 4)
                        }
                    }.padding(.leading, 9).padding(.top, 14)
                }
                .frame(height: 96)
                .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .stroke(selected ? ReadingPalette.accent : ReadingPalette.border, lineWidth: selected ? 2 : 1))
                .scaleEffect(hovering && !reduceMotion ? 1.02 : 1)
                HStack(spacing: 5) {
                    Text(theme.name).font(.callout.weight(selected ? .semibold : .regular))
                    if selected { Image(systemName: "checkmark").font(.caption.weight(.bold)).foregroundStyle(ReadingPalette.accent) }
                }
                .foregroundStyle(ReadingPalette.ink)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .animation(reduceMotion ? nil : ReadingMotion.hover, value: hovering)
        .accessibilityLabel("Theme: \(theme.name)")
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

struct AccentDot: View {
    let name: String
    let color: Color
    let selected: Bool
    var showsDefaultMark = false
    /// Given a namespace the dot only reports its frame there, and the row draws one ring
    /// that slides between dots. Without one the dot draws its own ring.
    var ring: Namespace.ID? = nil
    let choose: () -> Void
    @State private var hovering = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.nativePreviewReduceMotion) private var previewReduceMotion

    static func ringID(_ name: String) -> String { "accent-\(name)" }

    var body: some View {
        let motionOff = previewReduceMotion ?? reduceMotion
        Button(action: choose) {
            ZStack {
                Circle().fill(color).frame(width: 24, height: 24)
                if showsDefaultMark {
                    Image(systemName: "circle.lefthalf.filled").font(.system(size: 11, weight: .bold))
                        .foregroundStyle(ReadingPalette.canvas)
                }
            }
            .padding(3)
            .contentShape(Circle())
        }
        .buttonStyle(SwatchButtonStyle(hovering: hovering, motionOff: motionOff))
        .modifier(SwatchRing(selected: selected, id: Self.ringID(name), namespace: ring))
        .onHover { hovering = $0 }
        .help(name)
        .accessibilityLabel("Accent: \(name)")
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}
