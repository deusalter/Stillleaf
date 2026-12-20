// History: Day / Week / Month / Year (`HistoryView`, `HistoryAtlas*`). The Rust side keeps the
// calendar navigation and prepares each period with the Mac's atlas rules; this file draws it.
import {
  invoke, el, button, duration, count, pages, pageWord, formatDate, zoneLabel, cover, svg, setStatus, UNKNOWN_BOOK,
} from "./journal.js";
import { chooseBook } from "./books.js";

const $ = (id) => document.getElementById(id);
const SCALES = ["day", "week", "month", "year"];
const MODES = { automatic: "Automatic", manual: "Manual", imported: "Imported", listening: "Listening" };

let view = null;
let selectedBook = null; // Day scale: one book's sessions, or all of them.
let generation = 0; // Rejects a slow answer that a later click has replaced.
let focusKey = null; // The day cell to keep focus on across a re-render.

async function request(action, extra = {}) {
  const token = ++generation;
  $("history-content").setAttribute("aria-busy", "true");
  try {
    const next = await invoke("history_view", { action, ...extra });
    if (token !== generation) return;
    if (!view || next.scale !== view.scale || next.periodStart !== view.periodStart) selectedBook = null;
    view = next;
    setStatus($("history-status"), "");
    render();
  } catch (error) {
    if (token === generation) setStatus($("history-status"), `History could not be read: ${error}`, true);
  } finally {
    if (token === generation) $("history-content").removeAttribute("aria-busy");
  }
}

export const refreshHistory = () => request("current");
const select = (date, scale) => request("select", { date, scale });

// --- Shared pieces -----------------------------------------------------------------------------------

const zone = () => view.timezoneId;
const book = (id) => view.books[id];
const titleOf = (id) => book(id)?.title ?? UNKNOWN_BOOK;
const colourOf = (id) => `c${book(id)?.colour ?? 0}`;
const time = (ms) => formatDate(ms, zone(), { hour: "numeric", minute: "2-digit", timeZoneName: "short" });
const longDay = (ms) => formatDate(ms, zone(), { weekday: "long", month: "long", day: "numeric" });

function periodTitle() {
  const z = zone();
  const year = (ms) => formatDate(ms, z, { year: "numeric" });
  switch (view.scale) {
    case "day":
      return formatDate(view.periodStart, z, { weekday: "long", month: "long", day: "numeric", year: "numeric" });
    case "week": {
      const sameYear = year(view.periodStart) === year(view.periodLastDay);
      const first = formatDate(view.periodStart, z, sameYear
        ? { month: "short", day: "numeric" }
        : { month: "short", day: "numeric", year: "numeric" });
      return `${first} – ${formatDate(view.periodLastDay, z, { month: "short", day: "numeric", year: "numeric" })}`;
    }
    case "month":
      return formatDate(view.periodStart, z, { month: "long", year: "numeric" });
    default:
      return year(view.periodStart);
  }
}

function panel(title, note, className = "") {
  const section = el("section", `card atlas-panel ${className}`.trim());
  const head = el("header", "atlas-head");
  head.append(el("h2", "atlas-title", title));
  if (note) head.append(el("p", "hint", note));
  section.append(head);
  return section;
}

function legend(ids) {
  const list = el("ul", "atlas-legend");
  list.setAttribute("aria-label", "Books");
  list.append(...ids.map((id) => {
    const item = el("li");
    item.append(el("span", `dot ${colourOf(id)}`), el("span", "", titleOf(id) + (book(id)?.audiobook ? " (audio)" : "")));
    return item;
  }));
  return list;
}

/** `AtlasBookLabel`: cover, title and a detail line or two. */
function bookLabel(id, detail) {
  const label = el("div", "atlas-book");
  const text = el("div");
  text.append(el("p", "book-name", titleOf(id)));
  for (const line of (detail ?? book(id)?.author ?? "").split("\n").filter(Boolean)) text.append(el("p", "hint", line));
  label.append(cover(book(id), "small"), text);
  return label;
}

const bookDetail = (entry) =>
  [entry.pages > 0 ? pages(entry.pages) : "", `${duration(entry.seconds)} recorded`, entry.position ? `Recorded position ${entry.position}` : ""]
    .filter(Boolean).join("\n");

