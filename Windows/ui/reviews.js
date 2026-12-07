// Reviews: private written reviews and quarter-star ratings (`PersonalReviewsView`), and the book
// editor that Reviews and Timeline share (`BookRatingSection`, `BookReviewEditor`, "Mark as finished").
// Saving goes through the app's commands, which append the Mac's `bookRated`, `bookReviewed` and
// `bookCompleted` events.
import {
  invoke, el, button, cover, stars, starsGraphic, ratingText, ratingDescription, formatDate, setStatus, count,
} from "./journal.js";

const $ = (id) => document.getElementById(id);
const REVIEW_LIMIT = 50000;
const characters = (text) => [...text].length;

let snapshot = { books: [], timezoneId: "UTC" };
const changed = new Set();
/** Other screens refresh when a rating, review or finish changes. */
export const onJournalChange = (listener) => changed.add(listener);
const notify = () => changed.forEach((listener) => listener());

async function load() {
  snapshot = await invoke("book_reviews");
  return snapshot;
}

// --- The list ----------------------------------------------------------------------------------------

function matches(book, query) {
  if (!query) return true;
  const needle = query.toLocaleLowerCase();
  return [book.title, book.author ?? "", book.review ?? ""].some((text) => text.toLocaleLowerCase().includes(needle));
}

function renderList() {
  const query = $("reviews-search").value.trim();
  const written = snapshot.books.filter((b) => b.review || b.rating != null);
  const entries = written
    .filter((b) => matches(b, query))
    .sort((a, b) => (b.updatedAt ?? -Infinity) - (a.updatedAt ?? -Infinity) || (a.id < b.id ? -1 : 1));
  $("reviews-count").textContent =
    written.length === 0 ? "Private to your journal." : `${written.length} ${written.length === 1 ? "book" : "books"} rated or reviewed`;
  const list = $("reviews-list");
  if (!entries.length) {
    const empty = el("div", "journal-empty");
    empty.append(
      el("h2", "", query ? "No matching reviews" : "Some stories stay with you"),
      el("p", "", query
        ? "Try another book title, author, or phrase."
        : "Choose a book to write a private review. A rating and a review are both optional."),
    );
    list.replaceChildren(empty);
    return;
  }
  list.replaceChildren(...entries.map((book) => {
    const item = el("article", "review-entry");
    const body = el("div", "review-body");
    const head = el("div", "review-head");
    const names = el("div");
    names.append(el("h2", "book-name", book.title));
    if (book.author) names.append(el("p", "byline", book.author));
    const edit = button("Read & edit", "", () => openBookEditor(book.id));
    edit.setAttribute("aria-label", `Read and edit your review of ${book.title}`);
    head.append(names, edit);
    body.append(head);
    if (book.rating != null) body.append(stars(book.rating));
    if (book.review) body.append(el("p", "review-text", book.review));
    const when = book.reviewUpdatedAt ?? book.updatedAt;
    const kind = book.review ? "Written review" : "Rating";
    body.append(el("p", "hint", when
      ? `${kind} · updated ${formatDate(when, snapshot.timezoneId, { dateStyle: "medium" })}`
      : kind));
    item.append(cover(book, "timeline"), body);
    return item;
  }));
}

export async function refreshReviews() {
  try {
    await load();
    setStatus($("reviews-status"), "");
    renderList();
  } catch (error) {
    setStatus($("reviews-status"), `Reviews could not be read: ${error}`, true);
  }
}

// --- The book editor ---------------------------------------------------------------------------------

let dialog;
let current = null; // { book, ratingDraft, reviewSaved }

function ensureDialog() {
  if (dialog) return dialog;
  dialog = el("dialog", "book-dialog");
  dialog.setAttribute("aria-labelledby", "book-dialog-title");
  // Escape asks before dropping an unsaved review.
  dialog.addEventListener("cancel", (event) => {
    if (reviewDirty()) {
      event.preventDefault();
      confirmDiscard();
    }
  });
  document.body.append(dialog);
  return dialog;
}

const reviewDirty = () => {
  const area = dialog?.querySelector("textarea");
  return Boolean(area && current && area.value !== (current.book.review ?? ""));
};

function close() {
  dialog.close();
  current = null;
}

function requestClose() {
  if (reviewDirty()) confirmDiscard();
  else close();
}

