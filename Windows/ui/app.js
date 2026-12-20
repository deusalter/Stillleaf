// The main window: view switching and the Today screen. The Library lives in library.js.
import "./library.js";
import { refreshSettings } from "./settings.js";
import "./manual.js";
import "./welcome.js";
import { refreshHistory } from "./history.js";
import { refreshTimeline } from "./timeline.js";
import { refreshReviews } from "./reviews.js";
import { setClearing } from "./garden.js";

const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args);
const $ = (id) => document.getElementById(id);

// --- Views ---------------------------------------------------------------------------------------

const views = ["today", "library", "history", "timeline", "reviews", "settings"];
let current = "today";

const stillMotion = matchMedia("(prefers-reduced-motion: reduce)");

/** The Windows 11 navigation pill: it slides to the chosen destination, as the Mac's highlight does. */
function placeIndicator(animate) {
  const indicator = document.querySelector(".nav-indicator");
  const chosen = document.querySelector('nav [aria-current="page"]');
  if (!indicator || !chosen) return;
  indicator.classList.toggle("still", !animate);
  indicator.style.translate = `${chosen.offsetLeft}px ${chosen.offsetTop + (chosen.offsetHeight - 16) / 2}px`;
}
new ResizeObserver(() => placeIndicator(false)).observe(document.querySelector("nav"));

/** Keeps the garden out from under the screen's header, whose text sits straight on the page. */
function clearHeader(view) {
  const header = $(`view-${view}`).querySelector(".page-header");
  const garden = $("garden").getBoundingClientRect();
  if (header) setClearing(header.getBoundingClientRect().bottom + document.querySelector("main").scrollTop - garden.top + 12);
}

function show(view) {
  const changed = current !== view;
  current = view;
  for (const name of views) $(`view-${name}`).hidden = name !== view;
  for (const button of document.querySelectorAll("nav [data-view]")) {
    if (button.dataset.view === view) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  }
  placeIndicator(changed);
  if (changed) document.querySelector("main").scrollTop = 0;
  // Each new screen fades in once (ReadingMotion.entrance).
  const section = $(`view-${view}`);
  section.classList.remove("entering");
  if (changed && !stillMotion.matches) { void section.offsetWidth; section.classList.add("entering"); }
  requestAnimationFrame(() => clearHeader(view));
  if (view === "today") refreshToday();
  if (view === "settings") refreshSettings();
  if (view === "history") refreshHistory();
  if (view === "timeline") refreshTimeline();
  if (view === "reviews") refreshReviews();
}
for (const button of document.querySelectorAll("nav [data-view]")) {
  button.addEventListener("click", () => show(button.dataset.view));
}

// --- Today ---------------------------------------------------------------------------------------

// The dotted goal ring (RingGeometry.swift): two rows of dots on a 260° arc, filled from the start
// in the accent, with a breathing glow on the leading edge.
const RING = { start: 140, sweep: 260, rows: [[37, 8, 0, 1], [31, 6, 16, 0.65]], width: 254, height: 240 };
const SVG = "http://www.w3.org/2000/svg";

function ringDots(fraction) {
  const center = { x: RING.width / 2, y: RING.height * 0.53 };
  const radius = Math.min(RING.width * 0.45, RING.height * 0.48);
  const angle = (position) => (RING.start + position * RING.sweep) * Math.PI / 180;
  const nodes = [];
  RING.rows.forEach(([count, diameter, inset, track], row) => {
    for (let index = 0; index < count; index++) {
      const a = angle(index / (count - 1)), distance = radius - inset;
      const coverage = Math.min(1, Math.max(0, fraction * count - index));
      const dot = document.createElementNS(SVG, "circle");
      dot.setAttribute("cx", (center.x + Math.cos(a) * distance).toFixed(2));
      dot.setAttribute("cy", (center.y + Math.sin(a) * distance).toFixed(2));
      dot.setAttribute("r", String(diameter / 2));
      dot.setAttribute("class", coverage > 0 ? "ring-dot lit" : "ring-dot");
      dot.style.setProperty("--coverage", (coverage * (row ? 0.7 : 1)).toFixed(3));
      dot.style.setProperty("--track-alpha", String(track));
      dot.style.setProperty("--delay", `${Math.round(index / count * 520)}ms`);
      nodes.push(dot);
    }
  });
  if (fraction > 0) {
    const a = angle(Math.min(1, fraction)), distance = radius - 8;
    const glow = document.createElementNS(SVG, "circle");
    glow.setAttribute("cx", (center.x + Math.cos(a) * distance).toFixed(2));
    glow.setAttribute("cy", (center.y + Math.sin(a) * distance).toFixed(2));
    glow.setAttribute("r", "13");
    glow.setAttribute("class", "ring-glow");
    nodes.unshift(glow);
  }
  return nodes;
}

