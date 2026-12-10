import { convertFileSrc } from "@tauri-apps/api/core";
import { api } from "../api";
import { extensionOf, formatBytes, formatDate, splitPath } from "../lib/format";
import type { DuplicateGroup, FileEntry } from "../types";

const IMAGE = ["jpg", "jpeg", "png", "gif", "webp", "bmp", "avif", "svg"];
const VIDEO = ["mp4", "m4v", "webm", "mov"];
const AUDIO = ["mp3", "m4a", "m4b", "aac", "ogg", "opus", "wav", "flac"];

function Viewer({ file }: { file: FileEntry }) {
  const ext = extensionOf(file.path);
  const src = convertFileSrc(file.path);
  if (IMAGE.includes(ext)) return <img className="viewer" src={src} alt="" />;
  if (ext === "pdf") return <iframe className="viewer" src={src} title="PDF preview" />;
  if (VIDEO.includes(ext)) return <video className="viewer" src={src} controls preload="metadata" />;
  if (AUDIO.includes(ext)) return <audio className="viewer-audio" src={src} controls preload="metadata" />;
  return (
    <div className="no-preview">
      <div className="ext-badge">{ext ? `.${ext}` : "file"}</div>
      <p>No built-in preview for this type yet.</p>
      <button onClick={() => api.openFile(file.path)}>Open with default app</button>
    </div>
  );
}

export function PreviewPane({ file, group, marked }: {
  file: FileEntry | null;
  group: DuplicateGroup | null;
  marked: boolean;
}) {
  if (!file || !group) {
    return (
      <aside className="preview empty">
        <p>Select a file to preview it and see its details.</p>
      </aside>
    );
  }
  const { dir, name } = splitPath(file.path);
  return (
    <aside className="preview">
      <div className="viewer-wrap" key={file.path}>
        <Viewer file={file} />
      </div>
      <h3 title={name}>{name}</h3>
      <dl className="details">
        <dt>Folder</dt>
        <dd className="mono">{dir}</dd>
        <dt>Size</dt>
        <dd>
          {formatBytes(file.size)} ({file.size.toLocaleString()} bytes)
        </dd>
        <dt>Modified</dt>
        <dd>{formatDate(file.modified)}</dd>
        <dt>Created</dt>
        <dd>{formatDate(file.created)}</dd>
        <dt>Copies</dt>
        <dd>{group.files.length} identical files</dd>
        <dt>Status</dt>
        <dd>{marked ? <span className="tag remove">Will be recycled</span> : <span className="tag keep">Kept</span>}</dd>
        {file.fromLibrary && (
          <>
            <dt>Note</dt>
            <dd>Found in an earlier scan, outside the folders you just scanned.</dd>
          </>
        )}
        <dt>Hash</dt>
        <dd className="mono small">{group.hash.slice(0, 32)}…</dd>
      </dl>
      <div className="row">
        <button onClick={() => api.revealInExplorer(file.path)}>Show in Explorer</button>
        <button onClick={() => api.openFile(file.path)}>Open</button>
      </div>
    </aside>
  );
}
