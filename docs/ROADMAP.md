# Roadmap and design notes

## Phase 1 — exact duplicates (done)

Scan → size groups → partial hash (first + last 64 KiB) → full BLAKE3 hash → duplicate sets.
Results with preview, Show in Explorer, keep rules and Recycle Bin removal.

## Phase 2 — hard-link merge + history (done)

- `actions::hardlink_duplicates` replaces each duplicate with a hard link to its kept copy:
  link under a temporary name in the same folder, then rename over the duplicate. Refused for
  different volumes, network drives, or files changed since the scan.
- Every recycle/merge is logged in the `actions` table (schema v3), grouped by batch.
  `actions::undo_batch` restores recycled files from the Recycle Bin (`trash::os_limited`) and
  turns links back into separate copies.

## Phase 3 — organize

Rule-based moves/renames such as `Ebooks/{Author}/{Title}.{ext}` or `Movies/{Year}/`. Always
shown as a preview (old path → new path) before anything moves, logged in the same `actions`
table (new kind `move`) so it can be undone. Needs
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
