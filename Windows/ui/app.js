// The main window: view switching and the Today screen. The Library lives in library.js.
import "./library.js";
import { refreshSettings } from "./settings.js";
import "./manual.js";
import "./welcome.js";
import { refreshHistory } from "./history.js";
import { refreshTimeline } from "./timeline.js";
import { refreshReviews } from "./reviews.js";

const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args);
const $ = (id) => document.getElementById(id);

// --- Views ---------------------------------------------------------------------------------------

const views = ["today", "library", "history", "timeline", "reviews", "settings"];
let current = "today";

function show(view) {
  current = view;
  for (const name of views) $(`view-${name}`).hidden = name !== view;
  for (const button of document.querySelectorAll("nav [data-view]")) {
    if (button.dataset.view === view) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  }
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
  $("goal-value").textContent = String(value);
  $("goal-unit").textContent = pages ? (value === 1 ? "page" : "pages") : "min";
  const percent = Math.round(goal.fraction * 100);
  // A rounded line cap would draw a dot at zero, as if reading had started.
  $("ring-fill").style.strokeDasharray = `${percent} 100`;
  $("ring-fill").style.opacity = percent > 0 ? "1" : "0";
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
  $("streak-current").textContent = String(streak.current);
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
    $("annual-finished").textContent = String(today.annualFinished);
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
