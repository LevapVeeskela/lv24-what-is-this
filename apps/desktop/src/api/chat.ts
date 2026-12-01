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

/** Reasoning effort requested for a turn (`null` = provider default). */
export type ReasoningEffort = "auto" | "none" | "low" | "high";

/** Effort choices exposed in the header; `auto` omits the hint (provider default). */
export const REASONING_EFFORTS: readonly ReasoningEffort[] = ["auto", "none", "low", "high"];

/** Clear the backend multi-turn history (new chat keeps the context). */
export function newChat(): Promise<void> {
  return invoke<void>("new_chat");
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
  effort?: ReasoningEffort | null,
): Promise<void> {
  return invoke<void>("chat_start", {
    requestId,
    prompt,
    provider: provider ?? null,
    model: model ?? null,
    reasoningEffort: effort && effort !== "auto" ? effort : null,
  });
}

export function cancelChat(requestId: string): Promise<void> {
  return invoke<void>("chat_cancel", { requestId });
}

/** Drop the stored conversation tail for Regenerate (`true`) or a Retry of a
 * failed turn (`false`); see `chat_pop_turn`. */
export function popTurn(includeReply: boolean): Promise<boolean> {
  return invoke<boolean>("chat_pop_turn", { includeReply });
}

export function listModels(id: string, refresh: boolean): Promise<string[]> {
  return invoke<string[]>("list_models", { id, refresh });
}
