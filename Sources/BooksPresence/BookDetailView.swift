import AppKit
import SwiftUI
import BooksCore

/// What Book details derives from the journal's history, built once per history refresh.
/// Reading these as computed properties walked every reading interval (and, for listening time,
/// every progress observation per interval) several times per redraw, which made the sheet slow
/// to open and to scroll.
struct BookDetailFacts {
    /// This book and every edition linked to it.
    let relatedIDs: Set<String>
    let credited: Double
    let listeningCredited: Double
    let manualPages: Int
    /// "bookID|sessionID" for sessions that recorded an audiobook position.
    private let listeningKeys: Set<String>

    @MainActor init(model: AppModel, bookID: String) {
        let resolver = BookMergeResolver(merges: model.merges)
        let related = Set(model.books.filter { resolver.resolvedID(for: $0.id) == bookID }.map(\.id))
        relatedIDs = related
        var keys = Set<String>()
        for observation in model.progress where observation.audio != nil && related.contains(observation.bookID) {
            if let session = observation.sessionID { keys.insert(Self.key(observation.bookID, session)) }
        }
        listeningKeys = keys
        var credited = 0.0, listening = 0.0
        for interval in model.displayIntervals where related.contains(interval.bookID) && interval.disposition == .credited {
            credited += interval.duration
            if Self.isListening(interval, keys: keys) { listening += interval.duration }
        }
        self.credited = credited
        listeningCredited = listening
        manualPages = model.manualPages(forBookID: bookID)
    }

    /// The same test as `AppModel.isListening`, from a set instead of a scan of all progress.
    func isListening(_ interval: ReadingInterval) -> Bool { Self.isListening(interval, keys: listeningKeys) }

    private static func isListening(_ interval: ReadingInterval, keys: Set<String>) -> Bool {
        interval.mode == .listening || interval.audioSessionID != nil || keys.contains(key(interval.bookID, interval.sessionID))
    }
    private static func key(_ bookID: String, _ sessionID: String) -> String { bookID + "|" + sessionID }
}

