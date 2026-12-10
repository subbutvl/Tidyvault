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
  SimilarFile,
  SimilarResult,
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
    row("D:\\Downloads\\Arrival.2016.1080p.BluRay.x264.en.srt", "Movies\\Arrival (2016)\\Arrival (2016) (2).en.srt", "other", meta({}, "name"), { size: 90_000, sidecarOf: "D:\\Downloads\\Arrival.2016.1080p.BluRay.x264.mkv" }),
    row("D:\\Downloads\\Arrival.2016.1080p.BluRay.x264.nfo", "Movies\\Arrival (2016)\\Arrival (2016) (2).nfo", "other", meta({}, "name"), { size: 4_000, sidecarOf: "D:\\Downloads\\Arrival.2016.1080p.BluRay.x264.mkv" }),
    row("D:\\Downloads\\Saga 012 (2013) (Digital).cbr", "Comics\\Saga\\Saga 012.cbr", "comics", meta({ series: "Saga", number: "012", year: 2013 }, "name")),
    row("D:\\Downloads\\old\\Saga Vol. 01.cbz", "Comics\\Saga\\Saga Vol 01.cbz", "comics", meta({ series: "Saga", number: "Vol 01", author: "Brian K. Vaughan" })),
    row("D:\\Downloads\\Dune\\Dune - Part 01.mp3", "Audiobooks\\Frank Herbert\\Dune\\Dune - Part 01.mp3", "audio", meta({ title: "Dune", author: "Frank Herbert", year: 2007 })),
    row(`${root}\\Ebooks\\Ted Chiang\\Exhalation.epub`, null, "ebooks", meta({ title: "Exhalation", author: "Ted Chiang" }), { status: "inPlace" }),
    row("D:\\Downloads\\Saga 001.cbz", "Comics\\Saga\\Saga 001.cbz", "comics", meta({ series: "Saga", number: "001" }, "name"), { status: "alreadyThere" }),
    row("D:\\Downloads\\readme.txt", null, "other", meta({}, "name")),
  ];
  return { moves, filesFound: moves.length, cancelled: false, elapsedMs: 2_300, errors: [], errorCount: 0 };
}