function confirmDiscard() {
  showConfirm(dialog.querySelector(".review-confirm"), {
    question: "Discard this draft?",
    detail: "Your unsaved changes will be lost. Your previously saved review will stay.",
    action: "Discard draft",
    run: close,
  });
}

/** An inline question in place of a system dialog: one destructive action and "Keep editing". */
function showConfirm(slot, { question, detail, action, run }) {
  const box = el("div", "confirm");
  box.setAttribute("role", "alertdialog");
  box.setAttribute("aria-label", question);
  box.append(el("p", "confirm-question", question), el("p", "hint", detail));
  const actions = el("div", "actions");
  const go = button(action, "danger", () => { slot.replaceChildren(); run(); });
  const keep = button("Keep editing", "", () => { slot.replaceChildren(); dialog.querySelector("textarea")?.focus(); });
  actions.append(go, keep);
  box.append(actions);
  slot.replaceChildren(box);
  keep.focus();
}

function errorLine(section, message) {
  const line = section.querySelector(".editor-error");
  line.textContent = message ?? "";
  line.hidden = !message;
}

async function reload(bookId) {
  await load();
  notify();
  const book = snapshot.books.find((b) => b.id === bookId);
  if (book && current) current.book = book;
  return book;
}

/** Opens a book's rating, review and finish state. */
export async function openBookEditor(bookId) {
  ensureDialog();
  try {
    await load();
  } catch (error) {
    setStatus($("reviews-status"), `Reviews could not be read: ${error}`, true);
    return;
  }
  const book = snapshot.books.find((b) => b.id === bookId);
  if (!book) return;
  current = { book, ratingDraft: book.rating ?? null, editingRating: false };
  renderEditor();
  if (!dialog.open) dialog.showModal();
  dialog.querySelector(".dialog-close").focus();
}

function renderEditor() {
  const { book } = current;
  const header = el("header", "dialog-header");
  const names = el("div");
  names.append(el("h2", "book-name", book.title));
  names.lastChild.id = "book-dialog-title";
  if (book.author) names.append(el("p", "byline", book.author));
  const closer = button("Close", "dialog-close", requestClose);
  header.append(cover(book, "timeline"), names, closer);

  dialog.replaceChildren(header, finishSection(), ratingSection(), reviewSection(), el("div", "review-confirm"));
}

function finishSection() {
  const { book } = current;
  const section = el("section", "editor-section");
  section.setAttribute("aria-label", "Finished");
  if (book.finished) {
    const finished = book.finished;
    if (current.justFinished) section.append(el("p", "celebrate", "Another story, finished."));
    const when = finished.finishedAt
      ? formatDate(finished.finishedAt, snapshot.timezoneId, { dateStyle: "medium", timeStyle: "short" })
      : "Finish date unavailable";
    section.append(el("p", "hint", `Finished ${when} · ${finished.imported ? "Imported history" : finished.source}`));
  } else {
    const row = el("div", "editor-row");
    row.append(el("p", "hint", "Not marked finished."));
    const mark = button("Mark as finished", "", async () => {
      mark.disabled = true;
      try {
        await invoke("mark_book_finished", { bookId: book.id });
        current.justFinished = true;
        current.editingRating = true;
        await reload(book.id);
        renderEditor();
        dialog.querySelector(".rating-input")?.focus();
      } catch (error) {
        mark.disabled = false;
        errorLine(section, String(error));
      }
    });
    mark.title = "Records the current date and time as when you finished.";
    row.append(mark);
    section.append(row);
  }
  section.append(errorSlot());
  return section;
}

function errorSlot() {
  const line = el("p", "editor-error");
  line.setAttribute("role", "alert");
  line.hidden = true;
  return line;
}

// --- Rating ------------------------------------------------------------------------------------------

const STAR_SIZE = 32;
const STAR_GAP = 6;
const RAIL = STAR_SIZE * 5 + STAR_GAP * 4;

/** `RatingSelection.value(at:)`: a gap belongs to the star before it; outside the rail clamps. */
function valueAt(x) {
  if (!Number.isFinite(x) || x <= 0) return 0;
  if (x >= RAIL) return 5;
  const index = Math.min(4, Math.floor(x / (STAR_SIZE + STAR_GAP)));
  const within = Math.min(STAR_SIZE, Math.max(0, x - index * (STAR_SIZE + STAR_GAP)));
  return Math.min(5, index + Math.ceil((within / STAR_SIZE) * 4) / 4);
}

