import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { ContextFiles } from "./ContextFiles";
import { getContextFiles } from "../api/chat";
import type { ContextFilesPage } from "../api/chat";
import { translate } from "../i18n";
import type { Translate } from "./Header";

vi.mock("../api/chat", () => ({ getContextFiles: vi.fn() }));
const fetchPage = vi.mocked(getContextFiles);
const t: Translate = (key, vars) => translate("en", key, vars);

beforeEach(() => fetchPage.mockReset());
afterEach(cleanup);

describe("ContextFiles", () => {
  it("shows skip reasons and only fetches the next page on demand", async () => {
    fetchPage.mockResolvedValueOnce({
      offset: 0, total: 101,
      files: Array.from({ length: 100 }, (_, i) => ({
        path: i === 0 ? ".env" : "file-" + i + ".txt",
        bytes: 8, included_bytes: i === 0 ? 0 : 8,
        status: i === 0 ? { skipped: "secret" } : "included",
      })),
    }).mockResolvedValueOnce({
      offset: 100, total: 101,
      files: [{ path: "last.txt", bytes: 10, included_bytes: 4, status: "truncated" }],
    });
    render(<ContextFiles t={t} revision="7" />);
    expect(await screen.findByText(/Skipped: secret file/)).toBeDefined();
    expect(fetchPage).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    expect(await screen.findByText("last.txt")).toBeDefined();
    expect(screen.getByText(/Truncated.*4 B \/ 10 B/)).toBeDefined();
    expect(fetchPage).toHaveBeenLastCalledWith("7", 100);
    expect((screen.getByRole("button", { name: "Next" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("does not display a delayed response for a replaced context", async () => {
    let finish: (page: ContextFilesPage) => void = () => undefined;
    fetchPage.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    fetchPage.mockResolvedValueOnce({
      offset: 0, total: 1,
      files: [{ path: "new.txt", bytes: 1, included_bytes: 1, status: "included" }],
    });
    const view = render(<ContextFiles t={t} revision="old" />);
    view.rerender(<ContextFiles t={t} revision="new" />);
    expect(await screen.findByText("new.txt")).toBeDefined();
    await act(async () => {
      finish({ offset: 0, total: 1, files: [
        { path: "stale.txt", bytes: 1, included_bytes: 1, status: "included" },
      ] });
    });
    expect(screen.queryByText("stale.txt")).toBeNull();
    expect(screen.getByText("new.txt")).toBeDefined();
  });

  it("shows an accessible error and supports retry", async () => {
    fetchPage.mockRejectedValueOnce(new Error("unavailable"));
    fetchPage.mockResolvedValueOnce({ offset: 0, total: 0, files: [] });
    render(<ContextFiles t={t} revision="8" />);
    expect(await screen.findByRole("alert")).toBeDefined();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(fetchPage).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });
});
