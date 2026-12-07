import AppKit
import SwiftUI

// The reader's panels share one visual language. In the native reader, Appearance, Contents,
// Bookmarks, Notes and Search are all built from the pieces here, so they cannot drift apart.
// The web panels (`panels.css`) follow the same tokens for the desktop host and the note editor.

/// Panel sizes measured from Apple Books; `panels.css` carries the same tokens for the web panels.
enum ReaderPanelMetrics {
    static let width: CGFloat = 312
    static let radius: CGFloat = 18
    static let appearanceHeight: CGFloat = 424
    static let customizeHeight: CGFloat = 640
    static let listHeight: CGFloat = 722
    static let searchHeight: CGFloat = 480
    static let controlHeight: CGFloat = 44
    static let tileHeight: CGFloat = 72
    static let tileRadius: CGFloat = 14
}

/// Colours for a reader panel, taken from the page theme the reader is currently showing.
struct ReaderPanelPalette {
    let panel: Color
    let ink: Color
    let accent: Color
    let dark: Bool
    /// The same colours for AppKit views, such as the outline list.
    let nsPanel: NSColor
    let nsInk: NSColor
    let nsAccent: NSColor

    /// Mirrors the web tokens in `panels.css`.
    var secondary: Color { ink.opacity(0.88) }
    var rim: Color { ink.opacity(0.18) }
    var hairline: Color { ink.opacity(0.12) }
    var hover: Color { ink.opacity(0.08) }
    var selected: Color { accent.opacity(0.18) }
    var field: Color { panel.opacity(0.6) }
    /// The fill behind a panel's larger controls: measured #DEDEDF on a light panel, #303033 on a dark one.
    var control: Color { ink.opacity(dark ? 0.16 : 0.12) }
    var nsSecondary: NSColor { nsInk.withAlphaComponent(0.88) }
    var nsHover: NSColor { nsInk.withAlphaComponent(0.08) }
    var nsSelected: NSColor { nsAccent.withAlphaComponent(0.18) }

    init(appearance: [String: Any]) {
        func rgb(_ hex: String?) -> (Double, Double, Double)? {
            guard let hex, hex.hasPrefix("#"), hex.count == 7, let value = UInt32(hex.dropFirst(), radix: 16) else { return nil }
            return (Double((value >> 16) & 255) / 255, Double((value >> 8) & 255) / 255, Double(value & 255) / 255)
        }
        func color(_ value: (Double, Double, Double)) -> Color { Color(.sRGB, red: value.0, green: value.1, blue: value.2, opacity: 1) }
        let background = rgb(appearance["panelColor"] as? String) ?? rgb(appearance["backgroundColor"] as? String) ?? (0.94, 0.97, 0.95)
        let text = rgb(appearance["textColor"] as? String) ?? (0.09, 0.24, 0.2)
        let accentRGB = rgb(appearance["accentColor"] as? String) ?? text
        func ns(_ value: (Double, Double, Double)) -> NSColor { NSColor(srgbRed: value.0, green: value.1, blue: value.2, alpha: 1) }
        panel = color(background); nsPanel = ns(background)
        ink = color(text); nsInk = ns(text)
        accent = color(accentRGB); nsAccent = ns(accentRGB)
        // Relative luminance decides the control scheme so system sliders and menus stay legible.
        func luminance(_ c: (Double, Double, Double)) -> Double {
            func linear(_ v: Double) -> Double { v <= 0.03928 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4) }
            return 0.2126 * linear(c.0) + 0.7152 * linear(c.1) + 0.0722 * linear(c.2)
        }
        dark = luminance(background) < 0.25
    }
}

private struct ReaderPaletteKey: EnvironmentKey {
    static let defaultValue = ReaderPanelPalette(appearance: [:])
}

private struct ReaderPanelOnGlassKey: EnvironmentKey { static let defaultValue = false }

extension EnvironmentValues {
    var readerPalette: ReaderPanelPalette {
        get { self[ReaderPaletteKey.self] }
        set { self[ReaderPaletteKey.self] = newValue }
    }
    /// True inside a `ReaderPopup` whose window is the system's Liquid Glass (macOS 26), which then is the panel's surface.
    var readerPanelOnGlass: Bool {
        get { self[ReaderPanelOnGlassKey.self] }
        set { self[ReaderPanelOnGlassKey.self] = newValue }
    }
}

