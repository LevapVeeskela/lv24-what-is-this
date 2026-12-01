import { describe, expect, it } from "vitest";
import { settingsFromDto } from "./settings";
import type { AppStateDto } from "./state";

function dto(): AppStateDto {
  return {
    providers: [],
    defaultProvider: null,
    locale: "en",
    localeSetting: "system",
    systemLocale: "en",
    theme: "system",
    menuStatus: {
      installed: false,
      topLevel: false,
      fallback: false,
      cachePresent: false,
      packageName: "LV24.WhatIsThis",
      version: null,
    },
    version: "0.1.0",
    windowTitle: "What is this?",
    contextSummary: { fileCount: 0, totalBytes: 0, estimatedTokens: 0 },
    sessionPaths: [],
    sessionProvider: null,
    sessionModel: null,
    maxFiles: 500,
    maxFileBytes: 131072,
    maxTotalBytes: 1048576,
    maxContextTokens: null,
    useGitignore: true,
    skipSecretFiles: true,
    extraIgnore: [".git"],
    menuEnabled: true,
    menuShowSettingsItem: true,
    projectOverlay: null,
    loadError: null,
    configWritable: true,
    pendingView: null,
  };
}

describe("settingsFromDto", () => {
  it("maps every persisted settings field from the DTO", () => {
    expect(settingsFromDto(dto())).toEqual({
      defaultProvider: null,
      locale: "system",
      theme: "system",
      maxFiles: 500,
      maxFileBytes: 131072,
      maxTotalBytes: 1048576,
      maxContextTokens: null,
      useGitignore: true,
      skipSecretFiles: true,
      extraIgnore: [".git"],
      menuEnabled: true,
      menuShowSettingsItem: true,
    });
  });

  it("carries the locale override so a switch persists to the config", () => {
    // The header locale switcher persists through this mapping (I-2): the
    // choice round-trips into `ui.locale` instead of localStorage.
    const switched = settingsFromDto(dto(), { locale: "ru" });
    expect(switched.locale).toBe("ru");
    expect(switched.theme).toBe("system");
    expect(switched.maxFiles).toBe(500);
  });

  it("maps the context token cap through untouched (null stays null)", () => {
    const capped = { ...dto(), maxContextTokens: 16384 };
    expect(settingsFromDto(capped).maxContextTokens).toBe(16384);
    // The quick action lowers the cap through this override.
    const reduced = settingsFromDto(capped, { maxContextTokens: 8192 });
    expect(reduced.maxContextTokens).toBe(8192);
    expect(settingsFromDto(dto()).maxContextTokens).toBeNull();
  });
});
