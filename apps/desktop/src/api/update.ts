// Update check/apply backend wrappers. DTOs mirror
// `src-tauri/src/commands/update.rs`; field names are camelCase on the wire.
//
// The GUI never applies an update in-process: `applyUpdate` stages the signed
// GUI archive and spawns the detached helper, then the backend exits so the
// helper can replace the locked images and relaunch the app.

import { invoke } from "@tauri-apps/api/core";

export interface UpdateAvailableDto {
  /** Release version (manifest version, no leading `v`). */
  version: string;
  /** `stable` or `beta`. */
  channel: string;
}

/** Result of one explicit or background check. Never carries a secret. */
export interface UpdateCheckDto {
  current: string;
  available: UpdateAvailableDto | null;
  /** Secret-free failure; null on success (including "up to date"). */
  error: string | null;
}

/** Snapshot for Settings: persisted shared state plus this process's result. */
export interface UpdateStatusDto extends UpdateCheckDto {
  channel: string;
  checking: boolean;
  disabled: boolean;
  /** Unix seconds of the last successful shared check. */
  lastCheckedAt: number | null;
}

export interface UpdateApplyDto {
  started: boolean;
  version: string;
}

/** Explicit check; failures come back in `error`, not as a rejected call. */
export function checkForUpdates(): Promise<UpdateCheckDto> {
  return invoke<UpdateCheckDto>("update_check");
}

/** Read the last known state; never performs a network check. */
export function updateStatus(): Promise<UpdateStatusDto> {
  return invoke<UpdateStatusDto>("update_status");
}

/** Stage the GUI archive and hand off to the helper; the app then exits. */
export function applyUpdate(): Promise<UpdateApplyDto> {
  return invoke<UpdateApplyDto>("update_apply");
}

/** True when a check result carries a newer release. */
export function hasUpdate(check: UpdateCheckDto | null): boolean {
  return check !== null && check.available !== null && check.available.version !== "";
}

/** Human-readable channel label fallback (`stable`/`beta` are wire values). */
export function channelLabel(channel: string): string {
  return channel.trim() === "" ? "stable" : channel;
}
