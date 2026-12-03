//! Bounded, verified, in-memory content index. Never caches prompt bytes.
use std::collections::hash_map::RandomState;
use std::collections::{BTreeSet, HashMap};
use std::hash::BuildHasher;
use std::io::Read as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use super::relevance::{path_score, question_terms};
use super::walk::{build_secret_matcher, cached_extra_matcher, is_symlink, matches, secret_match};
use crate::{ContextConfig, Result, WalkResult, WalkStatus};
use sha2::{Digest, Sha256};

const MAX_FILES: usize = 256;
const FILE_SCAN_BYTES: usize = 128 * 1024;
const TOTAL_SCAN_BYTES: usize = 8 * 1024 * 1024;
const MAX_TERMS: usize = 2048;
const MAX_PATH_BYTES: usize = 4096;

#[derive(Clone)]
struct Entry {
    digest: [u8; 32],
    terms: BTreeSet<u64>,
}

/// No raw file body or plaintext terms are retained or serialized.
#[derive(Clone, Default)]
pub struct ContentIndex {
    entries: HashMap<PathBuf, Arc<Entry>>,
    hasher: RandomState,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndexStats {
    pub scanned: usize,
    pub scanned_bytes: usize,
    pub reused: usize,
    pub rebuilt: usize,
}

impl ContentIndex {
    /// All inspected bytes are freshly read; reuse tokenization only
    /// after digest equality. Replace the snapshot only on success.
    pub fn rank(
        &mut self,
        walk: &mut WalkResult,
        cfg: &ContextConfig,
        question: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<IndexStats> {
        crate::validate_question(question)?;
        super::checkpoint(cancelled)?;
        let terms = question_terms(question);
        let query_hashes: Vec<_> = terms
            .iter()
            .map(|term| self.hasher.hash_one(term))
            .collect();
        let extra = cached_extra_matcher(&cfg.extra_ignore)?;
        let secrets = build_secret_matcher()?;
        let attribution = walk.root_attribution();
        let mut ranks: Vec<_> = walk
            .files
            .iter()
            .zip(attribution)
            .enumerate()
            .map(|(i, (f, root))| {
                let text = f.status == WalkStatus::Text;
                (
                    i,
                    text && root.is_some_and(|r| r.is_root),
                    if text {
                        path_score(&f.relative, &terms)
                    } else {
                        0
                    },
                )
            })
            .collect();
        ranks.sort_by_key(|&(i, direct, score)| (std::cmp::Reverse((direct, score)), i));
        let mut next = HashMap::new();
        let mut stats = IndexStats::default();
        if !query_hashes.is_empty() {
            for (i, _, score) in &mut ranks {
                super::checkpoint(cancelled)?;
                let file = &walk.files[*i];
                if file.status != WalkStatus::Text {
                    continue;
                }
                if stats.scanned >= MAX_FILES || stats.scanned_bytes >= TOTAL_SCAN_BYTES {
                    break;
                }
                if file.absolute.as_os_str().as_encoded_bytes().len() > MAX_PATH_BYTES {
                    continue;
                }
                // Charge before filesystem policy checks, including stale text candidates.
                stats.scanned += 1;
                let name = file
                    .absolute
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                if (!cfg.follow_symlinks && is_symlink(&file.absolute))
                    || (cfg.skip_secret_files
                        && secret_match(&file.absolute, &file.relative, &secrets))
                    || matches(&extra, &name, &file.relative)
                {
                    continue;
                }

                let Ok(metadata) = std::fs::metadata(&file.absolute) else {
                    continue;
                };
                if !metadata.is_file() || metadata.len() > cfg.max_file_bytes as u64 {
                    continue;
                }
                let Ok(handle) =
                    super::safe_file::open_regular(&file.absolute, cfg.follow_symlinks)
                else {
                    continue;
                };
                if !handle
                    .metadata()
                    .is_ok_and(|m| m.len() <= cfg.max_file_bytes as u64)
                {
                    continue;
                }
                let mut prefix = Vec::new();
                let limit = FILE_SCAN_BYTES
                    .min(cfg.max_file_bytes)
                    .min(TOTAL_SCAN_BYTES - stats.scanned_bytes);
                let read = handle.take(limit as u64).read_to_end(&mut prefix);
                stats.scanned_bytes += prefix.len();
                if read.is_err() || prefix.contains(&0) {
                    continue;
                }
                let digest: [u8; 32] = Sha256::digest(&prefix).into();
                let entry = if let Some(old) = self
                    .entries
                    .get(&file.absolute)
                    .filter(|e| e.digest == digest)
                {
                    stats.reused += 1;
                    old.clone()
                } else {
                    stats.rebuilt += 1;
                    let text = String::from_utf8_lossy(&prefix);
                    let mut hashes = BTreeSet::new();
                    for word in text
                        .split(|c: char| !c.is_alphanumeric() && c != '_')
                        .filter(|w| w.len() <= 128 && w.chars().count() >= 3)
                    {
                        hashes.insert(self.hasher.hash_one(word.to_lowercase()));
                        if hashes.len() == MAX_TERMS {
                            break;
                        }
                    }
                    Arc::new(Entry {
                        digest,
                        terms: hashes,
                    })
                };
                *score += 3 * query_hashes
                    .iter()
                    .filter(|h| entry.terms.contains(h))
                    .count();
                next.insert(file.absolute.clone(), entry);
            }
        }
        super::checkpoint(cancelled)?;
        // Stable original-order ties. No skipped file is promoted to Text.
        ranks.sort_by_key(|&(i, direct, score)| (std::cmp::Reverse((direct, score)), i));
        let mut files: Vec<_> = std::mem::take(&mut walk.files)
            .into_iter()
            .map(Some)
            .collect();
        walk.files = ranks
            .into_iter()
            .map(|(i, _, _)| files[i].take().expect("unique rank"))
            .collect();
        self.entries = next;
        Ok(stats)
    }
}

/// Reuse the most recent successful index in this process. A busy concurrent
/// caller builds independently, and no mutex is held across filesystem I/O.
pub fn prioritize_content(
    walk: &mut WalkResult,
    cfg: &ContextConfig,
    question: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<IndexStats> {
    static INDEX: OnceLock<Mutex<ContentIndex>> = OnceLock::new();
    let cache = INDEX.get_or_init(|| Mutex::new(ContentIndex::default()));
    let mut snapshot = cache.lock().map(|g| g.clone()).unwrap_or_default();
    let stats = snapshot.rank(walk, cfg, question, cancelled)?;
    if let Ok(mut guard) = cache.lock() {
        *guard = snapshot;
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs, time::SystemTime};

    #[test]
    fn verifies_current_prefix_even_after_restored_mtime_and_removes_excluded_entries() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let a = root.join("a.txt");
        let z = root.join("z.txt");
        fs::write(&a, "nothing here").unwrap();
        fs::write(&z, "parser logic").unwrap();
        fs::write(root.join(".env"), "parser PRIVATE_FIXTURE").unwrap();
        let cfg = ContextConfig {
            max_files: 1,
            ..ContextConfig::default()
        };
        let mut index = ContentIndex::default();
        let run = |index: &mut ContentIndex, cfg: &ContextConfig| {
            let mut walk = crate::walk(std::slice::from_ref(&root), cfg).unwrap();
            let stats = index.rank(&mut walk, cfg, "parser", &|| false).unwrap();
            (stats, walk)
        };
        let (cold, walk) = run(&mut index, &cfg);
        assert_eq!(cold.rebuilt, 2);
        assert_eq!(walk.files[0].relative, "z.txt");
        assert!(
            crate::assemble(&walk, &cfg, None, 0)
                .unwrap()
                .text
                .contains("parser logic")
        );
        assert!(!index.entries.contains_key(&root.join(".env")));
        let (warm, _) = run(&mut index, &cfg);
        assert_eq!(warm.reused, 2);
        assert_eq!(warm.rebuilt, 0);
        let mtime = fs::metadata(&z)
            .unwrap()
            .modified()
            .unwrap_or(SystemTime::UNIX_EPOCH);
        fs::write(&z, "nothing here").unwrap();
        fs::File::options()
            .write(true)
            .open(&z)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        let (changed, walk) = run(&mut index, &cfg);
        assert_eq!(changed.rebuilt, 1);
        assert_eq!(changed.reused, 1);
        // A zero-score skipped entry may precede text on an original-order tie.
        assert_eq!(
            walk.files
                .iter()
                .find(|f| f.status == WalkStatus::Text)
                .unwrap()
                .relative,
            "a.txt"
        );
        fs::rename(&z, root.join("renamed.txt")).unwrap();
        let mut stricter = cfg.clone();
        stricter.extra_ignore.push("a.txt".into());
        let (changed, _) = run(&mut index, &stricter);
        assert_eq!(changed.rebuilt, 1);
        assert_eq!(index.entries.len(), 1);
        assert!(index.entries.contains_key(&root.join("renamed.txt")));
        fs::remove_file(root.join("renamed.txt")).unwrap();
        run(&mut index, &stricter);
        assert!(index.entries.is_empty());
    }

    #[test]
    fn cancellation_keeps_prior_index_and_walk() {
        let temp = tempfile::tempdir().unwrap();
        for n in 0..10 {
            fs::write(temp.path().join(format!("{n}.txt")), "parser").unwrap();
        }
        let cfg = ContextConfig::default();
        let mut walk = crate::walk(&[temp.path().into()], &cfg).unwrap();
        let mut index = ContentIndex::default();
        index.rank(&mut walk, &cfg, "parser", &|| false).unwrap();
        let original = walk.clone();
        let old = index.entries.clone();
        let calls = Cell::new(0);
        let result = index.rank(&mut walk, &cfg, "other", &|| {
            calls.set(calls.get() + 1);
            calls.get() > 5
        });
        assert!(result.is_err());
        assert_eq!(walk, original);
        assert_eq!(index.entries.len(), old.len());
        assert!(index.entries.iter().all(|(k, v)| old[k].digest == v.digest));
    }

    #[test]
    fn finds_terms_beyond_old_prefix_and_charges_aggregate_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        fs::write(root.join("a.txt"), "unrelated").unwrap();
        fs::write(
            root.join("z.txt"),
            format!("{} parser", "word ".repeat(4000)),
        )
        .unwrap();
        let cfg = ContextConfig::default();
        let mut index = ContentIndex::default();
        let mut walk = crate::walk(std::slice::from_ref(&root), &cfg).unwrap();
        let stats = index.rank(&mut walk, &cfg, "parser", &|| false).unwrap();
        assert!(stats.scanned_bytes > 8192);
        assert_eq!(walk.files[0].relative, "z.txt");
        for i in 0..70 {
            fs::write(
                root.join(format!("bulk-{i:03}.txt")),
                vec![b'x'; FILE_SCAN_BYTES],
            )
            .unwrap();
        }
        let mut walk = crate::walk(&[root], &cfg).unwrap();
        let stats = index.rank(&mut walk, &cfg, "parser", &|| false).unwrap();
        assert_eq!(stats.scanned_bytes, TOTAL_SCAN_BYTES);
        assert!(stats.scanned <= MAX_FILES);
    }