@MainActor
struct BookDetailView: View {
    @ObservedObject var model: AppModel
    let book: BookRecord
    @Environment(\.dismiss) private var dismiss
    @State private var editingInterval: ReadingInterval?
    @State private var deleteBookConfirmation = false
    /// A finish marked here: its seal settles on the hero cover and its question opens in place.
    @State private var completionEntry: FinishedBookEntry?
    @State private var completionTicket = CelebrationTicket()
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.nativePreviewReduceMotion) private var previewReduceMotion
    @State private var deleteSessionID: String?
    @State private var mergePresented = false
    @State private var showAllSessions = false
    @State private var publicCoverURLDraft = ""
    @State private var editingPublicCover = false
    @State private var editingDates = false
    /// Drives the opening: sections rise into place one after another as the sheet arrives.
    @State private var appeared = false
    private struct FactsKey: Equatable { var revision: Int; var bookID: String }
    @State private var factsMemo = ViewMemo<FactsKey, BookDetailFacts>()

    private var motionReduced: Bool { previewReduceMotion ?? reduceMotion }
    private var currentBook: BookRecord { model.books.first(where: { $0.id == book.id }) ?? book }
    private var isAudiobook: Bool { currentBook.resolvedFormat == .audiobook }
    private var latestReliableProgress: ProgressObservation? { model.libraryProgressObservations[currentBook.id] }
    private var finishedEntry: FinishedBookEntry? { model.finishedBooks.first { $0.id == currentBook.id } }

    var body: some View {
        let facts = factsMemo.value(for: FactsKey(revision: model.historyRevision, bookID: book.id)) {
            BookDetailFacts(model: model, bookID: book.id)
        }
        let groups = model.visibleReadingSessions.filter { facts.relatedIDs.contains($0.bookID) }.sorted { $0.start > $1.start }
        return VStack(spacing: 0) {
            toolbar
            Hairline()
            ScrollView {
                // The sheet is the surface; sections are told apart by spacing, type and hairlines.
                VStack(alignment: .leading, spacing: 30) {
                    hero.entrance(0, appeared, motionReduced)
                    if isAudiobook {
                        AudiobookSection(model: model, book: currentBook, player: model.audiobookPlayer)
                            .entrance(1, appeared, motionReduced)
                    }
                    readingSummary(facts).entrance(1, appeared, motionReduced)
                    // While the finish question is open it is the one place to rate and review.
                    if completionEntry == nil {
                        VStack(alignment: .leading, spacing: 30) {
                            BookRatingSection(model: model, bookID: currentBook.id)
                                .viewProbe("detail-rating-section")
                            BookReviewSection(model: model, bookID: currentBook.id)
                        }
                        .entrance(2, appeared, motionReduced)
                        .transition(FinishMoment.promptTransition)
                    }
                    Hairline()
                    sessionHistory(groups, facts: facts).entrance(3, appeared, motionReduced)
                    Hairline()
                    bookSettings.entrance(3, appeared, motionReduced)
                    footerActions
                }
                .padding(.horizontal, 32)
                .padding(.top, 26)
                .padding(.bottom, 28)
                .animation(motionReduced ? nil : FinishMoment.arrive, value: completionEntry?.id)
            }
        }
        .frame(width: 760, height: 720)
        .readingSheetSurface()
        .background(ReadingPalette.canvas)
        .tint(ReadingPalette.accent)
        .foregroundStyle(ReadingPalette.ink)
        .buttonStyle(ReadingButtonStyle())
        .onAppear { appeared = true }
        .sheet(item: $editingInterval) { ReadingSessionEditor(model: model, interval: $0) }
        .sheet(isPresented: $mergePresented) { MergeBooksView(model: model, source: currentBook) }
        .sheet(isPresented: $editingDates) {
            if let entry = finishedEntry {
                ReadingDatesEditor(title: entry.title,
                    dates: ReadingCompletionDates(startedAt: entry.startedAt, finishedAt: entry.finishedAt),
                    timezoneID: model.timezoneID) { dates in model.saveReadingDates(dates, for: entry.id) }
            }
        }
        .onAppear { publicCoverURLDraft = model.publicCoverURL(for: currentBook) }
        // As the finish sheet did: saving a rating (or a finish elsewhere) closes the question, and
        // leaving Book details with it open counts as "Maybe later".
        .onChange(of: model.pendingCompletion?.id) { id in
            if let entry = completionEntry, id != entry.id { completionEntry = nil }
        }
        .onDisappear { if let entry = completionEntry { model.acknowledgeCompletion(entry) } }
        .alert("Delete \(currentBook.title)?", isPresented: $deleteBookConfirmation) {
            Button("Delete book", role: .destructive) { model.deleteBook(currentBook); dismiss() }
            Button("Cancel", role: .cancel) { }
        } message: {
            Text("This removes its Stillleaf history, rating and review, and clears managed backups. The original Apple Books file and exports saved elsewhere remain.")
        }
        .alert("Delete this session?", isPresented: Binding(get: { deleteSessionID != nil }, set: { if !$0 { deleteSessionID = nil } })) {
            Button("Delete session", role: .destructive) {
                if let deleteSessionID { model.deleteSession(deleteSessionID) }
                deleteSessionID = nil
            }
            Button("Cancel", role: .cancel) { deleteSessionID = nil }
        } message: {
            Text("This permanently removes this session and its related correction records.")
        }
    }

    // MARK: - Header and hero

    private var toolbar: some View {
        HStack(spacing: 12) {
            Text("Book details").font(ReadingType.sectionTitle).foregroundStyle(ReadingPalette.secondaryInk)
                .accessibilityAddTraits(.isHeader)
            Spacer()
            Button("Done") { dismiss() }
                .keyboardShortcut(.cancelAction)
                .controlSize(.small)
        }
        .padding(.horizontal, 32)
        .padding(.vertical, 12)
    }

    private var hero: some View {
        HStack(alignment: .top, spacing: 28) {
            ZStack(alignment: .topTrailing) {
                BookCoverView(book: currentBook, size: .hero)
                if let entry = completionEntry {
                    CompletionCelebrationBadge(eventID: model.pendingCompletionEventID ?? entry.id) { completionTicket.take() }
                        .offset(x: 8, y: -8)
                        .transition(.opacity)
                }
            }
            VStack(alignment: .leading, spacing: 0) {
                Text(currentBook.title)
                    .font(ReadingType.bookTitle(28))
                    .foregroundStyle(ReadingPalette.ink)
                    .lineLimit(3)
                    .fixedSize(horizontal: false, vertical: true)
                Text(currentBook.author?.isEmpty == false ? currentBook.author! : "Author unavailable")
                    .font(.title3)
                    .foregroundStyle(ReadingPalette.secondaryInk)
                    .lineLimit(1)
                    .padding(.top, 6)
                heroStatus.padding(.top, 14)
                heroProgress
                if let entry = completionEntry {
                    VStack(alignment: .leading, spacing: 8) {
                        FinishedBookRating(model: model, entry: entry, placement: .detail) { completionEntry = nil }
                        if let error = model.errorMessage { Text(error).font(.caption).foregroundStyle(ReadingPalette.warning) }
                    }
                    .padding(.top, 16)
                    .transition(FinishMoment.promptTransition)
                } else {
                    // The actions sit on the cover's bottom edge rather than leaving a gap beside it.
                    Spacer(minLength: 18)
                    heroActions
                }
            }
            .frame(maxWidth: .infinity, minHeight: Self.heroCoverHeight, alignment: .topLeading)
        }
    }

    /// `BookCoverView.Size.hero`'s height; the title column is at least this tall.
    private static let heroCoverHeight: CGFloat = 198

    /// Format, finish and rating on one quiet line under the author.
    private var heroStatus: some View {
        HStack(spacing: 10) {
            BookFormatMenu(model: model, book: currentBook)
            if let finishedEntry {
                Label(finishedEntry.finishedAt.map { "Finished \($0.formatted(date: .abbreviated, time: .omitted))" } ?? "Finished",
                      systemImage: "checkmark.seal.fill")
                    .font(ReadingType.controlLabel)
                    .foregroundStyle(ReadingPalette.accent)
            }
            if let rating = model.rating(for: currentBook.id) {
                HStack(spacing: 6) {
                    RatingStars(rating: rating, size: 13)
                    Text(rating.formatted(.number.precision(.fractionLength(0...2))))
                        .font(ReadingType.controlLabel).monospacedDigit()
                        .foregroundStyle(ReadingPalette.secondaryInk)
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Your rating: \(rating.formatted(.number.precision(.fractionLength(0...2)))) out of 5")
            }
        }
    }

    /// Where the reader is in the book, while it is unfinished and the position is known.
    @ViewBuilder private var heroProgress: some View {
        let label = LibraryProgressLabel.saved(latestReliableProgress, pagesLogged: model.pages(forBookID: currentBook.id),
                                               finished: finishedEntry != nil)
        if finishedEntry == nil, let fraction = progressFraction {
            VStack(alignment: .leading, spacing: 7) {
                DottedProgressRow(fraction: fraction, dots: 28).frame(width: 260, height: 7)
                Text([label.primary, label.detail].compactMap { $0 }.joined(separator: " · "))
                    .font(.caption).monospacedDigit().foregroundStyle(ReadingPalette.secondaryInk)
            }
            .padding(.top, 16)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Progress: \(label.accessibilityText)")
        }
    }

    private var progressFraction: Double? {
        guard let progress = latestReliableProgress, progress.reliable, progress.audio == nil else { return nil }
        if let page = progress.page, let total = progress.totalPages, total > 0 { return min(1, Double(page) / Double(total)) }
        return progress.fraction.map { min(1, max(0, $0)) }
    }

    @ViewBuilder private var heroActions: some View {
        let readable = model.hasImportedEPUB(currentBook) && model.hasEPUB(currentBook)
        let appleBooks = !readable && model.canReadAppleBooksCopy(currentBook)
        HStack(spacing: 10) {
            if readable {
                let opening = model.isOpeningEPUB(currentBook)
                Button { model.readEPUB(currentBook) } label: { Label(opening ? "Opening…" : "Read", systemImage: "book") }
                    .buttonStyle(ReadingButtonStyle(emphasis: .primary))
                    .disabled(opening)
            } else if appleBooks {
                let opening = model.preparingAppleBooksIDs.contains(currentBook.id)
                Button { model.readFromAppleBooks(currentBook) } label: { Label(opening ? "Opening…" : "Read here", systemImage: "book") }
                    .buttonStyle(ReadingButtonStyle(emphasis: .primary))
                    .disabled(opening)
                    .help("Open the copy Apple Books keeps of this book. Apple Books is not changed.")
            }
            if finishedEntry == nil {
                Button { markFinished() } label: { Label("Mark as finished", systemImage: "checkmark.circle") }
                    .buttonStyle(ReadingButtonStyle(emphasis: readable || appleBooks ? .secondary : .primary))
                    .viewProbe("mark-finished")
            } else {
                Button { editingDates = true } label: { Label("Edit reading dates", systemImage: "calendar") }
                    .accessibilityHint("Change when you started and finished this book")
            }
        }
        .controlSize(.small)
    }

    /// Marks the book finished and claims its moment before Today, behind this sheet, can.
    private func markFinished() {
        guard let entry = model.markFinished(currentBook) else { return }
        completionTicket.hold(model.claimCompletionCelebration(for: entry))
        completionEntry = entry
    }

    // MARK: - Sections

    private func readingSummary(_ facts: BookDetailFacts) -> some View {
        ReadingSection("Reading at a glance") {
            VStack(alignment: .leading, spacing: 14) {
                HStack(alignment: .top, spacing: 0) {
                    if !isAudiobook {
                        StatLine(value: model.pages(forBookID: currentBook.id).formatted(), label: "Pages")
                        statDivider
                    }
                    StatLine(value: ReadingFormat.duration(isAudiobook ? facts.listeningCredited : facts.credited),
                             label: isAudiobook ? "Listening time" : "Reading time")
                    if isAudiobook && facts.credited > facts.listeningCredited {
                        statDivider
                        StatLine(value: ReadingFormat.duration(facts.credited - facts.listeningCredited), label: "Other reading time")
                    }
                    if !isAudiobook {
                        statDivider
                        // A phrase in the numeral's place read as a figure; the label says it instead.
                        let pace = ReadingFormat.pagesPerMinute(model.pagesPerMinute(forBookID: currentBook.id))
                        StatLine(value: pace ?? "–", label: pace == nil ? "Pace · still measuring" : "Pace")
                    }
                }
                if facts.manualPages > 0 {
                    Text("Includes \(facts.manualPages.formatted()) manually added \(ReadingFormat.pageWord(facts.manualPages)). Pace uses automatic observations only.")
                        .font(.caption).foregroundStyle(ReadingPalette.secondaryInk)
                }
                savedPosition
            }
        }
    }

    private var statDivider: some View { Hairline(axis: .vertical).frame(height: 44).padding(.horizontal, 20) }

    /// The last position the journal trusts, as one line rather than a section of its own.
    private var savedPosition: some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Image(systemName: latestReliableProgress == nil ? "bookmark" : "bookmark.fill")
                .font(.caption)
                .foregroundStyle(latestReliableProgress == nil ? ReadingPalette.secondaryInk : ReadingPalette.accent)
                .accessibilityHidden(true)
            if let latestReliableProgress {
                Text("Last saved position:").font(.caption).foregroundStyle(ReadingPalette.secondaryInk)
                ProgressDescription(observation: latestReliableProgress, font: .caption)
                Text("· \(ReadingFormat.date(latestReliableProgress.observedAt))").font(.caption).foregroundStyle(ReadingPalette.secondaryInk)
            } else {
                Text("No reliable saved position yet.").font(.caption).foregroundStyle(ReadingPalette.secondaryInk)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private func sessionHistory(_ groups: [ReadingSessionGroup], facts: BookDetailFacts) -> some View {
        ReadingSection("Sessions") {
            Text("\(groups.count) \(groups.count == 1 ? "session" : "sessions")")
                .font(.caption).monospacedDigit().foregroundStyle(ReadingPalette.secondaryInk)
        } content: {
            if groups.isEmpty {
                Text("No sessions have been recorded for this book.")
                    .font(.callout).foregroundStyle(ReadingPalette.secondaryInk)
            } else {
                let shown = showAllSessions ? groups : Array(groups.prefix(5))
                VStack(alignment: .leading, spacing: 0) {
                    LazyVStack(spacing: 0) {
                        ForEach(shown) { group in
                            let listening = group.intervals.contains { facts.isListening($0) }
                            BookDetailSessionGroup(
                                group: group,
                                pages: model.pages(in: group),
                                // Only listening sessions carry a position to look up.
                                audio: listening ? model.audiobookProgress(in: group) : nil,
                                isAudiobook: listening,
                                editSession: { editingInterval = $0 },
                                delete: { deleteSessionID = $0 }
                            )
                            if group.id != shown.last?.id { Hairline() }
                        }
                    }
                    if groups.count > 5 {
                        Button(showAllSessions ? "Show recent sessions" : "Show all \(groups.count) sessions") { showAllSessions.toggle() }
                            .controlSize(.small)
                            .padding(.top, 12)
                    }
                }
            }
        }
    }

    /// Everything that changes how this book is kept, as one list of rows.
    private var bookSettings: some View {
        ReadingSection("Book settings") {
            VStack(alignment: .leading, spacing: 0) {
                // Grouped so the stack stays within the macOS 13 SDK's ten-view ViewBuilder limit.
                Group {
                    BookDetailRow(title: "Track reading", message: "Include new reading evidence in your journal.") {
                        Toggle("Track reading", isOn: trackingBinding).labelsHidden().toggleStyle(.switch)
                    }
                    Hairline()
                    BookDetailRow(title: "Share with Discord", message: "Allow this title on your Discord card when sharing is on.") {
                        Toggle("Share with Discord", isOn: sharingBinding).labelsHidden().toggleStyle(.switch)
                    }
                    Hairline()
                }
                discordArtwork
                Hairline()
                BookDetailRow(title: "Cover", message: "Changes the cover saved on this Mac. It is never uploaded or sent to Discord.") {
                    Button("Choose image…") { model.chooseCover(for: currentBook) }.controlSize(.small)
                }
                Hairline()
                BookDetailRow(title: "Linked editions", message: activeMerges.isEmpty
                              ? "Combine this book with another copy so its reading counts once."
                              : "Reading from linked copies counts toward this book.") {
                    Button("Merge with another book…") { mergePresented = true }.controlSize(.small)
                }
                ForEach(activeMerges) { merge in
                    HStack {
                        Label("Merged with \(otherBookName(merge))", systemImage: "link")
                            .font(.caption).foregroundStyle(ReadingPalette.secondaryInk)
                        Spacer()
                        Button("Unmerge") { model.unmerge(merge) }.controlSize(.small)
                    }
                    .padding(.bottom, 10)
                }
                Text("Changing tracking or sharing keeps existing history.")
                    .font(.caption).foregroundStyle(ReadingPalette.secondaryInk)
                    .padding(.top, 10)
            }
        }
    }

    @ViewBuilder private var discordArtwork: some View {
        if currentBook.source == "stillleaf-epub" {
            BookDetailRow(title: "Discord artwork",
                          message: "Reading here uses local cover art only. Discord uses the app's generic artwork; your EPUB cover is never uploaded.") {
                EmptyView()
            }
        } else {
            VStack(alignment: .leading, spacing: 0) {
                BookDetailRow(title: "Discord artwork", message: artworkStatus) {
                    Button(editingPublicCover ? "Hide" : (model.publicCoverURL(for: currentBook).isEmpty ? "Add link…" : "Change link…")) {
                        withAnimation(motionReduced ? nil : ReadingMotion.selection) { editingPublicCover.toggle() }
                    }
                    .controlSize(.small)
                }
                if editingPublicCover {
                    HStack(spacing: 10) {
                        TextField("Public HTTPS image URL", text: $publicCoverURLDraft)
                            .textFieldStyle(ReadingTextFieldStyle())
                            .onSubmit { savePublicCoverURL() }
                        Button("Save") { savePublicCoverURL() }
                            .buttonStyle(ReadingButtonStyle(emphasis: .primary))
                            .controlSize(.small)
                        if !publicCoverURLDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                            Button("Remove") { publicCoverURLDraft = ""; savePublicCoverURL() }
                                .controlSize(.small)
                        }
                    }
                    .padding(.bottom, 14)
                    .transition(.opacity)
                }
            }
        }
    }

    private var footerActions: some View {
        HStack {
            Spacer()
            if activeMerges.isEmpty {
                Button(role: .destructive) { deleteBookConfirmation = true } label: { Label("Delete book…", systemImage: "trash") }
                    .controlSize(.small)
            }
        }
    }

    // MARK: - Helpers

    private var artworkStatus: String {
        if !model.publicCoverURL(for: currentBook).isEmpty { return "Using a saved public cover link for this card." }
        if model.automaticPublicCovers { return "Automatic public-cover lookup is on. A unique Apple metadata match can add a public link." }
        return "Using your app’s generic artwork when configured. Automatic public-cover lookup is off."
    }

    private var trackingBinding: Binding<Bool> {
        Binding(get: { !currentBook.trackingExcluded }, set: { enabled in
            let current = self.currentBook
            model.setBookExclusions(current, tracking: !enabled, sharing: current.sharingExcluded)
        })
    }

    private var sharingBinding: Binding<Bool> {
        Binding(get: { !currentBook.sharingExcluded }, set: { enabled in
            let current = self.currentBook
            model.setBookExclusions(current, tracking: current.trackingExcluded, sharing: !enabled)
        })
    }

    private var activeMerges: [BookMerge] {
        BookMergeResolver(merges: model.merges).activeMerges.filter { $0.sourceID == book.id || $0.targetID == book.id }
    }

    private func otherBookName(_ merge: BookMerge) -> String {
        let identifier = merge.sourceID == book.id ? merge.targetID : merge.sourceID
        return model.books.first(where: { $0.id == identifier })?.title ?? "a deleted book"
    }

    private func savePublicCoverURL() {
        model.savePublicCoverURL(publicCoverURLDraft.trimmingCharacters(in: .whitespacesAndNewlines), for: currentBook)
        publicCoverURLDraft = model.publicCoverURL(for: currentBook)
    }
}

