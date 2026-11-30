import { describe, expect, it } from "vitest";
import {
  formatHeaders,
  isValidBaseUrl,
  isValidProviderId,
  keyWarningFor,
  normalizeApiKeySource,
  parseExtraIgnore,
  parseHeaders,
  resolveTheme,
  setupDefaultsForPreset,
} from "./validation";
import type { PresetDto } from "./settings";

const ollama: PresetDto = {
  id: "ollama",
  label: "Ollama",
  kind: "openai_compat",
  baseUrl: "http://127.0.0.1:11434/v1",
  local: true,
  keyEnv: null,
  contextWindow: 32768,
  maxOutputTokens: 4096,
};

const openai: PresetDto = {
  id: "openai",
  label: "OpenAI",
  kind: "openai_compat",
  baseUrl: "https://api.openai.com/v1",
  local: false,
  keyEnv: "OPENAI_API_KEY",
  contextWindow: 128000,
  maxOutputTokens: 4096,
};

describe("settings validation", () => {
  it("accepts only lowercase ids", () => {
    expect(isValidProviderId("openai")).toBe(true);
    expect(isValidProviderId("my-prov_1")).toBe(true);
    expect(isValidProviderId("")).toBe(false);
    expect(isValidProviderId("Bad Id!")).toBe(false);
    expect(isValidProviderId("UPPER")).toBe(false);
  });

  it("normalizes key sources and rejects bad env names", () => {
    expect(normalizeApiKeySource("none")).toEqual({ ok: true, value: "none" });
    expect(normalizeApiKeySource("keyring")).toEqual({ ok: true, value: "keyring" });
    expect(normalizeApiKeySource("env:OPENAI_API_KEY")).toEqual({
      ok: true,
      value: "env:OPENAI_API_KEY",
    });
    expect(normalizeApiKeySource("bogus").ok).toBe(false);
    expect(normalizeApiKeySource("env:").ok).toBe(false);
    expect(normalizeApiKeySource("env:9BAD").ok).toBe(false);
  });

  it("derives wizard defaults from presets", () => {
    expect(setupDefaultsForPreset(ollama)).toEqual({
      id: "ollama",
      label: "Ollama",
      baseUrl: "http://127.0.0.1:11434/v1",
      apiKey: "none",
    });
    expect(setupDefaultsForPreset(openai).apiKey).toBe("env:OPENAI_API_KEY");
  });

  it("warns on empty keyring secrets and keyless cloud providers", () => {
    expect(keyWarningFor("keyring", "", false)).toBe("empty-key");
    expect(keyWarningFor("keyring", "sk-x", false)).toBeNull();
    expect(keyWarningFor("none", "", false)).toBe("keyless-cloud");
    expect(keyWarningFor("none", "", true)).toBeNull();
    expect(keyWarningFor("env:OPENAI_API_KEY", "", false)).toBeNull();
    expect(keyWarningFor("bogus", "", false)).not.toBeNull();
  });

  it("parses extraIgnore one pattern per line", () => {
    expect(parseExtraIgnore("node_modules\n\n  dist  \n")).toEqual([
      "node_modules",
      "dist",
    ]);
  });

  it("validates base URLs like the backend", () => {
    // https anywhere.
    expect(isValidBaseUrl("https://api.openai.com/v1", false)).toBe(true);
    // http only on loopback without the opt-in.
    expect(isValidBaseUrl("http://127.0.0.1:11434/v1", false)).toBe(true);
    expect(isValidBaseUrl("http://localhost:1234/v1", false)).toBe(true);
    expect(isValidBaseUrl("http://[::1]:8080/v1", false)).toBe(true);
    expect(isValidBaseUrl("http://gateway.corp.example/v1", false)).toBe(false);
    // The corporate opt-in allows trusted private hosts.
    expect(isValidBaseUrl("http://gateway.corp.example/v1", true)).toBe(true);
    expect(isValidBaseUrl("http://100.92.194.44:8080/v1", true)).toBe(true);
    // Never userinfo, query, fragment or other schemes (token smuggling).
    expect(isValidBaseUrl("https://user:token@example.com/v1", false)).toBe(false);
    expect(isValidBaseUrl("https://api.example.com/v1?key=token", false)).toBe(false);
    expect(isValidBaseUrl("https://api.example.com/v1#frag", false)).toBe(false);
    expect(isValidBaseUrl("ftp://example.com/v1", true)).toBe(false);
    expect(isValidBaseUrl("not a url", true)).toBe(false);
    expect(isValidBaseUrl("", false)).toBe(false);
  });

  it("parses Name: value header lines and round-trips", () => {
    expect(parseHeaders("X-Tenant: acme\nX-Trace: 1\n")).toEqual({
      ok: true,
      value: { "X-Tenant": "acme", "X-Trace": "1" },
    });
    expect(parseHeaders("\n  \n")).toEqual({ ok: true, value: {} });
    expect(parseHeaders("no-colon-here").ok).toBe(false);
    expect(parseHeaders(": empty-name").ok).toBe(false);
    expect(parseHeaders("X-Empty: ").ok).toBe(false);
    const headers = { "X-Tenant": "acme", "X-Trace": "1" };
    expect(parseHeaders(formatHeaders(headers))).toEqual({ ok: true, value: headers });
  });

  it("resolves the applied theme from the setting and the OS", () => {
    expect(resolveTheme("light", true)).toBe("light");
    expect(resolveTheme("light", false)).toBe("light");
    expect(resolveTheme("dark", false)).toBe("dark");
    expect(resolveTheme("system", true)).toBe("dark");
    expect(resolveTheme("system", false)).toBe("light");
    expect(resolveTheme("bogus", true)).toBe("dark");
  });
});
