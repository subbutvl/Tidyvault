import { open } from "@tauri-apps/plugin-dialog";
import { useMemo, useState } from "react";
import { api } from "../api";
import { formatBytes, formatDate, formatDuration, plural, splitPath } from "../lib/format";
import { KEEP_RULES, type KeepRule, type Marked } from "../lib/selection";
import type { DuplicateGroup, FileEntry, ScanResult } from "../types";

type SortKey = "wasted" | "size" | "copies" | "name";
const PAGE = 100;

interface Props {
  result: ScanResult;
  groups: DuplicateGroup[];
  marked: Marked;
  reclaimable: number;
  focused: string | null;
  rule: KeepRule;
  preferredFolder: string;
  notice: string | null;
  onRuleChange: (rule: KeepRule, preferred: string) => void;
  onApplyRule: () => void;
  onClearMarks: () => void;
  onToggle: (group: DuplicateGroup, path: string) => void;
  onFocus: (path: string) => void;
  onRecycle: () => void;
  onLink: () => void;
  onNewScan: () => void;
}

function sortGroups(groups: DuplicateGroup[], key: SortKey): DuplicateGroup[] {
  const g = [...groups];
  switch (key) {
    case "wasted":
      return g.sort((a, b) => b.wastedBytes - a.wastedBytes);
    case "size":
      return g.sort((a, b) => b.size - a.size);
    case "copies":
      return g.sort((a, b) => b.files.length - a.files.length || b.wastedBytes - a.wastedBytes);
    case "name":
      return g.sort((a, b) => splitPath(a.files[0].path).name.localeCompare(splitPath(b.files[0].path).name));
  }
}

export function Results(p: Props) {
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<SortKey>("wasted");
  const [page, setPage] = useState(0);
  const r = p.result;

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    const filtered = q ? p.groups.filter((g) => g.files.some((f) => f.path.toLowerCase().includes(q))) : p.groups;
    return sortGroups(filtered, sort);
  }, [p.groups, query, sort]);

  const pages = Math.max(1, Math.ceil(visible.length / PAGE));
  const current = Math.min(page, pages - 1);
  const shown = visible.slice(current * PAGE, (current + 1) * PAGE);

  async function browsePreferred() {
    const picked = await open({ directory: true, title: "Folder whose copies should be kept" });
    if (typeof picked === "string") p.onRuleChange("preferredFolder", picked);
  }

  return (
    <div className="results">
      <div className="summary card">
        <div>
          <strong>{p.groups.length.toLocaleString()}</strong> duplicate sets ·{" "}
          <strong>{formatBytes(p.groups.reduce((s, g) => s + g.wastedBytes, 0))}</strong> reclaimable
          <span className="hint">
            {" "}
            · {r.filesScanned.toLocaleString()} files ({formatBytes(r.bytesScanned)}) scanned
            {r.libraryFilesCompared > 0 && `, ${r.libraryFilesCompared.toLocaleString()} from earlier scans`} ·{" "}
            {r.cacheHits.toLocaleString()} from cache · {formatDuration(r.elapsedMs)}
          </span>
        </div>
        <button onClick={p.onNewScan}>New scan</button>
      </div>
      {r.cancelled && (
        <div className="warn-box">The scan was stopped early. Only confirmed duplicates are shown; run it again to finish.</div>
      )}
      {r.errorCount > 0 && (
        <details className="warn-box">
          <summary>{plural(r.errorCount, "file")} could not be read</summary>
          <ul className="mono small">
            {r.errors.map((e, i) => (
              <li key={i}>{e}</li>
            ))}
          </ul>
        </details>
      )}

      <div className="toolbar card">
        <label className="field inline">
          Auto-select
          <select value={p.rule} onChange={(e) => p.onRuleChange(e.target.value as KeepRule, p.preferredFolder)}>
            {KEEP_RULES.map((k) => (
              <option key={k.id} value={k.id}>
                {k.label}
              </option>
            ))}
          </select>
        </label>
        {p.rule === "preferredFolder" && (
          <span className="row tight">
            <input
              className="mono"
              placeholder="D:\Library\Ebooks"
              value={p.preferredFolder}
              onChange={(e) => p.onRuleChange("preferredFolder", e.target.value)}
            />
            <button onClick={browsePreferred}>Browse…</button>
          </span>
        )}
        <button onClick={p.onApplyRule}>Apply to all</button>
        <button className="link" onClick={p.onClearMarks}>
          Clear selection
        </button>
        <span className="spacer" />
        <input placeholder="Filter by name or folder" value={query} onChange={(e) => { setQuery(e.target.value); setPage(0); }} />
        <select value={sort} onChange={(e) => setSort(e.target.value as SortKey)}>
          <option value="wasted">Most space first</option>
          <option value="size">Largest files first</option>
          <option value="copies">Most copies first</option>
          <option value="name">By name</option>
        </select>
      </div>

      {p.notice && <div className="notice">{p.notice}</div>}

      <div className="groups">
        {shown.length === 0 && (
          <div className="card empty">{p.groups.length > 0
              ? "No sets match the filter."
              : r.groups.length > 0
                ? "All duplicate sets are cleaned up."
                : "No duplicates found. Nice and tidy!"}</div>
        )}
        {shown.map((g) => (
          <GroupCard key={g.hash} group={g} marked={p.marked} focused={p.focused} onToggle={p.onToggle} onFocus={p.onFocus} />
        ))}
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
          <strong>{plural(p.marked.size, "file")}</strong> selected ·{" "}
          <strong>{formatBytes(p.reclaimable)}</strong> will be freed
        </span>
        <span className="row">
          <button
            disabled={p.marked.size === 0}
            onClick={p.onLink}
            title="Keep every path working, but store the data only once (same drive only)"
          >
            Replace with hard links…
          </button>
          <button className="danger" disabled={p.marked.size === 0} onClick={p.onRecycle}>
            Move selected to Recycle Bin…
          </button>
        </span>
      </div>
    </div>
  );
}

