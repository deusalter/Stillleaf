import BooksCore
import BooksPlatform
import Foundation

// A Mac and a Windows PC syncing through one shared folder: the Mac with its own FolderSync (BooksPlatform),
// the PC with the Windows app's Rust sync, driven through the `stillleaf-interop` binary (Windows/crates/interop).
// Usage (.github/workflows/windows.yml, job mixed-sync, compiles it against BooksCore and BooksPlatform):
//   interop-sync <path to stillleaf-interop>
//
// The story: the Mac reads and imports a book; the PC receives the book (same edition), the reading (same
// values) and the place; the PC reads and moves on; the Mac receives that; each deletes a session and the
// other follows; both end with the same journal; and an idle pass on either side changes nothing.
// Windows/scripts/interop-rehearsal.mjs runs the same story with two Rust devices.

struct InteropFailure: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

/// The Mac: what the app holds, and the pass it runs (as `SyncScenarioDevice` in FolderSyncScenario.swift).
final class MacDevice {
    let name: String
    let store: ReadingStore
    let importer: EPUBPublicationImporter
    let readerStates: ReaderStateStore
    let stateDirectory: URL
    let sync: FolderSync
    var editions: [String: FolderSync.Edition] = [:]

    init(_ name: String, in root: URL, folder: URL) throws {
        self.name = name
        let home = root.appendingPathComponent(name, isDirectory: true)
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        store = try ReadingStore(url: home.appendingPathComponent("history.sqlite"))
        importer = EPUBPublicationImporter(directory: home.appendingPathComponent("Publications", isDirectory: true))
        stateDirectory = home.appendingPathComponent("ReaderState", isDirectory: true)
        readerStates = ReaderStateStore(directory: stateDirectory)
        sync = FolderSync(folder: folder, memoryURL: home.appendingPathComponent("sync.json"), deviceName: name, platform: "mac")
    }

    @discardableResult
    func add(_ url: URL) throws -> EPUBPublication {
        let result = try importer.importPublication(from: url)
        editions[result.publication.id] = FolderSync.Edition(publication: result.publication, directory: result.directory)
        try store.saveBook(BookRecord(id: "epub:" + result.publication.id, title: result.publication.title, author: result.publication.authors.first, source: "stillleaf-epub"))
        return result.publication
    }

    func deleteBook(_ id: String) throws {
        try store.deleteBook(id)
        if let edition = FolderSync.editionID(ofBook: id), let held = editions.removeValue(forKey: edition) {
            try? FileManager.default.removeItem(at: held.directory)
            for name in [edition + ".json", edition + ".json.bak"] { try? FileManager.default.removeItem(at: stateDirectory.appendingPathComponent(name)) }
        }
    }

    @discardableResult
    func pass(at now: Date) throws -> FolderSync.Summary {
        try sync.sync(store: store, readerStates: readerStates, stateDirectory: stateDirectory, busy: [], now: now,
                      editions: { Array(self.editions.values) },
                      importBook: { url in try self.add(url) },
                      deleteBook: { id in try self.deleteBook(id) },
                      deleteSession: { id in try self.store.deleteSession(id) })
    }

    func state(_ publication: EPUBPublication) throws -> [String: Any]? {
        try readerStates.load(publication: publication).flatMap { try JSONSerialization.jsonObject(with: $0) as? [String: Any] }
    }
}

/// The Windows PC: the `stillleaf-interop` binary with its own data folder.
final class WindowsDevice {
    let name: String
    let binary: URL
    let data: URL
    let folder: URL
    let scratch: URL

    init(_ name: String, binary: URL, in root: URL, folder: URL) throws {
        self.name = name
        self.binary = binary
        data = root.appendingPathComponent(name, isDirectory: true)
        self.folder = folder
        scratch = root.appendingPathComponent(name + "-scratch", isDirectory: true)
        try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
        try run(["init", "--data", data.path])
    }

