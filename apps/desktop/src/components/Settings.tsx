// Settings view: providers (CRUD, key state, test, models, default),
// context budgets, appearance and the Explorer menu. All writes go through
// the backend user layer; the key input is write-only and never echoed.

import { useEffect, useState } from "react";
import type { Translate } from "./Header";
import { LoadingBlock } from "./Skeleton";
import type { AppStateDto, ModelInfoDto, ProviderDto } from "../api/state";
import { listModels } from "../api/chat";
import {
  discoverLocalProviders,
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
import type { DiscoveredProvider, ProviderInput } from "../api/settings";
import { applyUpdate, checkForUpdates } from "../api/update";
import type { UpdateCheckDto } from "../api/update";
import {
  formatHeaders,
  isValidBaseUrl,
  normalizeApiKeySource,
  parseExtraIgnore,
  parseHeaders,
} from "../api/validation";

const DISCOVERY_STATUS_KEYS = {
  available: "settings.discoveryAvailable",
  empty: "settings.discoveryEmpty",
  auth_required: "settings.discoveryAuth",
  unreachable: "settings.discoveryUnreachable",
  invalid_response: "settings.discoveryInvalid",
  http_error: "settings.discoveryHttp",
} as const satisfies Record<DiscoveredProvider["status"], Parameters<Translate>[0]>;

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

/** True when the draft targets the same endpoint, headers and key source as
 * the saved provider. An unchanged draft may refresh through the saved config
 * (which also writes the model cache); anything else must preview the draft. */
function sameModelTarget(input: ProviderInput, saved: ProviderDto): boolean {
  if (
    input.kind !== saved.kind ||
    input.baseUrl !== saved.baseUrl ||
    input.allowInsecureHttp !== saved.allowInsecureHttp ||
    input.apiKey !== saved.apiKeySource ||
    input.secret !== undefined
  ) {
    return false;
  }
  const draftKeys = Object.keys(input.headers).sort();
  const savedKeys = Object.keys(saved.headers).sort();
  return (
    draftKeys.length === savedKeys.length &&
    draftKeys.every((key, index) => key === savedKeys[index] && input.headers[key] === saved.headers[key])
  );
}

export function Settings({ t, dto, onState, onClose }: SettingsProps) {
  const [editing, setEditing] = useState<EditorState | null>(null);
  const [isNew, setIsNew] = useState(false);
  const [busy, setBusy] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [testState, setTestState] = useState<Record<string, string>>({});
  const [models, setModels] = useState<ModelInfoDto[]>([]);
  const [discovered, setDiscovered] = useState<DiscoveredProvider[] | null>(null);
  const [discoveryBusy, setDiscoveryBusy] = useState(false);
  const [discoveryFailed, setDiscoveryFailed] = useState(false);
  const [form, setForm] = useState(() => settingsForm(dto));
  const [savedNote, setSavedNote] = useState<string | null>(null);
  // Explicit top-level menu opt-in: unchecked installs the registry fallback.
  const [topLevelMenu, setTopLevelMenu] = useState(false);
  // Recovery guidance when the provider saved but its key did not, or its
  // stored key could not be removed (distinct wording per operation).
  const [keychainIssue, setKeychainIssue] = useState<"write" | "clear" | null>(null);
  // Post-delete note about the keychain entry that is not removed.
  const [providerNote, setProviderNote] = useState<string | null>(null);
  // Explicit update check (Settings action); the result is local to this view.
  const [updateCheck, setUpdateCheck] = useState<UpdateCheckDto | null>(null);
  const [updateBusy, setUpdateBusy] = useState(false);
  const [updateApply, setUpdateApply] = useState<"idle" | "applying" | "restarting">("idle");
  const [updateError, setUpdateError] = useState<string | null>(null);

  useEffect(() => {
    setForm(settingsForm(dto));
  }, [dto]);

  const writable = dto.configWritable;
  // Provider editing starts from the user layer: an overlay-provided or
  // overlay-overridden provider must not be promoted into the user file by a
  // plain save (package 2A contract).
  const userConfig = dto.userConfig ?? null;
  // Strict user-layer view: when the backend sends `userConfig`, an empty
  // user layer means "none". Never fall back to the merged/overlay values —
  // that would show (and later persist) the overlay's providers or default.
  // A null `userConfig` is the legacy backend case with only merged fields.
  const providers = userConfig !== null ? (userConfig.providers ?? []) : dto.providers;
  const defaultProvider =
    userConfig !== null ? userConfig.defaultProvider : dto.defaultProvider;

  /** Classify a save failure as a keychain write/clear problem. The backend
   * has no error code: the write path uses the stable
   * "keychain write failed" phrase, while a clear failure is only known from
   * the intent we sent (`secret: ""`), so a broad "keychain" match is used
   * only there. */
  function keychainIssueFor(
    message: string,
    intent: "write" | "clear" | null,
  ): "write" | "clear" | null {
    if (/keychain write failed/i.test(message)) {
      return "write";
    }
    if (
      intent === "clear" &&
      /keychain|keyring|credential|secret service|delete.*entry|entry.*delete/i.test(message)
    ) {
      return "clear";
    }
    return null;
  }

  function fail(
    err: unknown,
    fallback: string,
    intent: "write" | "clear" | null = null,
  ): void {
    const message =
      err instanceof Error ? err.message : typeof err === "string" ? err : fallback;
    setFormError(message);
    setKeychainIssue(keychainIssueFor(message, intent));
  }

  /** Runs `fn`, applying the returned state. Resolves `true` on success,
   *  `false` on failure — callers gate follow-ups (close editor, show the
   *  saved note) on success so failures never look like saves. */
  async function run(
    fn: () => Promise<AppStateDto>,
    keychainIntent: "write" | "clear" | null = null,
  ): Promise<boolean> {
    setBusy(true);
    setFormError(null);
    setKeychainIssue(null);
    try {
      onState(await fn());
      return true;
    } catch (err) {
      fail(err, "save failed", keychainIntent);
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
    setKeychainIssue(null);
    setProviderNote(null);
  }

  function startEdit(p: ProviderDto): void {
    setEditing(editorFor(p));
    setIsNew(false);
    setModels([]);
    setFormError(null);
    setKeychainIssue(null);
    setProviderNote(null);
  }

  /** Explicit "Check for updates": bounded in the backend, failures are
   * rendered inline and never close Settings. */
  function runUpdateCheck(): void {
    setUpdateBusy(true);
    setUpdateCheck(null);
    setUpdateError(null);
    void checkForUpdates()
      .then((result) => setUpdateCheck(result))
      .catch((err: unknown) =>
        setUpdateError(err instanceof Error ? err.message : String(err)),
      )
      .finally(() => setUpdateBusy(false));
  }

  /** Stage the GUI archive and hand off to the helper; the app then exits. */
  function runUpdateApply(): void {
    setUpdateApply("applying");
    setUpdateError(null);
    void applyUpdate()
      .then(() => setUpdateApply("restarting"))
      .catch((err: unknown) => {
        setUpdateApply("idle");
        setUpdateError(err instanceof Error ? err.message : String(err));
      });
  }

  function editorInput(): ProviderInput | null {
    if (editing === null) {
      return null;
    }
    const failInput = (message: string): null => {
      setFormError(message);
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

  async function refreshEditorModels(): Promise<void> {
    if (editing === null) {
      return;
    }
    // Always validate and use the typed draft: a saved provider with an
    // edited base URL / kind / key source must query the draft, never the
    // stale saved endpoint (and must not report success for it).
    const input = editorInput();
    if (input === null) {
      return;
    }
    const saved = providers.find((p) => p.id === input.id);
    const unchanged = !isNew && saved !== undefined && sameModelTarget(input, saved);
    setBusy(true);
    try {
      // Unchanged providers keep the cached-refresh path (cache write);
      // edited or new ones preview the typed form, including its secret.
      setModels(unchanged ? await listModels(input.id, true) : await previewModels(input));
    } catch (err) {
      fail(err, "model list failed");
    } finally {
      setBusy(false);
    }
  }

  // Menu health from 2A's probe fields: `topLevel` alone cannot distinguish
  // "not installed" from "registered but broken" or "probe failed".
  const menu = dto.menuStatus;
  const topLevelKnown = menu.topLevelKnown ?? true;
  const topLevelState: "healthy" | "broken" | "unknown" | "off" = !topLevelKnown
    ? "unknown"
    : !menu.topLevel
      ? "off"
      : menu.externalLocationValid === false
        ? "broken"
        : menu.externalLocationValid === true
          ? "healthy"
          : "unknown";
  const topLevelStateLabel =
    topLevelState === "healthy"
      ? t("settings.menuStateHealthy")
      : topLevelState === "broken"
        ? t("settings.menuStateBroken")
        : topLevelState === "unknown"
          ? t("settings.menuStateUnknown")
          : t("settings.menuStateOff");
  const background = menu.background ?? menu.fallbackBackground;
  const menuDetail = menu.externalLocationDetail ?? menu.probeError ?? null;
  const presentOrMissing = (present: boolean): string =>
    present ? t("settings.menuStatePresent") : t("settings.menuStateMissing");
  // A fallback verb whose command target disappeared is "registered but
  // broken" with the target detail, not merely installed.
  const fallbackStateLabel =
    menu.fallbackBroken !== null && menu.fallbackBroken !== undefined
      ? t("settings.menuStateBrokenDetail", { detail: menu.fallbackBroken })
      : presentOrMissing(menu.fallback);
  const backgroundStateLabel =
    background === undefined
      ? null
      : menu.fallbackBackgroundBroken !== null &&
          menu.fallbackBackgroundBroken !== undefined
        ? t("settings.menuStateBrokenDetail", {
            detail: menu.fallbackBackgroundBroken,
          })
        : presentOrMissing(background);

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
        {providers.map((p) => (
          <li key={p.id} className="provider-row">
            <span className="provider-name">
              {p.label} ({p.id})
            </span>
            <span className="provider-meta">
              {p.kind} · {p.model}
              {p.local ? " · local" : ""}
            </span>
            <span className={`key-badge ${p.apiKeySource === "none" || p.hasKey ? "key-ok" : "key-missing"}`}>
              {p.apiKeySource === "none" ? t("settings.keyNotRequired") : p.hasKey ? t("settings.keyPresent") : t("settings.keyMissing")}
            </span>
            {defaultProvider === p.id && (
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
              {defaultProvider !== p.id && (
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
                  // Only a keyring-backed source can orphan an OS credential;
                  // env:/none providers must not show the keychain warning.
                  const hasKeyringEntry = p.apiKeySource === "keyring";
                  const warning = hasKeyringEntry ? ` ${t("settings.removeKeyWarning")}` : "";
                  if (window.confirm(`${t("settings.removeConfirm", { id: p.id })}${warning}`)) {
                    void run(() => removeProvider(p.id)).then((ok) => {
                      if (ok && hasKeyringEntry) {
                        setProviderNote(t("settings.removeKeyNotice", { id: p.id }));
                      }
                    });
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
      {providerNote !== null && (
        <p className="inline-warning" role="status">
          {providerNote}
        </p>
      )}
      <button type="button" disabled={busy || !writable} onClick={startAdd}>
        {t("common.add")}
      </button>

      <div className="local-discovery">
        <button
          type="button"
          disabled={discoveryBusy || busy}
          onClick={() => {
            setDiscoveryBusy(true);
            setDiscoveryFailed(false);
            setDiscovered(null);
            void discoverLocalProviders()
              .then(setDiscovered)
              .catch(() => setDiscoveryFailed(true))
              .finally(() => setDiscoveryBusy(false));
          }}
        >
          {t(discoveryBusy ? "settings.discovering" : "settings.discoverLocal")}
        </button>
        {discoveryBusy && <LoadingBlock label={t("settings.discoveryProgress")} lines={4} />}
        {discoveryFailed && <p role="alert">{t("settings.discoveryFailed")}</p>}
        {discovered !== null && (
          <div>
            <p role="status">{t("settings.discoveryHint")}</p>
            <ul className="provider-list">
              {discovered.map((item) => (
                <li key={item.id}>
                  <span>{item.label} · {item.baseUrl}</span>{" "}
                  <span>{t(DISCOVERY_STATUS_KEYS[item.status])}</span>{" "}
                  {item.status === "available" && (
                    <>
                      <span>{t("settings.discoveryModels", { count: item.models.length })}</span>{" "}
                      <button
                        type="button"
                        disabled={busy || !writable || editing !== null ||
                          dto.providers.some((provider) => provider.id === item.id) ||
                          providers.some((provider) => provider.id === item.id)}
                        onClick={() => {
                          startAdd();
                          setEditing({
                            ...blankEditor(),
                            id: item.id,
                            label: item.label,
                            baseUrl: item.baseUrl,
                            model: item.models[0] ?? "",
                            contextWindow: String(item.contextWindow),
                            maxOutputTokens: String(item.maxOutputTokens),
                            setAsDefault: providers.length === 0,
                          });
                          setModels(item.models.map((id) => ({ id, reasoningEfforts: [] })));
                        }}
                      >
                        {t("settings.discoveryConfigure")}
                      </button>
                    </>
                  )}
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>

      {editing !== null && (
        <form
          className="provider-form"
          onSubmit={(e) => {
            e.preventDefault();
            const input = editorInput();
            if (input !== null) {
              const intent =
                input.secret === "" ? "clear" : input.secret !== undefined ? "write" : null;
              void run(() => saveProvider(input), intent).then((ok) => {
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
          {keychainIssue === "write" && (
            <p className="inline-warning" role="alert">
              {t("settings.keychainRecovery")}
            </p>
          )}
          {keychainIssue === "clear" && (
            <p className="inline-warning" role="alert">
              {t("settings.keychainClearFailed")}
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
        <ul className="menu-status">
          <li>{t("settings.menuHealthTopLevel", { state: topLevelStateLabel })}</li>
          <li>{t("settings.menuHealthFallback", { state: fallbackStateLabel })}</li>
          {backgroundStateLabel !== null && (
            <li>{t("settings.menuHealthBackground", { state: backgroundStateLabel })}</li>
          )}
          <li>
            {t("settings.menuHealthCache", {
              state: menu.cachePresent
                ? t("settings.menuStateReady")
                : t("settings.menuStateMissing"),
            })}
          </li>
        </ul>
        {menuDetail !== null && (
          <details className="inline-details menu-detail">
            <summary>{t("common.details")}</summary>
            <span>{menuDetail}</span>
          </details>
        )}
        <p className="menu-explainer">{t("settings.menuFallbackHint")}</p>
        <label>
          <input
            type="checkbox"
            checked={topLevelMenu}
            onChange={(e) => setTopLevelMenu(e.target.checked)}
          />{" "}
          {t("settings.menuTopLevelOptIn")}
        </label>
        {topLevelMenu && <p className="menu-explainer">{t("settings.menuTopLevelHint")}</p>}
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
          onClick={() =>
            void run(() => installMenu(topLevelMenu, topLevelMenu))
          }
        >
          {topLevelMenu ? t("settings.installTopLevelMenu") : t("settings.installMenu")}
        </button>
        <button
          type="button"
          disabled={busy || !writable}
          onClick={() => void run(() => uninstallMenu())}
        >
          {t("settings.uninstallMenu")}
        </button>
      </div>
      <h3>{t("update.section")}</h3>
      <p className="update-current" data-testid="settings-update-current">
        {t("update.current", { version: dto.version })}
      </p>
      {updateCheck !== null && updateCheck.available !== null && (
        <p className="update-result" role="status" data-testid="settings-update-status">
          {t("update.available", {
            version: updateCheck.available.version,
            channel: updateCheck.available.channel,
          })}
        </p>
      )}
      {updateCheck !== null &&
        updateCheck.available === null &&
        updateCheck.error !== null && (
          <p className="inline-error" role="alert" data-testid="settings-update-status">
            {t("update.checkFailed", { message: updateCheck.error })}
          </p>
        )}
      {updateCheck !== null &&
        updateCheck.available === null &&
        updateCheck.error === null && (
          <p className="update-result" role="status" data-testid="settings-update-status">
            {t("update.upToDate", { version: updateCheck.current })}
          </p>
        )}
      {updateApply === "applying" && (
        <p className="update-result" role="status" data-testid="settings-update-status">
          {t("update.applying")}
        </p>
      )}
      {updateApply === "restarting" && (
        <p className="update-result" role="status" data-testid="settings-update-status">
          {t("update.restarting")}
        </p>
      )}
      {updateError !== null && (
        <p className="inline-error" role="alert" data-testid="settings-update-status">
          {t("update.applyFailed", { message: updateError })}
        </p>
      )}
      <div className="form-row">
        <button
          type="button"
          disabled={updateBusy || updateApply !== "idle"}
          onClick={runUpdateCheck}
          data-testid="settings-update-check"
        >
          {updateBusy ? t("update.checking") : t("update.check")}
        </button>
        {updateCheck !== null && updateCheck.available !== null && (
          <button
            type="button"
            disabled={updateApply !== "idle"}
            onClick={runUpdateApply}
            data-testid="settings-update-install"
          >
            {t("update.install")}
          </button>
        )}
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
  // Single source of the draft values: `settingsFromDto` starts from the
  // user layer (`userConfig`), never from overlay-merged fields, so saving an
  // untouched overlay override cannot promote it into the user config file.
  const draft = settingsFromDto(dto);
  return {
    maxFiles: String(draft.maxFiles),
    maxFileBytes: String(draft.maxFileBytes),
    maxTotalBytes: String(draft.maxTotalBytes),
    maxContextTokens: draft.maxContextTokens !== null ? String(draft.maxContextTokens) : "",
    useGitignore: draft.useGitignore,
    skipSecretFiles: draft.skipSecretFiles,
    extraIgnore: draft.extraIgnore.join("\n"),
    locale: draft.locale,
    theme: draft.theme,
    menuEnabled: draft.menuEnabled,
    menuShowSettingsItem: draft.menuShowSettingsItem,
  };
}
