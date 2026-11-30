// Markdown message list. react-markdown renders no raw HTML by default
// (no rehypeRaw), so embedded HTML is shown as text, never executed.

import { useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import type { ChatMessage } from "../api/chatReducer";
import type { Translate } from "./Header";

interface MessageListProps {
  t: Translate;
  messages: ChatMessage[];
  thinking: boolean;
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

export function MessageList({ t, messages, thinking }: MessageListProps) {
  if (messages.length === 0) {
    return (
      <section className="messages" aria-label="messages">
        <p className="messages-empty">{t("chat.empty")}</p>
      </section>
    );
  }
  return (
    <section className="messages" aria-label="messages" aria-live="polite">
      {messages.map((m) => (
        <article key={m.id} className={`message message-${m.role}`}>
          <div className="message-body">
            {m.role === "assistant" ? (
              <ReactMarkdown remarkPlugins={[remarkGfm]}>{m.text}</ReactMarkdown>
            ) : (
              <p>{m.text}</p>
            )}
            {m.pending && m.text === "" && thinking && (
              <p className="thinking">{t("chat.thinking")}</p>
            )}
          </div>
          {!m.pending && m.text !== "" && <CopyButton t={t} text={m.text} />}
        </article>
      ))}
    </section>
  );
}
