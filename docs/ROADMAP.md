# Roadmap and design notes

## Phase 1 — exact duplicates (done)

Scan → size groups → partial hash (first + last 64 KiB) → full BLAKE3 hash → duplicate sets.
Results with preview, Show in Explorer, keep rules and Recycle Bin removal.

## Phase 2 — hard-link merge

Replace a duplicate with a hard link to the kept copy, so every path still works but the data is
stored once. Hooks already in place:

- `FileEntry.fileId` (volume serial + file index on Windows) identifies files that are already
  linked, so a rescan after merging does not report them as waste, and `wastedBytes` counts
  physical copies only.
- New action goes in `crates/tidyvault-core/src/actions.rs` next to `recycle_duplicates`, reusing
  `check_removable`. Plan: create the link under a temporary name in the same folder, then rename over the
  duplicate, so a failure never leaves a missing file. Hard links only work within one NTFS volume:
  the UI must disable merge for sets that span drives.
- An undo log (SQLite table `actions`) recording every change.

## Phase 3 — organize

Rule-based moves/renames such as `Ebooks/{Author}/{Title}.{ext}` or `Movies/{Year}/`. Always
shown as a preview (old path → new path) before anything moves, with the same undo log. Needs
metadata readers (EPUB OPF, PDF info, ID3/MP4 tags, video container info), stored in a new
`metadata` table keyed like `files`.

## Phase 4 — similar files

Suggest (never auto-act on) likely matches that are not byte-identical: the same book as PDF and
EPUB, the same movie in 720p and 1080p. Based on normalized titles + metadata (author, duration,
resolution), and perceptual hashes for comic pages and images later.

## Cache schema

`files(path PRIMARY KEY, size, mtime, partial_hash, full_hash, seen_at)` with indexes on `size`
and `full_hash`. Hashes are only trusted if size and mtime still match. Schema changes bump
`PRAGMA user_version` in `cache.rs`.

## macOS later

OS-specific code is kept in two places: `src-tauri/src/platform.rs` (reveal in Finder, open) and
`crates/tidyvault-core/src/fileid.rs` (file identity, network-drive check). The Recycle Bin goes
through the cross-platform `trash` crate.
