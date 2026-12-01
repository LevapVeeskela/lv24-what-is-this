//! `chat_pop_turn`: transcript surgery for Retry/Regenerate.
//!
//! The frontend owns the visible transcript; the backend owns the stored
//! multi-turn session. Re-asking the same prompt coherently requires both
//! sides to drop the same tail, which is what this command does.

use tauri::State;

use crate::state::{AppState, pop_last_turn};

/// Drop the tail of the stored multi-turn session so the same prompt can be
/// re-asked. `includeReply = true` (Regenerate) removes the completed
/// assistant reply plus its user prompt; `false` (Retry) removes only a
/// trailing user prompt that never received a reply, so a completed exchange
/// is never touched. Returns `true` when anything was dropped.
#[tauri::command(async)]
pub async fn chat_pop_turn(
    state: State<'_, AppState>,
    include_reply: bool,
) -> Result<bool, String> {
    pop_last_turn(&state, include_reply)
}
