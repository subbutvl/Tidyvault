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
  `ComicInfo.xml` in CBZ and CBR (see Phase 9), the PDF Info dictionary (found in the head/tail of the file or through a
  classic xref table) or XMP, and audio tags through `lofty`. File-name parsing fills every gap.
  Metadata is read on each preview; it is not cached yet.
- Moves never overwrite: `fileid::rename_no_replace` (MoveFileExW without REPLACE_EXISTING).
  Across drives: copy to a temporary name, compare byte by byte, rename into place, then delete
  the source.
- Clashes get ` (2)`, ` (3)`… A file that is already where its rule (or its numbered name) puts it
  is reported as in place, so organizing twice changes nothing.
- Rule fallbacks (`{series|{parent}|Misc}`) and `{parent}`; files with a byte-identical copy
  already at the target are listed as *already there* and left alone.
- Sidecars (phase 5): `organize::find_sidecars` attaches `.srt/.ass/.vtt/.nfo/.jpg/.opf…` files
  that start with a moving file's name (longest name wins) to it, plus folder-level names
  (`poster.jpg`, `movie.nfo`, `cover.jpg`) when the file is alone in its folder. They move with
  it and take its new name. A sidecar that has its own rule is left to that rule.
- Undo of moves removes the empty folders the batch created (creation time at or after the batch
  start), never older folders.
- Metadata is cached in the `metadata` table (schema v4), keyed by path + size + mtime +
  category, and versioned by `cache::META_VERSION` (bump it when a reader changes). Organize and
  Similar files both use it through `metadata::MetaReader`.
- Later: MKV/MP4 container titles.

## Phase 4 — similar files (done)

Suggest (never auto-act on) likely matches that are not byte-identical. `similar::find_similar`
walks the folders, reads titles with the same readers as Organize (`metadata.rs`), and groups by a
normalized key per kind:

- Ebooks: title key (lowercase, accents folded, brackets and format words such as `retail` or
  `epub` dropped, leading article dropped). Files whose authors share no name word are split into
  separate works; files without an author join the only work there is.
- Comics: series (or title) + issue number (`012` → `12`, `Vol. 01` → `v1`).
- Video: title key, split by year (±1); TV episodes key on the show + `S01E02` / `1x02`.
- Audio: single-file audiobooks only (M4B/AAX, or the only audio file in its folder).

Hard links of one file count as one copy. Each set has a suggested copy to keep (quality, then
preferred format, then size). Removal uses `actions::recycle_similar`, which checks the kept copy
still exists and is unchanged but, unlike exact duplicates, not that it has the same size.

Phase 6 added close titles and lengths. `similar::merge_close_keys` merges keys (same category,
issue/episode and numbers) that have the same words in another order, or an edit distance of 1
(6-12 letters) or 2 (longer); only keys sharing their first three letters are compared, so the
cost stays low on large libraries. `duration.rs` reads lengths from container headers (Matroska
Info, MP4 `mvhd`, AVI `avih`, lofty for audio); `split_by_duration` splits a set when lengths
differ by more than 5 % / 3 min (video) or 3 % / 1 min (audio).

Phase 7 added matching by look. `visual.rs` makes a 64-bit difference hash (9×8 grey cells, each
bit "brighter than its right-hand neighbour") of an image or of a CBZ's first page in natural
order; JPEGs are decoded at 1/8 size with `jpeg-decoder`, other formats with `image`. Plain
pictures get no fingerprint. Fingerprints are cached in the `fingerprints` table (schema v5,
`visual::FINGERPRINT_VERSION`). `similar::group_by_look` uses a BK-tree: each not yet matched
picture (by path) takes every not yet matched picture within `picture_distance` bits (default 6,
at most 12; covers at most 4) and of the same shape (aspect ratio within 12 %), so sets never
chain. Covers are only compared for comics that no title set holds, so a file is in one set at
most; the UI also never removes a file that is kept in another set.

Phase 8: each fingerprint keeps a 16×16 grey thumbnail (schema v6 `thumb` column,
`FINGERPRINT_VERSION` 2). The hash is made from the thumbnail after turning it upright by the EXIF
orientation (`kamadak-exif`), so width and height are as shown. `Fingerprint::turned(k)` hashes
the thumbnail turned or flipped eight ways; `group_by_look` queries the BK-tree with each (sides
swapped for quarter turns) and keeps each picture's closest match. Covers only use the upright
hash. "Not a match" stores every pair of a set in `dismissed` (schema v7); a later set is hidden
only if all of its pairs were dismissed, so a new copy brings it back. `forget` and `rename_path`
keep the pairs in step.

