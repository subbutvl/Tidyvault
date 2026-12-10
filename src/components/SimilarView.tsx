import { convertFileSrc } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { useEffect, useMemo, useState } from "react";
import { api } from "../api";
import { formatBytes, formatDate, formatDuration, plural, splitPath } from "../lib/format";
import {
  buildSimilarRequests,
  DEFAULT_SIMILAR,
  filterSimilar,
  keptPath,
  PICTURE_MATCH,
  SIMILAR_KINDS,
  toSimilarOptions,
  withoutSimilarPaths,
  type SimilarSettings,
} from "../lib/similar";
import type { Progress, RemoveRequest, SimilarFile, SimilarGroup, SimilarResult } from "../types";

type Stage = "setup" | "searching" | "results";
const PAGE = 50;

const THREAD_CHOICES = [
  { value: 1, label: "Spinning hard disk / USB drive" },
  { value: 2, label: "Hard disk" },
  { value: 4, label: "SSD" },
  { value: 8, label: "Fast NVMe SSD" },
];

function load(): SimilarSettings {
  try {
    const raw = localStorage.getItem("tidyvault.similar");
    if (!raw) return DEFAULT_SIMILAR;
    const saved = JSON.parse(raw);
    // Settings saved before images could be matched: offer the new kind too.
    if (saved.pictureDistance === undefined && Array.isArray(saved.kinds)) saved.kinds = [...saved.kinds, "images"];
    return { ...DEFAULT_SIMILAR, ...saved };
  } catch {
    return DEFAULT_SIMILAR;
  }
}

function details(f: SimilarFile): string {
  const parts = [
    f.title && `Title: ${f.title}`,
    f.author && `Author: ${f.author}`,
    f.year && `Year: ${f.year}`,
    f.quality && `${f.width ? "Size" : "Quality"}: ${f.quality}`,
    f.durationMs && `Length: ${formatDuration(f.durationMs)}`,
  ].filter(Boolean);
  return `${parts.join("\n")}\n(${f.fromTags ? "read from the file's own information" : "guessed from the file name"})`;
}

