// Chat command wrappers. Argument keys are camelCase: Tauri 2
// `#[tauri::command]` deserializes args from camelCase by default
// (`rename_all = "camelCase"`), so snake_case keys would never match the
// Rust parameter names. A regression test pins every key.

import { invoke } from "@tauri-apps/api/core";

import type { ModelInfoDto } from "./state";

/** Prepared-session summary. File contents never leave the backend. */
export interface SessionInfo {
  provider: string;
  model: string;
  files: number;
  totalBytes: number;
  estimatedTokens: number;
  truncated: boolean;
  contextRevision?: string | null;
}

export type ContextSkipReason = "binary" | "too_large" | "secret" | "ignored" |
  "symlink" | "unreadable" | "budget" | "too_many_files";

/** Matches the core's stable snake_case file-accounting contract. */
export interface ContextFileDto {
  path: string;
  bytes: number;
  included_bytes: number;
  status: "included" | "truncated" | { skipped: ContextSkipReason };
}

export interface ContextFilesPage {
  offset: number;
  total: number;
  files: ContextFileDto[];
}

export function getContextFiles(contextRevision: string, offset: number): Promise<ContextFilesPage> {
  return invoke<ContextFilesPage>("get_context_files", { contextRevision, offset });
}

/** `prepare_session` response: the summary plus the backend session epoch
 * (decimal string, package 2A). The newest epoch wins; older responses are
 * stale and must be discarded by the UI. */
export interface PreparedSession extends SessionInfo {
  requestId: string;
}

/** Reasoning-effort levels the OpenAI-compatible provider scale defines
 * (mirrors `wit_core::REASONING_EFFORTS`; `chat_start` rejects anything else). */
export type ReasoningLevel = "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max";

/** Reasoning effort requested for a turn (`null` = provider default). */
export type ReasoningEffort = "auto" | ReasoningLevel;

/** Canonical level spellings, cheapest to most expensive. Used to sanitize
 * model-reported levels so the header select never offers a value
 * `chat_start` would reject. */
export const REASONING_LEVELS: readonly ReasoningLevel[] = [
  "none",
  "minimal",
  "low",
  "medium",
  "high",
  "xhigh",
  "max",
];

function isReasoningLevel(value: string): value is ReasoningLevel {
  return (REASONING_LEVELS as readonly string[]).includes(value);
}

/** Effort options for the selected model: `auto` first, then exactly that
 * model's reported levels in provider order (empty metadata → `auto` only).
 * Unknown and duplicate levels are dropped. */
export function effortOptionsFor(
  model: string,
  models: readonly ModelInfoDto[],
): ReasoningEffort[] {
  const levels =
    models.find((m) => m.id === model)?.reasoningEfforts.filter(isReasoningLevel) ?? [];
  return ["auto", ...new Set<ReasoningEffort>(levels)];
}

/** Keep a stored effort across a model/provider switch only when the new
 * option list still offers it; anything else resets to `auto`. */
export function keepEffort(
  effort: ReasoningEffort,
  options: readonly ReasoningEffort[],
): ReasoningEffort {
  return options.includes(effort) ? effort : "auto";
}

/** Clear the backend multi-turn history (new chat keeps the context). */
export function newChat(): Promise<void> {
  return invoke<void>("new_chat");
}

export function prepareSession(
  paths: string[],
  provider?: string | null,
  model?: string | null,
  requestId?: string | null,
): Promise<PreparedSession> {
  // `requestId` is the launch epoch the replacement arrived with (2A): the
  // backend rejects a prepare that is already older than the newest launch.
  return invoke<PreparedSession>("prepare_session", {
    paths,
    provider: provider ?? null,
    model: model ?? null,
    requestId: requestId ?? null,
  });
}

/** Atomic local selection replacement; the old snapshot is the precondition. */
export function editContext(
  expectedPaths: string[],
  expectedRevision: string | null,
  paths: string[],
): Promise<PreparedSession> {
  return invoke<PreparedSession>("edit_context", { expectedPaths, expectedRevision, paths });
}

/** Switch-session response: the summary plus an optional backend epoch (2A).
 * Older builds return only the summary; the UI falls back to its token and
 * launch-epoch guard. */
export interface SessionSwitchInfo extends SessionInfo {
  requestId?: string;
}

export function setSessionProvider(
  provider?: string | null,
  model?: string | null,
): Promise<SessionSwitchInfo> {
  return invoke<SessionSwitchInfo>("set_session_provider", {
    provider: provider ?? null,
    model: model ?? null,
  });
}

export interface ChatStartResult {
  omittedMessages: number;
}

export function startChat(
  requestId: string,
  prompt: string,
  provider?: string | null,
  model?: string | null,
  effort?: ReasoningEffort | null,
): Promise<ChatStartResult | undefined> {
  return invoke<ChatStartResult | undefined>("chat_start", {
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

/** List models for a provider: ids with their reasoning-effort levels. */
export function listModels(id: string, refresh: boolean): Promise<ModelInfoDto[]> {
  return invoke<ModelInfoDto[]>("list_models", { id, refresh });
}
