//! Context selection walking and file classification.

mod budget;
mod content_index;
mod render;
mod safe_file;
mod semantic;
pub use content_index::{ContentIndex, IndexStats, prioritize_content};
pub use semantic::SemanticInput;
mod walk;

pub use budget::{effective_byte_budget, effective_token_budget, estimate_tokens};
pub use render::{
    ContextBundle, ContextFile, ContextFileStatus, SkipReason, assemble, assemble_cancellable,
};
mod relevance;
pub use relevance::prioritize_paths;
pub use walk::{WalkResult, WalkStatus, WalkedFile, walk, walk_cancellable};

/// Cooperative checkpoint. Cancellation is an error, never a partial bundle.
pub(super) fn checkpoint(cancelled: &dyn Fn() -> bool) -> crate::Result<()> {
    if cancelled() {
        Err(crate::WitError::Context(
            "context assembly cancelled".to_string(),
        ))
    } else {
        Ok(())
    }
}
