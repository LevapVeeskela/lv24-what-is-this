// DTOs mirrored from the Rust backend (`src-tauri/src/commands/state.rs`).
// Secret-free by construction: providers carry `hasKey`, never key material.

export interface ProviderDto {
  id: string;
  label: string;
  kind: string;
  baseUrl: string;
  model: string;
  hasKey: boolean;
  local: boolean;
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

export interface AppStateDto {
  providers: ProviderDto[];
  defaultProvider: string | null;
  locale: string;
  systemLocale: string;
  menuStatus: MenuStatusDto;
  guiPath: string | null;
  version: string;
  windowTitle: string;
  contextSummary: ContextSummaryDto;
}
