import SwiftUI
import AppKit

/// Keep native menu actions and selection semantics inside a compact reading toolbar surface.
///
/// On macOS a SwiftUI `Menu` is an AppKit pull-down `NSPopUpButton` that sizes itself to its
/// label, and AppKit flattens the label to a title and image, so padding and backgrounds cannot
/// be moved inside it. The pill is therefore drawn around the native control, and an AppKit view
/// behind it hands a press anywhere else on the pill to that control, so the whole visible pill
/// opens the menu on mouse-down, just as the label does. Keyboard focus, Space/Return and
/// VoiceOver still go to the one native popup button.
struct ReadingMenuStyle: MenuStyle {
    func makeBody(configuration: Configuration) -> some View {
        ReadingMenuBody(configuration: configuration)
    }
}

private struct ReadingMenuBody: View {
    let configuration: MenuStyleConfiguration
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.isFocused) private var isFocused
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var hovering = false

    var body: some View {
        let lit = hovering && isEnabled
        Menu(configuration)
            // AppKit-backed menus do not consistently inherit a ButtonStyle.
            // Style the menu surface itself, leaving its label and popup native.
            .menuStyle(.borderlessButton)
            .buttonStyle(.borderless)
            .controlSize(.small)
            .font(ReadingType.controlLabel)
            .foregroundStyle(ReadingPalette.ink)
            .tint(ReadingPalette.ink)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, 12).padding(.vertical, 6)
            .frame(minHeight: 30)
            // Behind the native control and as large as the pill: it only receives the presses
            // that miss the control, which is to say the pill's padding.
            .background { ReadingMenuPillPress(enabled: isEnabled).accessibilityHidden(true) }
            .background(Capsule().fill(ReadingPalette.ink.opacity(lit ? 0.06 : 0)))
            .nativeMenuSurface(hovering: lit)
            .overlay(Capsule().stroke(isFocused ? ReadingPalette.accent : .clear, lineWidth: 2).allowsHitTesting(false))
            .opacity(isEnabled ? 1 : 0.42)
            .onHover { hovering = $0 }
            .animation(reduceMotion ? nil : ReadingMotion.hover, value: hovering)
    }
}

/// Receives presses on a reading menu pill around its native control and opens that control's
/// menu at once, as a press on the control does. A plain NSView, so it is not an accessibility
/// element and never takes focus.
private struct ReadingMenuPillPress: NSViewRepresentable {
    let enabled: Bool

    func makeNSView(context: Context) -> ReadingMenuPillPressView { ReadingMenuPillPressView() }

    func updateNSView(_ view: ReadingMenuPillPressView, context: Context) { view.enabled = enabled }
}

private final class ReadingMenuPillPressView: NSView {
    var enabled = true

    override func hitTest(_ point: NSPoint) -> NSView? {
        guard enabled, let superview, frame.contains(point) else { return nil }
        // The pill is a capsule; a press in the square corners outside it is not on the pill.
        let local = convert(point, from: superview)
        let radius = min(bounds.height, bounds.width) / 2
        return NSBezierPath(roundedRect: bounds, xRadius: radius, yRadius: radius).contains(local) ? self : nil
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool {
        nativeControl()?.acceptsFirstMouse(for: event) ?? false
    }

    override func mouseDown(with event: NSEvent) {
        guard let control = nativeControl() else { return super.mouseDown(with: event) }
        // Runs the popup's own menu tracking, the same path as Space or a click on its label.
        control.performClick(nil)
    }

    /// The pill's popup: the nearest enabled popup button whose centre lies inside this view.
    private func nativeControl() -> NSPopUpButton? {
        guard let window else { return nil }
        let pill = convert(bounds, to: nil)
        var scope = superview
        while let view = scope {
            if let found = Self.popup(in: view, centeredIn: pill) { return found }
            if view === window.contentView { return nil }
            scope = view.superview
        }
        return nil
    }

    private static func popup(in view: NSView, centeredIn pill: NSRect) -> NSPopUpButton? {
        if view.isHidden { return nil }
        if let button = view as? NSPopUpButton, button.isEnabled {
            let frame = button.convert(button.bounds, to: nil)
            if pill.contains(NSPoint(x: frame.midX, y: frame.midY)) { return button }
        }
        for subview in view.subviews.reversed() {
            if let found = popup(in: subview, centeredIn: pill) { return found }
        }
        return nil
    }
}

/// A compact native button treatment for reading actions. Button roles remain intact for VoiceOver,
/// keyboard activation, and destructive actions.
struct ReadingButtonStyle: PrimitiveButtonStyle {
    enum Emphasis {
        case primary
        case secondary
    }

    let emphasis: Emphasis
    let iconOnly: Bool
    let glass: Bool
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.nativePreviewOpaque) private var previewOpaque
    @Environment(\.controlSize) private var controlSize

    init(emphasis: Emphasis = .secondary, iconOnly: Bool = false, glass: Bool = true) {
        self.emphasis = emphasis
        self.iconOnly = iconOnly
        self.glass = glass
    }

    func makeBody(configuration: Configuration) -> some View {
        styled(configuration).gardenRipple()
    }

