// Chat window: sidebar (brand, new chat, context, providers, settings) and
// a main chat column (top bar with provider/model/effort, messages, composer).
// Listeners are registered once at mount (before any `chat_start` invoke)
// and cleaned up on unmount; the reducer ignores stale request ids so a
// replaced session never receives another session's text. Reasoning
// (`chat://reasoning`) accumulates per request and shows as a collapsible
// panel with a live elapsed timer while the turn streams.
//
// Session UX: the reasoning-effort choice is UI state per session and its
// options derive from the selected model's reported levels (`auto` first;
// an unsupported choice resets to `auto` on a model/provider switch);
// Retry (after an error) and Regenerate (after an answer) drop
// the backend transcript tail (`chat_pop_turn`) and re-ask the same prompt;
// the transcript auto-follows new content only while the user is near the
// bottom.
//
// Settings and the first-run wizard render as views over the same state;
// every write goes through the backend user layer (never localStorage).

import { lazy, Suspense, useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, TauriEvent } from "@tauri-apps/api/event";
import {
  cancelChat,
  editContext,
  newChat as backendNewChat,
  popTurn,
  prepareSession,
  setSessionProvider,
  startChat,
} from "./api/chat";
import type { ReasoningEffort, SessionInfo } from "./api/chat";
import { effortOptionsFor, keepEffort } from "./api/chat";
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
import type { AppStateDto, ModelInfoDto, PendingView } from "./api/state";
import { saveSettings, settingsFromDto } from "./api/settings";
import { applyUpdate, updateStatus } from "./api/update";
import type { UpdateCheckDto } from "./api/update";
import { Composer } from "./components/Composer";
import { AgentApproval, AgentPicker } from "./components/AgentTools";
import type { AgentDecision, AgentSelection } from "./components/AgentTools";
import { AppSkeleton } from "./components/Skeleton";
import { Welcome } from "./components/Welcome";

import type { ContextSummary } from "./components/ContextBar";
import { isNearBottom } from "./components/autoscroll";
import { ErrorBanner } from "./components/ErrorBanner";
import { Header } from "./components/Header";
import type { LocaleChoice } from "./components/Header";
import { MessageList } from "./components/MessageList";
import type { ReasoningView } from "./components/MessageList";
import { Settings } from "./components/Settings";
import { Sidebar } from "./components/Sidebar";
import { UpdateBanner } from "./components/UpdateBanner";
import { Wizard } from "./components/Wizard";
import { resolveLocale, translate } from "./i18n";
import { resolveTheme } from "./api/validation";
import type { Locale, MessageKey } from "./i18n";

const FALLBACK_TITLE = "What is this?";

/** Default reasoning effort for a fresh session (provider default; no hint). */
const DEFAULT_EFFORT: ReasoningEffort = "auto";

/** Floor for the "Reduce context" quick action (tokens). */
const MIN_CONTEXT_TOKENS = 1024;

/** New request id: monotonic enough and unique per webview session. */
function makeRequestId(): string {
  return `${Date.now().toString(36)}-${Math.floor(Math.random() * 1e9)}`;
}

/** Parse a backend session epoch (decimal string). Non-numeric ids are local
 * placeholders and carry no ordering. */
function parsePrepareEpoch(raw: string | null | undefined): number | null {
  if (raw === null || raw === undefined || raw.trim() === "") {
    return null;
  }
  const value = Number(raw);
  return Number.isInteger(value) && value > 0 ? value : null;
}

/** Backend 2A's stale-prepare failure (no error code on the wire): a newer
 * replacement owns the session, so the older result is dropped quietly with
 * the localized stale notice instead of a raw English error. */
function isStalePrepareError(message: string): boolean {
  const lower = message.toLowerCase();
  return lower.includes("stale prepare") || lower.includes("selection was replaced");
}

/** Strip the backend's own "project overlay ignored:" prefix from the raw,
 * secret-free overlay detail so the localized banner adds it exactly once. */
function overlayDetail(raw: string): string {
  return raw.replace(/^\s*project overlay ignored:\s*/i, "");
}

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
    contextRevision: info.contextRevision,
  };
}

const McpManager = lazy(() => import("./components/McpManager").then(module => ({ default: module.McpManager })));

type View = "chat" | "settings" | "wizard" | "mcp";