/// The surface behind every reader panel. On macOS 26 the popup window is Liquid Glass tinted with the theme's
/// panel colour, and this adds nothing. Before that, with Reduce Transparency or Increase Contrast, and in
/// previews, it is the theme's solid panel colour with a crisp rim, so the page's text never shows through.
private struct ReaderGlass: ViewModifier {
    @Environment(\.readerPalette) private var palette
    @Environment(\.readerPanelOnGlass) private var onGlass
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.colorSchemeContrast) private var contrast

    @ViewBuilder func body(content: Content) -> some View {
        if onGlass && !reduceTransparency && contrast != .increased {
            // The glass draws its own edge and highlight; a rim here would sit inside it as a second outline.
            content
        } else {
            solid(content)
        }
    }

    private func solid(_ content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: ReaderPanelMetrics.radius, style: .continuous)
        return content
            .background(shape.fill(palette.panel))
            .overlay {
                shape.strokeBorder(LinearGradient(colors: [palette.dark ? .white.opacity(0.22) : .white.opacity(0.9), palette.rim],
                                                  startPoint: .top, endPoint: .bottom), lineWidth: 1)
                    .allowsHitTesting(false)
            }
            .overlay {
                shape.strokeBorder(palette.rim, lineWidth: 0.5).allowsHitTesting(false)
            }
            .clipShape(shape)
    }
}

/// The panel frame: title and close button, a body and an optional footer. The body scrolls unless it is a
/// list that scrolls itself.
struct ReaderPanelFrame<Content: View, Footer: View>: View {
    let title: String
    let close: () -> Void
    let scrolls: Bool
    let content: Content
    let footer: Footer
    @Environment(\.readerPalette) private var palette

    init(title: String, close: @escaping () -> Void, scrolls: Bool = true,
         @ViewBuilder content: () -> Content, @ViewBuilder footer: () -> Footer) {
        self.title = title; self.close = close; self.scrolls = scrolls
        self.content = content(); self.footer = footer()
    }

    var body: some View {
        VStack(spacing: 0) {
            // A centred title, as in Books, with space rather than a rule under it: on glass a hairline reads as a seam.
            // Escape and a click outside close the panel; the button stays for VoiceOver.
            ZStack {
                Text(title).font(.system(size: 14, weight: .semibold)).foregroundStyle(palette.ink).accessibilityAddTraits(.isHeader)
                Button(action: close) { Color.clear.frame(width: 1, height: 1) }
                    .buttonStyle(.plain).frame(width: 1, height: 1).frame(maxWidth: .infinity, alignment: .trailing)
                    .accessibilityLabel("Close \(title.lowercased())")
                    .keyboardShortcut(.cancelAction)
            }
            .padding(.top, 15).padding(.bottom, 9)
            if scrolls {
                ScrollView {
                    VStack(alignment: .leading, spacing: 0) { content }
                        .padding(.horizontal, 13).padding(.top, 6).padding(.bottom, 13)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            } else {
                content.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            }
            if Footer.self != EmptyView.self {
                Rectangle().fill(palette.hairline).frame(height: 1)
                footer.padding(.horizontal, 20).padding(.vertical, 12)
            }
        }
        .foregroundStyle(palette.ink)
        .modifier(ReaderGlass())
    }
}

extension ReaderPanelFrame where Footer == EmptyView {
    init(title: String, close: @escaping () -> Void, scrolls: Bool = true, @ViewBuilder content: () -> Content) {
        self.init(title: title, close: close, scrolls: scrolls, content: content, footer: { EmptyView() })
    }
}

/// What an empty list shows: a quiet symbol over a short line, centred in the panel, as the system's empty states are.
struct ReaderPanelEmptyState: View {
    let symbol: String
    let text: String
    var loading = false
    @Environment(\.readerPalette) private var palette

