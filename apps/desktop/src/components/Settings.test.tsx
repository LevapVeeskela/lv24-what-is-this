import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { mockIPC } from "@tauri-apps/api/mocks";
import { Settings } from "./Settings";
import type { AppStateDto, ProviderDto } from "../api/state";
import type { SettingsInput } from "../api/settings";

const t = ((key: string) => key) as Parameters<typeof Settings>[0]["t"];

const provider: ProviderDto = {
  id: "p",
  label: "Provider",
  kind: "openai_compat",
  baseUrl: "https://saved.example/v1",
  model: "saved-model",
  hasKey: true,
  local: false,
  apiKeySource: "keyring",
  contextWindow: 128000,
  maxOutputTokens: 4096,
  allowInsecureHttp: false,
  headers: {},
};

function dto(overrides: Partial<AppStateDto> = {}): AppStateDto {
  return {
    providers: [provider],
    defaultProvider: "p",
    locale: "en",
    localeSetting: "system",
    systemLocale: "en",
    theme: "system",
    menuStatus: {
      installed: true,
      topLevel: false,
      fallback: true,
      cachePresent: true,
      packageName: "LV24.WhatIsThis",
      version: null,
    },
    version: "0.1.0",
    windowTitle: "What is this?",
    contextSummary: { fileCount: 0, totalBytes: 0, estimatedTokens: 0 },
    sessionPaths: [],
    sessionProvider: null,
    sessionModel: null,
    maxFiles: 500,
    maxFileBytes: 131072,
    maxTotalBytes: 1048576,
    maxContextTokens: null,
    useGitignore: true,
    skipSecretFiles: true,
    extraIgnore: [".git"],
    menuEnabled: true,
    menuShowSettingsItem: true,
    projectOverlay: null,
    projectOverlayError: null,
    userConfig: null,
    loadError: null,
    configWritable: true,
    pendingView: null,
    ...overrides,
  };
}

interface Call {
  cmd: string;
  args: unknown;
}

let calls: Call[] = [];

function mockBackend(handler: (cmd: string, args: Record<string, unknown>) => unknown): void {
  calls = [];
  mockIPC((cmd, args) => {
    calls.push({ cmd, args: args as Record<string, unknown> });
    return handler(cmd, args as Record<string, unknown>);
  });
}