export function App() {
  const [state, setState] = useState<AppStateDto | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [view, setView] = useState<View>("chat");
  const [localeChoice, setLocaleChoice] = useState<LocaleChoice>("system");
  const [chat, dispatch] = useReducer(chatReducer, initialChatState);
  const [sessionPaths, setSessionPaths] = useState<string[]>([]);
  const [contextEditing, setContextEditing] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [preparing, setPreparing] = useState(false);
  const [agentMode, setAgentMode] = useState(false);
  const [voiceEpoch,setVoiceEpoch]=useState(0);
  const [agentSelection, setAgentSelection] = useState<AgentSelection[]>([]);
  const [agentDecision, setAgentDecision] = useState<AgentDecision | null>(null);
  const [decisionBusy, setDecisionBusy] = useState(false);
  const decisionInFlight = useRef(false);
  const [lastAgentTurn, setLastAgentTurn] = useState(false);
  const [suggestion, setSuggestion] = useState<{ text: string; id: string } | null>(null);
  const editInFlight = useRef<string | null>(null);
  const [summary, setSummary] = useState<ContextSummary | null>(null);
  const [sessionProvider, setSessionProviderId] = useState<string | null>(null);
  const [sessionModel, setSessionModel] = useState<string>("");
  const [models, setModels] = useState<ModelInfoDto[]>([]);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [modelsError, setModelsError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  /** Localized status/announcement line (stale result, failed locale/new chat). */
  const [statusNote, setStatusNote] = useState<string | null>(null);
  /** First-run menu install failed but setup succeeded: show the localized
   * recovery banner with a Settings shortcut. */
  const [menuWarningVisible, setMenuWarningVisible] = useState(false);
  const [reasoning, setReasoning] = useState<ReasoningTurn | null>(null);
  /** Reasoning effort for the session's turns (UI state, never the config). */
  const [effort, setEffort] = useState<ReasoningEffort>(DEFAULT_EFFORT);
  /** Elapsed seconds of the last completed turn (usage/time line). */
  const [turnDuration, setTurnDuration] = useState<number | null>(null);
  /** False once the user scrolls away from the bottom of the transcript. */
  const [atBottom, setAtBottom] = useState(true);
  /** Last known update check result (persisted state on mount, events later). */
  const [update, setUpdate] = useState<UpdateCheckDto | null>(null);
  /** Download/stage in flight for the GUI archive. */
  const [updateApplying, setUpdateApplying] = useState(false);
  /** Helper spawned; the backend exits and relaunches shortly. */
  const [updateRestarting, setUpdateRestarting] = useState(false);
  /** Secret-free failure of the last apply attempt. */
  const [updateError, setUpdateError] = useState<string | null>(null);
  /** Version dismissed with "Later" for this session (a newer one re-shows). */
  const [dismissedUpdate, setDismissedUpdate] = useState<string | null>(null);

  const activeRequestId = useRef<string | null>(null);
  // A fast backend can emit done before the start invoke resolves.
  const completedRequestId = useRef<string | null>(null);
  const modelListGeneration = useRef(0);
  /** Session epoch of the newest prepare/replacement applied or observed.
   * `prepare_session` responses carry the epoch they were built for; a lower
   * one belongs to a superseded selection and must never overwrite the
   * summary, provider or model (review MF-2). */
  const latestPrepareEpoch = useRef<number | null>(null);
  /** Token of the newest prepare call (ordered fallback when a response
   * carries no epoch). */
  const latestPrepareToken = useRef<string | null>(null);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const chatScrollRef = useRef<HTMLDivElement | null>(null);
  /** Start time of the in-flight turn; also read from the done listener. */
  const turnStartedAtRef = useRef<number | null>(null);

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
  // Event/async callbacks stay stable across locale switches but must render
  // notices in the current language.
  const translateRef = useRef(t);
  useEffect(() => {
    translateRef.current = t;
  }, [t]);

  /** Apply a prepare/switch response only when it owns the newest session
   * token and a launch replacement has not advanced the epoch since. The
   * token orders local operations (prepare, provider/model switch); the
   * backend epoch orders launch replacements. */
  const acceptPrepare = useCallback(
    (token: string, responseRequestId: string | null | undefined): boolean => {
      if (latestPrepareToken.current !== token) {
        return false;
      }
      const epoch = parsePrepareEpoch(responseRequestId);
      if (epoch === null) {
        return true;
      }
      const latestEpoch = latestPrepareEpoch.current;
      if (latestEpoch !== null && epoch < latestEpoch) {
        return false;
      }
      latestPrepareEpoch.current = latestEpoch === null ? epoch : Math.max(latestEpoch, epoch);
      return true;
    },
    [],
  );

  /** Prepare the bundle for `token` (the launch epoch when known): a
   * superseded prepare is discarded instead of clobbering the current
   * selection. */
  const prepare = useCallback(
    (token: string, paths: string[], provider: string | null, model: string | null) => {
      latestPrepareToken.current = token;
      setPreparing(true);
      void prepareSession(paths, provider, model, token)
        .then((prepared) => {
          if (!acceptPrepare(token, prepared.requestId)) {
            setStatusNote(translateRef.current("chat.staleResult"));
            return;
          }
          setSummary(summaryFromSession(prepared));
          setSessionProviderId(prepared.provider);
          setSessionModel(prepared.model);
        })
        .catch((err: unknown) => {
          if (latestPrepareToken.current !== token) {
            return;
          }
          const message = err instanceof Error ? err.message : String(err);
          if (isStalePrepareError(message)) {
            setStatusNote(translateRef.current("chat.staleResult"));
          } else {
            setNotice(message);
          }
        })
        .finally(() => {
          if (latestPrepareToken.current === token) setPreparing(false);
        });
    },
    [acceptPrepare],
  );

  /** Switch the session provider/model and apply the rebuilt summary only
   * while this switch still owns the newest token and no launch replacement
   * advanced the epoch meanwhile. Backend 2A may echo `requestId` (or fail
   * with the stale error); both are consumed. */
  const applySessionSelection = useCallback(
    (provider: string | null, nextModel: string | null) => {
      completedRequestId.current = null;
      const token = makeRequestId();
      latestPrepareToken.current = token;
      setPreparing(true);
      const epochAtStart = latestPrepareEpoch.current;
      void setSessionProvider(provider, nextModel)
        .then((info) => {
          if (latestPrepareToken.current !== token) {
            setStatusNote(translateRef.current("chat.staleResult"));
            return;
          }
          const responseEpoch = parsePrepareEpoch(info.requestId);
          const accepted =
            responseEpoch === null
              ? latestPrepareEpoch.current === epochAtStart
              : acceptPrepare(token, info.requestId);
          if (!accepted) {
            setStatusNote(translateRef.current("chat.staleResult"));
            return;
          }
          setSummary(summaryFromSession(info));
          setSessionProviderId(info.provider);
          setSessionModel(info.model);
          setNotice(null);
        })
        .catch((err: unknown) => {
          if (latestPrepareToken.current !== token) {
            return;
          }
          const message = err instanceof Error ? err.message : String(err);
          if (isStalePrepareError(message)) {
            setStatusNote(translateRef.current("chat.staleResult"));
          } else {
            setNotice(message);
          }
        })
        .finally(() => {
          if (latestPrepareToken.current === token) setPreparing(false);
        });
    },
    [acceptPrepare],
  );

  const providers = useMemo(() => state?.providers ?? [], [state]);
  const providerId = sessionProvider ?? state?.defaultProvider ?? providers[0]?.id ?? null;
  const activeProvider = providers.find((p) => p.id === providerId) ?? null;
  const model = sessionModel !== "" ? sessionModel : (activeProvider?.model ?? "");
  const agentAvailable = activeProvider !== undefined && activeProvider !== null;
  useEffect(() => {
    setAgentMode(false);
    setAgentSelection([]);
  }, [view, providerId, model]);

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
  // render time from `turnStartedAtRef`.
  const [, setTick] = useState(0);
  const streaming = chat.activeRequestId !== null;
  useEffect(() => {
    if (!streaming) {
      return;
    }
    const timer = window.setInterval(() => setTick((v) => v + 1), 1000);
    return () => window.clearInterval(timer);
  }, [streaming]);
  const elapsedSeconds =
    streaming && turnStartedAtRef.current !== null
      ? Math.max(0, Math.floor((Date.now() - turnStartedAtRef.current) / 1000))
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
    const startupPrepareId = makeRequestId();
    latestPrepareToken.current = startupPrepareId;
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
        // A launch replacement can land while `get_state` is in flight; it
        // owns the session then, so the cold-start snapshot must not apply
        // its paths/summary over the newer selection.
        if (latestPrepareToken.current !== startupPrepareId) {
          return;
        }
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
          prepare(
            startupPrepareId,
            dto.sessionPaths,
            storedProvider,
            storedModel !== "" ? storedModel : null,
          );
        } else {
          setSummary({
            files: dto.contextSummary.fileCount,
            totalBytes: dto.contextSummary.totalBytes,
            estimatedTokens: dto.contextSummary.estimatedTokens,
            truncated: dto.contextSummary.truncated ?? false,
            contextRevision: dto.contextSummary.contextRevision,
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
  }, [prepare]);

  const changeLocale = useCallback(
    (choice: LocaleChoice) => {
      setLocaleChoice(choice);
      if (state === null || !state.configWritable) {
        return;
      }
      const next = choice === "system" ? "system" : choice;
      const previous = localeChoice;
      void saveSettings(settingsFromDto(state, { locale: next }))
        .then((dto) => setState(dto))
        .catch(() => {
          // The UI already switched optimistically; revert it and say why so
          // the setting never silently resets on restart.
          setLocaleChoice(previous);
          setStatusNote(translateRef.current("errors.localeSaveFailed"));
        });
    },
    [state, localeChoice],
  );

  const stopTurn = useCallback(() => {
    completedRequestId.current = null;
    const id = activeRequestId.current;
    if (id === null) {
      return;
    }
    activeRequestId.current = null;
    turnStartedAtRef.current = null;
    setAgentDecision(null);
    setDecisionBusy(false);
    decisionInFlight.current = false;
    dispatch({ type: "cancel", requestId: id });
    void cancelChat(id).catch(() => undefined);
  }, []);

  // A new request replaces the session: cancel, clear, prepare, focus.
  // Every replacement carries an id; a slow prepare from an older request is
  // discarded so it can never overwrite the newer selection's bundle.
  const handleIncomingRequest = useCallback(
    (payload: RequestPayload) => {
      const requestId = payload.requestId ?? makeRequestId();
      latestPrepareToken.current = requestId;
      completedRequestId.current = null;
      editInFlight.current = null;
      setContextEditing(false);
      setPreparing(false);
      setSuggestion(null);
      // The launch epoch orders every prepare: anything built for an older
      // replacement is stale even if it finishes later.
      const launchEpoch = parsePrepareEpoch(payload.requestId);
      if (launchEpoch !== null) {
        latestPrepareEpoch.current = Math.max(latestPrepareEpoch.current ?? 0, launchEpoch);
      }
      const inFlight = activeRequestId.current;
      if (inFlight !== null) {
        activeRequestId.current = null;
        void cancelChat(inFlight).catch(() => undefined);
      }
      setAgentDecision(null);
      setDecisionBusy(false);
      decisionInFlight.current = false;
      setAgentMode(false);
      setAgentSelection([]);
      setLastAgentTurn(false);
      setVoiceEpoch(n=>n+1);
      dispatch({ type: "request_replacement" });
      setNotice(null);
      setStatusNote(null);
      setMenuWarningVisible(false);
      setReasoning(null);
      turnStartedAtRef.current = null;
      setTurnDuration(null);
      setEffort(DEFAULT_EFFORT);
      setView("chat");
      setSessionPaths(payload.paths);
      if (payload.summary !== undefined && payload.summary !== null) {
        setSummary(summaryFromSession(payload.summary));
        setSessionProviderId(payload.summary.provider);
        setSessionModel(payload.summary.model);
      } else {
        setSessionProviderId(payload.provider ?? null);
        setSessionModel(payload.model ?? "");
        setSummary({
          files: payload.paths.length,
          totalBytes: 0,
          estimatedTokens: 0,
          truncated: false,
        });
        prepare(requestId, payload.paths, payload.provider ?? null, payload.model ?? null);
      }
      composerRef.current?.focus();
    },
    [prepare],
  );

  // Event listeners: registered once, cleaned up on unmount.
  useEffect(() => {
    const unlistens: Array<() => void> = [];
    let cancelled = false;
    async function attach() {
      const fns = await Promise.all([
        listen<AgentDecision>("agent://decision", event => {
          if (activeRequestId.current === event.payload.requestId) {
            setAgentDecision(event.payload);
            setDecisionBusy(false);
            decisionInFlight.current = false;
            setAtBottom(true);
          }
        }),
        listen<{requestId:string;count:number}>("agent://history", event => {
          if (activeRequestId.current === event.payload.requestId) setStatusNote(translateRef.current("chat.historyOmitted",{count:event.payload.count}));
        }),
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
            setAgentDecision(null);
            setDecisionBusy(false);
            decisionInFlight.current = false;
            const startedAt = turnStartedAtRef.current;
            turnStartedAtRef.current = null;
            setTurnDuration(
              startedAt !== null ? Math.max(1, Math.round((Date.now() - startedAt) / 1000)) : null,
            );
            if (event.payload.reason === "cancelled") {
              completedRequestId.current = null;
              dispatch({ type: "cancel", requestId: event.payload.requestId });
            } else {
              completedRequestId.current = event.payload.requestId;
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
            setAgentDecision(null);
            setDecisionBusy(false);
            decisionInFlight.current = false;
            turnStartedAtRef.current = null;
            setTurnDuration(null);
            dispatch({ type: "error", requestId: event.payload.requestId, message: event.payload.message });
          }
        }),
        listen<RequestPayload>(APP_EVENTS.request, (event) => {
          handleIncomingRequest(event.payload);
        }),
        listen(APP_EVENTS.openSettings, () => {stopTurn();setView("settings");}),
        listen(APP_EVENTS.openSetup, () => {stopTurn();setView("wizard");}),
        listen<AppErrorPayload>(APP_EVENTS.appError, (event) => {
          setNotice(event.payload.message);
        }),
        listen<UpdateCheckDto>(APP_EVENTS.updateAvailable, (event) => {
          // Background launch check found a newer signed release. Errors are
          // not bannered here: they stay in Settings/status and never nag.
          if (event.payload?.available != null) {
            setUpdate({
              current: event.payload.current,
              available: event.payload.available,
              error: null,
            });
          }
        }),
        listen(APP_EVENTS.updateApplying, () => {
          setUpdateApplying(false);
          setUpdateRestarting(true);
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
  }, [handleIncomingRequest,stopTurn]);

  // Recover the last known update state once on mount: the backend may have
  // finished its launch check before this webview registered its listener.
  // This is a state read, not a network check, and failures stay silent.
  useEffect(() => {
    let cancelled = false;
    void updateStatus()
      .then((status) => {
        if (cancelled || status === null || status === undefined) {
          return;
        }
        setUpdate({
          current: status.current,
          available: status.available ?? null,
          error: status.error ?? null,
        });
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, []);

  // Automatic and manual model refresh share one request generation.
  // A slow previous provider or cache response cannot replace a newer list.
  const loadModels = useCallback((id: string, refresh: boolean) => {
    const generation = ++modelListGeneration.current;
    setModelsLoading(true);
    setModelsError(null);
    void invoke<ModelInfoDto[]>("list_models", { id, refresh })
      .then((list) => {
        if (modelListGeneration.current === generation) setModels(list);
      })
      .catch((err: unknown) => {
        if (modelListGeneration.current === generation) {
          setModels([]);
          setModelsError(err instanceof Error ? err.message : String(err));
        }
      })
      .finally(() => {
        if (modelListGeneration.current === generation) setModelsLoading(false);
      });
  }, []);

  useEffect(() => {
    setModels([]);
    setModelsError(null);
    if (providerId === null) {
      setModelsLoading(false);
    } else {
      loadModels(providerId, false);
    }
    return () => { modelListGeneration.current += 1; };
  }, [providerId, activeProvider?.baseUrl, activeProvider?.kind, activeProvider?.apiKeySource, loadModels]);

  // The effort select is derived from the selected model: when the selection
  // (or its loaded metadata) changes and the current effort is not among the
  // new model's levels, fall back to Auto so the select never shows a value
  // the model would reject.
  useEffect(() => {
    setEffort((prev) => keepEffort(prev, effortOptionsFor(model, models)));
  }, [model, models]);

  // Follow new transcript content only while the user is near the bottom:
  // scrolling up detaches (and reveals the jump-to-bottom button), jumping
  // back re-arms the follow.
  useEffect(() => {
    const el = chatScrollRef.current;
    if (el !== null && atBottom) {
      el.scrollTop = el.scrollHeight;
    }
  }, [chat.messages, chat.activeRequestId, atBottom]);

  const decideAgent = useCallback((approve:boolean) => {
    const decision=agentDecision;
    if (!decision || decisionInFlight.current || activeRequestId.current !== decision.requestId) return;
    decisionInFlight.current=true;
    setDecisionBusy(true);
    setAgentDecision(null);
    void invoke("agent_decide", {requestId:decision.requestId,callId:decision.proposal.callId,phase:decision.phase,approve})
      .catch((err:unknown) => {
        if (activeRequestId.current === decision.requestId) {
          setNotice(err instanceof Error ? err.message : String(err));
          stopTurn();
        }
      });
  },[agentDecision,stopTurn]);

  const send = useCallback(
    (prompt: string) => {
      const useAgent=agentMode && agentAvailable;
      if (editInFlight.current !== null || activeRequestId.current !== null ||
        (useAgent ? agentSelection.length===0 : sessionPaths.length===0)) {
        return;
      }
      const id = makeRequestId();
      completedRequestId.current = null;
      activeRequestId.current = id;
      dispatch({ type: "start", requestId: id, prompt });
      setLastAgentTurn(useAgent);
      setAgentDecision(null);
      setDecisionBusy(false);
      decisionInFlight.current=false;
      setSuggestion(null);
      setNotice(null);
      setStatusNote(null);
      setReasoning({ requestId: id, text: "" });
      setTurnDuration(null);
      turnStartedAtRef.current = Date.now();
      const started = useAgent
        ? invoke<void>("agent_start",{requestId:id,prompt,provider:providerId,model:model||null,selection:agentSelection}).then(()=>undefined)
        : startChat(id,prompt,providerId,model||null,effort);
      void started
        .then((result) => {
          if ((activeRequestId.current === id || completedRequestId.current === id) &&
              result !== undefined && result.omittedMessages > 0) {
            setStatusNote(translateRef.current("chat.historyOmitted", { count: result.omittedMessages }));
          }
        })
        .catch((err: unknown) => {
          if (activeRequestId.current === id) {
            activeRequestId.current = null;
            turnStartedAtRef.current = null;
            dispatch({
              type: "error",
              requestId: id,
              message: err instanceof Error ? err.message : String(err),
            });
          }
        });
    },
    [providerId, model, effort, sessionPaths.length, agentMode, agentAvailable, agentSelection],
  );

  /** Retry/Regenerate: drop the backend transcript tail and re-ask the same
   * prompt. `includeReply` removes a completed assistant reply (Regenerate);
   * without it only a trailing unanswered prompt is dropped (Retry), so a
   * completed exchange is never duplicated in the backend history. */
  const reaskLast = useCallback(
    (includeReply: boolean) => {
      if (lastAgentTurn) return;
      if (editInFlight.current !== null || activeRequestId.current !== null || sessionPaths.length === 0) {
        return;
      }
      let prompt: string | null = null;
      for (let i = chat.messages.length - 1; i >= 0; i -= 1) {
        const message = chat.messages[i];
        if (message !== undefined && message.role === "user") {
          prompt = message.text;
          break;
        }
      }
      if (prompt === null) {
        return;
      }
      const id = makeRequestId();
      completedRequestId.current = null;
      activeRequestId.current = id;
      dispatch({ type: "restart", requestId: id });
      setNotice(null);
      setStatusNote(null);
      setReasoning({ requestId: id, text: "" });
      setTurnDuration(null);
      turnStartedAtRef.current = Date.now();
      void popTurn(includeReply)
        .then(() => startChat(id, prompt, providerId, model !== "" ? model : null, effort))
        .then((result) => {
          if ((activeRequestId.current === id || completedRequestId.current === id) &&
              result !== undefined && result.omittedMessages > 0) {
            setStatusNote(translateRef.current("chat.historyOmitted", { count: result.omittedMessages }));
          }
        })
        .catch((err: unknown) => {
          if (activeRequestId.current === id) {
            activeRequestId.current = null;
            turnStartedAtRef.current = null;
            dispatch({
              type: "error",
              requestId: id,
              message: err instanceof Error ? err.message : String(err),
            });
          }
        });
    },
    [chat.messages, providerId, model, effort, sessionPaths.length, lastAgentTurn],
  );

  /** "Reduce context": halve the per-request token cap (or seed it at half
   * the current estimate when unset), persist it to the config, rebuild the
   * bundle under the new cap and restart the chat over the smaller context. */
  const reduceContext = useCallback(() => {
    if (editInFlight.current !== null || state === null || !state.configWritable || sessionPaths.length === 0) {
      return;
    }
    if (activeRequestId.current !== null) {
      return;
    }
    const current = state.maxContextTokens;
    const estimated = (summary ?? { estimatedTokens: 0 }).estimatedTokens;
    const next =
      current !== null
        ? Math.max(MIN_CONTEXT_TOKENS, Math.floor(current / 2))
        : Math.max(MIN_CONTEXT_TOKENS, Math.ceil(estimated / 2));
    const prepareId = makeRequestId();
    completedRequestId.current = null;
    latestPrepareToken.current = prepareId;
    setPreparing(true);
    const epochAtStart = latestPrepareEpoch.current;
    void saveSettings(settingsFromDto(state, { maxContextTokens: next }))
      .then((dto) => {
        setState({ ...dto, pendingView: null });
        // A menu/launch selection can arrive while the config save is in
        // flight. Never prepare the captured (old) paths over it: the backend
        // would treat this call as the newest generation and resurrect the
        // previous selection. Discard with the localized stale notice.
        if (
          latestPrepareToken.current !== prepareId ||
          latestPrepareEpoch.current !== epochAtStart
        ) {
          setStatusNote(translateRef.current("chat.staleResult"));
          return null;
        }
        return prepareSession(
          sessionPaths,
          providerId,
          model !== "" ? model : null,
          prepareId,
        );
      })
      .then((prepared) => {
        if (prepared === null) {
          return;
        }
        if (!acceptPrepare(prepareId, prepared.requestId)) {
          setStatusNote(translateRef.current("chat.staleResult"));
          return;
        }
        setSummary(summaryFromSession(prepared));
        setVoiceEpoch(n=>n+1);
    dispatch({ type: "reset" });
        setReasoning(null);
        setTurnDuration(null);
        setNotice(t("context.reduced"));
      })
      .catch((err: unknown) => {
        if (latestPrepareToken.current !== prepareId) {
          return;
        }
        const message = err instanceof Error ? err.message : String(err);
        if (isStalePrepareError(message)) {
          setStatusNote(translateRef.current("chat.staleResult"));
        } else {
          setNotice(message);
        }
      })
      .finally(() => {
        if (latestPrepareToken.current === prepareId) setPreparing(false);
      });
  }, [state, sessionPaths, providerId, model, summary, t, acceptPrepare]);

  const applyContextEdit = useCallback(
    (paths: string[]) => {
      if (editInFlight.current !== null || activeRequestId.current !== null ||
          view !== "chat" || providerId === null) {
        return;
      }
      const token = makeRequestId();
      completedRequestId.current = null;
      editInFlight.current = token;
      latestPrepareToken.current = token;
      setContextEditing(true);
      setPreparing(false);
      setNotice(null);
      setStatusNote(null);
      const unique = [...new Set(paths)];
      void editContext(sessionPaths, summary?.contextRevision ?? null, unique)
        .then((info) => {
          if (!acceptPrepare(token, info.requestId)) return;
          setSessionPaths(unique);
          setSuggestion(null);
          setSummary(summaryFromSession(info));
          setSessionProviderId(info.provider);
          setSessionModel(info.model);
          setVoiceEpoch(n=>n+1);
    dispatch({ type: "reset" });
          setReasoning(null);
          setTurnDuration(null);
          setEffort(DEFAULT_EFFORT);
          setStatusNote(translateRef.current("context.editComplete"));
          composerRef.current?.focus();
        })
        .catch((err: unknown) => {
          if (latestPrepareToken.current !== token) return;
          const message = err instanceof Error ? err.message : String(err);
          if (isStalePrepareError(message)) {
            setStatusNote(translateRef.current("chat.staleResult"));
          } else {
            setNotice(message);
          }
        })
        .finally(() => {
          if (editInFlight.current === token) {
            editInFlight.current = null;
            setContextEditing(false);
          }
        });
    },
    [acceptPrepare, providerId, sessionPaths, summary?.contextRevision, view],
  );

  const dropHandlerRef = useRef<(paths: string[]) => void>(() => undefined);
  useEffect(() => {
    dropHandlerRef.current = (paths) => {
      if (paths.length > 0) applyContextEdit([...sessionPaths, ...paths]);
    };
  }, [applyContextEdit, sessionPaths]);
  // Native Tauri event: the OS supplies paths (browser File objects do not).
  useEffect(() => {
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    const retain = (registration: Promise<() => void>) => {
      void registration.then(fn => {
        if (disposed) fn();
        else unlisteners.push(fn);
      }).catch(() => undefined);
    };
    retain(listen<{ paths: string[] }>(TauriEvent.DRAG_ENTER, ({ payload }) => {
      if (!disposed && Array.isArray(payload?.paths) && payload.paths.length > 0 &&
          payload.paths.every(path => typeof path === "string")) setDragging(true);
    }));
    retain(listen(TauriEvent.DRAG_LEAVE, () => { if (!disposed) setDragging(false); }));
    retain(listen<{ paths: string[] }>(TauriEvent.DRAG_DROP, ({ payload }) => {
      if (disposed) return;
      setDragging(false);
      if (Array.isArray(payload?.paths) && payload.paths.every(path => typeof path === "string")) {
        dropHandlerRef.current(payload.paths);
      }
    }));
    return () => { disposed = true; unlisteners.forEach(fn => fn()); };
  }, []);

  const newChat = useCallback(() => {
    if (editInFlight.current !== null) return;
    stopTurn();
    setVoiceEpoch(n=>n+1);
    dispatch({ type: "reset" });
    setLastAgentTurn(false);
    setAgentMode(false);
    setAgentSelection([]);
    setSuggestion(null);
    setNotice(null);
    setStatusNote(null);
    setMenuWarningVisible(false);
    setReasoning(null);
    turnStartedAtRef.current = null;
    setTurnDuration(null);
    setEffort(DEFAULT_EFFORT);
    void backendNewChat().catch(() => {
      // The transcript is already cleared locally; say that the backend
      // clear failed instead of silently reverting on the next turn.
      setStatusNote(translateRef.current("errors.newChatFailed"));
    });
    setView("chat");
    composerRef.current?.focus();
  }, [stopTurn]);

  const changeProvider = useCallback(
    (id: string) => {
      if (editInFlight.current !== null) return;
      // Switching mid-stream terminates the UI turn first: the backend
      // aborts the handle, and `stopTurn` emits the terminal cancelled
      // event so the composer never sticks in "Thinking…".
      if (activeRequestId.current !== null) {
        stopTurn();
      }
      applySessionSelection(id, null);
    },
    [stopTurn, applySessionSelection],
  );

  const changeModel = useCallback(
    (next: string) => {
      if (editInFlight.current !== null || providerId === null) {
        return;
      }
      if (activeRequestId.current !== null) {
        stopTurn();
      }
      applySessionSelection(providerId, next);
    },
    [providerId, stopTurn, applySessionSelection],
  );

  const refreshModels = useCallback(() => {
    if (providerId === null) {
      return;
    }
    loadModels(providerId, true);
  }, [providerId, loadModels]);

  const openSettings = useCallback(() => {stopTurn();setView("settings");}, [stopTurn]);
  const openSetup = useCallback(() => {stopTurn();setView("wizard");}, [stopTurn]);
  const dismissNotice = useCallback(() => setNotice(null), []);
  const dismissChatError = useCallback(() => dispatch({ type: "clearError" }), []);

  /** Stage the signed GUI archive and hand off to the update helper. The
   * backend exits shortly after; the helper replaces the images and relaunches. */
  const installUpdate = useCallback(() => {
    if (update === null || update.available === null) {
      return;
    }
    setUpdateApplying(true);
    setUpdateError(null);
    void applyUpdate()
      .then(() => {
        setUpdateApplying(false);
        setUpdateRestarting(true);
      })
      .catch((err: unknown) => {
        setUpdateApplying(false);
        setUpdateError(err instanceof Error ? err.message : String(err));
      });
  }, [update]);

  /** "Later" hides this version for the session; a newer release re-shows it. */
  const laterUpdate = useCallback(() => {
    if (update !== null && update.available !== null) {
      setDismissedUpdate(update.available.version);
    }
  }, [update]);

  const applyState = useCallback((dto: AppStateDto) => {
    setState({ ...dto, pendingView: null });
    if (summary?.contextRevision != null && dto.contextSummary.contextRevision == null &&
        dto.sessionPaths.length > 0 &&
        JSON.stringify(dto.sessionPaths) === JSON.stringify(sessionPaths)) {
      stopTurn();
      setVoiceEpoch(n=>n+1);
    dispatch({ type: "reset" });
      setReasoning(null);
      setTurnDuration(null);
      setSummary({ files: dto.sessionPaths.length, totalBytes: 0, estimatedTokens: 0, truncated: false });
      prepare(makeRequestId(), dto.sessionPaths, dto.sessionProvider, dto.sessionModel);
    }
    setLocaleChoice(
      dto.localeSetting === "en" || dto.localeSetting === "ru" || dto.localeSetting === "zh-CN"
        ? dto.localeSetting
        : "system",
    );
  }, [prepare, sessionPaths, stopTurn, summary?.contextRevision]);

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
    return <AppSkeleton t={t} />;
  }

  if (view === "mcp") {
    return <Suspense fallback={<AppSkeleton t={t} />}><main className="page"><McpManager t={t} onClose={() => setView("chat")} /></main></Suspense>;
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
            // Setup succeeded; a menu failure is a recoverable follow-up,
            // never "Request failed: <raw English>". Settings has the retry.
            setMenuWarningVisible(menuWarning !== null);
            if (menuWarning !== null) {
              setNotice(null);
            }
            void invoke<AppStateDto>("get_state")
              .then((dto) => applyState(dto))
              .catch((err: unknown) => {
                setNotice(err instanceof Error ? err.message : String(err));
              });
          }}
          onClose={() => setView("chat")}
        />
      </main>
    );
  }

  const contextSummary =
    summary ?? { files: 0, totalBytes: 0, estimatedTokens: 0, truncated: false };
  const lastMessage = chat.messages[chat.messages.length - 1] ?? null;
  const canRegenerate =
    !streaming && !contextEditing && !lastAgentTurn &&
    lastMessage !== null &&
    lastMessage.role === "assistant" &&
    !lastMessage.pending &&
    lastMessage.text !== "" &&
    sessionPaths.length > 0;
  const usageText =
    chat.lastUsage !== null &&
    chat.lastUsage.inputTokens !== null &&
    chat.lastUsage.outputTokens !== null
      ? t("chat.usage", {
          input: chat.lastUsage.inputTokens,
          output: chat.lastUsage.outputTokens,
        })
      : null;
  const durationText =
    !streaming && turnDuration !== null ? t("chat.duration", { seconds: turnDuration }) : null;

  return (
    <div className="app">
      {dragging && providerId !== null && !streaming && !contextEditing && !preparing &&
        <div className="drop-overlay" role="status"><div className="drop-overlay-card">
          <span className="drop-overlay-icon" aria-hidden="true">+</span>
          <strong>{t("context.dropActive")}</strong>
          <span>{t("context.dropHint")}</span>
        </div></div>}
      <Sidebar
        t={t}
        providers={providers}
        providerId={providerId}
        streaming={streaming}
        summary={contextSummary}
        paths={sessionPaths}
        maxContextTokens={state.maxContextTokens}
        canReduceContext={state.configWritable && !streaming && !contextEditing}
        contextEditing={contextEditing || preparing}
        onEditContext={providerId === null ? undefined : applyContextEdit}
        onNewChat={newChat}
        onProviderChange={changeProvider}
        onReduceContext={reduceContext}
        onOpenSettings={openSettings}
        onOpenMcp={() => setView("mcp")}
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
          streaming={streaming || contextEditing || preparing}
          effort={effort}
          localeChoice={localeChoice}
          systemLocale={systemLocale}
          onProviderChange={changeProvider}
          onModelChange={changeModel}
          onEffortChange={setEffort}
          onRefreshModels={refreshModels}
          onLocaleChange={changeLocale}
        />
        {update !== null &&
          update.available !== null &&
          update.available.version !== dismissedUpdate && (
            <UpdateBanner
              t={t}
              available={update.available}
              applying={updateApplying}
              restarting={updateRestarting}
              error={updateError}
              onInstall={installUpdate}
              onLater={laterUpdate}
            />
          )}
        {state.loadError !== null && (
          <p className="inline-error degraded-note" role="alert">
            {t("app.degraded", { message: state.loadError })}
          </p>
        )}
        {state.projectOverlay !== null && (
          <p className="overlay-note">{t("overlay.active", { path: state.projectOverlay })}</p>
        )}
        {state.projectOverlayError !== null && state.projectOverlayError !== undefined && (
          <p className="inline-warning overlay-note" role="alert">
            {t("overlay.error", { message: overlayDetail(state.projectOverlayError) })}
          </p>
        )}
        {menuWarningVisible && (
          <p className="inline-warning status-note" role="status">
            <span>{t("wizard.menuInstallFailed")}</span>{" "}
            <button
              type="button"
              className="link-button"
              onClick={() => {
                setMenuWarningVisible(false);
                openSettings();
              }}
            >
              {t("errors.openSettings")}
            </button>{" "}
            <button
              type="button"
              className="link-button"
              aria-label={t("common.close")}
              onClick={() => setMenuWarningVisible(false)}
            >
              ×
            </button>
          </p>
        )}
        {statusNote !== null && (
          <p className="inline-warning status-note" role="status">
            <span>{statusNote}</span>{" "}
            <button
              type="button"
              className="link-button"
              aria-label={t("common.close")}
              onClick={() => setStatusNote(null)}
            >
              ×
            </button>
          </p>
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
            onRetry={chat.error !== null && !lastAgentTurn ? () => reaskLast(false) : null}
            onDismiss={chat.error !== null ? dismissChatError : dismissNotice}
          />
        )}
        <div className="chat-scroll-wrap">
          <div
            className="chat-scroll"
            ref={chatScrollRef}
            onScroll={(e) =>
              setAtBottom(
                isNearBottom(
                  e.currentTarget.scrollTop,
                  e.currentTarget.clientHeight,
                  e.currentTarget.scrollHeight,
                ),
              )
            }
          >
            <div className="conversation">
              {chat.messages.length === 0 ? <Welcome
                t={t} hasContext={sessionPaths.length > 0} busy={preparing || contextEditing}
                onPrompt={text => setSuggestion({ text, id: makeRequestId() })}
                onSettings={openSettings}
              /> : <MessageList
                t={t}
                messages={chat.messages}
                thinking={streaming && agentDecision === null}
                elapsed={elapsedSeconds}
                reasoning={reasoningView}
              />}
              {canRegenerate && (
                <div className="message-actions">
                  <button type="button" className="ghost-button" onClick={() => reaskLast(true)}>
                    {t("chat.regenerate")}
                  </button>
                </div>
              )}
              {(usageText !== null || durationText !== null) && (
                <p className="usage-line">
                  {[usageText, durationText]
                    .filter((part) => part !== null)
                    .join(" · ")}
                </p>
              )}
            </div>
          </div>
          {!atBottom && (
            <button
              type="button"
              className="scroll-bottom"
              aria-label={t("chat.scrollToBottom")}
              title={t("chat.scrollToBottom")}
              onClick={() => {
                const el = chatScrollRef.current;
                if (el !== null) {
                  el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
                }
              }}
            >
              <span aria-hidden="true">↓</span>
            </button>
          )}
        </div>
        {agentAvailable && <div className="agent-toolbar">
          <button type="button" aria-pressed={agentMode} disabled={streaming || preparing || contextEditing}
            onClick={()=>{setAgentMode(!agentMode);setAgentSelection([]);}}>{t("agent.toggle")}{agentMode ? " ? "+agentSelection.length : ""}</button>
          {agentMode && <span>{t("agent.agentTurn")}</span>}
          {lastAgentTurn && !streaming && <span>{t("agent.noRetry")}</span>}
        </div>}
        {agentMode && <div hidden={streaming}><AgentPicker t={t} selected={agentSelection} onChange={setAgentSelection} disabled={streaming||preparing||contextEditing}/></div>}
        {agentDecision && streaming && <AgentApproval t={t} decision={agentDecision} busy={decisionBusy} onDecision={decideAgent}/>}
        <Composer
          ref={composerRef}
          t={t}
          streaming={streaming}
          disabled={(agentMode && agentAvailable ? agentSelection.length===0 : sessionPaths.length===0) || contextEditing || preparing || providerId === null}
          suggestion={suggestion}
          voiceScope={JSON.stringify([voiceEpoch,providerId,model,contextSummary.contextRevision])}
          onSend={send}
          onStop={stopTurn}
        />
      </div>
    </div>
  );
}
