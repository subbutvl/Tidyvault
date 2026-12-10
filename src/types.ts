// Mirrors the Rust types in crates/tidyvault-core/src/model.rs (serialized as camelCase).

export interface ScanOptions {
  roots: string[];
  recursive: boolean;
  extensions: string[];
  minSize: number;
  includeHidden: boolean;
  threads: number;
  includeLibrary: boolean;
}

export type Phase = "walking" | "indexing" | "partialHash" | "fullHash" | "grouping" | "done";

export interface Progress {
  phase: Phase;
  filesFound: number;
  done: number;
  total: number;
  bytesDone: number;
  bytesTotal: number;
  currentPath: string | null;
}

export interface FileEntry {
  path: string;
  size: number;
  modified: number | null;
  created: number | null;
  fromLibrary: boolean;
  fileId: string | null;
}

export interface DuplicateGroup {
  id: number;
  hash: string;
  size: number;
  files: FileEntry[];
  wastedBytes: number;
}

export interface ScanResult {
  groups: DuplicateGroup[];
  filesScanned: number;
  bytesScanned: number;
  libraryFilesCompared: number;
  duplicateFiles: number;
  wastedBytes: number;
  filesHashed: number;
  bytesHashed: number;
  cacheHits: number;
  cancelled: boolean;
  elapsedMs: number;
  errors: string[];
  errorCount: number;
}

export interface ExtensionGroup {
  id: string;
  label: string;
  extensions: string[];
}

export interface RemoveRequest {
  path: string;
  keepPath: string;
  size: number;
  modified: number | null;
  keepModified: number | null;
  keepSize?: number | null;
  /** `path` is a folder (a multi-file audiobook) removed as a whole. */
  folder?: boolean;
}

export interface ActionOutcome {
  path: string;
  ok: boolean;
  error: string | null;
}

export interface CacheStats {
  files: number;
  totalBytes: number;
  hashedFiles: number;
}

export type ActionKind = "recycle" | "hardlink" | "move";

export interface HistoryItem {
  id: number;
  ts: number;
  kind: ActionKind;
  path: string;
  otherPath: string | null;
  size: number;
  undone: boolean;
}

export interface HistoryBatch {
  batchId: number;
  ts: number;
  items: HistoryItem[];
}

export type PlanStatus = "move" | "inPlace" | "noRule" | "alreadyThere";

export interface FileMeta {
  title: string | null;
  author: string | null;
  series: string | null;
  number: string | null;
  year: number | null;
  source: "tags" | "name";
  durationMs?: number | null;
}

export interface PlannedMove {
  from: string;
  to: string;
  size: number;
  modified: number | null;
  category: string;
  meta: FileMeta;
  status: PlanStatus;
  renamed: boolean;
  /** Subtitle, .nfo or cover file: the file it goes with. */
  sidecarOf?: string | null;
}

export interface OrganizeOptions {
  roots: string[];
  recursive: boolean;
  extensions: string[];
  includeHidden: boolean;
  targetRoot: string;
  templates: Record<string, string>;
  threads: number;
  moveSidecars: boolean;
}

export interface OrganizePlan {
  moves: PlannedMove[];
  filesFound: number;
  cancelled: boolean;
  elapsedMs: number;
  errors: string[];
  errorCount: number;
}

export interface MoveRequest {
  from: string;
  to: string;
  size: number;
  modified: number | null;
  /** A sidecar's file: it only moves if that file moved. */
  with: string | null;
}

export interface ApplyProgress {
  done: number;
  total: number;
  currentPath: string;
}

export interface SimilarOptions {
  roots: string[];
  recursive: boolean;
  categories: string[];
  includeHidden: boolean;
  threads: number;
  /** Also compare the covers of comics (CBZ) that no title matched. */
  compareCovers: boolean;
  /** How many of 64 fingerprint bits two pictures may differ in. */
  pictureDistance: number;
  /** Also match turned or mirrored copies of a picture. */
  matchTurned: boolean;
  /** Also compare a few inner pages of comics nothing else matched (other covers). */
  comparePages: boolean;
}

export interface SimilarFile {
  path: string;
  size: number;
  modified: number | null;
  format: string;
  title: string | null;
  author: string | null;
  year: number | null;
  quality: string | null;
  fromTags: boolean;
  fileId: string | null;
  durationMs?: number | null;
  width?: number | null;
  height?: number | null;
  /** `path` is a folder of audiobook chapters, taken as one copy. */
  folder?: boolean;
  fileCount?: number | null;
}

export interface SimilarGroup {
  id: number;
  category: string;
  label: string;
  reason: string;
  files: SimilarFile[];
  suggestedKeep: number;
  totalBytes: number;
  extraBytes: number;
  /** Titles are close but not identical (a typo, or another word order). */
  fuzzy?: boolean;
  /** Matched by how the pictures or comic covers look, not by title. */
  visual?: boolean;
}

export interface SimilarResult {
  groups: SimilarGroup[];
  filesScanned: number;
  cancelled: boolean;
  elapsedMs: number;
  errors: string[];
  errorCount: number;
  /** Sets left out because they were marked "not a match" earlier. */
  hiddenSets?: number;
}
