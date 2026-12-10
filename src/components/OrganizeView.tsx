import { open } from "@tauri-apps/plugin-dialog";
import { useEffect, useMemo, useState } from "react";
import { api } from "../api";
import { formatBytes, formatDuration, plural, splitPath } from "../lib/format";
import {
  applyMoved,
  buildMoveRequests,
  DEFAULT_ORGANIZE,
  filterPlan,
  ORGANIZE_CATEGORIES,
  PLACEHOLDER_HELP,
  relativeTo,
  summarizePlan,
  toggleMove,
  toOrganizeOptions,
  withDefaults,
  type OrganizeSettings,
  type PlanFilter,
} from "../lib/organize";
import type { ApplyProgress, ExtensionGroup, OrganizePlan, PlannedMove, Progress } from "../types";

type Stage = "setup" | "planning" | "preview" | "applying";
const PAGE = 200;

const THREAD_CHOICES = [
  { value: 1, label: "Spinning hard disk / USB drive" },
  { value: 2, label: "Hard disk" },
  { value: 4, label: "SSD" },
  { value: 8, label: "Fast NVMe SSD" },
];

function load(): OrganizeSettings {
  try {
    const raw = localStorage.getItem("tidyvault.organize");
    return raw ? withDefaults(JSON.parse(raw)) : DEFAULT_ORGANIZE;
  } catch {
    return DEFAULT_ORGANIZE;
  }
}

function metaTitle(m: PlannedMove): string {
  const x = m.meta;
  const parts = [
    x.author && `Author: ${x.author}`,
    x.title && `Title: ${x.title}`,
    x.series && `Series: ${x.series}`,
    x.number && `Number: ${x.number}`,
    x.year && `Year: ${x.year}`,
  ].filter(Boolean);
  return `${parts.join("\n")}\n(${x.source === "tags" ? "read from the file's own information" : "guessed from the file name"})`;
}

