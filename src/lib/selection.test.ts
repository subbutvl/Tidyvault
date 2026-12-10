import { describe, expect, it } from "vitest";
import type { DuplicateGroup, FileEntry } from "../types";
import {
  applyLinks,
  autoSelect,
  buildLinkRequests,
  buildRemoveRequests,
  isInFolder,
  pickKeeper,
  reclaimableBytes,
  toggleMark,
  withoutPaths,
} from "./selection";

const file = (path: string, modified: number, fileId: string | null = null): FileEntry => ({
  path,
  size: 100,
  modified,
  created: null,
  fromLibrary: false,
  fileId: fileId ?? path,
});

const group = (...files: FileEntry[]): DuplicateGroup => ({
  id: 0,
  hash: "h",
  size: 100,
  files,
  wastedBytes: 100 * (files.length - 1),
});

const g = group(
  file("D:\\Books\\Sorted\\Dune.epub", 300),
  file("D:\\Downloads\\Dune (1).epub", 500),
  file("E:\\Old\\Backup\\2019\\Dune.epub", 100),
);

describe("pickKeeper", () => {
  it("applies each rule", () => {
    expect(pickKeeper(g, "newest").path).toBe("D:\\Downloads\\Dune (1).epub");
    expect(pickKeeper(g, "oldest").path).toBe("E:\\Old\\Backup\\2019\\Dune.epub");
    expect(pickKeeper(g, "shortestPath").path).toBe("D:\\Books\\Sorted\\Dune.epub");
    expect(pickKeeper(g, "longestPath").path).toBe("E:\\Old\\Backup\\2019\\Dune.epub");
    expect(pickKeeper(g, "preferredFolder", "e:/old").path).toBe("E:\\Old\\Backup\\2019\\Dune.epub");
  });

  it("falls back to shortest path when nothing is in the preferred folder", () => {
    expect(pickKeeper(g, "preferredFolder", "Z:\\Nope").path).toBe("D:\\Books\\Sorted\\Dune.epub");
  });
});

describe("isInFolder", () => {
  it("matches whole folder names only", () => {
    expect(isInFolder("D:\\Books\\a.pdf", "D:\\Books\\")).toBe(true);
    expect(isInFolder("D:\\Bookshelf\\a.pdf", "D:\\Books")).toBe(false);
    expect(isInFolder("D:\\Books\\a.pdf", "")).toBe(false);
  });
});

describe("autoSelect", () => {
  it("marks everything except the keeper", () => {
    const m = autoSelect([g], "newest");
    expect([...m].sort()).toEqual(["D:\\Books\\Sorted\\Dune.epub", "E:\\Old\\Backup\\2019\\Dune.epub"]);
  });

  it("leaves hard links to the keeper alone", () => {
    const hg = group(file("C:\\a.pdf", 2, "X"), file("C:\\b.pdf", 1, "X"), file("C:\\c.pdf", 1, "Y"));
    expect([...autoSelect([hg], "newest")]).toEqual(["C:\\c.pdf"]);
  });
});

describe("toggleMark", () => {
  it("refuses to mark the last copy", () => {
    let m: Set<string> | null = new Set(["D:\\Books\\Sorted\\Dune.epub"]);
    m = toggleMark(m, g, "D:\\Downloads\\Dune (1).epub");
    expect(m?.size).toBe(2);
    expect(toggleMark(m!, g, "E:\\Old\\Backup\\2019\\Dune.epub")).toBeNull();
    expect(toggleMark(m!, g, "D:\\Downloads\\Dune (1).epub")?.size).toBe(1);
  });
});

describe("buildRemoveRequests", () => {
  it("pairs each removal with a surviving copy and never removes all copies", () => {
    const reqs = buildRemoveRequests([g], new Set(["D:\\Books\\Sorted\\Dune.epub"]));
    expect(reqs).toEqual([
      { path: "D:\\Books\\Sorted\\Dune.epub", keepPath: "D:\\Downloads\\Dune (1).epub", size: 100, modified: 300, keepModified: 500 },
    ]);
    const all = new Set(g.files.map((f) => f.path));
    expect(buildRemoveRequests([g], all)).toEqual([]);
  });

  it("prefers a physically different file as the kept copy", () => {
    const hg = group(file("C:\\a.pdf", 1, "X"), file("C:\\b.pdf", 1, "X"), file("C:\\c.pdf", 1, "Y"));
    const reqs = buildRemoveRequests([hg], new Set(["C:\\a.pdf"]));
    expect(reqs[0].keepPath).toBe("C:\\c.pdf");
  });
});

describe("reclaimableBytes / withoutPaths", () => {
  it("counts only data that really goes away", () => {
    const hg = group(file("C:\\a.pdf", 1, "X"), file("C:\\b.pdf", 1, "X"), file("C:\\c.pdf", 1, "Y"));
    expect(reclaimableBytes([hg], new Set(["C:\\b.pdf"]))).toBe(0);
    expect(reclaimableBytes([hg], new Set(["C:\\c.pdf"]))).toBe(100);
    expect(reclaimableBytes([hg], new Set(["C:\\a.pdf", "C:\\b.pdf"]))).toBe(100);
  });

  it("drops groups that are no longer duplicates", () => {
    expect(withoutPaths([g], new Set(["D:\\Books\\Sorted\\Dune.epub"]))[0].files).toHaveLength(2);
    expect(withoutPaths([g], new Set(["D:\\Books\\Sorted\\Dune.epub", "D:\\Downloads\\Dune (1).epub"]))).toEqual([]);
  });
});

describe("buildLinkRequests / applyLinks", () => {
  const lg = group(
    file("D:\\a.pdf", 3, "D1:1"),
    file("D:\\b.pdf", 2, "D1:2"),
    file("E:\\c.pdf", 1, "E9:7"),
    file("D:\\d.pdf", 1, "D1:1"),
  );

  it("links only to a kept copy on the same drive", () => {
    const { requests, otherDrive } = buildLinkRequests([lg], new Set(["D:\\b.pdf", "E:\\c.pdf", "D:\\d.pdf"]));
    expect(requests.map((r) => [r.path, r.keepPath])).toEqual([["D:\\b.pdf", "D:\\a.pdf"]]);
    expect(otherDrive).toBe(1);
  });

  it("drops sets that become fully linked", () => {
    const after = applyLinks([lg], [{ path: "D:\\b.pdf", keepPath: "D:\\a.pdf" }]);
    expect(after).toHaveLength(1);
    expect(after[0].wastedBytes).toBe(100);
    const two = group(file("D:\\a.pdf", 1, "D1:1"), file("D:\\b.pdf", 1, "D1:2"));
    expect(applyLinks([two], [{ path: "D:\\b.pdf", keepPath: "D:\\a.pdf" }])).toEqual([]);
  });
});
