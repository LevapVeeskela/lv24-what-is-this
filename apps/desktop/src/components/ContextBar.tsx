// Context chips for the top bar: compact file/bytes/token summary plus a
// large-context warning. Human-formatted (KB/MB, ~167k), never raw numbers.
// The expandable file list lives in the sidebar.

import type { Translate } from "./Header";

export interface ContextSummary {
  files: number;
  totalBytes: number;
  estimatedTokens: number;
  truncated: boolean;
  contextRevision?: string | null;
}

/** Estimated-context warning threshold (tokens). */
export const LARGE_CONTEXT_TOKENS = 100_000;

export function formatBytes(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** Compact token count: `40`, `9.5k`, `167k` — never raw 501337. */
export function formatTokens(tokens: number): string {
  if (tokens < 1000) {
    return String(tokens);
  }
  if (tokens < 10_000) {
    return `${(tokens / 1000).toFixed(1)}k`;
  }
  return `${Math.round(tokens / 1000)}k`;
}

interface ContextBarProps {
  t: Translate;
  summary: ContextSummary;
}

export function ContextBar({ t, summary }: ContextBarProps) {
  if (summary.files === 0) {
    return null;
  }
  return (
    <div className="context-chips">
      <span className="chip">{t("context.filesChip", { files: summary.files })}</span>
      <span className="chip">{formatBytes(summary.totalBytes)}</span>
      <span className="chip">{t("context.tokensChip", { tokens: formatTokens(summary.estimatedTokens) })}</span>
      {summary.truncated && <span className="chip chip-warning">{t("context.truncated")}</span>}
    </div>
  );
}