/// Sections settle into place one after another as the sheet opens: a short rise and fade,
/// staggered so the eye lands on the cover first. Layout is final from the first frame; only
/// opacity and offset move, so nothing reflows while the sheet slides in.
private struct DetailEntrance: ViewModifier {
    let step: Int
    let appeared: Bool
    let reduced: Bool
    /// Finishes inside the 0.45 s that preview renders settle for.
    static let duration = 0.3
    static let stagger = 0.04

    func body(content: Content) -> some View {
        let shown = appeared || reduced
        content
            .opacity(shown ? 1 : 0)
            .offset(y: shown ? 0 : 12)
            .animation(reduced ? nil : Animation.timingCurve(0.2, 0.8, 0.2, 1, duration: Self.duration).delay(Double(step) * Self.stagger),
                       value: appeared)
    }
}

private extension View {
    func entrance(_ step: Int, _ appeared: Bool, _ reduced: Bool) -> some View {
        modifier(DetailEntrance(step: step, appeared: appeared, reduced: reduced))
    }
}

/// One setting: its name and a short explanation on the left, its control on the right.
private struct BookDetailRow<Control: View>: View {
    let title: String
    let message: String
    @ViewBuilder let control: () -> Control

    var body: some View {
        HStack(alignment: .center, spacing: 16) {
            VStack(alignment: .leading, spacing: 3) {
                Text(title).font(.callout.weight(.medium)).foregroundStyle(ReadingPalette.ink)
                Text(message).font(.caption).foregroundStyle(ReadingPalette.secondaryInk)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 16)
            control()
        }
        .padding(.vertical, 12)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct BookDetailSessionGroup: View {
    let group: ReadingSessionGroup
    let pages: Int
    let audio: AudiobookProgress?
    let isAudiobook: Bool
    let editSession: (ReadingInterval) -> Void
    let delete: (String) -> Void
    @State private var expanded = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    // A row-wide button rather than a DisclosureGroup: the native disclosure inset its label, so
    // the page counts stopped short of the right edge every other control in the sheet keeps.
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button { withAnimation(reduceMotion ? nil : ReadingMotion.selection) { expanded.toggle() } } label: {
                HStack(alignment: .center, spacing: 10) {
                    Image(systemName: "chevron.right")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(ReadingPalette.secondaryInk)
                        .rotationEffect(.degrees(expanded ? 90 : 0))
                        .frame(width: 12)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(ReadingFormat.date(group.start)).font(.callout.weight(.medium)).foregroundStyle(ReadingPalette.ink)
                        Text(group.creditedSeconds == 0 && pages > 0 ? "Pages added manually" : "Credited \(ReadingFormat.duration(group.creditedSeconds))")
                            .font(.caption).monospacedDigit().foregroundStyle(ReadingPalette.secondaryInk)
                    }
                    Spacer(minLength: 12)
                    Text(audio.map { "\($0.fraction.formatted(.percent.precision(.fractionLength(0...1)))) · \($0.description)" } ?? (isAudiobook ? "Listening" : ReadingFormat.observedPages(pages)))
                        .font(.caption.weight(.medium)).monospacedDigit().foregroundStyle(ReadingPalette.accent)
                }
                .padding(.vertical, 10)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint(expanded ? "Hide this session's parts" : "Show this session's parts")
            if expanded {
                LazyVStack(spacing: 0) {
                    ForEach(group.intervals) { interval in
                        BookDetailSessionFragment(
                            interval: interval,
                            editSession: { editSession(interval) },
                            delete: { delete(interval.sessionID) }
                        )
                        if interval.id != (group.intervals.last?.id ?? "") { Hairline() }
                    }
                }
                // Under the date, past the chevron.
                .padding(.leading, 22)
                .padding(.bottom, 6)
                .buttonStyle(ReadingButtonStyle())
                .transition(.opacity)
            }
        }
    }
}

