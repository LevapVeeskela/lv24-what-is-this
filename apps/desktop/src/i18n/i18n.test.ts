import { describe, expect, it } from "vitest";
import { catalogKeys, resolveLocale, translate } from "./index";
import type { Locale } from "./index";
import en from "./locales/en.json";

describe("i18n catalogs", () => {
  it("has identical key sets across locales", () => {
    const source = Object.keys(en).sort();
    for (const locale of ["en", "ru", "zh-CN"] as const satisfies Locale[]) {
      expect(catalogKeys(locale)).toEqual(source);
    }
  });

  it("interpolates {vars} and leaves unknown placeholders", () => {
    expect(translate("en", "context.summary", { files: 3, bytes: "1.2 KB", tokens: 40 })).toBe(
      "3 files · 1.2 KB · ~40 tokens",
    );
    expect(translate("ru", "app.loadError", { message: "boom" })).toContain("boom");
    expect(translate("en", "app.title", { extra: 1 })).toBe("What is this?");
  });

  it("carries the first-run menu, stale-result and keychain keys in every locale", () => {
    const required = [
      "wizard.installMenu",
      "wizard.menuFallbackHint",
      "wizard.topLevelMenu",
      "wizard.topLevelExplanation",
      "settings.installMenu",
      "settings.installTopLevelMenu",
      "settings.menuFallbackHint",
      "settings.menuTopLevelOptIn",
      "settings.menuHealthTopLevel",
      "settings.menuHealthFallback",
      "settings.menuHealthCache",
      "settings.menuStateHealthy",
      "settings.menuStateBroken",
      "settings.menuStateBrokenDetail",
      "settings.menuStateUnknown",
      "settings.menuStateOff",
      "settings.menuStatePresent",
      "settings.menuStateMissing",
      "settings.menuStateReady",
      "settings.keychainRecovery",
      "settings.keychainClearFailed",
      "settings.removeKeyWarning",
      "settings.removeKeyNotice",
      "wizard.menuInstallFailed",
      "chat.staleResult",
      "header.modelsFailed",
      "common.details",
      "overlay.error",
      "errors.localeSaveFailed",
      "errors.newChatFailed",
      "update.section",
      "update.current",
      "update.check",
      "update.checking",
      "update.title",
      "update.available",
      "update.install",
      "update.later",
      "update.applying",
      "update.restarting",
      "update.applyFailed",
      "update.checkFailed",
      "update.upToDate",
    ] as const;
    for (const locale of ["en", "ru", "zh-CN"] as const satisfies Locale[]) {
      for (const key of required) {
        expect(catalogKeys(locale), `${locale}:${key}`).toContain(key);
        expect(translate(locale, key).trim(), `${locale}:${key}`).not.toBe("");
      }
    }
  });

  it("resolves the system locale with fallback to en", () => {
    expect(resolveLocale("system", "ru-RU")).toBe("ru");
    expect(resolveLocale("system", "zh-Hans-CN")).toBe("zh-CN");
    expect(resolveLocale("system", "en-US")).toBe("en");
    expect(resolveLocale("system", "de-DE")).toBe("en");
    expect(resolveLocale("", "ru-RU")).toBe("ru");
    expect(resolveLocale("ru", "en-US")).toBe("ru");
    expect(resolveLocale("zh-CN", "en-US")).toBe("zh-CN");
    expect(resolveLocale("de", "ru-RU")).toBe("en");
  });
});
