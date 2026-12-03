//! Managed Windows speech worker. Installation is explicit; inference is
//! private stdio, not a network service. No global package or config writes.
use crate::{
    AppPaths, Result, WitError,
    voice::{VoiceConfig, VoiceHealth},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
};

const SCRIPT: &str = include_str!("../managed-voice/worker.py");
const LOCK: &str = include_str!("../managed-voice/requirements.lock");
const MAX_FRAME: usize = 256 * 1024;
const START_TIMEOUT: Duration = Duration::from_secs(90);
const INFER_TIMEOUT: Duration = Duration::from_secs(120);
fn err(message: &str) -> WitError {
    WitError::Config(format!("Managed voice: {message}"))
}
fn supported() -> bool {
    cfg!(all(windows, target_arch = "x86_64"))
}
fn fingerprint() -> String {
    let mut digest = Sha256::new();
    digest.update(b"managed-voice-v1\0");
    digest.update(SCRIPT.as_bytes());
    digest.update(b"\0");
    digest.update(LOCK.as_bytes());
    hex::encode(digest.finalize())
}
fn root(paths: &AppPaths) -> PathBuf {
    paths.cache_dir.join("managed-voice").join(fingerprint())
}
fn python(dir: &Path) -> PathBuf {
    dir.join("venv").join("Scripts").join("python.exe")
}
fn same_file(path: &Path, expected: &[u8]) -> bool {
    let Ok(file) = wit_contract::safe_file::open_regular(path, false) else {
        return false;
    };
    let mut data = Vec::new();
    file.take((expected.len() + 1) as u64)
        .read_to_end(&mut data)
        .is_ok()
        && data == expected
}
fn prepared(dir: &Path) -> bool {
    python(dir).is_file()
        && same_file(&dir.join("worker.py"), SCRIPT.as_bytes())
        && same_file(&dir.join("requirements.lock"), LOCK.as_bytes())
        && same_file(&dir.join("ready"), fingerprint().as_bytes())
}
fn write_fixed(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(dir.join(name))
        .map_err(|_| err("cannot publish runtime file"))?;
    Ok(())
}
fn command(exe: &Path, dir: &Path) -> Command {
    let mut cmd = Command::new(exe);
    cmd.current_dir(dir)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for key in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "HOME",
        "LANG",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let cache = dir.parent().unwrap_or(dir);
    cmd.env("UV_CACHE_DIR", cache.join("uv-cache"))
        .env("UV_PYTHON_INSTALL_DIR", cache.join("python"))
        .env("UV_NO_PROGRESS", "1")
        .env("HF_HOME", cache.join("hf"))
        .env("HF_HUB_DISABLE_TELEMETRY", "1")
        .env("HF_HUB_DISABLE_IMPLICIT_TOKEN", "1")
        .env("HF_ENDPOINT", "https://huggingface.co")
        .env("HF_HUB_OFFLINE", "1")
        .env("WIT_VOICE_MODELS", cache.join("models"))
        .env("PYTHONUTF8", "1");
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd
}
async fn run(mut cmd: Command, limit: Duration, failure: &str) -> Result<()> {
    let mut child = cmd.spawn().map_err(|_| err(failure))?;
    let _parent_pipe = child.stdin.take();
    let status = tokio::time::timeout(limit, child.wait())
        .await
        .map_err(|_| err("runtime preparation timed out"))?
        .map_err(|_| err(failure))?;
    if !status.success() {
        return Err(err(failure));
    }
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatus {
    pub supported: bool,
    pub installer_available: bool,
    pub installed: bool,
    pub running: bool,
}
pub fn status(paths: &AppPaths, worker: Option<&mut VoiceWorker>) -> EngineStatus {
    let installed = supported() && prepared(&root(paths));
    let running = worker.is_some_and(|w| w.child.try_wait().is_ok_and(|s| s.is_none()));
    EngineStatus {
        supported: supported(),
        installer_available: supported() && crate::mcp_host::installed("uv").is_some(),
        installed,
        running,
    }
}

/// A stable prefix is required because Python venv launchers embed absolute
/// paths. An incomplete prefix is not executable by start; retry explicitly.
/// All IPC arguments are fixed by this function, not user-provided commands.
pub async fn install(paths: &AppPaths) -> Result<()> {
    if !supported() {
        return Err(err("managed runtime requires Windows x64"));
    }
    let dir = root(paths);
    if prepared(&dir) {
        return Ok(());
    }
    let uv = crate::mcp_host::installed("uv")
        .ok_or_else(|| err("install trusted uv and add it to PATH first"))?;
    std::fs::create_dir_all(&dir)?;
    // An exclusive OS file lock prevents simultaneous installers, including
    // separate config roots sharing this cache. Dropped on cancellation.
    let lock_path = dir.join("install.lock");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    lock.try_lock()
        .map_err(|_| err("another runtime installation is in progress"))?;
    if prepared(&dir) {
        return Ok(());
    }
    if dir.join("ready").exists() {
        std::fs::remove_file(dir.join("ready"))?;
    }
    write_fixed(&dir, "worker.py", SCRIPT.as_bytes())?;
    write_fixed(&dir, "requirements.lock", LOCK.as_bytes())?;
    let py = python(&dir);
    if !py.is_file() {
        let mut cmd = command(&uv, &dir);
        cmd.args([
            "--no-config",
            "venv",
            "--no-project",
            "--allow-existing",
            "--python",
            "3.12",
        ])
        .arg(dir.join("venv"));
        run(
            cmd,
            Duration::from_secs(300),
            "Python 3.12 environment creation failed",
        )
        .await?;
    }
    let mut cmd = command(&uv, &dir);
    cmd.args([
        "--no-config",
        "pip",
        "sync",
        "--require-hashes",
        "--only-binary",
        ":all:",
        "--strict",
        "--default-index",
        "https://pypi.org/simple",
        "--python",
    ])
    .arg(&py)
    .arg(dir.join("requirements.lock"));
    run(
        cmd,
        Duration::from_secs(900),
        "locked Python package installation failed",
    )
    .await?;
    let mut cmd = command(&py, &dir);
    cmd.args(["-I", "-B", "-u"])
        .arg(dir.join("worker.py"))
        .arg("prepare")
        .stdin(Stdio::piped())
        .env("HF_HUB_OFFLINE", "0");
    run(
        cmd,
        Duration::from_secs(1800),
        "pinned model preparation failed",
    )
    .await?;
    write_fixed(&dir, "ready", fingerprint().as_bytes())?;
    Ok(())
}

async fn read_frame(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Value> {
    let mut bytes = Vec::new();
    let n = reader
        .take((MAX_FRAME + 1) as u64)
        .read_until(b'\n', &mut bytes)
        .await
        .map_err(|_| err("worker read failed"))?;
    if n == 0 || n > MAX_FRAME || bytes.last() != Some(&b'\n') {
        return Err(err("invalid or incomplete worker response"));
    }
    serde_json::from_slice(&bytes).map_err(|_| err("invalid worker response"))
}
fn transcript(value: Value) -> Result<String> {
    let text = value
        .as_object()
        .filter(|v| v.len() == 1)
        .and_then(|v| v.get("text"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| err("transcription failed"))?;
    crate::validate_question(text)?;
    Ok(text.to_owned())
}
pub struct VoiceWorker {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}
impl VoiceWorker {
    pub async fn start(paths: &AppPaths) -> Result<Self> {
        let dir = root(paths);
        if !supported() || !prepared(&dir) {
            return Err(err("install the managed runtime first"));
        }
        let mut child = command(&python(&dir), &dir)
            .args(["-I", "-B", "-u"])
            .arg(dir.join("worker.py"))
            .arg("worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| err("cannot start managed worker"))?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| err("worker pipe unavailable"))?;
        let mut output = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| err("worker pipe unavailable"))?,
        );
        let ready = tokio::time::timeout(START_TIMEOUT, read_frame(&mut output))
            .await
            .map_err(|_| err("model startup timed out"))??;
        if ready != json!({"ready":true,"model":"small"}) {
            return Err(err("worker did not load the pinned model"));
        }
        Ok(Self {
            child,
            input,
            output,
        })
    }
    pub fn health(&mut self) -> VoiceHealth {
        let ready = self.child.try_wait().is_ok_and(|s| s.is_none());
        VoiceHealth {
            ready,
            model: ready.then(|| "small".into()),
        }
    }
    /// Ownership is consumed by the operation. Error or cancellation drops
    /// the worker, so a stale reply can never satisfy a subsequent request.
    pub async fn transcribe(
        mut self,
        cfg: &VoiceConfig,
        audio: &[u8],
        mime: &str,
    ) -> Result<(Self, String)> {
        if !cfg.enabled || !cfg.managed {
            return Err(err("managed voice is disabled"));
        }
        crate::voice::validate_audio(audio, mime, &cfg.language)?;
        let mut bytes = serde_json::to_vec(
            &json!({"audio":STANDARD.encode(audio),"language":cfg.language,"mime":mime}),
        )?;
        bytes.push(b'\n');
        let text = tokio::time::timeout(INFER_TIMEOUT, async {
            self.input
                .write_all(&bytes)
                .await
                .map_err(|_| err("worker write failed"))?;
            self.input
                .flush()
                .await
                .map_err(|_| err("worker flush failed"))?;
            transcript(read_frame(&mut self.output).await?)
        })
        .await
        .map_err(|_| err("transcription timed out"))??;
        Ok((self, text))
    }
    pub async fn stop(mut self) -> Result<()> {
        if self.child.try_wait()?.is_none() {
            self.child
                .kill()
                .await
                .map_err(|_| err("cannot stop owned worker"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installation_marker_requires_exact_embedded_inputs() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(temp.path().join("cfg"), temp.path().join("cache"));
        let dir = root(&paths);
        std::fs::create_dir_all(python(&dir).parent().unwrap()).unwrap();
        std::fs::write(python(&dir), b"fixture").unwrap();
        write_fixed(&dir, "worker.py", SCRIPT.as_bytes()).unwrap();
        write_fixed(&dir, "requirements.lock", LOCK.as_bytes()).unwrap();
        assert!(!prepared(&dir));
        write_fixed(&dir, "ready", fingerprint().as_bytes()).unwrap();
        assert!(prepared(&dir));
        std::fs::write(dir.join("worker.py"), b"changed").unwrap();
        assert!(!prepared(&dir));
    }
    #[tokio::test]
    async fn rejects_malformed_and_oversize_worker_frames() {
        let mut good = BufReader::new(&b"{\"text\":\"local sample\"}\n"[..]);
        assert_eq!(
            transcript(read_frame(&mut good).await.unwrap()).unwrap(),
            "local sample"
        );
        let mut bad = BufReader::new(&b"{\"text\":\"unfinished\"}"[..]);
        assert!(read_frame(&mut bad).await.is_err());
        let big = vec![b'a'; MAX_FRAME + 1];
        assert!(
            read_frame(&mut BufReader::new(big.as_slice()))
                .await
                .is_err()
        );
        assert!(transcript(json!({"text":"x","extra":1})).is_err());
        assert!(
            transcript(json!({"error":"sensitive fixture"}))
                .unwrap_err()
                .to_string()
                .contains("transcription failed")
        );
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    #[tokio::test]
    #[ignore = "explicit network download and actual synthetic speech; uses isolated WIT_MANAGED_VOICE_TEST_ROOT"]
    async fn live_managed_voice() {
        let dir =
            PathBuf::from(std::env::var_os("WIT_MANAGED_VOICE_TEST_ROOT").expect("isolated root"));
        let paths = AppPaths::with_roots(dir.join("cfg"), dir.join("cache"));
        install(&paths).await.unwrap();
        let mut worker = VoiceWorker::start(&paths).await.unwrap();
        assert!(worker.health().ready);
        let cfg = VoiceConfig {
            enabled: true,
            managed: true,
            language: "en".into(),
            ..VoiceConfig::default()
        };
        let audio =
            std::fs::read(std::env::var_os("WIT_LIVE_STT_WAV").expect("synthetic WAV")).unwrap();
        let start = std::time::Instant::now();
        let (worker, text) = worker.transcribe(&cfg, &audio, "audio/wav").await.unwrap();
        let lower = text.to_lowercase();
        assert!(lower.contains("local") && lower.contains("test") && lower.contains("assistant"));
        println!(
            "MANAGED_VOICE=PASS elapsed_ms={}",
            start.elapsed().as_millis()
        );
        worker.stop().await.unwrap();
    }
}
