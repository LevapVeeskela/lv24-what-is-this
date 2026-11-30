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
