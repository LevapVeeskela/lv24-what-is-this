// Minimal i18n: three catalogs with identical key sets, `{var}`
// interpolation, and system-locale resolution. No external dependency.

import en from "./locales/en.json";
import ru from "./locales/ru.json";
import zhCN from "./locales/zh-CN.json";

export type Locale = "en" | "ru" | "zh-CN";
export type MessageKey = keyof typeof en;

const catalogs: Record<Locale, Record<MessageKey, string>> = {
  en,
  ru,
  "zh-CN": zhCN as Record<MessageKey, string>,
};

export const SUPPORTED_LOCALES: readonly Locale[] = ["en", "ru", "zh-CN"];

function mapLocale(raw: string): Locale {
  const lower = raw.toLowerCase().replace("_", "-");
  if (lower.startsWith("ru")) {
    return "ru";
  }
  if (lower.startsWith("zh")) {
    return "zh-CN";
  }
  if (lower.startsWith("en")) {
    return "en";
  }
  return "en";
}

/** Resolve a UI locale: `"system"` (or empty) follows the OS language. */
export function resolveLocale(raw: string | null | undefined, system: string): Locale {
  if (raw === null || raw === undefined || raw.trim() === "" || raw === "system") {
    return mapLocale(system);
  }
  return mapLocale(raw);
}

/** Translate `key`, substituting `{var}` placeholders. Unknown vars stay. */
export function translate(
  locale: Locale,
  key: MessageKey,
  vars?: Record<string, string | number>,
): string {
  let text: string = catalogs[locale][key] ?? catalogs.en[key] ?? key;
  if (vars !== undefined) {
    for (const [name, value] of Object.entries(vars)) {
      text = text.replaceAll(`{${name}}`, String(value));
    }
  }
  return text;
}

/** Assert-time helper: every catalog carries exactly the source key set. */
export function catalogKeys(locale: Locale): string[] {
  return Object.keys(catalogs[locale]).sort();
}
