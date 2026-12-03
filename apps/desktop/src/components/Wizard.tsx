// First-run wizard: preset -> connection (base URL, model, key) -> finish
// (locale, menu install). Opens on zero providers or `app://open-setup`.
// An empty key is allowed (warning + manual model); the key can be added
// later in Settings. Skippable at every step.

import { useEffect, useState } from "react";
import type { Translate } from "./Header";
import { LoadingBlock } from "./Skeleton";
import { listPresets, setupComplete } from "../api/settings";
import type { PresetDto, ProviderInput } from "../api/settings";
import { previewModels } from "../api/settings";
import type { ModelInfoDto } from "../api/state";
import {
  isValidBaseUrl,
  keyWarningFor,
  normalizeApiKeySource,
  setupDefaultsForPreset,
} from "../api/validation";

interface WizardProps {
  t: Translate;
  systemLocale: string;
  onDone: (locale: string, menuWarning: string | null) => void;
  onClose: () => void;
}

type Step = "preset" | "details" | "finish";

export function Wizard({ t, systemLocale, onDone, onClose }: WizardProps) {
  const [presets, setPresets] = useState<PresetDto[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [step, setStep] = useState<Step>("preset");
  const [presetId, setPresetId] = useState<string | null>(null);
  const [providerId, setProviderId] = useState("openai");
  const [label, setLabel] = useState("OpenAI");
  const [baseUrl, setBaseUrl] = useState("https://api.openai.com/v1");
  const [model, setModel] = useState("");
  const [models, setModels] = useState<ModelInfoDto[]>([]);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [apiKey, setApiKey] = useState("env:OPENAI_API_KEY");
  const [secret, setSecret] = useState("");
  const [allowInsecureHttp, setAllowInsecureHttp] = useState(false);
  const [locale, setLocale] = useState("system");
  const [installMenu, setInstallMenu] = useState(true);
  // Explicit top-level opt-in (sparse MSIX, Developer Mode). The default is
  // the registry fallback, which works on every Windows build.
  const [topLevelMenu, setTopLevelMenu] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    listPresets()
      .then((list) => {
        if (!cancelled) {
          setPresets(list);
        }
      })
      .catch((err: unknown) => {
        if (!cancelled) {
          setLoadError(err instanceof Error ? err.message : String(err));
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const preset = presets?.find((p) => p.id === presetId) ?? null;

  function pickPreset(id: string): void {
    setPresetId(id);
    const found = presets?.find((p) => p.id === id);
    if (found !== undefined) {
      const defaults = setupDefaultsForPreset(found);
      setProviderId(defaults.id);
      setLabel(defaults.label);
      setBaseUrl(defaults.baseUrl);
      setApiKey(defaults.apiKey);
      setModel("");
      setModels([]);
      setSecret("");
      setError(null);
    }
  }

  /** Candidate input for a model preview: the typed form, never persisted. */
  function previewCandidate(): ProviderInput | null {
    if (preset === null) {
      return null;
    }
    const id = providerId.trim() === "" ? preset.id : providerId.trim();
    if (!isValidBaseUrl(preset.id === "custom" ? baseUrl : preset.baseUrl, allowInsecureHttp)) {
      setError(t("wizard.needsBaseUrl"));
      return null;
    }
    if (normalizeApiKeySource(apiKey).ok === false) {
      setError(t("wizard.keylessCloudWarning"));
      return null;
    }
    return {
      id,
      kind: preset.kind,
      label: label.trim() === "" ? preset.label : label.trim(),
      baseUrl: preset.id === "custom" ? baseUrl.trim() : preset.baseUrl,
      model: model.trim() === "" ? "preview" : model.trim(),
      apiKey: apiKey.trim(),
      contextWindow: preset.contextWindow,
      maxOutputTokens: preset.maxOutputTokens,
      allowInsecureHttp,
      headers: {},
      secret: secret !== "" ? secret : undefined,
      setAsDefault: false,
    };
  }

  async function refreshModels(): Promise<void> {
    setModelsLoading(true);
    setError(null);
    try {
      const candidate = previewCandidate();
      if (candidate !== null) {
        setModels(await previewModels(candidate));
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setModelsLoading(false);
    }
  }

  async function finish(): Promise<void> {
    if (preset === null) {
      setError(t("wizard.needsPreset"));
      return;
    }
    const trimmedBase = baseUrl.trim();
    if (preset.id === "custom" && !isValidBaseUrl(trimmedBase, allowInsecureHttp)) {
      setError(t("wizard.needsBaseUrl"));
      return;
    }
    if (model.trim() === "") {
      setError(t("wizard.needsModel"));
      return;
    }
    if (normalizeApiKeySource(apiKey).ok === false) {
      setError(t("wizard.keylessCloudWarning"));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const result = await setupComplete({
        preset: preset.id,
        id: providerId.trim() === "" ? preset.id : providerId.trim(),
        label: label.trim() === "" ? preset.label : label.trim(),
        baseUrl: preset.id === "custom" ? trimmedBase : preset.baseUrl,
        model: model.trim(),
        apiKey: apiKey.trim(),
        secret: secret !== "" ? secret : undefined,
        locale,
        allowInsecureHttp,
        installMenu,
        topLevelMenu,
      });
      onDone(result.state.locale, result.menuWarning);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  if (presets === null) {
    return (
      <section className="wizard" aria-label={t("wizard.title")}>
        <h2>{t("wizard.title")}</h2>
        {loadError !== null ? (
          <p className="inline-error" role="alert">
            {loadError}
          </p>
        ) : (
          <LoadingBlock label={t("app.loading")} lines={4} />
        )}
        <button type="button" onClick={onClose}>
          {t("common.skip")}
        </button>
      </section>
    );
  }

  const keyWarning = preset !== null ? keyWarningFor(apiKey, secret, preset.local) : null;

  return (
    <section className="wizard" aria-label={t("wizard.title")}>
      <div className="settings-head">
        <h2>{t("wizard.title")}</h2>
        <button type="button" onClick={onClose}>
          {t("common.skip")}
        </button>
      </div>
      <p className="wizard-system-locale">{t("header.localeSystem", { locale: systemLocale })}</p>

      {step === "preset" && (
        <fieldset>
          <legend>{t("wizard.presetStep")}</legend>
          <label>
            {t("wizard.preset")}
            <select
              value={presetId ?? ""}
              onChange={(e) => pickPreset(e.target.value)}
            >
              <option value="">—</option>
              {presets.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.label} ({p.id})
                </option>
              ))}
            </select>
          </label>
          <div className="form-row">
            <button type="button" disabled={preset === null} onClick={() => setStep("details")}>
              {t("common.next")}
            </button>
          </div>
        </fieldset>
      )}

      {step === "details" && preset !== null && (
        <fieldset>
          <legend>{t("wizard.detailsStep")}</legend>
          <label>
            {t("settings.id")}
            <input value={providerId} onChange={(e) => setProviderId(e.target.value)} />
          </label>
          <label>
            {t("settings.label")}
            <input value={label} onChange={(e) => setLabel(e.target.value)} />
          </label>
          {preset.id === "custom" && (
            <label>
              {t("wizard.baseUrl")}
              <input value={baseUrl} onChange={(e) => setBaseUrl(e.target.value)} />
            </label>
          )}
          <label>
            <input
              type="checkbox"
              checked={allowInsecureHttp}
              onChange={(e) => setAllowInsecureHttp(e.target.checked)}
            />{" "}
            {t("settings.allowInsecure")}
          </label>
          <label>
            {t("wizard.model")}
            <input
              value={model}
              list="wizard-models"
              onChange={(e) => setModel(e.target.value)}
            />
            <datalist id="wizard-models">
              {models.map((m) => (
                <option key={m.id} value={m.id} />
              ))}
            </datalist>
          </label>
          <label>
            {t("wizard.keySource")}
            <select value={apiKey} onChange={(e) => setApiKey(e.target.value)}>
              <option value="none">none</option>
              <option value="keyring">keyring</option>
              {preset.keyEnv !== null && <option value={`env:${preset.keyEnv}`}>{`env:${preset.keyEnv}`}</option>}
              {apiKey.startsWith("env:") && preset.keyEnv === null && (
                <option value={apiKey}>{apiKey}</option>
              )}
            </select>
          </label>
          <label>
            {t("wizard.secret")}
            <input
              type="password"
              autoComplete="new-password"
              value={secret}
              onChange={(e) => setSecret(e.target.value)}
            />
          </label>
          {keyWarning === "empty-key" && (
            <p className="inline-warning" role="alert">
              {t("wizard.emptyKeyWarning")}
            </p>
          )}
          {keyWarning === "keyless-cloud" && (
            <p className="inline-warning" role="alert">
              {t("wizard.keylessCloudWarning")}
            </p>
          )}
          <div className="form-row">
            <button type="button" onClick={() => setStep("preset")}>
              {t("common.back")}
            </button>
            <button type="button" disabled={modelsLoading} onClick={() => void refreshModels()}>
              {t("settings.refreshModels")}
            </button>
            <button type="button" onClick={() => setStep("finish")}>
              {t("common.next")}
            </button>
          </div>
        </fieldset>
      )}

      {step === "finish" && preset !== null && (
        <fieldset>
          <legend>{t("wizard.finishStep")}</legend>
          <label>
            {t("wizard.locale")}
            <select value={locale} onChange={(e) => setLocale(e.target.value)}>
              <option value="system">system</option>
              <option value="en">English</option>
              <option value="ru">Русский</option>
              <option value="zh-CN">中文</option>
            </select>
          </label>
          <label>
            <input
              type="checkbox"
              checked={installMenu}
              onChange={(e) => setInstallMenu(e.target.checked)}
            />{" "}
            {t("wizard.installMenu")}
          </label>
          {installMenu && (
            <>
              <p className="menu-explainer">{t("wizard.menuFallbackHint")}</p>
              <label>
                <input
                  type="checkbox"
                  checked={topLevelMenu}
                  onChange={(e) => setTopLevelMenu(e.target.checked)}
                />{" "}
                {t("wizard.topLevelMenu")}
              </label>
              {topLevelMenu && (
                <p className="menu-explainer">{t("wizard.topLevelExplanation")}</p>
              )}
            </>
          )}
          <div className="form-row">
            <button type="button" onClick={() => setStep("details")}>
              {t("common.back")}
            </button>
            <button type="button" disabled={busy} onClick={() => void finish()}>
              {busy ? t("settings.saving") : t("wizard.finish")}
            </button>
          </div>
        </fieldset>
      )}

      {error !== null && (
        <p className="inline-error" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
