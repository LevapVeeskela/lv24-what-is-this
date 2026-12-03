//! Prompt assembly: selection manifest, file tree and fenced file contents.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{ContextConfig, Result, WalkResult, WalkStatus, WalkedFile, WitError};

use super::budget::{effective_byte_budget, estimate_tokens};
use super::walk::{RootAttribution, SNIFF_LEN, build_secret_matcher, is_symlink, secret_match};

/// Maximum rendered tree size; larger trees are cut with a marker.
const TREE_CAP_BYTES: usize = 4_000;

/// Marker line appended to file contents cut short by the budget.
const TRUNCATED_MARKER_LINE: &str = "... [truncated]\n";

/// Marker line appended when the tree itself exceeds [`TREE_CAP_BYTES`].
const TREE_TRUNCATED_MARKER_LINE: &str = "... [tree truncated]\n";

/// Fence languages keyed by lowercase file extension.
const FENCE_LANGUAGES: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "json", "toml", "md", "py", "go", "c", "h", "cpp", "hpp",
    "css", "html", "yaml", "yml", "sh", "ps1", "sql",
];

/// Assembled prompt plus per-file accounting.
///
/// `text` holds the full prompt (file contents included) and is therefore
/// **never serialized or debug-printed**: [`serde`] skips it on both
/// serialization and deserialization (a deserialized bundle starts with an
/// empty `text`), and the manual [`std::fmt::Debug`] impl reports only
/// `text_len` plus accounting. Use [`ContextBundle::text`] explicitly when
/// the prompt itself is needed.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBundle {
    /// Full prompt text: manifest, tree, then one fenced block per file.
    #[serde(skip)]
    pub text: String,
    /// Per-file accounting in walk (path) order.
    pub files: Vec<ContextFile>,
    /// Rendered tree body (capped, see module docs).
    pub tree: String,
    /// Byte length of [`ContextBundle::text`].
    pub total_bytes: usize,
    /// Conservative token estimate of [`ContextBundle::text`].
    pub estimated_tokens: usize,
    /// True when a file/tree was truncated to fit the budget, or the
    /// `max_files` cap dropped files.
    pub truncated: bool,
}

impl std::fmt::Debug for ContextBundle {
    /// Debug without the prompt: `text` may embed file contents, so only
    /// its length plus accounting metadata is shown.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContextBundle")
            .field("text_len", &self.text.len())
            .field("file_count", &self.files.len())
            .field("files", &self.files)
            .field("total_bytes", &self.total_bytes)
            .field("estimated_tokens", &self.estimated_tokens)
            .field("truncated", &self.truncated)
            .finish()
    }
}

/// Accounting for one walked file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextFile {
    /// `/`-separated displayed path, unique within the bundle. For one root
    /// this is the root-relative path; for several roots it is
    /// `<root label>/<relative>`, so the same relative path from two roots
    /// stays distinguishable.
    pub path: String,
    /// Size in bytes: fresh metadata when the file was read, walk metadata
    /// for skipped files.
    pub bytes: usize,
    /// Raw source bytes of this file present in [`ContextBundle::text`]:
    /// `bytes` for an included file, the kept prefix length for a truncated
    /// one. Counted in source bytes, so it never exceeds
    /// [`ContextFile::bytes`], even for lossily decoded files.
    pub included_bytes: usize,
    /// Inclusion outcome.
    pub status: ContextFileStatus,
}

/// Inclusion outcome of one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextFileStatus {
    /// Fully inlined.
    Included,
    /// Cut at a line boundary with a `... [truncated]` marker.
    Truncated,
    /// Not inlined, with the reason.
    Skipped(SkipReason),
}

/// Why a file was not inlined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// NUL byte in the sniffed prefix.
    Binary,
    /// Larger than `ContextConfig::max_file_bytes`.
    TooLarge,
    /// Matches a secret-name glob.
    Secret,
    /// Matches an `extra_ignore` glob.
    Ignored,
    /// A symlink while `follow_symlinks` is disabled.
    Symlink,
    /// Metadata or content could not be read.
    Unreadable,
    /// Did not fit the effective byte budget.
    Budget,
    /// Beyond `ContextConfig::max_files` (text files, walk order).
    TooManyFiles,
}

/// Assemble the prompt for a walk result.
///
/// Render order is `## Selected` (each root with a display name and type),
/// `## Tree` (nested, sorted, skipped files annotated with
/// ` (skipped: <reason>)`), then `## Files` (one `### <path>
/// (<bytes> bytes)` header plus a fenced block per inlined file). The
/// displayed path is the root-relative path for a single-root selection and
/// `<root label>/<relative>` when several roots are selected, so two roots
/// containing the same relative path stay distinguishable in the headers,
/// the tree and [`ContextFile::path`]. Display names are sanitized: control,
/// bidi/zero-width formatting and line/paragraph-separator characters are
/// escaped as `\u{..}`, so a file name cannot forge a header, tree line or
/// fence.
///
/// The manifest and the tree count towards the
/// [`effective_byte_budget`]; the tree itself is additionally capped at 4,000
/// bytes. The byte budget is derived from `context_window` minus
/// `max_output_tokens` and the 1,024-token reserve, tightened by
/// [`ContextConfig::max_context_tokens`] when set, and capped by
/// `max_total_bytes`. Files are added in walk (path) order while the rendered
/// byte count plus the file stays within the budget; a file that does not fit
/// is truncated at the last newline with a `... [truncated]` marker, and a
/// file that cannot fit even the marker is skipped with
/// [`SkipReason::Budget`]. Before a file is touched, the minimum size of a
/// truncated block (header, fences and marker) is checked against the
/// remaining budget: when it cannot fit, the file is skipped from its walk
/// metadata with no `stat` and no read. Otherwise the file is read at most up
/// to the remaining budget (plus one byte to detect more content), so an
/// exhausted budget never reads the rest of the selection.
///
/// The tree is rendered from the final decisions, so assembly-time
/// [`SkipReason::Budget`], [`SkipReason::TooLarge`] (a file that grew past
/// `max_file_bytes` after the walk) and [`SkipReason::Unreadable`] skips are
/// annotated there as well. The tree is re-rendered whenever an annotation
/// makes it longer; the base used for the final decisions is never smaller
/// than the final tree, so the assembled text stays within the budget. Any
/// assembly-time skip, truncation, `max_files` cap or tree cut sets
/// `truncated`. File sizes are checked from metadata before reading. Fences
/// are one character longer than the longest run in the body, capped at
/// [`MAX_FENCE_WIDTH`]: longer backtick runs switch to tildes, and a body
/// where both runs exceed the bound is cut before the over-bound run so the
/// fence cannot be spoofed. A zero budget still renders the tree but no file
/// contents.
///
/// Returns [`WitError::NoUsableContext`] when nothing in the selection is
/// usable and no selected directory contributed a listed entry. In
/// particular an empty (or fully pruned) directory, a directory plus an
/// only-skipped directly selected file, and a non-followed symlink to a
/// directory all fail instead of producing an empty prompt. A directory that
/// listed its own entries — even skipped ones — still yields a tree, and a
/// [`SkipReason::TooManyFiles`] cap skip proves there was content.
pub fn assemble(
    walk: &WalkResult,
    cfg: &ContextConfig,
    context_window: Option<u32>,
    max_output_tokens: u32,
) -> Result<ContextBundle> {
    assemble_cancellable(walk, cfg, context_window, max_output_tokens, &|| false)
}

