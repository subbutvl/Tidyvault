import { ask } from "@tauri-apps/plugin-dialog";
import { useEffect, useState } from "react";
import { api } from "../api";
import { formatBytes, formatDate, plural } from "../lib/format";
import type { HistoryBatch } from "../types";

const KIND_LABEL = {
  recycle: "Moved to Recycle Bin",
  hardlink: "Replaced with hard links",
  move: "Organized (moved)",
} as const;

export function HistoryView({ onBack }: { onBack: () => void }) {
  const [batches, setBatches] = useState<HistoryBatch[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState<number | null>(null);

  const load = () =>
    api
      .listHistory()
      .then(setBatches)
      .catch((e) => setError(String(e)));
  useEffect(() => {
    load();
  }, []);

  async function undo(b: HistoryBatch) {
    const pending = b.items.filter((i) => !i.undone).length;
    const ok = await ask(`Undo ${plural(pending, "change")} from ${formatDate(b.ts)}?`, {
      title: "Tidyvault",
      kind: "warning",
    });
    if (!ok) return;
    setBusy(b.batchId);
    try {
      const out = await api.undoBatch(b.batchId);
      const failed = out.filter((o) => !o.ok);
      setNotice(
        `Undid ${plural(out.length - failed.length, "change")}.` +
          (failed.length
            ? ` ${failed.length} could not be undone: ${failed
                .slice(0, 3)
                .map((f) => `${f.path} (${f.error})`)
                .join("; ")}`
            : "") +
          " Run a new scan to see the files again in the results.",
      );
      await load();
    } catch (e) {
      setNotice(`Undo failed: ${e}`);
    } finally {
      setBusy(null);
    }
  }

  return (
    <div className="history">
      <div className="row">
        <button onClick={onBack}>← Back</button>
        <h2 style={{ margin: 0 }}>History &amp; undo</h2>
      </div>
      <p className="hint">Every change Tidyvault makes is listed here, newest first. Undo puts the files back.</p>
      {error && <div className="error-box">{error}</div>}
      {notice && <div className="notice">{notice}</div>}
      {batches && batches.length === 0 && <div className="card empty">Nothing has been changed yet.</div>}
      {batches?.map((b) => {
        const kinds = [...new Set(b.items.map((i) => i.kind))];
        const pending = b.items.filter((i) => !i.undone).length;
        const bytes = b.items.reduce((s, i) => s + i.size, 0);
        return (
          <details key={b.batchId} className="card batch">
            <summary>
              <span>
                <strong>{kinds.map((k) => KIND_LABEL[k]).join(", ")}</strong> · {plural(b.items.length, "file")} ·{" "}
                {formatBytes(bytes)}
                <span className="hint"> · {formatDate(b.ts)}</span>
                {pending === 0 && <span className="tag keep">undone</span>}
                {pending > 0 && pending < b.items.length && (
                  <span className="tag lib">{b.items.length - pending} undone</span>
                )}
              </span>
              {pending > 0 && (
                <button
                  disabled={busy !== null}
                  onClick={(e) => {
                    e.preventDefault();
                    undo(b);
                  }}
                >
                  {busy === b.batchId ? "Undoing…" : "Undo"}
                </button>
              )}
            </summary>
            <ul className="mono small">
              {b.items.map((i) => (
                <li key={i.id} className={i.undone ? "undone" : ""}>
                  {i.path}
                  {i.otherPath &&
                    (i.kind === "move" ? (
                      <span className="hint"> → {i.otherPath}</span>
                    ) : (
                      <span className="hint"> (kept: {i.otherPath})</span>
                    ))}
                </li>
              ))}
            </ul>
          </details>
        );
      })}
    </div>
  );
}
