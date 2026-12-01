import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { ContextBar, formatBytes, formatTokens } from "./ContextBar";
import type { ContextSummary } from "./ContextBar";
import { Sidebar } from "./Sidebar";
import { translate } from "../i18n";

const t = (key: Parameters<typeof translate>[1], vars?: Record<string, string | number>) =>
  translate("en", key, vars);

const summary: ContextSummary = {
  files: 3,
  totalBytes: 42_112,
  estimatedTokens: 12_345,
  truncated: false,
};

afterEach(() => {
  cleanup();
});

describe("formatTokens", () => {
  it("formats token counts compactly, never raw", () => {
    expect(formatTokens(0)).toBe("0");
    expect(formatTokens(40)).toBe("40");
    expect(formatTokens(999)).toBe("999");
    expect(formatTokens(9_500)).toBe("9.5k");
    expect(formatTokens(167_000)).toBe("167k");
    expect(formatTokens(501_337)).toBe("501k");
  });
});

describe("formatBytes", () => {
  it("formats bytes as B/KB/MB", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(42_112)).toBe("41.1 KB");
    expect(formatBytes(5 * 1024 * 1024)).toBe("5.0 MB");
  });
});

describe("ContextBar chips", () => {
  it("renders compact chips without raw numbers", () => {
    render(<ContextBar t={t} summary={summary} />);
    expect(screen.getByText("3 files")).toBeDefined();
    expect(screen.getByText("41.1 KB")).toBeDefined();
    expect(screen.getByText("~12k tokens")).toBeDefined();
    expect(screen.queryByText(/501337|42 112|42112/)).toBeNull();
  });

  it("keeps the top bar compact: no large-context warning chip here", () => {
    render(
      <ContextBar
        t={t}
        summary={{ ...summary, estimatedTokens: 100_001 }}
      />,
    );
    expect(screen.queryByText("Large context — the answer may take longer.")).toBeNull();
  });

  it("renders nothing without context", () => {
    const { container } = render(
      <ContextBar t={t} summary={{ files: 0, totalBytes: 0, estimatedTokens: 0, truncated: false }} />,
    );
    expect(container.children.length).toBe(0);
  });
});

describe("Sidebar context block", () => {
  it("shows the formatted summary and the large-context warning", () => {
    render(
      <Sidebar
        t={t}
        providers={[]}
        providerId={null}
        streaming={false}
        summary={{ files: 3, totalBytes: 501_337, estimatedTokens: 167_000, truncated: false }}
        paths={["src/main.rs"]}
        maxContextTokens={null}
        canReduceContext={false}
        onNewChat={() => undefined}
        onProviderChange={() => undefined}
        onReduceContext={() => undefined}
        onOpenSettings={() => undefined}
      />,
    );
    expect(screen.getByText("3 files · 489.6 KB · ~167k tokens")).toBeDefined();
    expect(screen.getByText("Large context — the answer may take longer.")).toBeDefined();
    expect(screen.getByText("Show files")).toBeDefined();
  });

  it("shows the empty-context hint and hides the provider list without providers", () => {
    render(
      <Sidebar
        t={t}
        providers={[]}
        providerId={null}
        streaming={false}
        summary={{ files: 0, totalBytes: 0, estimatedTokens: 0, truncated: false }}
        paths={[]}
        maxContextTokens={null}
        canReduceContext={false}
        onNewChat={() => undefined}
        onProviderChange={() => undefined}
        onReduceContext={() => undefined}
        onOpenSettings={() => undefined}
      />,
    );
    expect(screen.getByText("No files selected. Use the Explorer menu to add context.")).toBeDefined();
    expect(screen.queryByText("Providers")).toBeNull();
  });
});
