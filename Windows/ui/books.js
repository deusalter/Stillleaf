// Book details (the Mac's `BookDetailView` settings): time read, tracking and Discord exclusions,
// merging duplicate books and unmerging them, and removing a book. Also the book picker History uses to
// move a session to another book. Merges, totals and exclusions are decided on the Rust side (books.rs).
import { invoke, el, button, duration, cover, formatDate } from "./journal.js";

const changed = () => window.dispatchEvent(new Event("stillleaf-journal-changed"));
const byTitle = (a, b) => a.title.localeCompare(b.title, undefined, { sensitivity: "base" });
const label = (book) => (book.author ? `${book.title} — ${book.author}` : book.title);

async function libraryBooks() {
  return (await invoke("library_snapshot")).books;
}

// --- Book details --------------------------------------------------------------------------------

let dialog;
let state = null; // { id, books, hooks, merging, error }

function ensureDialog() {
  if (dialog) return dialog;
  dialog = el("dialog", "book-dialog book-details");
  dialog.setAttribute("aria-labelledby", "book-details-title");
  dialog.addEventListener("close", () => {
    state = null;
  });
  document.body.append(dialog);
  return dialog;
}

/** Opens a Library entry's details. `hooks.onChanged()` runs after any change, `hooks.onRemove(book)`
 * asks to remove it (the Library keeps its own confirmation). */
export async function openBookDetails(bookId, hooks = {}) {
  ensureDialog();
  state = { id: bookId, books: [], hooks, merging: false, error: "" };
  if (!(await reload())) return;
  if (!dialog.open) dialog.showModal();
  dialog.querySelector(".dialog-close")?.focus();
}

async function reload() {
  try {
    state.books = await libraryBooks();
  } catch (error) {
    state.error = `The Library could not be read: ${error}`;
  }
  const book = state.books.find((b) => b.id === state.id);
  if (!book) {
    if (dialog.open) dialog.close();
    return false;
  }
  render(book);
  return true;
}

/** Runs one change, then shows the book again (or the error) and tells the other screens. */
async function run(command, args, focusSelector, nextId) {
  try {
    await invoke(command, args);
    if (nextId) state.id = nextId;
    state.error = "";
    state.merging = false;
    state.hooks.onChanged?.();
    changed();
  } catch (error) {
    state.error = String(error);
  }
  if (dialog.open && (await reload()) && focusSelector) dialog.querySelector(focusSelector)?.focus();
}

function render(book) {
  const header = el("header", "dialog-header");
  const names = el("div");
  const title = el("h2", "book-name", book.title);
  title.id = "book-details-title";
  names.append(title);
  if (book.author) names.append(el("p", "byline", book.author));
  header.append(cover(book, "timeline"), names, button("Close", "dialog-close", () => dialog.close()));

  const error = el("p", "editor-error", state.error);
  error.setAttribute("role", "alert");
  error.hidden = !state.error;

  dialog.replaceChildren(header, error, readingSection(book), settingsSection(book), mergeSection(book), footer(book));
}

function readingSection(book) {
  const section = el("section", "editor-section");
  section.setAttribute("aria-label", "Reading");
  const figures = el("p", "books-figure");
  figures.append(el("strong", "", book.audiobook ? "Audiobook" : duration(book.seconds)), el("span", "hint", book.audiobook ? "" : " read"));
  section.append(figures);
  const lines = [];
  if (book.lastRead) lines.push(`Last read ${formatDate(book.lastRead, undefined, { dateStyle: "medium" })}`);
  if (book.merged.length) lines.push("Includes reading from its merged copies.");
  if (!book.editionId) lines.push("Its EPUB is not on this PC.");
  if (lines.length) section.append(el("p", "hint", lines.join(" · ")));
  return section;
}

/** A switch row: the label states what turning it on does. */
function switchRow(id, text, hint, checked, onChange) {
  const row = el("div", "books-switch");
  const input = el("input");
  input.type = "checkbox";
  input.id = id;
  input.setAttribute("role", "switch");
  input.checked = checked;
  input.addEventListener("change", () => onChange(input.checked));
  const words = el("label");
  words.htmlFor = id;
  words.append(el("span", "books-switch-label", text), el("span", "hint", hint));
  row.append(words, input);
  return row;
}

function settingsSection(book) {
  const section = el("section", "editor-section");
  section.append(el("h3", "", "Book settings"));
  const save = (tracking, sharing, focus) =>
    run("set_book_exclusions", { bookId: book.id, trackingExcluded: tracking, sharingExcluded: sharing }, focus);
  section.append(
    switchRow("book-no-tracking", "Don't track reading of this book",
      "New reading isn't recorded, even with the book open in front of you.",
      book.trackingExcluded, (on) => save(on, book.sharingExcluded, "#book-no-tracking")),
    switchRow("book-no-sharing", "Don't show this book on Discord",
      "Your Discord card never names it, even when sharing is on.",
      book.sharingExcluded, (on) => save(book.trackingExcluded, on, "#book-no-sharing")),
    el("p", "hint", book.merged.length
      ? "Changing these keeps existing history, and applies to its merged copies too."
      : "Changing these keeps existing history."),
  );
  return section;
}

