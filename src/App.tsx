import { useEffect, useMemo, useState } from "react";
import { api } from "./api";
import { PreviewPane } from "./components/PreviewPane";
import { ProgressView } from "./components/ProgressView";
import { Results } from "./components/Results";
import { DEFAULT_SETTINGS, ScanPanel, toScanOptions, type ScanSettings } from "./components/ScanPanel";
import { formatBytes, plural } from "./lib/format";
import {
  autoSelect,
  buildRemoveRequests,
  reclaimableBytes,
  toggleMark,
  withoutPaths,
  type KeepRule,
} from "./lib/selection";
import type { DuplicateGroup, ExtensionGroup, Progress, RemoveRequest, ScanResult } from "./types";

type View = "setup" | "scanning" | "results";

function loadJson<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(key);
    return raw ? { ...fallback, ...JSON.parse(raw) } : fallback;
  } catch {
    return fallback;
  }
}

export default function App() {
  const [view, setView] = useState<View>("setup");
  const [settings, setSettings] = useState<ScanSettings>(() => loadJson("tidyvault.settings", DEFAULT_SETTINGS));
  const [extGroups, setExtGroups] = useState<ExtensionGroup[]>([]);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [cancelling, setCancelling] = useState(false);
  const [scanError, setScanError] = useState<string | null>(null);
  const [result, setResult] = useState<ScanResult | null>(null);
  const [groups, setGroups] = useState<DuplicateGroup[]>([]);
  const [marked, setMarked] = useState<Set<string>>(new Set());
  const [focused, setFocused] = useState<string | null>(null);
  const [ruleState, setRuleState] = useState(() =>
    loadJson("tidyvault.rule", { rule: "newest" as KeepRule, preferredFolder: "" }),
  );
  const [notice, setNotice] = useState<string | null>(null);
  const [confirming, setConfirming] = useState<RemoveRequest[] | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    api.extensionGroups().then(setExtGroups).catch((e) => setScanError(String(e)));
    const un = api.onProgress(setProgress);
    return () => {
      un.then((f) => f());
    };
  }, []);
  useEffect(() => localStorage.setItem("tidyvault.settings", JSON.stringify(settings)), [settings]);
  useEffect(() => localStorage.setItem("tidyvault.rule", JSON.stringify(ruleState)), [ruleState]);

  const byPath = useMemo(() => {
    const m = new Map<string, { file: DuplicateGroup["files"][number]; group: DuplicateGroup }>();
    for (const g of groups) for (const f of g.files) m.set(f.path, { file: f, group: g });
    return m;
  }, [groups]);
  const reclaimable = useMemo(() => reclaimableBytes(groups, marked), [groups, marked]);

  async function startScan() {
    setScanError(null);
    setProgress(null);
    setCancelling(false);
    setView("scanning");
    try {
      const res = await api.startScan(toScanOptions(settings, extGroups));
      setResult(res);
      setGroups(res.groups);
      setMarked(autoSelect(res.groups, ruleState.rule, ruleState.preferredFolder));
      setFocused(res.groups[0]?.files[0]?.path ?? null);
      setNotice(null);
      setView("results");
    } catch (e) {
      setScanError(String(e));
      setView("setup");
    }
  }

  function toggle(group: DuplicateGroup, path: string) {
    const next = toggleMark(marked, group, path);
    if (next) {
      setMarked(next);
      setNotice(null);
    } else {
      setNotice("At least one copy in each set is always kept.");
    }
  }

  async function recycle(reqs: RemoveRequest[]) {
    setBusy(true);
    try {
      const outcomes = await api.recycleFiles(reqs);
      const removed = new Set(outcomes.filter((o) => o.ok).map((o) => o.path));
      const failed = outcomes.filter((o) => !o.ok);
      const freed = reqs.filter((r) => removed.has(r.path)).reduce((s, r) => s + r.size, 0);
      setGroups((gs) => withoutPaths(gs, removed));
      setMarked((m) => new Set([...m].filter((p) => !removed.has(p))));
      if (focused && removed.has(focused)) setFocused(null);
      setNotice(
        `Moved ${plural(removed.size, "file")} (${formatBytes(freed)}) to the Recycle Bin.` +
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
      setBusy(false);
      setConfirming(null);
    }
  }

  const focusedEntry = focused ? byPath.get(focused) : undefined;

  return (
    <div className="app">
      <header className="topbar">
        <h1>
          <span className="logo">▣</span> Tidyvault
        </h1>
        <span className="hint">Find duplicate files and send the extras to the Recycle Bin</span>
      </header>

      {view === "setup" && (
        <main className="main narrow">
          <ScanPanel settings={settings} onChange={setSettings} groups={extGroups} onStart={startScan} error={scanError} />
          {result && (
            <button className="link" onClick={() => setView("results")}>
              Back to last results
            </button>
          )}
        </main>
      )}

      {view === "scanning" && (
        <main className="main narrow">
          <ProgressView
            progress={progress}
            cancelling={cancelling}
            onCancel={() => {
              setCancelling(true);
              api.cancelScan();
            }}
          />
        </main>
      )}

      {view === "results" && result && (
        <main className="main split">
          <Results
            result={result}
            groups={groups}
            marked={marked}
            reclaimable={reclaimable}
            focused={focused}
            rule={ruleState.rule}
            preferredFolder={ruleState.preferredFolder}
            notice={notice}
            onRuleChange={(rule, preferredFolder) => setRuleState({ rule, preferredFolder })}
            onApplyRule={() => setMarked(autoSelect(groups, ruleState.rule, ruleState.preferredFolder))}
            onClearMarks={() => setMarked(new Set())}
            onToggle={toggle}
            onFocus={setFocused}
            onRecycle={() => setConfirming(buildRemoveRequests(groups, marked))}
            onNewScan={() => setView("setup")}
          />
          <PreviewPane
            file={focusedEntry?.file ?? null}
            group={focusedEntry?.group ?? null}
            marked={!!focused && marked.has(focused)}
          />
        </main>
      )}

      {confirming && (
        <div className="modal-backdrop">
          <div className="modal card">
            <h2>Move {plural(confirming.length, "file")} to the Recycle Bin?</h2>
            <p>
              This frees about <strong>{formatBytes(reclaimable)}</strong>. At least one copy of every file is kept,
              and you can restore anything from the Recycle Bin.
            </p>
            <ul className="mono small confirm-list">
              {confirming.slice(0, 8).map((r) => (
                <li key={r.path}>{r.path}</li>
              ))}
              {confirming.length > 8 && <li>… and {(confirming.length - 8).toLocaleString()} more</li>}
            </ul>
            <p className="hint">
              Files on network drives may be deleted permanently by Windows, because network shares have no Recycle
              Bin.
            </p>
            <div className="row end">
              <button disabled={busy} onClick={() => setConfirming(null)}>
                Cancel
              </button>
              <button className="danger" disabled={busy} onClick={() => recycle(confirming)}>
                {busy ? "Moving…" : "Move to Recycle Bin"}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
