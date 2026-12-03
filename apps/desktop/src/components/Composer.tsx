// Composer: fixed pill at the bottom. Enter sends, Shift+Enter inserts a
// newline (IME-guarded). Disabled without context; while streaming the send
// arrow becomes a stop button.

import { forwardRef, lazy, Suspense, useEffect, useRef, useState } from "react";
import type { Translate } from "./Header";

const VoiceInput=lazy(()=>import("./VoiceInput").then(m=>({default:m.VoiceInput})));

interface ComposerProps {
  t: Translate;
  streaming: boolean;
  disabled: boolean;
  onSend: (prompt: string) => void;
  onStop: () => void;
  suggestion?: { text: string; id: string } | null;
  voiceScope?: string;
}

export const Composer = forwardRef<HTMLTextAreaElement, ComposerProps>(function Composer(
  { t, streaming, disabled, onSend, onStop, suggestion, voiceScope },
  ref,
) {
  const [value, setValue] = useState("");
  const [voiceOpen,setVoiceOpen]=useState(false);
  const [voiceBusy,setVoiceBusy]=useState(false);
  useEffect(()=>{setVoiceOpen(false);setVoiceBusy(false);},[voiceScope]);
  useEffect(()=>{if(disabled||streaming){setVoiceOpen(false);}},[disabled,streaming]);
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
  const canSend = !disabled && !streaming && !voiceBusy && value.trim() !== "";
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
      {voiceOpen && !disabled && !streaming && <Suspense fallback={<p>{t("app.loading")}</p>}><VoiceInput key={voiceScope} t={t} disabled={disabled||streaming} onBusy={setVoiceBusy}
        onClose={()=>setVoiceOpen(false)} onTranscript={text=>{setValue(prev=>prev?prev+" "+text:text);area.current?.focus();}}/></Suspense>}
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
        {!streaming && <button type="button" className="composer-action voice-mic" disabled={disabled} aria-label={t("voice.input")} aria-pressed={voiceOpen} title={t("voice.input")} onClick={()=>setVoiceOpen(open=>!open)}>
          <svg aria-hidden="true" width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round"><rect x="9" y="2" width="6" height="12" rx="3"/><path d="M5 10v2a7 7 0 0 0 14 0v-2M12 19v3M9 22h6"/></svg>
        </button>}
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
