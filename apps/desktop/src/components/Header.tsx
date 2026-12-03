// Top bar of the chat column: provider/model switcher, model refresh and
// locale switch on the left, compact context chips on the right. No app
// title here — the native window title is the single source (no duplicate).

import { useState } from "react";
import type { ReasoningEffort } from "../api/chat";
import { effortOptionsFor } from "../api/chat";
import type { ModelInfoDto, ProviderDto } from "../api/state";
import { ContextBar } from "./ContextBar";
import { Skeleton } from "./Skeleton";
import type { ContextSummary } from "./ContextBar";
import type { Locale, MessageKey } from "../i18n";

export type Translate = (key: MessageKey, vars?: Record<string, string | number>) => string;

export type LocaleChoice = Locale | "system";

/** Localized label key per effort value (`auto` plus every provider level). */
const EFFORT_LABEL_KEYS: Record<ReasoningEffort, MessageKey> = {
  auto: "header.effortAuto",
  none: "header.effortNone",
  minimal: "header.effortMinimal",
  low: "header.effortLow",
  medium: "header.effortMedium",
  high: "header.effortHigh",
  xhigh: "header.effortXhigh",
  max: "header.effortMax",
};

interface HeaderProps {
  t: Translate;
  providers: ProviderDto[];
  providerId: string | null;
  model: string;
  models: ModelInfoDto[];
  modelsLoading: boolean;
  modelsError: string | null;
  summary: ContextSummary;
  /** True while a turn streams: selectors lock so a switch cannot orphan it. */
  streaming: boolean;
  /** Reasoning effort for the next turns (`auto` = provider default). */
  effort: ReasoningEffort;
  localeChoice: LocaleChoice;
  systemLocale: string;
  onProviderChange: (id: string) => void;
  onModelChange: (model: string) => void;
  onEffortChange: (effort: ReasoningEffort) => void;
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
    effort,
    localeChoice,
    systemLocale,
    onProviderChange,
    onModelChange,
    onEffortChange,
    onRefreshModels,
    onLocaleChange,
  } = props;
  const [search, setSearch] = useState({ providerId, query: "" });
  const query = search.providerId === providerId ? search.query : "";
  const normalized = query.trim().toLowerCase();
  const modelIds = Array.from(new Set(models.map((m) => m.id)));
  const matches = modelIds.filter((id) => id.toLowerCase().includes(normalized));
  // Keep the current selection visible even when it does not match.
  const modelOptions = matches.includes(model) ? matches : [model, ...matches];
  // The effort select follows the selected model: Auto first, then exactly
  // the levels that model reports (empty metadata → Auto only).
  const effortOptions = effortOptionsFor(model, models);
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
              onChange={(e) => {
                setSearch({ providerId: e.target.value, query: "" });
                onProviderChange(e.target.value);
              }}
            >
              {providers.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.label}
                </option>
              ))}
            </select>
          </label>
          {modelIds.length > 1 && (
            <label className="topbar-field model-search">
              <span className="visually-hidden">{t("header.searchModels")}</span>
              <input
                type="search"
                aria-label={t("header.searchModels")}
                placeholder={t("header.searchModels")}
                value={query}
                disabled={providerId === null || modelsLoading || streaming}
                onChange={(e) => setSearch({ providerId, query: e.target.value })}
              />
              {normalized !== "" && matches.length === 0 && (
                <span className="visually-hidden" role="status">{t("header.noModelMatches")}</span>
              )}
            </label>
          )}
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
          <label className="topbar-field">
            <span className="visually-hidden">{t("header.reasoning")}</span>
            <select
              aria-label={t("header.reasoning")}
              value={effort}
              disabled={streaming}
              onChange={(e) => onEffortChange(e.target.value as ReasoningEffort)}
            >
              {effortOptions.map((level) => (
                <option key={level} value={level}>
                  {t(EFFORT_LABEL_KEYS[level])}
                </option>
              ))}
            </select>
          </label>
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
      {modelsLoading && <div className="model-loading" role="status" aria-busy="true">
        <span>{t("header.modelsLoading")}</span><Skeleton lines={1} />
      </div>}
      {modelsError !== null && (
        <div className="inline-error" role="alert">
          <span>{t("header.modelsFailed")}</span>
          <details className="inline-details">
            <summary>{t("common.details")}</summary>
            <span>{modelsError}</span>
          </details>
        </div>
      )}
    </header>
  );
}