function callsBy(cmd: string): Call[] {
  return calls.filter((call) => call.cmd === cmd);
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("Settings model refresh", () => {
  it("previews the typed draft for an existing provider (base URL and kind)", async () => {
    mockBackend((cmd) => {
      if (cmd === "preview_models") {
        return [{ id: "draft-model", reasoningEfforts: [] }];
      }
      if (cmd === "list_models") {
        return [{ id: "saved-model", reasoningEfforts: [] }];
      }
      return undefined;
    });
    const user = userEvent.setup();
    render(<Settings t={t} dto={dto()} onState={() => undefined} onClose={() => undefined} />);
    await user.click(screen.getByRole("button", { name: "common.edit" }));
    const baseUrl = screen.getByLabelText("settings.baseUrl");
    await user.clear(baseUrl);
    await user.type(baseUrl, "https://draft.example/v1");
    await user.selectOptions(screen.getByLabelText("settings.kind"), "anthropic");
    await user.click(screen.getByRole("button", { name: "settings.refreshModels" }));
    await waitFor(() => expect(callsBy("preview_models").length).toBe(1));
    const args = callsBy("preview_models")[0]?.args as {
      input: { baseUrl: string; kind: string; apiKey: string };
    };
    expect(args.input.baseUrl).toBe("https://draft.example/v1");
    expect(args.input.kind).toBe("anthropic");
    expect(args.input.apiKey).toBe("keyring");
    // The stale saved endpoint must never be queried.
    expect(callsBy("list_models")).toHaveLength(0);
  });

  it("keeps the saved-config refresh path when the draft is unchanged", async () => {
    mockBackend((cmd) => {
      if (cmd === "list_models") {
        return [{ id: "saved-model", reasoningEfforts: [] }];
      }
      return undefined;
    });
    const user = userEvent.setup();
    render(<Settings t={t} dto={dto()} onState={() => undefined} onClose={() => undefined} />);
    await user.click(screen.getByRole("button", { name: "common.edit" }));
    await user.click(screen.getByRole("button", { name: "settings.refreshModels" }));
    await waitFor(() => expect(callsBy("list_models").length).toBe(1));
    expect(callsBy("list_models")[0]?.args).toEqual({ id: "p", refresh: true });
    expect(callsBy("preview_models")).toHaveLength(0);
  });
});

describe("Settings Explorer menu", () => {
  it("installs the registry fallback by default and the top-level menu only on opt-in", async () => {
    mockBackend((cmd) => (cmd === "install_menu" ? dto() : undefined));
    const onState = vi.fn();
    const user = userEvent.setup();
    render(<Settings t={t} dto={dto()} onState={onState} onClose={() => undefined} />);
    await user.click(screen.getByRole("button", { name: "settings.installMenu" }));
    await waitFor(() => expect(callsBy("install_menu").length).toBe(1));
    expect(callsBy("install_menu")[0]?.args).toEqual({ dev: false, topLevel: false });
    await user.click(screen.getByLabelText("settings.menuTopLevelOptIn"));
    await user.click(screen.getByRole("button", { name: "settings.installTopLevelMenu" }));
    await waitFor(() => expect(callsBy("install_menu").length).toBe(2));
    expect(callsBy("install_menu")[1]?.args).toEqual({ dev: true, topLevel: true });
    expect(onState).toHaveBeenCalled();
  });

  it("shows the top-level/fallback/cache state", () => {
    const tWithVars: Parameters<typeof Settings>[0]["t"] = (key, vars) =>
      vars === undefined ? key : `${key}:${Object.values(vars).join(",")}`;
    render(
      <Settings
        t={tWithVars}
        dto={dto({
          menuStatus: {
            ...dto().menuStatus,
            topLevel: false,
            topLevelKnown: true,
            fallback: true,
            background: true,
            cachePresent: true,
          },
        })}
        onState={() => undefined}
        onClose={() => undefined}
      />,
    );
    expect(
      screen.getByText("settings.menuHealthTopLevel:settings.menuStateOff"),
    ).toBeDefined();
    expect(
      screen.getByText("settings.menuHealthFallback:settings.menuStatePresent"),
    ).toBeDefined();
    expect(
      screen.getByText("settings.menuHealthBackground:settings.menuStatePresent"),
    ).toBeDefined();
    expect(
      screen.getByText("settings.menuHealthCache:settings.menuStateReady"),
    ).toBeDefined();
  });

  it("reports a registered-but-broken top-level menu", () => {
    const tWithVars: Parameters<typeof Settings>[0]["t"] = (key, vars) =>
      vars === undefined ? key : `${key}:${Object.values(vars).join(",")}`;
    render(
      <Settings
        t={tWithVars}
        dto={dto({
          menuStatus: {
            ...dto().menuStatus,
            topLevel: true,
            topLevelKnown: true,
            externalLocationValid: false,
            externalLocationDetail: "WhatIsThis.Menu.dll is missing",
            fallback: true,
            background: false,
          },
        })}
        onState={() => undefined}
        onClose={() => undefined}
      />,
    );
    expect(
      screen.getByText("settings.menuHealthTopLevel:settings.menuStateBroken"),
    ).toBeDefined();
    expect(
      screen.getByText("WhatIsThis.Menu.dll is missing"),
    ).toBeDefined();
  });

  it("reports dead fallback command targets as registered but broken", () => {
    const tWithVars: Parameters<typeof Settings>[0]["t"] = (key, vars) =>
      vars === undefined ? key : `${key}:${Object.values(vars).join(",")}`;
    render(
      <Settings
        t={tWithVars}
        dto={dto({
          menuStatus: {
            ...dto().menuStatus,
            fallback: true,
            fallbackBroken: "target missing",
            background: true,
            fallbackBackgroundBroken: "background target missing",
          },
        })}
        onState={() => undefined}
        onClose={() => undefined}
      />,
    );
    expect(
      screen.getByText(
        "settings.menuHealthFallback:settings.menuStateBrokenDetail:target missing",
      ),
    ).toBeDefined();
    expect(
      screen.getByText(
        "settings.menuHealthBackground:settings.menuStateBrokenDetail:background target missing",
      ),
    ).toBeDefined();
  });

  it("reports an unknown top-level state when the probe failed", () => {
    const tWithVars: Parameters<typeof Settings>[0]["t"] = (key, vars) =>
      vars === undefined ? key : `${key}:${Object.values(vars).join(",")}`;
    render(
      <Settings
        t={tWithVars}
        dto={dto({
          menuStatus: {
            ...dto().menuStatus,
            topLevel: false,
            topLevelKnown: false,
            probeError: "Get-AppxPackage timed out",
            externalLocationValid: null,
            fallback: true,
          },
        })}
        onState={() => undefined}
        onClose={() => undefined}
      />,
    );
    expect(
      screen.getByText("settings.menuHealthTopLevel:settings.menuStateUnknown"),
    ).toBeDefined();
    expect(screen.getByText("Get-AppxPackage timed out")).toBeDefined();
  });
});

describe("Settings keychain UX", () => {
  it("shows explicit recovery guidance when the key write fails after the save", async () => {
    mockBackend((cmd) => {
      if (cmd === "save_provider") {
        throw new Error("provider saved but keychain write failed: access denied");
      }
      return undefined;
    });
    const user = userEvent.setup();
    render(<Settings t={t} dto={dto()} onState={() => undefined} onClose={() => undefined} />);
    await user.click(screen.getByRole("button", { name: "common.edit" }));
    await user.type(screen.getByLabelText("settings.secretLabel"), "sk-new-secret");
    await user.click(screen.getByRole("button", { name: "common.save" }));
    expect(await screen.findByText("settings.keychainRecovery")).toBeDefined();
    // The editor stays open so re-entering the key completes the save.
    expect(screen.getByLabelText("settings.secretLabel")).toBeDefined();
  });

  it("shows clear-specific guidance when the stored key cannot be deleted", async () => {
    mockBackend((cmd) => {
      if (cmd === "save_provider") {
        throw new Error("failed to delete entry");
      }
      return undefined;
    });
    const user = userEvent.setup();
    render(<Settings t={t} dto={dto()} onState={() => undefined} onClose={() => undefined} />);
    await user.click(screen.getByRole("button", { name: "common.edit" }));
    await user.click(screen.getByLabelText("settings.clearKey"));
    await user.click(screen.getByRole("button", { name: "common.save" }));
    expect(await screen.findByText("settings.keychainClearFailed")).toBeDefined();
    expect(screen.queryByText("settings.keychainRecovery")).toBeNull();
  });

  it("does not warn about keychain entries for env-key providers", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
    const envProvider: ProviderDto = {
      ...provider,
      apiKeySource: "env:OPENAI_API_KEY",
      hasKey: true,
    };
    mockBackend((cmd) =>
      cmd === "remove_provider" ? dto({ providers: [] }) : undefined,
    );
    const user = userEvent.setup();
    render(
      <Settings
        t={t}
        dto={dto({ providers: [envProvider] })}
        onState={() => undefined}
        onClose={() => undefined}
      />,
    );
    await user.click(screen.getByRole("button", { name: "common.delete" }));
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(String(confirm.mock.calls[0]?.[0])).not.toContain("settings.removeKeyWarning");
    expect(screen.queryByText("settings.removeKeyNotice")).toBeNull();
  });

  it("warns that the keychain entry survives provider removal", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
    mockBackend((cmd) => (cmd === "remove_provider" ? dto({ providers: [] }) : undefined));
    const user = userEvent.setup();
    render(<Settings t={t} dto={dto()} onState={() => undefined} onClose={() => undefined} />);
    await user.click(screen.getByRole("button", { name: "common.delete" }));
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(String(confirm.mock.calls[0]?.[0])).toContain("settings.removeKeyWarning");
    expect(await screen.findByText("settings.removeKeyNotice")).toBeDefined();
  });
});

