// Composer: fixed pill at the bottom. Enter sends, Shift+Enter inserts a
// newline (IME-guarded). Disabled without context; while streaming the send
// arrow becomes a stop button.

import { forwardRef, useEffect, useRef, useState } from "react";
import type { Translate } from "./Header";

interface ComposerProps {
  t: Translate;
  streaming: boolean;
  disabled: boolean;
  onSend: (prompt: string) => void;
  onStop: () => void;
  suggestion?: { text: string; id: string } | null;
}

export const Composer = forwardRef<HTMLTextAreaElement, ComposerProps>(function Composer(
  { t, streaming, disabled, onSend, onStop, suggestion },
  ref,
) {
  const [value, setValue] = useState("");
  const area = useRef<HTMLTextAreaElement | null>(null);
  useEffect(() => {
    if (suggestion != null) {
      setValue(suggestion.text);
      area.current?.focus();
    }
  }, [suggestion]);
  useEffect(() => {
    const el = area.current;
    if (el !== null) {
      el.style.height = "auto";
      el.style.height = `${Math.min(160, Math.max(52, el.scrollHeight))}px`;
    }
  }, [value]);
  const canSend = !disabled && !streaming && value.trim() !== "";
  return (
    <form
      className="composer"
      onSubmit={(e) => {
        e.preventDefault();
        if (!canSend) {
          return;
        }
        onSend(value.trim());
        setValue("");
      }}
    >
      <div className="composer-box">
        <textarea
          ref={el => { area.current = el; if (typeof ref === "function") ref(el); else if (ref) ref.current = el; }}
          aria-label={t("chat.placeholder")}
          placeholder={t("chat.placeholder")}
          value={value}
          disabled={disabled || streaming}
          rows={2}
          onChange={(e) => setValue(e.target.value)}
          onKeyDown={(e) => {
            // IME composition (CJK input) also produces Enter keydowns:
            // ignore them until the composition commits.
            const composing =
              e.nativeEvent.isComposing === true || e.keyCode === 229;
            if (e.key === "Enter" && !e.shiftKey && !composing) {
              e.preventDefault();
              if (!canSend) {
                return;
              }
              onSend(value.trim());
              setValue("");
            }
          }}
        />
        {streaming ? (
          <button
            type="button"
            className="composer-action stop"
            onClick={onStop}
            aria-label={t("chat.stop")}
            title={t("chat.stop")}
          >
            <span aria-hidden="true">■</span>
          </button>
        ) : (
          <button
            type="submit"
            className="composer-action send"
            disabled={!canSend}
            aria-label={t("chat.send")}
            title={t("chat.send")}
          >
            <span aria-hidden="true">↑</span>
          </button>
        )}
      </div>
      <p className="composer-hint">{t("chat.hint")}</p>
    </form>
  );
});