/// Assemble the exact same bundle as assemble, with cancellation checkpoints
/// before reading files, between accounting decisions and before return.
pub fn assemble_cancellable(
    walk: &WalkResult,
    cfg: &ContextConfig,
    context_window: Option<u32>,
    max_output_tokens: u32,
    cancelled: &dyn Fn() -> bool,
) -> Result<ContextBundle> {
    super::checkpoint(cancelled)?;
    let budget = effective_byte_budget(cfg, context_window, max_output_tokens);
    let root_names = root_display_names(&walk.roots);
    let attribution = walk.root_attribution();
    let paths = display_paths(&walk.files, &root_names, &attribution);

    // Pre-pass: only WalkStatus::Text files count toward max_files, in walk
    // order. Over-cap files are decided here so the tree can already
    // annotate them.
    let mut text_seen = 0usize;
    let mut over_cap = vec![false; walk.files.len()];
    for (index, file) in walk.files.iter().enumerate() {
        super::checkpoint(cancelled)?;
        if file.status == WalkStatus::Text {
            if text_seen >= cfg.max_files {
                over_cap[index] = true;
            } else {
                text_seen += 1;
            }
        }
    }

    let manifest = render_manifest(&walk.roots, &root_names);

    // One I/O pass. Immutable outcomes (walk skips, the max_files cap and
    // assembly-time TooLarge/Unreadable) are decided once; text candidates
    // are read here, bounded by the budget remaining at this point. The tree
    // is provisional (walk reasons only); the final tree below only grows,
    // so these reads are never larger than the final budget would allow.
    let provisional_reasons: Vec<Option<SkipReason>> = walk
        .files
        .iter()
        .zip(&over_cap)
        .map(|(file, over_cap)| {
            if *over_cap {
                Some(SkipReason::TooManyFiles)
            } else {
                skip_reason_of(file.status)
            }
        })
        .collect();
    let tree_layout = TreeLayout::new(&walk.files, &paths);
    let (provisional_tree, _) = tree_layout.render(&provisional_reasons);
    let provisional_base = layout_base(&manifest, &provisional_tree);
    let mut used = provisional_base;
    let mut outcomes: Vec<Outcome> = Vec::with_capacity(walk.files.len());
    let mut cap_truncated = false;
    let secrets = cfg
        .skip_secret_files
        .then(build_secret_matcher)
        .transpose()?;

    for (index, walked) in walk.files.iter().enumerate() {
        super::checkpoint(cancelled)?;
        if over_cap[index] {
            outcomes.push(Outcome::WalkSkip(SkipReason::TooManyFiles));
            cap_truncated = true;
            continue;
        }
        if let Some(reason) = skip_reason_of(walked.status) {
            outcomes.push(Outcome::WalkSkip(reason));
            continue;
        }
        let display = paths[index].as_str();
        // Real minimum overhead of a truncated block: header, two 3-character
        // fences and the marker. If it cannot fit, skip from walk metadata
        // without a stat or a read.
        let overhead = min_truncated_overhead(
            display,
            walked.bytes as usize,
            fence_language(&walked.relative),
        );
        let remaining = budget.saturating_sub(used);
        if remaining < overhead {
            outcomes.push(Outcome::AssemblySkip {
                reason: SkipReason::Budget,
                bytes: None,
            });
            continue;
        }
        // A previously classified text file can change before assembly.
        // Recheck the privacy policy before opening it (including followed
        // links that now point into a secret-named path).
        let reason = if !cfg.follow_symlinks && is_symlink(&walked.absolute) {
            Some(SkipReason::Symlink)
        } else if secrets
            .as_ref()
            .is_some_and(|matcher| secret_match(&walked.absolute, &walked.relative, matcher))
        {
            Some(SkipReason::Secret)
        } else {
            None
        };
        if let Some(reason) = reason {
            outcomes.push(Outcome::AssemblySkip {
                reason,
                bytes: None,
            });
            continue;
        }
        // Check the size from metadata before reading; the read itself is
        // bounded, so an over-cap file never lands in memory in full even if
        // it grew after the walk.
        let metadata = match std::fs::metadata(&walked.absolute) {
            Ok(metadata) if metadata.is_file() => metadata,
            // The file vanished, became unreadable or was replaced by a
            // special file after the walk. Never intentionally open a FIFO.
            _ => {
                outcomes.push(Outcome::AssemblySkip {
                    reason: SkipReason::Unreadable,
                    bytes: None,
                });
                continue;
            }
        };
        if metadata.len() > cfg.max_file_bytes as u64 {
            outcomes.push(Outcome::AssemblySkip {
                reason: SkipReason::TooLarge,
                bytes: Some(usize::try_from(metadata.len()).unwrap_or(usize::MAX)),
            });
            continue;
        }
        // Read only what the budget can still hold; the extra byte tells a
        // capped read from a complete one (and an over-cap file from a
        // readable one).
        let limit = cfg.max_file_bytes.min(remaining);
        super::checkpoint(cancelled)?;
        let raw = match read_bounded(&walked.absolute, limit, cfg.follow_symlinks) {
            Ok(raw) => raw,
            Err(_) => {
                outcomes.push(Outcome::AssemblySkip {
                    reason: SkipReason::Unreadable,
                    bytes: None,
                });
                continue;
            }
        };
        super::checkpoint(cancelled)?;
        if raw.len() > cfg.max_file_bytes {
            outcomes.push(Outcome::AssemblySkip {
                reason: SkipReason::TooLarge,
                bytes: Some(raw.len()),
            });
            continue;
        }
        if raw.iter().take(SNIFF_LEN).any(|byte| *byte == 0) {
            outcomes.push(Outcome::AssemblySkip {
                reason: SkipReason::Binary,
                bytes: Some(usize::try_from(metadata.len()).unwrap_or(usize::MAX)),
            });
            continue;
        }
        let complete = raw.len() <= limit;
        // A complete read is the whole file, so its size is what we read. A
        // capped read keeps the metadata size for the header and the skip
        // accounting.
        let bytes = if complete {
            raw.len()
        } else {
            usize::try_from(metadata.len())
                .unwrap_or(usize::MAX)
                .max(raw.len())
        };
        let candidate = Candidate::new(display, &walked.relative, bytes, raw, complete);
        let decision = fit(&candidate, budget.saturating_sub(used));
        if matches!(decision, Decision::Included | Decision::Truncated(_)) {
            used += decision_len(&candidate, decision);
            outcomes.push(Outcome::Text(candidate));
        } else {
            // Content that cannot be cut at a line boundary is dropped right
            // away: keeping it would let pathological input (no newlines)
            // accumulate one budget-sized buffer per file.
            outcomes.push(Outcome::AssemblySkip {
                reason: SkipReason::Budget,
                bytes: None,
            });
        }
    }

    // Fixed point over the final tree. An assembly-time skip adds a `## Tree`
    // annotation, which makes the tree longer and can only tighten the
    // budget. The base is a high-water mark, so it never shrinks: the final
    // decisions are always taken against a base at least as large as the
    // final tree, and the assembled text stays within the budget even if the
    // last tree happens to be shorter. The tree length is capped, so the
    // loop runs a handful of times at most.
    let mut base = provisional_base;
    let mut passes = 0usize;
    let (decisions, tree_body, tree_truncated) = loop {
        passes += 1;
        let mut used = base;
        let mut decisions = Vec::with_capacity(outcomes.len());
        for outcome in &outcomes {
            super::checkpoint(cancelled)?;
            let decision = match outcome {
                Outcome::WalkSkip(reason) => Decision::WalkSkip(*reason),
                Outcome::AssemblySkip { reason, .. } => Decision::AssemblySkip(*reason),
                Outcome::Text(candidate) => {
                    let decision = fit(candidate, budget.saturating_sub(used));
                    used += decision_len(candidate, decision);
                    decision
                }
            };
            decisions.push(decision);
        }
        let reasons: Vec<Option<SkipReason>> = decisions
            .iter()
            .map(|decision| match decision {
                Decision::WalkSkip(reason) | Decision::AssemblySkip(reason) => Some(*reason),
                Decision::Included | Decision::Truncated(_) => None,
            })
            .collect();
        let (tree, cut) = tree_layout.render(&reasons);
        let next_base = layout_base(&manifest, &tree);
        if next_base <= base || passes > MAX_ASSEMBLY_PASSES {
            break (decisions, tree, cut);
        }
        base = next_base;
    };

    let mut text = String::new();
    text.push_str(&manifest);
    text.push('\n');
    text.push_str("## Tree\n");
    text.push_str(&tree_body);
    text.push('\n');
    text.push_str("## Files\n");

    let mut files = Vec::with_capacity(walk.files.len());
    for (index, walked) in walk.files.iter().enumerate() {
        super::checkpoint(cancelled)?;
        let display = paths[index].as_str();
        let (status, bytes, included_bytes) = match (&outcomes[index], decisions[index]) {
            (Outcome::Text(candidate), Decision::Included) => {
                let body = candidate.body();
                text.push_str(&candidate.header);
                text.push_str(&candidate.open);
                text.push_str(body);
                if !body.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&candidate.close);
                (
                    ContextFileStatus::Included,
                    candidate.bytes,
                    candidate.bytes,
                )
            }
            (Outcome::Text(candidate), Decision::Truncated(kept)) => {
                text.push_str(&candidate.header);
                text.push_str(&candidate.open);
                text.push_str(&candidate.lossy[..kept]);
                text.push_str(TRUNCATED_MARKER_LINE);
                text.push_str(&candidate.close);
                (
                    ContextFileStatus::Truncated,
                    candidate.bytes,
                    lossy_prefix_raw_len(&candidate.raw, kept).min(candidate.bytes),
                )
            }
            (_, Decision::WalkSkip(reason) | Decision::AssemblySkip(reason)) => (
                ContextFileStatus::Skipped(reason),
                outcome_bytes(&outcomes[index], walked.bytes),
                0,
            ),
            // Included/Truncated only come from `Outcome::Text`.
            _ => unreachable!("text decisions only pair with text outcomes"),
        };
        files.push(ContextFile {
            path: display.to_string(),
            bytes,
            included_bytes,
            status,
        });
    }

    // A directory contributes context by listing entries; a directly selected
    // file only does so by being inlined. This rejects an empty directory, a
    // fully pruned directory, a directory plus an only-skipped file and a
    // non-followed symlink-to-directory root without rejecting a directory
    // whose listed files are all skipped (spec §9 says a too-large selection
    // succeeds with a warning).
    let dir_listed = attribution.iter().any(|attribution| match attribution {
        Some(attribution) => !attribution.is_root,
        None => true,
    });
    let has_usable = files.iter().any(|file| match file.status {
        ContextFileStatus::Included
        | ContextFileStatus::Truncated
        | ContextFileStatus::Skipped(SkipReason::TooManyFiles) => true,
        ContextFileStatus::Skipped(_) => false,
    });
    if !(has_usable || dir_listed) {
        return Err(WitError::NoUsableContext);
    }

    let truncated = tree_truncated
        || cap_truncated
        || decisions.iter().any(|decision| match decision {
            Decision::Truncated(_) | Decision::AssemblySkip(_) => true,
            Decision::Included | Decision::WalkSkip(_) => false,
        });
    let total_bytes = text.len();
    super::checkpoint(cancelled)?;
    Ok(ContextBundle {
        text,
        files,
        tree: tree_body,
        total_bytes,
        estimated_tokens: estimate_tokens(total_bytes),
        truncated,
    })
}