function ratingSection() {
  const { book } = current;
  const section = el("section", "editor-section");
  section.setAttribute("aria-labelledby", "rating-title");
  const title = el("h3", "", "Your rating");
  title.id = "rating-title";
  section.append(title);

  if (!current.editingRating) {
    const row = el("div", "editor-row");
    row.append(book.rating == null ? el("p", "hint", "Not rated") : stars(book.rating, 20));
    row.append(button(book.rating == null ? "Rate this book" : "Edit rating", "", () => {
      current.editingRating = true;
      current.ratingDraft = book.rating ?? null;
      section.replaceWith(ratingSection());
      dialog.querySelector(".rating-input").focus();
    }));
    section.append(row);
    return section;
  }

  const input = el("div", "rating-input");
  input.tabIndex = 0;
  input.setAttribute("role", "slider");
  input.setAttribute("aria-label", "Book rating");
  input.setAttribute("aria-valuemin", "0");
  input.setAttribute("aria-valuemax", "5");
  input.title = "Click or drag the stars. Arrow keys fine-tune by a quarter.";
  const value = el("span", "rating-value");
  value.setAttribute("aria-hidden", "true");

  const draw = (shown) => {
    input.replaceChildren(starsGraphic(shown, STAR_SIZE, STAR_GAP));
    const draft = current.ratingDraft;
    input.setAttribute("aria-valuenow", String(draft ?? 0));
    input.setAttribute("aria-valuetext", ratingDescription(draft));
    // Only a real rating shows a number, so zero stays distinct from no rating.
    value.textContent = shown == null ? "" : ratingText(shown);
    save.disabled = draft == null;
    minus.disabled = draft == null || draft <= 0;
    plus.disabled = draft != null && draft >= 5;
  };
  const set = (next) => {
    current.ratingDraft = Math.min(5, Math.max(0, next));
    draw(current.ratingDraft);
  };
  const xOf = (event) => event.clientX - input.getBoundingClientRect().left - 6;
  input.addEventListener("pointerdown", (event) => {
    input.setPointerCapture(event.pointerId);
    set(valueAt(xOf(event)));
  });
  input.addEventListener("pointermove", (event) => {
    if (input.hasPointerCapture(event.pointerId)) set(valueAt(xOf(event)));
    else draw(valueAt(xOf(event)));
  });
  input.addEventListener("pointerleave", () => draw(current.ratingDraft));
  input.addEventListener("keydown", (event) => {
    const now = current.ratingDraft ?? 0;
    const step = { ArrowRight: 0.25, ArrowUp: 0.25, ArrowLeft: -0.25, ArrowDown: -0.25 }[event.key];
    if (step !== undefined) set(now + step);
    else if (event.key === "Home") set(0);
    else if (event.key === "End") set(5);
    else return;
    event.preventDefault();
  });

  const fine = el("div", "rating-fine");
  const zero = button("0", "", () => set(0));
  zero.setAttribute("aria-label", "Rate zero stars");
  const minus = button("−", "", () => set((current.ratingDraft ?? 0) - 0.25));
  minus.setAttribute("aria-label", "Decrease rating by a quarter star");
  const plus = button("+", "", () => set((current.ratingDraft ?? 0) + 0.25));
  plus.setAttribute("aria-label", "Increase rating by a quarter star");
  fine.append(value, zero, minus, plus);

  const actions = el("div", "actions");
  const save = button("Save rating", "primary", () => saveRating(current.ratingDraft, section));
  const cancel = button("Cancel", "", () => {
    current.editingRating = false;
    section.replaceWith(ratingSection());
  });
  actions.append(save, cancel);
  if (book.rating != null) actions.append(button("Clear rating", "quiet", () => saveRating(null, section)));

  section.append(input, fine, actions, el("p", "hint", "Quarter-star steps. Zero is a rating; no rating is left blank."), errorSlot());
  draw(current.ratingDraft);
  return section;
}

async function saveRating(rating, section) {
  try {
    await invoke("save_book_rating", { bookId: current.book.id, rating });
    current.editingRating = false;
    await reload(current.book.id);
    const next = ratingSection();
    section.replaceWith(next);
    next.querySelector("button")?.focus();
  } catch (error) {
    errorLine(section, String(error));
  }
}

// --- Review ------------------------------------------------------------------------------------------