export function OrganizeView({ groups, onBack, onOpenHistory }: {
  groups: ExtensionGroup[];
  onBack: () => void;
  onOpenHistory: () => void;
}) {
  const [s, setS] = useState<OrganizeSettings>(load);
  const [stage, setStage] = useState<Stage>("setup");
  const [progress, setProgress] = useState<Progress | null>(null);
  const [applyProgress, setApplyProgress] = useState<ApplyProgress | null>(null);
  const [cancelling, setCancelling] = useState(false);
  const [plan, setPlan] = useState<OrganizePlan | null>(null);
  const [planTarget, setPlanTarget] = useState("");
  const [planRoots, setPlanRoots] = useState<string[]>([]);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [filter, setFilter] = useState<PlanFilter>("move");
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [showHelp, setShowHelp] = useState(false);

  useEffect(() => localStorage.setItem("tidyvault.organize", JSON.stringify(s)), [s]);
  useEffect(() => {
    const a = api.onOrganizeProgress(setProgress);
    const b = api.onApplyProgress(setApplyProgress);
    return () => {
      a.then((f) => f());
      b.then((f) => f());
    };
  }, []);

  const set = (patch: Partial<OrganizeSettings>) => setS((x) => ({ ...x, ...patch }));
  const setRule = (id: string, patch: Partial<OrganizeSettings["rules"][string]>) =>
    setS((x) => ({ ...x, rules: { ...x.rules, [id]: { ...x.rules[id], ...patch } } }));

  const summary = useMemo(() => (plan ? summarizePlan(plan) : null), [plan]);
  const visible = useMemo(() => (plan ? filterPlan(plan.moves, filter, query) : []), [plan, filter, query]);
  const pages = Math.max(1, Math.ceil(visible.length / PAGE));
  const current = Math.min(page, pages - 1);
  const shown = visible.slice(current * PAGE, (current + 1) * PAGE);
  const requests = useMemo(() => (plan ? buildMoveRequests(plan.moves, selected) : []), [plan, selected]);
  const anyRule = ORGANIZE_CATEGORIES.some((c) => s.rules[c.id]?.enabled && s.rules[c.id].template.trim());
  const target = s.targetRoot || s.roots[0] || "";

  async function addFolders() {
    const picked = await open({ directory: true, multiple: true, title: "Choose folders to organize" });
    if (!picked) return;
    const list = Array.isArray(picked) ? picked : [picked];
    set({ roots: [...new Set([...s.roots, ...list])] });
  }

  async function chooseTarget() {
    const picked = await open({ directory: true, title: "Choose where the organized files go" });
    if (typeof picked === "string") set({ targetRoot: picked });
  }

  async function preview() {
    setError(null);
    setNotice(null);
    setProgress(null);
    setCancelling(false);
    setStage("planning");
    try {
      const opts = toOrganizeOptions(s, groups);
      const p = await api.planOrganize(opts);
      setPlan(p);
      setPlanTarget(opts.targetRoot);
      setPlanRoots(opts.roots);
      setSelected(new Set(p.moves.filter((m) => m.status === "move").map((m) => m.from)));
      setFilter("move");
      setQuery("");
      setPage(0);
      setStage("preview");
    } catch (e) {
      setError(String(e));
      setStage("setup");
    }
  }

  async function apply() {
    if (!plan) return;
    setConfirming(false);
    setApplyProgress(null);
    setStage("applying");
    try {
      const reqs = requests;
      const out = await api.applyOrganize(reqs, s.removeEmpty ? planRoots : []);
      const ok = new Set(out.filter((o) => o.ok).map((o) => o.path));
      const failed = out.filter((o) => !o.ok);
      const moved = new Map(reqs.filter((r) => ok.has(r.from)).map((r) => [r.from, r.to]));
      setPlan(applyMoved(plan, moved));
      setSelected((sel) => new Set([...sel].filter((p) => !ok.has(p))));
      const bytes = reqs.filter((r) => ok.has(r.from)).reduce((n, r) => n + r.size, 0);
      setNotice(
        `Moved ${plural(ok.size, "file")} (${formatBytes(bytes)}). You can undo this from History & undo.` +
          (failed.length
            ? ` ${failed.length} skipped: ${failed
                .slice(0, 3)
                .map((f) => `${f.path} (${f.error})`)
                .join("; ")}${failed.length > 3 ? " …" : ""}`
            : ""),
      );
    } catch (e) {
      setNotice(`Could not move files: ${e}`);
    } finally {
      setStage("preview");
    }
  }

  function toggle(path: string) {
    if (!plan) return;
    setSelected((sel) => toggleMove(plan.moves, sel, path));
  }

  function selectVisible(on: boolean) {
    setSelected((sel) => {
      const next = new Set(sel);
      for (const m of visible) if (m.status === "move") on ? next.add(m.from) : next.delete(m.from);
      return next;
    });
  }

  // ---- Setup ---------------------------------------------------------------------------
  if (stage === "setup") {
    return (
      <div className="setup organize">
        <div className="row">
          <button onClick={onBack}>← Back</button>
          <h2 style={{ margin: 0 }}>Organize files</h2>
        </div>
        <p className="hint">
          Move and rename files into a tidy folder structure, using each file's own information (EPUB and PDF
          details, comic info, audio tags) or its name. You always see the full list of changes first, nothing is
          ever overwritten, and every move can be undone.
        </p>

        <section className="card">
          <h2>1. Files to organize</h2>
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
        </section>

        <section className="card">
          <h2>2. Destination</h2>
          <div className="row">
            <span className="mono">{target || "—"}</span>
            {!s.targetRoot && s.roots.length > 0 && <span className="hint">(the first folder above)</span>}
            <span className="spacer" />
            <button onClick={chooseTarget}>Choose…</button>
            {s.targetRoot && (
              <button className="link" onClick={() => set({ targetRoot: "" })}>
                Use the first folder
              </button>
            )}
          </div>
          <p className="hint">
            The rules below build paths inside this folder. Moving within one drive is instant; moving to another
            drive copies each file, checks the copy byte by byte, then removes the original.
          </p>
        </section>

        <section className="card">
          <h2>3. Rules</h2>
          <p className="hint">
            File types without a ticked rule are left where they are. The extension is added for you.{" "}
            <button className="link" onClick={() => setShowHelp((x) => !x)}>
              {showHelp ? "Hide placeholders" : "Show placeholders"}
            </button>
          </p>
          {showHelp && (
            <dl className="placeholders">
              {PLACEHOLDER_HELP.map(([k, v]) => (
                <div key={k}>
                  <dt className="mono">{k}</dt>
                  <dd>{v}</dd>
                </div>
              ))}
            </dl>
          )}
          <div className="rules">
            {ORGANIZE_CATEGORIES.map((c) => {
              const r = s.rules[c.id];
              return (
                <div key={c.id} className={`rule ${r.enabled ? "" : "off"}`}>
                  <label className="check">
                    <input type="checkbox" checked={r.enabled} onChange={(e) => setRule(c.id, { enabled: e.target.checked })} />
                    {c.label}
                  </label>
                  <input
                    type="text"
                    className="mono"
                    value={r.template}
                    disabled={!r.enabled}
                    spellCheck={false}
                    onChange={(e) => setRule(c.id, { template: e.target.value })}
                  />
                  <select
                    value=""
                    disabled={!r.enabled}
                    onChange={(e) => e.target.value && setRule(c.id, { template: e.target.value })}
                    title="Presets"
                  >
                    <option value="">Presets…</option>
                    {c.presets.map((p) => (
                      <option key={p} value={p}>
                        {p}
                      </option>
                    ))}
                  </select>
                </div>
              );
            })}
          </div>
        </section>

        <section className="card">
          <h2>4. Options</h2>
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
              <input type="checkbox" checked={s.removeEmpty} onChange={(e) => set({ removeEmpty: e.target.checked })} />
              Remove folders left empty (inside the folders above)
            </label>
            <label className="check">
              <input type="checkbox" checked={s.moveSidecars} onChange={(e) => set({ moveSidecars: e.target.checked })} />
              Move subtitles, .nfo files and covers along with each file
            </label>
            <label className="check">
              <input type="checkbox" checked={s.includeHidden} onChange={(e) => set({ includeHidden: e.target.checked })} />
              Include hidden and system files
            </label>
          </div>
        </section>

        {error && <div className="error-box">{error}</div>}
        <div className="row start-row">
          <button className="primary big" disabled={s.roots.length === 0 || !anyRule} onClick={preview}>
            Preview changes
          </button>
          <span className="hint">Nothing is moved until you confirm.</span>
          {plan && (
            <button className="link" onClick={() => setStage("preview")}>
              Back to last preview
            </button>
          )}
        </div>
      </div>
    );
  }

  // ---- Reading files -------------------------------------------------------------------
  if (stage === "planning") {
    const p = progress;
    const reading = p?.phase === "indexing" && p.total > 0;
    return (
      <div className="progress-view card">
        <h2>{!p || p.phase === "walking" ? "Looking for files" : reading ? "Reading file information" : "Working out new paths"}</h2>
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

  // ---- Preview -------------------------------------------------------------------------
  const sum = summary!;
  const pct = applyProgress && applyProgress.total > 0 ? (applyProgress.done / applyProgress.total) * 100 : 0;
  return (
    <div className="results organize-preview">
      <div className="summary card">
        <div>
          <strong>{sum.move.toLocaleString()}</strong> files to move ({formatBytes(sum.moveBytes)})
          <span className="hint">
            {" "}
            · {sum.inPlace.toLocaleString()} already in place · {sum.noRule.toLocaleString()} without a rule
            {sum.sidecars > 0 && ` · ${sum.sidecars.toLocaleString()} of them subtitles, .nfo files or covers`}
            {sum.alreadyThere > 0 &&
              ` · ${sum.alreadyThere.toLocaleString()} left alone because an identical copy is already there`}
            {sum.renamed > 0 && ` · ${sum.renamed.toLocaleString()} numbered because the name was taken`} ·{" "}
            {sum.fromTags.toLocaleString()} named from the file's own information · {formatDuration(plan!.elapsedMs)}
          </span>
          <div className="hint mono">Destination: {planTarget}</div>
        </div>
        <button onClick={() => setStage("setup")}>Change rules</button>
      </div>
      {plan!.cancelled && <div className="warn-box">Stopped early: only part of the files were looked at.</div>}
      {plan!.errorCount > 0 && (
        <details className="warn-box">
          <summary>{plural(plan!.errorCount, "file")} could not be read</summary>
          <ul className="mono small">
            {plan!.errors.map((e) => (
              <li key={e}>{e}</li>
            ))}
          </ul>
        </details>
      )}
      {notice && (
        <div className="notice">
          {notice}{" "}
          <button className="link" onClick={onOpenHistory}>
            Open History
          </button>
        </div>
      )}

      <div className="toolbar row">
        <select value={filter} onChange={(e) => (setFilter(e.target.value as PlanFilter), setPage(0))}>
          <option value="move">Files that will move</option>
          <option value="renamed">Only numbered (name taken)</option>
          <option value="all">All files</option>
        </select>
        <input
          type="search"
          placeholder="Filter by path…"
          value={query}
          onChange={(e) => (setQuery(e.target.value), setPage(0))}
        />
        <button onClick={() => selectVisible(true)}>Tick shown</button>
        <button onClick={() => selectVisible(false)}>Untick shown</button>
      </div>

      <div className="groups">
        {visible.length === 0 && <div className="card empty">Nothing to show.</div>}
        {shown.length > 0 && (
          <table className="card plan">
            <thead>
              <tr>
                <th />
                <th>Now</th>
                <th>Will be</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {shown.map((m) => {
                const now = splitPath(m.from);
                return (
                  <tr
                    key={m.from}
                    className={`${m.status !== "move" ? "still" : selected.has(m.from) ? "" : "unticked"}${m.sidecarOf ? " sidecar" : ""}`}
                  >
                    <td>
                      {m.status === "move" && (
                        <input type="checkbox" checked={selected.has(m.from)} onChange={() => toggle(m.from)} />
                      )}
                    </td>
                    <td className="mono small" title={m.from}>
                      <span className="hint">{now.dir}\</span>
                      {now.name}
                    </td>
                    <td className="mono small" title={metaTitle(m)}>
                      {m.status === "move" ? (
                        <>
                          {relativeTo(m.to, planTarget)}
                          {m.renamed && <span className="tag lib">name taken</span>}
                          {m.sidecarOf && (
                            <span className="tag link" title={m.sidecarOf}>
                              goes with its file
                            </span>
                          )}
                          {m.meta.source === "tags" && <span className="tag keep">from file info</span>}
                        </>
                      ) : m.status === "alreadyThere" ? (
                        <span className="hint" title={m.to}>
                          identical copy already at {relativeTo(m.to, planTarget)} – stays; remove it in Find duplicates
                        </span>
                      ) : (
                        <span className="hint">{m.status === "inPlace" ? "already in place" : "no rule – stays"}</span>
                      )}
                    </td>
                    <td>
                      <button className="icon" title="Show in Explorer" onClick={() => api.revealInExplorer(m.from)}>
                        ↗
                      </button>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
        {pages > 1 && (
          <div className="pager row">
            <button disabled={current === 0} onClick={() => setPage(current - 1)}>
              ‹ Prev
            </button>
            <span className="hint">
              Page {current + 1} of {pages} ({visible.length.toLocaleString()} files)
            </span>
            <button disabled={current >= pages - 1} onClick={() => setPage(current + 1)}>
              Next ›
            </button>
          </div>
        )}
      </div>

      <div className="action-bar card">
        <span>
          <strong>{plural(requests.length, "file")}</strong> ticked ·{" "}
          {formatBytes(requests.reduce((n, r) => n + r.size, 0))}
        </span>
        <span className="spacer" />
        <button className="primary" disabled={requests.length === 0 || stage === "applying"} onClick={() => setConfirming(true)}>
          Move {plural(requests.length, "file")}
        </button>
      </div>

      {stage === "applying" && (
        <div className="modal-backdrop">
          <div className="modal card">
            <h2>Moving files…</h2>
            <div className="bar">
              <div style={{ width: `${pct.toFixed(1)}%` }} />
            </div>
            <p className="hint">
              {applyProgress ? `${applyProgress.done.toLocaleString()} / ${applyProgress.total.toLocaleString()}` : "Starting…"}
            </p>
            <div className="current mono small">{applyProgress?.currentPath ?? " "}</div>
          </div>
        </div>
      )}

      {confirming && (
        <div className="modal-backdrop">
          <div className="modal card">
            <h2>Move {plural(requests.length, "file")}?</h2>
            <p>
              Files are moved into <span className="mono">{planTarget}</span>. No file is ever overwritten: each one
              is checked again right before it moves, and is skipped if it changed since the preview. You can undo
              the whole batch from <strong>History &amp; undo</strong>.
            </p>
            {s.removeEmpty && <p className="hint">Folders left empty inside the chosen folders are removed.</p>}
            <ul className="mono small confirm-list">
              {requests.slice(0, 8).map((r) => (
                <li key={r.from}>
                  {splitPath(r.from).name} → {relativeTo(r.to, planTarget)}
                </li>
              ))}
              {requests.length > 8 && <li>… and {(requests.length - 8).toLocaleString()} more</li>}
            </ul>
            <div className="row end">
              <button onClick={() => setConfirming(false)}>Cancel</button>
              <button className="primary" onClick={apply}>
                Move files
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
