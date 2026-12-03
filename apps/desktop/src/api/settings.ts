// Settings/setup/menu backend wrappers. Argument keys are camelCase
// (Tauri 2 default); struct inputs serialize with `rename_all = "camelCase"`
// on the Rust side.

import { invoke } from "@tauri-apps/api/core";
import type { AppStateDto, ModelInfoDto } from "./state";

export interface SettingsInput {
  defaultProvider: string | null;
  locale: string;
  theme: string;
  maxFiles: number;
  maxFileBytes: number;
  maxTotalBytes: number;
  /** Per-request token cap (null = provider-derived budget only). */
  maxContextTokens: number | null;
  useGitignore: boolean;
  skipSecretFiles: boolean;
  extraIgnore: string[];
  menuEnabled: boolean;
  menuShowSettingsItem: boolean;
}

export interface ProviderInput {
  id: string;
  kind: string;
  label: string;
  baseUrl: string;
  model: string;
  apiKey: string;
  contextWindow: number | null;
  maxOutputTokens: number;
  allowInsecureHttp: boolean;
  headers: Record<string, string>;
  /** Write-only: Some(non-empty) stores, Some("") clears, None leaves alone. */
  secret?: string | null;
  setAsDefault: boolean;
}

export interface ProviderTestResult {
  ok: boolean;
  message: string;
  modelCount: number;
}

export interface PresetDto {
  id: string;
  label: string;
  kind: string;
  baseUrl: string;
  local: boolean;
  keyEnv: string | null;
  contextWindow: number;
  maxOutputTokens: number;
}

export interface SetupInput {
  preset: string;
  id: string;
  label: string;
  baseUrl: string;
  model: string;
  apiKey: string;
  secret?: string | null;
  locale: string;
  allowInsecureHttp: boolean;
  installMenu: boolean;
  /** Explicit top-level sparse-MSIX install (Developer Mode). The backend
   * still accepts the legacy `devMenu` wire name from old UIs. */
  topLevelMenu: boolean;
}

export interface SetupResult {
  state: AppStateDto;
  menuWarning: string | null;
}

export function getState(): Promise<AppStateDto> {
  return invoke<AppStateDto>("get_state");
}

export function saveSettings(input: SettingsInput): Promise<AppStateDto> {
  return invoke<AppStateDto>("save_settings", { input });
}

export function saveProvider(input: ProviderInput): Promise<AppStateDto> {
  return invoke<AppStateDto>("save_provider", { input });
}

export function removeProvider(id: string): Promise<AppStateDto> {
  return invoke<AppStateDto>("remove_provider", { id });
}

export function setDefaultProvider(id: string): Promise<AppStateDto> {
  return invoke<AppStateDto>("set_default_provider", { id });
}

export function testProvider(id: string): Promise<ProviderTestResult> {
  return invoke<ProviderTestResult>("test_provider", { id });
}

export function listPresets(): Promise<PresetDto[]> {
  return invoke<PresetDto[]>("list_presets");
}

export function setupComplete(input: SetupInput): Promise<SetupResult> {
  return invoke<SetupResult>("setup_complete", { input });
}

export function installMenu(dev: boolean, topLevel: boolean): Promise<AppStateDto> {
  return invoke<AppStateDto>("install_menu", { dev, topLevel });
}

export function uninstallMenu(): Promise<AppStateDto> {
  return invoke<AppStateDto>("uninstall_menu");
}

/** List models for an unsaved provider form (wizard, new provider). */
export function previewModels(input: ProviderInput): Promise<ModelInfoDto[]> {
  return invoke<ModelInfoDto[]>("preview_models", { input });
}

/**
 * Build a full `SettingsInput` from the current DTO with overrides.
 *
 * The draft starts from `userConfig` (the user file) whenever the backend
 * sends it: the top-level fields are the merged/effective config and include
 * the project overlay, so persisting those would promote overlay budgets,
 * defaults and models into the user config (review M2). Backends without the
 * field fall back to the merged values for compatibility.
 */
export function settingsFromDto(
  dto: AppStateDto,
  overrides: Partial<SettingsInput> = {},
): SettingsInput {
  const user = dto.userConfig;
  const base: SettingsInput = user
    ? {
        defaultProvider: user.defaultProvider,
        locale: user.locale,
        theme: user.theme,
        maxFiles: user.maxFiles,
        maxFileBytes: user.maxFileBytes,
        maxTotalBytes: user.maxTotalBytes,
        maxContextTokens: user.maxContextTokens,
        useGitignore: user.useGitignore,
        skipSecretFiles: user.skipSecretFiles,
        extraIgnore: user.extraIgnore,
        menuEnabled: user.menuEnabled,
        menuShowSettingsItem: user.menuShowSettingsItem,
      }
    : {
        defaultProvider: dto.defaultProvider,
        locale: dto.localeSetting,
        theme: dto.theme,
        maxFiles: dto.maxFiles,
        maxFileBytes: dto.maxFileBytes,
        maxTotalBytes: dto.maxTotalBytes,
        maxContextTokens: dto.maxContextTokens ?? null,
        useGitignore: dto.useGitignore,
        skipSecretFiles: dto.skipSecretFiles,
        extraIgnore: dto.extraIgnore,
        menuEnabled: dto.menuEnabled,
        menuShowSettingsItem: dto.menuShowSettingsItem,
      };
  return { ...base, ...overrides };
}


export interface DiscoveredProvider {
  id: string;
  label: string;
  baseUrl: string;
  status: "available" | "empty" | "auth_required" | "unreachable" | "invalid_response" | "http_error";
  models: string[];
  contextWindow: number;
  maxOutputTokens: number;
}

/** Explicit fixed-loopback discovery. No credentials or settings writes. */
export function discoverLocalProviders(): Promise<DiscoveredProvider[]> {
  return invoke<DiscoveredProvider[]>("discover_local_providers");
}
