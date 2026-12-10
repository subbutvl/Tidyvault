import { useEffect, useMemo, useState } from "react";
import { api } from "./api";
import { HistoryView } from "./components/HistoryView";
import { OrganizeView } from "./components/OrganizeView";
import { PreviewPane } from "./components/PreviewPane";
import { ProgressView } from "./components/ProgressView";
import { Results } from "./components/Results";
import { SimilarView } from "./components/SimilarView";
import { DEFAULT_SETTINGS, ScanPanel, toScanOptions, type ScanSettings } from "./components/ScanPanel";
import { formatBytes, plural } from "./lib/format";
import {
  applyLinks,
  autoSelect,
  buildLinkRequests,
  buildRemoveRequests,
  reclaimableBytes,
  toggleMark,
  withoutPaths,
  type KeepRule,
} from "./lib/selection";
import type { DuplicateGroup, ExtensionGroup, Progress, RemoveRequest, ScanResult } from "./types";

type View = "setup" | "scanning" | "results" | "history" | "organize" | "similar";

interface Confirming {
  mode: "recycle" | "link";
  requests: RemoveRequest[];
  /** Link mode: selected files skipped because no kept copy is on the same drive. */
  otherDrive: number;
}

function describeFailures(failed: { path: string; error: string | null }[]): string {
  if (failed.length === 0) return "";
  const shown = failed
    .slice(0, 3)
    .map((f) => `${f.path} (${f.error})`)
    .join("; ");
  return ` ${failed.length} skipped: ${shown}${failed.length > 3 ? " …" : ""}`;
}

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
  const [confirming, setConfirming] = useState<Confirming | null>(null);
  const [backView, setBackView] = useState<View>("setup");
  const [busy, setBusy] = useState(false);
  const [organizeOpened, setOrganizeOpened] = useState(false);
  const [similarOpened, setSimilarOpened] = useState(false);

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

  async function runAction(c: Confirming) {
    setBusy(true);
    try {
      const outcomes = c.mode === "recycle" ? await api.recycleFiles(c.requests) : await api.linkFiles(c.requests);
      const okPaths = new Set(outcomes.filter((o) => o.ok).map((o) => o.path));
      const failed = outcomes.filter((o) => !o.ok);
      const done = c.requests.filter((r) => okPaths.has(r.path));
      const freed = done.reduce((s, r) => s + r.size, 0);
      setMarked((m) => new Set([...m].filter((p) => !okPaths.has(p))));
      if (c.mode === "recycle") {
        setGroups((gs) => withoutPaths(gs, okPaths));
        if (focused && okPaths.has(focused)) setFocused(null);
        setNotice(
          `Moved ${plural(okPaths.size, "file")} (${formatBytes(freed)}) to the Recycle Bin.` + describeFailures(failed),
        );
      } else {
        setGroups((gs) => applyLinks(gs, done));
        setNotice(
          `Replaced ${plural(okPaths.size, "file")} with hard links, freeing ${formatBytes(freed)}.` +
            describeFailures(failed),
        );
      }
    } catch (e) {
      setNotice(`Could not change files: ${e}`);
    } finally {
      setBusy(false);
      setConfirming(null);
    }
  }

  function openHistory() {
    if (view === "scanning") return;
    setBackView(view);
    setView("history");
  }

  const focusedEntry = focused ? byPath.get(focused) : undefined;

  return (
    <div className="app">
      <header className="topbar">
        <h1>
          <span className="logo">▣</span> Tidyvault
        </h1>
        <span className="hint">Find duplicates and organize your collection</span>
        <span className="spacer" />
        {view !== "similar" && view !== "scanning" && view !== "history" && (
          <button
            onClick={() => {
              setBackView(view);
              setSimilarOpened(true);
              setView("similar");
            }}
          >
            Similar files
          </button>
        )}
        {view !== "organize" && view !== "scanning" && view !== "history" && (
          <button
            onClick={() => {
              setBackView(view);
              setOrganizeOpened(true);
              setView("organize");
            }}
          >
            Organize files
          </button>
        )}
        {view !== "history" && view !== "scanning" && <button onClick={openHistory}>History &amp; undo</button>}
      </header>

      {view === "history" && (
        <main className="main narrow">
          <HistoryView onBack={() => setView(backView)} />
        </main>
      )}

      {/* Kept mounted while History is open, so a preview is not lost. */}
      {organizeOpened && (
        <main className="main narrow wide" style={view === "organize" ? undefined : { display: "none" }}>
          <OrganizeView
            groups={extGroups}
            onBack={() => setView(backView === "organize" || backView === "similar" ? "setup" : backView)}
            onOpenHistory={openHistory}
          />
        </main>
      )}

      {similarOpened && (
        <main className="main narrow wide" style={view === "similar" ? undefined : { display: "none" }}>
          <SimilarView
            onBack={() => setView(backView === "similar" ? "setup" : backView)}
            onOpenHistory={openHistory}
          />
        </main>
      )}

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
            onRecycle={() =>
              setConfirming({ mode: "recycle", requests: buildRemoveRequests(groups, marked), otherDrive: 0 })
            }
            onLink={() => setConfirming({ mode: "link", ...buildLinkRequests(groups, marked) })}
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
            {confirming.mode === "recycle" ? (
              <>
                <h2>Move {plural(confirming.requests.length, "file")} to the Recycle Bin?</h2>
                <p>
                  This frees about <strong>{formatBytes(reclaimable)}</strong>. At least one copy of every file is
                  kept, and you can undo this from <strong>History &amp; undo</strong> or restore files from the
                  Recycle Bin.
                </p>
              </>
            ) : (
              <>
                <h2>Replace {plural(confirming.requests.length, "file")} with hard links?</h2>
                <p>
                  Each selected path keeps working, but points to the same data as the kept copy, so the data is
                  stored once. This frees about{" "}
                  <strong>{formatBytes(confirming.requests.reduce((s, r) => s + r.size, 0))}</strong>. You can undo it
                  from <strong>History &amp; undo</strong>.
                </p>
                <p className="hint">
                  Each file is compared byte by byte with its kept copy first, so large files take a moment.
                  Linked paths share one file: editing it through any path changes it everywhere. Good for books and
                  movies you only read or watch.
                </p>
                {confirming.otherDrive > 0 && (
                  <p className="warn-box">
                    {plural(confirming.otherDrive, "selected file")} will be skipped because no kept copy is on the
                    same drive. Hard links only work within one drive.
                  </p>
                )}
              </>
            )}
            <ul className="mono small confirm-list">
              {confirming.requests.slice(0, 8).map((r) => (
                <li key={r.path}>{r.path}</li>
              ))}
              {confirming.requests.length > 8 && (
                <li>… and {(confirming.requests.length - 8).toLocaleString()} more</li>
              )}
            </ul>
            <p className="hint">Files on network drives are skipped.</p>
            <div className="row end">
              <button disabled={busy} onClick={() => setConfirming(null)}>
                Cancel
              </button>
              <button
                className={confirming.mode === "recycle" ? "danger" : "primary"}
                disabled={busy || confirming.requests.length === 0}
                onClick={() => runAction(confirming)}
              >
                {busy ? "Working…" : confirming.mode === "recycle" ? "Move to Recycle Bin" : "Replace with hard links"}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
