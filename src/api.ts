import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  ActionOutcome,
  CacheStats,
  ExtensionGroup,
  HistoryBatch,
  MoveRequest,
  OrganizeOptions,
  PlannedMove,
  Progress,
  RemoveRequest,
  ScanOptions,
  ScanResult,
} from "./types";

export const api = {
  extensionGroups: () => invoke<ExtensionGroup[]>("extension_groups"),
  startScan: (options: ScanOptions) => invoke<ScanResult>("start_scan", { options }),
  cancelScan: () => invoke<void>("cancel_scan"),
  recycleFiles: (requests: RemoveRequest[]) => invoke<ActionOutcome[]>("recycle_files", { requests }),
  linkFiles: (requests: RemoveRequest[]) => invoke<ActionOutcome[]>("link_files", { requests }),
  planOrganize: (options: OrganizeOptions) => invoke<PlannedMove[]>("plan_organize", { options }),
  applyMoves: (requests: MoveRequest[], cleanupRoots: string[]) =>
    invoke<ActionOutcome[]>("apply_moves", { requests, cleanupRoots }),
  onOrganizeProgress: (cb: (p: { done: number; total: number }) => void): Promise<UnlistenFn> =>
    listen<{ done: number; total: number }>("organize-progress", (e) => cb(e.payload)),
  listHistory: (limit = 50) => invoke<HistoryBatch[]>("list_history", { limit }),
  undoBatch: (batchId: number) => invoke<ActionOutcome[]>("undo_batch", { batchId }),
  revealInExplorer: (path: string) => invoke<void>("reveal_in_explorer", { path }),
  openFile: (path: string) => invoke<void>("open_file", { path }),
  cacheStats: () => invoke<CacheStats>("cache_stats"),
  clearCache: () => invoke<void>("clear_cache"),
  onProgress: (cb: (p: Progress) => void): Promise<UnlistenFn> =>
    listen<Progress>("scan-progress", (e) => cb(e.payload)),
};
