// Organize settings, rule presets, and helpers for the preview list (tested in organize.test.ts).
import type { ExtensionGroup, MoveRequest, OrganizeOptions, OrganizePlan, PlannedMove } from "../types";

export interface RuleSetting {
  enabled: boolean;
  template: string;
}

export interface OrganizeCategory {
  id: string;
  label: string;
  presets: string[];
}

/** Categories in the order shown. `other` covers every extension not in a built-in group. */
export const ORGANIZE_CATEGORIES: OrganizeCategory[] = [
  {
    id: "ebooks",
    label: "Ebooks",
    presets: ["Ebooks/{author}/{title}", "Ebooks/{initial}/{author}/{title}", "Ebooks/{author}/{series} {number} - {title}"],
  },
  {
    id: "comics",
    label: "Comics",
    presets: ["Comics/{series}/{series} {number}", "Comics/{series} ({year})/{series} {number}"],
  },
  {
    id: "audio",
    label: "Audio & audiobooks",
    presets: ["Audiobooks/{author}/{title}/{name}", "Audiobooks/{author}/{title}", "Music/{author}/{title}/{name}"],
  },
  {
    id: "video",
    label: "Movies & video",
    presets: ["Movies/{title} ({year})/{title} ({year})", "Movies/{year}/{title}", "Movies/{initial}/{title} ({year})"],
  },
  { id: "images", label: "Images", presets: ["Images/{modifiedYear}/{modifiedMonth}/{name}"] },
  { id: "archives", label: "Archives", presets: ["Archives/{name}"] },
  { id: "other", label: "Everything else", presets: ["Other/{ext}/{name}"] },
];

export const PLACEHOLDER_HELP: [string, string][] = [
  ["{author}", "author / writer / artist"],
  ["{title}", "title (album for audio; file name if unknown)"],
  ["{series}", "series (comics, some ebooks)"],
  ["{number}", "issue or volume number"],
  ["{year}", "year published or released"],
  ["{initial}", "first letter of author (or title)"],
  ["{name}", "original file name"],
  ["{ext}", "extension, e.g. epub"],
  ["{category}", "Ebooks, Comics, Audio, Video…"],
  ["{modifiedYear}", "year the file was last changed"],
  ["{modifiedMonth}", "month the file was last changed (01–12)"],
  ["{parent}", "name of the folder the file is in now"],
  ["{series|Standalone}", "fallback: the first value that isn't empty, e.g. {series|{parent}}"],
];

export interface OrganizeSettings {
  roots: string[];
  recursive: boolean;
  targetRoot: string;
  rules: Record<string, RuleSetting>;
  includeHidden: boolean;
  threads: number;
  removeEmpty: boolean;
  moveSidecars: boolean;
}

const DEFAULT_ON = new Set(["ebooks", "comics", "audio", "video"]);

export const DEFAULT_ORGANIZE: OrganizeSettings = {
  roots: [],
  recursive: true,
  targetRoot: "",
  rules: Object.fromEntries(
    ORGANIZE_CATEGORIES.map((c) => [c.id, { enabled: DEFAULT_ON.has(c.id), template: c.presets[0] }]),
  ),
  includeHidden: false,
  threads: 2,
  removeEmpty: true,
  moveSidecars: true,
};

/** Fill in categories missing from older saved settings. */
export function withDefaults(s: OrganizeSettings): OrganizeSettings {
  return { ...DEFAULT_ORGANIZE, ...s, rules: { ...DEFAULT_ORGANIZE.rules, ...s.rules } };
}

export function enabledRules(s: OrganizeSettings): Record<string, string> {
  const out: Record<string, string> = {};
  for (const c of ORGANIZE_CATEGORIES) {
    const r = s.rules[c.id];
    if (r?.enabled && r.template.trim()) out[c.id] = r.template.trim();
  }
  return out;
}

export function toOrganizeOptions(s: OrganizeSettings, groups: ExtensionGroup[]): OrganizeOptions {
  const templates = enabledRules(s);
  // Only walk the file types that have a rule (all files when "Everything else" is on).
  const extensions = templates.other
    ? []
    : groups.filter((g) => g.id in templates).flatMap((g) => g.extensions);
  return {
    roots: s.roots,
    recursive: s.recursive,
    extensions,
    includeHidden: s.includeHidden,
    targetRoot: s.targetRoot || s.roots[0] || "",
    templates,
    threads: s.threads,
    moveSidecars: s.moveSidecars,
  };
}

/** Path shown relative to `root` when it is inside it (case-insensitive, either slash). */
export function relativeTo(path: string, root: string): string {
  if (!root) return path;
  const norm = (p: string) => p.replace(/\//g, "\\").toLowerCase();
  const r = norm(root).replace(/\\+$/, "");
  const p = norm(path);
  return p.startsWith(r + "\\") ? path.slice(r.length + 1) : path;
}

export interface PlanSummary {
  move: number;
  moveBytes: number;
  inPlace: number;
  noRule: number;
  alreadyThere: number;
  sidecars: number;
  renamed: number;
  fromTags: number;
}

export function summarizePlan(plan: OrganizePlan): PlanSummary {
  const s: PlanSummary = { move: 0, moveBytes: 0, inPlace: 0, noRule: 0, alreadyThere: 0, sidecars: 0, renamed: 0, fromTags: 0 };
  for (const m of plan.moves) {
    if (m.status === "move") {
      s.move++;
      s.moveBytes += m.size;
      if (m.renamed) s.renamed++;
      if (m.sidecarOf) s.sidecars++;
      if (m.meta.source === "tags") s.fromTags++;
    } else if (m.status === "inPlace") s.inPlace++;
    else if (m.status === "alreadyThere") s.alreadyThere++;
    else s.noRule++;
  }
  return s;
}

export type PlanFilter = "move" | "renamed" | "all";

export function filterPlan(moves: PlannedMove[], filter: PlanFilter, query: string): PlannedMove[] {
  const q = query.trim().toLowerCase();
  return moves.filter((m) => {
    if (filter === "move" && m.status !== "move") return false;
    if (filter === "renamed" && !(m.status === "move" && m.renamed)) return false;
    return !q || m.from.toLowerCase().includes(q) || m.to.toLowerCase().includes(q);
  });
}

/** Tick or untick a row. A file's subtitles and covers follow it. */
export function toggleMove(moves: PlannedMove[], selected: Set<string>, path: string): Set<string> {
  const next = new Set(selected);
  const on = !next.has(path);
  const apply = (p: string) => (on ? next.add(p) : next.delete(p));
  apply(path);
  for (const m of moves) if (m.sidecarOf === path && m.status === "move") apply(m.from);
  return next;
}

/** Requests for the ticked rows that are still planned to move. A sidecar only moves with
 * its file, so it is left out when its file is unticked. */
export function buildMoveRequests(moves: PlannedMove[], selected: Set<string>): MoveRequest[] {
  return moves
    .filter((m) => m.status === "move" && selected.has(m.from) && (!m.sidecarOf || selected.has(m.sidecarOf)))
    .map((m) => ({ from: m.from, to: m.to, size: m.size, modified: m.modified, with: m.sidecarOf ?? null }));
}

/** After applying: moved rows become "in place" at their new path. */
export function applyMoved(plan: OrganizePlan, moved: Map<string, string>): OrganizePlan {
  return {
    ...plan,
    moves: plan.moves.map((m) =>
      moved.has(m.from) ? { ...m, from: moved.get(m.from)!, status: "inPlace" as const, renamed: false } : m,
    ),
  };
}
