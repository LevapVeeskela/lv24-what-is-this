import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { mockIPC } from "@tauri-apps/api/mocks";
import { Wizard } from "./Wizard";

const t = ((key: string) => key) as Parameters<typeof Wizard>[0]["t"];

const presets = [
  {
    id: "openai",
    label: "OpenAI",
    kind: "openai_compat",
    baseUrl: "https://api.openai.com/v1",
    local: false,
    keyEnv: "OPENAI_API_KEY",
    contextWindow: 128000,
    maxOutputTokens: 4096,
  },
  {
    id: "ollama",
    label: "Ollama",
    kind: "openai_compat",
    baseUrl: "http://127.0.0.1:11434/v1",
    local: true,
    keyEnv: null,
    contextWindow: 32768,
    maxOutputTokens: 4096,
  },
];

let lastCall: { cmd: string; args: unknown } | null = null;

function mockBackend() {
  lastCall = null;
  mockIPC((cmd, args) => {
    if (cmd === "list_presets") {
      return presets;
    }
    if (cmd === "preview_models") {
      lastCall = { cmd, args };
      return [{ id: "llama3", reasoningEfforts: [] }];
    }
    throw new Error(`unexpected invoke: ${cmd}`);
  });
}

afterEach(() => {
  cleanup();
});

describe("Wizard", () => {
  it("walks preset to details and requires a model on finish", async () => {
    mockBackend();
    const user = userEvent.setup();
    render(
      <Wizard t={t} systemLocale="en" onDone={() => undefined} onClose={() => undefined} />,
    );
    await user.selectOptions(await screen.findByLabelText("wizard.preset"), "ollama");
    await user.click(screen.getByRole("button", { name: "common.next" }));
    const idBox = (await screen.findByLabelText("settings.id")) as HTMLInputElement;
    expect(idBox.value).toBe("ollama");
    await user.click(screen.getByRole("button", { name: "common.next" }));
    expect(await screen.findByText("wizard.finishStep")).toBeDefined();
    await user.click(screen.getByRole("button", { name: "wizard.finish" }));
    expect(await screen.findByText("wizard.needsModel")).toBeDefined();
  });

  it("refreshes models against the unsaved form", async () => {
    mockBackend();
    const user = userEvent.setup();
    render(
      <Wizard t={t} systemLocale="en" onDone={() => undefined} onClose={() => undefined} />,
    );
    await user.selectOptions(await screen.findByLabelText("wizard.preset"), "ollama");
    await user.click(screen.getByRole("button", { name: "common.next" }));
    await screen.findByLabelText("settings.id");
    await user.click(screen.getByRole("button", { name: "settings.refreshModels" }));
    await vi.waitFor(() => expect(lastCall?.cmd).toBe("preview_models"));
    const args = lastCall?.args as { input: { id: string; baseUrl: string; apiKey: string } };
    expect(args.input.id).toBe("ollama");
    expect(args.input.baseUrl).toBe("http://127.0.0.1:11434/v1");
    expect(args.input.apiKey).toBe("none");
  });
});
