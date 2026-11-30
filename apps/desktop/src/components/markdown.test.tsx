import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { classifyError } from "./ErrorBanner";
import { MessageList } from "./MessageList";
import { translate } from "../i18n";

const t = (key: Parameters<typeof translate>[1], vars?: Record<string, string | number>) =>
  translate("en", key, vars);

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
});

describe("classifyError", () => {
  it("maps known backend shapes to inline shortcuts", () => {
    expect(classifyError("no provider configured; open setup to add one")).toBe("noProviders");
    expect(classifyError('no API key for provider "x"; add one in Settings')).toBe("noKey");
    expect(classifyError("no usable context")).toBe("noContext");
    expect(classifyError("provider timed out after 15 s")).toBe("generic");
  });
});