function metric(value, label) {
  const node = el("p", "metric");
  node.append(el("strong", "", value), el("span", "", ` ${label}`));
  return node;
}

/** `DailyGoalProgress.summary`. */
function goalSummary(goal) {
  const noun = (n) => (goal.unit === "pages" ? (Math.trunc(n) === 1 ? "page" : "pages") : (Math.trunc(n) === 1 ? "minute" : "minutes"));
  const shown = goal.value > 0 && goal.value < 1 ? "<1" : count(Math.trunc(goal.value));
  return goal.target != null ? `${shown} / ${Math.trunc(goal.target)} ${noun(goal.target)}` : `${shown} ${noun(goal.value)} · no goal`;
}

function summary() {
  const row = el("div", "atlas-summary");
  const metrics = el("div", "metrics");
  if (view.pages > 0) metrics.append(metric(count(view.pages), pageWord(view.pages)));
  metrics.append(metric(duration(view.creditedSeconds), "recorded"));
  if (view.scale !== "day") metrics.append(metric(String(view.activeDays), view.activeDays === 1 ? "active day" : "active days"));
  row.append(metrics);
  if (view.goal) {
    const goal = el("p", "goal-line", view.goal.reached ? "✓ Daily goal reached" : goalSummary(view.goal));
    goal.setAttribute("aria-label", `Daily goal: ${goalSummary(view.goal)}`);
    row.append(goal);
  }
  return row;
}

// --- Sessions (Day, and Month's selected day) --------------------------------------------------------

function modeTags(modes) {
  const tags = el("span", "mode-tags");
  for (const mode of modes) tags.append(el("span", `mode-tag mode-${mode}`, MODES[mode] ?? mode));
  return tags;
}

/** `AtlasSessionCard`. */
function sessionCard(session) {
  const card = el("article", "session-card");
  card.append(el("p", "hint", `${time(session.start)} – ${time(session.end)}`));
  card.append(bookLabel(session.bookId));
  const figures = el("p", "session-figures");
  if (session.pages > 0) figures.append(el("strong", "", pages(session.pages)));
  figures.append(el("span", "", `${duration(session.creditedSeconds)} ${session.listening ? "listening" : "recorded"}`));
  figures.append(modeTags(session.modes));
  card.append(figures);
  if (session.position) card.append(el("p", "hint", `Position ${session.position}`));
  if (session.manualPages > 0) {
    card.append(el("p", "hint", `Includes ${count(session.manualPages)} manually added ${pageWord(session.manualPages)}`));
  }
  const details = el("details", "session-details");
  details.append(el("summary", "", "Session details"));
  const parts = el("ul");
  parts.append(...session.parts.map((part) => {
    const item = el("li");
    item.append(
      el("span", "", `${time(part.start)} – ${time(part.end)}`),
      el("span", "hint", `${duration(part.seconds)} · ${part.disposition === "credited" ? "Credited" : "Excluded"} · ${MODES[part.mode] ?? part.mode}`),
      correctionButtons(part, session),
    );
    return item;
  }));
  details.append(parts);
  const move = action("Move to book…", () => moveSession(session));
  const remove = action("Delete session…", () => deleteSession(session));
  details.append(move, remove);
  card.append(details);
  return card;
}

// --- Corrections (the Mac's editInterval, splitInterval and deleteSession) --------------------------------

