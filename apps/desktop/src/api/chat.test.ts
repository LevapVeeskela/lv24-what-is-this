// Regression: Tauri 2 `#[tauri::command]` deserializes args from camelCase
// by default, so `chat_start`/`chat_cancel` must send `requestId` (never
// `request_id`), and a session replacement must cancel the old `requestId`.

import { beforeEach, describe, expect, it, vi } from "vitest";
import { mockIPC } from "@tauri-apps/api/mocks";
import {
  cancelChat,
  editContext,
  effortOptionsFor,
  getContextFiles,
  keepEffort,
  popTurn,
  prepareSession,
  REASONING_LEVELS,
  setSessionProvider,
  startChat,
} from "./chat";
import type { ModelInfoDto } from "./state";

let lastCall: { cmd: string; args: unknown } | null = null;

beforeEach(() => {
  lastCall = null;
  mockIPC((cmd, args) => {
    lastCall = { cmd, args };
  });
  vi.spyOn(console, "warn").mockImplementation(() => undefined);
});

describe("chat invoke keys", () => {
  it("requests a bounded context page with the exact bundle revision", async () => {
    await getContextFiles("17", 100);
    expect(lastCall).toEqual({ cmd: "get_context_files", args: { contextRevision: "17", offset: 100 } });
  });

  it("sends the exact prior selection and revision when editing context", async () => {
    await editContext(["C:\\a.txt"], "42", ["C:\\b.txt"]);
    expect(lastCall).toEqual({ cmd: "edit_context", args: {
      expectedPaths: ["C:\\a.txt"], expectedRevision: "42", paths: ["C:\\b.txt"],
    } });
  });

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
      requestId: null,
    });
    await prepareSession(["C:\\b.txt"], "openai", null, "rq-9");
    expect(lastCall?.args).toEqual({
      paths: ["C:\\b.txt"],
      provider: "openai",
      model: null,
      requestId: "rq-9",
    });
    expect(lastCall?.args).not.toHaveProperty("request_id");
    await setSessionProvider("openai", null);
    expect(lastCall?.args).toEqual({ provider: "openai", model: null });
  });

  it("exposes the provider effort scale for option sanitization", () => {
    expect(REASONING_LEVELS).toEqual(["none", "minimal", "low", "medium", "high", "xhigh", "max"]);
  });
});

describe("effort options from model metadata", () => {
  const models: ModelInfoDto[] = [
    { id: "glm-5.3-flash", reasoningEfforts: ["low", "high", "max"] },
    { id: "bare", reasoningEfforts: [] },
    { id: "odd", reasoningEfforts: ["low", "bogus", "low"] },
  ];

  it("lists Auto first, then exactly the model's levels", () => {
    expect(effortOptionsFor("glm-5.3-flash", models)).toEqual(["auto", "low", "high", "max"]);
  });

  it("falls back to Auto only when no levels are reported", () => {
    expect(effortOptionsFor("bare", models)).toEqual(["auto"]);
    expect(effortOptionsFor("unknown-model", models)).toEqual(["auto"]);
  });

  it("drops unknown and duplicate levels", () => {
    expect(effortOptionsFor("odd", models)).toEqual(["auto", "low"]);
  });
});

describe("effort reset on model switch", () => {
  it("keeps the effort when the new model offers it", () => {
    expect(keepEffort("high", ["auto", "low", "high"])).toBe("high");
    expect(keepEffort("auto", ["auto"])).toBe("auto");
  });

  it("resets to Auto when the new model does not offer it", () => {
    expect(keepEffort("max", ["auto", "low", "high"])).toBe("auto");
  });
});
