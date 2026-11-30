// Pure validation/formatting helpers for settings and the wizard.
// No Tauri, no React: fully unit-testable.

import type { PresetDto } from "./settings";

export function isValidProviderId(id: string): boolean {
  return (
    id.length > 0 && [...id].every((c) => /[a-z0-9_-]/.test(c))
  );
}

/** Normalize an `apiKey` source field: `none`, `keyring` or `env:NAME`. */
export function normalizeApiKeySource(raw: string): { ok: true; value: string } | { ok: false; error: string } {
  const trimmed = raw.trim();
  if (trimmed === "none" || trimmed === "keyring") {
    return { ok: true, value: trimmed };
  }
  if (trimmed.startsWith("env:")) {
    const name = trimmed.slice(4);
    if (/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) {
      return { ok: true, value: `env:${name}` };
    }
    return { ok: false, error: "invalid environment variable name" };
  }
  return { ok: false, error: 'expected "none", "keyring" or "env:NAME"' };
}

/** Defaults for the wizard connection step derived from a preset. */
export function setupDefaultsForPreset(preset: PresetDto): {
  id: string;
  label: string;
  baseUrl: string;
  apiKey: string;
} {
  return {
    id: preset.id,
    label: preset.label,
    baseUrl: preset.baseUrl,
    apiKey: preset.local ? "none" : preset.keyEnv !== null ? `env:${preset.keyEnv}` : "keyring",
  };
}

/** True when the key step may proceed without a stored secret. */
export function keyWarningFor(apiKey: string, secret: string, local: boolean): string | null {
  const normalized = normalizeApiKeySource(apiKey);
  if (!normalized.ok) {
    return normalized.error;
  }
  if (secret.trim() !== "") {
    return null;
  }
  if (normalized.value === "keyring") {
    return "empty-key";
  }
  if (normalized.value === "none" && !local) {
    return "keyless-cloud";
  }
  return null;
}

/** Parse the `extraIgnore` textarea (one pattern per line). */
export function parseExtraIgnore(raw: string): string[] {
  return raw
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line !== "");
}

/** Format bytes for display (mirrors ContextBar). */
export function formatBytesLong(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}