/** "21:30" on the day of `base`, in this PC's time zone (the journal's calendar zone), as milliseconds. */
function at(base, text) {
  const match = /^\s*(\d{1,2})[:.](\d{2})\s*$/.exec(text ?? "");
  if (!match || Number(match[1]) > 23 || Number(match[2]) > 59) return null;
  const date = new Date(base);
  date.setHours(Number(match[1]), Number(match[2]), 0, 0);
  return date.getTime();
}
const action = (label, onClick) => button(label, "quiet correction", onClick);
const clock = (ms) => { const d = new Date(ms); return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`; };

async function correct(command, args, done) {
  try {
    await invoke(command, args);
    setStatus($("history-status"), done);
    await request("current");
    window.dispatchEvent(new Event("stillleaf-journal-changed"));
  } catch (error) {
    setStatus($("history-status"), String(error), true);
  }
}

function correctionButtons(part, session) {
  const row = el("span", "correction-row");
  const credited = part.disposition === "credited";
  row.append(
    action(credited ? "Don't count" : "Count", () =>
      correct("set_interval_credited", { intervalId: part.intervalId, credited: !credited },
        credited ? "That reading no longer counts toward totals." : "That reading counts again.")),
    action("Change times…", () => {
      const start = at(part.intervalStart, window.prompt("Started at (HH:MM)", clock(part.intervalStart)));
      const end = start == null ? null : at(part.intervalEnd, window.prompt("Finished at (HH:MM)", clock(part.intervalEnd)));
      if (start == null || end == null) return;
      correct("edit_interval", { intervalId: part.intervalId, start, end, bookId: session.bookId, credited },
        "Times changed. The new times count as time you entered.");
    }),
    action("Split…", () => {
      const split = at(part.intervalStart, window.prompt("Split at (HH:MM)", clock((part.intervalStart + part.intervalEnd) / 2)));
      if (split == null) return;
      correct("split_interval", { intervalId: part.intervalId, at: split }, "Split into two sessions.");
    }),
  );
  return row;
}

/** `editInterval` with another book and the same bounds, for every part: time, mode and credit stay. */
async function moveSession(session) {
  let book;
  try {
    book = await chooseBook({
      heading: "Move to book",
      detail: `Moves this session's reading from ${titleOf(session.bookId)} to another book. Its times, recorded time and credit stay as they are.`,
      action: "Move",
      excludeId: session.bookId,
    });
  } catch (error) {
    setStatus($("history-status"), `The Library could not be read: ${error}`, true);
    return;
  }
  if (!book) return;
  const intervalIds = [...new Set(session.parts.map((part) => part.intervalId))];
  await correct("move_session", { intervalIds, bookId: book.id }, `Moved to ${book.title}.`);
}

async function deleteSession(session) {
  if (!window.confirm("Delete this session? Its time and pages are removed for good, and synced devices delete it too.")) return;
  await correct("delete_sessions", { sessionIds: session.sessionIds }, "Session deleted.");
}

/** A compact session line for the Month scale's selected day. */
function sessionLine(session) {
  const item = el("li", "session-line");
  const head = el("p");
  head.append(el("span", "", `${time(session.start)} – ${time(session.end)}`), modeTags(session.modes));
  const parts = [titleOf(session.bookId), `${duration(session.creditedSeconds)} ${session.listening ? "listening" : "recorded"}`];
  if (session.pages > 0) parts.push(pages(session.pages));
  item.append(head, el("p", "hint", parts.join(" · ")));
  return item;
}

// --- Month ---------------------------------------------------------------------------------------------

function ring(entries) {
  const size = 44, radius = 19.5;
  const root = svg("svg", { width: size, height: size, viewBox: `0 0 ${size} ${size}`, class: "ring-day", "aria-hidden": "true" });
  root.append(svg("circle", { cx: 22, cy: 22, r: radius, class: "ring-day-track", pathLength: 100 }));
  const total = entries.reduce((sum, e) => sum + e.seconds, 0);
  let elapsed = 0;
  for (const entry of entries) {
    const share = (entry.seconds / total) * 100;
    root.append(svg("circle", {
      cx: 22, cy: 22, r: radius, pathLength: 100,
      class: `ring-day-segment ${colourOf(entry.id)}`,
      "stroke-dasharray": `${share} ${100 - share}`,
      "stroke-dashoffset": String(-elapsed),
      transform: "rotate(-90 22 22)",
    }));
    elapsed += share;
  }
  return root;
}

function openDay(day) {
  if (!day.future) select(day.date, "day");
}

/** Arrow keys move between days, Home/End to the month's ends; Enter opens the day. */
function gridKeys(event, cells, index, day) {
  const moves = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -7, ArrowDown: 7 };
  if (event.key === "Enter") {
    event.preventDefault();
    openDay(day);
    return;
  }
  let target = null;
  if (event.key in moves) target = index + moves[event.key];
  else if (event.key === "Home") target = 0;
  else if (event.key === "End") target = cells.length - 1;
  if (target === null) return;
  event.preventDefault();
  const next = cells[Math.max(0, Math.min(cells.length - 1, target))];
  next?.focus();
}

