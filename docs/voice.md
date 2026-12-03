# Voice input and read-aloud

Development implementation; managed mode is not in the published v0.1.2 release.

## Speech to text (STT)

The implementation follows the LV24 voice-api contract. Open the microphone
panel beside the chat input, enable local transcription, enter the service
endpoint and choose Auto, English, Russian or Chinese. Save the configuration
before recording. The default endpoint is http://127.0.0.1:3792/transcribe.

For external mode, run a trusted, compatible local voice-api service separately. In the LV24
source tree, see voice-api/README.md and its requirements/Dockerfile for the
faster-whisper service and model setup. External mode does not install or launch Whisper or download speech models. Neither mode sends audio to lv24.by. A remote public URL,
hostname, userinfo, query and fragment are refused. Only explicit loopback IP
addresses and /transcribe or /api/voice/transcribe are supported.

The microphone requires permission from the OS/WebView. Record starts a
maximum 60-second take. Stop and transcribe posts multipart fields file and
language. Cancel discards the current take, releases tracks and requests
cancellation of an in-flight local HTTP operation. Cancellation cannot undo
data already delivered to the local service. The application does not save
audio files; the local service has its own data handling policy. The complete
multipart request stays under 5 MiB; transcription timeout is 120 seconds.
The transcript is appended to the editable draft, never automatically sent.
Changing the session/context/provider closes the panel and discards a late
transcript.

The user-owned voice.json alongside config.toml contains:

    {
      "enabled": true,
      "endpoint": "http://127.0.0.1:3792/transcribe",
      "language": "auto"
    }

The default configuration is disabled. No credentials or cloud STT are used.
No proxy or redirects are followed. A local service must actually be available.

## Text to speech (TTS)

Use Read aloud on a completed assistant answer. The Web Speech API chooses a
matching installed voice that advertises localService, based on the dominant
script of the answer (Latin, Cyrillic or Han). There is no cloud voice fallback
or autoplay. Stop reading cancels the queue. A missing voice or silent start
is reported; install the corresponding OS voice if needed. Long code fences
and Markdown link URLs are omitted from spoken text. A single answer is
bounded to 32,000 characters of prepared speech; playback is chunked. Moving
to another chat or starting another turn stops playback.

## Stage 5 verification (historical UI fixture)

- Frontend: 138 tests, all passed. Synthetic recording, cancellation, stale
  transcript refusal, explicit speech action and local-voice fallback tested.
- Rust: three voice contract tests passed (configuration, bounded multipart,
  disabled/redirect refusal); Clippy, lint, typecheck and build passed.
- Windows native WebView2: synthetic MediaRecorder input (no physical mic)
  traversed real Tauri IPC and Rust HTTP to a local deterministic STT fixture.
  Exactly one upload after Stop and transcribe, no model request, transcript
  entered the draft, microphone tracks released. Layout passed at 640, 760,
  900 and 1200 CSS pixels.

At this stage faster-whisper was not running locally. The later actual
Whisper smoke below verifies one synthetic English WAV. Installed voice
playback in WebView2 and physical microphone permissions remain unverified;
neither test establishes multilingual recognition or pronunciation quality.

Reproduce the native fixture on Windows with the debug executable and
WIT_TEST_VOICE_ONLY=1, then run node scripts/capture_desktop_docs.mjs.

Screenshots:
- [Voice settings](screenshots/voice-settings.png)
- [Recording](screenshots/voice-recording.png)
- [Transcript in draft](screenshots/voice-draft.png)

## Actual Whisper smoke (Windows)

The original LV24 voice-api requirements were installed in an isolated
Python 3.12 virtual environment. Whisper Small weights were downloaded
once, then the service was started on an ephemeral loopback port with
HF_HUB_OFFLINE=1, CPU INT8 and four threads. Windows SAPI (Microsoft Zira
Desktop) produced a synthetic WAV saying "This is a local test of the
assistant." Core's live_lv24_whisper_transcription opt-in test called the
real multipart endpoint and reproduced the phrase exactly in 2485 ms.
The owned server was stopped. This is a single English synthetic sample,
not a multilingual recognition-quality benchmark. Physical microphone
permission and WebView2 voice playback remain unverified. The isolated
Python environment and model cache are not distributed with the app.

To rerun, start the trusted LV24 voice-api locally, set WIT_LIVE_STT_URL
and WIT_LIVE_STT_WAV to the explicit loopback endpoint and synthetic WAV,
and run cargo test -p wit-core --lib live_lv24_whisper_transcription --
--ignored --nocapture. The fixture expects the words local, test, assistant.

## Local setup helper and service readiness

The optional Windows PowerShell helper prepares the original trusted
LV24 voice-api source in a user-owned Python virtual environment. It
requires Python 3.12, uv, and access to that source checkout; it does not
download the source or install global dependencies. Example from the
repository root (replace the path with your trusted checkout):

    powershell -NoProfile -File scripts/setup_local_voice.ps1 -Source C:/path/to/lv24/voice-api -Prepare

