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

## Phase 3 — organize (done)

Rule-based moves/renames, one rule per file type, e.g. `Ebooks/{author}/{title}` (the extension is
added automatically). `organize::plan_organize` walks the folders, reads metadata in parallel and
works out every new path without touching the disk; `organize::apply_moves` moves the ticked files
and logs each one in the `actions` table as kind `move`, so `undo_batch` can move a batch back.

- Metadata (`metadata.rs`): EPUB OPF (title, creator, date, Calibre / EPUB 3 series),
  `ComicInfo.xml` in CBZ, the PDF Info dictionary (found in the head/tail of the file or through a
  classic xref table) or XMP, and audio tags through `lofty`. File-name parsing fills every gap.
  Metadata is read on each preview; it is not cached yet.
- Moves never overwrite: `fileid::rename_no_replace` (MoveFileExW without REPLACE_EXISTING).
  Across drives: copy to a temporary name, compare byte by byte, rename into place, then delete
  the source.
- Clashes get ` (2)`, ` (3)`… A file that is already where its rule (or its numbered name) puts it
  is reported as in place, so organizing twice changes nothing.
- Later: move sidecar files (`.srt`, `.nfo`, covers) with the main file; MKV/MP4 container titles;
  cache metadata in a `metadata` table; remove folders emptied by an undo.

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