    var body: some View {
        VStack(spacing: 10) {
            if loading {
                ProgressView().controlSize(.small)
            } else {
                Image(systemName: symbol).font(.system(size: 26, weight: .light)).foregroundStyle(palette.ink.opacity(0.45))
                    .accessibilityHidden(true)
            }
            if !text.isEmpty {
                Text(text).font(.system(size: 13)).foregroundStyle(palette.secondary)
                    .multilineTextAlignment(.center).fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(.horizontal, 36).padding(.bottom, 28)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .accessibilityElement(children: .combine)
    }
}

private struct HoverBackground<S: InsettableShape>: ViewModifier {
    let shape: S
    let color: Color
    @State private var hovering = false
    func body(content: Content) -> some View {
        content.background(shape.fill(hovering ? color : .clear)).onHover { hovering = $0 }
    }
}

extension View {
    fileprivate func hoverBackground<S: InsettableShape>(_ shape: S, _ color: Color) -> some View { modifier(HoverBackground(shape: shape, color: color)) }
}

/// A titled group of controls, separated from the next group by a hairline.
struct ReaderPanelSection<Content: View>: View {
    let title: String
    var showsDivider = true
    @ViewBuilder let content: Content
    @Environment(\.readerPalette) private var palette

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            Text(title.uppercased()).font(.system(size: 11, weight: .semibold)).tracking(0.8)
                .foregroundStyle(palette.secondary).accessibilityAddTraits(.isHeader)
            content
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.top, 2).padding(.bottom, 22)
        .overlay(alignment: .bottom) { if showsDivider { Rectangle().fill(palette.hairline).frame(height: 1) } }
        .padding(.bottom, showsDivider ? 22 : 0)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(title)
    }
}

/// A control's name on the left and its current value on the right.
struct ReaderControlLabel: View {
    let title: String
    var value: String?
    @Environment(\.readerPalette) private var palette
    var body: some View {
        HStack {
            Text(title).font(.system(size: 12, weight: .medium))
            Spacer(minLength: 8)
            if let value { Text(value).font(.system(size: 12)).monospacedDigit().foregroundStyle(palette.secondary) }
        }
        .accessibilityHidden(true)
    }
}

/// A short set of exclusive choices, always visible. Used for Margins, Weight, Alignment and the like.
struct ReaderSegmented: View {
    let label: String
    let options: [(id: String, title: String)]
    let selection: String?
    let select: (String) -> Void
    @Environment(\.readerPalette) private var palette

    var body: some View {
        HStack(spacing: 2) {
            ForEach(options, id: \.id) { option in
                let on = option.id == selection
                Button { select(option.id) } label: {
                    Text(option.title).font(.system(size: 12, weight: on ? .semibold : .regular))
                        .frame(maxWidth: .infinity, minHeight: 32).contentShape(Rectangle())
                }
                .buttonStyle(ReaderSegmentStyle(on: on))
                .accessibilityLabel(option.title)
                .accessibilityAddTraits(on ? .isSelected : [])
            }
        }
        .padding(3)
        .background(RoundedRectangle(cornerRadius: ReadingMetrics.Radius.control, style: .continuous).fill(palette.hover))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(label)
    }
}

private struct ReaderSegmentStyle: ButtonStyle {
    let on: Bool
    @Environment(\.readerPalette) private var palette
    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        configuration.label
            .foregroundStyle(on ? palette.ink : palette.secondary)
            .background(shape.fill(on ? palette.selected : .clear))
            .overlay(shape.strokeBorder(on ? palette.accent.opacity(0.45) : .clear, lineWidth: 1))
            .hoverBackground(shape, on ? .clear : palette.hover)
            .opacity(configuration.isPressed ? 0.8 : 1)
    }
}

/// A larger, labelled choice with a drawn picture, like the Reading mode tiles.
struct ReaderTileChoice<Glyph: View>: View {
    let title: String
    let hint: String
    let on: Bool
    let select: () -> Void
    @ViewBuilder let glyph: Glyph
    @Environment(\.readerPalette) private var palette

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: ReadingMetrics.Radius.control, style: .continuous)
        Button(action: select) {
            VStack(spacing: 7) {
                glyph.frame(height: 44).frame(maxWidth: .infinity)
                    .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(palette.hover))
                Text(title).font(.system(size: 11, weight: on ? .semibold : .regular))
            }
            .padding(.horizontal, 6).padding(.top, 8).padding(.bottom, 8)
            .foregroundStyle(on ? palette.ink : palette.secondary)
            .background(shape.fill(on ? palette.selected : .clear))
            .overlay(shape.strokeBorder(on ? palette.accent : palette.rim, lineWidth: on ? 1.5 : 1))
            .hoverBackground(shape, on ? .clear : palette.hover)
            .contentShape(shape)
        }
        .buttonStyle(.plain)
        .help(hint)
        .accessibilityLabel(title)
        .accessibilityHint(hint)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

