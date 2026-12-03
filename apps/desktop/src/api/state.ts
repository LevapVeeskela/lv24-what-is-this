// DTOs mirrored from the Rust backend (`src-tauri/src/state.rs`).
// Secret-free by construction: providers carry `hasKey`, never key material.

export interface ProviderDto {
  id: string;
  label: string;
  kind: string;
  baseUrl: string;
  model: string;
  hasKey: boolean;
  local: boolean;
  /** Key source (`none`, `keyring` or `env:NAME`): never the key itself. */
  apiKeySource: string;
  contextWindow: number | null;
  maxOutputTokens: number;
  allowInsecureHttp: boolean;
  headers: Record<string, string>;
}

export interface ContextSummaryDto {
  fileCount: number;
  totalBytes: number;
  estimatedTokens: number;
  truncated?: boolean;
  contextRevision?: string | null;
}

/** A listed model and the reasoning-effort levels it accepts. Empty
 * `reasoningEfforts` means the provider reported no levels for it. */
export interface ModelInfoDto {
  id: string;
  reasoningEfforts: string[];
}

export interface MenuStatusDto {
  installed: boolean;
  topLevel: boolean;
  /** False when the package probe itself failed: `topLevel` is then unknown
   * rather than "not registered" (2A). Absent on older backends. */
  topLevelKnown?: boolean;
  /** Secret-free probe failure reason when `topLevelKnown` is false (2A). */
  probeError?: string | null;
  fallback: boolean;
  /** Detail when the core fallback verb exists but its command target is
   * missing ("registered but broken"); null/absent means healthy (2A). */
  fallbackBroken?: string | null;
  /** Additive `Directory\Background` fallback verb (2A field name). */
  background?: boolean;
  /** Same as `fallbackBroken`, for the background verb (2A). */
  fallbackBackgroundBroken?: string | null;
  /** Legacy pre-2A name for `background`. */
  fallbackBackground?: boolean;
  cachePresent: boolean;
  packageName: string;
  version: string | null;
  /** Health of the registered sparse package payload; null = not probed. */
  externalLocationValid?: boolean | null;
  /** Why the registered top-level menu is unusable ("registered but broken"). */
  externalLocationDetail?: string | null;
}

export type PendingView = "settings" | "setup";

/** User-layer settings (before any project overlay is merged). Package 2A
 * exposes this as `AppStateDto.userConfig`; the Settings draft and provider
 * editors must start from these values so saving never promotes overlay
 * overrides into the user file. */
export interface UserSettingsDto {
  /** User-layer providers only (never overlay-added or overlay-overridden).
   * Optional for compatibility with backends/tests that only mirror the
   * scalar settings. */
  providers?: ProviderDto[];
  defaultProvider: string | null;
  /** Raw `[ui].locale` setting (`system` or a concrete locale). */
  locale: string;
  theme: string;
  maxFiles: number;
  maxFileBytes: number;
  maxTotalBytes: number;
  maxContextTokens: number | null;
  useGitignore: boolean;
  skipSecretFiles: boolean;
  extraIgnore: string[];
  menuEnabled: boolean;
  menuShowSettingsItem: boolean;
}

export interface AppStateDto {
  providers: ProviderDto[];
  defaultProvider: string | null;
  /** Resolved concrete locale (`en`/`ru`/`zh-CN`). */
  locale: string;
  /** Raw `[ui].locale` setting (`system` or a concrete locale). */
  localeSetting: string;
  systemLocale: string;
  theme: string;
  menuStatus: MenuStatusDto;
  version: string;
  windowTitle: string;
  contextSummary: ContextSummaryDto;
  sessionPaths: string[];
  sessionProvider: string | null;
  sessionModel: string | null;
  maxFiles: number;
  maxFileBytes: number;
  maxTotalBytes: number;
  /** Per-request token cap on top of the provider window (null = unset). */
  maxContextTokens: number | null;
  useGitignore: boolean;
  skipSecretFiles: boolean;
  extraIgnore: string[];
  menuEnabled: boolean;
  menuShowSettingsItem: boolean;
  /** Nearest `.what-is-this.toml` merged into the config, if any. */
  projectOverlay: string | null;
  /** Set when a project overlay was present but ignored (invalid or
   * disallowed values). Secret-free; always present from the 2A backend. */
  projectOverlayError: string | null;
  /** User-layer values for the Settings draft (package 2A). */
  userConfig: UserSettingsDto | null;
  /** Config load failure; saves are refused while set. */
  loadError: string | null;
  configWritable: boolean;
  pendingView: PendingView | null;
}
