//! Opt-in semantic reranking of a bounded lexical candidate set.
use super::walk::{build_secret_matcher, cached_extra_matcher, matches, secret_match};
use crate::{ContextConfig, LocalInference, Result, WalkResult, WalkStatus, WitError};
use std::io::Read;

const MAX_CANDIDATES: usize = 32;
const MAX_BYTES: usize = 2048;

pub struct SemanticInput {
    walk: WalkResult,
    slots: Vec<usize>,
    inputs: Vec<String>,
}

impl SemanticInput {
    /// Gather only freshly read, regular, non-secret candidates. No IO or
    /// content preparation is performed asynchronously.
    pub fn prepare(
        mut walk: WalkResult,
        cfg: &ContextConfig,
        question: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self> {
        crate::validate_question(question)?;
        if !cfg.skip_secret_files || cfg.follow_symlinks || question.len() > 8192 {
            return Err(WitError::Context("semantic ranking requires secret filtering, no symlink following and a question of at most 8192 bytes".into()));
        }
        super::prioritize_content(&mut walk, cfg, question, cancelled)?;
        let secrets = build_secret_matcher()?;
        let extra = cached_extra_matcher(&cfg.extra_ignore)?;
        let attribution = walk.root_attribution();
        let mut slots = Vec::new();
        let mut inputs = vec![question.to_owned()];
        let mut attempted = 0;
        for (i, (file, root)) in walk.files.iter().zip(attribution).enumerate() {
            super::checkpoint(cancelled)?;
            if file.status != WalkStatus::Text || root.is_some_and(|r| r.is_root) {
                continue;
            }
            if attempted == MAX_CANDIDATES {
                break;
            }
            attempted += 1;
            if secret_match(&file.absolute, &file.relative, &secrets)
                || matches(
                    &extra,
                    &file
                        .absolute
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy(),
                    &file.relative,
                )
            {
                continue;
            }
            let Ok(handle) = super::safe_file::open_regular(&file.absolute, false) else {
                continue;
            };
            if !handle
                .metadata()
                .is_ok_and(|m| m.len() <= cfg.max_file_bytes as u64)
            {
                continue;
            }
            let mut bytes = Vec::new();
            if handle
                .take(MAX_BYTES.min(cfg.max_file_bytes) as u64)
                .read_to_end(&mut bytes)
                .is_err()
                || bytes.is_empty()
                || bytes.contains(&0)
            {
                continue;
            }
            // A byte cap may split the last UTF-8 character. Never turn
            // arbitrary binary bytes into text for an embedding service.
            let text = match std::str::from_utf8(&bytes) {
                Ok(s) => s,
                Err(e) if e.error_len().is_none() => {
                    match std::str::from_utf8(&bytes[..e.valid_up_to()]) {
                        Ok(s) => s,
                        Err(_) => continue,
                    }
                }
                Err(_) => continue,
            };
            if text.trim().is_empty() {
                continue;
            }
            slots.push(i);
            inputs.push(text.to_owned());
        }
        super::checkpoint(cancelled)?;
        Ok(Self {
            walk,
            slots,
            inputs,
        })
    }

    /// Fuse lexical and semantic ranks (weights 1:2), with stable lexical ties.
    /// Unscored slots and explicit roots remain unchanged.
    pub async fn rank(mut self, client: &LocalInference) -> Result<WalkResult> {
        if self.slots.is_empty() {
            return Ok(self.walk);
        }
        let vectors = client.embeddings(&self.inputs).await?;
        let query = &vectors[0];
        let mut semantic: Vec<_> = vectors[1..]
            .iter()
            .enumerate()
            .map(|(i, v)| (i, v.iter().zip(query).map(|(a, b)| a * b).sum::<f64>()))
            .collect();
        semantic.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut fusion: Vec<_> = semantic
            .into_iter()
            .enumerate()
            .map(|(rank, (i, _))| (i, 1.0 / (21 + i) as f64 + 2.0 / (21 + rank) as f64))
            .collect();
        fusion.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let ordered: Vec<_> = fusion
            .into_iter()
            .map(|(i, _)| self.walk.files[self.slots[i]].clone())
            .collect();
        for (slot, file) in self.slots.into_iter().zip(ordered) {
            self.walk.files[slot] = file;
        }
        Ok(self.walk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ApiKeySource, ProviderConfig, ProviderKind};
    use serde_json::json;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };
    #[tokio::test]
    async fn reranks_without_sending_secret_or_direct_files() {
        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("tree");
        std::fs::create_dir(&root).unwrap();
        for (name, body) in [
            ("a.txt", "unrelated"),
            ("b.txt", "similar meaning"),
            ("c.txt", "other"),
            (".env", "SECRET_MARKER"),
        ] {
            std::fs::write(root.join(name), body).unwrap();
        }
        let direct = dir.path().join("explicit.txt");
        std::fs::write(&direct, "DIRECT_MARKER").unwrap();
        let cfg = ContextConfig::default();
        let walked = crate::walk(&[root, direct.clone()], &cfg).unwrap();
        let input = SemanticInput::prepare(walked, &cfg, "question", &|| false).unwrap();
        assert_eq!(
            input.inputs,
            ["question", "unrelated", "similar meaning", "other"]
        );
        Mock::given(method("POST"))
            .and(path("/v1/embeddings"))
            .and(wiremock::matchers::body_json(
                json!({"model":"embedding","input":input.inputs}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data":[
                {"index":0,"embedding":[1,0]},{"index":1,"embedding":[0,1]},
                {"index":2,"embedding":[1,0]},{"index":3,"embedding":[-1,0]}
            ]})))
            .expect(1)
            .mount(&server)
            .await;
        let client = LocalInference::new(
            &ProviderConfig {
                kind: ProviderKind::OpenAiCompat,
                label: "embed".into(),
                base_url: format!("{}/v1", server.uri()),
                model: "embedding".into(),
                api_key: ApiKeySource::None,
                context_window: None,
                max_output_tokens: 128,
                allow_insecure_http: false,
                headers: Default::default(),
            },
            "embedding",
        )
        .unwrap();
        let ranked = input.rank(&client).await.unwrap();
        assert_eq!(ranked.files[0].absolute, direct);
        assert_eq!(
            ranked
                .files
                .iter()
                .filter(|f| f.status == WalkStatus::Text)
                .nth(1)
                .unwrap()
                .relative,
            "b.txt"
        );
    }
}
