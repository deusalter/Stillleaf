# The Mac's garden and glass on Windows

The Windows Library window now carries the Mac dashboard's design in Windows 11 terms:

- **Mica** under the title bar and navigation pane (`tauri.conf.json` `windowEffects`), with a content layer over it, as Windows 11's own apps do.
- **The living garden**: the day's ASCII vines grow behind the page once the window opens, with pollen, blooms and spores. It uses the reader's port of the Mac vine model (`Windows/ui/vines.js`, kept identical to `Reader/desktop/reader/src/vines.js` by CI) and the Mac dashboard's planting (`GardenModel.plant`).
- **Glass panels** that frost the garden (`backdrop-filter`), with the Mac's tint, rim and top light.
- **Navigation** with icons and the Windows 11 selection pill that slides between destinations.
- **The dotted goal ring** (`RingGeometry`), with its breathing leading edge, bar-style week, and counting numbers.
- **Motion**: screens fade in, a pressed control ripples through the garden, the garden drifts a few pixels with the pointer.

Reduce motion grows the garden at once and stops ripples, parallax and the ring's breathing. Transparency effects off gives solid surfaces; contrast themes hide the garden and use system colours.

Screenshots are from Chromium with a stand-in for Mica (a browser cannot draw it) and mock journal data.