/// `- <name> (file|directory)` lines under a `## Selected` header. Names
/// are the root labels from [`root_display_names`], never absolute paths.
/// `WalkResult.roots` stays absolute internally.
fn render_manifest(roots: &[PathBuf], names: &[String]) -> String {
    let mut out = String::from("## Selected\n");
    for (root, name) in roots.iter().zip(names) {
        let kind = if std::fs::metadata(root).is_ok_and(|meta| meta.is_dir()) {
            "directory"
        } else {
            "file"
        };
        out.push_str(&format!("- {name} ({kind})\n"));
    }
    out
}

/// Display path for every file, parallel to [`WalkResult::files`].
///
/// A single-root selection keeps the root-relative path. A multi-root
/// selection prefixes each path with the root's short label so the same
/// relative path from two roots stays distinguishable; a directly selected
/// file uses its label alone. Paths are sanitized (see [`sanitize_name`])
/// before uniqueness, and residual duplicates get a ` (2)`, ` (3)` suffix so
/// [`ContextFile::path`] is always unique.
fn display_paths(
    files: &[WalkedFile],
    names: &[String],
    attribution: &[Option<RootAttribution>],
) -> Vec<String> {
    let multi_root = names.len() > 1;
    let candidates: Vec<String> = files
        .iter()
        .zip(attribution)
        .map(|(file, attribution)| {
            let relative = sanitize_name(&file.relative);
            if !multi_root {
                return relative;
            }
            match attribution {
                Some(RootAttribution {
                    root,
                    is_root: true,
                }) => names[*root].clone(),
                Some(RootAttribution {
                    root,
                    is_root: false,
                }) => format!("{}/{}", names[*root], relative),
                None => relative,
            }
        })
        .collect();
    unique_paths(&candidates)
}

/// Append ` (2)`, ` (3)` to repeated paths so every path is unique.
fn unique_paths(paths: &[String]) -> Vec<String> {
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut suffix: BTreeMap<&str, usize> = BTreeMap::new();
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        if !used.contains(path) {
            used.insert(path.clone());
            out.push(path.clone());
            continue;
        }
        let next = suffix.entry(path.as_str()).or_insert(1);
        loop {
            *next += 1;
            let candidate = format!("{path} ({})", *next);
            if used.insert(candidate.clone()) {
                out.push(candidate);
                break;
            }
        }
    }
    out
}

/// Display names for selection roots: the basename, qualified with the
/// parent directory name when basenames collide.
fn root_display_names(roots: &[PathBuf]) -> Vec<String> {
    fn base_name(path: &Path) -> String {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "(root)".to_string())
    }
    fn parent_name(path: &Path) -> Option<String> {
        path.parent()?
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
    }

    let bases: Vec<String> = roots.iter().map(|root| base_name(root)).collect();
    let mut base_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for base in &bases {
        *base_counts.entry(base.as_str()).or_default() += 1;
    }
    let names: Vec<String> = bases
        .iter()
        .enumerate()
        .map(|(index, base)| {
            let duplicated = base_counts.get(base.as_str()).copied().unwrap_or(0) > 1;
            if duplicated {
                match parent_name(&roots[index]) {
                    Some(parent) => format!("{parent}/{base}"),
                    None => base.clone(),
                }
            } else {
                base.clone()
            }
        })
        .collect();
    // Residual collisions (identical parent names) get an index suffix. The
    // suffix is membership-checked, so a literal `team/p (2)` root cannot
    // collide with a generated `team/p (2)` label.
    let sanitized: Vec<String> = names.iter().map(|name| sanitize_name(name)).collect();
    unique_paths(&sanitized)
}

/// The immutable sorted tree topology is built once, then reused for the
/// provisional and final accounting passes. A capped render never builds
/// strings for entries beyond the first 4,000 bytes.
#[derive(Default)]
struct TreeLayout<'a> {
    children: BTreeMap<&'a str, TreeEntry<'a>>,
}

#[derive(Default)]
struct TreeEntry<'a> {
    // A display path can be both a directory prefix and a file (for example
    // colliding root labels). Preserve the old dir-before-file ordering.
    directory: Option<Box<TreeLayout<'a>>>,
    file: Option<usize>,
}

impl<'a> TreeLayout<'a> {
    fn new(files: &'a [WalkedFile], paths: &'a [String]) -> Self {
        let mut root = Self::default();
        for (index, file) in files.iter().enumerate() {
            let display = paths
                .get(index)
                .map_or(file.relative.as_str(), String::as_str);
            let mut node = &mut root;
            let mut parts = display.split('/').peekable();
            while let Some(part) = parts.next() {
                let entry = node.children.entry(part).or_default();
                if parts.peek().is_some() {
                    node = entry.directory.get_or_insert_with(Box::default);
                } else {
                    entry.file = Some(index);
                    break;
                }
            }
        }
        root
    }

    fn render(&self, reasons: &[Option<SkipReason>]) -> (String, bool) {
        let mut body = String::with_capacity(TREE_CAP_BYTES);
        let complete = self.render_into(0, reasons, &mut body);
        if !complete {
            body.push_str(TREE_TRUNCATED_MARKER_LINE);
        }
        (body, !complete)
    }

    fn render_into(&self, depth: usize, reasons: &[Option<SkipReason>], body: &mut String) -> bool {
        for (name, entry) in &self.children {
            if let Some(directory) = &entry.directory
                && (!append_tree_line(body, depth, name, true, None)
                    || !directory.render_into(depth + 1, reasons, body))
            {
                return false;
            }
            if let Some(index) = entry.file
                && !append_tree_line(
                    body,
                    depth,
                    name,
                    false,
                    reasons.get(index).copied().flatten(),
                )
            {
                return false;
            }
        }
        true
    }
}

/// Append one entire line only if it fits. No partial UTF-8 or path line can
/// survive the tree cap; the caller appends exactly one truncation marker.
fn append_tree_line(
    body: &mut String,
    depth: usize,
    name: &str,
    directory: bool,
    reason: Option<SkipReason>,
) -> bool {
    let suffix_len = if directory {
        1
    } else {
        reason.map_or(0, |reason| " (skipped: )".len() + reason.as_str().len())
    };
    let line_len = depth
        .saturating_mul(2)
        .saturating_add(name.len())
        .saturating_add(suffix_len)
        .saturating_add(1);
    if line_len > TREE_CAP_BYTES.saturating_sub(body.len()) {
        return false;
    }
    for _ in 0..depth {
        body.push_str("  ");
    }
    body.push_str(name);
    if directory {
        body.push('/');
    } else if let Some(reason) = reason {
        body.push_str(" (skipped: ");
        body.push_str(reason.as_str());
        body.push(')');
    }
    body.push('\n');
    true
}

/// Maximum fence width in characters. A longer run switches the fence
/// character or cuts the body (see [`fence_for`]).
const MAX_FENCE_WIDTH: usize = 256;

/// Defensive bound for the decision/tree fixed-point loop. The tree can only
/// grow between passes and is bounded by its cap, so the real loop runs a
/// handful of times.
const MAX_ASSEMBLY_PASSES: usize = TREE_CAP_BYTES + 64;

/// Immutable I/O outcome of one walked file.
enum Outcome {
    /// Skipped by the walk classification or the `max_files` cap.
    WalkSkip(SkipReason),
    /// Skipped during assembly: budget exhaustion, a size grown past the cap
    /// or a failed read. `bytes` is the measured size when one was known.
    AssemblySkip {
        reason: SkipReason,
        bytes: Option<usize>,
    },
    /// A readable text file whose content is kept for fitting.
    Text(Candidate),
}

/// Read content and framing for one text file.
struct Candidate {
    /// Full file size: the read length for a complete read,
    /// `max(metadata, read length)` for a budget-capped one.
    bytes: usize,
    /// Bytes read (bounded by `max_file_bytes` and the remaining budget).
    raw: Vec<u8>,
    /// Lossy decode of `raw`.
    lossy: String,
    /// True when `raw` is the whole file.
    complete: bool,
    /// `### ...` header including the trailing newline.
    header: String,
    /// Opening fence line (with the extension language).
    open: String,
    /// Closing fence line.
    close: String,
    /// `lossy[..body_len]` is the body to inline (cut for fence safety).
    body_len: usize,
    /// The body was cut because both fence characters ran past the bound.
    fence_cut: bool,
}

