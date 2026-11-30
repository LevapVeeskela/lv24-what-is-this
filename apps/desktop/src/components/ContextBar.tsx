// Context bar: file count/bytes/token summary with an expandable file list.
// The summary only; file contents never enter the webview.

import { useState } from "react";
import type { Translate } from "./Header";

export interface ContextSummary {
  files: number;
  totalBytes: number;
  estimatedTokens: number;
  truncated: boolean;
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

interface ContextBarProps {
  t: Translate;
  summary: ContextSummary;
  paths: string[];
}

export function ContextBar({ t, summary, paths }: ContextBarProps) {
  const [expanded, setExpanded] = useState(false);
  if (summary.files === 0) {
    return (
      <section className="context-bar" aria-label="context">
        <p className="context-empty">{t("context.empty")}</p>
      </section>
    );
  }
  return (
    <section className="context-bar" aria-label="context">
      <div className="context-row">
        <span>
          {t("context.summary", {
            files: summary.files,
            bytes: formatBytes(summary.totalBytes),
            tokens: summary.estimatedTokens,
          })}
          {summary.truncated ? ` · ${t("context.truncated")}` : ""}
        </span>
        <button type="button" onClick={() => setExpanded((v) => !v)} aria-expanded={expanded}>
          {expanded ? t("context.hideFiles") : t("context.showFiles")}
        </button>
      </div>
      {expanded && (
        <ul className="context-files">
          {paths.map((p) => (
            <li key={p}>{p}</li>
          ))}
        </ul>
      )}
    </section>
  );
}
