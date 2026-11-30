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

/**
 * Validate a provider base URL with the same rules as the backend
 * (`Config::validate`): `https` anywhere, plain `http` only for loopback
 * hosts unless `allowInsecure` (trusted private network opt-in), and never
 * userinfo, query or fragment (those could smuggle key material).
 */
export function isValidBaseUrl(raw: string, allowInsecure: boolean): boolean {
  let url: URL;
  try {
    url = new URL(raw.trim());
  } catch {
    return false;
  }
  if (
    url.username !== "" ||
    url.password !== "" ||
    url.search !== "" ||
    url.hash !== ""
  ) {
    return false;
  }
  if (url.hostname === "") {
    return false;
  }
  if (url.protocol === "https:") {
    return true;
  }
  if (url.protocol === "http:") {
    const host = url.hostname.toLowerCase().replace(/^\[/, "").replace(/\]$/, "");
    if (host === "127.0.0.1" || host === "localhost" || host === "::1") {
      return true;
    }
    return allowInsecure;
  }
  return false;
}

/** Parse `Name: value` header lines (one per line, blanks skipped). */
export function parseHeaders(
  raw: string,
): { ok: true; value: Record<string, string> } | { ok: false; error: string } {
  const headers: Record<string, string> = {};
  const lines = raw.split("\n");
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (line === "") {
      continue;
    }
    const colon = line.indexOf(":");
    const name = colon <= 0 ? "" : line.slice(0, colon).trim();
    const value = colon <= 0 ? "" : line.slice(colon + 1).trim();
    if (!/^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/.test(name) || value === "") {
      return { ok: false, error: `line ${i + 1}: expected "Name: value"` };
    }
    headers[name] = value;
  }
  return { ok: true, value: headers };
}

/** Format headers for the textarea (one `Name: value` per line). */
export function formatHeaders(headers: Record<string, string>): string {
  return Object.entries(headers)
    .map(([name, value]) => `${name}: ${value}`)
    .join("\n");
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

/** Resolve the applied theme: `system` follows the OS preference. */
export function resolveTheme(theme: string, prefersDark: boolean): "light" | "dark" {
  if (theme === "dark") {
    return "dark";
  }
  if (theme === "light") {
    return "light";
  }
  return prefersDark ? "dark" : "light";
}
