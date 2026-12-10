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

export interface OrganizeOptions {
  roots: string[];
  recursive: boolean;
  includeHidden: boolean;
  destination: string;
  /** Template per type group id (ebooks, comics, audio, video, images, archives, other). */
  templates: Record<string, string>;
}

export type MoveStatus = "ready" | "alreadyThere" | "duplicate" | "error";

export interface PlannedMove {
  from: string;
  to: string;
  size: number;
  modified: number | null;
  status: MoveStatus;
  note: string | null;
}

export interface MoveRequest {
  from: string;
  to: string;
  size: number;
  modified: number | null;
}
