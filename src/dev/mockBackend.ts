// Browser-only fake backend so the UI can be worked on with `npm run dev` in a normal
// browser (no Rust build needed). Never loaded inside the real app.
import { emit } from "@tauri-apps/api/event";
import { mockConvertFileSrc, mockIPC } from "@tauri-apps/api/mocks";
import type { DuplicateGroup, FileEntry, HistoryBatch, Progress, RemoveRequest, ScanResult } from "../types";

const DAY = 86_400_000;
const now = Date.UTC(2026, 11, 1);
const MB = 1024 * 1024;

function f(path: string, size: number, ageDays: number, extra: Partial<FileEntry> = {}): FileEntry {
  return {
    path,
    size,
    modified: now - ageDays * DAY,
    created: now - (ageDays + 3) * DAY,
    fromLibrary: false,
    fileId: path,
    ...extra,
  };
}

function g(id: number, size: number, files: FileEntry[]): DuplicateGroup {
  const distinct = new Set(files.map((x) => x.fileId)).size;
  return { id, hash: `${id}`.padStart(64, "a"), size, files, wastedBytes: size * (distinct - 1) };
}

const groups: DuplicateGroup[] = [
  g(0, 4300 * MB, [
    f("D:\\Movies\\Arrival (2016)\\Arrival.2016.1080p.mkv", 4300 * MB, 400),
    f("E:\\Backup\\Movies\\Arrival.2016.1080p.mkv", 4300 * MB, 900, { fromLibrary: true }),
  ]),
  g(1, 612 * MB, [
    f("D:\\Audiobooks\\Frank Herbert\\Dune\\Dune.m4b", 612 * MB, 300),
    f("D:\\Downloads\\Dune.m4b", 612 * MB, 20),
    f("D:\\Downloads\\old\\Dune (1).m4b", 612 * MB, 25),
  ]),
  g(2, 48 * MB, [
    f("D:\\Comics\\Saga\\Saga Vol 01.cbz", 48 * MB, 700, { fileId: "x1" }),
    f("D:\\Comics\\_inbox\\Saga Vol 01.cbz", 48 * MB, 700, { fileId: "x1" }),
    f("D:\\Downloads\\Saga Vol 01.cbz", 48 * MB, 10),
  ]),
  g(3, 3.2 * MB, [
    f("D:\\Ebooks\\Ted Chiang\\Stories of Your Life.epub", 3.2 * MB, 1200),
    f("D:\\Ebooks\\_unsorted\\stories-of-your-life.epub", 3.2 * MB, 30),
  ]),
  g(4, 21 * MB, [
    f("D:\\Ebooks\\Tech\\Designing Data-Intensive Applications.pdf", 21 * MB, 500),
    f("D:\\Desktop\\DDIA.pdf", 21 * MB, 60),
  ]),
];

const result: ScanResult = {
  groups,
  filesScanned: 18432,
  bytesScanned: 412 * 1024 * MB,
  libraryFilesCompared: 1,
  duplicateFiles: 7,
  wastedBytes: groups.reduce((s, x) => s + x.wastedBytes, 0),
  filesHashed: 211,
  bytesHashed: 9.8 * 1024 * MB,
  cacheHits: 1840,
  cancelled: false,
  elapsedMs: 94_000,
  errors: ["Cannot read D:\\Ebooks\\locked.pdf: Access is denied. (os error 5)"],
  errorCount: 1,
};

const history: HistoryBatch[] = [];
let nextId = 1;

function logBatch(kind: "recycle" | "hardlink", requests: RemoveRequest[]) {
  const ts = Date.now();
  history.unshift({
    batchId: ts,
    ts,
    items: requests.map((r) => ({ id: nextId++, ts, kind, path: r.path, otherPath: r.keepPath, size: r.size, undone: false })),
  });
}

