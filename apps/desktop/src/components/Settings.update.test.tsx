import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { mockIPC } from "@tauri-apps/api/mocks";
import { Settings } from "./Settings";
import type { AppStateDto } from "../api/state";
import type { UpdateCheckDto } from "../api/update";
import { translate } from "../i18n";

const t = (key: Parameters<typeof translate>[1], vars?: Record<string, string | number>) =>
  translate("en", key, vars);

function dto(): AppStateDto {
  return {
    providers: [],
    defaultProvider: null,
    locale: "en",
    localeSetting: "system",
    systemLocale: "en",
    theme: "system",
    menuStatus: {
      installed: true,
      topLevel: false,
      fallback: true,
      cachePresent: true,
      packageName: "LV24.WhatIsThis",
      version: null,
    },
    version: "0.1.1",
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
    projectOverlayError: null,
    userConfig: null,
    loadError: null,
    configWritable: true,
    pendingView: null,
  };
}

interface Calls {
  check: number;
  apply: number;
}

function mockBackend(
  check: UpdateCheckDto | (() => Promise<UpdateCheckDto>),
  applyError?: string,
): Calls {
  const calls: Calls = { check: 0, apply: 0 };
  mockIPC((cmd) => {
    if (cmd === "update_check") {
      calls.check += 1;
      return typeof check === "function" ? check() : check;
    }
    if (cmd === "update_apply") {
      calls.apply += 1;
      if (applyError !== undefined) {
        return Promise.reject(new Error(applyError));
      }
      return { started: true, version: "0.2.0" };
    }
    return undefined;
  });
  return calls;
}

function renderSettings(): void {
  render(<Settings t={t} dto={dto()} onState={() => undefined} onClose={() => undefined} />);
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("Settings updates", () => {
  it("checks on demand and offers Install for a newer release", async () => {
    const calls = mockBackend({
      current: "0.1.1",
      available: { version: "0.2.0", channel: "stable" },
      error: null,
    });
    renderSettings();
    const user = userEvent.setup();
    await user.click(screen.getByTestId("settings-update-check"));
    expect(calls.check).toBe(1);
    expect(
      await screen.findByText("Version 0.2.0 (stable) is available."),
    ).toBeDefined();

    await user.click(screen.getByTestId("settings-update-install"));
    expect(calls.apply).toBe(1);
    expect(await screen.findByText("Restarting to finish the update…")).toBeDefined();
  });

  it("reports up to date with the running version", async () => {
    mockBackend({ current: "0.1.1", available: null, error: null });
    renderSettings();
    const user = userEvent.setup();
    await user.click(screen.getByTestId("settings-update-check"));
    expect(await screen.findByText("You are up to date (0.1.1).")).toBeDefined();
  });

  it("shows a check failure inline and keeps Settings usable", async () => {
    mockBackend({
      current: "0.1.1",
      available: null,
      error: "update: HTTP 403 from https://api.github.com/repos/x/y/releases",
    });
    renderSettings();
    const user = userEvent.setup();
    await user.click(screen.getByTestId("settings-update-check"));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("Update check failed:");
    expect(alert.textContent).toContain("HTTP 403");
    expect((screen.getByTestId("settings-update-check") as HTMLButtonElement).disabled).toBe(
      false,
    );
  });

  it("shows an apply failure inline and leaves Install available for retry", async () => {
    mockBackend(
      {
        current: "0.1.1",
        available: { version: "0.2.0", channel: "stable" },
        error: null,
      },
      "update: wit-update-helper.exe is missing next to the app",
    );
    renderSettings();
    const user = userEvent.setup();
    await user.click(screen.getByTestId("settings-update-check"));
    await user.click(await screen.findByTestId("settings-update-install"));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("Update failed:");
    expect(alert.textContent).toContain("wit-update-helper.exe");
    expect((screen.getByTestId("settings-update-install") as HTMLButtonElement).disabled).toBe(
      false,
    );
  });
});