/// A slider with its name and value above it.
struct ReaderSliderRow: View {
    let title: String
    let valueText: String
    let value: Binding<Double>
    let range: ClosedRange<Double>
    let step: Double
    @Environment(\.readerPalette) private var palette

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ReaderControlLabel(title: title, value: valueText)
            // A stepped SwiftUI slider draws tick marks on macOS, so the step is applied to the value instead.
            Slider(value: Binding(get: { value.wrappedValue }, set: { value.wrappedValue = min(range.upperBound, max(range.lowerBound, (($0 - range.lowerBound) / step).rounded() * step + range.lowerBound)) }), in: range)
                .tint(palette.accent)
                .accessibilityLabel(title).accessibilityValue(valueText)
        }
    }
}

/// A switch with its name on the left, like the web panel's Focus reading row.
struct ReaderToggleRow: View {
    let title: String
    let isOn: Binding<Bool>
    @Environment(\.readerPalette) private var palette
    var body: some View {
        HStack {
            Text(title).font(.system(size: 12, weight: .medium))
            Spacer(minLength: 8)
            Toggle(title, isOn: isOn).labelsHidden().toggleStyle(.switch).tint(palette.accent)
        }
        .accessibilityElement(children: .combine)
    }
}

// MARK: - Popup window

/// A borderless panel that holds one reader panel under the toolbar. It replaces `NSPopover`,
/// whose system material is far milkier than the reader's glass and cannot be tuned.
@MainActor final class ReaderPopupPanel: NSPanel {
    var dismiss: (() -> Void)?
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }
    override func cancelOperation(_ sender: Any?) { dismiss?() }
}

@MainActor final class ReaderPopup: NSObject {
    let panel: ReaderPopupPanel
    private let effect = NSVisualEffectView()
    /// On macOS 26, the system's Liquid Glass (`NSGlassEffectView`), holding the panel's content.
    private let glass: NSView?
    private let container = NSView()
    private var size = NSSize(width: 380, height: 600)
    private weak var owner: NSWindow?
    private var localMonitor: Any?
    private var globalMonitor: Any?
    private var resignObserver: NSObjectProtocol?
    /// Set when a click landed on the control that opens this panel, so the same click does not reopen it.
    private(set) var swallowReopen = false
    /// Counts each time the panel opens, so work started while it was open can tell whether it is still the same opening.
    private(set) var session = 0
    private var shownAt = Date()
    var anchorHit: ((NSEvent) -> Bool)?
    var didShow: (() -> Void)?
    var didClose: (() -> Void)?
    /// Told whenever the panel opens or closes.
    var didChange: (() -> Void)?

    var isShown: Bool { panel.isVisible }
    var window: NSWindow? { panel }
    var contentView: NSView? { container }
    /// Whether the panel's surface is Liquid Glass rather than the theme's solid colour.
    var onGlass: Bool { glass != nil }
    var animates: Bool {
        get { panel.animationBehavior != .none }
        set { panel.animationBehavior = newValue ? .utilityWindow : .none }
    }