export function SimilarView({ onBack, onOpenHistory }: { onBack: () => void; onOpenHistory: () => void }) {
  const [s, setS] = useState<SimilarSettings>(load);
  const [stage, setStage] = useState<Stage>("setup");
  const [progress, setProgress] = useState<Progress | null>(null);
  const [cancelling, setCancelling] = useState(false);
  const [result, setResult] = useState<SimilarResult | null>(null);
  const [groups, setGroups] = useState<SimilarGroup[]>([]);
  const [keep, setKeep] = useState<Map<number, string>>(new Map());
  const [ticked, setTicked] = useState<Set<string>>(new Set());
  const [kind, setKind] = useState("all");
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [confirming, setConfirming] = useState<RemoveRequest[] | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => localStorage.setItem("tidyvault.similar", JSON.stringify(s)), [s]);
  useEffect(() => {
    const un = api.onSimilarProgress(setProgress);
    return () => {
      un.then((f) => f());
    };
  }, []);

  const set = (patch: Partial<SimilarSettings>) => setS((x) => ({ ...x, ...patch }));
  const visible = useMemo(() => filterSimilar(groups, kind, query), [groups, kind, query]);
  const pages = Math.max(1, Math.ceil(visible.length / PAGE));
  const current = Math.min(page, pages - 1);
  const shown = visible.slice(current * PAGE, (current + 1) * PAGE);
  const requests = useMemo(() => buildSimilarRequests(groups, keep, ticked), [groups, keep, ticked]);
  const requestBytes = requests.reduce((n, r) => n + r.size, 0);
  const extra = groups.reduce((n, g) => n + g.extraBytes, 0);

  async function addFolders() {
    const picked = await open({ directory: true, multiple: true, title: "Choose folders to search" });
    if (!picked) return;
    const list = Array.isArray(picked) ? picked : [picked];
    set({ roots: [...new Set([...s.roots, ...list])] });
  }

  async function search() {
    setError(null);
    setNotice(null);
    setProgress(null);
    setCancelling(false);
    setStage("searching");
    try {
      const r = await api.findSimilar(toSimilarOptions(s));
      setResult(r);
      setGroups(r.groups);
      setKeep(new Map());
      setTicked(new Set());
      setPage(0);
      setStage("results");
    } catch (e) {
      setError(String(e));
      setStage("setup");
    }
  }

  function toggle(path: string) {
    setTicked((t) => {
      const next = new Set(t);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
  }

  function chooseKeep(g: SimilarGroup, path: string) {
    setKeep((k) => new Map(k).set(g.id, path));
    setTicked((t) => {
      if (!t.has(path)) return t;
      const next = new Set(t);
      next.delete(path);
      return next;
    });
  }

  function tickOthers(g: SimilarGroup, on: boolean) {
    const kept = keptPath(g, keep);
    setTicked((t) => {
      const next = new Set(t);
      for (const f of g.files) if (f.path !== kept) on ? next.add(f.path) : next.delete(f.path);
      return next;
    });
  }

  async function notAMatch(g: SimilarGroup) {
    try {
      await api.dismissSimilar(g.files.map((f) => f.path));
      setGroups((gs) => gs.filter((x) => x.id !== g.id));
      const gone = new Set(g.files.map((f) => f.path));
      setTicked((t) => new Set([...t].filter((p) => !gone.has(p))));
      setResult((r) => (r ? { ...r, hiddenSets: (r.hiddenSets ?? 0) + 1 } : r));
      setNotice(`"${g.label}" is hidden and won't be shown again unless another copy turns up.`);
    } catch (e) {
      setNotice(`Could not hide the set: ${e}`);
    }
  }

  async function showHiddenAgain() {
    try {
      await api.clearDismissed();
      await search();
    } catch (e) {
      setNotice(`Could not show hidden sets: ${e}`);
    }
  }

  async function recycle(reqs: RemoveRequest[]) {
    setBusy(true);
    try {
      const outcomes = await api.recycleSimilar(reqs);
      const ok = new Set(outcomes.filter((o) => o.ok).map((o) => o.path));
      const failed = outcomes.filter((o) => !o.ok);
      const freed = reqs.filter((r) => ok.has(r.path)).reduce((n, r) => n + r.size, 0);
      setGroups((gs) => withoutSimilarPaths(gs, ok));
      setTicked((t) => new Set([...t].filter((p) => !ok.has(p))));
      const shownFail = failed
        .slice(0, 3)
        .map((f) => `${f.path} (${f.error})`)
        .join("; ");
      setNotice(
        `Moved ${plural(ok.size, "file")} (${formatBytes(freed)}) to the Recycle Bin.` +
          (failed.length ? ` ${failed.length} skipped: ${shownFail}${failed.length > 3 ? " …" : ""}` : ""),
      );
    } catch (e) {
      setNotice(`Could not change files: ${e}`);
    } finally {
      setBusy(false);
      setConfirming(null);
    }
  }

  // ---- Setup ---------------------------------------------------------------------------
  if (stage === "setup") {
    return (
      <div className="setup">
        <div className="row">
          <button onClick={onBack}>← Back</button>
          <h2 style={{ margin: 0 }}>Similar files</h2>
        </div>
        <p className="hint">
          Finds files that are probably the same book, comic, movie, audiobook or picture but not exact copies: the
          same book as PDF and EPUB, the same movie in 720p and 1080p, or the same photo saved smaller. Books, movies
          and audiobooks are matched by their own information and name; pictures and comic covers by how they look.
          Matches are suggestions: nothing is ticked for you, and you choose what to keep. Exact copies are found
          faster and more surely in Find duplicates.
        </p>

        <section className="card">
          <h2>1. Folders</h2>
          <ul className="roots">
            {s.roots.length === 0 && <li className="empty">No folders yet</li>}
            {s.roots.map((r) => (
              <li key={r}>
                <span className="mono">{r}</span>
                <button className="link" onClick={() => set({ roots: s.roots.filter((x) => x !== r) })}>
                  Remove
                </button>
              </li>
            ))}
          </ul>
          <div className="row">
            <button onClick={addFolders}>Add folder…</button>
            <label className="check">
              <input type="checkbox" checked={s.recursive} onChange={(e) => set({ recursive: e.target.checked })} />
              Include subfolders
            </label>
          </div>
          <p className="hint">Add every folder that may hold copies, for example the whole Ebooks drive.</p>
        </section>

        <section className="card">
          <h2>2. What to look for</h2>
          <div className="type-grid">
            {SIMILAR_KINDS.map((k) => (
              <label key={k.id} className="check type">
                <input
                  type="checkbox"
                  checked={s.kinds.includes(k.id)}
                  onChange={(e) =>
                    set({ kinds: e.target.checked ? [...s.kinds, k.id] : s.kinds.filter((x) => x !== k.id) })
                  }
                />
                <span>
                  {k.label}
                  <small>{k.hint}</small>
                </span>
              </label>
            ))}
          </div>
          <div className="options">
            <label className="field">
              Drive type
              <select value={s.threads} onChange={(e) => set({ threads: Number(e.target.value) })}>
                {THREAD_CHOICES.map((t) => (
                  <option key={t.value} value={t.value}>
                    {t.label}
                  </option>
                ))}
              </select>
            </label>
            <label className="check">
              <input type="checkbox" checked={s.includeHidden} onChange={(e) => set({ includeHidden: e.target.checked })} />
              Include hidden and system files
            </label>
          </div>
          <div className="options">
            <label className="field" title="How close two pictures must look to be shown as the same">
              Picture match
              <select
                value={s.pictureDistance}
                disabled={!s.kinds.includes("images") && !(s.kinds.includes("comics") && s.compareCovers)}
                onChange={(e) => set({ pictureDistance: Number(e.target.value) })}
              >
                {PICTURE_MATCH.map((m) => (
                  <option key={m.value} value={m.value}>
                    {m.label}
                  </option>
                ))}
              </select>
            </label>
            <label className="check" title="For example a photo saved sideways, or a scan flipped left to right">
              <input
                type="checkbox"
                checked={s.matchTurned}
                disabled={!s.kinds.includes("images")}
                onChange={(e) => set({ matchTurned: e.target.checked })}
              />
              Also match turned or mirrored pictures
            </label>
            <label className="check" title="Finds the same comic under a name that says nothing (CBZ, CBR, CB7, CBT)">
              <input
                type="checkbox"
                checked={s.compareCovers}
                disabled={!s.kinds.includes("comics")}
                onChange={(e) => set({ compareCovers: e.target.checked })}
              />
              Also compare comic covers
            </label>
            <label className="check" title="Finds the same comic under another cover, such as a variant cover or a rescan">
              <input
                type="checkbox"
                checked={s.comparePages}
                disabled={!s.kinds.includes("comics")}
                onChange={(e) => set({ comparePages: e.target.checked })}
              />
              Also compare a few inside pages of comics
            </label>
          </div>
          <p className="hint">
            Pictures are compared by a small fingerprint of how they look, kept for next time. Photos are turned
            upright as the camera recorded. Heavily cropped copies are not found. HEIC and RAW photos are skipped.
          </p>
        </section>

        {error && <div className="error-box">{error}</div>}
        <div className="row start-row">
          <button className="primary big" disabled={s.roots.length === 0 || s.kinds.length === 0} onClick={search}>
            Find similar files
          </button>
          <span className="hint">Only reads files; nothing changes until you confirm.</span>
          {result && (
            <button className="link" onClick={() => setStage("results")}>
              Back to last results
            </button>
          )}
        </div>
      </div>
    );
  }

  // ---- Searching -----------------------------------------------------------------------
  if (stage === "searching") {
    const p = progress;
    const reading = p?.phase === "indexing" && p.total > 0;
    return (
      <div className="progress-view card">
        <h2>{!p || p.phase === "walking" ? "Looking for files" : reading ? "Reading titles and pictures" : "Matching"}</h2>
        <div className={`bar ${reading ? "" : "indeterminate"}`}>
          <div style={{ width: reading ? `${((p!.done / p!.total) * 100).toFixed(1)}%` : undefined }} />
        </div>
        <div className="progress-stats">
          <span>{(p?.filesFound ?? 0).toLocaleString()} files found</span>
          {reading && (
            <span>
              {p!.done.toLocaleString()} / {p!.total.toLocaleString()} read
            </span>
          )}
        </div>
        <div className="current mono" title={p?.currentPath ?? ""}>
          {p?.currentPath ?? " "}
        </div>
        <button
          disabled={cancelling}
          onClick={() => {
            setCancelling(true);
            api.cancelScan();
          }}
        >
          {cancelling ? "Stopping…" : "Stop"}
        </button>
      </div>
    );
  }

  // ---- Results -------------------------------------------------------------------------
  const r = result!;
  return (
    <div className="results similar">
      <div className="summary card">
        <div>
          <strong>{plural(groups.length, "set")}</strong> of similar files
          {groups.length > 0 && <> · up to {formatBytes(extra)} in extra copies</>}
          <span className="hint">
            {" "}
            · {r.filesScanned.toLocaleString()} files looked at · {formatDuration(r.elapsedMs)}
          </span>
        </div>
        <div className="row tight">
          <button onClick={() => setStage("setup")}>New search</button>
          <button onClick={onOpenHistory}>History &amp; undo</button>
        </div>
      </div>
      {r.cancelled && <div className="warn-box">Stopped early: only part of the files were looked at.</div>}
      {r.errorCount > 0 && (
        <div className="warn-box" title={r.errors.join("\n")}>
          {plural(r.errorCount, "file")} could not be read.
        </div>
      )}
      {notice && <div className="notice">{notice}</div>}
      {(r.hiddenSets ?? 0) > 0 && (
        <div className="hint hidden-sets">
          {plural(r.hiddenSets!, "set")} marked "not a match" {r.hiddenSets === 1 ? "is" : "are"} hidden.{" "}
          <button className="link" title='Forgets every "not a match" choice and searches again' onClick={showHiddenAgain}>
            Show them again
          </button>
        </div>
      )}
      <div className="toolbar card">
        <label className="field inline">
          Show
          <select
            value={kind}
            onChange={(e) => {
              setKind(e.target.value);
              setPage(0);
            }}
          >
            <option value="all">Everything</option>
            {SIMILAR_KINDS.map((k) => (
              <option key={k.id} value={k.id}>
                {k.label}
              </option>
            ))}
          </select>
        </label>
        <input
          type="search"
          placeholder="Filter by title or path…"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setPage(0);
          }}
        />
        <span className="spacer" />
        <span className="hint">Pick the copy to keep, then tick the ones to remove.</span>
      </div>

      <div className="groups">
        {shown.length === 0 && (
          <div className="empty">
            {groups.length === 0 ? "No similar files found in these folders." : "Nothing matches the filter."}
          </div>
        )}
        {shown.map((g) => {
          const kept = keptPath(g, keep);
          const others = g.files.filter((f) => f.path !== kept);
          const allTicked = others.every((f) => ticked.has(f.path));
          return (
            <section key={g.id} className="group card">
              <header>
                <strong>{g.label}</strong>
                <span
                  className={`tag ${g.fuzzy ? "link" : "lib"}`}
                  title={
                    g.fuzzy
                      ? g.visual
                        ? "The pictures differ a little; open them before removing anything."
                        : "The names differ a little; check before removing anything."
                      : undefined
                  }
                >
                  {g.reason}
                </span>
                <span className="hint">
                  {plural(g.files.length, "file")} · {formatBytes(g.extraBytes)} besides the suggested copy
                </span>
                <span className="spacer" />
                <button
                  className="link"
                  title="These are different files: hide this set now and in later searches"
                  onClick={() => notAMatch(g)}
                >
                  Not a match
                </button>
                <button className="link" onClick={() => tickOthers(g, !allTicked)}>
                  {allTicked ? "Untick all" : "Tick all but kept"}
                </button>
              </header>
              <table>
                <thead>
                  <tr>
                    <th title="Move to Recycle Bin">Remove</th>
                    <th>Name</th>
                    <th>Folder</th>
                    <th>Format</th>
                    <th>Size · modified</th>
                    <th />
                  </tr>
                </thead>
                <tbody>
                  {g.files.map((f, i) => {
                    const { dir, name } = splitPath(f.path);
                    const isKept = f.path === kept;
                    const isTicked = !isKept && ticked.has(f.path);
                    return (
                      <tr key={f.path} className={isTicked ? "marked" : ""} onClick={() => !isKept && toggle(f.path)}>
                        <td onClick={(e) => e.stopPropagation()}>
                          {isKept ? (
                            <span className="tag keep">keep</span>
                          ) : (
                            <input type="checkbox" checked={isTicked} onChange={() => toggle(f.path)} />
                          )}
                        </td>
                        <td className="name" title={details(f)}>
                          {g.category === "images" && (
                            <img
                              className="thumb"
                              src={convertFileSrc(f.path)}
                              alt=""
                              loading="lazy"
                              onError={(e) => (e.currentTarget.style.visibility = "hidden")}
                            />
                          )}
                          {f.folder && <span title="A folder of chapters, taken as one copy">📁 </span>}
                          {name}
                          {f.folder && (
                            <span className="hint"> · folder of {plural(f.fileCount ?? 0, "file")}</span>
                          )}
                          {i === g.suggestedKeep && <span className="tag keep">suggested</span>}
                        </td>
                        <td className="mono small hint" title={dir}>
                          {dir}
                        </td>
                        <td>
                          {f.format}
                          {f.quality && <span className="hint"> · {f.quality}</span>}
                          {f.durationMs ? <span className="hint"> · {formatDuration(f.durationMs)}</span> : null}
                        </td>
                        <td className="date">
                          {formatBytes(f.size)} · {formatDate(f.modified)}
                        </td>
                        <td onClick={(e) => e.stopPropagation()}>
                          {!isKept && (
                            <button className="icon" title="Keep this one instead" onClick={() => chooseKeep(g, f.path)}>
                              ★
                            </button>
                          )}
                          <button className="icon" title="Open" onClick={() => api.openFile(f.path)}>
                            ▶
                          </button>
                          <button className="icon" title="Show in Explorer" onClick={() => api.revealInExplorer(f.path)}>
                            ↗
                          </button>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </section>
          );
        })}
        {pages > 1 && (
          <div className="pager">
            <button disabled={current === 0} onClick={() => setPage(current - 1)}>
              Previous
            </button>
            <span>
              Page {current + 1} of {pages}
            </span>
            <button disabled={current >= pages - 1} onClick={() => setPage(current + 1)}>
              Next
            </button>
          </div>
        )}
      </div>

      <div className="action-bar">
        <span>
          <strong>{plural(requests.length, "file")}</strong> ticked · {formatBytes(requestBytes)}
        </span>
        <div className="row tight">
          <button disabled={ticked.size === 0} onClick={() => setTicked(new Set())}>
            Untick all
          </button>
          <button className="danger" disabled={requests.length === 0} onClick={() => setConfirming(requests)}>
            Move to Recycle Bin…
          </button>
        </div>
      </div>

      {confirming && (
        <div className="modal-backdrop">
          <div className="modal card">
            <h2>Move {plural(confirming.length, "file")} to the Recycle Bin?</h2>
            <p>
              These are not exact copies: each one is matched to the copy you keep by its title or by how it looks. This
              frees about{" "}
              <strong>{formatBytes(confirming.reduce((n, x) => n + x.size, 0))}</strong>. The copy marked "keep" in
              each set stays, and you can undo this from <strong>History &amp; undo</strong>.
            </p>
            {confirming.some((x) => x.folder) && (
              <p>
                Folders go whole, with everything directly in them (chapters, cover, notes). A folder is skipped if
                its contents changed since the search or it now holds other folders.
              </p>
            )}
            <ul className="mono small confirm-list">
              {confirming.slice(0, 8).map((x) => (
                <li key={x.path}>
                  {x.path}
                  {x.folder ? " (folder)" : ""}
                </li>
              ))}
              {confirming.length > 8 && <li>… and {(confirming.length - 8).toLocaleString()} more</li>}
            </ul>
            <p className="hint">Files on network drives, and files changed since the search, are skipped.</p>
            <div className="row end">
              <button disabled={busy} onClick={() => setConfirming(null)}>
                Cancel
              </button>
              <button className="danger" disabled={busy} onClick={() => recycle(confirming)}>
                {busy ? "Working…" : "Move to Recycle Bin"}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
