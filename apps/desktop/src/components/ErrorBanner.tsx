// Inline error banner. Secrets never reach the UI: backend errors are
// already sanitized, and classification only matches known shapes.

import type { Translate } from "./Header";

export type ErrorKind = "noProviders" | "noKey" | "noContext" | "generic";

/** Map a sanitized backend message to a known inline error shape. */
export function classifyError(message: string): ErrorKind {
  const lower = message.toLowerCase();
  if (lower.includes("no provider configured")) {
    return "noProviders";
  }
  if (lower.includes("no api key")) {
    return "noKey";
  }
  if (lower.includes("no usable context")) {
    return "noContext";
  }
  return "generic";
}

interface ErrorBannerProps {
  t: Translate;
  message: string;
  onOpenSettings: () => void;
  onOpenSetup: () => void;
  onRetry: (() => void) | null;
  onDismiss: () => void;
}

export function ErrorBanner({ t, message, onOpenSettings, onOpenSetup, onRetry, onDismiss }: ErrorBannerProps) {
  const kind = classifyError(message);
  const headline =
    kind === "noProviders"
      ? t("errors.noProviders")
      : kind === "noKey"
        ? t("errors.noKey")
        : kind === "noContext"
          ? t("errors.noContext")
          : t("errors.failed", { message });
  return (
    <div className="error-banner" role="alert">
      <span>{headline}</span>
      {kind === "noProviders" && (
        <button type="button" onClick={onOpenSetup}>
          {t("errors.openSetup")}
        </button>
      )}
      {kind === "noKey" && (
        <button type="button" onClick={onOpenSettings}>
          {t("errors.openSettings")}
        </button>
      )}
      {onRetry !== null && (
        <button type="button" onClick={onRetry}>
          {t("errors.retry")}
        </button>
      )}
      <button type="button" onClick={onDismiss} aria-label={t("common.close")}>
        ×
      </button>
    </div>
  );
}
