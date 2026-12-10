import type { RemoveRequest, SimilarGroup, SimilarOptions } from "../types";

export const SIMILAR_KINDS: { id: string; label: string; hint: string }[] = [
  { id: "ebooks", label: "Ebooks", hint: "same title and author in another format (PDF, EPUB, MOBI…)" },
  { id: "comics", label: "Comics", hint: "same series and issue (CBR, CBZ…), or the same cover" },
  { id: "video", label: "Movies & TV", hint: "same title and year, or the same episode, in another quality" },
  { id: "audio", label: "Audiobooks", hint: "the same title as one M4B or a folder of chapters (MP3…), discs included" },
  { id: "images", label: "Images", hint: "the same picture at another size or quality (JPG, PNG, WEBP…)" },
];

export const PICTURE_MATCH: { value: number; label: string }[] = [
  { value: 3, label: "Close: only resized or re-saved copies" },
  { value: 6, label: "Normal" },
  { value: 10, label: "Loose: also lightly edited copies (more to check)" },
];

export interface SimilarSettings {
  roots: string[];
  recursive: boolean;
  kinds: string[];
  includeHidden: boolean;
  threads: number;
  compareCovers: boolean;
  pictureDistance: number;
  matchTurned: boolean;
  comparePages: boolean;
}

export const DEFAULT_SIMILAR: SimilarSettings = {
  roots: [],
  recursive: true,
  kinds: SIMILAR_KINDS.map((k) => k.id),
  includeHidden: false,
  threads: 2,
  compareCovers: true,
  pictureDistance: 6,
  matchTurned: true,
  comparePages: true,
};

export function toSimilarOptions(s: SimilarSettings): SimilarOptions {
  return {
    roots: s.roots,
    recursive: s.recursive,
    categories: s.kinds,
    includeHidden: s.includeHidden,
    threads: s.threads,
    compareCovers: s.compareCovers,
    pictureDistance: s.pictureDistance,
    matchTurned: s.matchTurned,
    comparePages: s.comparePages,
  };
}

/** The file kept in each group: the user's choice, else the suggested one. */
export function keptPath(group: SimilarGroup, keep: Map<number, string>): string {
  const chosen = keep.get(group.id);
  if (chosen && group.files.some((f) => f.path === chosen)) return chosen;
  return group.files[group.suggestedKeep]?.path ?? group.files[0].path;
}

/** Recycle requests for ticked files. The kept file of a group is never included. */
export function buildSimilarRequests(
  groups: SimilarGroup[],
  keep: Map<number, string>,
  ticked: Set<string>,
): RemoveRequest[] {
  const out: RemoveRequest[] = [];
  const seen = new Set<string>();
  // A file kept in one set is never removed through another.
  const keptAnywhere = new Set(groups.map((g) => keptPath(g, keep)));
  for (const g of groups) {
    const keepPath = keptPath(g, keep);
    const kept = g.files.find((f) => f.path === keepPath)!;
    for (const f of g.files) {
      if (keptAnywhere.has(f.path) || !ticked.has(f.path) || seen.has(f.path)) continue;
      seen.add(f.path);
      out.push({
        path: f.path,
        keepPath,
        size: f.size,
        modified: f.modified,
        keepModified: kept.modified,
        keepSize: kept.size,
        ...(f.folder ? { folder: true } : {}),
      });
    }
  }
  return out;
}

export function tickedBytes(groups: SimilarGroup[], keep: Map<number, string>, ticked: Set<string>): number {
  return buildSimilarRequests(groups, keep, ticked).reduce((s, r) => s + r.size, 0);
}

/** Drop removed files; groups left with one file disappear. */
export function withoutSimilarPaths(groups: SimilarGroup[], removed: Set<string>): SimilarGroup[] {
  const out: SimilarGroup[] = [];
  for (const g of groups) {
    const suggested = g.files[g.suggestedKeep]?.path;
    const files = g.files.filter((f) => !removed.has(f.path));
    if (files.length < 2) continue;
    const idx = Math.max(0, files.findIndex((f) => f.path === suggested));
    const total = files.reduce((s, f) => s + f.size, 0);
    out.push({ ...g, files, suggestedKeep: idx, totalBytes: total, extraBytes: total - files[idx].size });
  }
  return out;
}

export function filterSimilar(groups: SimilarGroup[], kind: string, query: string): SimilarGroup[] {
  const q = query.trim().toLowerCase();
  return groups.filter(
    (g) =>
      (kind === "all" || g.category === kind) &&
      (!q || g.label.toLowerCase().includes(q) || g.files.some((f) => f.path.toLowerCase().includes(q))),
  );
}
