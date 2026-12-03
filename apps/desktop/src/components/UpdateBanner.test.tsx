import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { UpdateBanner } from "./UpdateBanner";
import { translate } from "../i18n";
import type { Locale } from "../i18n";

const t = (key: Parameters<typeof translate>[1], vars?: Record<string, string | number>) =>
  translate("en", key, vars);

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("UpdateBanner", () => {
  it("shows the version and channel with install and later actions", async () => {
    const onInstall = vi.fn();
    const onLater = vi.fn();
    render(
      <UpdateBanner
        t={t}
        available={{ version: "0.2.0", channel: "stable" }}
        applying={false}
        restarting={false}
        error={null}
        onInstall={onInstall}
        onLater={onLater}
      />,
    );
    expect(screen.getByText("Update available")).toBeDefined();
    expect(screen.getByText(/Version 0\.2\.0 \(stable\) is available/)).toBeDefined();
    await userEvent.click(screen.getByTestId("update-install"));
    expect(onInstall).toHaveBeenCalledTimes(1);
    await userEvent.click(screen.getByTestId("update-later"));
    expect(onLater).toHaveBeenCalledTimes(1);
  });

  it("disables the actions while applying or restarting", () => {
    const { rerender } = render(
      <UpdateBanner
        t={t}
        available={{ version: "0.2.0", channel: "beta" }}
        applying
        restarting={false}
        error={null}
        onInstall={() => undefined}
        onLater={() => undefined}
      />,
    );
    expect(screen.getByText("Downloading and installing…")).toBeDefined();
    expect((screen.getByTestId("update-install") as HTMLButtonElement).disabled).toBe(true);
    expect((screen.getByTestId("update-later") as HTMLButtonElement).disabled).toBe(true);

    rerender(
      <UpdateBanner
        t={t}
        available={{ version: "0.2.0", channel: "beta" }}
        applying={false}
        restarting
        error={null}
        onInstall={() => undefined}
        onLater={() => undefined}
      />,
    );
    expect(screen.getByText("Restarting to finish the update…")).toBeDefined();
  });

  it("renders a secret-free failure inline and keeps the banner", () => {
    render(
      <UpdateBanner
        t={t}
        available={{ version: "0.2.0", channel: "stable" }}
        applying={false}
        restarting={false}
        error="update: HTTP 404 from https://api.github.com/repos/x/y/releases"
        onInstall={() => undefined}
        onLater={() => undefined}
      />,
    );
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toContain("Update failed:");
    expect(alert.textContent).toContain("HTTP 404");
    expect((screen.getByTestId("update-install") as HTMLButtonElement).disabled).toBe(false);
  });

  it("localizes the banner in Russian and Chinese", () => {
    for (const [locale, title] of [
      ["ru", "Доступно обновление"],
      ["zh-CN", "有可用更新"],
    ] as const satisfies Array<[Locale, string]>) {
      const { unmount } = render(
        <UpdateBanner
          t={(key, vars) => translate(locale, key, vars)}
          available={{ version: "0.2.0", channel: "stable" }}
          applying={false}
          restarting={false}
          error={null}
          onInstall={() => undefined}
          onLater={() => undefined}
        />,
      );
      expect(screen.getByText(title)).toBeDefined();
      unmount();
    }
  });
});
