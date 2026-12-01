// Settings view: providers (CRUD, key state, test, models, default),
// context budgets, appearance and the Explorer menu. All writes go through
// the backend user layer; the key input is write-only and never echoed.

import { useEffect, useState } from "react";
import type { Translate } from "./Header";
import type { AppStateDto, ModelInfoDto, ProviderDto } from "../api/state";
import { listModels } from "../api/chat";
import {
  installMenu,
  previewModels,
  removeProvider,
  saveProvider,
  saveSettings,
  setDefaultProvider,
  settingsFromDto,
  testProvider,
  uninstallMenu,
} from "../api/settings";
import type { ProviderInput } from "../api/settings";
import {
  formatHeaders,
  isValidBaseUrl,
  normalizeApiKeySource,
  parseExtraIgnore,
  parseHeaders,
} from "../api/validation";

interface SettingsProps {
  t: Translate;
  dto: AppStateDto;
  onState: (dto: AppStateDto) => void;
  onClose: () => void;
}

interface EditorState {
  id: string;
  label: string;
  kind: string;
  baseUrl: string;
  model: string;
  apiKeyMode: "none" | "keyring" | "env";
  envName: string;
  secret: string;
  clearKey: boolean;
  allowInsecureHttp: boolean;
  headersText: string;
  contextWindow: string;
  maxOutputTokens: string;
  setAsDefault: boolean;
}

function editorFor(p: ProviderDto): EditorState {
  const env = p.apiKeySource.startsWith("env:") ? p.apiKeySource.slice(4) : "";
  const mode: EditorState["apiKeyMode"] = p.apiKeySource.startsWith("env:")
    ? "env"
    : p.apiKeySource === "keyring"
      ? "keyring"
      : "none";
  return {
    id: p.id,
    label: p.label,
    kind: p.kind,
    baseUrl: p.baseUrl,
    model: p.model,
    apiKeyMode: mode,
    envName: env,
    secret: "",
    clearKey: false,
    allowInsecureHttp: p.allowInsecureHttp,
    headersText: formatHeaders(p.headers),
    contextWindow: p.contextWindow !== null ? String(p.contextWindow) : "",
    maxOutputTokens: String(p.maxOutputTokens),
    setAsDefault: false,
  };
}

function blankEditor(): EditorState {
  return {
    id: "",
    label: "",
    kind: "openai_compat",
    baseUrl: "http://127.0.0.1:11434/v1",
    model: "",
    apiKeyMode: "none",
    envName: "",
    secret: "",
    clearKey: false,
    allowInsecureHttp: false,
    headersText: "",
    contextWindow: "",
    maxOutputTokens: "4096",
    setAsDefault: true,
  };
}

