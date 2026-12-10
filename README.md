# Tidyvault

A Windows desktop app for finding duplicate files in a large media collection (ebooks, audiobooks,
comics, movies), moving the extra copies to the Recycle Bin, and organizing what is left into a tidy
folder structure. Built with Tauri 2 (Rust) and React.

**Done:** exact-duplicate detection, previews, Show in Explorer, auto-select rules, Recycle Bin
removal (phase 1), hard-link merge and History & undo (phase 2), **Organize**: rule-based
move/rename with a full preview (phase 3), and **Similar files**: the same book, comic, movie or
audiobook in another format or quality (phase 4). See [docs/ROADMAP.md](docs/ROADMAP.md).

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
    and Calibre series, `ComicInfo.xml` in CBZ, CBR, CB7 and CBT files, the PDF Info dictionary or XMP, and audio tags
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
  - Rules can fall back when a value is missing: `{series|Standalone}`, `{series|{parent}}`
    (`{parent}` is the folder the file is in now). A half-filled fallback such as
    `{series|{author} collection}` is skipped when the author is unknown.
  - Subtitles, `.nfo` files and covers move along with their file and take its new name:
    `Arrival.2016.1080p.BluRay.en.srt` becomes `Arrival (2016).en.srt` next to the movie.
    Folder-level files such as `poster.jpg` or `movie.nfo` go along when the movie, book or
    audiobook is the only one in its folder. They show in the preview as "goes with its file",
    and unticking a file unticks them too. This can be turned off.
  - Undo also removes the folders that Organize created for the batch (only empty ones, and never
    a folder that existed before).
  - File details (titles, authors, tags) are remembered, so previewing the same folders again,
    or searching them for similar files, only reads files that changed.
  - If a byte-identical copy is already where the rule puts a file, the file is left alone and
    listed as such, instead of adding `Title (2)`. Remove the extra copy in Find duplicates.
- **Similar files:** finds copies that are probably the same work but not byte-identical:
  - Ebooks with the same title and author in other formats (EPUB, PDF, MOBI…). Authors written
    either way round (`Herbert, Frank`) match; the same title by a different author does not.
  - Comics with the same series and issue (`Saga 012 (2013).cbr` and `Saga #12.cbz`).
  - Movies with the same title and year in other qualities (2160p / 1080p / 720p), and TV episodes
    with the same show and `S01E02` / `1x02`.
  - Audiobooks with the same title, whether one file (M4B, or the only audio file in a folder) or
    a folder of chapters (MP3…), so an M4B also matches an old MP3 rip of the same book. A folder
    is one copy: its title and author come from most chapters' tags (else the folder name), its
    length is the sum of the chapters, and removing it sends the whole folder to the Recycle Bin.
    Chapters split over disc subfolders (`CD1`, `Disc 2`) count as one book too, and a disc
    name in the album tag (`Dune (Disc 1)`) is ignored.
    Folders that hold other folders are left out. Chapters are never matched with each other.
  - Titles with a small typo or the words in another order still match (`Shawshank Redemtion`);
    these sets are marked "similar title" so you check them first. Numbers must match exactly,
    so sequels and volumes (`Saw II` / `Saw III`) never merge.
  - Movie and audiobook lengths are read from the file (MKV/WebM, MP4/MOV, AVI, and audio tags)
    and shown next to each file. Copies whose lengths clearly differ (another cut, or another
    film with the same name) are split into separate sets.
  - Images that are the same picture at another size, quality or format (JPG, PNG, WEBP, GIF,
    BMP, TIFF), matched by how they look, with a small thumbnail of each. **Picture match** sets
    how close they must be. Photos are turned upright as the camera recorded (EXIF), and turned
    or mirrored copies match too (**Also match turned or mirrored pictures**). Heavily cropped
    copies and HEIC/RAW photos are not matched.
  - Comics (CBZ, CBR, CB7, CBT) with the same cover, even when their names say nothing (`pg_upload_final.cbz`).
    Only comics that no title matched are compared this way, and covers must match closely,
    since covers of one series share a layout. Turn it off with **Also compare comic covers**.
  - Comics with a different cover but the same inside pages (variant covers, rescans with an added
    credits page). A few pages a third and two thirds of the way in are fingerprinted and must
    match both ways. Comics under 8 pages are skipped. Turn it off with **Also compare a few
    inside pages of comics**.
  - Picture fingerprints are kept in the cache, so searching the same folders again is fast.
  - **Not a match** hides a set that isn't really copies, in this search and later ones. It comes
    back only if another matching file turns up. **Show them again** forgets those choices.
  - It only suggests: nothing is ticked for you. Each set shows a suggested copy to keep (best
    quality, then EPUB / CBZ / M4B, then the largest), which you can change with ★. Ticked files go
    to the Recycle Bin after a confirmation, the kept copy must still be there and unchanged, and
    everything can be undone from **History & undo**.

![Similar files](docs/screenshot-similar.png)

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
                         metadata readers, organize rules and similar-file matching
                         (metadata.rs, organize.rs, similar.rs, visual.rs).
                         No GUI code, fully unit-tested (`cargo test -p tidyvault-core`).
src-tauri/               Tauri app: thin commands over the core crate.
  src/platform.rs        The only OS-specific code in the app (Explorer, default app).
src/                     React UI (TypeScript).
  lib/selection.ts       Keep rules and selection safety logic (tested with Vitest).
  lib/organize.ts        Organize rule presets and preview helpers (tested with Vitest).
  lib/similar.ts         Similar files keep/tick logic (tested with Vitest).
  dev/mockBackend.ts     Fake backend so the UI runs in a normal browser with `npm run dev`.
```

## Development

```powershell
npm test                          # UI logic tests (Vitest)
cargo test -p tidyvault-core      # scanner, cache and safety tests
npm run dev                       # UI only, in a browser at http://localhost:1420 with sample data
```
