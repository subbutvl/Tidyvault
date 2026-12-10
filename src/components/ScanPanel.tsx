import { ask, open } from "@tauri-apps/plugin-dialog";
import { useEffect, useState } from "react";
import { api } from "../api";
import { formatBytes } from "../lib/format";
import type { CacheStats, ExtensionGroup, ScanOptions } from "../types";

export interface ScanSettings {
  roots: string[];
  recursive: boolean;
  groupIds: string[];
  customExtensions: string;
  minSizeMb: number;
  includeHidden: boolean;
  threads: number;
  includeLibrary: boolean;
}

export const DEFAULT_SETTINGS: ScanSettings = {
  roots: [],
  recursive: true,
  groupIds: ["ebooks", "comics", "audio", "video"],
  customExtensions: "",
  minSizeMb: 0,
  includeHidden: false,
  threads: 2,
  includeLibrary: true,
};

const THREAD_CHOICES = [
  { value: 1, label: "Spinning hard disk / USB drive (1 thread)" },
  { value: 2, label: "Hard disk, gentle parallel (2 threads)" },
  { value: 4, label: "SSD (4 threads)" },
  { value: 8, label: "Fast NVMe SSD (8 threads)" },
];

export function toScanOptions(s: ScanSettings, groups: ExtensionGroup[]): ScanOptions {
  const fromGroups = groups.filter((g) => s.groupIds.includes(g.id)).flatMap((g) => g.extensions);
  const custom = s.customExtensions
    .split(/[\s,;]+/)
    .map((e) => e.trim().replace(/^\./, "").toLowerCase())
    .filter(Boolean);
  return {
    roots: s.roots,
    recursive: s.recursive,
    extensions: [...new Set([...fromGroups, ...custom])],
    minSize: Math.max(0, Math.round(s.minSizeMb * 1024 * 1024)),
    includeHidden: s.includeHidden,
    threads: s.threads,
    includeLibrary: s.includeLibrary,
  };
}

interface Props {
  settings: ScanSettings;
  onChange: (s: ScanSettings) => void;
  groups: ExtensionGroup[];
  onStart: () => void;
  error: string | null;
}

export function ScanPanel({ settings: s, onChange, groups, onStart, error }: Props) {
  const [stats, setStats] = useState<CacheStats | null>(null);
  const set = (patch: Partial<ScanSettings>) => onChange({ ...s, ...patch });

  useEffect(() => {
    api.cacheStats().then(setStats).catch(() => setStats(null));
  }, []);

  async function addFolders() {
    const picked = await open({ directory: true, multiple: true, title: "Choose folders or drives to scan" });
    if (!picked) return;
    const list = Array.isArray(picked) ? picked : [picked];
    set({ roots: [...new Set([...s.roots, ...list])] });
  }

  async function clearCache() {
    const ok = await ask("Forget all remembered files and hashes? The next scans will read every file again.", {
      title: "Tidyvault",
      kind: "warning",
    });
    if (!ok) return;
    await api.clearCache();
    setStats(await api.cacheStats());
  }

  const allTypes = s.groupIds.length === 0 && !s.customExtensions.trim();

  return (
    <div className="setup">
      <section className="card">
        <h2>1. What to scan</h2>
        <p className="hint">
          Pick a drive or one folder at a time. Files you scanned before are remembered, so each new
          batch is also checked against earlier ones.
        </p>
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
          <button onClick={addFolders}>Add folder or drive…</button>
          <label className="check">
            <input type="checkbox" checked={s.recursive} onChange={(e) => set({ recursive: e.target.checked })} />
            Include subfolders
          </label>
        </div>
      </section>

      <section className="card">
        <h2>2. File types</h2>
        <div className="type-grid">
          {groups.map((g) => (
            <label key={g.id} className="check type" title={g.extensions.join(", ")}>
              <input
                type="checkbox"
                checked={s.groupIds.includes(g.id)}
                onChange={(e) =>
                  set({
                    groupIds: e.target.checked ? [...s.groupIds, g.id] : s.groupIds.filter((x) => x !== g.id),
                  })
                }
              />
              <span>
                {g.label}
                <small>{g.extensions.slice(0, 6).join(" ")}{g.extensions.length > 6 ? " …" : ""}</small>
              </span>
            </label>
          ))}
        </div>
        <label className="field">
          Other extensions
          <input
            type="text"
            placeholder="e.g. txt, docx, iso"
            value={s.customExtensions}
            onChange={(e) => set({ customExtensions: e.target.value })}
          />
        </label>
        {allTypes && <p className="hint">No type selected: every file type will be compared.</p>}
      </section>

      <section className="card">
        <h2>3. Options</h2>
        <div className="options">
          <label className="field">
            Ignore files smaller than (MB)
            <input
              type="number"
              min={0}
              step={0.5}
              value={s.minSizeMb}
              onChange={(e) => set({ minSizeMb: Number(e.target.value) || 0 })}
            />
          </label>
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
            <input
              type="checkbox"
              checked={s.includeLibrary}
              onChange={(e) => set({ includeLibrary: e.target.checked })}
            />
            Also compare with files from earlier scans
          </label>
          <label className="check">
            <input
              type="checkbox"
              checked={s.includeHidden}
              onChange={(e) => set({ includeHidden: e.target.checked })}
            />
            Include hidden and system files
          </label>
        </div>
      </section>

      {error && <div className="error-box">{error}</div>}

      <div className="row start-row">
        <button className="primary big" disabled={s.roots.length === 0} onClick={onStart}>
          Find duplicates
        </button>
        {stats && (
          <span className="hint">
            Remembered: {stats.files.toLocaleString()} files ({formatBytes(stats.totalBytes)}),{" "}
            {stats.hashedFiles.toLocaleString()} hashed.{" "}
            {stats.files > 0 && (
              <button className="link" onClick={clearCache}>
                Forget all
              </button>
            )}
          </span>
        )}
      </div>
    </div>
  );
}