function monthView() {
  const days = new Map(view.days.map((d) => [d.key, d]));
  const selectedKey = view.detail?.key;
  const grid = el("div", "month-grid");
  // Weeks start on Sunday, as the Mac's calendar has them. 1 January 2023 was a Sunday.
  for (let i = 0; i < 7; i++) {
    const name = el("span", "weekday", formatDate(Date.UTC(2023, 0, 1 + i, 12), "UTC", { weekday: "short" }));
    name.setAttribute("aria-hidden", "true");
    grid.append(name);
  }
  const cells = [];
  for (const cell of view.monthCells) {
    const day = days.get(cell.key);
    if (!cell.inMonth || !day) {
      grid.append(el("span", "month-blank"));
      continue;
    }
    const entries = day.books.filter((b) => b.seconds > 0);
    const target = button("", "month-day", () => {
      focusKey = day.key;
      select(day.date, "month");
    });
    target.dataset.key = day.key;
    target.disabled = day.future;
    target.setAttribute("aria-pressed", String(day.key === selectedKey));
    if (day.key === view.today) target.setAttribute("aria-current", "date");
    const face = el("span", "month-face");
    face.append(ring(entries), el("span", "month-number", String(Number(day.key.slice(8)))));
    const label = day.seconds > 0 ? duration(day.seconds) : day.pages > 0 ? `${day.pages}p` : "—";
    target.append(face, el("span", "month-amount", label));
    const names = entries.map((e) => `${titleOf(e.id)}: ${duration(e.seconds)}`).join(", ");
    target.setAttribute("aria-label", `${longDay(day.date)}, ${duration(day.seconds)} recorded, ${pages(day.pages)}.${names ? ` ${names}.` : ""}`);
    target.title = names || "No credited time";
    target.addEventListener("dblclick", () => openDay(day));
    target.addEventListener("keydown", (event) => {
      const enabled = cells.filter((c) => !c.disabled);
      gridKeys(event, enabled, enabled.indexOf(target), day);
    });
    cells.push(target);
    grid.append(target);
  }
  const calendar = panel(formatDate(view.periodStart, zone(), { month: "long" }), "Time by book", "month-panel");
  calendar.append(grid);
  if (view.creditedBookIds.length) calendar.append(legend(view.creditedBookIds));
  calendar.append(el("p", "hint", "Ring segments show each book’s share of recorded time. Double-click or press Enter to open a day."));

  const split = el("div", "atlas-split");
  split.append(calendar, monthDetail(days.get(selectedKey)));
  return split;
}

function monthDetail(day) {
  const detail = view.detail;
  const side = el("section", "card atlas-panel atlas-detail");
  side.setAttribute("aria-live", "polite");
  const head = el("header", "atlas-head");
  head.append(el("h2", "atlas-title", formatDate(detail.date, zone(), { weekday: "long", day: "numeric" })));
  const open = button("Open day", "", () => select(detail.date, "day"));
  open.disabled = detail.future;
  head.append(open);
  side.append(head);
  const entries = detail.books.length ? detail.books : day?.books ?? [];
  if (!entries.length) {
    side.append(el("p", "hint", "No reading recorded."));
    return side;
  }
  const list = el("ul", "atlas-books");
  list.append(...entries.map((entry) => {
    const item = el("li");
    item.append(bookLabel(entry.id, bookDetail(entry)));
    return item;
  }));
  side.append(list);
  if (detail.sessions.length) {
    side.append(el("h3", "atlas-subtitle", "Sessions"));
    const sessions = el("ul", "session-lines");
    sessions.append(...detail.sessions.map(sessionLine));
    side.append(sessions);
  }
  return side;
}

// --- Week ----------------------------------------------------------------------------------------------