    #[test]
    #[ignore = "controlled index benchmark; run explicitly"]
    fn verified_index_benchmark() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        for i in 0..128 {
            let text = (0..400)
                .map(|n| format!("token{n} parser item{i} "))
                .collect::<String>();
            fs::write(root.join(format!("{i:03}.txt")), text).unwrap();
        }
        let cfg = ContextConfig::default();
        let walked = crate::walk(&[root], &cfg).unwrap();
        let mut cold = Vec::new();
        let mut warm = Vec::new();
        for _ in 0..5 {
            let mut index = ContentIndex::default();
            let mut first = walked.clone();
            let start = std::time::Instant::now();
            let a = index
                .rank(&mut first, &cfg, "parser token200", &|| false)
                .unwrap();
            cold.push(start.elapsed().as_micros());
            let mut second = walked.clone();
            let start = std::time::Instant::now();
            let b = index
                .rank(&mut second, &cfg, "parser token200", &|| false)
                .unwrap();
            warm.push(start.elapsed().as_micros());
            assert_eq!(first, second);
            assert_eq!(a.rebuilt, 128);
            assert_eq!(b.reused, 128);
            assert_eq!(a.scanned_bytes, b.scanned_bytes);
        }
        cold.sort_unstable();
        warm.sort_unstable();
        eprintln!(
            "files=128 cold_index_median_us={} warm_index_median_us={}",
            cold[2], warm[2]
        );
    }

    #[test]
    fn scan_is_bounded_and_direct_file_stays_first() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("dir");
        fs::create_dir(&dir).unwrap();
        for n in 0..300 {
            fs::write(dir.join(format!("{n:03}.txt")), "parser").unwrap();
        }
        let direct = temp.path().join("explicit.txt");
        fs::write(&direct, "unrelated").unwrap();
        let cfg = ContextConfig::default();
        let mut walk = crate::walk(&[dir, direct.clone()], &cfg).unwrap();
        let mut index = ContentIndex::default();
        let stats = index.rank(&mut walk, &cfg, "parser", &|| false).unwrap();
        assert_eq!(stats.scanned, MAX_FILES);
        assert_eq!(index.entries.len(), MAX_FILES);
        assert_eq!(walk.files[0].absolute, direct);
        assert_eq!(walk.files.len(), 301);
    }
}
