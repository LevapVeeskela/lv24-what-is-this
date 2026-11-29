//! Prompt assembly: selection manifest, file tree and fenced file contents.

use std::collections::BTreeMap;
use std::path::Path;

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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBundle {
    /// Full prompt text: manifest, tree, then one fenced block per file.
    pub text: String,
    /// Per-file accounting in walk (path) order.
    pub files: Vec<ContextFile>,
    /// Rendered tree body (capped, see module docs).
    pub tree: String,
    /// Byte length of [`ContextBundle::text`].
    pub total_bytes: usize,
    /// Conservative token estimate of [`ContextBundle::text`].
    pub estimated_tokens: usize,
    /// True when a file or the tree was truncated to fit the budget.
    pub truncated: bool,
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
}

/// Assemble the prompt for a walk result.
///
/// Render order is `## Selected` (each root with its type), `## Tree`
/// (nested, sorted, skipped files annotated with ` (skipped: <reason>)`),
/// then `## Files` (one `### <relative> (<bytes> bytes)` header plus a
/// fenced block per inlined file). The manifest and the tree count towards
/// the [`effective_byte_budget`]; the tree itself is additionally capped at
/// 4,000 bytes. Files are added in walk (path) order while the rendered
/// byte count plus the file stays within the budget; a file that does not
/// fit is truncated at the last newline with a `... [truncated]` marker, and
/// a file that cannot fit even the marker is skipped with [`SkipReason::Budget`].
/// A zero budget still renders the tree but no file contents.
///
/// Returns [`WitError::NoUsableContext`] only when every selected path is a
/// file and every one has a skip status: a selected directory always makes
/// the bundle usable.
pub fn assemble(
    walk: &WalkResult,
    cfg: &ContextConfig,
    context_window: Option<u32>,
    max_output_tokens: u32,
) -> Result<ContextBundle> {
    let budget = effective_byte_budget(cfg, context_window, max_output_tokens);

    let manifest = render_manifest(walk);
    let (tree_body, tree_truncated) = render_tree(&walk.files);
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

    for walked in &walk.files {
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
    let all_skipped = !files.is_empty()
        && files
            .iter()
            .all(|file| matches!(file.status, ContextFileStatus::Skipped(_)));
    if !any_dir_root && (files.is_empty() || all_skipped) {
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

/// `- <root> (file|directory)` lines under a `## Selected` header.
fn render_manifest(walk: &WalkResult) -> String {
    let mut out = String::from("## Selected\n");
    for root in &walk.roots {
        let kind = if std::fs::metadata(root).is_ok_and(|meta| meta.is_dir()) {
            "directory"
        } else {
            "file"
        };
        out.push_str(&format!("- {} ({kind})\n", root.display()));
    }
    out
}

/// Nested, sorted tree body. Skipped files carry a ` (skipped: <reason>)`
/// annotation using the snake_case [`SkipReason`] name. The body is capped
/// at 4,000 bytes at a line boundary with a `... [tree truncated]` marker.
fn render_tree(files: &[WalkedFile]) -> (String, bool) {
    #[derive(Default)]
    struct Node<'a> {
        dirs: BTreeMap<&'a str, Node<'a>>,
        entries: Vec<(&'a str, Option<SkipReason>)>,
    }

    let mut root = Node::default();
    for file in files {
        let mut node = &mut root;
        let parts: Vec<&str> = file.relative.split('/').collect();
        if let Some((name, parents)) = parts.split_last() {
            for parent in parents {
                node = node.dirs.entry(parent).or_default();
            }
            node.entries.push((name, skip_reason_of(file.status)));
        }
    }

    fn render_into(node: &Node<'_>, depth: usize, lines: &mut Vec<String>) {
        let mut names: Vec<(&str, bool)> = Vec::with_capacity(node.dirs.len() + node.entries.len());
        for name in node.dirs.keys() {
            names.push((name, true));
        }
        for (name, _) in &node.entries {
            names.push((name, false));
        }
        names.sort_by(|left, right| left.0.cmp(right.0));
        let pad = "  ".repeat(depth);
        for (name, is_dir) in names {
            if is_dir {
                lines.push(format!("{pad}{name}/"));
                if let Some(child) = node.dirs.get(name) {
                    render_into(child, depth + 1, lines);
                }
            } else {
                let reason = node
                    .entries
                    .iter()
                    .find(|(entry, _)| *entry == name)
                    .and_then(|(_, reason)| *reason);
                match reason {
                    Some(reason) => {
                        lines.push(format!("{pad}{name} (skipped: {})", reason.as_str()));
                    }
                    None => lines.push(format!("{pad}{name}")),
                }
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

/// Full fenced block for a file that fits the budget.
fn file_block(relative: &str, bytes: usize, lossy: bool, content: &str) -> String {
    let (header, open) = block_framing(relative, bytes, lossy);
    let mut block = String::with_capacity(header.len() + open.len() + content.len() + 4);
    block.push_str(&header);
    block.push_str(&open);
    block.push_str(content);
    if !content.ends_with('\n') {
        block.push('\n');
    }
    block.push_str("```\n");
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
    let (header, open) = block_framing(relative, bytes, lossy);
    let close = "```\n";
    let overhead = header.len() + open.len() + TRUNCATED_MARKER_LINE.len() + close.len();
    if available < overhead {
        return None;
    }
    let allowance = available - overhead;
    let kept = truncate_at_line(content, allowance);
    let mut block = String::with_capacity(overhead + kept.len());
    block.push_str(&header);
    block.push_str(&open);
    block.push_str(kept);
    block.push_str(TRUNCATED_MARKER_LINE);
    block.push_str(close);
    Some((block, kept.len()))
}

/// `### <relative> (<bytes> bytes[, encoding: lossy])` header plus the
/// opening fence (with language when the extension is a known one).
fn block_framing(relative: &str, bytes: usize, lossy: bool) -> (String, String) {
    let mut header = format!("### {relative} ({bytes} bytes");
    if lossy {
        header.push_str(", encoding: lossy");
    }
    header.push_str(")\n");
    let open = format!("```{}\n", fence_language(relative));
    (header, open)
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
    /// Snake_case name used in tree annotations; matches the serde JSON name.
    fn as_str(self) -> &'static str {
        match self {
            Self::Binary => "binary",
            Self::TooLarge => "too_large",
            Self::Secret => "secret",
            Self::Ignored => "ignored",
            Self::Symlink => "symlink",
            Self::Unreadable => "unreadable",
            Self::Budget => "budget",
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
    }
}