Phase 9: CBR. `archive.rs` lists and reads single entries from comic archives, choosing ZIP or
RAR by the file's first bytes (misnamed `.cbr`/`.cbz` files are common). RAR uses the `unrar`
crate, which bundles the UnRAR C++ source (built with MSVC on Windows; extraction only). Covers
and `ComicInfo.xml` are read from both. Cache versions are split so only comics are read again:
`cache::COMIC_META_VERSION` 3 (other metadata stays at `META_VERSION` 2) and
`visual::COVER_VERSION` 3 (images stay at `FINGERPRINT_VERSION` 2). Tests build a stored RAR 4
archive by hand, so no RAR tool is needed.

Phase 10: CB7 (`sevenz-rust2`, pure Rust; LZMA/LZMA2, BZip2, PPMd, Deflate) and CBT (`tar`) in
`archive.rs`, also sniffed by content (`7z\xBC\xAF\x27\x1C`, `ustar` at offset 257).
`COMIC_META_VERSION` and `COVER_VERSION` are now 4.

Phase 11: audiobook folders. A folder with two or more audio files, no M4B/AAX and no
subfolders is one `SimilarFile` with `folder: true` (`similar::folder_item`): title/author are
the most common tag values of its chapters (read through `MetaReader`, so cached), else
`parse_name` of the folder name; `duration_ms` is the sum; size and modified are
`walk::folder_stats` (every file directly in the folder, latest mtime). It joins the normal
audio title matching, so folders and M4Bs group together. `RemoveRequest.folder` makes
`check_removable_similar` compare `folder_stats` again (and refuse subfolders, or a kept copy
inside it); the kept copy can be a file or a folder. Undo restores the folder from the Recycle
Bin by name like a file.

Phase 12: audiobooks on discs. `walk::is_disc_name` spots disc folders (`CD1`, `Disc 2`,
`Dune (Disk 3 of 4)`: a word cd/disc/disk then a number of up to three digits).
`walk::folder_stats` reads disc subfolders one level down as part of the folder (`discs`
counts them; any other subfolder, or a folder inside a disc, still sets `has_subfolders`).
In `find_similar` a track in a disc folder belongs to the folder above it, so the book is one
`SimilarFile` and a one-track-per-disc book is no longer taken as separate single-file books.
This only happens when the folder above is inside the searched folders, so searching a disc
folder alone never reaches above it. `walk::strip_disc` takes `(Disc 1)`/`- CD2` off album
tags before the most-common vote. Removal and the kept-copy check use the same `folder_stats`.

Phase 13: comic pages beyond the cover. `visual::fingerprint_comic_pages` samples the comic at
a third and two thirds of the way in (`PAGE_POINTS`), and also fingerprints the pages up to
`PAGE_SLACK` = 2 either side, never the cover. Comics under `MIN_PAGES` = 8 are skipped.
`archive::for_entries` reads them in one pass (matters for solid 7z and RAR), hashing each page as it is read.
`PagePrints::matches` requires both sample pages of one comic to look like (≤ 4 bits) a page
around the same point of the other. `similar::group_by_pages` checks both directions and
seeds each set from one comic, so sets don't chain. It only runs on comics that no title or
cover matched (`SimilarOptions.compare_pages`, default on). Fingerprints are cached in
`page_prints` (schema v8, `PAGES_VERSION`).

Later ideas: HEIC (needs libheif or Windows' HEIF extension).

## Cache schema

`files(path PRIMARY KEY, size, mtime, partial_hash, full_hash, seen_at, hidden)` with indexes on
`size` and `full_hash`; `actions` (history), `metadata` (titles, authors…) and `fingerprints`
(picture hashes and thumbnails, schema v5/v6) and `dismissed` ("not a match" pairs, schema v7), `page_prints` (comic inner pages, schema v8). Hashes are only trusted if size and mtime still match. Schema changes bump
`PRAGMA user_version` in `cache.rs`.

## macOS later

OS-specific code is kept in two places: `src-tauri/src/platform.rs` (reveal in Finder, open) and
`crates/tidyvault-core/src/fileid.rs` (file identity, network-drive check). The Recycle Bin goes
through the cross-platform `trash` crate.
