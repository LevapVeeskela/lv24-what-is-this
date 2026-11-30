// Composer: Enter sends, Shift+Enter inserts a newline. Disabled without
// context; while streaming it becomes a Stop button.

import { forwardRef, useState } from "react";
import type { Translate } from "./Header";

interface ComposerProps {
  t: Translate;
  streaming: boolean;
  disabled: boolean;
  onSend: (prompt: string) => void;
  onStop: () => void;
}

export const Composer = forwardRef<HTMLTextAreaElement, ComposerProps>(function Composer(
  { t, streaming, disabled, onSend, onStop },
  ref,
) {
  const [value, setValue] = useState("");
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
      <textarea
        ref={ref}
        aria-label={t("chat.placeholder")}
        placeholder={t("chat.placeholder")}
        value={value}
        disabled={disabled || streaming}
        rows={3}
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
        <button type="button" onClick={onStop}>
          {t("chat.stop")}
        </button>
      ) : (
        <button type="submit" disabled={!canSend}>
          {t("chat.send")}
        </button>
      )}
    </form>
  );
});
