# Interop goldens

Written by the Mac's own `BooksCore` (`scripts/interop-goldens.swift`) and read by the Windows app's tests
(`Windows/crates/core/tests/interop_goldens.rs`). They pin the formats Windows must share with the Mac.

- `archive.json`: a JSON export covering every row type, typed event, correction and legacy value.
- `history.sqlite`: the same journal as a backup in the Mac's schema.
- `canonical.json`: per row, the exact bytes the Mac compares when it checks whether two rows are the same.
- `tombstones.json`: sync tombstones as `FolderSync` writes them.

Dates carry fractional milliseconds on purpose. The Windows checks workflow regenerates these on macOS and
fails if `canonical.json` or `tombstones.json` change; then regenerate and commit them with the change that
caused it.