    @ViewBuilder private func styled(_ configuration: Configuration) -> some View {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *), !(previewOpaque ?? reduceTransparency), contrast != .increased {
            if emphasis == .primary {
                nativeButton(configuration)
                    .buttonStyle(.glassProminent)
                    .buttonBorderShape(.capsule)
                    .tint(configuration.role == .destructive ? ReadingPalette.warning : ReadingPalette.accent)
            } else if glass {
                // GlassButtonStyle(.clear) requires the 26.1 SDK. Apply the
                // public 26.0 effect to the same accessible Button instead.
                Button(configuration).buttonStyle(ReadingSurfaceButtonStyle(
                    emphasis: emphasis, iconOnly: iconOnly, clearGlass: true))
            } else {
                fallback(configuration)
            }
        } else {
            fallback(configuration)
        }
        #else
        fallback(configuration)
        #endif
    }

    private func nativeButton(_ configuration: Configuration) -> some View {
        let primary = emphasis == .primary
        let compact = controlSize == .small || controlSize == .mini
        // Disabled prominent glass loses its accent fill. Keeping onAccent
        // there makes the label disappear in both light and dark appearances.
        let foreground = !isEnabled ? ReadingPalette.secondaryInk :
            (primary ? ReadingPalette.onAccent : (configuration.role == .destructive ? ReadingPalette.warning : ReadingPalette.ink))
        // Set the color on the label itself: macOS glass can override an inherited
        // foreground with white when its tint is clear, even in light appearance.
        return Button(role: configuration.role, action: configuration.trigger) {
            configuration.label
                .font((compact ? Font.system(size: 12) : Font.callout).weight(primary ? .semibold : .medium))
                .foregroundStyle(foreground)
                .padding(.horizontal, 2).padding(.vertical, 4)
                .frame(minWidth: iconOnly ? 16 : 0, minHeight: iconOnly ? 16 : 0)
                .contentShape(Capsule())
        }
    }

    private func fallback(_ configuration: Configuration) -> some View {
        Button(configuration).buttonStyle(ReadingSurfaceButtonStyle(emphasis: emphasis, iconOnly: iconOnly))
    }
}

private struct ReadingSurfaceButtonStyle: ButtonStyle {
    let emphasis: ReadingButtonStyle.Emphasis
    let iconOnly: Bool
    var clearGlass = false
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        ReadingButtonStyleBody(configuration: configuration, emphasis: emphasis, iconOnly: iconOnly,
                               isEnabled: isEnabled, reduceMotion: reduceMotion, clearGlass: clearGlass)
    }
}

private struct ReadingButtonStyleBody: View {
    let configuration: ButtonStyleConfiguration
    let emphasis: ReadingButtonStyle.Emphasis
    let iconOnly: Bool
    let isEnabled: Bool
    let reduceMotion: Bool
    let clearGlass: Bool
    @Environment(\.controlSize) private var controlSize
    @Environment(\.isFocused) private var isFocused
    @Environment(\.colorSchemeContrast) private var contrast
    @State private var isHovering = false

    var body: some View {
        let destructive = configuration.role == .destructive
        let primary = emphasis == .primary
        let accent = destructive ? ReadingPalette.warning : ReadingPalette.accent
        let foreground = primary ? ReadingPalette.onAccent : (destructive ? ReadingPalette.warning : ReadingPalette.ink)
        let hovering = isHovering && isEnabled
        let compact = controlSize == .small || controlSize == .mini
        let background = primary ? accent.opacity(hovering ? 0.90 : 1) : ReadingPalette.surface

        configuration.label
            .font((compact ? Font.system(size: 12) : Font.callout).weight(primary ? .semibold : .medium))
            .foregroundStyle(foreground)
            .padding(.horizontal, iconOnly ? 9 : (compact ? 10 : 14))
            .padding(.vertical, compact ? 5 : 8)
            .frame(minWidth: iconOnly ? 32 : 0, minHeight: iconOnly ? 32 : (compact ? 28 : 36))
            .modifier(ReadingButtonSurface(clearGlass: clearGlass, background: background))
            .overlay {
                Capsule()
                    .stroke(isFocused ? ReadingPalette.accent : (primary ? .clear : accent.opacity(contrast == .increased ? 0.7 : (hovering ? 0.3 : 0.16))), lineWidth: isFocused ? 2 : 1)
            }
            .contentShape(Capsule())
            .opacity(isEnabled ? (configuration.isPressed ? 0.84 : 1) : 0.42)
            .scaleEffect(configuration.isPressed && !reduceMotion ? 0.985 : 1)
            .animation(reduceMotion ? nil : ReadingMotion.press, value: configuration.isPressed)
            .animation(reduceMotion ? nil : ReadingMotion.hover, value: isHovering)
            .onHover { isHovering = $0 }
    }
}

private struct ReadingButtonSurface: ViewModifier {
    let clearGlass: Bool
    let background: Color
    @ViewBuilder func body(content: Content) -> some View {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *), clearGlass {
            content.glassEffect(.clear, in: .capsule)
        } else {
            content.background(background, in: Capsule())
        }
        #else
        content.background(background, in: Capsule())
        #endif
    }
}
