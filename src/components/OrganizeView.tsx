import { ask, open } from "@tauri-apps/plugin-dialog";
import { useEffect, useMemo, useState } from "react";
import { api } from "../api";
import { formatBytes, plural, splitPath } from "../lib/format";
import type { MoveStatus, PlannedMove } from "../types";

interface TypeRule {
  id: string;
  label: string;
  presets: string[];
}

export const TYPE_RULES: TypeRule[] = [
  {
    id: "ebooks",
    label: "Ebooks",
    presets: [
      "Ebooks/{author}/{author} - {title}.{ext}",
      "Ebooks/{first}/{author}/{author} - {title}.{ext}",
      "Ebooks/{author}/{series|Standalone}/{author} - {title}.{ext}",
    ],
  },
  {
    id: "comics",
    label: "Comics",
    presets: ["Comics/{series|{parent}}/{name}.{ext}", "Comics/{series|Unsorted}/{year|} {name}.{ext}"],
  },
  {
    id: "audio",
    label: "Audio & audiobooks",
    presets: ["Audiobooks/{author}/{album|{parent}}/{name}.{ext}", "Music/{author}/{album}/{name}.{ext}"],
  },
  {
    id: "video",
    label: "Movies & video",
    presets: ["Movies/{title} ({year})/{name}.{ext}", "Movies/{year}/{name}.{ext}"],
  },
  { id: "images", label: "Images", presets: ["Pictures/{modified_year}/{name}.{ext}"] },
  { id: "archives", label: "Archives", presets: ["Archives/{name}.{ext}"] },
  { id: "other", label: "Everything else", presets: ["Other/{modified_year}/{name}.{ext}"] },
];

interface Settings {
  roots: string[];
  recursive: boolean;
  includeHidden: boolean;
  destination: string;
  enabled: Record<string, boolean>;
  templates: Record<string, string>;
  removeEmpty: boolean;
}

const DEFAULTS: Settings = {
  roots: [],
  recursive: true,
  includeHidden: false,
  destination: "",
  enabled: { ebooks: true, comics: true, audio: true, video: true },
  templates: Object.fromEntries(TYPE_RULES.map((t) => [t.id, t.presets[0]])),
  removeEmpty: true,
};

const STATUS_LABEL: Record<MoveStatus, string> = {
  ready: "Will move",
  alreadyThere: "Already in place",
  duplicate: "Duplicate there",
  error: "Problem",
};

const PAGE = 200;

function load(): Settings {
  try {
    const raw = localStorage.getItem("tidyvault.organize");
    if (!raw) return DEFAULTS;
    const s = JSON.parse(raw);
    return { ...DEFAULTS, ...s, templates: { ...DEFAULTS.templates, ...s.templates } };
  } catch {
    return DEFAULTS;
  }
}

/** Show `to` relative to the destination folder when possible. */
function relative(path: string, base: string): string {
  const b = base.replace(/[\\/]+$/, "");
  return b && path.toLowerCase().startsWith(b.toLowerCase()) ? path.slice(b.length + 1) : path;
}