describe("Settings user-layer draft", () => {
  it("starts budgets from userConfig instead of overlay-merged values", () => {
    const merged = dto({ maxFiles: 999 });
    const userLayer = {
      providers: [provider],
      defaultProvider: "p",
      locale: "system",
      theme: "system",
      maxFiles: 10,
      maxFileBytes: 65536,
      maxTotalBytes: 524288,
      maxContextTokens: null,
      useGitignore: true,
      skipSecretFiles: true,
      extraIgnore: [".git"],
      menuEnabled: true,
      menuShowSettingsItem: true,
    };
    render(
      <Settings
        t={t}
        dto={{ ...merged, userConfig: userLayer }}
        onState={() => undefined}
        onClose={() => undefined}
      />,
    );
    const input = screen.getByLabelText("settings.maxFiles") as HTMLInputElement;
    expect(input.value).toBe("10");
  });
});

describe("Settings overlay isolation", () => {
  it("shows and saves no overlay-provided default or provider", async () => {
    const overlayProvider: ProviderDto = {
      ...provider,
      id: "project-pick",
      label: "OverlayPick",
    };
    const userProvider: ProviderDto = { ...provider, id: "u", label: "UserPick" };
    const merged = dto({
      providers: [overlayProvider, userProvider],
      defaultProvider: "project-pick",
      userConfig: {
        providers: [userProvider],
        defaultProvider: null,
        locale: "system",
        theme: "system",
        maxFiles: 500,
        maxFileBytes: 131072,
        maxTotalBytes: 1048576,
        maxContextTokens: null,
        useGitignore: true,
        skipSecretFiles: true,
        extraIgnore: [".git"],
        menuEnabled: true,
        menuShowSettingsItem: true,
      },
    });
    const saved: SettingsInput[] = [];
    mockBackend((cmd, args) => {
      if (cmd === "save_settings") {
        saved.push((args as { input: SettingsInput }).input);
        return merged;
      }
      return undefined;
    });
    const user = userEvent.setup();
    render(<Settings t={t} dto={merged} onState={() => undefined} onClose={() => undefined} />);
    // The overlay adds a provider and makes it the default; the user layer
    // has none, so Settings must show neither as user-owned state.
    expect(screen.getByText(/UserPick/)).toBeDefined();
    expect(screen.queryByText(/OverlayPick/)).toBeNull();
    expect(screen.queryByText("settings.isDefault")).toBeNull();

    await user.click(screen.getByRole("button", { name: "settings.save" }));
    await waitFor(() => expect(saved).toHaveLength(1));
    expect(saved[0]?.defaultProvider).toBeNull();
    expect(saved[0]?.maxFiles).toBe(500);
    // Saving settings never promotes the overlay provider into the user file.
    expect(callsBy("save_provider")).toHaveLength(0);
  });
});