Preparing explicitly downloads the requirements and Whisper Small weights.
The helper defaults to %LOCALAPPDATA%/LV24/WhatIsThis/voice-runtime;
-DataDir overrides this location. -PrepareOnly installs and validates
without running a server. Subsequent invocations without -Prepare use the
existing environment and model offline. The original source requirements
pin direct packages, not the entire Python dependency graph.

The foreground server binds only 127.0.0.1:3792 (override with -Port);
Ctrl+C stops it. Configure the displayed /transcribe URL in Voice settings,
enable local transcription, save, and choose Check local service.
This sends only a bounded GET /health (or /api/voice/health for the
corresponding endpoint path), never audio. A 503 reports an unloaded
model rather than readiness; redirects and changed saved settings are
refused. There is no automatic microphone permission or server startup.

The helper's -PrepareOnly path was tested using the previously prepared
isolated runtime and cached Whisper Small model. The original live STT
test established actual English transcription; this readiness check is
not a new physical microphone or TTS playback test.

## Managed local Whisper (Windows x64)

Select **Managed local Whisper**, enable local transcription and save. Use
**Check engine status**, then **Install engine** and confirm the download.
The installer needs a trusted uv executable on PATH (Python 3.12 is acquired
if absent); it creates a user-owned, versioned cache environment. It uses
the embedded hash-locked Windows x64 wheel requirements and the exact
Systran/faster-whisper-small snapshot, revision
2ec96c5472da50d38d40c0cfe0602af2e94b4c8a. The four model files are verified
before loading. The model download is about 486 MB; Python, wheels and caches
require additional storage. No global packages are installed. Installation
does not start recording or change the saved settings.

Choose **Start engine** after installation. The persistent CPU INT8 worker
uses four threads and private stdin/stdout pipes. There is no listening
socket or audio file, no cloud STT and no model download during inference.
The app accepts only bounded, known recording formats. Recordings are
decoded in memory, limited to 90 seconds of decoded samples, and the same
60-second UI / 120-second inference limits apply. An error, cancellation
or malformed response discards the worker; check status and start again.
Stop explicitly, disable voice or switch to external service to release
the owned worker. A Windows pipe watcher exits when the parent pipe closes,
including while native inference is running. External services are not
stopped by these actions.

The runtime cache lives under AppPaths.cache_dir/managed-voice; the
versioned environment is separated from the shared Python/wheel/model
cache. Interrupted installations lack the completion marker and can be
retried explicitly. The runtime and uv must be trusted; this is not an
OS sandbox. No GPU backend, automatic uv installation, physical mic
quality or actual multilingual recognition claims are made.

The opt-in test uses an isolated root and a synthetic WAV (no user audio):

    $env:WIT_MANAGED_VOICE_TEST_ROOT = "<isolated test directory>"
    $env:WIT_LIVE_STT_WAV = "<synthetic WAV saying This is a local test of the assistant>"
    cargo test -p wit-core --lib live_managed_voice -- --ignored --nocapture

The external loopback Voice API and setup_local_voice.ps1 remain supported.

### Managed voice acceptance (Windows, 2026-12-03)

An isolated installation using the committed wheel lock and pinned model
snapshot completed successfully. The first startup experiment revealed a
Windows stdin lock conflict during native module import; the final worker
uses nonblocking PeekNamedPipe polling before reading available bytes.
The live Rust opt-in test installed/validated the runtime, started the real
worker, recognized the synthetic English WAV (2333 ms inference), and
stopped it. No orphan worker remained.

The production WhatIsThis.exe was built with Tauri, not the Vite dev server.
The native WebView2 test then fed actual synthetic WebM/Opus audio through
MediaRecorder's test double, the production UI, real Tauri IPC, Rust and
the pinned Whisper worker. It observed the transcript in the editable
draft, zero HTTP audio uploads, zero model requests, one microphone-track
release and successful explicit stop. Layout checks passed at 640, 760,
900 and 1200 CSS pixels. This is not a physical microphone or multilingual
quality test.

Reproduce with the already prepared isolated test root named
wit-managed-voice-e2e-<suffix>, a synthetic WebM/Opus encoding of the
same English sample, and the production binary:

    $env:WIT_TEST_MANAGED_VOICE = "1"
    $env:WIT_TEST_PRODUCTION = "1"
    $env:WIT_TEST_MANAGED_VOICE_CACHE = "<isolated root>/cache"
    $env:WIT_TEST_MANAGED_VOICE_WEBM = "<synthetic WebM file>"
    node scripts/capture_desktop_docs.mjs target/release/WhatIsThis.exe <isolated screenshots directory>

The test refuses roots with an existing config.toml, voice.json or mcp.json
and uses the prepared cache directly, not a junction or a relocated venv.
