// Top bar of the chat column: provider/model switcher, model refresh and
// locale switch on the left, compact context chips on the right. No app
// title here — the native window title is the single source (no duplicate).

import type { ProviderDto } from "../api/state";
import { ContextBar } from "./ContextBar";
import type { ContextSummary } from "./ContextBar";
import type { Locale, MessageKey } from "../i18n";

export type Translate = (key: MessageKey, vars?: Record<string, string | number>) => string;

export type LocaleChoice = Locale | "system";

interface HeaderProps {
  t: Translate;
  providers: ProviderDto[];
  providerId: string | null;
  model: string;
  models: string[];
  modelsLoading: boolean;
  modelsError: string | null;
  summary: ContextSummary;
  /** True while a turn streams: selectors lock so a switch cannot orphan it. */
  streaming: boolean;
  localeChoice: LocaleChoice;
  systemLocale: string;
  onProviderChange: (id: string) => void;
  onModelChange: (model: string) => void;
  onRefreshModels: () => void;
  onLocaleChange: (locale: LocaleChoice) => void;
}

export function Header(props: HeaderProps) {
  const {
    t,
    providers,
    providerId,
    model,
    models,
    modelsLoading,
    modelsError,
    summary,
    streaming,
    localeChoice,
    systemLocale,
    onProviderChange,
    onModelChange,
    onRefreshModels,
    onLocaleChange,
  } = props;
  const modelOptions = models.includes(model) ? models : [model, ...models];
  return (
    <header className="topbar">
      <div className="topbar-row">
        <div className="topbar-controls">
          <label className="topbar-field">
            <span className="visually-hidden">{t("header.provider")}</span>
            <select
              aria-label={t("header.provider")}
              value={providerId ?? ""}
              disabled={providers.length === 0 || streaming}
              onChange={(e) => onProviderChange(e.target.value)}
            >
              {providers.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.label}
                </option>
              ))}
            </select>
          </label>
          <label className="topbar-field">
            <span className="visually-hidden">{t("header.model")}</span>
            <select
              aria-label={t("header.model")}
              value={model}
              disabled={providerId === null || modelsLoading || streaming}
              onChange={(e) => onModelChange(e.target.value)}
            >
              {modelOptions.map((m) => (
                <option key={m} value={m}>
                  {m}
                </option>
              ))}
            </select>
          </label>
          <button
            type="button"
            className="icon-button"
            title={t("header.refreshModels")}
            aria-label={t("header.refreshModels")}
            disabled={providerId === null || modelsLoading || streaming}
            onClick={onRefreshModels}
          >
            ⟳
          </button>
        </div>
        <div className="topbar-side">
          <ContextBar t={t} summary={summary} />
          <label className="topbar-field">
            <span className="visually-hidden">{t("header.locale")}</span>
            <select
              aria-label={t("header.locale")}
              value={localeChoice}
              onChange={(e) => onLocaleChange(e.target.value as LocaleChoice)}
            >
              <option value="system">{t("header.localeSystem", { locale: systemLocale })}</option>
              <option value="en">English</option>
              <option value="ru">Русский</option>
              <option value="zh-CN">中文</option>
            </select>
          </label>
        </div>
      </div>
      {modelsError !== null && (
        <p className="inline-error" role="alert">
          {modelsError}
        </p>
      )}
    </header>
  );
}