function mergeSection(book) {
  const section = el("section", "editor-section");
  section.append(el("h3", "", "Merged copies"));
  if (book.merged.length) {
    section.append(el("p", "hint", "Reading from these copies counts toward this book."));
    const list = el("ul", "books-merged");
    list.append(...book.merged.map((copy) => {
      const item = el("li", "editor-row");
      const name = el("span");
      name.append(el("span", "books-merged-title", copy.title));
      if (copy.author) name.append(el("span", "hint", ` · ${copy.author}`));
      const undo = button("Unmerge", "", () => run("unmerge_book", { sourceId: copy.id }, ".books-merge-open"));
      undo.setAttribute("aria-label", `Unmerge ${copy.title}`);
      item.append(name, undo);
      return item;
    }));
    section.append(list);
  } else {
    section.append(el("p", "hint", "Two copies of one book? Merge them so their reading counts once."));
  }
  const others = state.books.filter((b) => b.id !== book.id && !b.audiobook).sort(byTitle);
  if (book.audiobook) {
    section.append(el("p", "hint", "Audiobook editions stay separate so their audio files and listening positions remain accessible."));
  } else if (!others.length) {
    section.append(el("p", "hint", "There is no other book to merge with. Audiobook editions stay separate."));
  } else if (!state.merging) {
    const row = el("div", "actions");
    row.append(button("Merge with…", "books-merge-open", () => {
      state.merging = true;
      render(book);
      dialog.querySelector("#books-merge-with")?.focus();
    }));
    section.append(row);
  } else {
    section.append(mergeForm(book, others));
  }
  return section;
}

function mergeForm(book, others) {
  const form = el("form", "books-merge");
  const field = el("label", "field", "Merge with");
  const select = el("select");
  select.id = "books-merge-with";
  select.append(new Option("Choose a book", ""), ...others.map((b) => new Option(label(b), b.id)));
  field.append(select);
  const keep = el("fieldset", "segmented-field books-keep");
  keep.append(el("legend", "", "Keep"));
  const choice = (value, text, checked) => {
    const option = el("label");
    const input = el("input");
    input.type = "radio";
    input.name = "books-keep";
    input.value = value;
    input.checked = checked;
    option.append(input, document.createTextNode(` ${text}`));
    return option;
  };
  const otherChoice = choice("other", "The book you choose", true);
  keep.append(otherChoice, choice("this", `“${book.title}”`, false));
  const note = el("p", "hint", "The book you keep is the one the Library shows, with both books' reading counted together. Nothing is deleted, and you can unmerge later.");
  const actions = el("div", "actions");
  const merge = button("Merge", "primary");
  merge.type = "submit";
  merge.disabled = true;
  select.addEventListener("change", () => {
    merge.disabled = !select.value;
    const other = others.find((b) => b.id === select.value);
    otherChoice.lastChild.textContent = other ? ` “${other.title}”` : " The book you choose";
  });
  actions.append(button("Cancel", "quiet", () => {
    state.merging = false;
    render(book);
    dialog.querySelector(".books-merge-open")?.focus();
  }), merge);
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    if (!select.value) return;
    const keepThis = form.querySelector("input[name=books-keep]:checked")?.value === "this";
    const [sourceId, targetId] = keepThis ? [select.value, book.id] : [book.id, select.value];
    // The dialog follows the book that is kept.
    run("merge_books", { sourceId, targetId }, ".books-merge-open", targetId);
  });
  form.append(field, keep, note, actions);
  return form;
}

function footer(book) {
  const section = el("section", "editor-section");
  if (book.merged.length) {
    section.append(el("p", "hint", "Unmerge its copies to remove this book."));
    return section;
  }
  const row = el("div", "actions");
  const remove = button("Remove…", "danger", async () => {
    if (await state.hooks.onRemove?.(book)) dialog.close();
  });
  remove.setAttribute("aria-label", `Remove ${book.title}`);
  row.append(remove);
  section.append(row);
  return section;
}

// --- Choosing a book (History's "Move to book…") ---------------------------------------------------

/** A small sheet with the Library's books. Resolves to the chosen book, or null when cancelled. */
export async function chooseBook({ heading, detail, action, excludeId }) {
  const books = (await libraryBooks()).filter((b) => b.id !== excludeId).sort(byTitle);
  return new Promise((resolve) => {
    const sheet = el("dialog", "sheet");
    sheet.setAttribute("aria-labelledby", "choose-book-title");
    const form = el("form");
    form.method = "dialog";
    const title = el("h2", "", heading);
    title.id = "choose-book-title";
    form.append(title);
    if (detail) form.append(el("p", "hint", detail));
    const field = el("label", "field", "Book");
    const select = el("select");
    select.append(new Option(books.length ? "Choose a book" : "No other books", ""), ...books.map((b) => new Option(label(b), b.id)));
    field.append(select);
    const actions = el("div", "actions");
    const go = button(action, "primary");
    go.type = "submit";
    go.disabled = true;
    select.addEventListener("change", () => { go.disabled = !select.value; });
    actions.append(button("Cancel", "quiet", () => sheet.close()), go);
    form.append(field, actions);
    let chosen = null;
    form.addEventListener("submit", () => { chosen = books.find((b) => b.id === select.value) ?? null; });
    sheet.addEventListener("close", () => {
      sheet.remove();
      resolve(chosen);
    });
    sheet.append(form);
    document.body.append(sheet);
    sheet.showModal();
    select.focus();
  });
}