private struct BookDetailSessionFragment: View {
    let interval: ReadingInterval
    let editSession: () -> Void
    let delete: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(ReadingFormat.date(interval.start)).font(.callout)
                Text("\(interval.mode.rawValue.capitalized) · \(interval.disposition.rawValue)")
                    .font(.caption).foregroundStyle(ReadingPalette.secondaryInk)
            }
            Spacer()
            Text(ReadingFormat.duration(interval.duration))
                .font(.caption).monospacedDigit().foregroundStyle(ReadingPalette.secondaryInk)
            Button("Edit", action: editSession).controlSize(.small)
            Button(role: .destructive, action: delete) { Image(systemName: "trash") }
                .buttonStyle(ReadingButtonStyle(iconOnly: true))
                .controlSize(.small)
                .accessibilityLabel("Delete session")
        }
        .padding(.vertical, 8)
    }
}

struct ProgressDescription: View {
    let observation: ProgressObservation
    var font: Font = .callout
    var body: some View {
        Group {
            if let audio = observation.audio {
                Text("\(audio.fraction.formatted(.percent.precision(.fractionLength(0...1)))) · \(audio.description)")
            } else if observation.reliable, let fraction = observation.fraction {
                Text("Progress \(Int((fraction * 100).rounded()))%")
            } else if observation.reliable, let page = observation.page, let total = observation.totalPages {
                Text("Page \(page) of \(total)")
            } else if let location = observation.location, !location.isEmpty {
                Text("Observed location: \(location)")
            } else {
                Text("Progress observation is not reliable")
            }
        }
        .font(font)
        .foregroundStyle(observation.reliable ? ReadingPalette.accent : ReadingPalette.secondaryInk)
    }
}

/// Marks a control in the AppKit view tree so self-checks can find and click it, the way
/// `DashboardSidebarProbe` marks the sidebar. Draws nothing, takes no clicks, and is no
/// accessibility element. SwiftUI vends no accessibility tree without an assistive client attached,
/// so this is how a check finds a button reliably.
struct ViewProbe: NSViewRepresentable {
    let id: String
    static func identifier(_ id: String) -> NSUserInterfaceItemIdentifier { NSUserInterfaceItemIdentifier("probe-\(id)") }
    func makeNSView(context: Context) -> NSView {
        let view = ProbeView()
        view.identifier = Self.identifier(id)
        return view
    }
    func updateNSView(_ view: NSView, context: Context) {}

    private final class ProbeView: NSView {
        override func hitTest(_ point: NSPoint) -> NSView? { nil }
        override func isAccessibilityElement() -> Bool { false }
    }
}

extension View {
    func viewProbe(_ id: String) -> some View { background(ViewProbe(id: id)) }
}
