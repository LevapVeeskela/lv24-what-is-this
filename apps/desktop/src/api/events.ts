// Event names and payload shapes shared with the Rust backend.
// `app://request` carries the prepared session summary (never file text);
// `app://error` carries app-level failures (no `requestId` involved).

import type { SessionInfo } from "./chat";

export const APP_EVENTS = {
  openSettings: "app://open-settings",
  openSetup: "app://open-setup",
  request: "app://request",
  appError: "app://error",
  secondInstance: "app://second-instance",
  chatDelta: "chat://delta",
  chatDone: "chat://done",
  chatError: "chat://error",
} as const;

export interface RequestPayload {
  paths: string[];
  provider?: string | null;
  model?: string | null;
  summary?: SessionInfo | null;
}

export interface AppErrorPayload {
  message: string;
}

export interface ChatDeltaPayload {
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
