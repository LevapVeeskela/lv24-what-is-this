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
  fallback: boolean;
  cachePresent: boolean;
  packageName: string;
  version: string | null;
}

export type PendingView = "settings" | "setup";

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
  /** Config load failure; saves are refused while set. */
  loadError: string | null;
  configWritable: boolean;
  pendingView: PendingView | null;
}
