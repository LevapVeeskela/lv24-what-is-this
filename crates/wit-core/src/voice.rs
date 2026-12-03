//! Explicit loopback transcription using the LV24 voice-api multipart contract.
use crate::{AppPaths, Result, WitError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    time::Duration,
};
use url::{Host, Url};

pub const MAX_AUDIO: usize = 5 * 1024 * 1024 - 4096;
const MAX_CONFIG: usize = 8192;
const MAX_RESPONSE: usize = 65536;

fn err(s: &str) -> WitError {
    WitError::Config(format!("Voice: {s}"))
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceConfig {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub managed: bool,
    pub endpoint: String,
    pub language: String,
}
fn is_false(v: &bool) -> bool {
    !*v
}
impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            managed: false,
            endpoint: "http://127.0.0.1:3792/transcribe".into(),
            language: "auto".into(),
        }
    }
}
impl VoiceConfig {
    fn url(&self) -> Result<Url> {
        if self.endpoint.len() > 2048 || self.endpoint.chars().any(char::is_control) {
            return Err(err("invalid endpoint"));
        }
        let url = Url::parse(&self.endpoint).map_err(|_| err("invalid endpoint"))?;
        let local = match url.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        if !local
            || !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !matches!(url.path(), "/transcribe" | "/api/voice/transcribe")
        {
            return Err(err(
                "use an explicit loopback IP /transcribe endpoint without credentials, query or fragment",
            ));
        }
        if !matches!(self.language.as_str(), "auto" | "ru" | "en" | "zh") {
            return Err(err("unsupported language"));
        }
        Ok(url)
    }
    pub fn load(paths: &AppPaths) -> Result<Self> {
        let path = paths.config_dir.join("voice.json");
        let file = match wit_contract::safe_file::open_regular(&path, false) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(_) => return Err(err("cannot safely read voice.json")),
        };
        let mut bytes = Vec::new();
        file.take((MAX_CONFIG + 1) as u64).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_CONFIG {
            return Err(err("voice configuration too large"));
        }
        let cfg: Self =
            serde_json::from_slice(&bytes).map_err(|_| err("invalid voice configuration"))?;
        cfg.url()?;
        Ok(cfg)
    }
    pub fn save(&self, paths: &AppPaths) -> Result<()> {
        self.url()?;
        std::fs::create_dir_all(&paths.config_dir)?;
        let mut file = tempfile::NamedTempFile::new_in(&paths.config_dir)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.as_file().sync_all()?;
        file.persist(paths.config_dir.join("voice.json"))
            .map_err(|_| err("cannot replace voice configuration"))?;
        Ok(())
    }
}
/// No recording or audio upload: inspect the configured local service.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct VoiceHealth {
    pub ready: bool,
    pub model: Option<String>,
}
pub async fn health(cfg: &VoiceConfig) -> Result<VoiceHealth> {
    if cfg.managed {
        return Err(err("managed worker requires explicit runtime"));
    }
    let mut url = cfg.url()?;
    let path = if url.path() == "/api/voice/transcribe" {
        "/api/voice/health"
    } else {
        "/health"
    };
    url.set_path(path);
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| err("cannot construct voice health client"))?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|_| err("local voice service unavailable"))?;
    if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE {
        return Ok(VoiceHealth {
            ready: false,
            model: None,
        });
    }
    if !response.status().is_success() {
        return Err(err("voice health endpoint returned an error"));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| err("voice health response failed"))?
    {
        if bytes.len() + chunk.len() > 8192 {
            return Err(err("voice health response too large"));
        }
        bytes.extend_from_slice(&chunk);
    }
    let body: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| err("invalid voice health response"))?;
    let ready = body["status"] == "ok" && body["loaded"] == true;
    if !ready {
        return Err(err("voice service did not report a loaded model"));
    }
    let model = body["model"]
        .as_str()
        .filter(|v| v.len() <= 128 && !v.chars().any(char::is_control))
        .map(str::to_owned);
    Ok(VoiceHealth { ready, model })
}

