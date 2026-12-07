// Helpers shared by History, Timeline and Reviews. Every number arrives prepared by the Rust side
// (the Mac's rules); this file only formats it. Dates arrive as epoch milliseconds and are shown in
// the journal's calendar time zone.
export const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args);

export function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined && text !== null) node.textContent = text;
  return node;
}

export function button(label, className, onClick) {
  const node = el("button", className, label);
  node.type = "button";
  if (onClick) node.addEventListener("click", onClick);
  return node;
}

export const UNKNOWN_BOOK = "Unknown book";

/** `ReadingFormat.duration`: "1h 5m", "12m", "45s", "0m". */
export function duration(seconds) {
  const rounded = Math.max(0, Math.round(seconds || 0));
  const hours = Math.floor(rounded / 3600);
  const minutes = Math.floor((rounded % 3600) / 60);
  if (hours > 0) return `${hours}h ${minutes}m`;
  if (rounded === 0) return "0m";
  if (rounded < 60) return `${rounded}s`;
  return `${minutes}m`;
}

const number = new Intl.NumberFormat();
export const count = (value) => number.format(value);
export const pageWord = (value) => (value === 1 ? "page" : "pages");
export const pages = (value) => `${count(value)} ${pageWord(value)}`;

/** A rating as the Mac reads it out: "3.75", "4", "0". */
export const ratingText = (value) =>
  new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 }).format(value);

// Formatters are cached per zone and pattern: History draws many labels per pass.
const formatters = new Map();
export function formatDate(ms, zone, options) {
  const key = `${zone}|${JSON.stringify(options)}`;
  let format = formatters.get(key);
  if (!format) {
    try {
      format = new Intl.DateTimeFormat(undefined, { ...options, timeZone: zone });
    } catch {
      format = new Intl.DateTimeFormat(undefined, options);
    }
    formatters.set(key, format);
  }
  return format.format(new Date(ms));
}

export const zoneLabel = (zone) => (zone || "").replaceAll("_", " ");

// --- Covers ----------------------------------------------------------------------------------------

const jackets = ["#176650", "#2f5d73", "#7a4b3a", "#5b4a72", "#3d5a3a", "#6b5a2e"];
const jacketFor = (title) => jackets[[...title].reduce((sum, ch) => sum + ch.codePointAt(0), 0) % jackets.length];

/** A decorative cover: the book's own image, or a coloured jacket with its title. */
export function cover(book, size = "small") {
  const frame = el("div", `thumb thumb-${size}`);
  frame.setAttribute("aria-hidden", "true");
  const title = book?.title ?? UNKNOWN_BOOK;
  if (book?.cover) {
    const image = el("img");
    image.src = book.cover;
    image.alt = "";
    frame.append(image);
  } else {
    frame.classList.add("thumb-jacket");
    frame.style.background = jacketFor(title);
    if (size !== "tiny") frame.append(el("span", "", title));
  }
  return frame;
}

// --- Stars -----------------------------------------------------------------------------------------

const SVG = "http://www.w3.org/2000/svg";
const STAR = "M12 2.5l2.94 5.96 6.58.96-4.76 4.64 1.12 6.55L12 17.52l-5.88 3.09 1.12-6.55L2.48 9.42l6.58-.96z";

export function svg(tag, attributes = {}) {
  const node = document.createElementNS(SVG, tag);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, String(value));
  return node;
}

/** Five stars, each filled by its share of `rating` (quarter steps). Decorative: callers label it. */
export function starsGraphic(rating, size = 15, gap = Math.round(size * 0.18)) {
  const width = size * 5 + gap * 4;
  const root = svg("svg", { width, height: size, viewBox: `0 0 ${width} ${size}`, class: "stars", "aria-hidden": "true" });
  const scale = size / 24;
  for (let index = 0; index < 5; index++) {
    const x = index * (size + gap);
    const empty = svg("path", { d: STAR, transform: `translate(${x} 0) scale(${scale})`, class: "star-empty" });
    root.append(empty);
    const fill = Math.min(1, Math.max(0, (rating ?? 0) - index));
    if (fill > 0) {
      // A nested viewport clips the filled star to its fraction.
      const clip = svg("svg", { x, y: 0, width: size * fill, height: size, overflow: "hidden" });
      clip.append(svg("path", { d: STAR, transform: `scale(${scale})`, class: "star-fill" }));
      root.append(clip);
    }
  }
  return root;
}

export const ratingDescription = (rating) =>
  rating == null ? "Not rated" : `${ratingText(rating)} of 5 stars`;

/** Read-only stars with their value spelled out for screen readers (`RatingStars`). */
export function stars(rating, size = 15) {
  const wrap = el("span", "rating");
  wrap.setAttribute("role", "img");
  wrap.setAttribute("aria-label", `Rating: ${ratingDescription(rating)}`);
  wrap.title = ratingDescription(rating);
  wrap.append(starsGraphic(rating, size));
  return wrap;
}

/** Shows a message in a screen's status line, or hides it. */
export function setStatus(node, text, alert = false) {
  node.textContent = text ?? "";
  node.hidden = !text;
  node.classList.toggle("alert", Boolean(alert && text));
}
