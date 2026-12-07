// "Add reading": time or pages read away from the reader, entered by hand.
const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args);
const $ = (id) => document.getElementById(id);

const NEW_BOOK = "__new__";
const pad = (n) => String(n).padStart(2, "0");

function number(id) {
  const value = $(id).value.trim();
  return value === "" ? null : Number(value);
}

async function openDialog() {
  const books = await invoke("library_snapshot").then((s) => s.books).catch(() => []);
  const select = $("reading-book");
  select.replaceChildren(
    ...books.map((book) => new Option(book.author ? `${book.title} — ${book.author}` : book.title, book.id)),
    new Option("A new book…", NEW_BOOK),
  );
  select.value = books.length ? books[0].id : NEW_BOOK;
  $("reading-new-book").hidden = select.value !== NEW_BOOK;
  const now = new Date();
  $("reading-date").value = `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`;
  $("reading-date").max = $("reading-date").value;
  $("reading-time").value = `${pad(now.getHours())}:${pad(now.getMinutes())}`;
  for (const id of ["reading-minutes", "reading-pages", "reading-from", "reading-to", "reading-title-input", "reading-author"]) $(id).value = "";
  $("reading-error").textContent = "";
  $("reading-dialog").showModal();
}

$("reading-book").addEventListener("change", (event) => {
  $("reading-new-book").hidden = event.target.value !== NEW_BOOK;
});
$("reading-cancel").addEventListener("click", () => $("reading-dialog").close());
$("add-reading").addEventListener("click", () => openDialog().catch(() => {}));

$("reading-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const chosen = $("reading-book").value;
  const fromPage = number("reading-from"), toPage = number("reading-to");
  const range = fromPage != null || toPage != null;
  const entry = {
    bookId: chosen === NEW_BOOK ? null : chosen,
    title: chosen === NEW_BOOK ? $("reading-title-input").value : null,
    author: chosen === NEW_BOOK ? $("reading-author").value : null,
    date: $("reading-date").value,
    time: $("reading-time").value,
    minutes: number("reading-minutes"),
    pages: range ? null : number("reading-pages"),
    fromPage: range ? fromPage : null,
    toPage: range ? toPage : null,
  };
  $("reading-save").disabled = true;
  try {
    const title = await invoke("add_reading", { entry });
    $("reading-dialog").close();
    const notice = $("today-notice");
    notice.textContent = `Added reading for ${title}.`;
    notice.hidden = false;
    window.dispatchEvent(new Event("stillleaf-journal-changed"));
  } catch (error) {
    $("reading-error").textContent = String(error);
  } finally {
    $("reading-save").disabled = false;
  }
});
