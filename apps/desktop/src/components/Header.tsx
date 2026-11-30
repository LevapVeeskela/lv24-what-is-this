// Header: localized title, provider/model switcher, context size, locale
// switch, new-chat and settings shortcuts.

import type { ProviderDto } from "../api/state";
import type { Locale } from "../i18n";
import type { MessageKey } from "../i18n";

export type Translate = (key: MessageKey, vars?: Record<string, string | number>) => string;

export type LocaleChoice = Locale | "system";

interface HeaderProps {
  t: Translate;
  title: string;
  providers: ProviderDto[];
  providerId: string | null;
  model: string;
  models: string[];
  modelsLoading: boolean;
  modelsError: string | null;
  contextLabel: string;
  /** True while a turn streams: selectors lock so a switch cannot orphan it. */
  streaming: boolean;
  localeChoice: LocaleChoice;
  systemLocale: string;
  onProviderChange: (id: string) => void;
  onModelChange: (model: string) => void;
  onRefreshModels: () => void;
  onLocaleChange: (locale: LocaleChoice) => void;
  onNewChat: () => void;
  onOpenSettings: () => void;
}

export function Header(props: HeaderProps) {
  const {
    t,
    title,
    providers,
    providerId,
    model,
    models,
    modelsLoading,
    modelsError,
    contextLabel,
    streaming,
    localeChoice,
    systemLocale,
    onProviderChange,
    onModelChange,
    onRefreshModels,
    onLocaleChange,
    onNewChat,
    onOpenSettings,
  } = props;
  const modelOptions = models.includes(model) ? models : [model, ...models];
  return (
    <header className="header">
      <h1>{title}</h1>
      <div className="header-controls">
        <label>
          {t("header.provider")}{" "}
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
        <label>
          {t("header.model")}{" "}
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
          title={t("header.refreshModels")}
          aria-label={t("header.refreshModels")}
          disabled={providerId === null || modelsLoading || streaming}
          onClick={onRefreshModels}
        >
          ⟳
        </button>
        <span className="context-size" title={contextLabel}>
          {contextLabel}
        </span>
        <label>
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
        <button type="button" onClick={onNewChat}>
          {t("header.newChat")}
        </button>
        <button type="button" onClick={onOpenSettings} aria-label={t("header.settings")}>
          ⚙
        </button>
      </div>
      {modelsError !== null && (
        <p className="inline-error" role="alert">
          {modelsError}
        </p>
      )}
    </header>
  );
}
