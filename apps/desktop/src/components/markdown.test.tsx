import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { classifyError } from "./ErrorBanner";
import { MessageList } from "./MessageList";
import { translate } from "../i18n";

const t = (key: Parameters<typeof translate>[1], vars?: Record<string, string | number>) =>
  translate("en", key, vars);

afterEach(() => {
  cleanup();
});

describe("markdown rendering", () => {
  it("does not render raw HTML and renders code blocks", () => {
    render(
      <MessageList
        t={t}
        thinking={false}
        messages={[
          {
            id: "r1",
            role: "assistant",
            text: "<script>alert(1)</script>\n\n```ts\nconst x = 1;\n```",
            pending: false,
          },
        ]}
      />,
    );
    expect(document.querySelector("script")).toBeNull();
    expect(screen.getByText("<script>alert(1)</script>", { exact: false })).toBeDefined();
    expect(screen.getByText("const x = 1;")).toBeDefined();
  });

  it("gives every fenced code block a copy button that copies the raw code", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    render(
      <MessageList
        t={t}
        thinking={false}
        messages={[
          {
            id: "r1",
            role: "assistant",
            text: "Prose\n\n```py\nprint(1)\nprint(2)\n```\n\n```js\nlet y = 2;\n```",
            pending: false,
          },
        ]}
      />,
    );
    // One copy button per fenced block (plus the message-level one outside).
    const codeButtons = document.querySelectorAll<HTMLButtonElement>(".code-block .copy-button");
    expect(codeButtons).toHaveLength(2);
    await user.click(codeButtons[0]!);
    expect(writeText).toHaveBeenCalledWith("print(1)\nprint(2)\n");
    expect(await screen.findByText("Copied")).toBeDefined();
  });

  it("streams reasoning with a live elapsed label while thinking", () => {
    render(
      <MessageList
        t={t}
        thinking
        elapsed={7}
        reasoning={{ requestId: "r1", text: "step by step", live: true }}
        messages={[{ id: "r1", role: "assistant", text: "", pending: true }]}
      />,
    );
    expect(screen.getByText("step by step")).toBeDefined();
    expect(screen.getByText("Thinking… 7s")).toBeDefined();
  });

  it("collapses reasoning into a toggle after the turn ends", () => {
    render(
      <MessageList
        t={t}
        thinking={false}
        elapsed={null}
        reasoning={{ requestId: "r1", text: "step by step", live: false }}
        messages={[{ id: "r1", role: "assistant", text: "Answer", pending: false }]}
      />,
    );
    expect(screen.getByText("Reasoning")).toBeDefined();
    expect(screen.queryByText("step by step")).toBeNull();
  });

  it("shows the elapsed time in the pending assistant placeholder", () => {
    render(
      <MessageList
        t={t}
        thinking
        elapsed={12}
        messages={[{ id: "r2", role: "assistant", text: "", pending: true }]}
      />,
    );
    expect(screen.getByText("Thinking… 12s")).toBeDefined();
  });
});

describe("classifyError", () => {
  it("maps known backend shapes to inline shortcuts", () => {
    expect(classifyError("no provider configured; open setup to add one")).toBe("noProviders");
    expect(classifyError('no API key for provider "x"; add one in Settings')).toBe("noKey");
    expect(classifyError("no usable context")).toBe("noContext");
    expect(classifyError("provider timed out after 15 s")).toBe("generic");
  });
});
