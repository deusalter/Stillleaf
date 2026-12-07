// Settings: goals, tracking, sync through a folder, and exports/backups.
const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args);
const $ = (id) => document.getElementById(id);

function say(text, failed = false) {
  const status = $("settings-status");
  status.textContent = text;
  status.hidden = !text;
  status.classList.toggle("alert", failed);
}

const timeFormat = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

function showSync(folder, last) {
  $("sync-folder").textContent = folder ? folder : "Not syncing.";
  $("sync-choose").textContent = folder ? "Choose another folder…" : "Choose folder…";
  $("sync-now").hidden = !folder;
  $("sync-stop").hidden = !folder;
  $("sync-result").textContent = last ? `${last.message} (${timeFormat.format(new Date(last.at))})` : "";
  $("sync-result").classList.toggle("failed", Boolean(last?.failed));
}

function updateAnnualField() {
  $("annual-field").hidden = !$("annual-on").checked;
  $("annual-books").required = $("annual-on").checked;
}

export async function refreshSettings() {
  try {
    const s = await invoke("settings_snapshot");
    for (const radio of document.querySelectorAll('input[name="unit"]')) radio.checked = radio.value === s.unit;
    $("goal-pages").value = String(Math.round(s.pages));
    $("goal-minutes").value = String(Math.round(s.minutes));
    $("annual-on").checked = s.annualBooks != null;
    $("annual-books").value = s.annualBooks != null ? String(s.annualBooks) : "12";
    updateAnnualField();
    $("tracking-on").checked = s.trackingEnabled;
    $("open-at-login").checked = await invoke("open_at_login").catch(() => false);
    $("timezone").textContent = s.timezone;
    $("data-folder").textContent = s.dataFolder;
    showSync(s.syncFolder, s.lastSync);
  } catch (error) {
    say(`Settings could not be read: ${error}`, true);
  }
}

$("annual-on").addEventListener("change", updateAnnualField);

$("goals-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  if (!event.target.reportValidity()) return;
  const unit = document.querySelector('input[name="unit"]:checked')?.value ?? "pages";
  try {
    await invoke("save_reading_goals", {
      unit,
      minutes: Number($("goal-minutes").value),
      pages: Number($("goal-pages").value),
      annualBooks: $("annual-on").checked ? Number($("annual-books").value) : null,
    });
    say("Goals saved.");
  } catch (error) {
    say(String(error), true);
  }
});

$("tracking-on").addEventListener("change", async (event) => {
  try {
    await invoke("set_tracking", { enabled: event.target.checked });
    say(event.target.checked ? "Reading is tracked again." : "Tracking is off. Nothing new is recorded until you turn it back on.");
  } catch (error) {
    event.target.checked = !event.target.checked;
    say(String(error), true);
  }
});

$("open-at-login").addEventListener("change", async (event) => {
  try {
    event.target.checked = await invoke("set_open_at_login", { enabled: event.target.checked });
    say(event.target.checked ? "Stillleaf will open, minimized, when you sign in." : "Stillleaf won't open when you sign in.");
  } catch (error) {
    event.target.checked = !event.target.checked;
    say(String(error), true);
  }
});

async function busy(button, work) {
  button.disabled = true;
  try {
    await work();
  } catch (error) {
    say(String(error), true);
  } finally {
    button.disabled = false;
  }
}

$("sync-choose").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    const status = await invoke("choose_sync_folder");
    if (status) say(status.message, status.failed);
    await refreshSettings();
  }),
);
$("sync-now").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    const status = await invoke("sync_now");
    say(status.message, status.failed);
    await refreshSettings();
  }),
);
$("sync-stop").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    await invoke("stop_syncing");
    say("Stopped syncing from this PC. Nothing was deleted, here or in the folder.");
    await refreshSettings();
  }),
);

const saved = (what) => (done) => done && say(what);
$("export-json").addEventListener("click", (e) => busy(e.currentTarget, async () => saved("History exported.")(await invoke("export_history"))));
$("export-csv").addEventListener("click", (e) => busy(e.currentTarget, async () => saved("CSV files exported.")(await invoke("export_csv"))));
$("backup").addEventListener("click", (e) => busy(e.currentTarget, async () => saved("Backup saved.")(await invoke("backup_history"))));
$("restore").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    if (!window.confirm("Restoring replaces this PC's whole reading history with the backup. Continue?")) return;
    saved("History restored from the backup.")(await invoke("restore_history"));
    await refreshSettings();
  }),
);

// --- Updates -----------------------------------------------------------------------------------

async function showAbout() {
  try {
    const about = await invoke("about_build");
    $("about-version").textContent = `Stillleaf ${about.version} (build ${about.build})`;
    $("check-updates").hidden = !about.canCheck;
    if (!about.canCheck) $("update-result").textContent = "This build does not check for updates.";
  } catch {
    $("about-version").textContent = "";
  }
}
showAbout();

$("check-updates").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    const status = await invoke("check_for_updates");
    $("update-result").textContent = status.message;
    $("update-result").classList.toggle("failed", status.state === "failed");
    $("open-update").hidden = status.state !== "available";
  }),
);
$("open-update").addEventListener("click", (e) => busy(e.currentTarget, () => invoke("open_update_page")));

// --- Delete all data -------------------------------------------------------------------------------

$("delete-all").addEventListener("click", (e) =>
  busy(e.currentTarget, async () => {
    const sure = window.confirm(
      "Delete all reading data on this PC?\n\n" +
        "Your reading history, goals, reviews and saved places are deleted, imported books (with their notes and highlights) go to the Recycle Bin, tracking turns off, and this PC stops syncing.\n\n" +
        "Your other devices keep their data. Exports and backups you saved elsewhere are not touched.",
    );
    if (!sure) return;
    await invoke("delete_all_data");
    say("All reading data on this PC was deleted. Imported books are in the Recycle Bin.");
    await refreshSettings();
    window.dispatchEvent(new Event("stillleaf-journal-changed"));
  }),
);

// --- Open-source licences --------------------------------------------------------------------------

let notices = null;
function showNotices(which) {
  $("notices-text").textContent = notices?.[which] ?? "";
  $("notices-text").scrollTop = 0;
}
$("show-notices").addEventListener("click", async () => {
  notices ??= await invoke("open_source_notices").catch(() => ({ windows: "The notices could not be read.", shared: "" }));
  showNotices(document.querySelector('input[name="notices"]:checked')?.value ?? "windows");
  $("notices-dialog").showModal();
});
for (const radio of document.querySelectorAll('input[name="notices"]')) radio.addEventListener("change", () => showNotices(radio.value));
