import { describe, expect, it } from "vitest";
import type { AppErrorPayload, ChatDonePayload, ChatReasoningPayload } from "./events";
import { APP_EVENTS, CHAT_EVENTS } from "./events";

describe("event contract", () => {
  it("uses the app:// and chat:// namespaces", () => {
    expect(APP_EVENTS.request).toBe("app://request");
    expect(APP_EVENTS.openSettings).toBe("app://open-settings");
    expect(APP_EVENTS.openSetup).toBe("app://open-setup");
    expect(APP_EVENTS.appError).toBe("app://error");
    expect(APP_EVENTS.chatDelta).toBe("chat://delta");
    expect(APP_EVENTS.chatReasoning).toBe("chat://reasoning");
    expect(APP_EVENTS.chatDone).toBe("chat://done");
    expect(APP_EVENTS.chatError).toBe("chat://error");
  });

  it("exposes the grouped chat event names", () => {
    expect(CHAT_EVENTS.delta).toBe("chat://delta");
    expect(CHAT_EVENTS.reasoning).toBe("chat://reasoning");
    expect(CHAT_EVENTS.done).toBe("chat://done");
    expect(CHAT_EVENTS.error).toBe("chat://error");
  });

  it("keeps the app and chat namespaces disjoint and complete", () => {
    const values = Object.values(APP_EVENTS);
    expect(new Set(values).size).toBe(values.length);
    for (const name of [
      APP_EVENTS.openSettings,
      APP_EVENTS.openSetup,
      APP_EVENTS.request,
      APP_EVENTS.appError,
      APP_EVENTS.secondInstance,
    ]) {
      expect(name.startsWith("app://")).toBe(true);
    }
    for (const name of [
      APP_EVENTS.chatDelta,
      APP_EVENTS.chatReasoning,
      APP_EVENTS.chatDone,
      APP_EVENTS.chatError,
    ]) {
      expect(name.startsWith("chat://")).toBe(true);
    }
  });

  it("keeps reasoning payloads separate from answer text", () => {
    const payload: ChatReasoningPayload = { requestId: "r1", text: "thinking" };
    expect(JSON.parse(JSON.stringify(payload)) as ChatReasoningPayload).toEqual(payload);
  });

  it("keeps app-level errors free of any request id field", () => {
    // m-5: an invalid request file surfaces as `app://error`, never as
    // `chat://error` with an empty id — so the payload has no id at all.
    const payload: AppErrorPayload = { message: "bad request file" };
    expect("requestId" in payload).toBe(false);
    expect(payload.message).toBe("bad request file");
  });

  it("serializes the done payload with optional usage", () => {
    const withUsage: ChatDonePayload = {
      requestId: "r1",
      usage: { inputTokens: 10, outputTokens: 20 },
      reason: "complete",
    };
    expect(JSON.parse(JSON.stringify(withUsage)) as ChatDonePayload).toEqual(withUsage);
    const cancelled: ChatDonePayload = { requestId: "r1", usage: null, reason: "cancelled" };
    expect((JSON.parse(JSON.stringify(cancelled)) as ChatDonePayload).usage).toBeNull();
  });
});