let ringFraction = null;
function renderRing(fraction) {
  const value = Math.round(Math.min(1, Math.max(0, fraction)) * 100) / 100;
  if (value === ringFraction) return;
  ringFraction = value;
  $("ring-dots").replaceChildren(...ringDots(value));
}

/** Numbers count up to a new value once, as the Mac's CountingText does. */
function countTo(element, value) {
  const from = Number(element.dataset.value ?? 0);
  element.dataset.value = String(value);
  if (from === value || stillMotion.matches || document.visibilityState !== "visible") {
    element.textContent = String(value);
    return;
  }
  const started = performance.now(), length = 650;
  const step = (now) => {
    if (element.dataset.value !== String(value)) return;
    const t = Math.min(1, (now - started) / length), eased = 1 - (1 - t) ** 3;
    element.textContent = String(Math.round(from + (value - from) * eased));
    if (t < 1) requestAnimationFrame(step);
  };
  requestAnimationFrame(step);
}

// --- Today (data) ---------------------------------------------------------------------------------------

const dayFormat = new Intl.DateTimeFormat(undefined, { weekday: "long", month: "long", day: "numeric" });
const weekdayFormat = new Intl.DateTimeFormat(undefined, { weekday: "narrow" });
// Day keys are yyyy-MM-dd in the journal's calendar zone; noon avoids any DST edge when naming them.
const dateOf = (key) => new Date(`${key}T12:00:00`);

function minutesText(seconds) {
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60), rest = minutes % 60;
  return rest ? `${hours} h ${rest} min` : `${hours} h`;
}

function renderToday({ today, tracker }) {
  $("today-date").textContent = dayFormat.format(dateOf(today.day));

  const goal = today.goal;
  const pages = goal.unit === "pages";
  const value = pages ? today.pages : Math.floor(today.creditedSeconds / 60);
  countTo($("goal-value"), value);
  $("goal-unit").textContent = pages ? (value === 1 ? "page" : "pages") : "min";
  renderRing(goal.fraction);
  $("view-today").querySelector(".goal-card").classList.toggle("reading", Boolean(tracker.reading));
  if (goal.target == null) {
    $("goal-text").textContent = "No daily goal is set.";
  } else if (goal.reached) {
    $("goal-text").textContent = "Today's goal is complete.";
  } else {
    const left = Math.max(0, Math.ceil(goal.target - goal.value));
    $("goal-text").textContent = pages
      ? `${left} ${left === 1 ? "page" : "pages"} to go of ${goal.target}.`
      : `${left} min to go of ${goal.target}.`;
  }

  $("week").replaceChildren(
    ...today.week.map((day) => {
      const item = document.createElement("li");
      if (day.reached) item.classList.add("reached");
      if (day.day === today.day) item.classList.add("today");
      const dot = document.createElement("div");
      dot.className = "dot";
      dot.style.setProperty("--fraction", String(day.fraction));
      const label = document.createElement("span");
      label.textContent = weekdayFormat.format(dateOf(day.day));
      item.title = `${dayFormat.format(dateOf(day.day))}: ${day.reached ? "goal reached" : `${Math.round(day.fraction * 100)}%`}`;
      item.append(dot, label);
      return item;
    }),
  );

  const streak = today.streak;
  countTo($("streak-current"), streak.current);
  $("streak-unit").textContent = streak.current === 1 ? "day" : "days";
  $("streak-longest").textContent =
    `Longest: ${streak.longest} ${streak.longest === 1 ? "day" : "days"}` +
    (streak.todayPending && streak.current > 0 ? " · reach today's goal to keep it going" : "");

  if (tracker.reading) {
    $("now-reading").textContent = "Reading";
    $("now-detail").textContent = `This session: ${minutesText(tracker.sessionSeconds)}`;
  } else {
    $("now-reading").textContent = "Not reading right now";
    $("now-detail").textContent = "Time counts while a book is open in front of you, and pauses when you lock or leave.";
  }
  $("today-failure").hidden = !tracker.failure;
  $("today-failure").textContent = tracker.failure ?? "";

  const annual = today.annualGoal;
  $("annual-card").hidden = annual == null;
  if (annual != null) {
    countTo($("annual-finished"), today.annualFinished);
    $("annual-target").textContent = `of ${annual} books`;
  }
}

async function refreshToday() {
  try {
    renderToday(await invoke("today_summary"));
  } catch (error) {
    $("today-failure").hidden = false;
    $("today-failure").textContent = `Today could not be read: ${error}`;
  }
}

// Live while visible; nothing runs while the window is hidden or minimised.
setInterval(() => {
  if (current === "today" && document.visibilityState === "visible") refreshToday();
}, 5000);
window.addEventListener("focus", () => current === "today" && refreshToday());
window.addEventListener("stillleaf-journal-changed", () => current === "today" && refreshToday());
show("today");
// Development builds can open on another screen (STILLLEAF_START_VIEW); release builds answer null.
invoke("start_view")
  .then((view) => views.includes(view) && show(view))
  .catch(() => {});
