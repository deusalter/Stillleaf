// The first-launch welcome (the Mac's welcome tour): what Stillleaf is, a daily goal, and importing
// books. Every step can be skipped; closing the window counts as finished. A journal that already has
// books never sees it.
const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args);
const $ = (id) => document.getElementById(id);

const dialog = $("welcome-dialog");
let step = 1;

function show(next) {
  step = next;
  for (const section of dialog.querySelectorAll("[data-step]")) section.hidden = Number(section.dataset.step) !== step;
  $("welcome-back").hidden = step === 1;
  $("welcome-skip").hidden = step === 3;
  $("welcome-next").textContent = step === 3 ? "Start reading" : "Continue";
  $("welcome-error").textContent = "";
}

async function finish() {
  await invoke("finish_onboarding").catch(() => {});
  if (dialog.open) dialog.close();
  window.dispatchEvent(new Event("stillleaf-journal-changed"));
}

async function saveGoal() {
  const unit = dialog.querySelector('input[name="welcome-unit"]:checked')?.value ?? "pages";
  const value = Number($("welcome-goal").value);
  // The other unit keeps the Mac's default of 20, so switching later starts somewhere sensible.
  await invoke("save_reading_goals", {
    unit,
    pages: unit === "pages" ? value : 20,
    minutes: unit === "minutes" ? value : 20,
    annualBooks: $("welcome-annual-on").checked ? Number($("welcome-annual").value) : null,
  });
}

$("welcome-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    if (step === 2) {
      if (!event.target.reportValidity()) return;
      await saveGoal();
    }
    if (step < 3) show(step + 1);
    else await finish();
  } catch (error) {
    $("welcome-error").textContent = String(error);
  }
});
$("welcome-back").addEventListener("click", () => show(Math.max(1, step - 1)));
$("welcome-skip").addEventListener("click", () => finish());
dialog.addEventListener("close", () => invoke("finish_onboarding").catch(() => {}));
$("welcome-annual-on").addEventListener("change", (e) => ($("welcome-annual-field").hidden = !e.target.checked));
for (const radio of dialog.querySelectorAll('input[name="welcome-unit"]')) {
  radio.addEventListener("change", () => {
    const pages = radio.value === "pages";
    $("welcome-goal").max = pages ? "10000" : "1440";
    $("welcome-goal").value = "20";
  });
}

$("welcome-import").addEventListener("click", async () => {
  try {
    const results = await invoke("import_epubs");
    const added = results.filter((r) => r.imported).length;
    if (results.length) $("welcome-result").textContent = added === 1 ? "1 book is in your Library." : `${added} books are in your Library.`;
  } catch (error) {
    $("welcome-error").textContent = String(error);
  }
});
$("welcome-sync").addEventListener("click", async () => {
  try {
    const status = await invoke("choose_sync_folder");
    if (status) $("welcome-result").textContent = status.message;
  } catch (error) {
    $("welcome-error").textContent = String(error);
  }
});

invoke("onboarding_needed")
  .then((needed) => {
    if (needed) {
      show(1);
      dialog.showModal();
    }
  })
  .catch(() => {});
