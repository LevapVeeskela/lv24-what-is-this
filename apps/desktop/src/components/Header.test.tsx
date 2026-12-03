import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Header } from "./Header";
import type { ModelInfoDto } from "../api/state";

const t = ((key: string) => key) as Parameters<typeof Header>[0]["t"];

const noop = () => undefined;

const summary = { files: 1, totalBytes: 10, estimatedTokens: 10, truncated: false };

const providers = [
  {
    id: "p",
    label: "Provider",
    kind: "openai_compat",
    baseUrl: "https://example.test/v1",
    model: "glm-5.3-flash",
    hasKey: true,
    local: false,
    apiKeySource: "none",
    contextWindow: null,
    maxOutputTokens: 4096,
    allowInsecureHttp: false,
    headers: {},
  },
];

const metadata: ModelInfoDto[] = [
  { id: "glm-5.3-flash", reasoningEfforts: ["low", "high", "max"] },
  { id: "bare", reasoningEfforts: [] },
];

function renderHeader(overrides: Partial<Parameters<typeof Header>[0]> = {}) {
  return render(
    <Header
      t={t}
      providers={providers}
      providerId="p"
      model="glm-5.3-flash"
      models={metadata}
      modelsLoading={false}
      modelsError={null}
      summary={summary}
      streaming={false}
      effort="auto"
      localeChoice="en"
      systemLocale="en"
      onProviderChange={noop}
      onModelChange={noop}
      onEffortChange={noop}
      onRefreshModels={noop}
      onLocaleChange={noop}
      {...overrides}
    />,
  );
}

function effortOptions(): string[] {
  const select = screen
    .getAllByRole("combobox")
    .find((el) => el.getAttribute("aria-label") === "header.reasoning");
  if (select === undefined) {
    throw new Error("effort select not found");
  }
  return Array.from(select.querySelectorAll("option")).map(
    (o) => o.getAttribute("value") ?? "",
  );
}

afterEach(() => {
  cleanup();
});

describe("Header effort select", () => {
  it("derives Auto plus exactly the selected model's levels", () => {
    renderHeader();
    expect(effortOptions()).toEqual(["auto", "low", "high", "max"]);
  });

  it("shows Auto only when the model reports no levels", () => {
    renderHeader({ model: "bare" });
    expect(effortOptions()).toEqual(["auto"]);
  });

  it("emits the chosen effort", async () => {
    const onEffortChange = vi.fn();
    renderHeader({ onEffortChange });
    const user = userEvent.setup();
    await user.selectOptions(screen.getByLabelText("header.reasoning"), "high");
    expect(onEffortChange).toHaveBeenCalledWith("high");
  });
});

describe("Header model errors", () => {
  it("shows a localized headline and keeps the raw provider text in details", () => {
    const { container } = renderHeader({ modelsError: "connection refused by provider" });
    expect(screen.getByText("header.modelsFailed")).toBeDefined();
    const details = container.querySelector("details");
    expect(details).not.toBeNull();
    expect(details?.textContent).toContain("common.details");
    // The raw backend message is reachable behind the details affordance,
    // never as the alert headline itself.
    expect(details?.textContent).toContain("connection refused by provider");
  });
});


describe("Header model filtering", () => {
  it("filters case insensitively and preserves the selected model", async () => {
    const user = userEvent.setup();
    const onModelChange = vi.fn();
    renderHeader({ onModelChange, models: [...metadata, { id: "other", reasoningEfforts: [] }] });
    const search = screen.getByRole("searchbox", { name: "header.searchModels" });
    await user.type(search, "BARE");
    const select = screen.getByLabelText("header.model") as HTMLSelectElement;
    expect(Array.from(select.options).map((o) => o.value)).toEqual(["glm-5.3-flash", "bare"]);
    await user.selectOptions(select, "bare");
    expect(onModelChange).toHaveBeenCalledWith("bare");
    await user.clear(search);
    await user.type(search, "missing");
    expect(Array.from(select.options).map((o) => o.value)).toEqual(["glm-5.3-flash"]);
    expect(screen.getByRole("status").textContent).toContain("header.noModelMatches");
  });

  it("disables search while streaming", () => {
    renderHeader({ streaming: true });
    expect((screen.getByRole("searchbox") as HTMLInputElement).disabled).toBe(true);
  });
});
