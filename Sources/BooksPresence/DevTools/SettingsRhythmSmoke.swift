import AppKit
import SwiftUI

private enum SettingsRhythmSmokeError: Error { case failed(String) }

private final class SettingsRowRecorder {
    var rows: [(title: String, row: CGRect, content: CGRect)] = []
}

/// Every settings row keeps one rhythm on every page and in every group: it is as tall
/// as its text and control plus the row padding, never squeezed by the page's stack.
/// Rows sit in their group with no spacing, so a row's height is the distance to the next.
@MainActor
func checkSettingsRowRhythm(model: AppModel) throws {
    let padding = 2 * ReadingMetrics.Space.m
    // Content height → every row pitch measured for rows with that content, across pages.
    var pitches: [CGFloat: Set<CGFloat>] = [:]
    var summary: [String] = []
    for dark in [false, true] {
        for category in SettingsCategory.allCases {
            let recorder = SettingsRowRecorder()
            let view = SettingsView(model: model, present: { _ in }, deleteAll: {}, uninstall: {}, initialCategory: category)
                .environment(\.nativePreviewReduceMotion, true)
                .environment(\.colorScheme, dark ? .dark : .light)
                .overlayPreferenceValue(SettingsRowFramesKey.self) { frames in
                    GeometryReader { proxy in
                        let _ = (recorder.rows = frames.map { ($0.title, proxy[$0.row], proxy[$0.content]) })
                        Color.clear
                    }
                }
            let host = NSHostingView(rootView: view)
            host.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
            // Tall enough that every page fits, as in the `settings-*-tall` previews.
            host.frame = NSRect(x: 0, y: 0, width: 960, height: 1_500)
            host.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
            host.layoutSubtreeIfNeeded()

            let page = "\(category.title) (\(dark ? "dark" : "light"))"
            let rows = recorder.rows.sorted { $0.row.minY < $1.row.minY }
            guard rows.count >= 2 else {
                throw SettingsRhythmSmokeError.failed("\(page) reported \(rows.count) settings rows; the rhythm check cannot see the page")
            }
            for row in rows {
                let expected = max(48, (row.content.height + padding).rounded())
                guard abs(row.row.height.rounded() - expected) < 0.5 else {
                    throw SettingsRhythmSmokeError.failed(
                        "\(page): \"\(row.title)\" is \(row.row.height) pt tall but its content needs \(expected) pt; the page squeezed the row")
                }
            }
            var pagePitches: [CGFloat] = []
            for (above, below) in zip(rows, rows.dropFirst()) where abs(below.row.minY - above.row.maxY) < 0.5 {
                let pitch = (below.row.minY - above.row.minY).rounded()
                pitches[above.content.height.rounded(), default: []].insert(pitch)
                pagePitches.append(pitch)
            }
            if !dark { summary.append("\(category.title) \(pagePitches.map { "\(Int($0))" }.joined(separator: "/"))") }
        }
    }
    for (content, measured) in pitches where measured.count > 1 {
        throw SettingsRhythmSmokeError.failed("Rows with \(content) pt of content are \(measured.sorted()) pt apart in different groups")
    }
    print("ui-smoke: settings rows keep one pitch per content height in every group, light and dark (pitches: \(summary.joined(separator: "; ")))")
}
