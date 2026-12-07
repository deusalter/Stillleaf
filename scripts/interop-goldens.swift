import BooksCore
import Foundation

// Writes the golden files the Windows app is checked against: what the Mac's own store produces.
// Usage (scripts/check-local.sh and .github/workflows/windows.yml compile it against BooksCore):
//   interop-goldens <output folder>
//
// Writes, into the folder:
//   archive.json     a JSON export covering every row type, typed event, correction and legacy value
//   history.sqlite   the same journal as a backup (the Mac's schema)
//   tombstones.json  sync tombstones as FolderSync writes them
//   canonical.json   for each row, the exact bytes the Mac compares (sorted keys, ms dates), keyed by table/id
//
// Dates carry fractional milliseconds on purpose: the Mac compares rows by their re-encoded bytes, so a
// Windows round trip that drops a single bit of a date would turn every sync into a conflict.

@main
enum InteropGoldens {
    static func main() throws {
        guard CommandLine.arguments.count == 2 else {
            FileHandle.standardError.write("usage: interop-goldens <output folder>\n".data(using: .utf8)!)
            exit(2)
        }
        let output = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
        try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)
        let work = FileManager.default.temporaryDirectory.appendingPathComponent("interop-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: work, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: work) }

        let store = try ReadingStore(url: work.appendingPathComponent("history.sqlite"))
        func at(_ seconds: Double) -> Date { Date(timeIntervalSinceReferenceDate: 786_000_000 + seconds) }
        let zone = "Europe/London"

        // Books: an imported EPUB, a manual paperback with a published length, and an audiobook.
        let epub = BookRecord(id: "epub:" + String(repeating: "ab", count: 32), title: "Quiet Hours", author: "A. Writer, B. Writer",
                              source: "stillleaf-epub", observedAt: at(0.000_123_4), coverPath: "/Users/sample/cover.png",
                              coverSource: "epub")
        let paper = BookRecord(id: "manual:7E57AB1E-0000-4000-8000-000000000001", title: "Field Notes", source: "manual",
                               observedAt: at(1.5), trackingExcluded: true, pageCount: 312)
        let audio = BookRecord(id: "audio:7E57AB1E-0000-4000-8000-000000000002", title: "Long Listen", author: "Narrator",
                               source: "stillleaf-audio", observedAt: at(2.25), sharingExcluded: true, format: .audiobook,
                               audioFileName: "long-listen.m4b")
        try store.saveBook(epub)
        try store.saveBook(paper)
        // A later observation of the same book: the store records a bookMetadataObserved event with both versions.
        var retitled = epub
        retitled.title = "Quiet Hours: A Novel"
        retitled.observedAt = at(3.141_592_653)
        try store.saveBook(retitled)

        // Automatic reading with a page turn at the interval's end.
        let automatic = ReadingInterval(id: "7E57AB1E-1000-4000-8000-000000000001", sessionID: "7E57AB1E-2000-4000-8000-000000000001",
                                        bookID: epub.id, start: at(100.000_456_7), end: at(400.987_654_3), duration: 299.5,
                                        timezoneID: zone, mode: .automatic)
        try store.appendInterval(automatic)
        try store.appendEvent(AuditEvent(id: "7E57AB1E-3000-4000-8000-000000000001", date: automatic.end, kind: "pageTurn",
                                         bookID: epub.id, sessionID: automatic.sessionID, detail: "",
                                         pageTurn: PageTurnEvidence(fromPage: 11, toPage: 13, pagesRead: 2, visiblePages: 2,
                                                                    layoutSignature: "reader:v1:2up:1440x900", totalPages: 240,
                                                                    content: ReaderContentCoverage(resource: "EPUB/ch01.xhtml", lower: 120, upper: 4_096))))
        try store.appendProgress(ProgressObservation(id: "7E57AB1E-4000-4000-8000-000000000001", bookID: epub.id, observedAt: automatic.end,
                                                     page: 13, totalPages: 240, fraction: 0.054_166_666_666_666_67,
                                                     location: "{\"href\":\"EPUB/ch01.xhtml\",\"progression\":0.25}",
                                                     source: "stillleaf-epub-location", reliable: true, sessionID: automatic.sessionID))

        // Manual time with a page range the person entered.
        let manual = ReadingInterval(id: "7E57AB1E-1000-4000-8000-000000000002", sessionID: "7E57AB1E-2000-4000-8000-000000000002",
                                     bookID: paper.id, start: at(1_000), end: at(2_800.5), duration: 1_800.5, timezoneID: zone, mode: .manual)
        try store.appendInterval(manual)
        try store.appendEvent(AuditEvent(id: "7E57AB1E-3000-4000-8000-000000000002", date: manual.end, kind: "manualPageAdjustment",
                                         bookID: paper.id, sessionID: manual.sessionID, detail: "User-entered pages.",
                                         pageAdjustment: ManualPageAdjustmentEvidence(pages: 25, recordedAt: at(2_900.25), reason: "Logged by hand",
                                                                                      fromPage: 40, toPage: 65)))

        // A page marker: pages logged without minutes, anchored by a zero-length manual interval.
        let marker = ReadingInterval(id: "7E57AB1E-1000-4000-8000-000000000003", sessionID: "7E57AB1E-2000-4000-8000-000000000003",
                                     bookID: paper.id, start: at(2_000), end: at(2_030), duration: 0, timezoneID: zone, mode: .manual)
        try store.appendInterval(marker)
        try store.appendEvent(AuditEvent(id: "7E57AB1E-3000-4000-8000-000000000003", date: marker.end, kind: "manualPageAdjustment",
                                         bookID: paper.id, sessionID: marker.sessionID, detail: "",
                                         pageAdjustment: ManualPageAdjustmentEvidence(pages: 8, recordedAt: marker.end, reason: "Pages only")))

        // Listening, with content position.
        let listening = ReadingInterval(id: "7E57AB1E-1000-4000-8000-000000000004", sessionID: "7E57AB1E-2000-4000-8000-000000000004",
                                        bookID: audio.id, start: at(5_000), end: at(5_600), duration: 600, timezoneID: "America/New_York",
                                        mode: .listening, audioSessionID: "7E57AB1E-2000-4000-8000-000000000004")
        try store.saveAudiobook(audio, progress: ProgressObservation(id: "7E57AB1E-4000-4000-8000-000000000002", bookID: audio.id,
                                                                    observedAt: listening.end, fraction: 0.25, source: "stillleaf-audio",
                                                                    reliable: true, audio: AudiobookProgress(positionSeconds: 900, durationSeconds: 3_600),
                                                                    sessionID: listening.sessionID),
                                interval: listening)

        // Longer automatic reading, then a correction that splits it and excludes the second half.
        let long = ReadingInterval(id: "7E57AB1E-1000-4000-8000-000000000005", sessionID: "7E57AB1E-2000-4000-8000-000000000005",
                                   bookID: epub.id, start: at(10_000.25), end: at(13_600.75), duration: 3_600.5, timezoneID: zone, mode: .automatic)
        try store.appendInterval(long)
        try store.correct(IntervalCorrection(id: "7E57AB1E-5000-4000-8000-000000000001", createdAt: at(20_000.001),
            originalIDs: [long.id],
            replacements: [
                ReadingInterval(id: "7E57AB1E-1000-4000-8000-000000000006", sessionID: long.sessionID, bookID: epub.id,
                                start: long.start, end: at(11_800.5), duration: 1_800.25, timezoneID: zone, mode: .automatic),
                ReadingInterval(id: "7E57AB1E-1000-4000-8000-000000000007", sessionID: long.sessionID, bookID: epub.id,
                                start: at(11_800.5), end: long.end, duration: 1_800.25, timezoneID: zone, mode: .automatic,
                                disposition: .excluded),
            ],
            reason: "Split: stepped away"))

        // Goals: a minutes goal, then a pages goal effective later.
        try store.setGoal(GoalChange(id: "7E57AB1E-6000-4000-8000-000000000001", effectiveDay: "2025-11-28", minutes: 20, createdAt: at(5)))
        try store.setReadingGoals(
            daily: GoalChange(id: "7E57AB1E-6000-4000-8000-000000000002", effectiveDay: "2025-11-29", minutes: 30, pages: 24,
                              createdAt: at(86_400.5), primaryUnit: .pages),
            annual: AuditEvent(id: "7E57AB1E-3000-4000-8000-000000000004", date: at(86_400.5), kind: "annualGoalChanged",
                               detail: "", annualGoal: AnnualGoalEvidence(year: 2026, books: 24)),
            calendarChange: AuditEvent(id: "7E57AB1E-3000-4000-8000-000000000005", date: at(86_400.5), kind: "calendarTimezoneChanged",
                                       detail: zone))

        // Finished, rated and reviewed; a cleared rating; an untyped note.
        try store.appendEvent(AuditEvent(id: "7E57AB1E-3000-4000-8000-000000000006", date: at(30_000), kind: "bookCompleted", bookID: epub.id,
                                         detail: "", completion: BookCompletionEvidence(startedAt: at(100), finishedAt: at(29_999.999),
                                                                                       source: "stillleaf", imported: false)))
        try store.appendEvent(AuditEvent(id: "7E57AB1E-3000-4000-8000-000000000007", date: at(30_001), kind: "bookRated", bookID: epub.id,
                                         detail: "", rating: BookRatingEvidence(value: 4.75)))
        try store.appendEvent(AuditEvent(id: "7E57AB1E-3000-4000-8000-000000000008", date: at(30_002), kind: "bookRated", bookID: paper.id,
                                         detail: "", rating: BookRatingEvidence(value: nil)))
        try store.appendEvent(AuditEvent(id: "7E57AB1E-3000-4000-8000-000000000009", date: at(30_003), kind: "bookReviewed", bookID: epub.id,
                                         detail: "", review: BookReviewEvidence(text: "Unhurried — \"quiet\" in the best way.\nSecond line: ✓ 📚")))
        try store.appendEvent(AuditEvent(id: "7E57AB1E-3000-4000-8000-00000000000A", date: at(30_004), kind: "manualAddition", bookID: paper.id,
                                         sessionID: manual.sessionID, detail: "User-entered reading time."))

        // The paperback grouped under the EPUB, then ungrouped.
        try store.merge(BookMerge(id: "7E57AB1E-7000-4000-8000-000000000001", sourceID: paper.id, targetID: epub.id, active: true, date: at(40_000)))
        try store.merge(BookMerge(id: "7E57AB1E-7000-4000-8000-000000000002", sourceID: paper.id, targetID: epub.id, active: false, date: at(40_001.5)))

        try store.exportJSON(to: output.appendingPathComponent("archive.json"))
        let sqlite = output.appendingPathComponent("history.sqlite")
        try? FileManager.default.removeItem(at: sqlite)
        try store.backup(to: sqlite)

        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .millisecondsSince1970
        encoder.outputFormatting = [.sortedKeys]
        var tombstones = SyncTombstones()
        tombstones.deleteSession("7E57AB1E-2000-4000-8000-0000000000FF", at: at(50_000.123_456))
        tombstones.deleteBook("epub:" + String(repeating: "cd", count: 32), at: at(50_001.000_001))
        try encoder.encode(tombstones).write(to: output.appendingPathComponent("tombstones.json"), options: .atomic)

        // The bytes the Mac compares, per row. Windows must decode each, re-encode, and reach equal values.
        let archive = try store.archive()
        var canonical: [String: String] = [:]
        func add<T: Encodable>(_ table: String, _ id: String, _ row: T) throws {
            canonical["\(table)/\(id)"] = String(data: try encoder.encode(row), encoding: .utf8)!
        }
        for row in archive.books { try add("books", row.id, row) }
        for row in archive.intervals { try add("intervals", row.id, row) }
        for row in archive.corrections { try add("corrections", row.id, row) }
        for row in archive.goals { try add("goals", row.id, row) }
        // The store gives bookMetadataObserved events a fresh UUID each run; give them stable ids so CI can diff.
        var observed = 0
        for var row in archive.events {
            if row.kind == "bookMetadataObserved" {
                observed += 1
                row.id = String(format: "7E57AB1E-8000-4000-8000-%012d", observed)
            }
            try add("events", row.id, row)
        }
        for row in archive.progress { try add("progress", row.id, row) }
        for row in archive.merges { try add("merges", row.id, row) }
        try encoder.encode(canonical).write(to: output.appendingPathComponent("canonical.json"), options: .atomic)
        print("interop-goldens: wrote \(canonical.count) rows to \(output.path)")
    }
}
