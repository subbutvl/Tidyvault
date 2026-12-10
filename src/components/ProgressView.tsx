import { formatBytes } from "../lib/format";
import type { Phase, Progress } from "../types";

const PHASE_LABEL: Record<Phase, string> = {
  walking: "Looking for files",
  indexing: "Checking remembered files",
  partialHash: "Quick check of same-size files",
  fullHash: "Comparing full contents",
  grouping: "Grouping results",
  done: "Done",
};

const STEPS: Phase[] = ["walking", "indexing", "partialHash", "fullHash", "grouping"];

export function ProgressView({ progress, onCancel, cancelling }: {
  progress: Progress | null;
  onCancel: () => void;
  cancelling: boolean;
}) {
  const p = progress;
  const useBytes = p?.phase === "fullHash" && p.bytesTotal > 0;
  const pct = !p
    ? 0
    : useBytes
      ? (p.bytesDone / p.bytesTotal) * 100
      : p.total > 0
        ? (p.done / p.total) * 100
        : 0;
  const indeterminate = !p || p.phase === "walking" || p.phase === "indexing" || p.phase === "grouping";

  return (
    <div className="progress-view card">
      <h2>{p ? PHASE_LABEL[p.phase] : "Starting…"}</h2>
      <ol className="steps">
        {STEPS.map((s) => {
          const cur = p ? STEPS.indexOf(p.phase) : 0;
          const idx = STEPS.indexOf(s);
          return (
            <li key={s} className={idx < cur ? "done" : idx === cur ? "active" : ""}>
              {PHASE_LABEL[s]}
            </li>
          );
        })}
      </ol>
      <div className={`bar ${indeterminate ? "indeterminate" : ""}`}>
        <div style={{ width: indeterminate ? undefined : `${Math.min(100, pct).toFixed(1)}%` }} />
      </div>
      <div className="progress-stats">
        <span>{(p?.filesFound ?? 0).toLocaleString()} matching files found</span>
        {p && p.total > 0 && (
          <span>
            {p.done.toLocaleString()} / {p.total.toLocaleString()} files
          </span>
        )}
        {useBytes && p && (
          <span>
            {formatBytes(p.bytesDone)} / {formatBytes(p.bytesTotal)} read
          </span>
        )}
      </div>
      <div className="current mono" title={p?.currentPath ?? ""}>
        {p?.currentPath ?? " "}
      </div>
      <button onClick={onCancel} disabled={cancelling}>
        {cancelling ? "Stopping…" : "Stop scan"}
      </button>
      <p className="hint">Stopping keeps everything hashed so far, so the next scan picks up where this one left off.</p>
    </div>
  );
}
