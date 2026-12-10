import { describe, expect, it } from "vitest";
import type { OrganizePlan, PlannedMove } from "../types";
import {
  applyMoved,
  buildMoveRequests,
  DEFAULT_ORGANIZE,
  filterPlan,
  relativeTo,
  summarizePlan,
  toggleMove,
  toOrganizeOptions,
  withDefaults,
} from "./organize";

const groups = [
  { id: "ebooks", label: "Ebooks", extensions: ["pdf", "epub"] },
  { id: "comics", label: "Comics", extensions: ["cbz"] },
  { id: "audio", label: "Audio", extensions: ["mp3"] },
  { id: "video", label: "Video", extensions: ["mkv"] },
  { id: "images", label: "Images", extensions: ["jpg"] },
];

function m(from: string, status: PlannedMove["status"], extra: Partial<PlannedMove> = {}): PlannedMove {
  return {
    from,
    to: status === "move" ? `D:\\Library\\${from.split("\\").pop()}` : from,
    size: 10,
    modified: 1,
    category: "ebooks",
    meta: { title: null, author: null, series: null, number: null, year: null, source: "name" },
    status,
    renamed: false,
    ...extra,
  };
}

const plan: OrganizePlan = {
  moves: [
    m("D:\\In\\a.epub", "move", { meta: { title: "A", author: "X", series: null, number: null, year: null, source: "tags" } }),
    m("D:\\In\\b.pdf", "move", { renamed: true }),
    m("D:\\Library\\c.epub", "inPlace"),
    m("D:\\In\\notes.txt", "noRule", { category: "other" }),
    m("D:\\In\\saga.cbz", "alreadyThere"),
  ],
  filesFound: 5,
  cancelled: false,
  elapsedMs: 5,
  errors: [],
  errorCount: 0,
};

describe("organize options", () => {
  it("walks only the types that have a rule and defaults the destination", () => {
    const s = { ...DEFAULT_ORGANIZE, roots: ["D:\\In"] };
    const o = toOrganizeOptions(s, groups);
    expect(o.targetRoot).toBe("D:\\In");
    expect(Object.keys(o.templates).sort()).toEqual(["audio", "comics", "ebooks", "video"]);
    expect(o.extensions).toEqual(["pdf", "epub", "cbz", "mp3", "mkv"]);
  });

  it("walks every file when Everything else has a rule", () => {
    const s = withDefaults({
      ...DEFAULT_ORGANIZE,
      roots: ["D:\\In"],
      targetRoot: "E:\\Lib",
      rules: { other: { enabled: true, template: "Other/{name}" } },
    });
    const o = toOrganizeOptions(s, groups);
    expect(o.extensions).toEqual([]);
    expect(o.targetRoot).toBe("E:\\Lib");
    expect(o.templates.other).toBe("Other/{name}");
    expect(o.templates.ebooks).toBe("Ebooks/{author}/{title}");
  });

  it("drops disabled and blank rules", () => {
    const s = withDefaults({
      ...DEFAULT_ORGANIZE,
      rules: { ebooks: { enabled: false, template: "x" }, video: { enabled: true, template: "  " } },
    });
    const o = toOrganizeOptions(s, groups);
    expect(o.templates.ebooks).toBeUndefined();
    expect(o.templates.video).toBeUndefined();
  });
});

describe("plan helpers", () => {
  it("summarizes", () => {
    expect(summarizePlan(plan)).toEqual({ move: 2, moveBytes: 20, inPlace: 1, noRule: 1, alreadyThere: 1, sidecars: 0, renamed: 1, fromTags: 1 });
  });

  it("filters", () => {
    expect(filterPlan(plan.moves, "move", "").length).toBe(2);
    expect(filterPlan(plan.moves, "renamed", "").map((x) => x.from)).toEqual(["D:\\In\\b.pdf"]);
    expect(filterPlan(plan.moves, "all", "NOTES").length).toBe(1);
  });

  it("builds requests only for ticked moves", () => {
    const reqs = buildMoveRequests(plan.moves, new Set(["D:\\In\\a.epub", "D:\\Library\\c.epub"]));
    expect(reqs).toEqual([{ from: "D:\\In\\a.epub", to: "D:\\Library\\a.epub", size: 10, modified: 1, with: null }]);
  });

  it("moves subtitles and covers only with their file", () => {
    const moves = [
      m("D:\\In\\Arrival.mkv", "move", { category: "video" }),
      m("D:\\In\\Arrival.en.srt", "move", { category: "other", sidecarOf: "D:\\In\\Arrival.mkv" }),
      m("D:\\In\\poster.jpg", "move", { category: "images", sidecarOf: "D:\\In\\Arrival.mkv" }),
      m("D:\\In\\b.pdf", "move"),
    ];
    const all = new Set(moves.map((x) => x.from));
    expect(buildMoveRequests(moves, all)).toHaveLength(4);
    expect(buildMoveRequests(moves, all)[1].with).toBe("D:\\In\\Arrival.mkv");
    const off = toggleMove(moves, all, "D:\\In\\Arrival.mkv");
    expect([...off]).toEqual(["D:\\In\\b.pdf"]);
    const back = toggleMove(moves, off, "D:\\In\\Arrival.mkv");
    expect(back.size).toBe(4);
    // A subtitle can be left behind on its own…
    const noSubs = toggleMove(moves, back, "D:\\In\\Arrival.en.srt");
    expect(buildMoveRequests(moves, noSubs).map((r) => r.from)).not.toContain("D:\\In\\Arrival.en.srt");
    // …but never moves without its file.
    const onlySubs = new Set(["D:\\In\\Arrival.en.srt"]);
    expect(buildMoveRequests(moves, onlySubs)).toEqual([]);
    expect(summarizePlan({ ...plan, moves }).sidecars).toBe(2);
  });

  it("marks moved rows as in place at their new path", () => {
    const next = applyMoved(plan, new Map([["D:\\In\\a.epub", "D:\\Library\\a.epub"]]));
    expect(next.moves[0]).toMatchObject({ from: "D:\\Library\\a.epub", status: "inPlace" });
    expect(summarizePlan(next).move).toBe(1);
  });

  it("shows paths relative to the destination", () => {
    expect(relativeTo("D:\\Library\\Ebooks\\x.epub", "d:\\library\\")).toBe("Ebooks\\x.epub");
    expect(relativeTo("D:\\Libraryx\\y", "D:\\Library")).toBe("D:\\Libraryx\\y");
    expect(relativeTo("E:/a/b", "E:\\a")).toBe("b");
  });
});