function reviewSection() {
  const { book } = current;
  const section = el("section", "editor-section");
  section.setAttribute("aria-labelledby", "review-title");
  const title = el("h3", "", "What stayed with you?");
  title.id = "review-title";
  const note = el("p", "hint", "Private to your journal. Included in your backups and exports; never posted online.");
  const area = el("textarea", "review-input");
  area.value = book.review ?? "";
  area.rows = 9;
  area.setAttribute("aria-label", "Written book review");
  area.setAttribute("aria-describedby", "review-counter");
  const counter = el("p", "hint");
  counter.id = "review-counter";
  const actions = el("div", "actions");
  const save = button("Save review", "primary", () => {
    if (!area.value.trim() && book.review) confirmClear(section);
    else saveReview(area.value, section);
  });
  const update = () => {
    const used = characters(area.value);
    counter.textContent = `${count(used)} / 50,000 characters`;
    counter.classList.toggle("failed", used > REVIEW_LIMIT);
    save.disabled = used > REVIEW_LIMIT || area.value === (book.review ?? "");
  };
  area.addEventListener("input", update);
  actions.append(save, button("Cancel", "", requestClose));
  if (book.review) actions.append(button("Clear review", "quiet", () => confirmClear(section)));
  section.append(title, note, area, counter, actions, errorSlot());
  update();
  return section;
}

function confirmClear(section) {
  showConfirm(dialog.querySelector(".review-confirm"), {
    question: "Clear your written review?",
    detail: "Your star rating and reading history will stay.",
    action: "Clear review",
    run: () => saveReview(null, section),
  });
}

async function saveReview(text, section) {
  try {
    await invoke("save_book_review", { bookId: current.book.id, text });
    await reload(current.book.id);
    close();
  } catch (error) {
    errorLine(section, String(error));
  }
}

// --- Choosing a book ---------------------------------------------------------------------------------

async function chooseBook() {
  ensureDialog();
  try {
    await load();
  } catch (error) {
    setStatus($("reviews-status"), `Reviews could not be read: ${error}`, true);
    return;
  }
  current = null;
  const header = el("header", "dialog-header");
  const names = el("div");
  const heading = el("h2", "book-name", "Choose a book");
  heading.id = "book-dialog-title";
  names.append(heading, el("p", "byline", "Rate it, review it, or mark it finished."));
  header.append(names, button("Close", "dialog-close", () => dialog.close()));
  const search = el("input", "search");
  search.type = "search";
  search.placeholder = "Find a title or author";
  search.setAttribute("aria-label", "Find a title or author");
  const list = el("ul", "choose-list");
  const draw = () => {
    const query = search.value.trim().toLocaleLowerCase();
    const books = snapshot.books.filter((b) => !query || `${b.title} ${b.author ?? ""}`.toLocaleLowerCase().includes(query));
    list.replaceChildren(...books.map((book) => {
      const item = el("li");
      const pick = button("", "choose-book", () => openBookEditor(book.id));
      const text = el("span");
      text.append(el("strong", "", book.title), el("small", "", book.author ?? ""));
      pick.append(cover(book, "tiny"), text);
      item.append(pick);
      return item;
    }));
    if (!books.length) list.append(el("li", "hint", snapshot.books.length ? "No matching books." : "Your Library is empty. Import an EPUB first."));
  };
  search.addEventListener("input", draw);
  draw();
  dialog.replaceChildren(header, search, list);
  if (!dialog.open) dialog.showModal();
  search.focus();
}

$("reviews-search").addEventListener("input", renderList);
$("reviews-choose").addEventListener("click", chooseBook);
onJournalChange(() => {
  if (!$("view-reviews").hidden) renderList();
});
// Development builds can open the book editor at launch: STILLLEAF_START_VIEW=book-editor for a
// reviewed book, book-editor-unfinished for an unfinished one with its rating open.
invoke("start_view")
  .then(async (view) => {
    if (view !== "book-editor" && view !== "book-editor-unfinished") return;
    await load();
    const unfinished = view === "book-editor-unfinished";
    const book = snapshot.books.find((b) => (unfinished ? !b.finished : b.review)) ?? snapshot.books[0];
    if (!book) return;
    await openBookEditor(book.id);
    if (unfinished) {
      current.editingRating = true;
      renderEditor();
    }
  })
  .catch(() => {});