describe("Settings local discovery", () => {
  const discovered = {
    id: "ollama", label: "Ollama", baseUrl: "http://127.0.0.1:11434/v1",
    status: "available", models: ["local-model"], contextWindow: 32768, maxOutputTokens: 4096,
  };

  it("probes only on request and pre-fills an unsaved provider", async () => {
    mockBackend((cmd) => cmd === "discover_local_providers" ? [discovered] : undefined);
    const user = userEvent.setup();
    render(<Settings t={t} dto={dto()} onState={() => undefined} onClose={() => undefined} />);
    expect(callsBy("discover_local_providers")).toHaveLength(0);
    await user.click(screen.getByRole("button", { name: "settings.discoverLocal" }));
    await user.click(await screen.findByRole("button", { name: "settings.discoveryConfigure" }));
    expect((screen.getByLabelText("settings.id") as HTMLInputElement).value).toBe("ollama");
    expect((screen.getByLabelText("settings.baseUrl") as HTMLInputElement).value).toBe(discovered.baseUrl);
    expect((screen.getByLabelText("settings.model") as HTMLInputElement).value).toBe("local-model");
    expect(callsBy("save_provider")).toHaveLength(0);
  });

  it("does not overwrite an already configured provider", async () => {
    mockBackend((cmd) => cmd === "discover_local_providers" ? [discovered] : undefined);
    const user = userEvent.setup();
    render(<Settings t={t} dto={dto({ providers: [{ ...provider, id: "ollama" }] })}
      onState={() => undefined} onClose={() => undefined} />);
    await user.click(screen.getByRole("button", { name: "settings.discoverLocal" }));
    expect((await screen.findByRole("button", { name: "settings.discoveryConfigure" }) as HTMLButtonElement).disabled).toBe(true);
    expect(callsBy("save_provider")).toHaveLength(0);
  });
});
