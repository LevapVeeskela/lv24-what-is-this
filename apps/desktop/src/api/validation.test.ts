import { describe, expect, it } from "vitest";
import {
  isValidProviderId,
  keyWarningFor,
  normalizeApiKeySource,
  parseExtraIgnore,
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
});
