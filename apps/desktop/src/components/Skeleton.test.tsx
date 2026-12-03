import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AppSkeleton, LoadingBlock } from "./Skeleton";
import { Welcome } from "./Welcome";
import { Composer } from "./Composer";
import { MessageList } from "./MessageList";
import { translate } from "../i18n";
import type { Translate } from "./Header";

const t: Translate = (key, vars) => translate("en", key, vars);
afterEach(cleanup);

describe("loading and welcome states", () => {
  it("announces boot loading and exposes no fake controls", () => {
    const { container } = render(<AppSkeleton t={t} />);
    expect(screen.getByRole("status").getAttribute("aria-busy")).toBe("true");
    expect(screen.getByText(t("app.loading"))).toBeDefined();
    expect(screen.queryByRole("button")).toBeNull();
    expect(container.querySelectorAll(".skeleton-line").length).toBeGreaterThan(8);
  });

  it("shows a named status while context prepares, not active suggestions", () => {
    const onPrompt = vi.fn();
    const { rerender } = render(<Welcome t={t} hasContext busy onPrompt={onPrompt} onSettings={() => undefined} />);
    expect(screen.getByRole("status").textContent).toContain(t("context.preparing"));
    expect(screen.queryByRole("button")).toBeNull();
    rerender(<Welcome t={t} hasContext busy={false} onPrompt={onPrompt} onSettings={() => undefined} />);
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.getAllByRole("button")).toHaveLength(3);
  });

  it("provides the configuration shortcut when no context is selected", async () => {
    const onSettings = vi.fn();
    render(<Welcome t={t} hasContext={false} busy={false} onPrompt={() => undefined} onSettings={onSettings} />);
    await userEvent.click(screen.getByRole("button", { name: t("welcome.configure") }));
    expect(onSettings).toHaveBeenCalledOnce();
  });

  it("fills the composer from a suggestion without sending automatically", async () => {
    const onSend = vi.fn();
    const user = userEvent.setup();
    const { rerender } = render(<Composer t={t} disabled={false} streaming={false}
      onSend={onSend} onStop={() => undefined} />);
    rerender(<Composer t={t} disabled={false} streaming={false}
      onSend={onSend} onStop={() => undefined} suggestion={{ id: "first", text: "Review the files" }} />);
    const textarea = screen.getByRole("textbox") as HTMLTextAreaElement;
    expect(textarea.value).toBe("Review the files");
    expect(document.activeElement).toBe(textarea);
    expect(onSend).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: t("chat.send") }));
    expect(onSend).toHaveBeenCalledExactlyOnceWith("Review the files");
    expect(textarea.value).toBe("");
  });

  it("hides decorative placeholders from accessibility APIs", () => {
    const { container } = render(<LoadingBlock label="Working" lines={4} />);
    expect(screen.getByRole("status").textContent).toBe("Working");
    expect(container.querySelector(".skeleton-lines")?.getAttribute("aria-hidden")).toBe("true");
    expect(container.querySelectorAll(".skeleton-line")).toHaveLength(4);
  });

  it("replaces the waiting skeleton with the first assistant text", () => {
    const { container, rerender } = render(<MessageList t={t}
      messages={[{ id: "a", role: "assistant", text: "", pending: true }]} thinking elapsed={3} />);
    expect(container.querySelectorAll(".response-loading .skeleton-line")).toHaveLength(3);
    rerender(<MessageList t={t} messages={[{ id: "a", role: "assistant", text: "Ready", pending: true }]} thinking />);
    expect(container.querySelector(".response-loading")).toBeNull();
    expect(screen.getByText("Ready")).toBeDefined();
  });
});