function weekView() {
  const most = Math.max(0, ...view.days.map((d) => d.seconds));
  const maximum = Math.max(30, Math.ceil(most / 60 / 30) * 30);
  const chart = panel("Time with your books", "Minutes", "week-panel");
  const plot = el("div", "week-plot");
  const axis = el("div", "week-axis");
  axis.setAttribute("aria-hidden", "true");
  for (let step = 3; step >= 0; step--) axis.append(el("span", "", count(Math.round((maximum * step) / 3))));
  const columns = el("div", "week-columns");
  for (const day of view.days) {
    const entries = day.books.filter((b) => b.seconds > 0);
    const column = button("", "week-day", () => openDay(day));
    column.disabled = day.future;
    if (day.key === view.today) column.setAttribute("aria-current", "date");
    const bar = el("span", "week-bar");
    const stack = el("span", "week-stack");
    for (const entry of entries) {
      const part = el("span", `week-part ${colourOf(entry.id)}`);
      part.style.height = `${(entry.seconds / 60 / maximum) * 100}%`;
      stack.append(part);
    }
    if (day.seconds > 0) stack.prepend(el("span", "week-total", duration(day.seconds)));
    bar.append(stack);
    const pagesLabel = el("span", "week-pages");
    pagesLabel.append(el("strong", "", day.future ? "—" : count(day.pages)), el("small", "", pageWord(day.pages)));
    column.append(
      bar,
      el("span", "week-name", formatDate(day.date, zone(), { weekday: "short" })),
      el("span", "hint", String(Number(day.key.slice(8)))),
      pagesLabel,
    );
    column.setAttribute("aria-label", `${longDay(day.date)}, ${duration(day.seconds)} recorded, ${pages(day.pages)}. Open day.`);
    column.title = entries.length ? entries.map((e) => `${titleOf(e.id)}: ${duration(e.seconds)}`).join("\n") : "Open day";
    columns.append(column);
  }
  plot.append(axis, columns);
  chart.append(plot);
  if (view.creditedBookIds.length) chart.append(legend(view.creditedBookIds));
  if (view.days.every((d) => d.seconds === 0)) {
    chart.append(el("p", "hint", "No recorded time this week. Select a day to see its pages and saved sessions."));
  }
  const split = el("div", "atlas-split");
  split.append(chart);
  if (view.creditedBookIds.length) {
    const side = el("section", "card atlas-panel atlas-detail");
    side.setAttribute("aria-label", "Books this week");
    const list = el("ul", "atlas-books");
    list.append(...view.creditedBookIds.map((id) => {
      const item = el("li");
      const seconds = view.secondsByBook[id] ?? 0;
      const pageCount = view.pagesByBook[id] ?? 0;
      item.append(bookLabel(id, (pageCount > 0 ? `${pages(pageCount)}\n` : "") + `${duration(seconds)} recorded`));
      return item;
    }));
    side.append(list);
    split.append(side);
  }
  return split;
}

// --- Day -----------------------------------------------------------------------------------------------

function dayView() {
  const detail = view.detail;
  const out = el("div", "atlas-stack");
  if (!detail.lanes.length) {
    const empty = panel("No reading recorded");
    empty.append(el("p", "hint", "Choose another day to explore your history."));
    out.append(empty);
  } else {
    const span = Math.max(1, detail.plotEnd - detail.plotStart);
    const at = (ms) => `${Math.min(100, Math.max(0, ((ms - detail.plotStart) / span) * 100))}%`;
    const map = panel("Session map", "Local time");
    const ticks = el("div", "lane-ticks");
    ticks.setAttribute("aria-hidden", "true");
    detail.ticks.forEach((tick, index) => {
      const label = el("span", index % 2 ? "odd" : "", formatDate(tick, zone(), { hour: "numeric" }));
      label.style.left = at(tick);
      ticks.append(label);
    });
    const tickRow = el("div", "lane");
    tickRow.append(el("span"), ticks);
    map.append(tickRow);
    for (const lane of detail.lanes) {
      const row = button("", "lane lane-button", () => {
        selectedBook = lane.id;
        renderDaySessions();
        $("history-sessions-heading")?.focus();
      });
      row.dataset.id = lane.id;
      row.setAttribute("aria-pressed", String(selectedBook === lane.id));
      const name = el("span", "lane-name");
      name.append(el("strong", "", titleOf(lane.id)), el("small", "hint", duration(lane.seconds)));
      const track = el("span", "lane-track");
      track.setAttribute("aria-hidden", "true");
      for (const tick of detail.ticks) {
        const line = el("span", "lane-grid");
        line.style.left = at(tick);
        track.append(line);
      }
      for (const part of lane.spans) {
        const mark = el("span", `lane-span ${colourOf(lane.id)}`);
        mark.style.left = at(part.start);
        mark.style.width = `max(2px, calc(${at(part.end)} - ${at(part.start)}))`;
        track.append(mark);
      }
      row.append(name, track);
      row.setAttribute("aria-label", `${titleOf(lane.id)}, ${duration(lane.seconds)} recorded. Show sessions.`);
      map.append(row);
    }
    const sessions = el("section", "card atlas-panel");
    sessions.id = "history-day-sessions";
    out.append(map, sessions);
  }
  if (detail.excluded.length) {
    const excluded = el("details", "card atlas-panel excluded");
    excluded.append(el("summary", "", `Excluded records (${detail.excluded.length})`));
    const list = el("ul", "excluded-list");
    list.append(...detail.excluded.map((slice) => {
      const item = el("li");
      item.append(el("span", "", titleOf(slice.bookId)), el("span", "hint", `${time(slice.start)} – ${time(slice.end)} · ${duration(slice.seconds)}`));
      return item;
    }));
    excluded.append(list);
    out.append(excluded);
  }
  return out;
}

