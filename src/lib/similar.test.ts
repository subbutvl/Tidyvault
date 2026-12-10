import { describe, expect, it } from "vitest";
import type { SimilarFile, SimilarGroup } from "../types";
import {
  DEFAULT_SIMILAR,
  buildSimilarRequests,
  filterSimilar,
  keptPath,
  tickedBytes,
  toSimilarOptions,
  withoutSimilarPaths,
} from "./similar";

const f = (path: string, size: number, extra: Partial<SimilarFile> = {}): SimilarFile => ({
  path,
  size,
  modified: size * 10,
  format: path.split(".").pop()!.toUpperCase(),
  title: null,
  author: null,
  year: null,
  quality: null,
  fromTags: false,
  fileId: null,
  ...extra,
});

const groups: SimilarGroup[] = [
  {
    id: 0,
    category: "video",
    label: "Arrival (2016)",
    reason: "same title and year",
    files: [f("D:\\M\\Arrival 1080p.mkv", 900), f("D:\\M\\Arrival 720p.mp4", 400), f("E:\\Arrival.avi", 300)],
    suggestedKeep: 0,
    totalBytes: 1600,
    extraBytes: 700,
  },
  {
    id: 1,
    category: "ebooks",
    label: "Dune Messiah · Frank Herbert",
    reason: "same title and author",
    files: [f("D:\\B\\Dune Messiah.pdf", 300), f("D:\\B\\Dune Messiah.epub", 100)],
    suggestedKeep: 1,
    totalBytes: 400,
    extraBytes: 300,
  },
];

describe("similar files", () => {
  it("keeps the suggested file unless the user picks another", () => {
    expect(keptPath(groups[1], new Map())).toBe("D:\\B\\Dune Messiah.epub");
    expect(keptPath(groups[1], new Map([[1, "D:\\B\\Dune Messiah.pdf"]]))).toBe("D:\\B\\Dune Messiah.pdf");
    expect(keptPath(groups[1], new Map([[1, "D:\\gone.pdf"]]))).toBe("D:\\B\\Dune Messiah.epub");
  });

  it("never removes the kept file", () => {
    const ticked = new Set(["D:\\B\\Dune Messiah.pdf", "D:\\B\\Dune Messiah.epub", "E:\\Arrival.avi"]);
    const reqs = buildSimilarRequests(groups, new Map(), ticked);
    expect(reqs.map((r) => r.path)).toEqual(["E:\\Arrival.avi", "D:\\B\\Dune Messiah.pdf"]);
    expect(reqs[1]).toEqual({
      path: "D:\\B\\Dune Messiah.pdf",
      keepPath: "D:\\B\\Dune Messiah.epub",
      size: 300,
      modified: 3000,
      keepModified: 1000,
      keepSize: 100,
    });
    expect(tickedBytes(groups, new Map(), ticked)).toBe(600);
    // Keeping the PDF instead: the ticked EPUB goes, the PDF stays.
    const swapped = buildSimilarRequests(groups, new Map([[1, "D:\\B\\Dune Messiah.pdf"]]), ticked);
    expect(swapped.map((r) => r.path)).toEqual(["E:\\Arrival.avi", "D:\\B\\Dune Messiah.epub"]);
  });

  it("never removes a file kept in another set", () => {
    const cover: SimilarGroup = {
      id: 2,
      category: "comics",
      label: "Saga",
      reason: "same cover",
      files: [f("D:\\B\\Dune Messiah.epub", 100), f("D:\\C\\scan.cbz", 50)],
      suggestedKeep: 1,
      totalBytes: 150,
      extraBytes: 100,
      visual: true,
    };
    const reqs = buildSimilarRequests([groups[1], cover], new Map(), new Set(["D:\\B\\Dune Messiah.epub"]));
    expect(reqs).toEqual([]);
  });

  it("marks folders of audiobook chapters in removal requests", () => {
    const book: SimilarGroup = {
      id: 3,
      category: "audio",
      label: "Dune · Frank Herbert",
      reason: "same title and author",
      files: [f("D:\\A\\Dune.m4b", 300), f("E:\\Old\\Dune", 400, { folder: true, fileCount: 12, format: "MP3" })],
      suggestedKeep: 0,
      totalBytes: 700,
      extraBytes: 400,
    };
    const [req] = buildSimilarRequests([book], new Map(), new Set(["E:\\Old\\Dune"]));
    expect(req).toMatchObject({ path: "E:\\Old\\Dune", keepPath: "D:\\A\\Dune.m4b", folder: true, keepSize: 300 });
    const [plain] = buildSimilarRequests(groups, new Map(), new Set(["E:\\Arrival.avi"]));
    expect(plain.folder).toBeUndefined();
  });

  it("drops removed files and groups left alone", () => {
    const next = withoutSimilarPaths(groups, new Set(["E:\\Arrival.avi", "D:\\B\\Dune Messiah.pdf"]));
    expect(next).toHaveLength(1);
    expect(next[0].files).toHaveLength(2);
    expect(next[0].extraBytes).toBe(400);
    const keepGone = withoutSimilarPaths(groups, new Set(["D:\\M\\Arrival 1080p.mkv"]));
    expect(keepGone[0].suggestedKeep).toBe(0);
    expect(keepGone[0].files[0].path).toBe("D:\\M\\Arrival 720p.mp4");
  });

  it("filters by kind and text", () => {
    expect(filterSimilar(groups, "ebooks", "")).toHaveLength(1);
    expect(filterSimilar(groups, "all", "arrival")).toHaveLength(1);
    expect(filterSimilar(groups, "all", "E:\\")).toHaveLength(1);
    expect(filterSimilar(groups, "all", "")).toHaveLength(2);
  });
});

describe("toSimilarOptions", () => {
  it("passes the inner-page setting through, on by default", () => {
    expect(toSimilarOptions(DEFAULT_SIMILAR).comparePages).toBe(true);
    expect(toSimilarOptions({ ...DEFAULT_SIMILAR, comparePages: false }).comparePages).toBe(false);
  });
});
