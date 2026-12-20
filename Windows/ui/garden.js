// The living garden behind the Library window, as on the Mac dashboard (Sources/BooksPresence/Vines):
// ASCII vines that grow from the bottom edge once when the window opens, a faint pollen field, blooms
// that release two spores, and a ripple through the glyphs when a control is pressed. The vine model is
// the reader's own port of the Mac's VineField (vines.js), so a day's garden grows the same way.
//
// Decorative only: the canvas never takes input and is hidden from assistive technology. Glass panels
// frost it with backdrop-filter. Once grown it is one still bitmap; nothing redraws until a ripple, a
// resize or a theme change. Reduce motion grows it at once and turns ripples and parallax off.
import { createField, gardenSeed, vinePalette } from "./vines.js";

const canvas = document.getElementById("garden");
const context = canvas.getContext("2d");
const motion = matchMedia("(prefers-reduced-motion: reduce)");
const darkScheme = matchMedia("(prefers-color-scheme: dark)");
const forced = matchMedia("(forced-colors: active)");

const FONT_SIZE = 13;
const CELL_HEIGHT = Math.round(FONT_SIZE * 1.22);
const FONT = `${FONT_SIZE}px "Cascadia Mono", Consolas, ui-monospace, monospace`;
/** Growth steps per second while animating (GardenModel.stepsPerSecond). */
const STEPS_PER_SECOND = 14;
const FRAME_MS = 1000 / 30;
/** The band at the top that the garden plants around; each screen may hide more (its header). */
const PLANT_CLEARING = 112;
const POLLEN = [".", "·", ":", "˙", "'", "`", ",", "·"];
const SPORES = ["·", "∙", "°", "˚"];

let cellWidth = 7.8;
let field = null;
let born = [];
let palette = null;
let clearing = PLANT_CLEARING;
let pollen = [];
let ripples = [];
let frame = 0;
let lastFrame = 0;
let accumulator = 0;
let lastTime = 0;
let size = { width: 0, height: 0, scale: 1 };

// --- Noise (GardenCanvas.swift `Noise`) ------------------------------------------------------------

function hash(x, y) {
  let h = (Math.imul(x, 374761393) + Math.imul(y, 668265263)) >>> 0;
  h = Math.imul(h ^ (h >>> 13), 1274126177) >>> 0;
  return ((h ^ (h >>> 16)) >>> 0) / 4294967296;
}

function noise(x, y) {
  const xi = Math.floor(x), yi = Math.floor(y), xf = x - xi, yf = y - yi;
  const u = xf * xf * (3 - 2 * xf), v = yf * yf * (3 - 2 * yf);
  const a = hash(xi, yi), b = hash(xi + 1, yi), c = hash(xi, yi + 1), d = hash(xi + 1, yi + 1);
  return a + (b - a) * u + (c - a) * v + (a - b - c + d) * u * v;
}

const unit = (seed) => { const s = Math.sin(seed * 12.9898) * 43758.5453; return s - Math.floor(s); };
const smoothstep = (a, b, x) => { const t = Math.min(1, Math.max(0, (x - a) / (b - a))); return t * t * (3 - 2 * t); };

/** xorshift32, the Mac's VineRandom, for planting the roots. */
function random(seed) {
  let state = seed >>> 0 || 7;
  return () => {
    state ^= state << 13; state >>>= 0;
    state ^= state >>> 17;
    state ^= state << 5; state >>>= 0;
    return state / 4294967296;
  };
}

// --- Planting (GardenModel.plant, the dashboard's layout) ------------------------------------------

