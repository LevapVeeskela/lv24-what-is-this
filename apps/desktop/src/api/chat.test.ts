// Regression: Tauri 2 `#[tauri::command]` deserializes args from camelCase
// by default, so `chat_start`/`chat_cancel` must send `requestId` (never
// `request_id`), and a session replacement must cancel the old `requestId`.

import { beforeEach, describe, expect, it, vi } from "vitest";
import { mockIPC } from "@tauri-apps/api/mocks";
import { cancelChat, prepareSession, setSessionProvider, startChat } from "./chat";

let lastCall: { cmd: string; args: unknown } | null = null;

beforeEach(() => {
  lastCall = null;
  mockIPC((cmd, args) => {
    lastCall = { cmd, args };
  });
  vi.spyOn(console, "warn").mockImplementation(() => undefined);
});

describe("chat invoke keys", () => {
  it("sends camelCase requestId for chat_start", async () => {
    await startChat("r1", "hello", "openai", "gpt-4o");
    expect(lastCall?.cmd).toBe("chat_start");
    expect(lastCall?.args).toEqual({
      requestId: "r1",
      prompt: "hello",
      provider: "openai",
      model: "gpt-4o",
    });
    expect(lastCall?.args).not.toHaveProperty("request_id");
  });

  it("sends camelCase requestId for chat_cancel (replacement path)", async () => {
    // A new request cancels the in-flight turn with its request id.
    await cancelChat("old-id");
    expect(lastCall?.cmd).toBe("chat_cancel");
    expect(lastCall?.args).toEqual({ requestId: "old-id" });
    expect(lastCall?.args).not.toHaveProperty("request_id");
  });

  it("defaults optional provider/model to null", async () => {
    await startChat("r2", "hi");
    expect(lastCall?.args).toEqual({
      requestId: "r2",
      prompt: "hi",
      provider: null,
      model: null,
    });
    await prepareSession(["C:\\a.txt"]);
    expect(lastCall?.args).toEqual({
      paths: ["C:\\a.txt"],
      provider: null,
      model: null,
    });
    await setSessionProvider("openai", null);
    expect(lastCall?.args).toEqual({ provider: "openai", model: null });
  });
});
