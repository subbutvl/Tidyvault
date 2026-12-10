import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  ActionOutcome,
  ApplyProgress,
  CacheStats,
  ExtensionGroup,
  HistoryBatch,
  MoveRequest,
  OrganizeOptions,
  OrganizePlan,
  Progress,
  RemoveRequest,
  ScanOptions,
  ScanResult,
  SimilarOptions,
  SimilarResult,
} from "./types";

export const api = {
  extensionGroups: () => invoke<ExtensionGroup[]>("extension_groups"),
  startScan: (options: ScanOptions) => invoke<ScanResult>("start_scan", { options }),
  cancelScan: () => invoke<void>("cancel_scan"),
  recycleFiles: (requests: RemoveRequest[]) => invoke<ActionOutcome[]>("recycle_files", { requests }),
  linkFiles: (requests: RemoveRequest[]) => invoke<ActionOutcome[]>("link_files", { requests }),
  planOrganize: (options: OrganizeOptions) => invoke<OrganizePlan>("plan_organize", { options }),
  applyOrganize: (requests: MoveRequest[], removeEmptyIn: string[]) =>
    invoke<ActionOutcome[]>("apply_organize", { requests, removeEmptyIn }),
  findSimilar: (options: SimilarOptions) => invoke<SimilarResult>("find_similar", { options }),
  recycleSimilar: (requests: RemoveRequest[]) => invoke<ActionOutcome[]>("recycle_similar_files", { requests }),
  dismissSimilar: (paths: string[]) => invoke<void>("dismiss_similar", { paths }),
  clearDismissed: () => invoke<number>("clear_dismissed"),
  listHistory: (limit = 50) => invoke<HistoryBatch[]>("list_history", { limit }),
  undoBatch: (batchId: number) => invoke<ActionOutcome[]>("undo_batch", { batchId }),
  revealInExplorer: (path: string) => invoke<void>("reveal_in_explorer", { path }),
  openFile: (path: string) => invoke<void>("open_file", { path }),
  cacheStats: () => invoke<CacheStats>("cache_stats"),
  clearCache: () => invoke<void>("clear_cache"),
  onProgress: (cb: (p: Progress) => void): Promise<UnlistenFn> =>
    listen<Progress>("scan-progress", (e) => cb(e.payload)),
  onOrganizeProgress: (cb: (p: Progress) => void): Promise<UnlistenFn> =>
    listen<Progress>("organize-progress", (e) => cb(e.payload)),
  onSimilarProgress: (cb: (p: Progress) => void): Promise<UnlistenFn> =>
    listen<Progress>("similar-progress", (e) => cb(e.payload)),
  onApplyProgress: (cb: (p: ApplyProgress) => void): Promise<UnlistenFn> =>
    listen<ApplyProgress>("organize-apply-progress", (e) => cb(e.payload)),
};