    /// Runs one command and returns the JSON object it prints.
    @discardableResult
    func run(_ arguments: [String]) throws -> [String: Any] {
        let process = Process()
        process.executableURL = binary
        process.arguments = arguments
        let output = Pipe()
        process.standardOutput = output
        try process.run()
        let printed = output.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else {
            throw InteropFailure("stillleaf-interop \(arguments.joined(separator: " ")) exited with \(process.terminationStatus)")
        }
        guard let object = (try? JSONSerialization.jsonObject(with: printed)) as? [String: Any] else {
            throw InteropFailure("stillleaf-interop \(arguments.first ?? "") printed something other than a JSON object: \(String(decoding: printed, as: UTF8.self))")
        }
        return object
    }

    func pass(at now: Date) throws -> [String: Any] {
        try run(["sync", "--data", data.path, "--folder", folder.path, "--name", name, "--now-ms", Self.ms(now)])
    }

    /// What the PC holds, with its journal decoded by the Mac's own decoder from the exact bytes it exports.
    func dump(decodingWith store: ReadingStore) throws -> (info: [String: Any], archive: HistoryArchive) {
        let file = scratch.appendingPathComponent("archive.json")
        let info = try run(["dump", "--data", data.path, "--archive-out", file.path])
        let archive = try store.decodeArchive(Data(contentsOf: file))
        return (info, archive)
    }

    func addReading(bookID: String, session: String, start: Date, minutes: Double) throws -> [String: Any] {
        try run(["add-reading", "--data", data.path, "--book", bookID, "--session", session, "--start-ms", Self.ms(start),
                 "--minutes", String(minutes)])
    }

    func saveState(_ state: [String: Any], edition: String, savedAt: Date) throws {
        let file = scratch.appendingPathComponent("state.json")
        try JSONSerialization.data(withJSONObject: state, options: [.sortedKeys]).write(to: file)
        try run(["save-state", "--data", data.path, "--edition", edition, "--file", file.path, "--saved-at-ms", Self.ms(savedAt)])
    }

    func deleteSession(_ session: String, at date: Date) throws {
        try run(["delete-session", "--data", data.path, "--session", session, "--at-ms", Self.ms(date)])
    }

    /// Epoch milliseconds, as the journal's JSON writes a date. The scenario's dates are whole seconds.
    static func ms(_ date: Date) -> String { String(Int64((date.timeIntervalSince1970 * 1000).rounded())) }
}

