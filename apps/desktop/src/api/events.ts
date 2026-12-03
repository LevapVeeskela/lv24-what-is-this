// Event names and payload shapes shared with the Rust backend.
// `app://request` carries the prepared session summary (never file text);
// `app://error` carries app-level failures (no `requestId` involved).
// `chat://reasoning` streams the model's scratch output (never the answer).

import type { SessionInfo } from "./chat";

export const APP_EVENTS = {
  openSettings: "app://open-settings",
  openSetup: "app://open-setup",
  request: "app://request",
  appError: "app://error",
  secondInstance: "app://second-instance",
  chatDelta: "chat://delta",
  chatReasoning: "chat://reasoning",
  chatDone: "chat://done",
  chatError: "chat://error",
  updateAvailable: "update://available",
  updateApplying: "update://applying",
} as const;

/** Chat stream event names, grouped for streaming consumers. */
export const CHAT_EVENTS = {
  delta: APP_EVENTS.chatDelta,
  reasoning: APP_EVENTS.chatReasoning,
  done: APP_EVENTS.chatDone,
  error: APP_EVENTS.chatError,
} as const;

export interface RequestPayload {
  paths: string[];
  provider?: string | null;
  model?: string | null;
  summary?: SessionInfo | null;
  /** Backend epoch for this replacement (package 2A contract); echoed to
   * `prepare_session` so a stale prepare is rejected and old results can be
   * dropped in the UI. Optional for older backends. */
  requestId?: string | null;
}

export interface AppErrorPayload {
  message: string;
}

export interface ChatDeltaPayload {
  requestId: string;
  text: string;
}

/** Payload of `chat://reasoning`: scratch output, never appended to the
 * answer, history or `chat://done`. */
export interface ChatReasoningPayload {
  requestId: string;
  text: string;
}

/** Token usage attached to `chat://done` (null when unreported). */
export interface ChatUsage {
  inputTokens: number | null;
  outputTokens: number | null;
}

export interface ChatDonePayload {
  requestId: string;
  usage: ChatUsage | null;
  reason: string;
}

export interface ChatErrorPayload {
  requestId: string;
  message: string;
}
