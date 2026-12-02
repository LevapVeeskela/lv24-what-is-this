import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { MessageList } from "./MessageList";
import type { ChatMessage } from "../api/chatReducer";

const t = ((key: string) => key) as Parameters<typeof MessageList>[0]["t"];

const messages: ChatMessage[] = [
  { id: "u1", role: "user", text: "what is this?", pending: false },
  { id: "r1", role: "assistant", text: "partial", pending: true },
];

afterEach(() => {
  cleanup();
});

describe("MessageList live regions", () => {
  it("does not make the whole streaming transcript live", () => {
    render(<MessageList t={t} messages={messages} thinking />);
    const transcript = screen.getByLabelText("messages");
    expect(transcript.getAttribute("aria-live")).toBeNull();
  });

  it("announces the turn state from a small status region", () => {
    render(<MessageList t={t} messages={messages} thinking />);
    const status = screen.getByRole("status");
    expect(status.getAttribute("aria-live")).toBe("polite");
    expect(status.textContent).toBe("chat.thinking");
    // Token deltas live in the transcript, not in the live region.
    expect(status.textContent).not.toContain("partial");
  });

  it("clears the announcement once the turn finishes", () => {
    render(<MessageList t={t} messages={messages} thinking={false} />);
    expect(screen.getByRole("status").textContent).toBe("");
  });
});