export function OrganizeView() {
  const [s, setS] = useState<Settings>(load);
  const [plan, setPlan] = useState<PlannedMove[] | null>(null);
  const [skip, setSkip] = useState<Set<string>>(new Set());
  const [filter, setFilter] = useState<MoveStatus | "all">("ready");
  const [page, setPage] = useState(0);
  const [busy, setBusy] = useState<"plan" | "apply" | null>(null);
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const set = (patch: Partial<Settings>) => setS((old) => ({ ...old, ...patch }));

  useEffect(() => localStorage.setItem("tidyvault.organize", JSON.stringify(s)), [s]);
  useEffect(() => {
    const un = api.onOrganizeProgress(setProgress);
    return () => {
      un.then((f) => f());
    };
  }, []);

  const counts = useMemo(() => {
    const c: Record<string, number> = {};
    for (const m of plan ?? []) c[m.status] = (c[m.status] ?? 0) + 1;
    return c;
  }, [plan]);
  const visible = useMemo(() => (plan ?? []).filter((m) => filter === "all" || m.status === filter), [plan, filter]);
  const chosen = useMemo(() => (plan ?? []).filter((m) => m.status === "ready" && !skip.has(m.from)), [plan, skip]);

  async function pickFolders() {
    const picked = await open({ directory: true, multiple: true, title: "Folders to organize" });
    if (!picked) return;
    const list = Array.isArray(picked) ? picked : [picked];
    set({ roots: [...new Set([...s.roots, ...list])] });
  }

  async function pickDestination() {
    const picked = await open({ directory: true, title: "Where the organized library should go" });
    if (typeof picked === "string") set({ destination: picked });
  }

  async function preview() {
    setError(null);
    setNotice(null);
    setBusy("plan");
    setProgress(null);
    try {
      const templates = Object.fromEntries(
        TYPE_RULES.filter((t) => s.enabled[t.id]).map((t) => [t.id, s.templates[t.id] ?? t.presets[0]]),
      );
      const result = await api.planOrganize({
        roots: s.roots,
        recursive: s.recursive,
        includeHidden: s.includeHidden,
        destination: s.destination,
        templates,
      });
      setPlan(result);
      setSkip(new Set());
      setPage(0);
      setFilter(result.some((m) => m.status === "ready") ? "ready" : "all");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(null);
    }
  }

  async function apply() {
    const ok = await ask(
      `Move ${plural(chosen.length, "file")} into ${s.destination}? You can undo this from History & undo.`,
      { title: "Tidyvault", kind: "warning" },
    );
    if (!ok) return;
    setBusy("apply");
    try {
      const out = await api.applyMoves(
        chosen.map((m) => ({ from: m.from, to: m.to, size: m.size, modified: m.modified })),
        s.removeEmpty ? s.roots : [],
      );
      const failed = out.filter((o) => !o.ok);
      setNotice(
        `Moved ${plural(out.length - failed.length, "file")}.` +
          (failed.length
            ? ` ${failed.length} skipped: ${failed
                .slice(0, 3)
                .map((f) => `${f.path} (${f.error})`)
                .join("; ")}${failed.length > 3 ? " …" : ""}`
            : "") +
          " Undo is in History & undo.",
      );
      setPlan(null);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(null);
    }
  }

  const anyType = TYPE_RULES.some((t) => s.enabled[t.id]);
  const pages = Math.max(1, Math.ceil(visible.length / PAGE));
  const current = Math.min(page, pages - 1);

  return (
    <div className="setup organize">
      <section className="card">
        <h2>1. Folders to organize</h2>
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
          <button onClick={pickFolders}>Add folder…</button>
          <label className="check">
            <input type="checkbox" checked={s.recursive} onChange={(e) => set({ recursive: e.target.checked })} />
            Include subfolders
          </label>
          <label className="check">
            <input
              type="checkbox"
              checked={s.includeHidden}
              onChange={(e) => set({ includeHidden: e.target.checked })}
            />
            Include hidden files
          </label>
        </div>
      </section>

      <section className="card">
        <h2>2. Destination</h2>
        <div className="row">
          <input
            className="mono grow"
            placeholder="D:\Library"
            value={s.destination}
            onChange={(e) => set({ destination: e.target.value })}
          />
          <button onClick={pickDestination}>Browse…</button>
        </div>
        <p className="hint">
          Files on the same drive are renamed in place (instant). Files on another drive are copied, checked byte by
          byte, and only then removed from the old place.
        </p>
      </section>

      <section className="card">
        <h2>3. Folder and name rules</h2>
        <table className="rules">
          <tbody>
            {TYPE_RULES.map((t) => (
              <tr key={t.id} className={s.enabled[t.id] ? "" : "off"}>
                <td>
                  <label className="check">
                    <input
                      type="checkbox"
                      checked={!!s.enabled[t.id]}
                      onChange={(e) => set({ enabled: { ...s.enabled, [t.id]: e.target.checked } })}
                    />
                    {t.label}
                  </label>
                </td>
                <td className="grow">
                  <input
                    className="mono"
                    list={`presets-${t.id}`}
                    disabled={!s.enabled[t.id]}
                    value={s.templates[t.id] ?? ""}
                    onChange={(e) => set({ templates: { ...s.templates, [t.id]: e.target.value } })}
                  />
                  <datalist id={`presets-${t.id}`}>
                    {t.presets.map((p) => (
                      <option key={p} value={p} />
                    ))}
                  </datalist>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        <p className="hint">
          Fields: <code>{"{title}"}</code> <code>{"{author}"}</code> <code>{"{series}"}</code> <code>{"{album}"}</code>{" "}
          <code>{"{year}"}</code> <code>{"{name}"}</code> (current file name) <code>{"{ext}"}</code>{" "}
          <code>{"{type}"}</code> <code>{"{parent}"}</code> (current folder) <code>{"{modified_year}"}</code>{" "}
          <code>{"{first}"}</code> (first letter). Add a fallback with <code>{"{series|Standalone}"}</code>. Values come
          from the file (EPUB, PDF, ComicInfo, audio tags), else from names like "Author - Title" or "Movie (2016)".
          Keeping <code>{"{author}"}</code> in the file name means a file keeps its author even when re-organized later.
        </p>
      </section>

      {error && <div className="error-box">{error}</div>}
      {notice && <div className="notice">{notice}</div>}

      <div className="row start-row">
        <button
          className="primary big"
          disabled={busy !== null || s.roots.length === 0 || !s.destination || !anyType}
          onClick={preview}
        >
          {busy === "plan" ? "Building preview…" : "Preview changes"}
        </button>
        {busy === "plan" && (
          <span className="row">
            <span className="hint">
              {progress ? `${progress.done.toLocaleString()} / ${progress.total.toLocaleString()} files` : "Looking for files…"}
            </span>
            <button onClick={() => api.cancelScan()}>Stop</button>
          </span>
        )}
      </div>

      {plan && (
        <section className="card preview-plan">
          <div className="row">
            <h2 style={{ margin: 0 }}>Preview</h2>
            <span className="hint">Nothing has moved yet.</span>
            <span className="spacer" />
            <select
              value={filter}
              onChange={(e) => {
                setFilter(e.target.value as MoveStatus | "all");
                setPage(0);
              }}
            >
              <option value="all">All ({plan.length.toLocaleString()})</option>
              {(Object.keys(STATUS_LABEL) as MoveStatus[])
                .filter((k) => counts[k])
                .map((k) => (
                  <option key={k} value={k}>
                    {STATUS_LABEL[k]} ({counts[k].toLocaleString()})
                  </option>
                ))}
            </select>
          </div>
          {plan.length === 0 && <p className="hint">No matching files in these folders.</p>}
          <table className="moves">
            <thead>
              <tr>
                <th />
                <th>Current</th>
                <th>New location (in destination)</th>
              </tr>
            </thead>
            <tbody>
              {visible.slice(current * PAGE, (current + 1) * PAGE).map((m) => (
                <tr key={m.from} className={m.status}>
                  <td>
                    {m.status === "ready" ? (
                      <input
                        type="checkbox"
                        checked={!skip.has(m.from)}
                        onChange={() => {
                          const next = new Set(skip);
                          if (next.has(m.from)) next.delete(m.from);
                          else next.add(m.from);
                          setSkip(next);
                        }}
                      />
                    ) : (
                      <span className="tag lib">{STATUS_LABEL[m.status]}</span>
                    )}
                  </td>
                  <td className="mono small" title={m.from}>
                    {splitPath(m.from).name}
                    <div className="hint">{splitPath(m.from).dir}</div>
                  </td>
                  <td className="mono small" title={m.to}>
                    {relative(m.to, s.destination)}
                    {m.note && <div className="hint">{m.note}</div>}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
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
          <div className="action-bar">
            <label className="check">
              <input type="checkbox" checked={s.removeEmpty} onChange={(e) => set({ removeEmpty: e.target.checked })} />
              Remove folders left empty
            </label>
            <span className="row">
              <span>
                <strong>{plural(chosen.length, "file")}</strong> ·{" "}
                {formatBytes(chosen.reduce((sum, m) => sum + m.size, 0))}
              </span>
              <button className="primary" disabled={busy !== null || chosen.length === 0} onClick={apply}>
                {busy === "apply" ? "Moving…" : "Move files"}
              </button>
            </span>
          </div>
        </section>
      )}
    </div>
  );
}
