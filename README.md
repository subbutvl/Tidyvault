# Tidyvault

A Windows desktop app for finding duplicate files in a large media collection (ebooks, audiobooks,
comics, movies), moving the extra copies to the Recycle Bin, and organizing what is left into a tidy
folder structure. Built with Tauri 2 (Rust) and React.

**Done:** exact-duplicate detection, previews, Show in Explorer, auto-select rules, Recycle Bin
removal (phase 1), hard-link merge and History & undo (phase 2), and **Organize**: rule-based
move/rename with a full preview (phase 3). "Similar file" matching is planned next (see
[docs/ROADMAP.md](docs/ROADMAP.md)).

![Results view](docs/screenshot-results.png)

## Features

- Scan a drive, a folder, or several folders, with or without subfolders.
- Filter by type (Ebooks, Comics, Audio, Video, Images, Archives, or your own extensions) and by minimum size.
- Finds byte-identical files quickly: files are grouped by size, then by a hash of the first and
  last 64 KB, and only the files that still match are read in full (BLAKE3).
- **Batch by batch:** every file seen and every hash is remembered in a local database. Scanning a
  folder again only reads files that changed, and each new folder is also compared against the
  files from earlier scans. You can turn this off per scan.
- Stop a scan at any time. Everything hashed so far is kept, so the next run continues from there.
- Results grouped by duplicate set with path, size, modified and created dates. Click a file to
  preview it (images, PDF, MP4/WebM video, MP3/M4B audio), double-click to open it, or use
  **Show in Explorer**.
- Auto-select which copy to keep: newest, oldest, shortest path, longest path, or the copy inside a
  preferred folder. You can then tick or untick files by hand. The app never lets you select every
  copy in a set.
- **Move to Recycle Bin only.** Nothing is ever deleted permanently. Right before each file is
  removed, the app checks that it has not changed since the scan and that the copy being kept still
  exists. Files on network drives are refused, because Windows has no Recycle Bin for them.
- **Replace with hard links** (merge): each duplicate path keeps working, but all of them point to
  one copy of the data, so the space is freed without breaking any folder layout. Works when the
  copies are on the same NTFS drive; others are skipped and listed. The swap is atomic: a link is
  made under a temporary name and renamed over the duplicate, so a failure never leaves a gap.
- **History & undo:** every recycle and merge is logged. Undo restores recycled files from the
  Recycle Bin and turns hard links back into separate copies.
- Hard links are recognised, so paths that already share the same data are not counted as wasted space.
- **Organize files:** move and rename files into a folder structure built from rules such as
  `Ebooks/{author}/{title}`, `Comics/{series}/{series} {number}` or
  `Movies/{title} ({year})/{title} ({year})`, one rule per file type (presets included).
  - Names come from each file's own information where it is cheap to read: EPUB title/author/date
    and Calibre series, `ComicInfo.xml` in CBZ files, the PDF Info dictionary or XMP, and audio tags
    (MP3, M4B/M4A, FLAC, OGG…). Anything missing is guessed from the file name
    (`Arrival.2016.1080p.BluRay.mkv` → `Arrival (2016)`, `Author - Title.epub`, `Saga 012 (2013).cbr`).
  - **Preview first:** every file is listed as *now → will be*, with tick boxes, a filter, and a
    tag on names that came from the file's own information. Nothing moves until you confirm.
  - **Never overwrites:** if a name is taken (by an existing file or another file in the batch),
    a number is added (`Title (2).epub`). Each file is checked again right before it moves and is
    skipped if it changed since the preview.
  - Within one drive a move is an instant rename. To another drive, each file is copied, compared
    byte by byte, and only then is the original removed.
  - Optionally removes the folders left empty (only inside the folders you chose).
  - Every move is logged in **History & undo**, so a whole batch can be moved back.

## Running it on Windows

### 1. Install the prerequisites (one time)

1. **Microsoft C++ Build Tools**: download the [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
   installer and tick **Desktop development with C++**.
2. **WebView2**: already included in Windows 10 (recent updates) and Windows 11. Nothing to do.
3. **Rust**: install from [rustup.rs](https://rustup.rs) and accept the defaults (the MSVC toolchain).
   If Rust is already installed, run `rustup update`.
4. **Node.js** 20 or newer (LTS) from [nodejs.org](https://nodejs.org).

The official Tauri guide has screenshots for each step:
<https://v2.tauri.app/start/prerequisites/>.

### 2. Get the code

```powershell
cd D:\OrganizedProjects\AI-Experiments
git clone https://github.com/subbutvl/Tidyvault.git
cd Tidyvault
```

(If you already cloned it, run `git pull` inside the folder instead.)

### 3. Run in development mode

```powershell
npm install
npm run tauri dev
```

The first run compiles the Rust side and takes a few minutes. Later runs start in seconds, and
changes to the React code reload instantly.

### 4. Build an installer

```powershell
npm run tauri build
```

The installers are written to `target\release\bundle\nsis\` (`.exe`) and `target\release\bundle\msi\` (`.msi`).
The app itself is `target\release\tidyvault.exe`.

## Tips for a 2 TB collection

- Scan one top-level folder at a time (for example `D:\Ebooks`, then `D:\Comics`). Keep **Also compare
  with files from earlier scans** on, and duplicates *across* folders are still found.
- Set **Drive type** to match the disk. A spinning hard disk or USB drive is fastest with 1–2 threads,
  because many parallel reads make the disk head jump around. Use 4–8 threads on an SSD.
- Set a minimum size (for example 1 MB) to skip small sidecar files such as covers and `.nfo` files.
- The cache lives in `%APPDATA%\com.subbutvl.tidyvault\tidyvault-cache.sqlite`. **Forget all** on the
  start screen clears it.

## Project layout

```
crates/tidyvault-core/   Rust library: walking, hashing, SQLite cache, grouping, Recycle Bin,
                         metadata readers and organize rules (metadata.rs, organize.rs).
                         No GUI code, fully unit-tested (`cargo test -p tidyvault-core`).
src-tauri/               Tauri app: thin commands over the core crate.
  src/platform.rs        The only OS-specific code in the app (Explorer, default app).
src/                     React UI (TypeScript).
  lib/selection.ts       Keep rules and selection safety logic (tested with Vitest).
  lib/organize.ts        Organize rule presets and preview helpers (tested with Vitest).
  dev/mockBackend.ts     Fake backend so the UI runs in a normal browser with `npm run dev`.
```

## Development

```powershell
npm test                          # UI logic tests (Vitest)
cargo test -p tidyvault-core      # scanner, cache and safety tests
npm run dev                       # UI only, in a browser at http://localhost:1420 with sample data
```
