//! Local path-only ranking, deliberately opt-in and deterministic.

use crate::context::{WalkResult, WalkStatus};
use std::collections::BTreeSet;

/// Prioritize directly selected text files, then filename/path matches to
/// bounded question terms. Never inspect file bodies or change statuses.
/// Stable sorting preserves walk order on ties and keeps all entries.
pub fn prioritize_paths(walk: &mut WalkResult, question: &str) {
    let mut terms = BTreeSet::new();
    for word in question.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if terms.len() == 32 {
            break;
        }
        if word.chars().count() >= 3 && word.len() <= 128 {
            terms.insert(word.to_lowercase());
        }
    }
    let attribution = walk.root_attribution();
    let mut ranks = Vec::with_capacity(walk.files.len());
    for (file, root) in walk.files.drain(..).zip(attribution) {
        let text = file.status == WalkStatus::Text;
        let direct = text && root.is_some_and(|root| root.is_root);
        let path = file.relative.to_lowercase();
        let name = path.rsplit('/').next().unwrap_or(&path);
        let score = if text {
            terms
                .iter()
                .map(|term| {
                    if name.contains(term.as_str()) {
                        2usize
                    } else if path.contains(term.as_str()) {
                        1
                    } else {
                        0
                    }
                })
                .sum()
        } else {
            0
        };
        ranks.push((std::cmp::Reverse((direct, score)), file));
    }
    ranks.sort_by_key(|(rank, _)| *rank);
    walk.files = ranks.into_iter().map(|(_, file)| file).collect();
}
