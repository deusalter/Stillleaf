// Rehearses the mixed Mac + Windows sync story (scripts/interop-sync.swift) with two Windows devices,
// both driven through the stillleaf-interop binary. It proves the command line works end to end
// where there is no Swift; macOS CI runs the real story with the Mac's own FolderSync.
//
//   cargo build -p stillleaf-interop
//   node Windows/scripts/interop-rehearsal.mjs [path to stillleaf-interop]
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const binary = process.argv[2] ??
  join(here, "..", "target", "debug", process.platform === "win32" ? "stillleaf-interop.exe" : "stillleaf-interop");
if (!existsSync(binary)) {
  console.error(`interop-rehearsal: no binary at ${binary}; run cargo build -p stillleaf-interop first`);
  process.exit(2);
}

const root = mkdtempSync(join(tmpdir(), "stillleaf-interop-"));
const folder = join(root, "Sync Folder");
const failures = [];
function expect(condition, name, detail) {
  if (!condition) {
    failures.push(name);
    console.log(`FAIL: ${name}${detail === undefined ? "" : ": " + JSON.stringify(detail)}`);
  }
}

function run(...args) {
  try {
    return JSON.parse(execFileSync(binary, args, { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] }));
  } catch (error) {
    console.error(`interop-rehearsal: stillleaf-interop ${args.join(" ")} failed`);
    throw error;
  }
}

class Device {
  constructor(name) {
    this.name = name;
    this.data = join(root, name);
    run("init", "--data", this.data);
  }
  pass(minutes) {
    return run("sync", "--data", this.data, "--folder", folder, "--name", this.name, "--now-ms", String(at(minutes)));
  }
  dump() {
    return run("dump", "--data", this.data);
  }
  sessions() {
    return new Set(this.dump().archive.intervals.map((i) => i.sessionID));
  }
}

const startMs = 1_790_000_000_000;
const at = (minutes) => startMs + minutes * 60_000;
const uuid = () => crypto.randomUUID().toUpperCase();

