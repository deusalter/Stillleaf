import AppKit
import SwiftUI

private enum SegmentedMotionError: Error { case renderFailed }

/// Samples the raised segmented control while its thumb travels, so the slide (and the
/// Reduce Motion crossfade) can be reviewed frame by frame without a screen recording.
/// `--render-ui <dir> --offscreen --preview-filter segmented-motion`
@MainActor
func renderSegmentedMotion(to destination: URL) throws {
    try FileManager.default.createDirectory(at: destination, withIntermediateDirectories: true)
    final class Choice: ObservableObject { @Published var mode = DashboardAppearance.system }
    struct Probe: View {
        @ObservedObject var choice: Choice
        let reduceMotion: Bool
        var body: some View {
            GlassSegmentedControl(label: "Display mode", options: DashboardAppearance.allCases, selection: $choice.mode,
                                  title: { $0.label }, systemImage: { mode in
                                      switch mode {
                                      case .system: return "circle.lefthalf.filled"
                                      case .light: return "sun.max"
                                      case .dark: return "moon"
                                      }
                                  }, style: .raised, minSegmentWidth: 90)
                .environment(\.nativePreviewReduceMotion, reduceMotion)
                .padding(14)
                .background(ReadingPalette.canvas)
        }
    }
    try renderRingMotion(to: destination)
    for dark in [false, true] {
        for reduceMotion in [false, true] {
            let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
            NSApp.appearance = appearance
            let choice = Choice()
            let size = NSSize(width: 312, height: 62)
            let window = NSWindow(contentRect: NSRect(origin: .zero, size: size), styleMask: [.borderless], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.appearance = appearance
            let hosting = NSHostingView(rootView: Probe(choice: choice, reduceMotion: reduceMotion)
                .environment(\.colorScheme, dark ? .dark : .light))
            hosting.frame = NSRect(origin: .zero, size: size)
            window.contentView = hosting
            if !CommandLine.arguments.contains("--offscreen") { window.orderBack(nil) }
            hosting.layoutSubtreeIfNeeded()
            RunLoop.current.run(until: Date().addingTimeInterval(0.4))
            choice.mode = .dark
            let started = Date()
            for time in [0.0, 0.05, 0.10, 0.15, 0.22, 0.45] {
                RunLoop.current.run(until: started.addingTimeInterval(time))
                hosting.layoutSubtreeIfNeeded(); hosting.displayIfNeeded()
                guard let bitmap = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else { throw SegmentedMotionError.renderFailed }
                hosting.cacheDisplay(in: hosting.bounds, to: bitmap)
                let name = "segmented-\(dark ? "dark" : "light")\(reduceMotion ? "-reduced" : "")-\(Int(time * 1000))ms.png"
                try bitmap.representation(using: .png, properties: [:])?.write(to: destination.appendingPathComponent(name))
            }
            window.contentView = nil
            window.close()
        }
    }
}

/// The accent ring travelling right and then left along a row of swatches.
@MainActor
private func renderRingMotion(to destination: URL) throws {
    final class Choice: ObservableObject { @Published var index = 1 }
    struct Probe: View {
        @ObservedObject var choice: Choice
        @Namespace private var rings
        var body: some View {
            HStack(spacing: 2) {
                ForEach(Array(AccentPreset.all.enumerated()), id: \.offset) { index, accent in
                    AccentDot(name: accent.name, color: ReadingPalette.fixed(accent.light),
                              selected: choice.index == index, ring: rings) { choice.index = index }
                }
            }
            .overlay {
                SelectionRing().matchedGeometryEffect(id: AccentDot.ringID(AccentPreset.all[choice.index].name),
                                                      in: rings, isSource: false)
            }
            .animation(ReadingMotion.selection, value: choice.index)
            .padding(14)
            .background(ReadingPalette.canvas)
        }
    }
    NSApp.appearance = NSAppearance(named: .aqua)
    let choice = Choice()
    let size = NSSize(width: 300, height: 58)
    let window = NSWindow(contentRect: NSRect(origin: .zero, size: size), styleMask: [.borderless], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    let hosting = NSHostingView(rootView: Probe(choice: choice).environment(\.colorScheme, .light))
    hosting.frame = NSRect(origin: .zero, size: size)
    window.contentView = hosting
    defer { window.contentView = nil; window.close() }
    hosting.layoutSubtreeIfNeeded()
    RunLoop.current.run(until: Date().addingTimeInterval(0.4))
    for (direction, target) in [("right", 6), ("left", 1)] {
        choice.index = target
        let started = Date()
        for time in [0.0, 0.06, 0.12, 0.45] {
            RunLoop.current.run(until: started.addingTimeInterval(time))
            hosting.layoutSubtreeIfNeeded(); hosting.displayIfNeeded()
            guard let bitmap = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else { throw SegmentedMotionError.renderFailed }
            hosting.cacheDisplay(in: hosting.bounds, to: bitmap)
            try bitmap.representation(using: .png, properties: [:])?
                .write(to: destination.appendingPathComponent("ring-\(direction)-\(Int(time * 1000))ms.png"))
        }
    }
}