function mockSimilar(): SimilarResult {
  const sf = (path: string, sizeMb: number, ageDays: number, extra: Partial<SimilarFile> = {}): SimilarFile => ({
    path,
    size: sizeMb * MB,
    modified: now - ageDays * DAY,
    format: path.split(".").pop()!.toUpperCase(),
    title: null,
    author: null,
    year: null,
    quality: null,
    fromTags: false,
    fileId: path,
    ...extra,
  });
  const group = (id: number, category: string, label: string, reason: string, files: SimilarFile[], keep: number) => {
    const total = files.reduce((n, x) => n + x.size, 0);
    return { id, category, label, reason, files, suggestedKeep: keep, totalBytes: total, extraBytes: total - files[keep].size };
  };
  const groups = [
    group(0, "video", "Arrival (2016)", "same title and year, same length", [
      sf("D:\\Movies\\Arrival (2016)\\Arrival.2016.2160p.UHD.BluRay.Remux.mkv", 52_000, 300, { title: "Arrival", year: 2016, quality: "2160p Remux", durationMs: 6_984_000 }),
      sf("E:\\Old Movies\\Arrival.2016.1080p.BluRay.x264.mkv", 9_800, 900, { title: "Arrival", year: 2016, quality: "1080p BluRay", durationMs: 6_979_000 }),
      sf("E:\\Downloads\\Arrival (2016) [720p] WEB-DL.mp4", 1_400, 1200, { title: "Arrival", year: 2016, quality: "720p WEB-DL", durationMs: 6_981_000 }),
    ], 0),
    group(1, "video", "Severance · S1E2", "same title", [
      sf("D:\\TV\\Severance\\Severance.S01E02.1080p.WEB-DL.mkv", 2_100, 200, { title: "Severance", quality: "1080p WEB-DL" }),
      sf("E:\\Downloads\\Severance 1x02 Half Loop 720p.mp4", 900, 220, { title: "Severance", quality: "720p" }),
    ], 0),
    group(2, "ebooks", "Dune Messiah · Frank Herbert", "same title and author", [
      sf("D:\\Ebooks\\Frank Herbert\\Dune Messiah.epub", 0.6, 400, { title: "Dune Messiah", author: "Frank Herbert", year: 1969, fromTags: true }),
      sf("D:\\Downloads\\Frank Herbert - Dune Messiah (1969).pdf", 14, 30, { title: "Dune Messiah", author: "Frank Herbert", year: 1969 }),
      sf("E:\\Kindle\\Herbert, Frank - Dune Messiah.mobi", 1.1, 2000, { title: "Dune Messiah", author: "Herbert, Frank" }),
    ], 0),
    group(3, "comics", "Saga #12", "same series and issue", [
      sf("D:\\Comics\\Saga\\Saga 012 (2013) (Digital).cbz", 48, 500, { title: "Saga" }),
      sf("D:\\Downloads\\Saga #12.cbr", 41, 40, { title: "Saga" }),
    ], 0),
    group(4, "audio", "Children of Dune · Frank Herbert", "same title and author", [
      sf("D:\\Audiobooks\\Frank Herbert\\Children of Dune.m4b", 610, 100, { title: "Children of Dune", author: "Frank Herbert", fromTags: true }),
      sf("E:\\Backup\\Frank Herbert - Children of Dune.m4b", 480, 1500, { title: "Children of Dune", author: "Frank Herbert" }),
      sf("F:\\Old rips\\Children of Dune (MP3)", 720, 2500, { title: "Children of Dune", author: "Frank Herbert", format: "MP3", folder: true, fileCount: 42, fromTags: true }),
    ], 0),
    { ...group(5, "ebooks", "The Shawshank Redemption · Stephen King", "similar title and author", [
      sf("D:\\Ebooks\\Stephen King\\The Shawshank Redemption.epub", 0.4, 300, { title: "The Shawshank Redemption", author: "Stephen King", fromTags: true }),
      sf("E:\\Old\\Stephen King - Shawshank Redemtion.pdf", 3.2, 2400, { title: "Shawshank Redemtion", author: "Stephen King" }),
    ], 0), fuzzy: true },
    { ...group(6, "images", "IMG_2041", "same picture, other size", [
      sf("D:\\Photos\\2019\\IMG_2041.jpg", 6.2, 2000, { title: "IMG_2041", quality: "4032 × 3024", width: 4032, height: 3024 }),
      sf("E:\\Phone backup\\IMG_2041 (1).jpg", 0.9, 1500, { title: "IMG_2041 (1)", quality: "1600 × 1200", width: 1600, height: 1200 }),
      sf("E:\\Shared\\beach.png", 3.1, 900, { title: "beach", quality: "1600 × 1200", width: 1600, height: 1200 }),
    ], 0), visual: true },
    { ...group(7, "comics", "Paper Girls #1", "covers look alike", [
      sf("D:\\Comics\\Paper Girls\\Paper Girls 001 (2015).cbz", 52, 700, { title: "Paper Girls", width: 1988, height: 3056 }),
      sf("E:\\Downloads\\pg_upload_final.cbz", 38, 60, { title: "pg_upload_final", width: 1325, height: 2037 }),
    ], 0), visual: true, fuzzy: true },
    { ...group(8, "comics", "Monstress #1", "same inside pages, other cover", [
      sf("D:\\Comics\\Monstress\\Monstress 001 (2015).cbr", 61, 800, { title: "Monstress", width: 1988, height: 3056 }),
      sf("E:\\Downloads\\monstress_01_variant_cvr.cbz", 58, 90, { title: "monstress_01_variant_cvr", width: 1988, height: 3056 }),
    ], 0), visual: true, fuzzy: true },
  ];
  return {
    groups: groups.slice(mockDismissed),
    filesScanned: 18_432,
    cancelled: false,
    elapsedMs: 41_000,
    errors: [],
    errorCount: 0,
    hiddenSets: Math.min(mockDismissed, groups.length),
  };
}

let mockDismissed = 0;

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
        case "find_similar": {
          for (const phase of ["walking", "indexing", "grouping"] as const) {
            for (let i = 1; i <= 4; i++) {
              await emit("similar-progress", {
                phase,
                filesFound: 18_432,
                done: i * 4000,
                total: phase === "indexing" ? 18_432 : 0,
                bytesDone: 0,
                bytesTotal: 0,
                currentPath: "D:\\Ebooks\\Frank Herbert\\Dune Messiah.epub",
              } satisfies Progress);
              await new Promise((r) => setTimeout(r, 100));
            }
          }
          return mockSimilar();
        }
        case "dismiss_similar":
          mockDismissed += 1;
          return null;
        case "clear_dismissed": {
          const n = mockDismissed;
          mockDismissed = 0;
          return n;
        }
        case "recycle_similar_files": {
          const requests = (args as { requests: RemoveRequest[] }).requests;
          logBatch("recycle", requests);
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