function renderDaySessions() {
  const host = $("history-day-sessions");
  if (!host) return;
  const head = el("header", "atlas-head");
  const heading = el("h2", "atlas-title", selectedBook ? titleOf(selectedBook) : "Sessions");
  heading.id = "history-sessions-heading";
  heading.tabIndex = -1;
  head.append(heading);
  if (selectedBook) {
    head.append(button("All books", "", () => {
      selectedBook = null;
      renderDaySessions();
    }));
  }
  const grid = el("div", "session-grid");
  grid.append(...view.detail.sessions.filter((s) => !selectedBook || s.bookId === selectedBook).map(sessionCard));
  host.replaceChildren(head, grid);
  for (const lane of document.querySelectorAll(".lane-button")) {
    lane.setAttribute("aria-pressed", String(lane.dataset.id === selectedBook));
  }
}

// --- Year ----------------------------------------------------------------------------------------------

function monthLinks() {
  const links = el("div", "year-months");
  for (const month of view.year.months) {
    const link = button(formatDate(month.date, zone(), { month: "short" }), "year-month", () => select(month.date, "month"));
    link.disabled = month.future;
    link.setAttribute("aria-label", `Open ${formatDate(month.date, zone(), { month: "long", year: "numeric" })}`);
    links.append(link);
  }
  return links;
}

/** `RecordedDateMenu`: a book's recorded days, newest first, each opening its Day. */
function recordedMenu(row) {
  const menu = el("details", "year-label");
  const summary = el("summary");
  const text = el("span");
  const days = row.recordedDates.length;
  text.append(el("strong", "", titleOf(row.id)), el("small", "hint", `${days} recorded ${days === 1 ? "day" : "days"}`));
  summary.append(cover(book(row.id), "tiny"), text);
  const extras = [
    row.pages > 0 ? pages(row.pages) : "",
    `${duration(row.creditedSeconds)} recorded`,
    row.finishes.length ? "Finished this year" : "",
  ].filter(Boolean).join(", ");
  summary.setAttribute("aria-label", `${titleOf(row.id)}: ${days} recorded days, ${extras}. Choose a day.`);
  const list = el("ul", "year-dates");
  list.append(...row.recordedDates.map((date) => {
    const item = el("li");
    item.append(button(formatDate(date, zone(), { weekday: "short", month: "short", day: "numeric" }), "", () => select(date, "day")));
    return item;
  }));
  menu.append(summary, list);
  return menu;
}

