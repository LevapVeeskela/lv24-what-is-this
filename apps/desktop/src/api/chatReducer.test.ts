import { describe, expect, it } from "vitest";
import { chatReducer, initialChatState } from "./chatReducer";

describe("chatReducer", () => {
  it("appends deltas and completes on done, keeping the prompt", () => {
    let state = chatReducer(initialChatState, {
      type: "start",
      requestId: "r1",
      prompt: "what is this?",
    });
    expect(state.messages).toHaveLength(2);
    expect(state.messages[0]).toMatchObject({ role: "user", text: "what is this?" });
    expect(state.activeRequestId).toBe("r1");

    state = chatReducer(state, { type: "delta", requestId: "r1", text: "hello " });
    state = chatReducer(state, { type: "delta", requestId: "r1", text: "world" });
    expect(state.messages[1].text).toBe("hello world");

    state = chatReducer(state, { type: "done", requestId: "r1" });
    expect(state.messages[1]).toMatchObject({ text: "hello world", pending: false });
    expect(state.activeRequestId).toBeNull();
  });

  it("keeps partial text on error and records the message", () => {
    let state = chatReducer(initialChatState, { type: "start", requestId: "r1", prompt: "q" });
    state = chatReducer(state, { type: "delta", requestId: "r1", text: "partial" });
    state = chatReducer(state, { type: "error", requestId: "r1", message: "no API key" });
    expect(state.messages[1].text).toBe("partial");
    expect(state.messages[1].pending).toBe(false);
    expect(state.error).toBe("no API key");
    expect(state.activeRequestId).toBeNull();
  });

  it("ignores stale request ids", () => {
    let state = chatReducer(initialChatState, { type: "start", requestId: "r2", prompt: "q" });
    const before = state;
    state = chatReducer(state, { type: "delta", requestId: "r1", text: "stale" });
    expect(state).toBe(before);
    state = chatReducer(state, { type: "done", requestId: "r1" });
    expect(state.activeRequestId).toBe("r2");
    state = chatReducer(state, { type: "error", requestId: "r1", message: "stale" });
    expect(state.error).toBeNull();
  });

  it("cancels the in-flight turn", () => {
    let state = chatReducer(initialChatState, { type: "start", requestId: "r1", prompt: "q" });
    state = chatReducer(state, { type: "cancel", requestId: "r1" });
    expect(state.activeRequestId).toBeNull();
    expect(state.cancelled).toBe(true);
    expect(state.messages[1].pending).toBe(false);
  });

  it("records usage on done and clears on replacement", () => {
    let state = chatReducer(initialChatState, { type: "start", requestId: "r1", prompt: "q" });
    state = chatReducer(state, {
      type: "done",
      requestId: "r1",
      usage: { inputTokens: 10, outputTokens: 20 },
    });
    expect(state.lastUsage).toEqual({ inputTokens: 10, outputTokens: 20 });
    expect(state.activeRequestId).toBeNull();

    // Missing usage clears the previous totals.
    state = chatReducer(state, { type: "start", requestId: "r2", prompt: "q2" });
    state = chatReducer(state, { type: "done", requestId: "r2", usage: null });
    expect(state.lastUsage).toBeNull();

    state = chatReducer(state, { type: "start", requestId: "r3", prompt: "q3" });
    state = chatReducer(state, { type: "request_replacement" });
    expect(state.lastUsage).toBeNull();
    expect(state.messages).toEqual([]);
  });

  it("replaces the session on a new request and clears on reset", () => {
    let state = chatReducer(initialChatState, { type: "start", requestId: "r1", prompt: "q" });
    state = chatReducer(state, { type: "delta", requestId: "r1", text: "text" });
    state = chatReducer(state, { type: "request_replacement" });
    expect(state).toEqual({ ...initialChatState, messages: [] });
    expect(state.activeRequestId).toBeNull();

    state = chatReducer(state, { type: "start", requestId: "r2", prompt: "q2" });
    state = chatReducer(state, { type: "reset" });
    expect(state.messages).toEqual([]);
    expect(state.error).toBeNull();
  });
});