impl Candidate {
    fn new(display: &str, relative: &str, bytes: usize, raw: Vec<u8>, complete: bool) -> Self {
        let lossy_flag = std::str::from_utf8(&raw).is_err();
        let lossy = String::from_utf8_lossy(&raw).into_owned();
        let language = fence_language(relative);
        let mut fence = fence_for(&lossy);
        let mut body_len = lossy.len();
        let fence_cut = fence.cut;
        if fence_cut {
            body_len = safe_prefix(&lossy, fence.ch, fence.width);
            fence = fence_for(&lossy[..body_len]);
        }
        Self {
            bytes,
            raw,
            lossy,
            complete,
            header: header_for(display, bytes, lossy_flag),
            open: fence_line(fence.ch, fence.width, language),
            close: fence_line(fence.ch, fence.width, ""),
            body_len,
            fence_cut,
        }
    }

    fn body(&self) -> &str {
        &self.lossy[..self.body_len]
    }
}

/// Opening (`language` non-empty) or closing fence line.
fn fence_line(ch: char, width: usize, language: &str) -> String {
    let run = ch.to_string().repeat(width);
    if language.is_empty() {
        format!("{run}\n")
    } else {
        format!("{run}{language}\n")
    }
}

/// `### <display> (<bytes> bytes[, encoding: lossy])` header.
fn header_for(display: &str, bytes: usize, lossy: bool) -> String {
    let mut header = format!("### {display} ({bytes} bytes");
    if lossy {
        header.push_str(", encoding: lossy");
    }
    header.push_str(")\n");
    header
}

/// Per-file inclusion decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decision {
    WalkSkip(SkipReason),
    AssemblySkip(SkipReason),
    Included,
    /// Cut at a line boundary; the value is the kept lossy byte length.
    Truncated(usize),
}

/// Decide inclusion of `candidate` with `remaining` bytes left.
fn fit(candidate: &Candidate, remaining: usize) -> Decision {
    let body = candidate.body();
    let content_len = body.len() + usize::from(!body.ends_with('\n'));
    let full_len =
        candidate.header.len() + candidate.open.len() + content_len + candidate.close.len();
    if candidate.complete && !candidate.fence_cut && full_len <= remaining {
        return Decision::Included;
    }
    let overhead = candidate.header.len()
        + candidate.open.len()
        + TRUNCATED_MARKER_LINE.len()
        + candidate.close.len();
    if remaining < overhead {
        return Decision::AssemblySkip(SkipReason::Budget);
    }
    let kept = truncate_at_line(body, remaining - overhead).len();
    if kept == 0 && !candidate.fence_cut {
        return Decision::AssemblySkip(SkipReason::Budget);
    }
    Decision::Truncated(kept)
}

/// Bytes a decision adds to the assembled text.
fn decision_len(candidate: &Candidate, decision: Decision) -> usize {
    match decision {
        Decision::Included => {
            let body = candidate.body();
            candidate.header.len()
                + candidate.open.len()
                + body.len()
                + usize::from(!body.ends_with('\n'))
                + candidate.close.len()
        }
        Decision::Truncated(kept) => {
            candidate.header.len()
                + candidate.open.len()
                + kept
                + TRUNCATED_MARKER_LINE.len()
                + candidate.close.len()
        }
        Decision::WalkSkip(_) | Decision::AssemblySkip(_) => 0,
    }
}

/// Base size of the manifest, tree and `## Files` header for a tree body.
fn layout_base(manifest: &str, tree: &str) -> usize {
    manifest.len() + 1 + "## Tree\n".len() + tree.len() + 1 + "## Files\n".len()
}

/// Bytes to report for a skipped file: the measured size when assembly
/// measured one, walk metadata otherwise.
fn outcome_bytes(outcome: &Outcome, walk_bytes: u64) -> usize {
    match outcome {
        Outcome::AssemblySkip {
            bytes: Some(bytes), ..
        } => *bytes,
        _ => walk_bytes as usize,
    }
}

/// Smallest possible truncated block for a file of `bytes` bytes: header,
/// two 3-character fences and the marker.
fn min_truncated_overhead(display: &str, bytes: usize, language: &str) -> usize {
    let header = header_for(display, bytes, false);
    header.len() + 3 + language.len() + 1 + TRUNCATED_MARKER_LINE.len() + 3 + 1
}

/// Longest prefix of `body` with no run of `needle` of `width` or more,
/// ending at a line boundary (the newline is kept). `0` when the first line
/// already contains such a run.
fn safe_prefix(body: &str, needle: char, width: usize) -> usize {
    let mut run_start = 0usize;
    let mut run = 0usize;
    for (index, ch) in body.char_indices() {
        if ch == needle {
            if run == 0 {
                run_start = index;
            }
            run += 1;
            if run >= width {
                return body[..run_start]
                    .rfind('\n')
                    .map_or(0, |newline| newline + 1);
            }
        } else {
            run = 0;
        }
    }
    body.len()
}

/// Fence decision for a body.
///
/// Backticks are preferred: one more character than the longest backtick run,
/// at least three. When that needs more than [`MAX_FENCE_WIDTH`] the fence
/// switches to tildes if the tilde run fits. When both characters exceed the
/// bound, a maximum-width fence of the shorter-running character is used and
/// the body is cut before the first over-bound run of that character
/// ([`safe_prefix`]), so the fence still cannot be closed early. The width
/// never exceeds [`MAX_FENCE_WIDTH`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fence {
    ch: char,
    width: usize,
    /// The body must be cut before the first run of `ch` of `width` or more.
    cut: bool,
}

fn fence_for(body: &str) -> Fence {
    let backtick = longest_run(body, '`').saturating_add(1).max(3);
    if backtick <= MAX_FENCE_WIDTH {
        return Fence {
            ch: '`',
            width: backtick,
            cut: false,
        };
    }
    let tilde = longest_run(body, '~').saturating_add(1).max(3);
    if tilde <= MAX_FENCE_WIDTH {
        return Fence {
            ch: '~',
            width: tilde,
            cut: false,
        };
    }
    Fence {
        ch: if backtick <= tilde { '`' } else { '~' },
        width: MAX_FENCE_WIDTH,
        cut: true,
    }
}

/// Longest run of `needle` characters in `body`.
fn longest_run(body: &str, needle: char) -> usize {
    let mut longest = 0usize;
    let mut run = 0usize;
    for ch in body.chars() {
        if ch == needle {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    longest
}

/// Longest prefix of `content` within `allowance` bytes that ends at a line
/// boundary (the newline is kept). Empty when no newline fits.
fn truncate_at_line(content: &str, allowance: usize) -> &str {
    if content.len() <= allowance {
        return content;
    }
    let mut cut = allowance.min(content.len());
    while !content.is_char_boundary(cut) {
        cut -= 1;
    }
    match content[..cut].rfind('\n') {
        Some(index) => &content[..index + 1],
        None => "",
    }
}

/// Fence language for a relative path: the lowercase extension when it is a
/// known language, else an empty fence.
fn fence_language(relative: &str) -> &str {
    let ext = Path::new(relative)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    FENCE_LANGUAGES
        .iter()
        .find(|language| **language == ext)
        .copied()
        .unwrap_or("")
}

/// Read at most `cap + 1` bytes from `path`.
///
/// The extra byte is what lets the caller detect an over-cap file or more
/// content without ever holding more than one byte above the cap in memory.
fn read_bounded(path: &Path, cap: usize, follow: bool) -> std::io::Result<Vec<u8>> {
    let file = super::safe_file::open_regular(path, follow)?;
    let mut bytes = Vec::new();
    file.take(cap.saturating_add(1) as u64)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Raw byte length of the prefix of `raw` that lossily decodes to the first
/// `kept_len` bytes of [`String::from_utf8_lossy`].
///
/// This is what keeps `ContextFile::included_bytes` in source bytes: a
/// replacement character is three bytes in the lossy text but stands for one
/// or more raw bytes.
fn lossy_prefix_raw_len(raw: &[u8], kept_len: usize) -> usize {
    let mut emitted = 0usize;
    let mut pos = 0usize;
    while pos < raw.len() && emitted < kept_len {
        match std::str::from_utf8(&raw[pos..]) {
            Ok(valid) => return pos + (kept_len - emitted).min(valid.len()),
            Err(err) => {
                let valid = err.valid_up_to();
                if emitted + valid >= kept_len {
                    return pos + (kept_len - emitted);
                }
                emitted += valid;
                pos += valid;
                let invalid = err.error_len().unwrap_or(raw.len() - pos);
                pos = pos.saturating_add(invalid).min(raw.len());
                emitted += '\u{FFFD}'.len_utf8();
            }
        }
    }
    pos
}

/// Escape characters that could break the prompt framing: C0/C1 controls
/// (newline, tab, carriage return, NEL), bidi and zero-width formatting
/// characters (Cf), and the line/paragraph separators U+2028/U+2029 (Zl/Zp).
/// The escape is an ASCII `\u{..}`, so a name can never start a new line, a
/// `### ` header or a fence.
fn sanitize_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if is_display_unsafe(ch) {
            out.push_str(&format!("\\u{{{:x}}}", ch as u32));
        } else {
            out.push(ch);
        }
    }
    out
}

/// True for characters that must not appear verbatim in the prompt framing.
fn is_display_unsafe(ch: char) -> bool {
    matches!(ch,
        '\u{0}'..='\u{1f}'
        | '\u{7f}'..='\u{9f}'
        | '\u{2028}'
        | '\u{2029}'
        | '\u{ad}'
        | '\u{600}'..='\u{605}'
        | '\u{61c}'
        | '\u{6dd}'
        | '\u{70f}'
        | '\u{890}'..='\u{891}'
        | '\u{8e2}'
        | '\u{180e}'
        | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{206f}'
        | '\u{feff}'
        | '\u{fff9}'..='\u{fffb}'
        | '\u{110bd}'
        | '\u{110cd}'
        | '\u{13430}'..='\u{1343f}'
        | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0001}'
        | '\u{e0020}'..='\u{e007f}'
    )
}

