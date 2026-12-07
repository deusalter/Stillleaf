// The Library window. It talks to the Rust side only through the app's own commands.
import { openBookDetails } from "./books.js";

const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args);
const $ = (id) => document.getElementById(id);

// Jacket colours for books without a cover, picked by title so a book keeps its colour.
const jackets = ["#176650", "#2f5d73", "#7a4b3a", "#5b4a72", "#3d5a3a", "#6b5a2e"];
const jacketFor = (title) => jackets[[...title].reduce((sum, ch) => sum + ch.codePointAt(0), 0) % jackets.length];

function duration(seconds) {
  const minutes = Math.round(seconds / 60);
  if (minutes < 1) return "Not started";
  if (minutes < 60) return `${minutes} min read`;
  const hours = Math.floor(minutes / 60), rest = minutes % 60;
  return rest ? `${hours} h ${rest} min read` : `${hours} h read`;
}

function element(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function showStatus(text) {
  const status = $("status");
  status.textContent = text;
  status.hidden = !text;
}

function render({ books }) {
  $("count").textContent = books.length === 1 ? "1 book" : `${books.length} books`;
  $("empty").hidden = books.length > 0;
  const list = $("books");
  list.replaceChildren(
    ...books.map((book) => {
      const item = element("li", "book");
      const open = element("button", "cover-button");
      open.type = "button";
      if (book.editionId) {
        open.setAttribute("aria-label", `Read ${book.title}`);
        open.addEventListener("click", () => openBook(book));
      } else {
        open.disabled = true;
        open.setAttribute("aria-label", `${book.title} (not on this PC)`);
      }
      if (book.cover) {
        const image = element("img", "cover");
        image.src = book.cover;
        image.alt = "";
        open.append(image);
      } else {
        const jacket = element("div", "jacket");
        jacket.style.background = jacketFor(book.title);
        jacket.append(element("span", "", book.title), element("small", "", book.author ?? ""));
        open.append(jacket);
      }
      const meta = element("div");
      meta.append(element("p", "book-title", book.title));
      const facts = [book.author, book.audiobook ? "Audiobook" : duration(book.seconds)].filter(Boolean);
      if (book.merged.length) facts.push(book.merged.length === 1 ? "1 merged copy" : `${book.merged.length} merged copies`);
      meta.append(element("p", "book-meta", facts.join(" · ")));
      const details = element("button", "book-details-open", "Details");
      details.type = "button";
      details.setAttribute("aria-label", `Details for ${book.title}`);
      details.addEventListener("click", () => openBookDetails(book.id, { onChanged: refresh, onRemove: removeBook }));
      meta.append(details);
      item.append(open, meta);
      return item;
    }),
  );
}

async function refresh() {
  try {
    render(await invoke("library_snapshot"));
  } catch (error) {
    showStatus(`The Library could not be read: ${error}`);
  }
}

/** Resolves true once the book is gone. */
async function removeBook(book) {
  const what = book.editionId
    ? "its reading history, saved place, bookmarks and highlights. The EPUB goes to the Recycle Bin."
    : "its reading history.";
  if (!window.confirm(`Remove "${book.title}"? This deletes ${what} Exports and backups you saved elsewhere are not touched.`)) return false;
  try {
    await invoke("remove_book", { bookId: book.id });
    showStatus(`Removed ${book.title}.`);
    await refresh();
    return true;
  } catch (error) {
    showStatus(`${book.title} could not be removed: ${error}`);
    return false;
  }
}

async function openBook(book) {
  try {
    await invoke("open_book", { editionId: book.editionId });
  } catch (error) {
    showStatus(`${book.title} could not be opened: ${error}`);
  }
}

async function reportImports(results) {
  if (!results.length) return;
  const added = results.filter((r) => r.imported && !r.duplicate).length;
  const already = results.filter((r) => r.duplicate).length;
  const failed = results.filter((r) => !r.imported);
  const parts = [];
  if (added) parts.push(added === 1 ? "Added 1 book." : `Added ${added} books.`);
  if (already) parts.push(already === 1 ? "1 was already here." : `${already} were already here.`);
  for (const item of failed) parts.push(`${item.file}: ${item.message}`);
  showStatus(parts.join(" "));
  await refresh();
}

async function importBooks() {
  try {
    await reportImports(await invoke("import_epubs"));
  } catch (error) {
    showStatus(`Import failed: ${error}`);
  }
}

$("import").addEventListener("click", importBooks);
$("import-empty").addEventListener("click", importBooks);
window.addEventListener("focus", refresh);
// EPUBs dropped on the window are imported by the app, which then reports here.
window.addEventListener("stillleaf-imported", (event) => {
  const results = Array.isArray(event.detail) ? event.detail : [];
  if (results.length) reportImports(results).catch(() => {});
  else showStatus("Drop EPUB files to add them to your Library.");
});
refresh();