try {
  execFileSync(process.execPath, [join(here, "make-sample-epub.mjs"), join(root, "shared.epub")]);
  mkdirSync(folder);
  const mac = new Device("Mac"), windows = new Device("Windows");

  // 1. The first device has a book, reading, a place, a bookmark and a highlight.
  const book = run("import-epub", "--data", mac.data, "--file", join(root, "shared.epub"));
  const chapter = book.spine[0];
  const [macFirst, macKept, windowsFirst, windowsKept] = [uuid(), uuid(), uuid(), uuid()];
  run("add-reading", "--data", mac.data, "--book", book.bookID, "--session", macFirst, "--start-ms", String(at(0)), "--minutes", "20");
  run("add-reading", "--data", mac.data, "--title", book.title, "--session", macKept, "--start-ms", String(at(200)), "--minutes", "15");
  const locator = (p) => ({ href: chapter, type: "application/xhtml+xml", locations: { progression: p, totalProgression: p } });
  const stamp = (minutes) => new Date(at(minutes)).toISOString().replace(/\.\d{3}Z$/, "Z");
  const saveState = (device, revision, position, bookmarks, annotations, theme, savedAt) => {
    const file = join(root, `${device.name}-state.json`);
    writeFileSync(file, JSON.stringify({
      schemaVersion: 1, editionId: book.editionID, revision, position: locator(position),
      preferences: { theme, fontFamily: "serif", fontSize: 1.2, lineHeight: 1.6, measure: 68 },
      bookmarks: bookmarks.map(([id, created]) => ({ id, locator: locator(0.1), createdAt: stamp(created) })),
      annotations: annotations.map(([id, text, created, updated]) => ({
        id, locator: locator(0.2), quote: "a shared book", note: text, color: "gold", createdAt: stamp(created), updatedAt: stamp(updated),
      })),
    }));
    run("save-state", "--data", device.data, "--edition", book.editionID, "--file", file, "--saved-at-ms", String(at(savedAt)));
  };
  saveState(mac, 3, 0.25, [["b1", 5]], [["n1", "first thought", 6, 6]], "paper", 20);
  const first = mac.pass(21);
  expect(first.offeredBooks === 1 && first.devices.length === 0 && first.warnings.length === 0, "the first device publishes its book and sees no others", first);
  expect(existsSync(join(folder, "books", `${book.editionID}.epub`)), "the book file is in the folder under its edition id");

  // 2. The second device receives the book, its history and its reader state.
  const arrival = windows.pass(22);
  expect(arrival.importedBooks === 1 && arrival.journal.addedIntervals === 2 && arrival.journal.addedBooks === 1,
    "the second device receives the book and its history", arrival);
  expect(arrival.devices.map((d) => d.name).join() === "Mac", "and sees the first device by name", arrival.devices);
  expect(arrival.readerUpdates.join() === book.editionID && arrival.warnings.length === 0, "and its reader state, without warnings", arrival);
  let dump = windows.dump();
  expect(dump.editions.map((e) => e.id).join() === book.editionID, "the same file is the same edition on both devices", dump.editions);
  const macIntervals = Object.fromEntries(mac.dump().archive.intervals.map((i) => [i.sessionID, i]));
  const windowsIntervals = Object.fromEntries(dump.archive.intervals.map((i) => [i.sessionID, i]));
  expect(JSON.stringify(windowsIntervals[macFirst]) === JSON.stringify(macIntervals[macFirst]), "a session crosses with identical values",
    [macIntervals[macFirst], windowsIntervals[macFirst]]);
  let state = dump.readerStates[book.editionID];
  expect(state?.position?.locations?.progression === 0.25 && state.bookmarks.map((b) => b.id).join() === "b1" && state.annotations.map((a) => a.id).join() === "n1",
    "the second device opens at the first's place with its bookmark and highlight", state);

  // 3. The second device reads, moves on, adds a bookmark and rewrites the note.
  const added = run("add-reading", "--data", windows.data, "--title", book.title, "--session", windowsFirst, "--start-ms", String(at(30)), "--minutes", "20");
  run("add-reading", "--data", windows.data, "--title", book.title, "--session", windowsKept, "--start-ms", String(at(230)), "--minutes", "10");
  saveState(windows, state.revision + 4, 0.6, [["b1", 5], ["b2", 40]], [["n1", "second thought", 6, 45]], "night", 50);
  const published = windows.pass(51);
  expect(published.warnings.length === 0 && !published.changedLocalData, "publishing its own reading changes nothing on the second device", published);
  const back = mac.pass(52);
  expect(back.journal.addedIntervals === 2 && back.readerUpdates.join() === book.editionID, "the first device receives the reading and the place", back);
  expect(back.devices.some((d) => d.name === "Windows" && d.platform === "windows"), "and sees a Windows device", back.devices);
  const macDump = mac.dump();
  const arrived = macDump.archive.intervals.find((i) => i.sessionID === windowsFirst);
  expect(arrived && arrived.start === added.startMs && arrived.end === added.endMs && arrived.duration === 1200 && arrived.bookID === book.bookID,
    "the session arrives with identical values", [arrived, added]);
  state = macDump.readerStates[book.editionID];
  expect(state?.position?.locations?.progression === 0.6, "the place follows whichever device read last", state?.position);
  expect(state?.bookmarks.map((b) => b.id).sort().join() === "b1,b2", "the new bookmark arrives", state?.bookmarks);
  expect(state?.annotations[0]?.note === "second thought", "the newer version of a highlight wins", state?.annotations);
  expect(state?.preferences?.theme === "paper", "appearance is never taken from another device", state?.preferences);

  // 4. A session deleted on the second device is deleted on the first, and the reverse.
  run("delete-session", "--data", windows.data, "--session", macFirst);
  windows.pass(60);
  expect(!windows.sessions().has(macFirst), "the first device's older journal does not bring the deleted session back");
  const deletion = mac.pass(61);
  expect(deletion.deletedSessions.join() === macFirst, "the first device applies the second's deletion", deletion);
  expect(!mac.sessions().has(macFirst), "and the session is gone there");
  run("delete-session", "--data", mac.data, "--session", windowsFirst);
  mac.pass(71);
  const reverse = windows.pass(72);
  expect(reverse.deletedSessions.join() === windowsFirst, "a deletion crosses the other way too", reverse);
  mac.pass(73);
  windows.pass(74);
  const expected = [macKept, windowsKept].sort().join();
  expect([...mac.sessions()].sort().join() === expected && [...windows.sessions()].sort().join() === expected, "both devices end with the same sessions",
    [[...mac.sessions()], [...windows.sessions()]]);
  expect(JSON.stringify(mac.dump().archive.intervals) === JSON.stringify(windows.dump().archive.intervals), "with identical values");

  // 5. With nothing new, a pass on either side changes nothing and rewrites no journal file.
  const journals = [mac, windows].map((d) => join(folder, "devices", d.dump().deviceID, "journal.json"));
  const before = journals.map((f) => [readFileSync(f, "utf8"), statSync(f).mtimeMs]);
  for (const [device, minutes] of [[mac, 80], [windows, 81]]) {
    const idle = device.pass(minutes);
    expect(!idle.changedLocalData && idle.warnings.length === 0 && idle.importedBooks === 0 && idle.offeredBooks === 0,
      `an idle pass on ${device.name} changes nothing`, idle);
  }
  const after = journals.map((f) => [readFileSync(f, "utf8"), statSync(f).mtimeMs]);
  expect(JSON.stringify(after) === JSON.stringify(before), "an idle pass rewrites no journal file");
} finally {
  rmSync(root, { recursive: true, force: true });
}

if (failures.length > 0) {
  console.log(`interop-rehearsal: ${failures.length} failed`);
  process.exit(1);
}
console.log("interop-rehearsal: two devices exchange a book, reading, place, bookmarks and highlights through stillleaf-interop; deletions cross both ways; idle passes change nothing");
