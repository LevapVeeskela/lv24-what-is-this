import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act } from "react";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { mockIPC } from "@tauri-apps/api/mocks";
import { emit, TauriEvent } from "@tauri-apps/api/event";
import { App } from "./App";
import { APP_EVENTS } from "./api/events";
import type { AppStateDto, ModelInfoDto, ProviderDto } from "./api/state";
import type { PresetDto } from "./api/settings";
import type { UpdateStatusDto } from "./api/update";

const provider: ProviderDto = {
  id: "p",
  label: "Provider",
  kind: "openai_compat",
  baseUrl: "https://example.test/v1",
  model: "saved-model",
  hasKey: true,
  local: false,
  apiKeySource: "none",
  contextWindow: null,
  maxOutputTokens: 4096,
  allowInsecureHttp: false,
  headers: {},
};

function dto(overrides: Partial<AppStateDto> = {}): AppStateDto {
  return {
    providers: [provider],
    defaultProvider: "p",
    locale: "en",
    localeSetting: "en",
    systemLocale: "en",
    theme: "system",
    menuStatus: {
      installed: false,
      topLevel: false,
      fallback: false,
      cachePresent: false,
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

type PrepareArgs = {
  paths: string[];
  provider: string | null;
  model: string | null;
  requestId: string | null;
};

function installMatchMedia(): void {
  Object.defineProperty(window, "matchMedia", {
    writable: true,
    value: (query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addEventListener: () => undefined,
      removeEventListener: () => undefined,
      addListener: () => undefined,
      removeListener: () => undefined,
      dispatchEvent: () => false,
    }),
  });
}

interface Backend {
  state: AppStateDto;
  prepareCalls: PrepareArgs[];
  resolvePrepare: Array<(info: unknown) => void>;
  rejectPrepare: Array<(err: unknown) => void>;
  saveCalls: Array<Record<string, unknown>>;
  resolveSave: Array<(dto: unknown) => void>;
  rejectSave: Array<(err: unknown) => void>;
  switchCalls: Array<{ provider: string | null; model: string | null }>;
  resolveSwitch: Array<(info: unknown) => void>;
  rejectSwitch: Array<(err: unknown) => void>;
  setupCalls: Array<Record<string, unknown>>;
  updateApplyCalls: number;
  editCalls: Array<{ expectedPaths: string[]; expectedRevision: string | null; paths: string[] }>;
  resolveEdit: Array<(value: unknown) => void>;
  rejectEdit: Array<(err: unknown) => void>;
  chatCalls: Array<{ requestId: string; prompt: string }>;
  resolveChat: Array<(value: unknown) => void>;
  agentCalls: Record<string, unknown>[];
  agentDecisions: Record<string, unknown>[];
  cancels: Record<string, unknown>[];
}

interface BackendOptions {
  models?: ModelInfoDto[];
  presets?: PresetDto[];
  /** Each `get_state` call shifts one entry; then `state` is returned. */
  getStateQueue?: AppStateDto[];
  deferSave?: boolean;
  deferSwitch?: boolean;
  setupWarning?: string | null;
  /** `update_status` payload; defaults to "up to date". */
  update?: UpdateStatusDto;
  /** When set, `update_apply` rejects with this secret-free message. */
  updateApplyError?: string;
}

function mockBackend(state: AppStateDto, options: BackendOptions = {}): Backend {
  const getStateQueue = [...(options.getStateQueue ?? [])];
  const backend: Backend = {
    state,
    prepareCalls: [],
    resolvePrepare: [],
    rejectPrepare: [],
    saveCalls: [],
    resolveSave: [],
    rejectSave: [],
    switchCalls: [],
    resolveSwitch: [],
    rejectSwitch: [],
    setupCalls: [],
    updateApplyCalls: 0,
    editCalls: [],
    resolveEdit: [],
    rejectEdit: [],
    chatCalls: [],
    resolveChat: [],
    agentCalls: [], agentDecisions: [], cancels: [],
  };
  mockIPC(
    (cmd, args) => {
      if (cmd === "get_state") {
        return getStateQueue.length > 0 ? getStateQueue.shift() : backend.state;
      }
      if (cmd === "list_models") {
        return options.models ?? [];
      }
      if (cmd === "list_presets") {
        return options.presets ?? [];
      }
      if (cmd === "edit_context") {
        backend.editCalls.push(args as Backend["editCalls"][number]);
        return new Promise((resolve, reject) => {
          backend.resolveEdit.push(resolve);
          backend.rejectEdit.push(reject);
        });
      }
      if(cmd==="mcp_get") return {registry:{servers:{fixture:{enabled:true,command:"fixture",args:[],env:[],cwd:null}}},servers:[{id:"fixture",enabled:true,installed:true}]};
      if(cmd==="mcp_probe") return [{name:"search",description:"Search fixture",inputSchema:{type:"object"},readOnly:true}];
      if(cmd==="agent_start") {backend.agentCalls.push(args as Record<string,unknown>);return undefined;}
      if(cmd==="agent_decide") {backend.agentDecisions.push(args as Record<string,unknown>);return undefined;}
      if(cmd==="chat_cancel") {backend.cancels.push(args as Record<string,unknown>);return undefined;}
      if (cmd === "chat_start") {
        backend.chatCalls.push(args as Backend["chatCalls"][number]);
        return new Promise((resolve) => backend.resolveChat.push(resolve));
      }
      if (cmd === "prepare_session") {
        const payload = args as PrepareArgs;
        backend.prepareCalls.push(payload);
        return new Promise((resolve, reject) => {
          backend.resolvePrepare.push(resolve);
          backend.rejectPrepare.push(reject);
        });
      }
      if (cmd === "save_settings") {
        const payload = args as Record<string, unknown>;
        backend.saveCalls.push(payload);
        if (options.deferSave === true) {
          return new Promise((resolve, reject) => {
            backend.resolveSave.push(resolve);
            backend.rejectSave.push(reject);
          });
        }
        return backend.state;
      }
      if (cmd === "set_session_provider") {
        const payload = args as { provider: string | null; model: string | null };
        backend.switchCalls.push(payload);
        if (options.deferSwitch === true) {
          return new Promise((resolve, reject) => {
            backend.resolveSwitch.push(resolve);
            backend.rejectSwitch.push(reject);
          });
        }
        return {
          provider: payload.provider ?? "p",
          model: payload.model ?? "saved-model",
          files: 1,
          totalBytes: 1024,
          estimatedTokens: 10,
          truncated: false,
        };
      }
      if (cmd === "setup_complete") {
        backend.setupCalls.push(args as Record<string, unknown>);
        return { state: backend.state, menuWarning: options.setupWarning ?? null };
      }
      if (cmd === "update_status") {
        return (
          options.update ?? {
            current: backend.state.version,
            available: null,
            error: null,
            channel: "stable",
            checking: false,
            disabled: false,
            lastCheckedAt: null,
          }
        );
      }
      if (cmd === "update_apply") {
        backend.updateApplyCalls += 1;
        if (options.updateApplyError !== undefined) {
          return Promise.reject(new Error(options.updateApplyError));
        }
        return {
          started: true,
          version: options.update?.available?.version ?? "0.2.0",
        };
      }
      return undefined;
    },
    { shouldMockEvents: true },
  );
  return backend;
}

beforeAll(() => {
  installMatchMedia();
  // React 19 act support in jsdom (Testing Library renders wrapped in act).
  (globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT =
    true;
});

/** Let the async `listen` registrations settle after mount. */
async function flushEffectQueue(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("Agent chat integration",()=>{
  async function start(kind: ProviderDto["kind"]="openai_compat"){
    const backend=mockBackend(dto({providers:[{...provider,kind}]}));
    const user=userEvent.setup();
    render(<App/>);
    await screen.findByText("Ask about the selected files.");
    await flushEffectQueue();
    await user.click(screen.getByRole("button",{name:"MCP tools"}));
    await user.click(await screen.findByRole("button",{name:"Connect & list tools"}));
    await user.click(await screen.findByRole("checkbox",{name:/search.*Search fixture/i}));
    const composer=screen.getByRole("textbox",{name:/Ask about the selected files/});
    await user.type(composer,"Find evidence{Enter}");
    await waitFor(()=>expect(backend.agentCalls).toHaveLength(1));
    const requestId=backend.agentCalls[0]!.requestId as string;
    const proposal={callId:"call1",serverId:"fixture",tool:"search",arguments:{q:"evidence"}};
    expect(backend.chatCalls).toHaveLength(0);
    return {backend,user,requestId,proposal};
  }
  it.each(["openai_compat","anthropic","gemini"] as const)("%s: requires separate exact call and disclosure decisions, even without selected files",async(kind)=>{
    const {backend,user,requestId,proposal}=await start(kind);
    await act(async()=>{await emit("agent://decision",{requestId:"stale",phase:"approval",proposal});});
    expect(screen.queryByRole("button",{name:"Execute once"})).toBeNull();
    await act(async()=>{await emit("agent://decision",{requestId,phase:"approval",proposal});});
    expect(backend.agentDecisions).toHaveLength(0);
    await user.click(await screen.findByRole("button",{name:"Execute once"}));
    expect(backend.agentDecisions).toEqual([{requestId,callId:"call1",phase:"approval",approve:true}]);
    await act(async()=>{await emit("agent://decision",{requestId,phase:"review",proposal,result:{text:"private fixture result"}});});
    await screen.findByText(/private fixture result/);
    expect(backend.agentDecisions).toHaveLength(1);
    await user.click(screen.getByRole("button",{name:"Withhold result"}));
    expect(backend.agentDecisions[1]).toEqual({requestId,callId:"call1",phase:"review",approve:false});
    await act(async()=>{
      await emit(APP_EVENTS.chatDelta,{requestId,text:"Final answer"});
      await emit(APP_EVENTS.chatDone,{requestId,usage:null,reason:"complete"});
    });
    await screen.findByText("Final answer");
    expect(screen.queryByRole("button",{name:"Regenerate"})).toBeNull();
  });
  it("cancels a pending approval and discards subsequent events",async()=>{
    const {backend,user,requestId,proposal}=await start();
    await act(async()=>{await emit("agent://decision",{requestId,phase:"approval",proposal});});
    await user.click(screen.getByRole("button",{name:"Stop"}));
    expect(backend.cancels).toEqual([{requestId}]);
    await act(async()=>{await emit("agent://decision",{requestId,phase:"review",proposal,result:{text:"stale result"}});});
    expect(screen.queryByText(/stale result/)).toBeNull();
    expect(backend.agentDecisions).toHaveLength(0);
  });
});

describe("App history budget", () => {
  it("shows omitted history after fast completion and ignores superseded turns", async () => {
    const backend=mockBackend(dto());
    const user=userEvent.setup();
    render(<App />);
    await screen.findByText("Ask about the selected files.");
    await flushEffectQueue();
    await act(async () => {
      await emit(APP_EVENTS.request,{
        requestId:"11",paths:["C:\\a.txt"],provider:"p",model:"saved-model",
        summary:{contextRevision:"11",provider:"p",model:"saved-model",files:1,totalBytes:10,estimatedTokens:3,truncated:false},
      });
    });
    const composer=screen.getByRole("textbox",{name:/Ask about the selected files/});
    await user.type(composer,"first question{Enter}");
    await waitFor(()=>expect(backend.chatCalls).toHaveLength(1));
    await act(async()=>{
      const requestId=backend.chatCalls[0]!.requestId;
      await emit(APP_EVENTS.chatDelta,{requestId,text:"answer"});
      await emit(APP_EVENTS.chatDone,{requestId,reason:"stop",usage:null});
    });
    await act(async()=>backend.resolveChat[0]?.({omittedMessages:4}));
    await screen.findByText("4 older history messages were omitted from this request to fit the context window.");
    await user.type(composer,"second question{Enter}");
    await waitFor(()=>expect(backend.chatCalls).toHaveLength(2));
    await act(async()=>{
      await emit(APP_EVENTS.chatDone,{requestId:backend.chatCalls[1]!.requestId,reason:"stop",usage:null});
      await emit(APP_EVENTS.request,{
        requestId:"12",paths:["C:\\b.txt"],provider:"p",model:"saved-model",
        summary:{contextRevision:"12",provider:"p",model:"saved-model",files:1,totalBytes:10,estimatedTokens:3,truncated:false},
      });
      backend.resolveChat[1]?.({omittedMessages:8});
    });
    expect(screen.queryByText(/8 older history messages/)).toBeNull();
  });
});

describe("App context edits", () => {
  it("shows drop feedback without changing selection until drop, and clears it on leave", async () => {
    const backend = mockBackend(dto());
    render(<App />);
    await screen.findByText("Ask about the selected files.");
    await flushEffectQueue();
    await act(async () => {
      await emit(TauriEvent.DRAG_ENTER, { paths: ["C:\\new.txt"] });
    });
    await screen.findByText("Drop to add files to context");
    expect(backend.editCalls).toHaveLength(0);
    await act(async () => { await emit(TauriEvent.DRAG_LEAVE, null); });
    expect(screen.queryByText("Drop to add files to context")).toBeNull();
    await act(async () => {
      await emit(TauriEvent.DRAG_ENTER, { paths: ["C:\\new.txt"] });
      await emit(TauriEvent.DRAG_DROP, { paths: ["C:\\new.txt"] });
    });
    expect(screen.queryByText("Drop to add files to context")).toBeNull();
    await waitFor(() => expect(backend.editCalls).toHaveLength(1));
    await act(async () => backend.resolveEdit[0]?.({
      requestId: "4", contextRevision: "4", provider: "p", model: "saved-model",
      files: 1, totalBytes: 20, estimatedTokens: 5, truncated: false,
    }));
  });

  it("appends dropped roots, preserves old selection on failure, and allows removal", async () => {
    const backend = mockBackend(dto());
    const user = userEvent.setup();
    render(<App />);
    await screen.findByText("Ask about the selected files.");
    await flushEffectQueue();
    await act(async () => {
      await emit(TauriEvent.DRAG_DROP, { paths: ["C:\\one.txt", "C:\\one.txt", "C:\\two.txt"] });
    });
    await waitFor(() => expect(backend.editCalls).toHaveLength(1));
    expect(backend.editCalls[0]).toEqual({
      expectedPaths: [], expectedRevision: null, paths: ["C:\\one.txt", "C:\\two.txt"],
    });
    await act(async () => backend.resolveEdit[0]?.({
      requestId: "4", contextRevision: "4", provider: "p", model: "saved-model",
      files: 2, totalBytes: 2048, estimatedTokens: 100, truncated: false,
    }));
    await user.click(await screen.findByRole("button", { name: "Show files" }));
    await user.click(screen.getByRole("button", { name: "Remove C:\\one.txt" }));
    expect(backend.editCalls[1]).toEqual({
      expectedPaths: ["C:\\one.txt", "C:\\two.txt"], expectedRevision: "4", paths: ["C:\\two.txt"],
    });
    await act(async () => backend.rejectEdit[1]?.(new Error("inaccessible")));
    await screen.findByText("Request failed: inaccessible");
    expect(screen.getByRole("button", { name: "Remove C:\\one.txt" })).toBeDefined();
    await user.click(screen.getByRole("button", { name: "Clear selection" }));
    expect(backend.editCalls[2]?.paths).toEqual([]);
    await act(async () => backend.resolveEdit[2]?.({
      requestId: "6", contextRevision: null, provider: "p", model: "saved-model",
      files: 0, totalBytes: 0, estimatedTokens: 0, truncated: false,
    }));
    expect(await screen.findByText("No files selected. Use the Explorer menu to add context.")).toBeDefined();
  });

  it("discards a pending local edit when an Explorer launch replaces it", async () => {
    const backend = mockBackend(dto());
    render(<App />);
    await screen.findByText("Ask about the selected files.");
    await flushEffectQueue();
    await act(async () => {
      await emit(TauriEvent.DRAG_DROP, { paths: ["C:\\old.txt"] });
    });
    await waitFor(() => expect(backend.editCalls).toHaveLength(1));
    await act(async () => {
      await emit(APP_EVENTS.request, {
        requestId: "10", paths: ["C:\\new.txt"], provider: "p", model: "saved-model",
        summary: { contextRevision: "10", provider: "p", model: "saved-model",
          files: 1, totalBytes: 1024, estimatedTokens: 10, truncated: false },
      });
      backend.resolveEdit[0]?.({
        requestId: "9", contextRevision: "9", provider: "p", model: "saved-model",
        files: 99, totalBytes: 9999, estimatedTokens: 99, truncated: false,
      });
    });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Show files" }));
    expect(screen.getByRole("button", { name: "Remove C:\\new.txt" })).toBeDefined();
    expect(screen.queryByRole("button", { name: "Remove C:\\old.txt" })).toBeNull();
  });
});

describe("App session replacement", () => {
  it("discards a stale prepare result and keeps the latest selection", async () => {
    const backend = mockBackend(dto());
    render(<App />);
    await screen.findByText("Ask about the selected files.");
    await flushEffectQueue();

    await act(async () => {
      await emit(APP_EVENTS.request, {
        paths: ["C:\\one.txt"],
        provider: null,
        model: null,
        requestId: "1",
      });
    });
    await waitFor(() => expect(backend.prepareCalls).toHaveLength(1));

    await act(async () => {
      await emit(APP_EVENTS.request, {
        paths: ["C:\\two.txt", "C:\\three.txt"],
        provider: null,
        model: null,
        requestId: "3",
      });
    });
    await waitFor(() => expect(backend.prepareCalls).toHaveLength(2));

    await act(async () => {
      backend.resolvePrepare[1]?.({
        requestId: "4",
        provider: "p",
        model: "saved-model",
        files: 2,
        totalBytes: 2048,
        estimatedTokens: 100,
        truncated: false,
      });
    });
    await screen.findByText(/2 files · 2\.0 KB/);

    // The slow first prepare (epoch 2) finishes last: it belongs to an older
    // request and must never overwrite the summary of the current selection.
    await act(async () => {
      backend.resolvePrepare[0]?.({
        requestId: "2",
        provider: "p",
        model: "other-model",
        files: 1,
        totalBytes: 1024,
        estimatedTokens: 10,
        truncated: false,
      });
    });
    await screen.findByText(
      "A newer selection replaced this request; its older result was discarded.",
    );
    expect(screen.getByText(/2 files · 2\.0 KB/)).toBeDefined();
    expect(screen.queryByText(/1 files · 1\.0 KB/)).toBeNull();

    expect(backend.prepareCalls.map((call) => call.requestId)).toEqual(["1", "3"]);
  });

  it("shows a concise error when the latest prepare fails", async () => {
    const backend = mockBackend(dto());
    render(<App />);
    await screen.findByText("Ask about the selected files.");
    await flushEffectQueue();
    await act(async () => {
      await emit(APP_EVENTS.request, {
        paths: ["C:\\one.txt"],
        provider: null,
        model: null,
        requestId: "epoch-1",
      });
    });
    await waitFor(() => expect(backend.prepareCalls).toHaveLength(1));
    await act(async () => {
      backend.rejectPrepare[0]?.(new Error("boom"));
    });
    expect(await screen.findByText("Request failed: boom")).toBeDefined();
  });

  it("banners an ignored project overlay with one localized prefix", async () => {
    mockBackend(
      dto({ projectOverlayError: "project overlay ignored: unknown key ui.foo" }),
    );
    render(<App />);
    const banner = await screen.findByText(
      "Project overlay ignored: unknown key ui.foo",
    );
    expect(banner.textContent?.toLowerCase().match(/project overlay ignored/g)).toHaveLength(1);
  });

  it("does not prepare the reduced context over a newer launch selection", async () => {
    const backend = mockBackend(dto(), { deferSave: true });
    render(<App />);
    await screen.findByText("Ask about the selected files.");
    await flushEffectQueue();
    await act(async () => {
      await emit(APP_EVENTS.request, {
        paths: ["C:\\one.txt"],
        provider: null,
        model: null,
        requestId: "1",
      });
    });
    await waitFor(() => expect(backend.prepareCalls).toHaveLength(1));
    await act(async () => {
      backend.resolvePrepare[0]?.({
        requestId: "2",
        provider: "p",
        model: "saved-model",
        files: 1,
        totalBytes: 1024,
        estimatedTokens: 10,
        truncated: false,
      });
    });
    await screen.findByText(/1 files · 1\.0 KB/);

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Reduce context" }));
    await waitFor(() => expect(backend.saveCalls).toHaveLength(1));

    // A menu selection replaces the session while the config save is pending.
    await act(async () => {
      await emit(APP_EVENTS.request, {
        paths: ["C:\\two.txt"],
        provider: null,
        model: null,
        requestId: "3",
      });
    });
    await waitFor(() => expect(backend.prepareCalls).toHaveLength(2));
    await act(async () => {
      backend.resolveSave[0]?.(dto());
    });
    await screen.findByText(
      "A newer selection replaced this request; its older result was discarded.",
    );
    // The captured old paths were never prepared over the new selection.
    expect(backend.prepareCalls).toHaveLength(2);
    expect(backend.prepareCalls.map((call) => call.paths)).toEqual([
      ["C:\\one.txt"],
      ["C:\\two.txt"],
    ]);
  });

  it("discards a slow provider/model switch after a newer launch", async () => {
    const backend = mockBackend(dto(), {
      models: [{ id: "other-model", reasoningEfforts: [] }],
      deferSwitch: true,
    });
    render(<App />);
    await screen.findByText("Ask about the selected files.");
    await flushEffectQueue();
    await act(async () => {
      await emit(APP_EVENTS.request, {
        paths: ["C:\\one.txt"],
        provider: null,
        model: null,
        requestId: "1",
      });
    });
    await waitFor(() => expect(backend.prepareCalls).toHaveLength(1));
    await act(async () => {
      backend.resolvePrepare[0]?.({
        requestId: "2",
        provider: "p",
        model: "saved-model",
        files: 1,
        totalBytes: 1024,
        estimatedTokens: 10,
        truncated: false,
      });
    });
    await screen.findByText(/1 files · 1\.0 KB/);

    const user = userEvent.setup();
    await user.selectOptions(screen.getByLabelText("Model"), "other-model");
    await waitFor(() => expect(backend.switchCalls).toHaveLength(1));

    await act(async () => {
      await emit(APP_EVENTS.request, {
        paths: ["C:\\two.txt"],
        provider: null,
        model: null,
        requestId: "3",
      });
    });
    await waitFor(() => expect(backend.prepareCalls).toHaveLength(2));

    await act(async () => {
      backend.resolveSwitch[0]?.({
        provider: "p",
        model: "other-model",
        files: 1,
        totalBytes: 1024,
        estimatedTokens: 10,
        truncated: false,
      });
    });
    await screen.findByText(
      "A newer selection replaced this request; its older result was discarded.",
    );
    // The slow switch must not overwrite the newer selection's provider/model.
    expect((screen.getByLabelText("Model") as HTMLSelectElement).value).toBe("saved-model");
  });

  it("localizes a first-run menu failure and points at Settings", async () => {
    const preset: PresetDto = {
      id: "ollama",
      label: "Ollama",
      kind: "openai_compat",
      baseUrl: "http://127.0.0.1:11434/v1",
      local: true,
      keyEnv: null,
      contextWindow: 32768,
      maxOutputTokens: 4096,
    };
    const noProviders = dto({ providers: [] });
    mockBackend(noProviders, {
      getStateQueue: [noProviders, dto()],
      presets: [preset],
      setupWarning: "signed top-level install is not available in this build",
    });
    render(<App />);
    const user = userEvent.setup();
    await user.selectOptions(await screen.findByLabelText("Provider preset"), "ollama");
    await user.click(screen.getByRole("button", { name: "Next" }));
    await user.type(
      await screen.findByLabelText("Model (type the exact id when the list is empty)"),
      "llama3",
    );
    await user.click(screen.getByRole("button", { name: "Next" }));
    await user.click(screen.getByRole("button", { name: "Finish" }));

    expect(
      await screen.findByText(
        "Setup finished, but the Explorer menu was not installed. Open Settings and retry “Install Explorer menu”.",
      ),
    ).toBeDefined();
    expect(screen.queryByText(/signed top-level install/)).toBeNull();

    await user.click(screen.getByRole("button", { name: "Open Settings" }));
    expect(await screen.findByRole("heading", { name: "Settings" })).toBeDefined();
  });
});

describe("App update banner", () => {
  const update = (overrides: Partial<UpdateStatusDto> = {}): UpdateStatusDto => ({
    current: "0.1.1",
    available: { version: "0.2.0", channel: "stable" },
    error: null,
    channel: "stable",
    checking: false,
    disabled: false,
    lastCheckedAt: 1_700_000_000,
    ...overrides,
  });

  it("shows the newer version and channel, and Later hides it for the session", async () => {
    mockBackend(dto(), { update: update() });
    render(<App />);
    const banner = await screen.findByTestId("update-banner");
    expect(banner.textContent).toContain("Version 0.2.0 (stable) is available.");

    const user = userEvent.setup();
    await user.click(screen.getByTestId("update-later"));
    await waitFor(() => expect(screen.queryByTestId("update-banner")).toBeNull());
  });

  it("installs through the helper and shows the restarting state", async () => {
    const backend = mockBackend(dto(), { update: update() });
    render(<App />);
    const user = userEvent.setup();
    await screen.findByTestId("update-banner");
    await user.click(screen.getByTestId("update-install"));
    expect(await screen.findByText("Restarting to finish the update…")).toBeDefined();
    expect(backend.updateApplyCalls).toBe(1);
  });

  it("keeps the banner and shows a clear error when the helper is missing", async () => {
    mockBackend(dto(), {
      update: update(),
      updateApplyError:
        "update: wit-update-helper.exe is missing next to the app (C:\\app); reinstall from a signed release",
    });
    render(<App />);
    const user = userEvent.setup();
    await screen.findByTestId("update-banner");
    await user.click(screen.getByTestId("update-install"));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("Update failed:");
    expect(alert.textContent).toContain("wit-update-helper.exe");
    expect(screen.getByTestId("update-banner")).toBeDefined();
    expect((screen.getByTestId("update-install") as HTMLButtonElement).disabled).toBe(false);
  });

  it("shows a background check result from the update event", async () => {
    mockBackend(dto());
    render(<App />);
    await screen.findByText("Ask about the selected files.");
    await flushEffectQueue();
    await act(async () => {
      await emit(APP_EVENTS.updateAvailable, {
        current: "0.1.1",
        available: { version: "0.3.0", channel: "beta" },
        error: null,
      });
    });
    const banner = await screen.findByTestId("update-banner");
    expect(banner.textContent).toContain("Version 0.3.0 (beta) is available.");
  });
});
