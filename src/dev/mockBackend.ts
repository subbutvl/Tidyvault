// Browser-only fake backend so the UI can be worked on with `npm run dev` in a normal
// browser (no Rust build needed). Never loaded inside the real app.
import { emit } from "@tauri-apps/api/event";
import { mockConvertFileSrc, mockIPC } from "@tauri-apps/api/mocks";
import type {
  DuplicateGroup,
  FileEntry,
  FileMeta,
  HistoryBatch,
  MoveRequest,
  OrganizeOptions,
  OrganizePlan,
  PlannedMove,
  Progress,
  RemoveRequest,
  ScanResult,
} from "../types";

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

function mockPlan(opts: OrganizeOptions): OrganizePlan {
  const root = opts.targetRoot.replace(/\\+$/, "");
  const meta = (m: Partial<FileMeta>, source: FileMeta["source"] = "tags"): FileMeta => ({
    title: null,
    author: null,
    series: null,
    number: null,
    year: null,
    source,
    ...m,
  });
  const row = (
    from: string,
    rel: string | null,
    category: string,
    m: FileMeta,
    extra: Partial<PlannedMove> = {},
  ): PlannedMove => ({
    from,
    to: rel ? `${root}\\${rel}` : from,
    size: 40 * MB,
    modified: now - 30 * DAY,
    category,
    meta: m,
    status: rel ? "move" : "noRule",
    renamed: false,
    ...extra,
  });
  const moves: PlannedMove[] = [
    row("D:\\Downloads\\stories-of-your-life.epub", "Ebooks\\Ted Chiang\\Stories of Your Life and Others.epub", "ebooks", meta({ title: "Stories of Your Life and Others", author: "Ted Chiang", year: 2002 })),
    row("D:\\Downloads\\scan0001.pdf", "Ebooks\\William Gibson\\Pattern Recognition.pdf", "ebooks", meta({ title: "Pattern Recognition", author: "William Gibson" })),
    row("D:\\Downloads\\Frank Herbert - Dune Messiah (1969).pdf", "Ebooks\\Frank Herbert\\Dune Messiah.pdf", "ebooks", meta({ title: "Dune Messiah", author: "Frank Herbert", year: 1969 }, "name")),
    row("D:\\Downloads\\Arrival.2016.1080p.BluRay.x264.mkv", "Movies\\Arrival (2016)\\Arrival (2016) (2).mkv", "video", meta({ title: "Arrival", year: 2016 }, "name"), { renamed: true, size: 4300 * MB }),
    row("D:\\Downloads\\Saga 012 (2013) (Digital).cbr", "Comics\\Saga\\Saga 012.cbr", "comics", meta({ series: "Saga", number: "012", year: 2013 }, "name")),
    row("D:\\Downloads\\old\\Saga Vol. 01.cbz", "Comics\\Saga\\Saga Vol 01.cbz", "comics", meta({ series: "Saga", number: "Vol 01", author: "Brian K. Vaughan" })),
    row("D:\\Downloads\\Dune\\Dune - Part 01.mp3", "Audiobooks\\Frank Herbert\\Dune\\Dune - Part 01.mp3", "audio", meta({ title: "Dune", author: "Frank Herbert", year: 2007 })),
    row(`${root}\\Ebooks\\Ted Chiang\\Exhalation.epub`, null, "ebooks", meta({ title: "Exhalation", author: "Ted Chiang" }), { status: "inPlace" }),
    row("D:\\Downloads\\Saga 001.cbz", "Comics\\Saga\\Saga 001.cbz", "comics", meta({ series: "Saga", number: "001" }, "name"), { status: "alreadyThere" }),
    row("D:\\Downloads\\readme.txt", null, "other", meta({}, "name")),
  ];
  return { moves, filesFound: moves.length, cancelled: false, elapsedMs: 2_300, errors: [], errorCount: 0 };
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
          const opts = (args as { options: OrganizeOptions }).options;
          for (const phase of ["walking", "indexing", "grouping"] as const) {
            for (let i = 1; i <= 4; i++) {
              await emit("organize-progress", {
                phase,
                filesFound: 9,
                done: i * 2,
                total: phase === "indexing" ? 9 : 0,
                bytesDone: 0,
                bytesTotal: 0,
                currentPath: "D:\\Downloads\\stories-of-your-life.epub",
              } satisfies Progress);
              await new Promise((r) => setTimeout(r, 100));
            }
          }
          return mockPlan(opts);
        }
        case "apply_organize": {
          const requests = (args as { requests: MoveRequest[] }).requests;
          const ts = Date.now();
          history.unshift({
            batchId: ts,
            ts,
            items: requests.map((r) => ({ id: nextId++, ts, kind: "move", path: r.from, otherPath: r.to, size: r.size, undone: false })),
          });
          for (let i = 0; i <= requests.length; i++) {
            await emit("organize-apply-progress", { done: i, total: requests.length, currentPath: requests[i]?.from ?? "" });
            await new Promise((r) => setTimeout(r, 80));
          }
          return requests.map((r, i) =>
            i === 2 ? { path: r.from, ok: false, error: "file changed since the preview; preview again first" } : { path: r.from, ok: true, error: null },
          );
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
