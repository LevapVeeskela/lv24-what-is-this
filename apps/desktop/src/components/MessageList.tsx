// Markdown message list. react-markdown renders no raw HTML by default
// (no rehypeRaw), so embedded HTML is shown as text, never executed.
// Assistant turns carry an optional collapsible reasoning panel (`chat://reasoning`)
// above the answer; the pending placeholder shows a live elapsed timer.

import { useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import type { ChatMessage } from "../api/chatReducer";
import type { Translate } from "./Header";

/** Reasoning stream for one request, derived from `chat://reasoning` events. */
export interface ReasoningView {
  requestId: string;
  text: string;
  /** True while this reasoning belongs to the in-flight turn. */
  live: boolean;
}

interface MessageListProps {
  t: Translate;
  messages: ChatMessage[];
  thinking: boolean;
  /** Seconds elapsed since the in-flight turn started (null when idle). */
  elapsed?: number | null;
  reasoning?: ReasoningView | null;
}

function ReasoningBlock({
  t,
  text,
  live,
  elapsed,
}: {
  t: Translate;
  text: string;
  live: boolean;
  elapsed: number | null;
}) {
  // While live the panel is open by default; once the turn ends it
  // collapses ("Размышления") unless the user toggled it explicitly.
  const [userOpen, setUserOpen] = useState<boolean | null>(null);
  const expanded = userOpen ?? live;
  const label = live
    ? t("chat.thinkingElapsed", { seconds: elapsed ?? 0 })
    : t("chat.reasoning");
  return (
    <div className={`reasoning${live ? " reasoning-live" : ""}`}>
      <button
        type="button"
        className="reasoning-toggle"
        aria-expanded={expanded}
        onClick={() => setUserOpen(!expanded)}
      >
        <span className="reasoning-caret" aria-hidden="true">
          {expanded ? "▾" : "▸"}
        </span>
        {label}
      </button>
      {expanded && <div className="reasoning-text">{text}</div>}
    </div>
  );
}

function CopyButton({ t, text }: { t: Translate; text: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      className="copy-button"
      onClick={() => {
        void navigator.clipboard
          .writeText(text)
          .then(() => {
            setCopied(true);
            window.setTimeout(() => setCopied(false), 1500);
          })
          .catch(() => undefined);
      }}
    >
      {copied ? t("chat.copied") : t("chat.copy")}
    </button>
  );
}

export function MessageList({ t, messages, thinking, elapsed, reasoning }: MessageListProps) {
  if (messages.length === 0) {
    return (
      <section className="messages" aria-label="messages">
        <p className="messages-empty">{t("chat.empty")}</p>
      </section>
    );
  }
  const thinkingLabel =
    elapsed !== undefined && elapsed !== null
      ? t("chat.thinkingElapsed", { seconds: elapsed })
      : t("chat.thinking");
  return (
    <section className="messages" aria-label="messages" aria-live="polite">
      {messages.map((m) => {
        const reasoningForMessage =
          m.role === "assistant" &&
          reasoning !== undefined &&
          reasoning !== null &&
          reasoning.requestId === m.id &&
          reasoning.text !== ""
            ? reasoning
            : null;
        return (
          <article key={m.id} className={`message message-${m.role}`}>
            {reasoningForMessage !== null && (
              <ReasoningBlock
                t={t}
                text={reasoningForMessage.text}
                live={reasoningForMessage.live}
                elapsed={elapsed ?? null}
              />
            )}
            <div className="message-body">
              {m.role === "assistant" ? (
                <ReactMarkdown remarkPlugins={[remarkGfm]}>{m.text}</ReactMarkdown>
              ) : (
                <p>{m.text}</p>
              )}
              {m.pending && m.text === "" && thinking && reasoningForMessage === null && (
                <p className="thinking">{thinkingLabel}</p>
              )}
            </div>
            {!m.pending && m.text !== "" && <CopyButton t={t} text={m.text} />}
          </article>
        );
      })}
    </section>
  );
}