export function installMockBackend() {
  mockConvertFileSrc("windows");
  mockIPC(
    async (cmd, args) => {
      switch (cmd) {
        case "extension_groups":
          return [
            { id: "ebooks", label: "Ebooks", extensions: ["pdf", "epub", "mobi", "azw3", "djvu"] },
            { id: "comics", label: "Comics", extensions: ["cbz", "cbr", "cb7"] },
            { id: "audio", label: "Audio & audiobooks", extensions: ["mp3", "m4a", "m4b", "flac"] },
            { id: "video", label: "Movies & video", extensions: ["mkv", "mp4", "avi"] },
            { id: "images", label: "Images", extensions: ["jpg", "png", "webp"] },
            { id: "archives", label: "Archives", extensions: ["zip", "rar", "7z"] },
          ];
        case "cache_stats":
          return { files: 52310, totalBytes: 1.3 * 1024 * 1024 * MB, hashedFiles: 4120 };
        case "start_scan": {
          const phases: Progress["phase"][] = ["walking", "indexing", "partialHash", "fullHash", "grouping"];
          for (const phase of phases) {
            for (let i = 1; i <= 5; i++) {
              await emit("scan-progress", {
                phase,
                filesFound: 18432,
                done: i * 40,
                total: 200,
                bytesDone: i * 2 * 1024 * MB,
                bytesTotal: 10 * 1024 * MB,
                currentPath: "D:\\Movies\\Arrival (2016)\\Arrival.2016.1080p.mkv",
              } satisfies Progress);
              await new Promise((r) => setTimeout(r, 120));
            }
          }
          return structuredClone(result);
        }
        case "recycle_files":
        case "link_files": {
          const requests = (args as { requests: RemoveRequest[] }).requests;
          logBatch(cmd === "recycle_files" ? "recycle" : "hardlink", requests);
          return requests.map((r) => ({ path: r.path, ok: true, error: null }));
        }
        case "plan_organize": {
          const o = args as { options: { destination: string } };
          const dest = o.options.destination.replace(/[\\/]+$/, "");
          const mk = (from: string, to: string, status: string, note: string | null = null) => ({
            from,
            to: `${dest}\\${to}`,
            size: 3 * MB,
            modified: now,
            status,
            note,
          });
          return [
            mk("D:\\Downloads\\Frank Herbert - Dune.epub", "Ebooks\\Frank Herbert\\Frank Herbert - Dune.epub", "ready"),
            mk("D:\\Downloads\\exhalation.pdf", "Ebooks\\Ted Chiang\\Ted Chiang - Exhalation.pdf", "ready"),
            mk("D:\\Downloads\\Arrival.2016.1080p.mkv", "Movies\\Arrival (2016)\\Arrival.2016.1080p.mkv", "ready"),
            mk("D:\\Downloads\\Saga 001.cbz", "Comics\\Saga\\Saga 001.cbz", "ready"),
            mk(
              "D:\\Downloads\\old\\Frank Herbert - Dune.epub",
              "Ebooks\\Frank Herbert\\Frank Herbert - Dune (2).epub",
              "ready",
              "renamed to avoid a name clash",
            ),
            mk("D:\\Library\\Ebooks\\Ann Leckie\\Ann Leckie - Ancillary Justice.epub", "Ebooks\\Ann Leckie\\Ann Leckie - Ancillary Justice.epub", "alreadyThere"),
            mk("D:\\Downloads\\Dune.m4b", "Audiobooks\\Frank Herbert\\Dune\\Dune.m4b", "duplicate", "an identical file is already there"),
          ];
        }
        case "apply_moves": {
          const requests = (args as { requests: { from: string; to: string; size: number }[] }).requests;
          const ts = Date.now();
          history.unshift({
            batchId: ts,
            ts,
            items: requests.map((r) => ({ id: nextId++, ts, kind: "move", path: r.from, otherPath: r.to, size: r.size, undone: false })),
          });
          return requests.map((r) => ({ path: r.from, ok: true, error: null }));
        }
        case "list_history":
          return structuredClone(history);
        case "undo_batch": {
          const b = history.find((h) => h.batchId === (args as { batchId: number }).batchId);
          const items = b?.items.filter((i) => !i.undone) ?? [];
          items.forEach((i) => (i.undone = true));
          return items.map((i) => ({ path: i.path, ok: true, error: null }));
        }
        default:
          return null;
      }
    },
    { shouldMockEvents: true },
  );
}
