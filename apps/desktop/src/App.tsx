// Chat window: header (provider/model/locale), context bar, messages,
// composer. Listeners are registered once at mount (before any `chat_start`
// invoke) and cleaned up on unmount; the reducer ignores stale request ids
// so a replaced session never receives another session's text.

import { useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { cancelChat, prepareSession, setSessionProvider, startChat } from "./api/chat";
import type { SessionInfo } from "./api/chat";
import { chatReducer, initialChatState } from "./api/chatReducer";
import type { ChatDeltaPayload, ChatDonePayload, ChatErrorPayload, RequestPayload } from "./api/events";
import { APP_EVENTS } from "./api/events";
import type { AppStateDto, PendingView } from "./api/state";
import { Composer } from "./components/Composer";
import { ContextBar } from "./components/ContextBar";
import type { ContextSummary } from "./components/ContextBar";
import { ErrorBanner } from "./components/ErrorBanner";
import { Header } from "./components/Header";
import type { LocaleChoice } from "./components/Header";
import { MessageList } from "./components/MessageList";
import { resolveLocale, translate } from "./i18n";
import type { Locale, MessageKey } from "./i18n";

const FALLBACK_TITLE = "What is this?";
const LOCALE_STORAGE_KEY = "wit.locale";

function summaryFromSession(info: SessionInfo): ContextSummary {
  return {
    files: info.files,
    totalBytes: info.totalBytes,
    estimatedTokens: info.estimatedTokens,
    truncated: info.truncated,
  };
}

export function App() {
  const [state, setState] = useState<AppStateDto | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [pendingView, setPendingView] = useState<PendingView | null>(null);
  const [localeChoice, setLocaleChoice] = useState<LocaleChoice>(() => {
    try {
      const stored = window.localStorage.getItem(LOCALE_STORAGE_KEY);
      return stored === "en" || stored === "ru" || stored === "zh-CN" ? stored : "system";
    } catch {
      return "system";
    }
  });
  const [chat, dispatch] = useReducer(chatReducer, initialChatState);
  const [sessionPaths, setSessionPaths] = useState<string[]>([]);
  const [summary, setSummary] = useState<ContextSummary | null>(null);
  const [sessionProvider, setSessionProviderId] = useState<string | null>(null);
  const [sessionModel, setSessionModel] = useState<string>("");
  const [models, setModels] = useState<string[]>([]);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [modelsError, setModelsError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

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

  // Initial state load.
  useEffect(() => {
    let cancelled = false;
    invoke<AppStateDto>("get_state")
      .then((dto) => {
        if (cancelled) {
          return;
        }
        setState(dto);
        setSessionPaths(dto.sessionPaths);
        setSessionProviderId(dto.sessionProvider ?? dto.defaultProvider ?? null);
        const provider = dto.providers.find(
          (p) => p.id === (dto.sessionProvider ?? dto.defaultProvider),
        );
        setSessionModel(dto.sessionModel ?? provider?.model ?? "");
        setSummary({
          files: dto.contextSummary.fileCount,
          totalBytes: dto.contextSummary.totalBytes,
          estimatedTokens: dto.contextSummary.estimatedTokens,
          truncated: false,
        });
        if (dto.pendingView !== null) {
          setPendingView(dto.pendingView);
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

  const changeLocale = useCallback((choice: LocaleChoice) => {
    setLocaleChoice(choice);
    try {
      window.localStorage.setItem(LOCALE_STORAGE_KEY, choice);
    } catch {
      // Private-mode storage failure: the in-memory choice still applies.
    }
  }, []);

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
        listen<ChatDonePayload>(APP_EVENTS.chatDone, (event) => {
          if (activeRequestId.current === event.payload.requestId) {
            activeRequestId.current = null;
            dispatch({ type: "done", requestId: event.payload.requestId });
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
        listen(APP_EVENTS.openSettings, () => setPendingView("settings")),
        listen(APP_EVENTS.openSetup, () => setPendingView("setup")),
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
    composerRef.current?.focus();
  }, [stopTurn]);

  const changeProvider = useCallback(
    (id: string) => {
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
    [],
  );

  const changeModel = useCallback(
    (next: string) => {
      if (providerId === null) {
        return;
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
    [providerId],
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

  const openSettings = useCallback(() => setPendingView("settings"), []);
  const openSetup = useCallback(() => setPendingView("setup"), []);
  const dismissNotice = useCallback(() => setNotice(null), []);
  const dismissChatError = useCallback(() => dispatch({ type: "clearError" }), []);

  if (loadError !== null) {
    return (
      <main className="shell">
        <h1>{FALLBACK_TITLE}</h1>
        <p role="alert">{t("app.loadError", { message: loadError })}</p>
      </main>
    );
  }

  if (state === null) {
    return (
      <main className="shell">
        <h1>{FALLBACK_TITLE}</h1>
        <p>{t("app.loading")}</p>
      </main>
    );
  }

  const contextLabel =
    summary === null || summary.files === 0
      ? t("context.empty")
      : t("context.summary", {
          files: summary.files,
          bytes: summary.totalBytes,
          tokens: summary.estimatedTokens,
        });

  return (
    <main className="shell">
      <Header
        t={t}
        title={state.windowTitle ?? t("app.title")}
        providers={providers}
        providerId={providerId}
        model={model}
        models={models}
        modelsLoading={modelsLoading}
        modelsError={modelsError}
        contextLabel={contextLabel}
        localeChoice={localeChoice}
        systemLocale={systemLocale}
        onProviderChange={changeProvider}
        onModelChange={changeModel}
        onRefreshModels={refreshModels}
        onLocaleChange={changeLocale}
        onNewChat={newChat}
        onOpenSettings={openSettings}
      />
      {pendingView !== null && (
        <section className="pending-view" aria-label="pending">
          <p>{pendingView === "settings" ? t("settings.needed") : t("setup.needed")}</p>
          <button type="button" onClick={() => setPendingView(null)}>
            {t("common.close")}
          </button>
        </section>
      )}
      <ContextBar
        t={t}
        summary={summary ?? { files: 0, totalBytes: 0, estimatedTokens: 0, truncated: false }}
        paths={sessionPaths}
      />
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
      <MessageList
        t={t}
        messages={chat.messages}
        thinking={chat.activeRequestId !== null}
      />
      <Composer
        ref={composerRef}
        t={t}
        streaming={chat.activeRequestId !== null}
        disabled={sessionPaths.length === 0}
        onSend={send}
        onStop={stopTurn}
      />
    </main>
  );
}