pub(crate) fn validate_audio(audio: &[u8], mime: &str, lang: &str) -> Result<()> {
    if audio.is_empty() || audio.len() > MAX_AUDIO {
        return Err(err("audio is empty or exceeds the upload limit"));
    }
    if !matches!(
        mime,
        "audio/webm"
            | "audio/webm;codecs=opus"
            | "audio/ogg"
            | "audio/ogg;codecs=opus"
            | "audio/mp4"
            | "audio/mp4;codecs=mp4a.40.2"
            | "audio/wav"
    ) {
        return Err(err("unsupported audio format"));
    }
    if !matches!(lang, "auto" | "ru" | "en" | "zh") {
        return Err(err("unsupported language"));
    }
    Ok(())
}
fn multipart(audio: &[u8], mime: &str, lang: &str) -> Result<(String, Vec<u8>)> {
    validate_audio(audio, mime, lang)?;
    if audio.is_empty() || audio.len() > MAX_AUDIO {
        return Err(err("audio is empty or exceeds the upload limit"));
    }
    // Use only fixed filenames and MIME types, never raw user strings in headers.
    let (file, mime) = match mime {
        "audio/webm" | "audio/webm;codecs=opus" => ("voice.webm", "audio/webm"),
        "audio/ogg" | "audio/ogg;codecs=opus" => ("voice.ogg", "audio/ogg"),
        "audio/mp4" | "audio/mp4;codecs=mp4a.40.2" => ("voice.m4a", "audio/mp4"),
        "audio/wav" => ("voice.wav", "audio/wav"),
        _ => return Err(err("unsupported audio format")),
    };
    if !matches!(lang, "auto" | "ru" | "en" | "zh") {
        return Err(err("unsupported language"));
    }
    let boundary = format!("wit-{}", hex::encode(Sha256::digest(audio)));
    if audio
        .windows(boundary.len())
        .any(|w| w == boundary.as_bytes())
    {
        return Err(err("multipart delimiter collision"));
    }
    let mut body=format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file}\"\r\nContent-Type: {mime}\r\n\r\n").into_bytes();
    body.extend_from_slice(audio);
    body.extend_from_slice(format!("\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\n{lang}\r\n--{boundary}--\r\n").as_bytes());
    if body.len() > 5 * 1024 * 1024 {
        return Err(err("multipart body exceeds limit"));
    }
    Ok((boundary, body))
}
pub async fn transcribe(cfg: &VoiceConfig, audio: &[u8], mime: &str) -> Result<String> {
    if cfg.managed {
        return Err(err("managed worker requires explicit runtime"));
    }
    if !cfg.enabled {
        return Err(err("voice input is disabled"));
    }
    let endpoint = cfg.url()?;
    let (boundary, body) = multipart(audio, mime, &cfg.language)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|_| err("cannot construct local voice client"))?;
    let mut response = client
        .post(endpoint)
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .map_err(|_| err("local voice service unavailable or timed out"))?;
    if !response.status().is_success() {
        return Err(err(match response.status().as_u16() {
            429 => "voice service busy",
            413 => "audio too large",
            503 => "voice model unavailable",
            504 => "transcription timed out",
            _ => "voice service rejected the request",
        }));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| err("voice response failed"))?
    {
        if bytes.len() + chunk.len() > MAX_RESPONSE {
            return Err(err("transcript exceeds limit"));
        }
        bytes.extend_from_slice(&chunk);
    }
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| err("invalid transcription response"))?;
    let text = value["text"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| err("empty transcript"))?;
    crate::validate_question(text)?;
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_string_contains, method, path},
    };
    #[test]
    fn endpoint_and_config_are_local_only() {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(root.path().join("cfg"), root.path().join("cache"));
        assert_eq!(VoiceConfig::load(&paths).unwrap(), VoiceConfig::default());
        let cfg = VoiceConfig {
            enabled: true,
            ..VoiceConfig::default()
        };
        cfg.save(&paths).unwrap();
        assert_eq!(VoiceConfig::load(&paths).unwrap(), cfg);
        for endpoint in [
            "https://lv24.by/api/voice/transcribe",
            "http://localhost:3792/transcribe",
            "http://127.0.0.1:3792/transcribe?key=x",
            "http://x@127.0.0.1:3792/transcribe",
            "http://127.0.0.1:3792/other",
        ] {
            assert!(
                VoiceConfig {
                    endpoint: endpoint.into(),
                    ..cfg.clone()
                }
                .url()
                .is_err()
            );
        }
        assert!(multipart(b"fixture", "audio/webm\r\nX-Test: injected", "auto").is_err());
        assert!(multipart(&[], "audio/webm", "auto").is_err());
        assert!(multipart(&vec![0; MAX_AUDIO + 1], "audio/webm", "auto").is_err());
    }
    #[tokio::test]
    #[ignore = "requires isolated LV24 voice-api and synthetic WAV"]
    async fn live_lv24_whisper_transcription() {
        let cfg = VoiceConfig {
            enabled: true,
            managed: false,
            endpoint: std::env::var("WIT_LIVE_STT_URL").expect("local URL"),
            language: "en".into(),
        };
        let audio =
            std::fs::read(std::env::var_os("WIT_LIVE_STT_WAV").expect("synthetic WAV")).unwrap();
        let start = std::time::Instant::now();
        let text = transcribe(&cfg, &audio, "audio/wav").await.unwrap();
        let lower = text.to_lowercase();
        assert!(
            lower.contains("local") && lower.contains("test") && lower.contains("assistant"),
            "synthetic transcript mismatch: {text}"
        );
        println!(
            "LIVE_WHISPER=PASS elapsed_ms={} transcript={text}",
            start.elapsed().as_millis()
        );
    }

    #[tokio::test]
    async fn health_checks_model_without_audio_or_redirects() {
        let server = MockServer::start().await;
        let cfg = VoiceConfig {
            enabled: false,
            managed: false,
            endpoint: format!("{}/transcribe", server.uri()),
            language: "auto".into(),
        };
        Mock::given(method("GET"))
            .and(path("/health"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"status":"ok","loaded":true,"model":"small"}),
                ),
            )
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            health(&cfg).await.unwrap(),
            VoiceHealth {
                ready: true,
                model: Some("small".into())
            }
        );
        server.verify().await;
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/health"))
            .respond_with(ResponseTemplate::new(503))
            .expect(1)
            .mount(&server)
            .await;
        assert!(!health(&cfg).await.unwrap().ready);
        server.verify().await;
    }
    #[tokio::test]
    async fn health_rejects_redirect() {
        let server = MockServer::start().await;
        let target = MockServer::start().await;
        let cfg = VoiceConfig {
            enabled: false,
            managed: false,
            endpoint: format!("{}/transcribe", server.uri()),
            language: "auto".into(),
        };
        Mock::given(method("GET"))
            .and(path("/health"))
            .respond_with(
                ResponseTemplate::new(307)
                    .insert_header("Location", format!("{}/health", target.uri()).as_str()),
            )
            .expect(1)
            .mount(&server)
            .await;
        assert!(health(&cfg).await.is_err());
        assert!(target.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn lv24_multipart_contract() {
        let server = MockServer::start().await;
        let cfg = VoiceConfig {
            enabled: true,
            managed: false,
            endpoint: format!("{}/transcribe", server.uri()),
            language: "ru".into(),
        };
        Mock::given(method("POST")).and(path("/transcribe"))
            .and(body_string_contains("name=\"file\"; filename=\"voice.webm\""))
            .and(body_string_contains("fixture-audio"))
            .and(body_string_contains("name=\"language\"\r\n\r\nru"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"text":" fixture transcript ","language":"ru","durationSec":1.0})))
            .expect(1).mount(&server).await;
        assert_eq!(
            transcribe(&cfg, b"fixture-audio", "audio/webm;codecs=opus")
                .await
                .unwrap(),
            "fixture transcript"
        );
        server.verify().await;
    }
    #[tokio::test]
    async fn disabled_and_redirect_do_not_upload_elsewhere() {
        let server = MockServer::start().await;
        let target = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/transcribe"))
            .respond_with(
                ResponseTemplate::new(307)
                    .insert_header("Location", format!("{}/transcribe", target.uri()).as_str()),
            )
            .expect(1)
            .mount(&server)
            .await;
        let mut cfg = VoiceConfig {
            enabled: false,
            managed: false,
            endpoint: format!("{}/transcribe", server.uri()),
            language: "auto".into(),
        };
        assert!(transcribe(&cfg, b"fixture", "audio/webm").await.is_err());
        cfg.enabled = true;
        assert!(transcribe(&cfg, b"fixture", "audio/webm").await.is_err());
        server.verify().await;
        assert!(target.received_requests().await.unwrap().is_empty());
    }
}
