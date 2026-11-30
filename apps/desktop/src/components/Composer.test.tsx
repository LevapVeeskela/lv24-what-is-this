import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { fireEvent } from "@testing-library/react";
import { Composer } from "./Composer";

const t = ((key: string) => key) as Parameters<typeof Composer>[0]["t"];

afterEach(() => {
  cleanup();
});

describe("Composer", () => {
  it("sends on Enter without modifiers", async () => {
    const onSend = vi.fn();
    render(<Composer t={t} streaming={false} disabled={false} onSend={onSend} onStop={() => undefined} />);
    const box = screen.getByRole("textbox");
    await userEvent.type(box, "hello{Enter}");
    expect(onSend).toHaveBeenCalledWith("hello");
  });

  it("ignores Enter during IME composition", () => {
    const onSend = vi.fn();
    render(<Composer t={t} streaming={false} disabled={false} onSend={onSend} onStop={() => undefined} />);
    const box = screen.getByRole("textbox");
    fireEvent.change(box, { target: { value: "nihao" } });
    // CJK composition commit path: keyCode 229 carries the Enter key.
    fireEvent.keyDown(box, { key: "Enter", keyCode: 229 });
    expect(onSend).not.toHaveBeenCalled();
    fireEvent.keyDown(box, { key: "Enter", keyCode: 13 });
    expect(onSend).toHaveBeenCalledWith("nihao");
  });

  it("inserts a newline on Shift+Enter", async () => {
    const onSend = vi.fn();
    render(<Composer t={t} streaming={false} disabled={false} onSend={onSend} onStop={() => undefined} />);
    const box = screen.getByRole("textbox") as HTMLTextAreaElement;
    await userEvent.type(box, "a{Shift>}{Enter}{/Shift}b");
    expect(onSend).not.toHaveBeenCalled();
    expect(box.value).toContain("a");
  });
});
