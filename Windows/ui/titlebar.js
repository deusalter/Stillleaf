// The window's own caption buttons. The Library window has no system title bar (tauri.conf.json
// `decorations: false`), so the page runs to the top edge under Mica, as the Mac dashboard runs under
// its transparent title bar. Dragging and double-click to maximise come from Tauri's
// data-tauri-drag-region; resizing, Aero Snap and the shadow stay with Windows.
const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args);
const root = document.documentElement;

async function updateMaximized() {
  try {
    const maximized = await invoke("plugin:window|is_maximized", { label: "library" });
    root.classList.toggle("maximized", Boolean(maximized));
    const button = document.querySelector('[data-caption="maximize"]');
    const label = maximized ? "Restore" : "Maximise";
    button.setAttribute("aria-label", label);
    button.title = label;
  } catch {
    // Outside the app (a browser preview) there is no window to ask.
  }
}

const actions = { minimize: "minimize", maximize: "toggle_maximize", close: "close" };
for (const button of document.querySelectorAll("[data-caption]")) {
  button.addEventListener("click", () => {
    invoke(`plugin:window|${actions[button.dataset.caption]}`, { label: "library" }).catch(() => {});
  });
}

// Caption glyphs dim while another window is active, as Windows' own do.
const setActive = () => root.classList.toggle("inactive", !document.hasFocus());
window.addEventListener("focus", setActive);
window.addEventListener("blur", setActive);
window.addEventListener("resize", updateMaximized);
setActive();
updateMaximized();

// The window starts hidden so it never flashes white; show it once the page has painted. A sign-in
// start has already shown it minimised (main.rs), and showing it again would bring it up.
requestAnimationFrame(() => requestAnimationFrame(async () => {
  try {
    if (!(await invoke("plugin:window|is_minimized", { label: "library" }))) {
      await invoke("plugin:window|show", { label: "library" });
    }
  } catch {
    // Outside the app there is no window to show.
  }
}));
