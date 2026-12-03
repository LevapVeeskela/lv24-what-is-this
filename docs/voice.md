# Voice input and read-aloud

Available on the MCP assistant development branch, not in the published
v0.1.2 release.

## Speech to text (STT)

The implementation follows the LV24 voice-api contract. Open the microphone
panel beside the chat input, enable local transcription, enter the service
endpoint and choose Auto, English, Russian or Chinese. Save the configuration
before recording. The default endpoint is http://127.0.0.1:3792/transcribe.

Run a trusted, compatible local voice-api service separately. In the LV24
source tree, see voice-api/README.md and its requirements/Dockerfile for the
faster-whisper service and model setup. The app does not install or launch
Whisper, download speech models, or send audio to lv24.by. A remote public URL,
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

## Verification

- Frontend: 138 tests, all passed. Synthetic recording, cancellation, stale
  transcript refusal, explicit speech action and local-voice fallback tested.
- Rust: three voice contract tests passed (configuration, bounded multipart,
  disabled/redirect refusal); Clippy, lint, typecheck and build passed.
- Windows native WebView2: synthetic MediaRecorder input (no physical mic)
  traversed real Tauri IPC and Rust HTTP to a local deterministic STT fixture.
  Exactly one upload after Stop and transcribe, no model request, transcript
  entered the draft, microphone tracks released. Layout passed at 640, 760,
  900 and 1200 CSS pixels.

The actual faster-whisper service was not running locally, and installed
speech synthesis voice playback/physical microphone permissions have not been
verified. These tests do not establish recognition or pronunciation quality.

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
