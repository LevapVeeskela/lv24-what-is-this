// Chat window: sidebar (brand, new chat, context, providers, settings) and
// a main chat column (top bar with provider/model, messages, composer).
// Listeners are registered once at mount (before any `chat_start` invoke)
// and cleaned up on unmount; the reducer ignores stale request ids so a
// replaced session never receives another session's text. Reasoning
// (`chat://reasoning`) accumulates per request and shows as a collapsible
// panel with a live elapsed timer while the turn streams.
//
// Settings and the first-run wizard render as views over the same state;
// every write goes through the backend user layer (never localStorage).

import { useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { cancelChat, newChat as backendNewChat, prepareSession, setSessionProvider, startChat } from "./api/chat";
import type { SessionInfo } from "./api/chat";
import { chatReducer, initialChatState } from "./api/chatReducer";
import type {
  AppErrorPayload,
  ChatDeltaPayload,
  ChatDonePayload,
  ChatErrorPayload,
  ChatReasoningPayload,
  RequestPayload,
} from "./api/events";
import { APP_EVENTS } from "./api/events";
import type { AppStateDto, PendingView } from "./api/state";
import { saveSettings, settingsFromDto } from "./api/settings";
import { Composer } from "./components/Composer";
import type { ContextSummary } from "./components/ContextBar";
import { ErrorBanner } from "./components/ErrorBanner";
import { Header } from "./components/Header";
import type { LocaleChoice } from "./components/Header";
import { MessageList } from "./components/MessageList";
import type { ReasoningView } from "./components/MessageList";
import { Settings } from "./components/Settings";
import { Sidebar } from "./components/Sidebar";
import { Wizard } from "./components/Wizard";
import { resolveLocale, translate } from "./i18n";
import { resolveTheme } from "./api/validation";
import type { Locale, MessageKey } from "./i18n";

const FALLBACK_TITLE = "What is this?";

/** Accumulated reasoning text for one request (`chat://reasoning` events). */
interface ReasoningTurn {
  requestId: string;
  text: string;
}

function summaryFromSession(info: SessionInfo): ContextSummary {
  return {
    files: info.files,
    totalBytes: info.totalBytes,
    estimatedTokens: info.estimatedTokens,
    truncated: info.truncated,
  };
}

type View = "chat" | "settings" | "wizard";

export function App() {
  const [state, setState] = useState<AppStateDto | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [view, setView] = useState<View>("chat");
  const [localeChoice, setLocaleChoice] = useState<LocaleChoice>("system");
  const [chat, dispatch] = useReducer(chatReducer, initialChatState);
  const [sessionPaths, setSessionPaths] = useState<string[]>([]);
  const [summary, setSummary] = useState<ContextSummary | null>(null);
  const [sessionProvider, setSessionProviderId] = useState<string | null>(null);
  const [sessionModel, setSessionModel] = useState<string>("");
  const [models, setModels] = useState<string[]>([]);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [modelsError, setModelsError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [reasoning, setReasoning] = useState<ReasoningTurn | null>(null);
  const [turnStartedAt, setTurnStartedAt] = useState<number | null>(null);

  const activeRequestId = useRef<string | null>(null);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);

  const systemLocale = state?.systemLocale ?? "en";
  const effectiveLocale: Locale = useMemo(
    () => resolveLocale(localeChoice === "system" ? "system" : localeChoice, systemLocale),
    [localeChoice, systemLocale],
  );
  const t = useCallback(
    (key: MessageKey, vars?: Record<string, string | number>) =>
      translate(effectiveLocale, key, vars),
    [effectiveLocale],
  );

  const providers = useMemo(() => state?.providers ?? [], [state]);
  const providerId = sessionProvider ?? state?.defaultProvider ?? providers[0]?.id ?? null;
  const activeProvider = providers.find((p) => p.id === providerId) ?? null;
  const model = sessionModel !== "" ? sessionModel : (activeProvider?.model ?? "");

  useEffect(() => {
    document.title = state?.windowTitle ?? t("app.title");
  }, [state?.windowTitle, t]);

  // Applied theme follows the config (`system` tracks the OS preference).
  useEffect(() => {
    const theme = state?.theme ?? "system";
    const query = window.matchMedia("(prefers-color-scheme: dark)");
    const apply = () => {
      document.documentElement.dataset.theme = resolveTheme(theme, query.matches);
    };
    apply();
    query.addEventListener("change", apply);
    return () => query.removeEventListener("change", apply);
  }, [state?.theme]);

  // Live timer for the streaming placeholder ("Думаю… N с"): re-render once
  // a second while a turn is in flight; the elapsed value is derived at
  // render time from `turnStartedAt`.
  const [, setTick] = useState(0);
  const streaming = chat.activeRequestId !== null;
  useEffect(() => {
    if (!streaming || turnStartedAt === null) {
      return;
    }
    const timer = window.setInterval(() => setTick((v) => v + 1), 1000);
    return () => window.clearInterval(timer);
  }, [streaming, turnStartedAt]);
  const elapsedSeconds =
    streaming && turnStartedAt !== null
      ? Math.max(0, Math.floor((Date.now() - turnStartedAt) / 1000))
      : null;
  const reasoningLive = streaming && reasoning !== null && reasoning.requestId === chat.activeRequestId;
  const reasoningView: ReasoningView | null =
    reasoning !== null
      ? { requestId: reasoning.requestId, text: reasoning.text, live: reasoningLive }
      : null;

  // Initial state load. The raw `localeSetting` (system/en/ru/zh-CN) seeds
  // the locale choice; the user override persists to the config, never to
  // localStorage alone. A consumed `pendingView` routes once and is cleared
  // client-side; when a cold-start request left session paths behind, the
  // bundle is prepared here (the launch event predates the listeners).
  useEffect(() => {
    let cancelled = false;
    invoke<AppStateDto>("get_state")
      .then((dto) => {
        if (cancelled) {
          return;
        }
        setState({ ...dto, pendingView: null });
        setLocaleChoice(
          dto.localeSetting === "en" || dto.localeSetting === "ru" || dto.localeSetting === "zh-CN"
            ? dto.localeSetting
            : "system",
        );
        setSessionPaths(dto.sessionPaths);
        const storedProvider = dto.sessionProvider ?? dto.defaultProvider ?? null;
        setSessionProviderId(storedProvider);
        const provider = dto.providers.find((p) => p.id === storedProvider);
        const storedModel = dto.sessionModel ?? provider?.model ?? "";
        setSessionModel(storedModel);
        if (dto.pendingView !== null) {
          setView(dto.pendingView === "settings" ? "settings" : "wizard");
        } else if (dto.providers.length === 0) {
          setView("wizard");
        }
        if (dto.sessionPaths.length > 0) {
          setSummary({
            files: dto.sessionPaths.length,
            totalBytes: 0,
            estimatedTokens: 0,
            truncated: false,
          });
          void prepareSession(dto.sessionPaths, storedProvider, storedModel !== "" ? storedModel : null)
            .then((info) => {
              if (cancelled) {
                return;
              }
              setSummary(summaryFromSession(info));
              setSessionProviderId(info.provider);
              setSessionModel(info.model);
            })
            .catch((err: unknown) => {
              if (!cancelled) {
                setNotice(err instanceof Error ? err.message : String(err));
              }
            });
        } else {
          setSummary({
            files: dto.contextSummary.fileCount,
            totalBytes: dto.contextSummary.totalBytes,
            estimatedTokens: dto.contextSummary.estimatedTokens,
            truncated: false,
          });
        }
      })
      .catch((err: unknown) => {
        if (!cancelled) {
          setLoadError(err instanceof Error ? err.message : String(err));
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const changeLocale = useCallback(
    (choice: LocaleChoice) => {
      setLocaleChoice(choice);
      if (state === null || !state.configWritable) {
        return;
      }
      const next = choice === "system" ? "system" : choice;
      void saveSettings(settingsFromDto(state, { locale: next }))
        .then((dto) => setState(dto))
        .catch(() => undefined);
    },
    [state],
  );

  const stopTurn = useCallback(() => {
    const id = activeRequestId.current;
    if (id === null) {
      return;
    }
    activeRequestId.current = null;
    dispatch({ type: "cancel", requestId: id });
    void cancelChat(id).catch(() => undefined);
  }, []);

  // A new request replaces the session: cancel, clear, prepare, focus.
  const handleIncomingRequest = useCallback((payload: RequestPayload) => {
    const inFlight = activeRequestId.current;
    if (inFlight !== null) {
      activeRequestId.current = null;
      void cancelChat(inFlight).catch(() => undefined);
    }
    dispatch({ type: "request_replacement" });
    setNotice(null);
    setReasoning(null);
    setTurnStartedAt(null);
    setView("chat");
    setSessionPaths(payload.paths);
    if (payload.summary !== undefined && payload.summary !== null) {
      setSummary(summaryFromSession(payload.summary));
      setSessionProviderId(payload.summary.provider);
      setSessionModel(payload.summary.model);
    } else {
      setSessionProviderId(payload.provider ?? null);
      setSessionModel(payload.model ?? "");
      void prepareSession(payload.paths, payload.provider ?? null, payload.model ?? null)
        .then((info) => {
          setSummary(summaryFromSession(info));
          setSessionProviderId(info.provider);
          setSessionModel(info.model);
        })
        .catch((err: unknown) => {
          setSummary({ files: payload.paths.length, totalBytes: 0, estimatedTokens: 0, truncated: false });
          setNotice(err instanceof Error ? err.message : String(err));
        });
    }
    composerRef.current?.focus();
  }, []);

  // Event listeners: registered once, cleaned up on unmount.
  useEffect(() => {
    const unlistens: Array<() => void> = [];
    let cancelled = false;
    async function attach() {
      const fns = await Promise.all([
        listen<ChatDeltaPayload>(APP_EVENTS.chatDelta, (event) => {
          if (activeRequestId.current === event.payload.requestId) {
            dispatch({
              type: "delta",
              requestId: event.payload.requestId,
              text: event.payload.text,
            });
          }
        }),
        listen<ChatReasoningPayload>(APP_EVENTS.chatReasoning, (event) => {
          if (activeRequestId.current === event.payload.requestId) {
            setReasoning((prev) =>
              prev !== null && prev.requestId === event.payload.requestId
                ? { ...prev, text: prev.text + event.payload.text }
                : { requestId: event.payload.requestId, text: event.payload.text },
            );
          }
        }),
        listen<ChatDonePayload>(APP_EVENTS.chatDone, (event) => {
          if (activeRequestId.current === event.payload.requestId) {
            activeRequestId.current = null;
            if (event.payload.reason === "cancelled") {
              dispatch({ type: "cancel", requestId: event.payload.requestId });
            } else {
              dispatch({
                type: "done",
                requestId: event.payload.requestId,
                usage: event.payload.usage,
              });
            }
          }
        }),
        listen<ChatErrorPayload>(APP_EVENTS.chatError, (event) => {
          if (
            event.payload.requestId !== "" &&
            activeRequestId.current === event.payload.requestId
          ) {
            activeRequestId.current = null;
            dispatch({ type: "error", requestId: event.payload.requestId, message: event.payload.message });
          }
        }),
        listen<RequestPayload>(APP_EVENTS.request, (event) => {
          handleIncomingRequest(event.payload);
        }),
        listen(APP_EVENTS.openSettings, () => setView("settings")),
        listen(APP_EVENTS.openSetup, () => setView("wizard")),
        listen<AppErrorPayload>(APP_EVENTS.appError, (event) => {
          setNotice(event.payload.message);
        }),
        listen(APP_EVENTS.secondInstance, () => undefined),
      ]);
      if (cancelled) {
        fns.forEach((unlisten) => unlisten());
      } else {
        unlistens.push(...fns);
      }
    }
    void attach();
    return () => {
      cancelled = true;
      unlistens.forEach((unlisten) => unlisten());
    };
  }, [handleIncomingRequest]);

  // Model list follows the active provider.
  useEffect(() => {
    if (providerId === null) {
      setModels([]);
      return;
    }
    let cancelled = false;
    setModelsLoading(true);
    setModelsError(null);
    invoke<string[]>("list_models", { id: providerId, refresh: false })
      .then((list) => {
        if (!cancelled) {
          setModels(list);
        }
      })
      .catch((err: unknown) => {
        if (!cancelled) {
          setModels([]);
          setModelsError(err instanceof Error ? err.message : String(err));
        }
      })
      .finally(() => {
        if (!cancelled) {
          setModelsLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [providerId]);

  const send = useCallback(
    (prompt: string) => {
      if (activeRequestId.current !== null || sessionPaths.length === 0) {
        return;
      }
      const id = `${Date.now().toString(36)}-${Math.floor(Math.random() * 1e9)}`;
      activeRequestId.current = id;
      dispatch({ type: "start", requestId: id, prompt });
      setNotice(null);
      setReasoning({ requestId: id, text: "" });
      setTurnStartedAt(Date.now());
      void startChat(id, prompt, providerId, model !== "" ? model : null)
        .catch((err: unknown) => {
          if (activeRequestId.current === id) {
            activeRequestId.current = null;
            dispatch({
              type: "error",
              requestId: id,
              message: err instanceof Error ? err.message : String(err),
            });
          }
        });
    },
    [providerId, model, sessionPaths.length],
  );

  const newChat = useCallback(() => {
    stopTurn();
    dispatch({ type: "reset" });
    setNotice(null);
    setReasoning(null);
    setTurnStartedAt(null);
    void backendNewChat().catch(() => undefined);
    setView("chat");
    composerRef.current?.focus();
  }, [stopTurn]);

  const changeProvider = useCallback(
    (id: string) => {
      // Switching mid-stream terminates the UI turn first: the backend
      // aborts the handle, and `stopTurn` emits the terminal cancelled
      // event so the composer never sticks in "Thinking…".
      if (activeRequestId.current !== null) {
        stopTurn();
      }
      void setSessionProvider(id, null)
        .then((info) => {
          setSummary(summaryFromSession(info));
          setSessionProviderId(info.provider);
          setSessionModel(info.model);
          setNotice(null);
        })
        .catch((err: unknown) => {
          setNotice(err instanceof Error ? err.message : String(err));
        });
    },
    [stopTurn],
  );

  const changeModel = useCallback(
    (next: string) => {
      if (providerId === null) {
        return;
      }
      if (activeRequestId.current !== null) {
        stopTurn();
      }
      void setSessionProvider(providerId, next)
        .then((info) => {
          setSummary(summaryFromSession(info));
          setSessionProviderId(info.provider);
          setSessionModel(info.model);
          setNotice(null);
        })
        .catch((err: unknown) => {
          setNotice(err instanceof Error ? err.message : String(err));
        });
    },
    [providerId, stopTurn],
  );

  const refreshModels = useCallback(() => {
    if (providerId === null) {
      return;
    }
    setModelsLoading(true);
    setModelsError(null);
    invoke<string[]>("list_models", { id: providerId, refresh: true })
      .then((list) => setModels(list))
      .catch((err: unknown) => {
        setModels([]);
        setModelsError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => setModelsLoading(false));
  }, [providerId]);

  const openSettings = useCallback(() => setView("settings"), []);
  const openSetup = useCallback(() => setView("wizard"), []);
  const dismissNotice = useCallback(() => setNotice(null), []);
  const dismissChatError = useCallback(() => dispatch({ type: "clearError" }), []);

  const applyState = useCallback((dto: AppStateDto) => {
    setState({ ...dto, pendingView: null });
    setLocaleChoice(
      dto.localeSetting === "en" || dto.localeSetting === "ru" || dto.localeSetting === "zh-CN"
        ? dto.localeSetting
        : "system",
    );
  }, []);

  const pendingViewBanner = (pending: PendingView): MessageKey =>
    pending === "settings" ? "settings.needed" : "setup.needed";

  if (loadError !== null) {
    return (
      <main className="page">
        <h1>{FALLBACK_TITLE}</h1>
        <p role="alert">{t("app.loadError", { message: loadError })}</p>
      </main>
    );
  }

  if (state === null) {
    return (
      <main className="page">
        <h1>{FALLBACK_TITLE}</h1>
        <p>{t("app.loading")}</p>
      </main>
    );
  }

  if (view === "settings") {
    return (
      <main className="page">
        <Settings t={t} dto={state} onState={applyState} onClose={() => setView("chat")} />
      </main>
    );
  }

  if (view === "wizard") {
    return (
      <main className="page">
        <Wizard
          t={t}
          systemLocale={state.systemLocale}
          onDone={(_locale, menuWarning) => {
            setView("chat");
            if (menuWarning !== null) {
              setNotice(menuWarning);
            }
            void invoke<AppStateDto>("get_state")
              .then((dto) => applyState(dto))
              .catch(() => undefined);
          }}
          onClose={() => setView("chat")}
        />
      </main>
    );
  }

  const contextSummary =
    summary ?? { files: 0, totalBytes: 0, estimatedTokens: 0, truncated: false };

  return (
    <div className="app">
      <Sidebar
        t={t}
        providers={providers}
        providerId={providerId}
        streaming={streaming}
        summary={contextSummary}
        paths={sessionPaths}
        onNewChat={newChat}
        onProviderChange={changeProvider}
        onOpenSettings={openSettings}
      />
      <div className="chat-main">
        <Header
          t={t}
          providers={providers}
          providerId={providerId}
          model={model}
          models={models}
          modelsLoading={modelsLoading}
          modelsError={modelsError}
          summary={contextSummary}
          streaming={streaming}
          localeChoice={localeChoice}
          systemLocale={systemLocale}
          onProviderChange={changeProvider}
          onModelChange={changeModel}
          onRefreshModels={refreshModels}
          onLocaleChange={changeLocale}
        />
        {state.loadError !== null && (
          <p className="inline-error degraded-note" role="alert">
            {t("app.degraded", { message: state.loadError })}
          </p>
        )}
        {state.projectOverlay !== null && (
          <p className="overlay-note">{t("overlay.active", { path: state.projectOverlay })}</p>
        )}
        {state.pendingView !== null && (
          <section className="pending-view" aria-label="pending">
            <p>{t(pendingViewBanner(state.pendingView))}</p>
            <button type="button" onClick={() => setView("chat")}>
              {t("common.close")}
            </button>
          </section>
        )}
        {(chat.error !== null || notice !== null) && (
          <ErrorBanner
            t={t}
            message={chat.error ?? notice ?? ""}
            onOpenSettings={openSettings}
            onOpenSetup={openSetup}
            onRetry={null}
            onDismiss={chat.error !== null ? dismissChatError : dismissNotice}
          />
        )}
        <div className="chat-scroll">
          <div className="conversation">
            <MessageList
              t={t}
              messages={chat.messages}
              thinking={streaming}
              elapsed={elapsedSeconds}
              reasoning={reasoningView}
            />
            {chat.lastUsage !== null &&
              chat.lastUsage.inputTokens !== null &&
              chat.lastUsage.outputTokens !== null && (
                <p className="usage-line">
                  {t("chat.usage", {
                    input: chat.lastUsage.inputTokens,
                    output: chat.lastUsage.outputTokens,
                  })}
                </p>
              )}
          </div>
        </div>
        <Composer
          ref={composerRef}
          t={t}
          streaming={streaming}
          disabled={sessionPaths.length === 0}
          onSend={send}
          onStop={stopTurn}
        />
      </div>
    </div>
  );
}
