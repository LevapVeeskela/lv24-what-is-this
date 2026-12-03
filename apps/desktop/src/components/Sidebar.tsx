// Left sidebar: brand, "New chat", context block (formatted summary +
// expandable file list), provider switcher with active highlight, Settings
// at the bottom. No chat history — the session is never persisted.

import { useState } from "react";
import type { ProviderDto } from "../api/state";
import { formatBytes, formatTokens, LARGE_CONTEXT_TOKENS } from "./ContextBar";
import type { ContextSummary } from "./ContextBar";
import type { Translate } from "./Header";
import { ContextFiles } from "./ContextFiles";
import { Skeleton } from "./Skeleton";

interface SidebarProps {
  t: Translate;
  providers: ProviderDto[];
  providerId: string | null;
  /** True while a turn streams: provider switching locks (existing behavior). */
  streaming: boolean;
  summary: ContextSummary;
  paths: string[];
  /** Per-request context token cap (null = provider default). */
  maxContextTokens: number | null;
  /** True when the "Reduce context" quick action may run. */
  canReduceContext: boolean;
  onNewChat: () => void;
  onProviderChange: (id: string) => void;
  onReduceContext: () => void;
  onOpenSettings: () => void;
  onOpenMcp?: () => void;
  /** Optional for read-only embeddings of the sidebar. */
  onEditContext?: (paths: string[]) => void;
  contextEditing?: boolean;
}

export function Sidebar({
  t,
  providers,
  providerId,
  streaming,
  summary,
  paths,
  maxContextTokens,
  canReduceContext,
  onNewChat,
  onProviderChange,
  onReduceContext,
  onOpenSettings,
  onOpenMcp,
  onEditContext,
  contextEditing = false,
}: SidebarProps) {
  const [expanded, setExpanded] = useState(false);
  const large = summary.estimatedTokens > LARGE_CONTEXT_TOKENS;
  const editDisabled = streaming || contextEditing;
  return (
    <aside className="sidebar">
      <div className="sidebar-brand">
        <span className="brand-mark" aria-hidden="true">
          ?
        </span>
        <span className="brand-name">{t("app.title")}</span>
      </div>
      <button type="button" className="new-chat" disabled={contextEditing} onClick={onNewChat}>
        <span className="new-chat-icon" aria-hidden="true">
          ＋
        </span>
        {t("header.newChat")}
      </button>

      <section className="sidebar-section" aria-label="context" aria-busy={contextEditing}>
        <h2 className="sidebar-heading">{t("sidebar.context")}</h2>
        {summary.files === 0 && paths.length === 0 ? (
          <p className="sidebar-empty">{t("context.empty")}</p>
        ) : (
          <div className="context-block">
            <p className="context-line">
              {t("context.summary", {
                files: summary.files,
                bytes: formatBytes(summary.totalBytes),
                tokens: formatTokens(summary.estimatedTokens),
              })}
              {summary.truncated ? ` · ${t("context.truncated")}` : ""}
            </p>
            {large && (
              <p className="chip chip-warning context-warning">{t("context.largeWarning")}</p>
            )}
            {maxContextTokens !== null && (
              <p className="context-line">
                {t("context.cap", { tokens: formatTokens(maxContextTokens) })}
              </p>
            )}
            <div className="context-actions">
              <button
                type="button"
                className="link-button"
                onClick={() => setExpanded((v) => !v)}
                aria-expanded={expanded}
              >
                {expanded ? t("context.hideFiles") : t("context.showFiles")}
              </button>
              <button
                type="button"
                className="link-button"
                disabled={!canReduceContext}
                onClick={onReduceContext}
              >
                {t("context.reduce")}
              </button>
            </div>
            {expanded && (
              <div className="context-details">
                <p className="context-line">{t("context.selectedRoots")}</p>
                <ul className="context-files">
                  {[...new Set(paths)].map((p) => (
                    <li key={p} title={p} className="context-root">
                      <span>{p}</span>
                      {onEditContext !== undefined && (
                        <button type="button" className="link-button" disabled={editDisabled}
                          aria-label={t("context.removeRoot", { path: p })}
                          onClick={() => onEditContext(paths.filter((path) => path !== p))}>
                          {t("context.remove")}
                        </button>
                      )}
                    </li>
                  ))}
                </ul>
                {summary.contextRevision != null && (
                  <ContextFiles key={summary.contextRevision} t={t} revision={summary.contextRevision} />
                )}
              </div>
            )}
          </div>
        )}
        {onEditContext !== undefined && (
          <div className="context-edit">
            <p className="context-line">{t("context.dropHint")}</p>
            <div className="context-actions">
              <button type="button" className="link-button" disabled={editDisabled || paths.length === 0}
                onClick={() => onEditContext(paths)}>{t("context.refreshSelection")}</button>
              <button type="button" className="link-button" disabled={editDisabled || paths.length === 0}
                onClick={() => onEditContext([])}>{t("context.clearSelection")}</button>
            </div>
            {contextEditing && <div className="context-progress" role="status"><span>{t("context.editing")}</span><Skeleton lines={2} /></div>}
          </div>
        )}
      </section>

      {providers.length > 0 && (
        <section className="sidebar-section" aria-label="providers">
          <h2 className="sidebar-heading">{t("sidebar.providers")}</h2>
          <ul className="provider-nav">
            {providers.map((p) => (
              <li key={p.id}>
                <button
                  type="button"
                  className={`provider-item${p.id === providerId ? " active" : ""}`}
                  disabled={streaming || contextEditing}
                  aria-current={p.id === providerId || undefined}
                  onClick={() => onProviderChange(p.id)}
                >
                  <span className="provider-dot" aria-hidden="true" />
                  <span className="provider-label">{p.label}</span>
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}

      <div className="sidebar-footer">
        {onOpenMcp && <button type="button" className="sidebar-settings" disabled={streaming || contextEditing} onClick={onOpenMcp}><span aria-hidden="true">+</span>{t("mcp.title")}</button>}
        <button type="button" className="sidebar-settings" disabled={contextEditing} onClick={onOpenSettings}>
          <span aria-hidden="true">⚙</span>
          {t("header.settings")}
        </button>
      </div>
    </aside>
  );
}