function GroupCard({ group, marked, focused, onToggle, onFocus }: {
  group: DuplicateGroup;
  marked: Marked;
  focused: string | null;
  onToggle: (g: DuplicateGroup, path: string) => void;
  onFocus: (path: string) => void;
}) {
  const idCounts = new Map<string, number>();
  for (const f of group.files) if (f.fileId) idCounts.set(f.fileId, (idCounts.get(f.fileId) ?? 0) + 1);
  const isLinked = (f: FileEntry) => !!f.fileId && (idCounts.get(f.fileId) ?? 0) > 1;

  return (
    <section className="group card">
      <header>
        <strong>{splitPath(group.files[0].path).name}</strong>
        <span className="hint">
          {group.files.length} copies · {formatBytes(group.size)} each · {formatBytes(group.wastedBytes)} reclaimable
        </span>
      </header>
      <table>
        <thead>
          <tr>
            <th title="Move to Recycle Bin">Remove</th>
            <th>Name</th>
            <th>Folder</th>
            <th>Modified</th>
            <th>Created</th>
            <th />
          </tr>
        </thead>
        <tbody>
          {group.files.map((f) => {
            const { dir, name } = splitPath(f.path);
            const isMarked = marked.has(f.path);
            return (
              <tr
                key={f.path}
                className={`${isMarked ? "marked" : "kept"} ${focused === f.path ? "focused" : ""}`}
                onClick={() => onFocus(f.path)}
                onDoubleClick={() => api.openFile(f.path)}
              >
                <td onClick={(e) => e.stopPropagation()}>
                  <input type="checkbox" checked={isMarked} onChange={() => onToggle(group, f.path)} />
                </td>
                <td className="name" title={name}>
                  {name}
                  {!isMarked && <span className="tag keep">keep</span>}
                  {f.fromLibrary && <span className="tag lib" title="Found in an earlier scan">earlier scan</span>}
                  {isLinked(f) && <span className="tag link" title="Hard link: shares its data with another path here">hard link</span>}
                </td>
                <td className="mono dir" title={dir}>
                  {dir}
                </td>
                <td className="date">{formatDate(f.modified)}</td>
                <td className="date">{formatDate(f.created)}</td>
                <td className="actions" onClick={(e) => e.stopPropagation()}>
                  <button className="icon" title="Show in Explorer" onClick={() => api.revealInExplorer(f.path)}>
                    📂
                  </button>
                  <button className="icon" title="Open" onClick={() => api.openFile(f.path)}>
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
}
