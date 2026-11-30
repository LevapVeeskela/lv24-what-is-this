// Event names and payload shapes shared with the Rust backend.
// `app://request` carries the prepared session summary (never file text).

import type { SessionInfo } from "./chat";

export const APP_EVENTS = {
  openSettings: "app://open-settings",
  openSetup: "app://open-setup",
  request: "app://request",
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

export interface ChatDeltaPayload {
  requestId: string;
  text: string;
}

export interface ChatDonePayload {
  requestId: string;
  inputTokens?: number;
  outputTokens?: number;
  reason: string;
}

export interface ChatErrorPayload {
  requestId: string;
  message: string;
}