    override init() {
        panel = ReaderPopupPanel(contentRect: NSRect(origin: .zero, size: size), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        // Looked up at run time rather than named, so a build from an SDK older than macOS 26 (such as
        // Command Line Tools only) still gets the glass on macOS 26, instead of silently falling back to solid.
        let glass = (NSClassFromString("NSGlassEffectView") as? NSObject.Type)?.init() as? NSView
        if let glass, glass.responds(to: NSSelectorFromString("setCornerRadius:")) {
            glass.setValue(ReaderPanelMetrics.radius, forKey: "cornerRadius")
        }
        self.glass = glass
        super.init()
        panel.isReleasedWhenClosed = false
        panel.isOpaque = false; panel.backgroundColor = .clear; panel.hasShadow = true
        panel.hidesOnDeactivate = false; panel.level = .normal
        // Over a full-screen reader the panel must belong to that space: without this, macOS drops it
        // when the full-screen toolbar slides away, so it vanished as soon as the pointer left it.
        panel.collectionBehavior = [.fullScreenAuxiliary, .moveToActiveSpace]
        panel.dismiss = { [weak self] in self?.close("Escape") }
        panel.setAccessibilityLabel("Appearance")
        container.wantsLayer = true
        container.layer?.cornerRadius = ReaderPanelMetrics.radius
        container.layer?.cornerCurve = .continuous
        container.layer?.masksToBounds = true
        if let glass {
            glass.autoresizingMask = [.width, .height]
            container.addSubview(glass)
        } else {
            // Before macOS 26: a light behind-window blur under the SwiftUI panel's solid colour.
            effect.material = .popover; effect.blendingMode = .behindWindow; effect.state = .active
            effect.autoresizingMask = [.width, .height]
            container.addSubview(effect)
        }
        panel.contentView = container
    }

    func install<V: View>(_ root: V, size: NSSize) {
        self.size = size
        let host = NSHostingView(rootView: root.environment(\.readerPanelOnGlass, onGlass))
        host.autoresizingMask = [.width, .height]
        // The panel sets its own size (`show`, `setHeight`). Left to itself the hosting view pushes its
        // content's ideal size onto the window, which grew Search and Notes past their heights and cut off the title.
        host.sizingOptions = []
        panel.setContentSize(size)
        container.frame = NSRect(origin: .zero, size: size)
        // The glass or blur is a background sibling, not the content's parent, so the content keeps the panel's frame.
        container.subviews.filter { $0 !== effect && $0 !== glass }.forEach { $0.removeFromSuperview() }
        container.addSubview(host)
        glass?.frame = container.bounds; effect.frame = container.bounds; host.frame = container.bounds
    }

    /// Changes the panel's height, keeping its top edge where it is.
    func setHeight(_ height: CGFloat) {
        guard height != size.height else { return }
        size.height = height
        guard isShown, let owner else { return }
        let top = panel.frame.maxY
        let fitted = min(height, max(260, top - owner.frame.minY - 16))
        panel.setContentSize(NSSize(width: size.width, height: fitted))
        panel.setFrameTopLeftPoint(NSPoint(x: panel.frame.minX, y: top))
        panel.invalidateShadow()
    }

    /// What VoiceOver calls the panel.
    func setTitle(_ title: String) { panel.setAccessibilityLabel(title); panel.title = title }

    /// Follows the page's theme: its lightness for the system controls, and its panel colour tinting the glass.
    func apply(_ palette: ReaderPanelPalette) {
        let appearance = NSAppearance(named: palette.dark ? .darkAqua : .aqua)
        if panel.appearance?.name != appearance?.name { panel.appearance = appearance }
        // Enough of the theme that the panel belongs to the page, little enough that it still reads as glass.
        if let glass, glass.responds(to: NSSelectorFromString("setTintColor:")) {
            let tint = palette.nsPanel.withAlphaComponent(palette.dark ? 0.55 : 0.5)
            if glass.value(forKey: "tintColor") as? NSColor != tint { glass.setValue(tint, forKey: "tintColor") }
        }
    }

    /// Opens under `anchor` (a toolbar button, in screen coordinates) when given, otherwise at the window's top right.
    func show(over owner: NSWindow, below anchor: NSRect? = nil) {
        guard !isShown else { return }
        self.owner = owner
        session += 1; shownAt = Date()
        let area = owner.contentLayoutRect
        let contentTop = owner.convertToScreen(NSRect(x: area.minX, y: area.maxY, width: 0, height: 0)).origin.y
        var top = contentTop - 8
        var left = owner.frame.maxX - 12 - size.width
        if let anchor {
            left = anchor.midX - size.width / 2
            top = min(anchor.minY - 6, contentTop - 4)
        }
        left = max(owner.frame.minX + 8, min(left, owner.frame.maxX - size.width - 8))
        let height = min(size.height, max(260, top - owner.frame.minY - 16))
        panel.setContentSize(NSSize(width: size.width, height: height))
        panel.setFrameTopLeftPoint(NSPoint(x: left, y: top))
        effect.isHidden = NSWorkspace.shared.accessibilityDisplayShouldReduceTransparency
        owner.addChildWindow(panel, ordered: .above)
        panel.makeKeyAndOrderFront(nil)
        panel.invalidateShadow()
        installMonitors()
        let opened = "open \(panel.title) #\(session) appActive=\(NSApp.isActive) ownerKey=\(owner.isKeyWindow) panelKey=\(panel.isKeyWindow)"
        Self.note(opened)
        didShow?(); didChange?()
    }

    /// Why panels open and close, in the unified log:
    /// `/usr/bin/log show --last 10m --predicate 'process == "BooksPresence" && eventMessage CONTAINS "[reader-panels]"'`.
    static func note(_ message: String) { NSLog("[reader-panels] %@", message) }

    /// `reason` names an event the panel watches; otherwise the caller is recorded.
    func close(_ reason: String? = nil, file: StaticString = #fileID, line: UInt = #line) {
        guard isShown else { return }
        let why = reason ?? "\(file):\(line)"
        let closed = "close \(panel.title) #\(session) after \(String(format: "%.2f", Date().timeIntervalSince(shownAt)))s: \(why)"
        Self.note(closed)
        removeMonitors()
        let wasKey = panel.isKeyWindow
        owner?.removeChildWindow(panel)
        panel.orderOut(nil)
        if wasKey { owner?.makeKey() }
        didClose?(); didChange?()
    }

    func consumeReopenSuppression() -> Bool {
        defer { swallowReopen = false }
        return swallowReopen
    }

    private func installMonitors() {
        removeMonitors()
        let clicks: NSEvent.EventTypeMask = [.leftMouseDown, .rightMouseDown, .otherMouseDown]
        localMonitor = NSEvent.addLocalMonitorForEvents(matching: clicks) { [weak self] event in
            guard let self, isShown, let hit = event.window, hit !== panel else { return event }
            // The colour panel and menus belong to this panel's controls.
            let name = String(describing: type(of: hit))
            if hit === NSColorPanel.shared || name.contains("Menu") || name.contains("Popup") { return event }
            // The button that opened the panel may sit in the reader window or, in full screen, in the
            // toolbar's own window; `anchorHit` checks the window, so both count as the same button.
            let onAnchor = anchorHit?(event) == true
            if onAnchor {
                swallowReopen = true
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.6) { [weak self] in self?.swallowReopen = false }
            }
            close("click in \(name)\(hit === owner ? " (reader)" : "")\(onAnchor ? " on its own button" : "") type=\(event.type.rawValue) count=\(event.clickCount)")
            return event
        }
        globalMonitor = NSEvent.addGlobalMonitorForEvents(matching: clicks) { [weak self] event in
            let why = "click in another app (frontmost \(NSWorkspace.shared.frontmostApplication?.bundleIdentifier ?? "?")) type=\(event.type.rawValue)"
            Task { @MainActor [weak self] in self?.close(why) }
        }
        // Close when the person moves to another app, but not on a blip. On macOS 26 the system brings the app
        // forward again a moment after a panel takes key, and the app is inactive for about 25 ms on the way:
        // closing on the notification itself shut the panel right after it opened. So wait, then look again.
        resignObserver = NotificationCenter.default.addObserver(forName: NSApplication.didResignActiveNotification, object: nil, queue: .main) { [weak self] _ in
            Task { @MainActor [weak self] in
                guard let self else { return }
                let opening = session
                try? await Task.sleep(nanoseconds: 300_000_000)
                guard isShown, session == opening else { return }
                if NSApp.isActive { Self.note("kept \(panel.title) #\(session): app was inactive only briefly"); return }
                close("app resigned active (frontmost \(NSWorkspace.shared.frontmostApplication?.bundleIdentifier ?? "?"))")
            }
        }
    }

    private func removeMonitors() {
        if let localMonitor { NSEvent.removeMonitor(localMonitor) }
        if let globalMonitor { NSEvent.removeMonitor(globalMonitor) }
        if let resignObserver { NotificationCenter.default.removeObserver(resignObserver) }
        localMonitor = nil; globalMonitor = nil; resignObserver = nil
    }
}