impl SkipReason {
    /// Snake_case name used in tree annotations; matches the serde JSON
    /// name. Public so later tasks (chat/MCP preview) can reuse it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Binary => "binary",
            Self::TooLarge => "too_large",
            Self::Secret => "secret",
            Self::Ignored => "ignored",
            Self::Symlink => "symlink",
            Self::Unreadable => "unreadable",
            Self::Budget => "budget",
            Self::TooManyFiles => "too_many_files",
        }
    }
}

/// Map a walk classification to its skip reason (`Text` has none).
fn skip_reason_of(status: WalkStatus) -> Option<SkipReason> {
    match status {
        WalkStatus::Text => None,
        WalkStatus::Binary => Some(SkipReason::Binary),
        WalkStatus::TooLarge => Some(SkipReason::TooLarge),
        WalkStatus::Secret => Some(SkipReason::Secret),
        WalkStatus::Ignored => Some(SkipReason::Ignored),
        WalkStatus::Symlink => Some(SkipReason::Symlink),
        WalkStatus::Unreadable => Some(SkipReason::Unreadable),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;
    use crate::walk;

    fn write_file(dir: &tempfile::TempDir, name: &str, contents: &[u8]) -> PathBuf {
        let path = dir.path().join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, contents).unwrap();
        path
    }

    fn assemble_defaults(walked: &WalkResult, cfg: &ContextConfig) -> ContextBundle {
        assemble(walked, cfg, None, 4_096).unwrap()
    }

    #[test]
    fn text_files_are_inlined_with_headers_and_tree() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir, "a.txt", b"hello world\n");
        let cfg = ContextConfig::default();
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        let bundle = assemble_defaults(&walked, &cfg);
        assert!(bundle.text.contains("## Tree"), "text:\n{}", bundle.text);
        assert!(bundle.text.contains("a.txt"));
        assert!(bundle.text.contains("### a.txt"));
        assert!(bundle.text.contains("hello world"));
        assert!(bundle.estimated_tokens > 0);
        assert_eq!(bundle.total_bytes, bundle.text.len());
        let entry = bundle.files.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!(entry.status, ContextFileStatus::Included);
    }

    #[test]
    fn binary_and_secret_files_are_listed_but_not_inlined() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir, "bin.dat", &[0x89, 0x00, 0x01, 0x02]);
        write_file(&dir, ".env", b"SECRET=topsecret-value\n");
        write_file(&dir, "ok.txt", b"fine\n");
        let cfg = ContextConfig::default();
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        let bundle = assemble_defaults(&walked, &cfg);
        assert!(
            bundle.text.contains("bin.dat (skipped: binary)"),
            "text:\n{}",
            bundle.text
        );
        assert!(
            bundle.text.contains(".env (skipped: secret)"),
            "text:\n{}",
            bundle.text
        );
        assert!(!bundle.text.contains("topsecret-value"));
        assert!(bundle.text.contains("### ok.txt"));
        let bin = bundle.files.iter().find(|f| f.path == "bin.dat").unwrap();
        assert_eq!(bin.status, ContextFileStatus::Skipped(SkipReason::Binary));
        let env = bundle.files.iter().find(|f| f.path == ".env").unwrap();
        assert_eq!(env.status, ContextFileStatus::Skipped(SkipReason::Secret));
    }

    #[test]
    fn large_text_is_truncated_at_a_line_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let mut big = String::new();
        for i in 0..1_000 {
            big.push_str(&format!("line {i:04}\n"));
        }
        write_file(&dir, "big.txt", big.as_bytes());
        let cfg = ContextConfig {
            max_total_bytes: 500,
            ..ContextConfig::default()
        };
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
        let entry = bundle.files.iter().find(|f| f.path == "big.txt").unwrap();
        assert_eq!(entry.status, ContextFileStatus::Truncated);
        assert!(bundle.truncated);
        assert!(bundle.text.contains("... [truncated]"));
        let marker = bundle.text.find("... [truncated]").unwrap();
        assert!(
            bundle.text[..marker].ends_with('\n'),
            "truncation must end at a line boundary"
        );
    }

    #[test]
    fn user_token_cap_tightens_the_assembly_budget() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir, "a.txt", b"hello world\n");
        let cfg = ContextConfig::default();
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();

        // Without a user cap the small file is inlined (byte cap only).
        let uncapped = assemble(&walked, &cfg, None, 4_096).unwrap();
        let entry = uncapped.files.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!(entry.status, ContextFileStatus::Included);

        // A one-token cap leaves three bytes: not even the framing fits, so
        // the file is budget-skipped and no content reaches the prompt.
        let capped_cfg = ContextConfig {
            max_context_tokens: Some(1),
            ..ContextConfig::default()
        };
        let capped = assemble(&walked, &capped_cfg, None, 4_096).unwrap();
        let entry = capped.files.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!(entry.status, ContextFileStatus::Skipped(SkipReason::Budget));
        assert!(!capped.text.contains("hello world"));
        // The tree is still rendered.
        assert!(capped.text.contains("## Tree"));
    }

    #[test]
    fn selection_of_only_skipped_files_is_no_usable_context() {
        let dir = tempfile::tempdir().unwrap();
        let env = write_file(&dir, ".env", b"SECRET=1\n");
        let cfg = ContextConfig::default();
        let walked = walk(std::slice::from_ref(&env), &cfg).unwrap();
        let err = assemble(&walked, &cfg, None, 4_096).unwrap_err();
        assert!(
            matches!(err, WitError::NoUsableContext),
            "expected NoUsableContext, got {err:?}"
        );
    }

    #[test]
    fn folder_with_only_secret_files_is_still_usable() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir, "sub/.env", b"SECRET=1\n");
        let cfg = ContextConfig::default();
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        let bundle = assemble_defaults(&walked, &cfg);
        assert!(
            bundle.tree.contains(".env (skipped: secret)"),
            "tree:\n{}",
            bundle.tree
        );
    }

    #[test]
    fn duplicate_relative_paths_keep_their_own_skip_annotations() {
        let dir = tempfile::tempdir().unwrap();
        let proj_a = dir.path().join("projA");
        let proj_b = dir.path().join("projB");
        fs::create_dir_all(&proj_a).unwrap();
        fs::create_dir_all(&proj_b).unwrap();
        let file_a = proj_a.join("README.md");
        let file_b = proj_b.join("README.md");
        fs::write(&file_a, b"project A readme\n").unwrap();
        fs::write(&file_b, b"SECRET=topsecret\n").unwrap();
        let cfg = ContextConfig::default();
        // Same relative name from two roots, different statuses.
        let walked = WalkResult {
            roots: vec![file_a.clone(), file_b.clone()],
            files: vec![
                WalkedFile {
                    absolute: file_a,
                    relative: "README.md".to_string(),
                    bytes: 17,
                    status: WalkStatus::Text,
                },
                WalkedFile {
                    absolute: file_b,
                    relative: "README.md".to_string(),
                    bytes: 16,
                    status: WalkStatus::Secret,
                },
            ],
        };
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
        // The two directly selected files get distinct root labels.
        assert_eq!(bundle.files[0].path, "projA/README.md");
        assert_eq!(bundle.files[1].path, "projB/README.md");
        let annotated: Vec<&str> = bundle
            .tree
            .lines()
            .filter(|line| line.contains("README.md"))
            .collect();
        assert_eq!(annotated.len(), 2, "tree:\n{}", bundle.tree);
        assert!(
            annotated.contains(&"  README.md"),
            "plain copy missing in tree:\n{}",
            bundle.tree
        );
        assert!(
            annotated.contains(&"  README.md (skipped: secret)"),
            "secret copy must stay annotated in tree:\n{}",
            bundle.tree
        );
        assert!(
            bundle.tree.contains("projA/") && bundle.tree.contains("projB/"),
            "tree must name each selected root:\n{}",
            bundle.tree
        );
    }

    #[test]
    fn truncation_with_no_kept_line_is_budget_skipped() {
        let dir = tempfile::tempdir().unwrap();
        // One long line with no newline: no complete line can fit.
        write_file(&dir, "oneline.txt", &[b'x'; 200]);
        let cfg = ContextConfig {
            max_total_bytes: 200,
            ..ContextConfig::default()
        };
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
        let entry = bundle
            .files
            .iter()
            .find(|f| f.path == "oneline.txt")
            .unwrap();
        assert_eq!(entry.status, ContextFileStatus::Skipped(SkipReason::Budget));
        assert!(
            bundle.truncated,
            "a budget skip means content was dropped, so the bundle is truncated"
        );
        assert!(!bundle.text.contains("xxx"));
    }

    #[test]
    fn file_grown_past_size_cap_is_too_large() {
        let dir = tempfile::tempdir().unwrap();
        let grown = write_file(&dir, "grown.txt", &[b'x'; 200]);
        let ok = write_file(&dir, "ok.txt", b"fine\n");
        let cfg = ContextConfig {
            max_file_bytes: 100,
            ..ContextConfig::default()
        };
        // Classified Text at walk time (stale 50-byte size), now over the cap.
        let walked = WalkResult {
            roots: vec![dir.path().to_path_buf()],
            files: vec![
                WalkedFile {
                    absolute: grown,
                    relative: "grown.txt".to_string(),
                    bytes: 50,
                    status: WalkStatus::Text,
                },
                WalkedFile {
                    absolute: ok,
                    relative: "ok.txt".to_string(),
                    bytes: 5,
                    status: WalkStatus::Text,
                },
            ],
        };
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
        let entry = bundle.files.iter().find(|f| f.path == "grown.txt").unwrap();
        assert_eq!(
            entry.status,
            ContextFileStatus::Skipped(SkipReason::TooLarge)
        );
        assert_eq!(entry.bytes, 200);
        assert!(!bundle.text.contains("### grown.txt"));
        assert!(bundle.text.contains("### ok.txt"));
    }

    #[test]
    fn max_files_cap_skips_extra_text_files() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir, "a.txt", b"aaa\n");
        write_file(&dir, "b.txt", b"bbb\n");
        write_file(&dir, "c.txt", b"ccc\n");
        // A secret file must not consume the text-file cap.
        write_file(&dir, ".env", b"SECRET=1\n");
        let cfg = ContextConfig {
            max_files: 2,
            ..ContextConfig::default()
        };
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
        // Walk order: .env, a.txt, b.txt, c.txt — the cap hits c.txt.
        for name in ["a.txt", "b.txt"] {
            let entry = bundle.files.iter().find(|f| f.path == name).unwrap();
            assert_eq!(entry.status, ContextFileStatus::Included, "{name}");
        }
        let capped = bundle.files.iter().find(|f| f.path == "c.txt").unwrap();
        assert_eq!(
            capped.status,
            ContextFileStatus::Skipped(SkipReason::TooManyFiles)
        );
        let env = bundle.files.iter().find(|f| f.path == ".env").unwrap();
        assert_eq!(env.status, ContextFileStatus::Skipped(SkipReason::Secret));
        assert!(bundle.truncated);
        assert!(
            bundle.tree.contains("c.txt (skipped: too_many_files)"),
            "tree:\n{}",
            bundle.tree
        );
        assert!(!bundle.text.contains("### c.txt"));
    }

    #[test]
    fn too_many_files_alone_is_not_no_usable_context() {
        let dir = tempfile::tempdir().unwrap();
        let only = write_file(&dir, "only.txt", b"hi\n");
        let cfg = ContextConfig {
            max_files: 0,
            ..ContextConfig::default()
        };
        let walked = walk(std::slice::from_ref(&only), &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
        let entry = bundle.files.iter().find(|f| f.path == "only.txt").unwrap();
        assert_eq!(
            entry.status,
            ContextFileStatus::Skipped(SkipReason::TooManyFiles)
        );
        assert!(bundle.truncated);
    }

    #[test]
    fn selected_roots_use_disambiguated_basenames() {
        let dir = tempfile::tempdir().unwrap();
        let proj_a = dir.path().join("teamA").join("proj");
        let proj_b = dir.path().join("teamB").join("proj");
        fs::create_dir_all(&proj_a).unwrap();
        fs::create_dir_all(&proj_b).unwrap();
        fs::write(proj_a.join("f.txt"), b"a\n").unwrap();
        fs::write(proj_b.join("f.txt"), b"b\n").unwrap();
        let cfg = ContextConfig::default();
        let walked = walk(&[proj_a, proj_b], &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
        assert!(
            bundle.text.contains("- teamA/proj (directory)"),
            "text:\n{}",
            bundle.text
        );
        assert!(
            bundle.text.contains("- teamB/proj (directory)"),
            "text:\n{}",
            bundle.text
        );
        let tmp = dir.path().to_string_lossy();
        assert!(
            !bundle.text.contains(tmp.as_ref()),
            "absolute path leaked into prompt:\n{}",
            bundle.text
        );
    }

    #[test]
    fn selected_unique_root_uses_plain_basename() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("teamA").join("proj");
        fs::create_dir_all(&proj).unwrap();
        fs::write(proj.join("f.txt"), b"a\n").unwrap();
        let cfg = ContextConfig::default();
        let walked = walk(std::slice::from_ref(&proj), &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
        assert!(
            bundle.text.contains("- proj (directory)"),
            "text:\n{}",
            bundle.text
        );
        assert!(!bundle.text.contains("teamA/proj"));
    }

    #[test]
    fn fences_adapt_to_backtick_runs_in_content() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir, "triple.md", b"before\n```\ncode\n```\nafter\n");
        write_file(&dir, "quad.md", b"before\n````\ncode\n````\nafter\n");
        let cfg = ContextConfig::default();
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
        let lines: Vec<&str> = bundle.text.lines().collect();
        assert!(
            lines.contains(&"````md"),
            "triple run needs a 4-backtick fence:\n{}",
            bundle.text
        );
        assert!(
            lines.contains(&"`````md"),
            "quad run needs a 5-backtick fence:\n{}",
            bundle.text
        );
        assert!(lines.contains(&"````"));
        assert!(lines.contains(&"`````"));
        assert!(bundle.text.contains("code"));
    }

    #[test]
    fn status_serialization_uses_snake_case() {
        assert_eq!(
            serde_json::to_string(&ContextFileStatus::Included).unwrap(),
            "\"included\""
        );
        assert_eq!(
            serde_json::to_string(&ContextFileStatus::Skipped(SkipReason::Binary)).unwrap(),
            "{\"skipped\":\"binary\"}"
        );
        assert_eq!(
            serde_json::to_string(&SkipReason::TooLarge).unwrap(),
            "\"too_large\""
        );
        assert_eq!(
            serde_json::to_string(&SkipReason::TooManyFiles).unwrap(),
            "\"too_many_files\""
        );
        assert_eq!(SkipReason::TooManyFiles.as_str(), "too_many_files");
    }

    #[test]
    fn bundle_serialization_and_debug_never_leak_prompt_text() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir, "secret.txt", b"SENTINEL-CONTENT-abc123\n");
        let cfg = ContextConfig::default();
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        let bundle = assemble_defaults(&walked, &cfg);
        assert!(
            bundle.text.contains("SENTINEL-CONTENT-abc123"),
            "precondition: sentinel must be in the prompt text"
        );

        let json = serde_json::to_value(&bundle).unwrap();
        let raw = json.to_string();
        assert!(
            !raw.contains("SENTINEL-CONTENT-abc123"),
            "serialized bundle must not contain file contents: {raw}"
        );

        let debug = format!("{bundle:?}");
        assert!(
            !debug.contains("SENTINEL-CONTENT-abc123"),
            "Debug must not print file contents: {debug}"
        );
        assert!(
            debug.contains("text_len"),
            "Debug must report text_len instead: {debug}"
        );
    }

    #[test]
    fn same_relative_path_from_two_roots_is_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let root_a = dir.path().join("alpha");
        let root_b = dir.path().join("beta");
        fs::create_dir_all(&root_a).unwrap();
        fs::create_dir_all(&root_b).unwrap();
        fs::write(root_a.join("index.ts"), "export const a = 1;\n").unwrap();
        fs::write(root_b.join("index.ts"), "export const b = 2;\n").unwrap();
        let cfg = ContextConfig::default();
        let walked = walk(&[root_a, root_b], &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

        assert_eq!(bundle.files.len(), 2, "both files must be present");
        let paths: Vec<&str> = bundle.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, vec!["alpha/index.ts", "beta/index.ts"]);
        assert!(
            bundle.text.contains("### alpha/index.ts"),
            "header must carry the root label:\n{}",
            bundle.text
        );
        assert!(
            bundle.text.contains("### beta/index.ts"),
            "header must carry the root label:\n{}",
            bundle.text
        );
        assert!(bundle.text.contains("export const a = 1;"));
        assert!(bundle.text.contains("export const b = 2;"));
        assert!(
            bundle.tree.contains("alpha/") && bundle.tree.contains("beta/"),
            "tree must group files under their root:\n{}",
            bundle.tree
        );
        assert!(
            bundle.text.contains("- alpha (directory)")
                && bundle.text.contains("- beta (directory)"),
            "manifest must name both roots:\n{}",
            bundle.text
        );
    }

    #[test]
    fn colliding_root_labels_get_an_index_suffix() {
        let dir = tempfile::tempdir().unwrap();
        // Identical basename and parent name: only the index suffix can
        // tell the roots apart.
        let root_a = dir.path().join("teamA").join("team").join("proj");
        let root_b = dir.path().join("teamB").join("team").join("proj");
        fs::create_dir_all(&root_a).unwrap();
        fs::create_dir_all(&root_b).unwrap();
        fs::write(root_a.join("index.ts"), "a\n").unwrap();
        fs::write(root_b.join("index.ts"), "b\n").unwrap();
        let cfg = ContextConfig::default();
        let walked = walk(&[root_a, root_b], &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

        let paths: Vec<&str> = bundle.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, vec!["team/proj/index.ts", "team/proj (2)/index.ts"]);
        assert!(
            bundle.text.contains("- team/proj (directory)"),
            "text:\n{}",
            bundle.text
        );
        assert!(
            bundle.text.contains("- team/proj (2) (directory)"),
            "text:\n{}",
            bundle.text
        );
        assert!(
            bundle.text.contains("### team/proj (2)/index.ts"),
            "text:\n{}",
            bundle.text
        );
    }

    #[test]
    fn directly_selected_file_keeps_its_root_label() {
        let dir = tempfile::tempdir().unwrap();
        let selected = write_file(&dir, "solo.md", b"direct selection\n");
        let folder = dir.path().join("folder");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("other.md"), b"inside a folder\n").unwrap();
        let cfg = ContextConfig::default();
        let walked = walk(&[selected, folder.clone()], &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

        let paths: Vec<&str> = bundle.files.iter().map(|file| file.path.as_str()).collect();
        // Walk order is `(relative, absolute)`: `other.md` sorts first.
        assert_eq!(paths, vec!["folder/other.md", "solo.md"]);
        assert!(bundle.text.contains("### solo.md"));
        assert!(bundle.text.contains("### folder/other.md"));
    }

    #[test]
    fn empty_directory_selection_is_no_usable_context() {
        let dir = tempfile::tempdir().unwrap();
        // Only an extra-ignored directory: the walk lists nothing.
        fs::create_dir_all(dir.path().join("target")).unwrap();
        fs::write(dir.path().join("target").join("out.txt"), "built\n").unwrap();
        let cfg = ContextConfig::default();
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        assert!(walked.files.is_empty(), "precondition: nothing was listed");
        let err = assemble(&walked, &cfg, None, 4_096).unwrap_err();
        assert!(
            matches!(err, WitError::NoUsableContext),
            "expected NoUsableContext, got {err:?}"
        );
    }

    #[test]
    fn exhausted_budget_skips_remaining_files_without_reading_them() {
        fn lines(byte: u8) -> Vec<u8> {
            let line = [byte; 10];
            let mut out = Vec::new();
            for _ in 0..40 {
                out.extend_from_slice(&line);
                out.push(b'\n');
            }
            out
        }

        let dir = tempfile::tempdir().unwrap();
        write_file(&dir, "a.txt", &lines(b'a'));
        let second = write_file(&dir, "b.txt", &lines(b'b'));
        let third = write_file(&dir, "c.txt", &lines(b'c'));
        let cfg = ContextConfig {
            max_total_bytes: 300,
            ..ContextConfig::default()
        };
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        // The budget is spent on the first file, which is cut at a line
        // boundary. Deleting the rest proves they are skipped from walk
        // metadata rather than read (a read would fail as unreadable).
        fs::remove_file(&second).unwrap();
        fs::remove_file(&third).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

        let status = |name: &str| {
            bundle
                .files
                .iter()
                .find(|file| file.path == name)
                .unwrap()
                .status
        };
        assert_eq!(status("a.txt"), ContextFileStatus::Truncated);
        assert_eq!(
            status("b.txt"),
            ContextFileStatus::Skipped(SkipReason::Budget)
        );
        assert_eq!(
            status("c.txt"),
            ContextFileStatus::Skipped(SkipReason::Budget)
        );
        assert!(bundle.truncated, "budget skips must set truncated");
        assert!(!bundle.text.contains("bbbb"));
        assert!(!bundle.text.contains("cccc"));
        assert!(
            bundle.tree.contains("b.txt (skipped: budget)")
                && bundle.tree.contains("c.txt (skipped: budget)"),
            "assembly-time skips must be annotated in the tree:\n{}",
            bundle.tree
        );
    }

    #[test]
    fn assembly_skips_are_annotated_in_the_tree() {
        let dir = tempfile::tempdir().unwrap();
        let grown = write_file(&dir, "a_grown.txt", &[b'g'; 200]);
        let included = write_file(&dir, "b.txt", &[b'b'; 60]);
        let budget = write_file(&dir, "c.txt", &[b'c'; 90]);
        let cfg = ContextConfig {
            max_file_bytes: 100,
            max_total_bytes: 230,
            ..ContextConfig::default()
        };
        // Stale walk metadata: `a_grown.txt` is classified Text but now over
        // the cap, so the `TooLarge` only appears during assembly.
        let walked = WalkResult {
            roots: vec![dir.path().to_path_buf()],
            files: vec![
                WalkedFile {
                    absolute: grown,
                    relative: "a_grown.txt".to_string(),
                    bytes: 50,
                    status: WalkStatus::Text,
                },
                WalkedFile {
                    absolute: included,
                    relative: "b.txt".to_string(),
                    bytes: 60,
                    status: WalkStatus::Text,
                },
                WalkedFile {
                    absolute: budget,
                    relative: "c.txt".to_string(),
                    bytes: 90,
                    status: WalkStatus::Text,
                },
            ],
        };
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
        let status = |name: &str| {
            bundle
                .files
                .iter()
                .find(|file| file.path == name)
                .unwrap()
                .status
        };
        assert_eq!(
            status("a_grown.txt"),
            ContextFileStatus::Skipped(SkipReason::TooLarge)
        );
        assert_eq!(status("b.txt"), ContextFileStatus::Included);
        assert_eq!(
            status("c.txt"),
            ContextFileStatus::Skipped(SkipReason::Budget)
        );
        assert!(
            bundle.tree.contains("a_grown.txt (skipped: too_large)"),
            "grown TooLarge must be annotated in the tree:\n{}",
            bundle.tree
        );
        assert!(
            bundle.tree.contains("c.txt (skipped: budget)"),
            "Budget must be annotated in the tree:\n{}",
            bundle.tree
        );
        assert!(bundle.truncated, "assembly-time skips must set truncated");
        let budget = effective_byte_budget(&cfg, None, 4_096);
        assert!(
            bundle.total_bytes <= budget,
            "tree annotations must stay in the budget: {} > {budget}",
            bundle.total_bytes
        );
    }

    #[test]
    fn post_walk_unreadable_is_annotated_in_the_tree() {
        let dir = tempfile::tempdir().unwrap();
        let gone = write_file(&dir, "gone.txt", b"GONE-CONTENT\n");
        write_file(&dir, "ok.txt", b"fine\n");
        let cfg = ContextConfig::default();
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        fs::remove_file(&gone).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

        let missing = bundle
            .files
            .iter()
            .find(|file| file.path == "gone.txt")
            .unwrap();
        assert_eq!(
            missing.status,
            ContextFileStatus::Skipped(SkipReason::Unreadable)
        );
        assert!(
            bundle.tree.contains("gone.txt (skipped: unreadable)"),
            "post-walk Unreadable must be annotated in the tree:\n{}",
            bundle.tree
        );
        assert!(!bundle.text.contains("GONE-CONTENT"));
        assert!(bundle.text.contains("### ok.txt"));
    }

    #[test]
    fn lossy_files_count_raw_source_bytes() {
        let dir = tempfile::tempdir().unwrap();
        // Every invalid byte becomes U+FFFD (3 bytes) in the lossy text, so
        // the old lossy-length accounting exceeded the file size.
        write_file(&dir, "small.bin", b"\xff\xff\xff");
        let mut lines = Vec::new();
        for _ in 0..100 {
            lines.extend_from_slice(&[0xff, 0xff, 0xff, b'\n']);
        }
        write_file(&dir, "big.txt", &lines);

        let cfg = ContextConfig::default();
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
        let small = bundle.files.iter().find(|f| f.path == "small.bin").unwrap();
        assert_eq!(small.status, ContextFileStatus::Included);
        assert_eq!(small.included_bytes, small.bytes);
        assert_eq!(small.bytes, 3);

        let cfg = ContextConfig {
            max_total_bytes: 600,
            ..ContextConfig::default()
        };
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
        let big = bundle.files.iter().find(|f| f.path == "big.txt").unwrap();
        assert_eq!(big.status, ContextFileStatus::Truncated);
        assert_eq!(big.bytes, 400);
        assert!(big.included_bytes > 0, "some raw content must be kept");
        assert!(
            big.included_bytes <= big.bytes,
            "included_bytes ({}) must be counted in raw source bytes, not \
             lossy bytes (file is {} bytes)",
            big.included_bytes,
            big.bytes
        );
        assert!(bundle.truncated);
    }

    #[test]
    fn empty_directory_plus_skipped_file_is_no_usable_context() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty");
        fs::create_dir(&empty).unwrap();
        let secret = write_file(&dir, "outside/.env", b"SECRET=1\n");
        let cfg = ContextConfig::default();
        let walked = walk(&[empty, secret], &cfg).unwrap();
        let err = assemble(&walked, &cfg, None, 4_096).unwrap_err();
        assert!(
            matches!(err, WitError::NoUsableContext),
            "empty dir + skipped file must be NoUsableContext, got {err:?}"
        );
    }

    #[test]
    fn symlink_directory_root_without_follow_is_no_usable_context() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("a.txt"), "a\n").unwrap();
        let link = dir.path().join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_dir(&target, &link).is_err() {
            // No Developer Mode / privilege: nothing meaningful to assert.
            return;
        }

        let cfg = ContextConfig {
            follow_symlinks: false,
            ..ContextConfig::default()
        };
        let walked = walk(std::slice::from_ref(&link), &cfg).unwrap();
        assert_eq!(walked.files.len(), 1);
        assert_eq!(walked.files[0].status, WalkStatus::Symlink);
        let err = assemble(&walked, &cfg, None, 4_096).unwrap_err();
        assert!(
            matches!(err, WitError::NoUsableContext),
            "a non-followed symlink directory must not yield an empty bundle, got {err:?}"
        );
    }

    #[test]
    fn display_names_cannot_forge_headers_or_tree_lines() {
        let dir = tempfile::tempdir().unwrap();
        let real = write_file(&dir, "real.txt", b"payload\n");
        // U+2028 is legal in a Windows name; the newline and control
        // character are the Unix/newline and Cc classes.
        let raw_relative = "bad\u{2028}name\u{1}\nfence.txt";
        let walked = WalkResult {
            roots: vec![dir.path().join("root\u{2028}dir")],
            files: vec![WalkedFile {
                absolute: real,
                relative: raw_relative.to_string(),
                bytes: 8,
                status: WalkStatus::Text,
            }],
        };
        let cfg = ContextConfig::default();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

        assert!(
            !bundle.text.contains('\u{2028}') && !bundle.text.contains('\u{1}'),
            "raw unsafe characters must be escaped:\n{}",
            bundle.text
        );
        assert!(bundle.files[0].path.contains("\\u{2028}"));
        assert!(bundle.files[0].path.contains("\\u{1}"));
        assert!(bundle.files[0].path.contains("\\u{a}"));
        let header = bundle
            .text
            .lines()
            .find(|line| line.starts_with("### bad"))
            .expect("the file must stay listed with a header");
        assert!(
            header.ends_with(" bytes)"),
            "header must stay on one line: {header:?}"
        );
        assert!(bundle.text.contains("payload"));
        assert!(
            bundle
                .tree
                .lines()
                .any(|line| line.contains("bad\\u{2028}name\\u{1}\\u{a}fence.txt")),
            "tree must list the escaped file on one line:\n{}",
            bundle.tree
        );
        assert!(
            bundle.text.contains("root\\u{2028}dir"),
            "manifest root labels must be escaped:\n{}",
            bundle.text
        );
    }

    #[test]
    fn sanitize_name_escapes_controls_and_separators() {
        assert_eq!(sanitize_name("a\u{1}b\nc\td"), "a\\u{1}b\\u{a}c\\u{9}d");
        assert_eq!(sanitize_name("l\u{2028}r\u{2029}"), "l\\u{2028}r\\u{2029}");
        assert_eq!(
            sanitize_name("lrm\u{200e}zw\u{200b}"),
            "lrm\\u{200e}zw\\u{200b}"
        );
        assert_eq!(sanitize_name("plain.txt"), "plain.txt");
    }

    #[test]
    fn residual_root_labels_are_membership_checked() {
        let dir = tempfile::tempdir().unwrap();
        // Two roots collide on `x/p`; two more collide on the literal
        // `x/p (2)`, which used to duplicate the generated `x/p (2)` label.
        let roots: Vec<PathBuf> = [("t", "p"), ("u", "p"), ("v", "p (2)"), ("w", "p (2)")]
            .into_iter()
            .map(|(top, name)| dir.path().join(top).join("x").join(name))
            .collect();
        for root in &roots {
            fs::create_dir_all(root).unwrap();
            fs::write(root.join("index.ts"), "x\n").unwrap();
        }
        let cfg = ContextConfig::default();
        let walked = walk(&roots, &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
        let paths: Vec<&str> = bundle.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths.len(), 4);
        assert_eq!(
            paths.iter().copied().collect::<BTreeSet<_>>().len(),
            4,
            "root labels and paths must stay unique: {paths:?}"
        );
        for path in [
            "x/p/index.ts",
            "x/p (2)/index.ts",
            "x/p (2) (2)/index.ts",
            "x/p (2) (3)/index.ts",
        ] {
            assert!(paths.contains(&path), "missing {path}: {paths:?}");
        }
    }

    #[test]
    fn fence_width_is_capped_and_pathological_runs_are_cut() {
        let dir = tempfile::tempdir().unwrap();
        // Only backticks are pathological: switch to a short tilde fence.
        let backticks = format!("before\n{}\nafter\n", "`".repeat(300));
        write_file(&dir, "backticks.md", backticks.as_bytes());
        // Both characters are pathological: cut before the over-bound run of
        // the shorter-running character (backticks here) and fence the rest.
        let both = format!("before\n{}\n{}\nafter\n", "~".repeat(300), "`".repeat(300));
        write_file(&dir, "both.md", both.as_bytes());
        let cfg = ContextConfig::default();
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

        assert!(
            bundle.text.contains("~~~md"),
            "an over-bound backtick run must use a short tilde fence:\n{}",
            bundle.text
        );
        // `both.md` is cut: the 300-backtick run is gone, the tilde run (not
        // the fence character) is kept.
        let entry = bundle
            .files
            .iter()
            .find(|file| file.path == "both.md")
            .unwrap();
        assert_eq!(entry.status, ContextFileStatus::Truncated);
        assert!(bundle.truncated);
        // Scope the run checks to the cut block: `backticks.md` legitimately
        // inlines its own 300-backtick run inside a tilde fence.
        let both_block = &bundle.text[bundle.text.find("### both.md").unwrap()..];
        assert!(
            !both_block.contains(&"`".repeat(300)),
            "the over-bound backtick run must not be inlined:\n{both_block}"
        );
        assert!(
            both_block.contains(&"~".repeat(300)),
            "only the over-bound fence character is cut:\n{both_block}"
        );
        assert!(bundle.text.contains("... [truncated]"));
        for line in bundle
            .text
            .lines()
            .filter(|line| line.ends_with("md") && !line.starts_with('#'))
        {
            let width = line
                .chars()
                .take_while(|ch| *ch == '`' || *ch == '~')
                .count();
            assert!(
                width <= MAX_FENCE_WIDTH,
                "fence line exceeds the cap: {line:?}"
            );
        }
    }

    #[test]
    fn oversized_file_is_too_large_without_inlining() {
        let dir = tempfile::tempdir().unwrap();
        let sentinel = format!("OVERSIZED-SENTINEL-{}\n", "x".repeat(200));
        let grown = write_file(&dir, "grown.txt", sentinel.as_bytes());
        let cfg = ContextConfig {
            max_file_bytes: 100,
            ..ContextConfig::default()
        };
        // Walk metadata is stale (small), so assembly must re-check the size
        // before reading.
        let walked = WalkResult {
            roots: vec![dir.path().to_path_buf()],
            files: vec![WalkedFile {
                absolute: grown,
                relative: "grown.txt".to_string(),
                bytes: 10,
                status: WalkStatus::Text,
            }],
        };
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
        let entry = bundle.files.first().unwrap();
        assert_eq!(
            entry.status,
            ContextFileStatus::Skipped(SkipReason::TooLarge)
        );
        assert_eq!(entry.bytes, sentinel.len());
        assert_eq!(entry.included_bytes, 0);
        assert!(
            !bundle.text.contains("OVERSIZED-SENTINEL"),
            "an over-cap file must never be inlined:\n{}",
            bundle.text
        );
    }

    #[test]
    fn fence_grows_past_twelve_backticks() {
        let dir = tempfile::tempdir().unwrap();
        let content = format!("before\n{}\nafter\n", "`".repeat(13));
        write_file(&dir, "ticks.md", content.as_bytes());
        let cfg = ContextConfig::default();
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

        let fence = "`".repeat(14);
        let open = format!("{fence}md");
        let close = fence.as_str();
        let lines: Vec<&str> = bundle.text.lines().collect();
        let open_index = lines
            .iter()
            .position(|line| *line == open)
            .unwrap_or_else(|| panic!("expected a 14-backtick fence, got:\n{}", bundle.text));
        let close_index = lines
            .iter()
            .rposition(|line| *line == close)
            .expect("block must close with the same fence");
        assert!(close_index > open_index, "fence must close after it opens");
        assert!(
            lines[open_index + 1..close_index]
                .iter()
                .any(|line| *line == "`".repeat(13)),
            "the 13-backtick content must stay inside the fence"
        );
        // The content ends with the closing fence, so nothing escapes.
        assert!(bundle.text.trim_end().ends_with(fence.as_str()));
    }

    #[test]
    fn long_backtick_runs_below_the_cap_keep_backtick_fences() {
        let dir = tempfile::tempdir().unwrap();
        let content = format!("before\n{}\nafter\n", "`".repeat(70));
        write_file(&dir, "seventy.md", content.as_bytes());
        let cfg = ContextConfig::default();
        let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

        // 70 backticks need 71: within the cap, so backticks stay.
        let fence = "`".repeat(71);
        let lines: Vec<&str> = bundle.text.lines().collect();
        assert!(
            lines.contains(&format!("{fence}md").as_str()),
            "expected a 71-backtick fence:\n{}",
            bundle.text
        );
        assert!(
            lines.contains(&fence.as_str()),
            "the fence must close the block:\n{}",
            bundle.text
        );
    }
}
