// Chat command wrappers. Argument keys are camelCase: Tauri 2
// `#[tauri::command]` deserializes args from camelCase by default
// (`rename_all = "camelCase"`), so snake_case keys would never match the
// Rust parameter names. A regression test pins every key.

import { invoke } from "@tauri-apps/api/core";

/** Prepared-session summary. File contents never leave the backend. */
export interface SessionInfo {
  provider: string;
  model: string;
  files: number;
  totalBytes: number;
  estimatedTokens: number;
  truncated: boolean;
}

export function newRequestId(): string {
  if (typeof crypto !== "undefined" && "randomUUID" in crypto) {
    return crypto.randomUUID();
  }
  return `req-${Date.now()}-${Math.floor(Math.random() * 1e9)}`;
}

export function prepareSession(
  paths: string[],
  provider?: string | null,
  model?: string | null,
): Promise<SessionInfo> {
  return invoke<SessionInfo>("prepare_session", {
    paths,
    provider: provider ?? null,
    model: model ?? null,
  });
}

export function setSessionProvider(
  provider?: string | null,
  model?: string | null,
): Promise<SessionInfo> {
  return invoke<SessionInfo>("set_session_provider", {
    provider: provider ?? null,
    model: model ?? null,
  });
}

export function startChat(
  requestId: string,
  prompt: string,
  provider?: string | null,
  model?: string | null,
): Promise<void> {
  return invoke<void>("chat_start", {
    requestId,
    prompt,
    provider: provider ?? null,
    model: model ?? null,
  });
}

export function cancelChat(requestId: string): Promise<void> {
  return invoke<void>("chat_cancel", { requestId });
}

export function listModels(id: string, refresh: boolean): Promise<string[]> {
  return invoke<string[]>("list_models", { id, refresh });
}

/** Clear the backend multi-turn history (new chat keeps the context). */
export function newChat(): Promise<void> {
  return invoke<void>("new_chat");
}