function localDay(date = new Date()) {
  const pad = (n) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

function plant(width, height) {
  const columns = Math.floor(width / cellWidth) + 1;
  const rows = Math.floor(height / CELL_HEIGHT) + 1;
  const seed = gardenSeed("dashboard", localDay());
  const garden = createField({ columns, rows, cellWidth, cellHeight: CELL_HEIGHT, seed, maxCells: 2400 });
  garden.budget = 2400;
  garden.maxTips = 70;
  const clearingRows = Math.ceil(PLANT_CLEARING / CELL_HEIGHT);
  garden.allows = (x, y) => y >= clearingRows;
  const next = random((seed ^ 0x9e3779b9) >>> 0);
  const bottom = rows - 1, roots = 9;
  for (let i = 0; i < roots; i++) {
    const x = Math.floor((i + 0.5) * columns / roots + (next() - 0.5) * 6);
    garden.plant({ x: Math.min(columns - 1, Math.max(0, x)), y: bottom, heading: -Math.PI / 2 + (next() - 0.5) * 0.6,
      life: 30 + Math.floor(next() * 26), bias: -Math.PI / 2, biasStrength: 0.035, hue: i, branchChance: 0.085, branchLife: 18 });
  }
  garden.plant({ x: columns - 1, y: clearingRows + 2, heading: 2.6, life: 40, bias: 2.0, biasStrength: 0.04, hue: 2 });
  garden.plant({ x: 0, y: clearingRows + 6, heading: 0.5, life: 36, bias: 0.9, biasStrength: 0.04, hue: 1 });
  return garden;
}

function pollenField(columns, rows, dark) {
  const strength = dark ? 0.19 : 0.24, dots = [];
  for (let y = Math.ceil(PLANT_CLEARING / CELL_HEIGHT); y < rows; y++) {
    for (let x = 0; x < columns; x += 2) {
      const n = noise(x * 0.055, y * 0.11) * 0.65 + noise(x * 0.13, y * 0.23) * 0.35;
      const alpha = strength * smoothstep(0.42, 0.85, n);
      if (alpha > 0.012) dots.push({ glyph: POLLEN[Math.floor(hash(x * 7, y * 13) * POLLEN.length)], alpha, x: x * cellWidth, y: y * CELL_HEIGHT });
    }
  }
  return dots;
}

// --- Colour ------------------------------------------------------------------------------------------

function readPalette() {
  const style = getComputedStyle(document.documentElement);
  const read = (name) => style.getPropertyValue(name).trim();
  const dark = darkScheme.matches;
  const colors = vinePalette({ accent: read("--moss"), ink: read("--ink"), paper: read("--paper"), muted: read("--chart-2") }, dark);
  return { ...colors, pollen: read("--moss"), dark };
}

const colorFor = (cell) => {
  const list = cell.kind === "stem" ? palette.stems : cell.kind === "leaf" ? palette.leaves : palette.blooms;
  return list[((cell.slot % list.length) + list.length) % list.length];
};

// --- Drawing -----------------------------------------------------------------------------------------

function draw(now) {
  const { width, height, scale } = size;
  context.setTransform(scale, 0, 0, scale, 0, 0);
  context.clearRect(0, 0, width, height);
  if (!field) return;
  context.font = FONT;
  context.textBaseline = "top";
  const top = clearing;
  const fade = born.length ? smoothstep(0, 1.4, (now - born[0]) / 1000) : 1;
  for (const dot of pollen) {
    if (dot.y < top) continue;
    context.globalAlpha = dot.alpha * fade;
    context.fillStyle = palette.pollen;
    context.fillText(dot.glyph, dot.x, dot.y);
  }
  for (const cell of field.cells.values()) {
    const x = cell.x * cellWidth, y = cell.y * CELL_HEIGHT;
    if (y < top) continue;
    const at = born[cell.step] ?? Infinity;
    let alpha = smoothstep(0, 0.7, (now - at) / 1000) * palette.baseAlpha * (cell.kind === "stem" ? 0.9 : 1) * 0.92;
    let lift = 0, color = colorFor(cell);
    for (const ripple of ripples) {
      const age = (now - ripple.start) / 1000;
      const distance = Math.hypot(x - ripple.x, y - ripple.y);
      const wave = Math.max(0, 1 - Math.abs(distance - age * 420) / 36) * (1 - smoothstep(0.6, 1.2, age)) * ripple.strength;
      if (wave > 0) { alpha = Math.min(1, alpha + wave * 0.5); lift -= wave * 3; if (wave > 0.5) color = palette.head; }
    }
    if (alpha <= 0.01) continue;
    context.globalAlpha = alpha;
    context.fillStyle = color;
    context.fillText(cell.glyph, x, y + lift);
    if (cell.kind !== "bloom") continue;
    // A new bloom releases two spores that drift up and fade.
    const age = (now - at) / 1000;
    if (age < 0 || age > 10) continue;
    for (let s = 0; s < 2; s++) {
      const seed = cell.phase * 10 + s, life = 5 + unit(seed + 7) * 5;
      if (age > life) continue;
      const sx = x + cellWidth / 2 + (unit(seed) - 0.5) * 6 * age + Math.sin(age * 1.3 + seed) * 6;
      const sy = y - (6 + unit(seed + 3) * 10) * age;
      if (sy < top) continue;
      context.globalAlpha = 0.7 * smoothstep(0, 0.8, age) * (1 - smoothstep(life - 1.6, life, age));
      context.fillStyle = palette.leaves[1];
      context.fillText(SPORES[Math.abs(Math.floor(seed)) % SPORES.length], sx, sy);
    }
  }
  if (field.isGrowing) {
    context.globalAlpha = 0.85;
    context.fillStyle = palette.head;
    for (const head of field.heads()) context.fillText("•", head.x - cellWidth * 0.5, head.y - CELL_HEIGHT * 0.55);
  }
  context.globalAlpha = 1;
}

/** Whether anything still changes from frame to frame: growth, fading cells, spores or ripples. */
function settling(now) {
  if (field?.isGrowing) return true;
  ripples = ripples.filter((r) => now - r.start < 1200);
  if (ripples.length) return true;
  const last = born[born.length - 1] ?? -Infinity;
  return now - last < 10000 && !motion.matches;
}

function tick(now) {
  frame = 0;
  if (now - lastFrame >= FRAME_MS - 2) {
    const elapsed = Math.min(100, now - (lastTime || now));
    lastTime = now;
    lastFrame = now;
    if (field?.isGrowing) {
      accumulator += elapsed / 1000 * STEPS_PER_SECOND;
      while (accumulator >= 1 && field.isGrowing) { field.step(); born.push(now); accumulator -= 1; }
    }
    draw(now);
  }
  if (settling(now) && document.visibilityState === "visible") frame = requestAnimationFrame(tick);
}

function run() {
  if (!frame) { lastTime = 0; frame = requestAnimationFrame(tick); }
}

// --- Life cycle --------------------------------------------------------------------------------------

/** Plants today's garden for the canvas's size. `animate` grows it in view; otherwise it appears grown. */
function replant(animate) {
  if (frame) { cancelAnimationFrame(frame); frame = 0; }
  const rect = canvas.getBoundingClientRect();
  const scale = window.devicePixelRatio || 1;
  size = { width: rect.width, height: rect.height, scale };
  canvas.width = Math.max(1, Math.round(rect.width * scale));
  canvas.height = Math.max(1, Math.round(rect.height * scale));
  ripples = [];
  if (forced.matches || rect.width < 1 || rect.height < 1) { field = null; draw(0); return; }
  context.font = FONT;
  cellWidth = context.measureText("M").width || 7.8;
  palette = readPalette();
  field = plant(rect.width, rect.height);
  pollen = pollenField(field.columns, field.rows, palette.dark);
  born = [];
  accumulator = 0;
  if (animate && !motion.matches) {
    run();
  } else {
    field.growToCompletion(20000);
    const long = performance.now() - 60000;
    born = Array.from({ length: field.stepCount }, () => long);
    draw(performance.now());
  }
}

/** Hides the garden above `pixels` from the canvas top, where the screen's header text sits on the page. */
export function setClearing(pixels) {
  const next = Math.max(PLANT_CLEARING, Math.round(pixels));
  if (next === clearing) return;
  clearing = next;
  if (!frame) draw(performance.now());
}

/** A ripple through the glyphs from a point in window coordinates (GardenRipples). */
export function ripple(clientX, clientY, strength = 1) {
  if (!field || motion.matches || forced.matches) return;
  const rect = canvas.getBoundingClientRect();
  ripples.push({ x: clientX - rect.left, y: clientY - rect.top, start: performance.now(), strength });
  run();
}

let resizeTimer = 0;
new ResizeObserver(() => {
  const rect = canvas.getBoundingClientRect();
  if (Math.abs(rect.width - size.width) < 1 && Math.abs(rect.height - size.height) < 1) return;
  // Replant once a live resize settles, not every few pixels of the drag.
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => replant(false), field ? 250 : 0);
}).observe(canvas);

const recolor = () => { if (field) { palette = readPalette(); pollen = pollenField(field.columns, field.rows, palette.dark); draw(performance.now()); } };
darkScheme.addEventListener("change", recolor);
forced.addEventListener("change", () => replant(false));
motion.addEventListener("change", () => replant(false));
document.addEventListener("visibilitychange", () => { if (document.visibilityState === "visible" && field && settling(performance.now())) run(); });

// Parallax: the garden drifts a few pixels against the glass as the pointer moves.
const drift = { x: 0, y: 0 };
window.addEventListener("pointermove", (event) => {
  if (motion.matches || forced.matches) return;
  drift.x = (event.clientX / innerWidth - 0.5) * -6;
  drift.y = (event.clientY / innerHeight - 0.5) * -4;
  canvas.style.translate = `${drift.x.toFixed(1)}px ${drift.y.toFixed(1)}px`;
}, { passive: true });

// Pressing a control sends a ripple through the garden.
document.addEventListener("pointerdown", (event) => {
  if (event.target.closest?.("button, a, summary, input, select, label")) ripple(event.clientX, event.clientY);
}, { passive: true });

replant(true);
