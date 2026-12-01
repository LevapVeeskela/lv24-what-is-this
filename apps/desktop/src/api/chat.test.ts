// Regression: Tauri 2 `#[tauri::command]` deserializes args from camelCase
// by default, so `chat_start`/`chat_cancel` must send `requestId` (never
// `request_id`), and a session replacement must cancel the old `requestId`.

import { beforeEach, describe, expect, it, vi } from "vitest";
import { mockIPC } from "@tauri-apps/api/mocks";
import { cancelChat, popTurn, prepareSession, REASONING_EFFORTS, setSessionProvider, startChat } from "./chat";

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
      reasoningEffort: null,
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

  it("sends the reasoning effort for chat_start (Fast=none, Deep=high)", async () => {
    await startChat("r3", "hi", null, null, "none");
    expect(lastCall?.args).toMatchObject({ reasoningEffort: "none" });
    await startChat("r4", "hi", null, null, "high");
    expect(lastCall?.args).toMatchObject({ reasoningEffort: "high" });
  });

  it("sends includeReply for chat_pop_turn (retry/regenerate)", async () => {
    await popTurn(true);
    expect(lastCall?.cmd).toBe("chat_pop_turn");
    expect(lastCall?.args).toEqual({ includeReply: true });
    expect(lastCall?.args).not.toHaveProperty("include_reply");
    await popTurn(false);
    expect(lastCall?.args).toEqual({ includeReply: false });
  });

  it("defaults optional provider/model/effort to null", async () => {
    await startChat("r2", "hi");
    expect(lastCall?.args).toEqual({
      requestId: "r2",
      prompt: "hi",
      provider: null,
      model: null,
      reasoningEffort: null,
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

  it("exposes the Fast→Deep effort ladder", () => {
    expect(REASONING_EFFORTS).toEqual(["auto", "none", "low", "high"]);
  });
});
