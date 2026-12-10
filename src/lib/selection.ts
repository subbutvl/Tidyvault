import type { DuplicateGroup, FileEntry, RemoveRequest } from "../types";

/** Paths marked for removal. */
export type Marked = ReadonlySet<string>;

export type KeepRule = "newest" | "oldest" | "shortestPath" | "longestPath" | "preferredFolder";

export const KEEP_RULES: { id: KeepRule; label: string }[] = [
  { id: "newest", label: "Keep newest (modified)" },
  { id: "oldest", label: "Keep oldest (modified)" },
  { id: "shortestPath", label: "Keep shortest path" },
  { id: "longestPath", label: "Keep longest path" },
  { id: "preferredFolder", label: "Keep the one in a preferred folder" },
];

const normalize = (p: string) => p.replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();

/** True if `path` is inside `folder` (case-insensitive, Windows or POSIX separators). */
export function isInFolder(path: string, folder: string): boolean {
  const f = normalize(folder);
  return f.length > 0 && normalize(path).startsWith(f + "\\");
}

function compareForKeep(rule: KeepRule, a: FileEntry, b: FileEntry, preferred: string): number {
  // Returns < 0 if `a` is the better file to keep.
  const mod = (f: FileEntry) => f.modified ?? 0;
  const byPath = a.path.length - b.path.length || a.path.localeCompare(b.path);
  switch (rule) {
    case "newest":
      return mod(b) - mod(a) || byPath;
    case "oldest":
      return mod(a) - mod(b) || byPath;
    case "shortestPath":
      return byPath;
    case "longestPath":
      return b.path.length - a.path.length || a.path.localeCompare(b.path);
    case "preferredFolder": {
      const pa = isInFolder(a.path, preferred) ? 0 : 1;
      const pb = isInFolder(b.path, preferred) ? 0 : 1;
      return pa - pb || byPath;
    }
  }
}

/** The file a rule would keep in a group. */
export function pickKeeper(group: DuplicateGroup, rule: KeepRule, preferred = ""): FileEntry {
  return [...group.files].sort((a, b) => compareForKeep(rule, a, b, preferred))[0];
}

/**
 * Mark every file except the keeper in each group. Hard links to the keeper are left
 * unmarked, since removing them frees no space.
 */
export function autoSelect(groups: DuplicateGroup[], rule: KeepRule, preferred = ""): Set<string> {
  const marked = new Set<string>();
  for (const g of groups) {
    const keeper = pickKeeper(g, rule, preferred);
    for (const f of g.files) {
      if (f.path === keeper.path) continue;
      if (keeper.fileId && f.fileId === keeper.fileId) continue;
      marked.add(f.path);
    }
  }
  return marked;
}

/** Toggle one file, refusing to mark the last unmarked copy in its group. */
export function toggleMark(marked: Marked, group: DuplicateGroup, path: string): Set<string> | null {
  const next = new Set(marked);
  if (next.has(path)) {
    next.delete(path);
    return next;
  }
  const remaining = group.files.filter((f) => f.path !== path && !next.has(f.path));
  if (remaining.length === 0) return null;
  next.add(path);
  return next;
}

/** Build safe removal requests: each marked file names an unmarked copy that stays. */
export function buildRemoveRequests(groups: DuplicateGroup[], marked: Marked): RemoveRequest[] {
  const out: RemoveRequest[] = [];
  for (const g of groups) {
    const kept = g.files.filter((f) => !marked.has(f.path));
    if (kept.length === 0) continue; // never remove every copy
    for (const f of g.files) {
      if (!marked.has(f.path)) continue;
      // Prefer a kept copy that is a different physical file, so the data really survives.
      const keep = kept.find((k) => !f.fileId || k.fileId !== f.fileId) ?? kept[0];
      out.push({ path: f.path, keepPath: keep.path, size: f.size, modified: f.modified, keepModified: keep.modified });
    }
  }
  return out;
}

/** Bytes that removing the marked files would free (hard links to kept data free nothing). */
export function reclaimableBytes(groups: DuplicateGroup[], marked: Marked): number {
  let total = 0;
  for (const g of groups) {
    const keptIds = new Set(g.files.filter((f) => !marked.has(f.path)).map((f) => f.fileId ?? f.path));
    if (keptIds.size === 0) continue;
    const removedIds = new Set(
      g.files.filter((f) => marked.has(f.path)).map((f) => f.fileId ?? f.path).filter((id) => !keptIds.has(id)),
    );
    total += removedIds.size * g.size;
  }
  return total;
}

/** Drop removed paths from results, and drop groups that no longer have duplicates. */
export function withoutPaths(groups: DuplicateGroup[], removed: ReadonlySet<string>): DuplicateGroup[] {
  const out: DuplicateGroup[] = [];
  for (const g of groups) {
    const files = g.files.filter((f) => !removed.has(f.path));
    if (files.length < 2) continue;
    const distinct = new Set(files.map((f) => f.fileId ?? f.path)).size;
    if (distinct < 2) continue;
    out.push({ ...g, files, wastedBytes: g.size * (distinct - 1) });
  }
  return out;
}

/** Volume part of a file id ("volume:index"). */
const volumeOf = (id: string | null) => (id ? id.split(":")[0] : null);

/**
 * Requests to replace marked files with hard links to a kept copy. A hard link needs the kept
 * copy on the same drive, so files without one are counted in `otherDrive` and left out.
 * Files that are already links to a kept copy are skipped silently.
 */
export function buildLinkRequests(
  groups: DuplicateGroup[],
  marked: Marked,
): { requests: RemoveRequest[]; otherDrive: number } {
  const requests: RemoveRequest[] = [];
  let otherDrive = 0;
  for (const g of groups) {
    const kept = g.files.filter((f) => !marked.has(f.path));
    if (kept.length === 0) continue;
    for (const f of g.files) {
      if (!marked.has(f.path)) continue;
      if (f.fileId && kept.some((k) => k.fileId === f.fileId)) continue;
      const keep = kept.find((k) => k.fileId && f.fileId && volumeOf(k.fileId) === volumeOf(f.fileId));
      if (!keep) {
        otherDrive++;
        continue;
      }
      requests.push({ path: f.path, keepPath: keep.path, size: f.size, modified: f.modified, keepModified: keep.modified });
    }
  }
  return { requests, otherDrive };
}

/** Update results after linking: linked paths now share the kept copy's file id. */
export function applyLinks(groups: DuplicateGroup[], links: { path: string; keepPath: string }[]): DuplicateGroup[] {
  const target = new Map(links.map((l) => [l.path, l.keepPath]));
  const out: DuplicateGroup[] = [];
  for (const g of groups) {
    const idOf = new Map(g.files.map((f) => [f.path, f.fileId]));
    const files = g.files.map((f) => {
      const keep = target.get(f.path);
      return keep && idOf.has(keep) ? { ...f, fileId: idOf.get(keep) ?? f.fileId } : f;
    });
    const distinct = new Set(files.map((f) => f.fileId ?? f.path)).size;
    if (distinct < 2) continue;
    out.push({ ...g, files, wastedBytes: g.size * (distinct - 1) });
  }
  return out;
}
