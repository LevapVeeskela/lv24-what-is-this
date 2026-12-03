// Markdown message list. react-markdown renders no raw HTML by default
// (no rehypeRaw), so embedded HTML is shown as text, never executed.
// Assistant turns carry an optional collapsible reasoning panel (`chat://reasoning`)
// above the answer; the pending placeholder shows a live elapsed timer.

import { memo, useEffect, useMemo, useRef, useState } from "react";
import type { ComponentProps } from "react";
import ReactMarkdown, { type ExtraProps } from "react-markdown";
import remarkGfm from "remark-gfm";
import type { ChatMessage } from "../api/chatReducer";
import type { Translate } from "./Header";
import { Skeleton } from "./Skeleton";
import { useReadAloud } from "./useReadAloud";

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

function CopyButton({
  t,
  text,
  className = "copy-button",
}: {
  t: Translate;
  text: string;
  className?: string;
}) {
  const [copied, setCopied] = useState(false);
  const resetTimer = useRef<number | null>(null);
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (resetTimer.current !== null) {
        window.clearTimeout(resetTimer.current);
      }
    };
  }, []);
  return (
    <button
      type="button"
      className={className}
      onClick={() => {
        void navigator.clipboard
          .writeText(text)
          .then(() => {
            if (!mounted.current) {
              return;
            }
            setCopied(true);
            if (resetTimer.current !== null) {
              window.clearTimeout(resetTimer.current);
            }
            resetTimer.current = window.setTimeout(() => {
              resetTimer.current = null;
              setCopied(false);
            }, 1500);
          })
          .catch(() => undefined);
      }}
    >
      {copied ? t("chat.copied") : t("chat.copy")}
    </button>
  );
}

/** Structural subset of a hast node (react-markdown passes the AST in
 * `node`); used to recover the raw code text of a fenced block. */
interface HastNodeLike {
  value?: string;
  children?: HastNodeLike[];
}

/** Concatenate the text values of a hast subtree. */
function textFromNode(node: HastNodeLike | undefined): string {
  if (node === undefined) {
    return "";
  }
  if (typeof node.value === "string") {
    return node.value;
  }
  if (Array.isArray(node.children)) {
    return node.children.map(textFromNode).join("");
  }
  return "";
}

type PreProps = ComponentProps<"pre"> & ExtraProps;

/** Fenced code block with a per-block Copy button (localized "Copied"). */
function CodeBlock({ t, children, node }: PreProps & { t: Translate }) {
  const code = textFromNode(node as HastNodeLike | undefined);
  return (
    <div className="code-block">
      <CopyButton t={t} text={code} className="copy-button code-copy" />
      <pre>{children}</pre>
    </div>
  );
}

// A streaming delta or timer tick must not reparse every previous answer.
const MarkdownBody = memo(function MarkdownBody({
  t,
  text,
}: {
  t: Translate;
  text: string;
}) {
  const markdownComponents = useMemo(
    () => ({
      pre: (props: PreProps) => <CodeBlock t={t} {...props} />,
      table: ({ children }: ComponentProps<"table">) =>
        <div className="markdown-table-scroll" tabIndex={0}><table>{children}</table></div>,
    }),
    [t],
  );
  return (
    <ReactMarkdown remarkPlugins={[remarkGfm]} components={markdownComponents}>
      {text}
    </ReactMarkdown>
  );
});

export function MessageList({ t, messages, thinking, elapsed, reasoning }: MessageListProps) {
  const speech=useReadAloud();
  useEffect(()=>{
    if(speech.state.id!==null && (thinking || !messages.some(m=>m.id===speech.state.id&&!m.pending)))speech.stop();
  },[messages,thinking,speech.state.id]);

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
    <section className="messages" aria-label="messages">
      {/* A single small live region: announce the turn state, not every
          coalesced streaming delta (the transcript itself is not live). */}
      <p className="visually-hidden" role="status" aria-live="polite">
        {thinking ? t("chat.thinking") : ""}
      </p>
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
                <MarkdownBody t={t} text={m.text} />
              ) : (
                <p>{m.text}</p>
              )}
              {m.pending && m.text === "" && thinking && reasoningForMessage === null && (
                <div className="response-loading" aria-busy="true"><p className="thinking">{thinkingLabel}</p><Skeleton lines={3} /></div>
              )}
            </div>
            {!m.pending && m.text !== "" && <div className="message-footer">
              <CopyButton t={t} text={m.text}/>
              {m.role==="assistant" && !thinking && <>
                <button type="button" className="copy-button voice-read" onClick={()=>{
                  if(speech.state.id===m.id && (speech.state.status==="starting"||speech.state.status==="speaking"))speech.stop();
                  else speech.read(m.id,m.text);
                }}>{t(speech.state.id===m.id && (speech.state.status==="starting"||speech.state.status==="speaking")?"voice.stop":"voice.read")}</button>
                {speech.state.id===m.id && speech.state.status!=="idle" && <span className="voice-status" aria-live="polite">{t(
                  speech.state.status==="starting"?"voice.starting":speech.state.status==="speaking"?"voice.speaking":speech.state.status==="unavailable"?"voice.unavailable":"voice.failed"
                )}</span>}
              </>}
            </div>}
          </article>
        );
      })}
    </section>
  );
}
