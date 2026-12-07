// Settings → Sharing: optional Discord Rich Presence. Off by default; nothing is sent until it is on
// and an Application ID is saved.
const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args);
const $ = (id) => document.getElementById(id);

const view = $("view-settings");
// What the fields last showed from the app, so a refresh never overwrites an edit in progress.
let loaded = { applicationId: "", assetKey: "" };

function say(text, failed = false) {
  const status = $("settings-status");
  status.textContent = text;
  status.hidden = !text;
  status.classList.toggle("alert", failed);
}

function render(s) {
  $("discord-on").checked = s.enabled;
  const status = $("discord-status");
  status.textContent = s.status;
  status.classList.toggle("failed", s.needsSetup);
  for (const [id, key] of [["discord-app-id", "applicationId"], ["discord-asset", "assetKey"]]) {
    const input = $(id);
    if (input.value === loaded[key] && document.activeElement !== input) input.value = s[key];
  }
  loaded = { applicationId: s.applicationId, assetKey: s.assetKey };
  $("discord-last").hidden = !s.lastResult;
  $("discord-last").textContent = s.lastResult ? `Last connection result: ${s.lastResult}` : "";
}

async function refresh() {
  try {
    render(await invoke("discord_settings"));
  } catch (error) {
    $("discord-status").textContent = `Discord settings could not be read: ${error}`;
  }
}

$("discord-on").addEventListener("change", async (event) => {
  const enabled = event.target.checked;
  try {
    const s = await invoke("set_discord_sharing", { enabled });
    render(s);
    say(enabled ? (s.needsSetup ? "Discord sharing is on. Add your Application ID to start." : "Discord sharing is on.") : "Discord sharing is off. The card was cleared.");
    if (enabled && s.needsSetup) $("discord-app-id").focus();
  } catch (error) {
    event.target.checked = !enabled;
    say(String(error), true);
  }
});

$("discord-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const button = $("discord-save");
  button.disabled = true;
  try {
    loaded = { applicationId: $("discord-app-id").value, assetKey: $("discord-asset").value };
    render(await invoke("save_discord_details", { applicationId: loaded.applicationId, assetKey: loaded.assetKey }));
    say("Discord details saved.");
  } catch (error) {
    say(String(error), true);
  } finally {
    button.disabled = false;
  }
});

// The status follows the connection while Settings is on screen; nothing runs otherwise.
const visible = () => !view.hidden && document.visibilityState === "visible";
new MutationObserver(() => visible() && refresh()).observe(view, { attributes: true, attributeFilter: ["hidden"] });
setInterval(() => visible() && refresh(), 2000);
refresh();
