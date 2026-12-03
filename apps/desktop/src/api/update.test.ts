import { afterEach, describe, expect, it, vi } from "vitest";
import { mockIPC } from "@tauri-apps/api/mocks";
import { applyUpdate, checkForUpdates, hasUpdate, updateStatus } from "./update";
import type { UpdateCheckDto, UpdateStatusDto } from "./update";

afterEach(() => {
  vi.restoreAllMocks();
});

describe("update API wrappers", () => {
  it("calls the update commands and returns their payloads", async () => {
    const calls: string[] = [];
    const check: UpdateCheckDto = {
      current: "0.1.1",
      available: { version: "0.2.0", channel: "stable" },
      error: null,
    };
    const status: UpdateStatusDto = {
      ...check,
      channel: "stable",
      checking: false,
      disabled: false,
      lastCheckedAt: 1_700_000_000,
    };
    mockIPC((cmd) => {
      calls.push(cmd);
      if (cmd === "update_check") {
        return check;
      }
      if (cmd === "update_status") {
        return status;
      }
      if (cmd === "update_apply") {
        return { started: true, version: "0.2.0" };
      }
      return undefined;
    });

    await expect(checkForUpdates()).resolves.toEqual(check);
    await expect(updateStatus()).resolves.toEqual(status);
    await expect(applyUpdate()).resolves.toEqual({ started: true, version: "0.2.0" });
    expect(calls).toEqual(["update_check", "update_status", "update_apply"]);
  });

  it("detects an available update only when a version is present", () => {
    expect(hasUpdate({ current: "0.1.1", available: null, error: null })).toBe(false);
    expect(hasUpdate(null)).toBe(false);
    expect(
      hasUpdate({
        current: "0.1.1",
        available: { version: "0.2.0", channel: "beta" },
        error: null,
      }),
    ).toBe(true);
    expect(
      hasUpdate({
        current: "0.1.1",
        available: { version: "", channel: "stable" },
        error: null,
      }),
    ).toBe(false);
  });
});
