// Compact update banner (spec §10): shows the newer version and channel with
// "Install and restart" / "Later", then progress or the secret-free failure.
// The actual apply is a backend helper hand-off; this component only renders
// state and reports intent.

import type { Translate } from "./Header";
import type { UpdateAvailableDto } from "../api/update";

export interface UpdateBannerProps {
  t: Translate;
  available: UpdateAvailableDto;
  /** Download/stage in flight. */
  applying: boolean;
  /** Helper spawned; the app is about to exit and relaunch. */
  restarting: boolean;
  /** Secret-free failure of the last apply attempt. */
  error: string | null;
  onInstall: () => void;
  onLater: () => void;
}

export function UpdateBanner({
  t,
  available,
  applying,
  restarting,
  error,
  onInstall,
  onLater,
}: UpdateBannerProps) {
  const busy = applying || restarting;
  return (
    <section className="update-banner" role="status" data-testid="update-banner">
      <div className="update-banner-text">
        <strong>{t("update.title")}</strong>{" "}
        <span>
          {t("update.available", {
            version: available.version,
            channel: available.channel,
          })}
        </span>
        {applying && <span className="update-progress">{t("update.applying")}</span>}
        {restarting && <span className="update-progress">{t("update.restarting")}</span>}
        {error !== null && (
          <span className="inline-error" role="alert">
            {t("update.applyFailed", { message: error })}
          </span>
        )}
      </div>
      <div className="update-banner-actions">
        <button
          type="button"
          className="update-install"
          disabled={busy}
          onClick={onInstall}
          data-testid="update-install"
        >
          {t("update.install")}
        </button>
        <button
          type="button"
          className="ghost-button"
          disabled={busy}
          onClick={onLater}
          data-testid="update-later"
        >
          {t("update.later")}
        </button>
      </div>
    </section>
  );
}
