import type { Translate } from "./Header";
import type { MessageKey } from "../i18n";
import { LoadingBlock } from "./Skeleton";

const suggestions: { title: MessageKey; prompt: MessageKey; icon: string }[] = [
  { title: "welcome.overview", prompt: "welcome.overviewPrompt", icon: "01" },
  { title: "welcome.review", prompt: "welcome.reviewPrompt", icon: "02" },
  { title: "welcome.next", prompt: "welcome.nextPrompt", icon: "03" },
];

export function Welcome({ t, hasContext, busy, onPrompt, onSettings }: {
  t: Translate; hasContext: boolean; busy: boolean;
  onPrompt: (prompt: string) => void; onSettings: () => void;
}) {
  return <section className="welcome" aria-label={t("welcome.title")}>
    <div className="welcome-emblem" aria-hidden="true">?</div>
    <span className="welcome-eyebrow">{t("welcome.title")}</span>
    <h1 className="messages-empty">{t("chat.empty")}</h1>
    {busy ? <LoadingBlock label={t("context.preparing")} lines={3} /> :
      <p className="welcome-description">{t(hasContext ? "welcome.ready" : "welcome.drop")}</p>}
    {!busy && hasContext && <div className="suggestion-grid">
      {suggestions.map(item => <button key={item.title} type="button" className="suggestion-card"
        onClick={() => onPrompt(t(item.prompt))}>
        <span className="suggestion-index" aria-hidden="true">{item.icon}</span>
        <strong>{t(item.title)}</strong>
        <span>{t(item.prompt)}</span>
      </button>)}
    </div>}
    {!busy && !hasContext && <div className="welcome-drop">
      <strong>{t("welcome.dropTitle")}</strong>
      <span>{t("welcome.explorer")}</span>
      <button type="button" className="link-button" onClick={onSettings}>{t("welcome.configure")}</button>
    </div>}
    <p className="welcome-privacy">{t("welcome.privacy")}</p>
  </section>;
}