function yearTrack(row) {
  const track = el("div", `year-track ${colourOf(row.id)}`);
  track.setAttribute("aria-hidden", "true");
  const at = (fraction) => `${Math.min(100, Math.max(0, fraction * 100))}%`;
  for (const month of view.year.months) {
    const line = el("span", "lane-grid");
    line.style.left = at(month.position);
    track.append(line);
  }
  const marks = row.activity;
  if (marks.length) {
    const reach = el("span", "year-reach");
    reach.style.left = at(marks[0].start);
    reach.style.width = `max(2px, calc(${at(marks[marks.length - 1].start)} - ${at(marks[0].start)}))`;
    track.append(reach);
  }
  for (const mark of marks) {
    const day = el("span", "year-mark");
    day.style.left = at(mark.start);
    day.style.width = `max(1px, calc(${at(mark.end)} - ${at(mark.start)} - 0.3px))`;
    track.append(day);
  }
  for (const fraction of row.finishes) {
    const diamond = el("span", "year-finish");
    diamond.style.left = at(fraction);
    track.append(diamond);
  }
  // A click opens the day under the pointer, as the Mac's chart does; the label menu is the keyboard path.
  track.addEventListener("click", (event) => {
    const box = track.getBoundingClientRect();
    const fraction = Math.min(0.999999, Math.max(0, (event.clientX - box.left) / Math.max(1, box.width)));
    const date = view.periodStart + (view.periodEnd - view.periodStart) * fraction;
    if (date <= Date.now()) select(date, "day");
  });
  return track;
}

function yearTotals(row) {
  const totals = el("div", "year-totals");
  if (row.pages > 0) totals.append(el("strong", "", count(row.pages)), el("small", "", pageWord(row.pages)));
  else if (row.creditedSeconds > 0) totals.append(el("strong", "", duration(row.creditedSeconds)), el("small", "", "recorded"));
  else totals.append(el("small", "", row.finishes.length ? "Finished" : "—"));
  return totals;
}

function yearView() {
  const chart = panel("Your year in books", "Recorded days and finishes", "year-panel");
  if (!view.year.rows.length) {
    chart.append(el("p", "hint", "No reading or finished books recorded in this year."), monthLinks());
    return chart;
  }
  const table = el("div", "year-grid");
  const header = el("div", "year-row year-header");
  header.append(el("span"), monthLinks(), el("span"));
  table.append(header);
  for (const row of view.year.rows) {
    const line = el("div", "year-row");
    line.append(recordedMenu(row), yearTrack(row), yearTotals(row));
    table.append(line);
  }
  chart.append(table);
  const key = el("ul", "atlas-legend year-legend");
  const recorded = el("li");
  recorded.append(el("span", "swatch-day"), el("span", "", "Recorded day"));
  const finished = el("li");
  finished.append(el("span", "swatch-finish"), el("span", "", "Finished"));
  key.append(recorded, finished);
  chart.append(key, el("p", "hint", "Faint spans connect a book’s first and latest session. Choose a book to open one of its days."));
  return chart;
}

// --- Rendering -----------------------------------------------------------------------------------------

function render() {
  if (!view) return;
  const name = view.scale[0].toUpperCase() + view.scale.slice(1);
  $("history-title").textContent = periodTitle();
  for (const scale of document.querySelectorAll("#history-scales [data-scale]")) {
    scale.setAttribute("aria-pressed", String(scale.dataset.scale === view.scale));
  }
  $("history-previous").setAttribute("aria-label", `Previous ${view.scale}`);
  $("history-previous").title = `Previous ${view.scale}`;
  $("history-next").setAttribute("aria-label", `Next ${view.scale}`);
  $("history-next").title = `Next ${view.scale}`;
  $("history-next").disabled = !view.canMoveForward;
  $("history-content").setAttribute("aria-label", `${name}: ${periodTitle()}`);

  const chart = { day: dayView, week: weekView, month: monthView, year: yearView }[view.scale]();
  const caption = el("p", "hint zone-caption", zoneLabel(view.timezoneId));
  caption.title = "History dates and times use this time zone.";
  $("history-content").replaceChildren(summary(), chart, caption);
  if (view.scale === "day") renderDaySessions();
  if (focusKey) {
    document.querySelector(`.month-day[data-key="${focusKey}"]`)?.focus();
    focusKey = null;
  }
}

for (const scale of document.querySelectorAll("#history-scales [data-scale]")) {
  if (SCALES.includes(scale.dataset.scale)) {
    scale.addEventListener("click", () => request("scale", { scale: scale.dataset.scale }));
  }
}
$("history-previous").addEventListener("click", () => request("previous"));
$("history-next").addEventListener("click", () => request("next"));
$("history-today").addEventListener("click", () => request("today"));
