// Timeline: finished books by confirmed finish date, newest first, grouped by year in the journal's
// calendar zone (`FinishedBookTimeline`). A row opens the book's rating and review.
import { invoke, el, button, cover, stars, ratingDescription, formatDate, setStatus } from "./journal.js";
import { openBookEditor, onJournalChange } from "./reviews.js";

const $ = (id) => document.getElementById(id);
let timeline = { years: [], undated: [], timezoneId: "UTC" };

function matches(entry, query) {
  if (!query) return true;
  const needle = query.toLocaleLowerCase();
  return entry.title.toLocaleLowerCase().includes(needle) || (entry.author ?? "").toLocaleLowerCase().includes(needle);
}

function row(entry) {
  const zone = timeline.timezoneId;
  const item = el("li");
  const open = button("", "timeline-row", () => openBookEditor(entry.id));
  const date = el("div", "timeline-date");
  date.setAttribute("aria-hidden", "true");
  if (entry.finishedAt != null) {
    date.append(
      el("strong", "", formatDate(entry.finishedAt, zone, { month: "short", day: "numeric" })),
      el("span", "", formatDate(entry.finishedAt, zone, { weekday: "short" })),
    );
  } else {
    date.append(el("span", "", "—"));
  }
  const text = el("div", "timeline-text");
  text.append(el("span", "book-name", entry.title));
  if (entry.author) text.append(el("span", "byline", entry.author));
  const meta = el("span", "timeline-meta");
  const rated = stars(entry.rating);
  rated.setAttribute("aria-hidden", "true");
  meta.append(rated, el("span", "hint", entry.source));
  text.append(meta);
  const chevron = el("span", "chevron", "›");
  chevron.setAttribute("aria-hidden", "true");
  open.append(date, cover(entry, "timeline"), text, chevron);

  const finished = entry.finishedAt != null
    ? `finished ${formatDate(entry.finishedAt, zone, { month: "long", day: "numeric", year: "numeric" })}`
    : "finish date unavailable";
  const rating = entry.rating != null ? `rated ${ratingDescription(entry.rating)}` : "not rated";
  open.setAttribute("aria-label", `${entry.title}${entry.author ? ` by ${entry.author}` : ""}, ${finished}, ${rating}. Open to rate or review.`);
  item.append(open);
  return item;
}

function group(title, note, entries) {
  const section = el("section", "timeline-year");
  const head = el("header", "timeline-year-head");
  head.append(el("h2", "numeral", title), el("p", "hint", note));
  const list = el("ul", "timeline-list");
  list.append(...entries.map(row));
  section.append(head, list);
  return section;
}

function render() {
  const query = $("timeline-search").value.trim();
  const years = timeline.years
    .map((year) => ({ year: year.year, entries: year.entries.filter((e) => matches(e, query)) }))
    .filter((year) => year.entries.length);
  const undated = timeline.undated.filter((e) => matches(e, query));
  const total = timeline.years.reduce((sum, y) => sum + y.entries.length, 0) + timeline.undated.length;
  $("timeline-count").textContent = total === 1 ? "1 finished book" : `${total} finished books`;
  const out = $("timeline-groups");
  if (!years.length && !undated.length) {
    const empty = el("div", "journal-empty");
    empty.append(
      el("h2", "", query ? "No matching books" : "No finished books yet"),
      el("p", "", query
        ? "Try another title or author."
        : "Books you mark finished appear here with their dates. Mark one finished from Reviews."),
    );
    out.replaceChildren(empty);
    return;
  }
  const groups = years.map((y) => group(String(y.year), `${y.entries.length} ${y.entries.length === 1 ? "book" : "books"}`, y.entries));
  if (undated.length) {
    groups.push(group("Date unavailable",
      "These completion records have no saved finish date, so they appear after the dated timeline.", undated));
  }
  out.replaceChildren(...groups);
}

export async function refreshTimeline() {
  try {
    timeline = await invoke("finished_timeline");
    setStatus($("timeline-status"), "");
    render();
  } catch (error) {
    setStatus($("timeline-status"), `The timeline could not be read: ${error}`, true);
  }
}

$("timeline-search").addEventListener("input", render);
onJournalChange(() => {
  if (!$("view-timeline").hidden) refreshTimeline();
});
