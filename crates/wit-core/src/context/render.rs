//! Prompt assembly: selection manifest, file tree and fenced file contents.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{ContextConfig, Result, WalkResult, WalkStatus, WalkedFile, WitError};

use super::budget::{effective_byte_budget, estimate_tokens};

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
    /// `/`-separated path relative to the selected root.
    pub path: String,
    /// On-disk size in bytes (walk metadata).
    pub bytes: usize,
    /// Bytes of this file actually present in [`ContextBundle::text`].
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
/// ` (skipped: <reason>)`), then `## Files` (one `### <relative>
/// (<bytes> bytes)` header plus a fenced block per inlined file). The
/// manifest and the tree count towards the [`effective_byte_budget`]; the
/// tree itself is additionally capped at 4,000 bytes. The byte budget is
/// derived from `context_window` minus `max_output_tokens` and the 1,024-token
/// reserve, tightened by [`ContextConfig::max_context_tokens`] when set, and
/// capped by `max_total_bytes`. Files are added in walk (path) order while
/// the rendered byte count plus the file stays within the budget; a file that
/// does not fit is truncated at the last newline with a `... [truncated]`
/// marker, and a file that cannot fit even the marker is skipped with
/// [`SkipReason::Budget`]. At most
/// `cfg.max_files` text files are inlined (walk order); further text files
/// are skipped with [`SkipReason::TooManyFiles`], stay listed in the tree,
/// and set `truncated`. A file that grew past `max_file_bytes` between the
/// walk and the read is reported as [`SkipReason::TooLarge`]. A zero budget
/// still renders the tree but no file contents.
///
/// Returns [`WitError::NoUsableContext`] only when every selected path is a
/// file and every one has a non-cap skip status: a selected directory, an
/// included/truncated file, or a
/// [`SkipReason::TooManyFiles`] cap skip always makes the bundle usable.
pub fn assemble(
    walk: &WalkResult,
    cfg: &ContextConfig,
    context_window: Option<u32>,
    max_output_tokens: u32,
) -> Result<ContextBundle> {
    let budget = effective_byte_budget(cfg, context_window, max_output_tokens);

    // Pre-pass: only WalkStatus::Text files count toward max_files, in walk
    // order. Over-cap files are decided here so the tree (rendered below)
    // can already annotate them.
    let mut text_seen = 0usize;
    let mut over_cap = vec![false; walk.files.len()];
    for (index, file) in walk.files.iter().enumerate() {
        if file.status == WalkStatus::Text {
            if text_seen >= cfg.max_files {
                over_cap[index] = true;
            } else {
                text_seen += 1;
            }
        }
    }

    let manifest = render_manifest(walk);
    let (tree_body, tree_truncated) = render_tree(&walk.files, &over_cap);
    let tree_section = format!("## Tree\n{tree_body}");
    let files_header = "## Files\n";

    let mut text = String::new();
    text.push_str(&manifest);
    text.push('\n');
    text.push_str(&tree_section);
    text.push('\n');
    text.push_str(files_header);
    let mut used = text.len();

    let mut files = Vec::with_capacity(walk.files.len());
    let mut truncated = tree_truncated;

    for (index, walked) in walk.files.iter().enumerate() {
        if over_cap[index] {
            files.push(skipped_file(walked, SkipReason::TooManyFiles));
            truncated = true;
            continue;
        }
        if let Some(reason) = skip_reason_of(walked.status) {
            files.push(skipped_file(walked, reason));
            continue;
        }
        let raw = match std::fs::read(&walked.absolute) {
            Ok(bytes) => bytes,
            // The file vanished or became unreadable after the walk:
            // report it instead of aborting the whole bundle.
            Err(_) => {
                files.push(skipped_file(walked, SkipReason::Unreadable));
                continue;
            }
        };
        let content = String::from_utf8_lossy(&raw);
        let lossy = std::str::from_utf8(&raw).is_err();
        // The file may have grown between the walk and this read; re-check
        // the size cap and never inline an over-cap file.
        if raw.len() > cfg.max_file_bytes {
            files.push(ContextFile {
                path: walked.relative.clone(),
                bytes: raw.len(),
                included_bytes: 0,
                status: ContextFileStatus::Skipped(SkipReason::TooLarge),
            });
            continue;
        }
        let block = file_block(&walked.relative, walked.bytes as usize, lossy, &content);
        if used + block.len() <= budget {
            text.push_str(&block);
            used += block.len();
            files.push(ContextFile {
                path: walked.relative.clone(),
                bytes: walked.bytes as usize,
                included_bytes: content.len(),
                status: ContextFileStatus::Included,
            });
        } else {
            let available = budget.saturating_sub(used);
            match truncated_block(
                &walked.relative,
                walked.bytes as usize,
                lossy,
                &content,
                available,
            ) {
                Some((block, included_bytes)) => {
                    text.push_str(&block);
                    used += block.len();
                    truncated = true;
                    files.push(ContextFile {
                        path: walked.relative.clone(),
                        bytes: walked.bytes as usize,
                        included_bytes,
                        status: ContextFileStatus::Truncated,
                    });
                }
                None => {
                    files.push(skipped_file(walked, SkipReason::Budget));
                }
            }
        }
    }

    let any_dir_root = walk
        .roots
        .iter()
        .any(|root| std::fs::metadata(root).is_ok_and(|meta| meta.is_dir()));
    // A cap skip alone never means "no usable context": it proves there was
    // too much content, not none.
    let has_usable = files.iter().any(|file| match file.status {
        ContextFileStatus::Included
        | ContextFileStatus::Truncated
        | ContextFileStatus::Skipped(SkipReason::TooManyFiles) => true,
        ContextFileStatus::Skipped(_) => false,
    });
    if !any_dir_root && !has_usable {
        return Err(WitError::NoUsableContext);
    }

    let total_bytes = text.len();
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
/// are basenames, never absolute paths; duplicate basenames are qualified
/// with the parent directory name (plus an index suffix on any residual
/// collision). `WalkResult.roots` stays absolute internally.
fn render_manifest(walk: &WalkResult) -> String {
    let names = root_display_names(&walk.roots);
    let mut out = String::from("## Selected\n");
    for (root, name) in walk.roots.iter().zip(names) {
        let kind = if std::fs::metadata(root).is_ok_and(|meta| meta.is_dir()) {
            "directory"
        } else {
            "file"
        };
        out.push_str(&format!("- {name} ({kind})\n"));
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
    let mut names: Vec<String> = bases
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
    // Residual collisions (identical parent names) get an index suffix.
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for name in &mut names {
        let count = seen.entry(name.clone()).or_insert(0);
        *count += 1;
        if *count > 1 {
            name.push_str(&format!(" ({count})"));
        }
    }
    names
}

/// Nested, sorted tree body. Skipped files carry a ` (skipped: <reason>)`
/// annotation using the snake_case [`SkipReason`] name; `over_cap` (parallel
/// to `files`, from the `max_files` pre-pass) overrides the walk reason.
/// The body is capped at 4,000 bytes at a line boundary with a
/// `... [tree truncated]` marker.
fn render_tree(files: &[WalkedFile], over_cap: &[bool]) -> (String, bool) {
    #[derive(Default)]
    struct Node<'a> {
        dirs: BTreeMap<&'a str, Node<'a>>,
        entries: Vec<(&'a str, Option<SkipReason>)>,
    }

    let mut root = Node::default();
    for (index, file) in files.iter().enumerate() {
        let mut node = &mut root;
        let parts: Vec<&str> = file.relative.split('/').collect();
        if let Some((name, parents)) = parts.split_last() {
            for parent in parents {
                node = node.dirs.entry(parent).or_default();
            }
            let reason = if over_cap.get(index).copied().unwrap_or(false) {
                Some(SkipReason::TooManyFiles)
            } else {
                skip_reason_of(file.status)
            };
            node.entries.push((name, reason));
        }
    }

    fn render_into(node: &Node<'_>, depth: usize, lines: &mut Vec<String>) {
        enum Item<'a> {
            Dir(&'a str),
            File(&'a str, Option<SkipReason>),
        }
        impl Item<'_> {
            fn name(&self) -> &str {
                match self {
                    Item::Dir(name) | Item::File(name, _) => name,
                }
            }
        }
        let mut items: Vec<Item> = Vec::with_capacity(node.dirs.len() + node.entries.len());
        for name in node.dirs.keys() {
            items.push(Item::Dir(name));
        }
        for (name, reason) in &node.entries {
            // The reason travels with the entry: two files from different
            // roots may share a relative name with different statuses.
            items.push(Item::File(name, *reason));
        }
        items.sort_by(|left, right| left.name().cmp(right.name()));
        let pad = "  ".repeat(depth);
        for item in items {
            match item {
                Item::Dir(name) => {
                    lines.push(format!("{pad}{name}/"));
                    if let Some(child) = node.dirs.get(name) {
                        render_into(child, depth + 1, lines);
                    }
                }
                Item::File(name, reason) => match reason {
                    Some(reason) => {
                        lines.push(format!("{pad}{name} (skipped: {})", reason.as_str()));
                    }
                    None => lines.push(format!("{pad}{name}")),
                },
            }
        }
    }

    let mut lines = Vec::new();
    render_into(&root, 0, &mut lines);
    let mut body = String::new();
    for line in lines {
        body.push_str(&line);
        body.push('\n');
    }

    if body.len() <= TREE_CAP_BYTES {
        return (body, false);
    }
    let mut cut = TREE_CAP_BYTES;
    while !body.is_char_boundary(cut) {
        cut -= 1;
    }
    let line_end = body[..cut].rfind('\n').map_or(0, |index| index + 1);
    let mut capped = String::from(&body[..line_end]);
    capped.push_str(TREE_TRUNCATED_MARKER_LINE);
    (capped, true)
}

/// Full fenced block for a file that fits the budget. The fence adapts to
/// the body: one more backtick than the longest run found, at least 3,
/// capped at 12.
fn file_block(relative: &str, bytes: usize, lossy: bool, content: &str) -> String {
    let (header, open, close) = block_framing(relative, bytes, lossy, content);
    let mut block = String::with_capacity(header.len() + open.len() + content.len() + close.len());
    block.push_str(&header);
    block.push_str(&open);
    block.push_str(content);
    if !content.ends_with('\n') {
        block.push('\n');
    }
    block.push_str(&close);
    block
}

/// Fenced block truncated to `available` bytes, cut at the last newline with
/// a `... [truncated]` marker inside the fence. Returns `None` when even the
/// framing plus the marker does not fit (the file is then budget-skipped).
fn truncated_block(
    relative: &str,
    bytes: usize,
    lossy: bool,
    content: &str,
    available: usize,
) -> Option<(String, usize)> {
    // The fence is sized from the full content: the kept prefix can only
    // contain shorter runs, so the fence always suffices.
    let (header, open, close) = block_framing(relative, bytes, lossy, content);
    let overhead = header.len() + open.len() + TRUNCATED_MARKER_LINE.len() + close.len();
    if available < overhead {
        return None;
    }
    let allowance = available - overhead;
    let kept = truncate_at_line(content, allowance);
    // No complete line fits: report a budget skip rather than a
    // zero-byte "truncation".
    if kept.is_empty() {
        return None;
    }
    let mut block = String::with_capacity(overhead + kept.len());
    block.push_str(&header);
    block.push_str(&open);
    block.push_str(kept);
    block.push_str(TRUNCATED_MARKER_LINE);
    block.push_str(&close);
    Some((block, kept.len()))
}

/// `### <relative> (<bytes> bytes[, encoding: lossy])` header plus the
/// opening and closing fences (extension language on the opening fence,
/// backtick width adapted to the body).
fn block_framing(
    relative: &str,
    bytes: usize,
    lossy: bool,
    content: &str,
) -> (String, String, String) {
    let mut header = format!("### {relative} ({bytes} bytes");
    if lossy {
        header.push_str(", encoding: lossy");
    }
    header.push_str(")\n");
    let fence = fence_for(content);
    let open = format!("{fence}{}\n", fence_language(relative));
    let close = format!("{fence}\n");
    (header, open, close)
}

/// Fence for a body: one more backtick than the longest backtick run
/// found in it, at least 3, capped at 12.
fn fence_for(body: &str) -> String {
    let mut longest = 0usize;
    let mut run = 0usize;
    for ch in body.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat((longest + 1).clamp(3, 12))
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

fn skipped_file(walked: &WalkedFile, reason: SkipReason) -> ContextFile {
    ContextFile {
        path: walked.relative.clone(),
        bytes: walked.bytes as usize,
        included_bytes: 0,
        status: ContextFileStatus::Skipped(reason),
    }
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
        let annotated: Vec<&str> = bundle
            .tree
            .lines()
            .filter(|line| line.contains("README.md"))
            .collect();
        assert_eq!(annotated.len(), 2, "tree:\n{}", bundle.tree);
        assert!(
            annotated.contains(&"README.md"),
            "plain copy missing in tree:\n{}",
            bundle.tree
        );
        assert!(
            annotated.contains(&"README.md (skipped: secret)"),
            "secret copy must stay annotated in tree:\n{}",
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
        assert!(!bundle.truncated);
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
}
