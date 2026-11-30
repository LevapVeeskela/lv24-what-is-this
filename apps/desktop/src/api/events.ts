// Event names and payload shapes shared with the Rust backend.
// Task 4 adds streaming/chat listeners on top of these.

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
  provider?: string;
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
