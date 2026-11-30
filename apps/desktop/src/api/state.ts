// DTOs mirrored from the Rust backend (`src-tauri/src/state.rs`).
// Secret-free by construction: providers carry `hasKey`, never key material.

import type { SessionInfo } from "./chat";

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
}

export interface ContextSummaryDto {
  fileCount: number;
  totalBytes: number;
  estimatedTokens: number;
}

export interface MenuStatusDto {
  installed: boolean;
  topLevel: boolean;
  fallback: boolean;
  cachePresent: boolean;
  guiPath: string | null;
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
  guiPath: string | null;
  version: string;
  windowTitle: string;
  contextSummary: ContextSummaryDto;
  sessionPaths: string[];
  sessionProvider: string | null;
  sessionModel: string | null;
  sessionSummary: SessionInfo | null;
  maxFiles: number;
  maxFileBytes: number;
  maxTotalBytes: number;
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