/// A small EPUB 3 written as a stored ZIP, `mimetype` first, so the script needs nothing but Foundation.
func sampleEPUB() -> Data {
    let container = #"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="EPUB/package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#
    let opf = #"""
    <?xml version="1.0" encoding="utf-8"?>
    <package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
    <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">urn:uuid:7e57ab1e-5a3b-4c1e-9b0a-00000000c0de</dc:identifier>
    <dc:title>Two Desks</dc:title><dc:creator>A. Reader</dc:creator><dc:language>en</dc:language><meta property="dcterms:modified">2026-12-06T00:00:00Z</meta></metadata>
    <manifest><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/></manifest>
    <spine><itemref idref="c1"/></spine></package>
    """#
    let nav = #"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>Contents</title></head><body><nav epub:type="toc"><ol><li><a href="one.xhtml">One</a></li></ol></nav></body></html>"#
    let chapter = #"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml" xml:lang="en"><head><title>One</title></head><body><h1>One</h1><p>A book read on a Mac and a PC, one page at a time.</p></body></html>"#
    let files = [("mimetype", "application/epub+zip"), ("META-INF/container.xml", container), ("EPUB/package.opf", opf),
                 ("EPUB/nav.xhtml", nav), ("EPUB/one.xhtml", chapter)]

    var table = [UInt32](repeating: 0, count: 256)
    for index in 0..<256 {
        var value = UInt32(index)
        for _ in 0..<8 { value = value & 1 == 1 ? 0xEDB8_8320 ^ (value >> 1) : value >> 1 }
        table[index] = value
    }
    func crc32(_ bytes: [UInt8]) -> UInt32 {
        var crc: UInt32 = 0xFFFF_FFFF
        for byte in bytes { crc = table[Int((crc ^ UInt32(byte)) & 0xFF)] ^ (crc >> 8) }
        return crc ^ 0xFFFF_FFFF
    }
    func le16(_ value: Int, _ out: inout [UInt8]) { out += [UInt8(value & 0xFF), UInt8(value >> 8 & 0xFF)] }
    func le32(_ value: UInt32, _ out: inout [UInt8]) { out += [UInt8(value & 0xFF), UInt8(value >> 8 & 0xFF), UInt8(value >> 16 & 0xFF), UInt8(value >> 24 & 0xFF)] }

    var out: [UInt8] = [], central: [UInt8] = []
    for (name, text) in files {
        let nameBytes = Array(name.utf8)
        let data = Array(text.utf8)
        let crc = crc32(data)
        let offset = UInt32(out.count)
        le32(0x0403_4B50, &out); le16(20, &out); le16(0, &out); le16(0, &out); le32(0, &out)
        le32(crc, &out); le32(UInt32(data.count), &out); le32(UInt32(data.count), &out); le16(nameBytes.count, &out); le16(0, &out)
        out += nameBytes; out += data
        le32(0x0201_4B50, &central); le16(20, &central); le16(20, &central); le16(0, &central); le16(0, &central); le32(0, &central)
        le32(crc, &central); le32(UInt32(data.count), &central); le32(UInt32(data.count), &central); le16(nameBytes.count, &central)
        central += [UInt8](repeating: 0, count: 12)
        le32(offset, &central)
        central += nameBytes
    }
    let directoryOffset = UInt32(out.count)
    out += central
    le32(0x0605_4B50, &out); le16(0, &out); le16(0, &out); le16(files.count, &out); le16(files.count, &out)
    le32(UInt32(central.count), &out); le32(directoryOffset, &out); le16(0, &out)
    return Data(out)
}

func runMixedSync(binary: URL, failed: (String) -> Void) throws {
    let fm = FileManager.default
    let root = fm.temporaryDirectory.appendingPathComponent("stillleaf-interop-sync-" + UUID().uuidString)
    try fm.createDirectory(at: root, withIntermediateDirectories: true)
    defer { try? fm.removeItem(at: root) }
    func expect(_ condition: @autoclosure () throws -> Bool, _ name: String) {
        if (try? condition()) != true { failed(name) }
    }

    let epub = root.appendingPathComponent("two-desks.epub")
    try sampleEPUB().write(to: epub)
    let folder = root.appendingPathComponent("Sync Folder", isDirectory: true)
    try fm.createDirectory(at: folder, withIntermediateDirectories: true)
    let mac = try MacDevice("Mac", in: root, folder: folder)
    let pc = try WindowsDevice("Windows", binary: binary, in: root, folder: folder)

    let start = Date(timeIntervalSince1970: 1_790_000_000)
    func at(_ minutes: Double) -> Date { start.addingTimeInterval(minutes * 60) }
    func stamp(_ date: Date) -> String { ISO8601DateFormatter().string(from: date) }
    func int(_ value: Any?) -> Int? { (value as? NSNumber)?.intValue }
    func strings(_ value: Any?) -> [String] { value as? [String] ?? [] }
    func report(_ summary: [String: Any]) -> [String: Any] { summary["journal"] as? [String: Any] ?? [:] }
    func warnings(_ summary: [String: Any]) -> [String] { strings(summary["warnings"]) }
    func sessions(_ archive: HistoryArchive) -> Set<String> { Set(archive.intervals.map(\.sessionID)) }
    func byID(_ intervals: [ReadingInterval]) -> [ReadingInterval] { intervals.sorted { $0.id < $1.id } }

    var chapter = ""
    func locator(_ progression: Double) -> [String: Any] {
        ["href": chapter, "type": "application/xhtml+xml", "locations": ["progression": progression, "totalProgression": progression] as [String: Any]]
    }
    func state(_ edition: String, revision: Int, position: Double, bookmarks: [[String: Any]], annotations: [[String: Any]], theme: String) -> [String: Any] {
        ["schemaVersion": 1, "editionId": edition, "revision": revision, "position": locator(position),
         "preferences": ["theme": theme, "fontFamily": "serif", "fontSize": 1.2, "lineHeight": 1.6, "measure": 68] as [String: Any],
         "bookmarks": bookmarks, "annotations": annotations]
    }
    func bookmark(_ id: String, _ created: Date) -> [String: Any] { ["id": id, "locator": locator(0.1), "createdAt": stamp(created)] }
    func note(_ id: String, _ text: String, created: Date, updated: Date) -> [String: Any] {
        ["id": id, "locator": locator(0.2), "quote": "a book read on a Mac", "note": text, "color": "gold", "createdAt": stamp(created), "updatedAt": stamp(updated)]
    }
    func ids(_ state: [String: Any]?, _ key: String) -> Set<String> { Set((state?[key] as? [[String: Any]] ?? []).compactMap { $0["id"] as? String }) }
    func progression(_ state: [String: Any]?) -> Double? { ((state?["position"] as? [String: Any])?["locations"] as? [String: Any])?["progression"] as? Double }
    func pcState(_ info: [String: Any], _ edition: String) -> [String: Any]? { (info["readerStates"] as? [String: Any])?[edition] as? [String: Any] }

    // 1. The Mac has a book, two sessions, a place, a bookmark and a highlight. The PC has nothing.
    let book = try mac.add(epub)
    let bookID = "epub:" + book.id
    chapter = book.spine.first ?? ""
    let macFirst = UUID().uuidString, macKept = UUID().uuidString, pcFirst = UUID().uuidString, pcKept = UUID().uuidString
    try mac.store.appendInterval(ReadingInterval(sessionID: macFirst, bookID: bookID, start: at(0), end: at(20), duration: 1_200, timezoneID: "Europe/London", mode: .automatic))
    try mac.store.appendInterval(ReadingInterval(sessionID: macKept, bookID: bookID, start: at(200), end: at(215), duration: 900, timezoneID: "UTC", mode: .automatic))
    try mac.store.appendProgress(ProgressObservation(bookID: bookID, observedAt: at(20), fraction: 0.25, source: "stillleaf-epub-location", reliable: true))
    let macState = state(book.id, revision: 3, position: 0.25, bookmarks: [bookmark("b1", at(5))], annotations: [note("n1", "first thought", created: at(6), updated: at(6))], theme: "paper")
    try mac.readerStates.save(JSONSerialization.data(withJSONObject: macState, options: [.sortedKeys]), publication: book)
    try fm.setAttributes([.modificationDate: at(20)], ofItemAtPath: mac.stateDirectory.appendingPathComponent(book.id + ".json").path)
    let first = try mac.pass(at: at(21))
    expect(first.offeredBooks == 1 && first.devices.isEmpty && first.warnings.isEmpty, "the Mac publishes its book and sees no other device: \(first)")
    expect(fm.fileExists(atPath: folder.appendingPathComponent("books/\(book.id).epub").path), "the book file is in the folder under its edition id")

    // 2. The PC receives the book as the same edition, the Mac's reading with identical values, and its place.
    let arrival = try pc.pass(at: at(22))
    let arrivalCounts = [int(arrival["importedBooks"]), int(report(arrival)["addedIntervals"]), int(report(arrival)["addedBooks"])]
    expect(arrivalCounts == [1, 2, 1], "the PC receives the book and its two sessions: \(arrival)")
    expect(((arrival["devices"] as? [[String: Any]]) ?? []).compactMap { $0["name"] as? String } == ["Mac"], "the PC sees the Mac by name: \(arrival)")
    expect(strings(arrival["readerUpdates"]) == [book.id] && warnings(arrival).isEmpty, "the PC saves the Mac's place for the book, without warnings: \(arrival)")
    let arrived = try pc.dump(decodingWith: mac.store)
    let info = arrived.info
    var pcArchive = arrived.archive
    let pcEditions = ((info["editions"] as? [[String: Any]]) ?? []).compactMap { $0["id"] as? String }
    expect(pcEditions == [book.id], "the same file is the same edition on the PC: \(pcEditions) vs \(book.id)")
    let macArchive = try mac.store.archive()
    let macRows = macArchive.intervals.filter { $0.sessionID == macFirst || $0.sessionID == macKept }
    let pcRows = pcArchive.intervals.filter { $0.sessionID == macFirst || $0.sessionID == macKept }
    expect(macRows.count == 2 && byID(pcRows) == byID(macRows), "the Mac's sessions are on the PC with identical values: Mac \(macRows) PC \(pcRows)")
    expect(pcArchive.books.map(\.id) == [bookID] && pcArchive.books.first?.title == "Two Desks", "the PC's journal has the book under the Mac's id: \(pcArchive.books)")
    expect(pcArchive.progress == macArchive.progress, "progress observations cross unchanged")
    var pcBook = pcState(info, book.id)
    expect(progression(pcBook) == 0.25, "the PC opens at the Mac's place: \(String(describing: pcBook))")
    expect(ids(pcBook, "bookmarks") == Set(["b1"]), "the PC has the Mac's bookmark: \(ids(pcBook, "bookmarks"))")
    expect(ids(pcBook, "annotations") == Set(["n1"]), "the PC has the Mac's highlight: \(ids(pcBook, "annotations"))")
    expect(strings(info["readerStateFiles"]).contains(book.id + ".json"), "the PC keeps the book's reader state file: \(strings(info["readerStateFiles"]))")

    // 3. The PC reads on (two sessions), moves the place on, adds a bookmark and rewrites the note.
    let added = try pc.addReading(bookID: bookID, session: pcFirst, start: at(30), minutes: 20)
    try pc.addReading(bookID: bookID, session: pcKept, start: at(230), minutes: 10)
    let pcRevision = int(pcBook?["revision"]) ?? 0
    try pc.saveState(state(book.id, revision: pcRevision + 4, position: 0.6, bookmarks: [bookmark("b1", at(5)), bookmark("b2", at(40))],
                           annotations: [note("n1", "second thought", created: at(6), updated: at(45))], theme: "night"),
                     edition: book.id, savedAt: at(50))
    let published = try pc.pass(at: at(51))
    expect(warnings(published).isEmpty && (published["changedLocalData"] as? Bool) == false, "the PC publishes without changing anything of its own: \(published)")

    // 4. The Mac receives the PC's reading with identical values, and its place.
    let back = try mac.pass(at: at(52))
    expect(back.journal.addedIntervals == 2 && back.readerUpdates == [book.id] && back.warnings.isEmpty, "the Mac receives the PC's reading and place: \(back)")
    expect(back.devices.map(\.name) == ["Windows"] && back.devices.first?.platform == "windows", "the Mac sees a Windows device: \(back.devices)")
    pcArchive = try pc.dump(decodingWith: mac.store).archive
    let crossed = try mac.store.archive().intervals.filter { $0.sessionID == pcFirst }
    let original = pcArchive.intervals.filter { $0.sessionID == pcFirst }
    expect(crossed.count == 1 && crossed == original, "the PC's session is on the Mac with identical values: Mac \(crossed) PC \(original)")
    if let row = crossed.first {
        let recorded = ReadingInterval(id: added["intervalID"] as? String ?? "", sessionID: pcFirst, bookID: bookID, start: at(30), end: at(50),
                                       duration: 1_200, timezoneID: "UTC", mode: .automatic)
        expect(row == recorded, "the session has the values the PC recorded: \(row) vs \(recorded)")
    }
    let macBook = try mac.state(book)
    expect(progression(macBook) == 0.6, "the place follows whichever device read last: \(String(describing: progression(macBook)))")
    expect(ids(macBook, "bookmarks") == Set(["b1", "b2"]), "the PC's new bookmark arrives: \(ids(macBook, "bookmarks"))")
    expect(((macBook?["annotations"] as? [[String: Any]])?.first?["note"] as? String) == "second thought", "the newer version of a highlight wins")
    expect((macBook?["preferences"] as? [String: Any])?["theme"] as? String == "paper", "appearance is never taken from another device")

    // 5. The PC deletes one of the Mac's sessions: the Mac deletes it too, and neither journal brings it back.
    try pc.deleteSession(macFirst, at: at(59))
    let pcDeletes = try pc.pass(at: at(60))   // merges the Mac's journal, which still has the session
    expect(warnings(pcDeletes).isEmpty, "the PC's pass after its deletion has no warnings: \(pcDeletes)")
    expect(try !sessions(pc.dump(decodingWith: mac.store).archive).contains(macFirst), "the Mac's older journal does not bring the deleted session back to the PC")
    let deletion = try mac.pass(at: at(61))
    expect(deletion.deletedSessions == [macFirst], "the Mac applies the PC's deletion: \(deletion)")
    expect(try !sessions(mac.store.archive()).contains(macFirst), "the session is gone from the Mac")

    // 6. The Mac deletes one of the PC's sessions: the PC deletes it too.
    try mac.store.deleteSession(pcFirst)
    try mac.sync.recordDeletedSession(pcFirst, at: at(70))
    let macDeletes = try mac.pass(at: at(71))
    expect(try macDeletes.warnings.isEmpty && !sessions(mac.store.archive()).contains(pcFirst), "the PC's journal does not bring it back to the Mac: \(macDeletes)")
    let reverse = try pc.pass(at: at(72))
    expect(strings(reverse["deletedSessions"]) == [pcFirst], "the PC applies the Mac's deletion: \(reverse)")
    try mac.pass(at: at(73))
    _ = try pc.pass(at: at(74))
    pcArchive = try pc.dump(decodingWith: mac.store).archive
    let macFinal = try mac.store.archive()
    expect(sessions(macFinal) == [macKept, pcKept] && sessions(pcArchive) == [macKept, pcKept],
           "both devices end with the same sessions: Mac \(sessions(macFinal)) PC \(sessions(pcArchive))")
    expect(byID(macFinal.intervals) == byID(pcArchive.intervals), "with identical values")

    // 7. With nothing new, a pass on either side changes nothing and rewrites no journal file.
    guard let pcID = try pc.dump(decodingWith: mac.store).info["deviceID"] as? String else { failed("the PC has a device id after syncing"); return }
    let journals = [mac.sync.deviceID, pcID].map { folder.appendingPathComponent("devices/\($0)/journal.json") }
    func snapshot() throws -> [(Data, Date?)] {
        try journals.map { file in
            let contents = try Data(contentsOf: file)
            let modified = try fm.attributesOfItem(atPath: file.path)[.modificationDate] as? Date
            return (contents, modified)
        }
    }
    let before = try snapshot()
    let macIdle = try mac.pass(at: at(80))
    expect(!macIdle.changedLocalData && macIdle.warnings.isEmpty && macIdle.offeredBooks == 0, "an idle pass on the Mac changes nothing: \(macIdle)")
    let pcIdle = try pc.pass(at: at(81))
    expect((pcIdle["changedLocalData"] as? Bool) == false && warnings(pcIdle).isEmpty && int(pcIdle["offeredBooks"]) == 0 && int(pcIdle["importedBooks"]) == 0,
           "an idle pass on the PC changes nothing: \(pcIdle)")
    let after = try snapshot()
    expect(before.count == after.count && zip(before, after).allSatisfy { pair in pair.0.0 == pair.1.0 && pair.0.1 == pair.1.1 }, "an idle pass on either side rewrites no journal file")
    expect(try mac.store.archive().intervals == macFinal.intervals && byID(pc.dump(decodingWith: mac.store).archive.intervals) == byID(pcArchive.intervals),
           "and leaves both journals as they were")
    let lastDump = try pc.dump(decodingWith: mac.store)
    pcBook = pcState(lastDump.info, book.id)
    expect(progression(pcBook) == 0.6 && (pcBook?["preferences"] as? [String: Any])?["theme"] as? String == "night", "the PC keeps its place and its own appearance")
}

@main
enum InteropSync {
    static func main() {
        guard CommandLine.arguments.count == 2 else {
            FileHandle.standardError.write("usage: interop-sync <path to stillleaf-interop>\n".data(using: .utf8)!)
            exit(2)
        }
        let binary = URL(fileURLWithPath: CommandLine.arguments[1])
        var failures: [String] = []
        do {
            try runMixedSync(binary: binary) { failures.append($0); print("FAIL: " + $0) }
        } catch {
            print("FAIL: the scenario stopped: \(error)")
            exit(1)
        }
        guard failures.isEmpty else { print("interop-sync: \(failures.count) failed"); exit(1) }
        print("interop-sync: a Mac (Swift FolderSync) and a Windows PC (Rust stillleaf-interop) exchange a book, reading, place, bookmarks and highlights through one folder; deletions cross both ways; idle passes change nothing")
    }
}