export function Settings({ t, dto, onState, onClose }: SettingsProps) {
  const [editing, setEditing] = useState<EditorState | null>(null);
  const [isNew, setIsNew] = useState(false);
  const [busy, setBusy] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [testState, setTestState] = useState<Record<string, string>>({});
  const [models, setModels] = useState<ModelInfoDto[]>([]);
  const [form, setForm] = useState(() => settingsForm(dto));
  const [savedNote, setSavedNote] = useState<string | null>(null);

  useEffect(() => {
    setForm(settingsForm(dto));
  }, [dto]);

  const writable = dto.configWritable;

  function fail(err: unknown, fallback: string): void {
    setFormError(err instanceof Error ? err.message : typeof err === "string" ? err : fallback);
  }

  /** Runs `fn`, applying the returned state. Resolves `true` on success,
   *  `false` on failure — callers gate follow-ups (close editor, show the
   *  saved note) on success so failures never look like saves. */
  async function run(fn: () => Promise<AppStateDto>): Promise<boolean> {
    setBusy(true);
    setFormError(null);
    try {
      onState(await fn());
      return true;
    } catch (err) {
      fail(err, "save failed");
      return false;
    } finally {
      setBusy(false);
    }
  }

  function startAdd(): void {
    setEditing(blankEditor());
    setIsNew(true);
    setModels([]);
    setFormError(null);
  }

  function startEdit(p: ProviderDto): void {
    setEditing(editorFor(p));
    setIsNew(false);
    setModels([]);
    setFormError(null);
  }

  function editorInput(reportErrors = true): ProviderInput | null {
    if (editing === null) {
      return null;
    }
    const failInput = (message: string): null => {
      if (reportErrors) {
        setFormError(message);
      }
      return null;
    };
    if (editing.id.trim() === "" || editing.model.trim() === "" || editing.baseUrl.trim() === "") {
      return failInput("id, base URL and model are required");
    }
    if (!isValidBaseUrl(editing.baseUrl, editing.allowInsecureHttp)) {
      return failInput("invalid base URL (https, or loopback/allowed http)");
    }
    const apiKey =
      editing.apiKeyMode === "env" ? `env:${editing.envName.trim()}` : editing.apiKeyMode;
    if (normalizeApiKeySource(apiKey).ok === false) {
      return failInput("invalid key source");
    }
    const headers = parseHeaders(editing.headersText);
    if (headers.ok === false) {
      return failInput(headers.error);
    }
    const maxOutput = Number(editing.maxOutputTokens);
    if (!Number.isInteger(maxOutput) || maxOutput <= 0) {
      return failInput("max output tokens must be positive");
    }
    const contextWindow =
      editing.contextWindow.trim() === "" ? null : Number(editing.contextWindow);
    if (contextWindow !== null && (!Number.isInteger(contextWindow) || contextWindow <= 0)) {
      return failInput("context window must be positive");
    }
    return {
      id: editing.id.trim(),
      kind: editing.kind,
      label: editing.label.trim() === "" ? editing.id.trim() : editing.label.trim(),
      baseUrl: editing.baseUrl.trim(),
      model: editing.model.trim(),
      apiKey,
      contextWindow,
      maxOutputTokens: maxOutput,
      allowInsecureHttp: editing.allowInsecureHttp,
      headers: headers.value,
      secret: editing.clearKey ? "" : editing.secret !== "" ? editing.secret : undefined,
      setAsDefault: editing.setAsDefault,
    };
  }

  /** Build the candidate input for a model refresh (saved or not). */
  function refreshCandidate(): ProviderInput | null {
    if (editing === null) {
      return null;
    }
    const saved = dto.providers.find((p) => p.id === editing.id);
    const input = editorInput(false);
    if (input !== null) {
      return input;
    }
    // Fall back to the stored provider so a refresh never needs a valid
    // half-typed form: only reachable when the editor has errors.
    if (saved === undefined) {
      return null;
    }
    return {
      id: saved.id,
      kind: saved.kind,
      label: saved.label,
      baseUrl: saved.baseUrl,
      model: saved.model,
      apiKey: saved.apiKeySource,
      contextWindow: saved.contextWindow,
      maxOutputTokens: saved.maxOutputTokens,
      allowInsecureHttp: saved.allowInsecureHttp,
      headers: saved.headers,
      secret: undefined,
      setAsDefault: false,
    };
  }

  async function refreshEditorModels(): Promise<void> {
    if (editing === null) {
      return;
    }
    if (isNew) {
      // New providers have nothing saved: preview against the typed form
      // (validation errors are reported) so refresh works on first run.
      const input = editorInput();
      if (input === null) {
        return;
      }
      setBusy(true);
      try {
        setModels(await previewModels(input));
      } catch (err) {
        fail(err, "model list failed");
      } finally {
        setBusy(false);
      }
      return;
    }
    const candidate = refreshCandidate();
    if (candidate === null) {
      return;
    }
    setBusy(true);
    try {
      setModels(await listModels(candidate.id, true));
    } catch (err) {
      fail(err, "model list failed");
    } finally {
      setBusy(false);
    }
  }

  const menuBits: string[] = [];
  if (dto.menuStatus.installed) {
    menuBits.push(t("settings.menuInstalled"));
    if (dto.menuStatus.topLevel) {
      menuBits.push(t("settings.menuTopLevel"));
    }
    if (dto.menuStatus.fallback) {
      menuBits.push(t("settings.menuFallback"));
    }
  } else {
    menuBits.push(t("settings.menuAbsent"));
  }
  menuBits.push(
    dto.menuStatus.cachePresent ? t("settings.menuCache") : t("settings.menuNoCache"),
  );

  return (
    <section className="settings" aria-label={t("settings.title")}>
      <div className="settings-head">
        <h2>{t("settings.title")}</h2>
        <button type="button" onClick={onClose}>
          {t("common.close")}
        </button>
      </div>
      {!writable && (
        <p className="inline-error" role="alert">
          {t("settings.notWritable", { message: dto.loadError ?? "" })}
        </p>
      )}

      <h3>{t("settings.providers")}</h3>
      <ul className="provider-list">
        {dto.providers.map((p) => (
          <li key={p.id} className="provider-row">
            <span className="provider-name">
              {p.label} ({p.id})
            </span>
            <span className="provider-meta">
              {p.kind} · {p.model}
              {p.local ? " · local" : ""}
            </span>
            <span className={`key-badge ${p.hasKey ? "key-ok" : "key-missing"}`}>
              {p.hasKey ? t("settings.keyPresent") : t("settings.keyMissing")}
            </span>
            {dto.defaultProvider === p.id && (
              <span className="default-badge">{t("settings.isDefault")}</span>
            )}
            <span className="provider-actions">
              <button
                type="button"
                disabled={busy}
                onClick={() => {
                  setBusy(true);
                  testProvider(p.id)
                    .then((r) =>
                      setTestState((prev) => ({ ...prev, [p.id]: r.message })),
                    )
                    .catch((err: unknown) =>
                      setTestState((prev) => ({
                        ...prev,
                        [p.id]: err instanceof Error ? err.message : String(err),
                      })),
                    )
                    .finally(() => setBusy(false));
                }}
              >
                {t("settings.test")}
              </button>
              {dto.defaultProvider !== p.id && (
                <button
                  type="button"
                  disabled={busy || !writable}
                  onClick={() => void run(() => setDefaultProvider(p.id))}
                >
                  {t("settings.makeDefault")}
                </button>
              )}
              <button type="button" disabled={busy} onClick={() => startEdit(p)}>
                {t("common.edit")}
              </button>
              <button
                type="button"
                disabled={busy || !writable}
                onClick={() => {
                  if (window.confirm(t("settings.removeConfirm", { id: p.id }))) {
                    void run(() => removeProvider(p.id));
                  }
                }}
              >
                {t("common.delete")}
              </button>
            </span>
            {testState[p.id] !== undefined && (
              <span className="test-result">{testState[p.id]}</span>
            )}
          </li>
        ))}
      </ul>
      <button type="button" disabled={busy || !writable} onClick={startAdd}>
        {t("common.add")}
      </button>

      {editing !== null && (
        <form
          className="provider-form"
          onSubmit={(e) => {
            e.preventDefault();
            const input = editorInput();
            if (input !== null) {
              void run(() => saveProvider(input)).then((ok) => {
                if (ok) {
                  setEditing(null);
                }
              });
            }
          }}
        >
          <h4>{isNew ? t("settings.addProvider") : t("settings.editProvider")}</h4>
          <label>
            {t("settings.id")}
            <input
              value={editing.id}
              disabled={!isNew}
              onChange={(e) => setEditing({ ...editing, id: e.target.value })}
            />
          </label>
          <label>
            {t("settings.label")}
            <input
              value={editing.label}
              onChange={(e) => setEditing({ ...editing, label: e.target.value })}
            />
          </label>
          <label>
            {t("settings.kind")}
            <select
              value={editing.kind}
              onChange={(e) => setEditing({ ...editing, kind: e.target.value })}
            >
              <option value="openai_compat">openai_compat</option>
              <option value="anthropic">anthropic</option>
              <option value="gemini">gemini</option>
            </select>
          </label>
          <label>
            {t("settings.baseUrl")}
            <input
              value={editing.baseUrl}
              onChange={(e) => setEditing({ ...editing, baseUrl: e.target.value })}
            />
          </label>
          <label>
            <input
              type="checkbox"
              checked={editing.allowInsecureHttp}
              onChange={(e) => setEditing({ ...editing, allowInsecureHttp: e.target.checked })}
            />{" "}
            {t("settings.allowInsecure")}
          </label>
          <label>
            {t("settings.headers")}
            <textarea
              rows={2}
              value={editing.headersText}
              onChange={(e) => setEditing({ ...editing, headersText: e.target.value })}
            />
          </label>
          <label>
            {t("settings.model")}
            <input
              value={editing.model}
              list="settings-models"
              onChange={(e) => setEditing({ ...editing, model: e.target.value })}
            />
            <datalist id="settings-models">
              {models.map((m) => (
                <option key={m.id} value={m.id} />
              ))}
            </datalist>
          </label>
          <button type="button" disabled={busy} onClick={() => void refreshEditorModels()}>
            {t("settings.refreshModels")}
          </button>
          <label>
            {t("settings.apiKey")}
            <select
              value={editing.apiKeyMode}
              onChange={(e) =>
                setEditing({
                  ...editing,
                  apiKeyMode: e.target.value as EditorState["apiKeyMode"],
                })
              }
            >
              <option value="none">none</option>
              <option value="keyring">keyring</option>
              <option value="env">env:NAME</option>
            </select>
          </label>
          {editing.apiKeyMode === "env" && (
            <label>
              env:NAME
              <input
                value={editing.envName}
                onChange={(e) => setEditing({ ...editing, envName: e.target.value })}
              />
            </label>
          )}
          <label>
            {t("settings.secretLabel")}
            <input
              type="password"
              autoComplete="new-password"
              value={editing.secret}
              placeholder={t("settings.secretPlaceholder")}
              onChange={(e) => setEditing({ ...editing, secret: e.target.value })}
            />
          </label>
          {!isNew && (
            <label>
              <input
                type="checkbox"
                checked={editing.clearKey}
                onChange={(e) => setEditing({ ...editing, clearKey: e.target.checked })}
              />{" "}
              {t("settings.clearKey")}
            </label>
          )}
          <label>
            {t("settings.contextWindow")}
            <input
              inputMode="numeric"
              value={editing.contextWindow}
              onChange={(e) => setEditing({ ...editing, contextWindow: e.target.value })}
            />
          </label>
          <label>
            {t("settings.maxOutput")}
            <input
              inputMode="numeric"
              value={editing.maxOutputTokens}
              onChange={(e) => setEditing({ ...editing, maxOutputTokens: e.target.value })}
            />
          </label>
          <label>
            <input
              type="checkbox"
              checked={editing.setAsDefault}
              onChange={(e) => setEditing({ ...editing, setAsDefault: e.target.checked })}
            />{" "}
            {t("settings.makeDefault")}
          </label>
          {formError !== null && (
            <p className="inline-error" role="alert">
              {formError}
            </p>
          )}
          <div className="form-row">
            <button type="submit" disabled={busy || !writable}>
              {t("common.save")}
            </button>
            <button type="button" onClick={() => setEditing(null)}>
              {t("common.cancel")}
            </button>
          </div>
        </form>
      )}

      <h3>{t("settings.budgets")}</h3>
      <form
        className="budgets-form"
        onSubmit={(e) => {
          e.preventDefault();
          setSavedNote(null);
          void run(() =>
            saveSettings(
              settingsFromDto(dto, {
                maxFiles: Number(form.maxFiles),
                maxFileBytes: Number(form.maxFileBytes),
                maxTotalBytes: Number(form.maxTotalBytes),
                maxContextTokens:
                  form.maxContextTokens.trim() === "" ? null : Number(form.maxContextTokens),
                useGitignore: form.useGitignore,
                skipSecretFiles: form.skipSecretFiles,
                extraIgnore: parseExtraIgnore(form.extraIgnore),
                locale: form.locale,
                theme: form.theme,
                menuEnabled: form.menuEnabled,
                menuShowSettingsItem: form.menuShowSettingsItem,
              }),
            ),
          ).then((ok) => {
            if (ok) {
              setSavedNote(t("settings.saved"));
            }
          });
        }}
      >
        <label>
          {t("settings.maxFiles")}
          <input
            inputMode="numeric"
            value={form.maxFiles}
            onChange={(e) => setForm({ ...form, maxFiles: e.target.value })}
          />
        </label>
        <label>
          {t("settings.maxFileBytes")}
          <input
            inputMode="numeric"
            value={form.maxFileBytes}
            onChange={(e) => setForm({ ...form, maxFileBytes: e.target.value })}
          />
        </label>
        <label>
          {t("settings.maxTotalBytes")}
          <input
            inputMode="numeric"
            value={form.maxTotalBytes}
            onChange={(e) => setForm({ ...form, maxTotalBytes: e.target.value })}
          />
        </label>
        <label>
          {t("settings.maxContextTokens")}
          <input
            inputMode="numeric"
            value={form.maxContextTokens}
            placeholder={t("settings.maxContextPlaceholder")}
            onChange={(e) => setForm({ ...form, maxContextTokens: e.target.value })}
          />
        </label>
        <label>
          <input
            type="checkbox"
            checked={form.useGitignore}
            onChange={(e) => setForm({ ...form, useGitignore: e.target.checked })}
          />{" "}
          {t("settings.useGitignore")}
        </label>
        <label>
          <input
            type="checkbox"
            checked={form.skipSecretFiles}
            onChange={(e) => setForm({ ...form, skipSecretFiles: e.target.checked })}
          />{" "}
          {t("settings.skipSecrets")}
        </label>
        <label>
          {t("settings.extraIgnore")}
          <textarea
            rows={3}
            value={form.extraIgnore}
            onChange={(e) => setForm({ ...form, extraIgnore: e.target.value })}
          />
        </label>
        <h3>{t("settings.appearance")}</h3>
        <label>
          {t("settings.locale")}
          <select
            value={form.locale}
            onChange={(e) => setForm({ ...form, locale: e.target.value })}
          >
            <option value="system">system</option>
            <option value="en">English</option>
            <option value="ru">Русский</option>
            <option value="zh-CN">中文</option>
          </select>
        </label>
        <label>
          {t("settings.theme")}
          <select
            value={form.theme}
            onChange={(e) => setForm({ ...form, theme: e.target.value })}
          >
            <option value="system">{t("settings.themeSystem")}</option>
            <option value="light">{t("settings.themeLight")}</option>
            <option value="dark">{t("settings.themeDark")}</option>
          </select>
        </label>
        <h3>{t("settings.menu")}</h3>
        <label>
          <input
            type="checkbox"
            checked={form.menuEnabled}
            onChange={(e) => setForm({ ...form, menuEnabled: e.target.checked })}
          />{" "}
          {t("settings.menuEnabled")}
        </label>
        <label>
          <input
            type="checkbox"
            checked={form.menuShowSettingsItem}
            onChange={(e) => setForm({ ...form, menuShowSettingsItem: e.target.checked })}
          />{" "}
          {t("settings.menuShowSettings")}
        </label>
        <p className="menu-status">
          {t("settings.menuStatus", { status: menuBits.join(" · ") })}
        </p>
        <div className="form-row">
          <button type="submit" disabled={busy || !writable}>
            {busy ? t("settings.saving") : t("settings.save")}
          </button>
          {savedNote !== null && <span className="saved-note">{savedNote}</span>}
        </div>
      </form>

      <div className="form-row">
        <button
          type="button"
          disabled={busy || !writable}
          onClick={() => void run(() => installMenu(true, true))}
        >
          {t("settings.installMenu")}
        </button>
        <button
          type="button"
          disabled={busy || !writable}
          onClick={() => void run(() => uninstallMenu())}
        >
          {t("settings.uninstallMenu")}
        </button>
      </div>
      {formError !== null && (
        <p className="inline-error" role="alert">
          {formError}
        </p>
      )}
    </section>
  );
}

function settingsForm(dto: AppStateDto): {
  maxFiles: string;
  maxFileBytes: string;
  maxTotalBytes: string;
  maxContextTokens: string;
  useGitignore: boolean;
  skipSecretFiles: boolean;
  extraIgnore: string;
  locale: string;
  theme: string;
  menuEnabled: boolean;
  menuShowSettingsItem: boolean;
} {
  return {
    maxFiles: String(dto.maxFiles),
    maxFileBytes: String(dto.maxFileBytes),
    maxTotalBytes: String(dto.maxTotalBytes),
    maxContextTokens: dto.maxContextTokens !== null ? String(dto.maxContextTokens) : "",
    useGitignore: dto.useGitignore,
    skipSecretFiles: dto.skipSecretFiles,
    extraIgnore: dto.extraIgnore.join("\n"),
    locale: dto.localeSetting,
    theme: dto.theme,
    menuEnabled: dto.menuEnabled,
    menuShowSettingsItem: dto.menuShowSettingsItem,
  };
}
