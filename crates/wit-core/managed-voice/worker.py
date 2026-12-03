"""Private, bounded stdio worker for the managed local speech engine.

No socket, no audio file, no user-supplied paths, no transcript logging.
The parent owns stdin/stdout. EOF terminates the process even during inference.
"""
import base64
import hashlib
import io
import json
import os
import queue
import sys
import threading

MODEL_REPO = "Systran/faster-whisper-small"
MODEL_REV = "2ec96c5472da50d38d40c0cfe0602af2e94b4c8a"
FILES = ["config.json", "model.bin", "tokenizer.json", "vocabulary.txt"]
MAX_AUDIO = 5 * 1024 * 1024 - 4096
MAX_LINE = 4 * ((MAX_AUDIO + 2) // 3) + 4096
MAX_SAMPLES = 90 * 16000


def model_path(download=False):
    from huggingface_hub import snapshot_download
    path = snapshot_download(
        repo_id=MODEL_REPO, revision=MODEL_REV, allow_patterns=FILES,
        cache_dir=os.environ["WIT_VOICE_MODELS"], local_files_only=not download,
        token=False, max_workers=2,
    )
    from pathlib import Path
    root = Path(path)
    expected = {
        "config.json": (2370, "e5047537059bd8f182d9ca64c470201585015187"),
        "model.bin": (483546902, "3e305921506d8872816023e4c273e75d2419fb89b24da97b4fe7bce14170d671"),
        "tokenizer.json": (2203239, "7818adb6de9fa3064d3ff81226fdd675be1f6344"),
        "vocabulary.txt": (459861, "c9074644d9d1205686f16d411564729461324b75"),
    }
    for name, (size, digest) in expected.items():
        file = root / name
        if file.stat().st_size != size:
            raise ValueError("model_size")
        # SHA-256 for LFS model bytes, Git blob SHA-1 for small metadata.
        h = hashlib.sha256() if len(digest) == 64 else hashlib.sha1()
        if len(digest) == 40:
            h.update(f"blob {size}\0".encode("ascii"))
        with file.open("rb") as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                h.update(chunk)
        if h.hexdigest() != digest:
            raise ValueError("model_digest")
    return path


def load_model(path):
    from faster_whisper import WhisperModel
    return WhisperModel(path, device="cpu", compute_type="int8", cpu_threads=4,
                        local_files_only=True)


def decode_audio(data, mime):
    import av
    import numpy as np
    resample = av.AudioResampler(format="s16", layout="mono", rate=16000)
    chunks = []
    size = 0

    def add(frames):
        nonlocal size
        for frame in frames:
            samples = frame.to_ndarray().reshape(-1)
            size += len(samples)
            if size > MAX_SAMPLES:
                raise ValueError("too_long")
            chunks.append(samples)

    formats = {"audio/webm": "matroska", "audio/ogg": "ogg", "audio/mp4": "mov", "audio/wav": "wav"}
    demuxer = formats.get(mime.split(";", 1)[0])
    if not demuxer:
        raise ValueError("invalid_format")
    with av.open(io.BytesIO(data), mode="r", format=demuxer, options={"protocol_whitelist": "pipe", "enable_drefs": "0", "use_absolute_path": "0"}) as container:
        if not container.streams.audio:
            raise ValueError("invalid_audio")
        for frame in container.decode(audio=0):
            add(resample.resample(frame))
        add(resample.resample(None))
    if not chunks:
        raise ValueError("invalid_audio")
    return np.concatenate(chunks).astype(np.float32) / 32768.0


def transcribe(model, request):
    if not isinstance(request, dict) or set(request) != {"audio", "language", "mime"}:
        raise ValueError("invalid_request")
    lang = request["language"]
    if lang not in ("auto", "ru", "en", "zh"):
        raise ValueError("invalid_language")
    encoded = request["audio"]
    if not isinstance(encoded, str) or len(encoded) > MAX_LINE:
        raise ValueError("too_large")
    data = base64.b64decode(encoded, validate=True)
    if not data or len(data) > MAX_AUDIO:
        raise ValueError("too_large")
    segments, _ = model.transcribe(decode_audio(data, request["mime"]),
                                   language=None if lang == "auto" else lang,
                                   beam_size=5, vad_filter=True)
    text = ""
    for segment in segments:
        text += segment.text
        if len(text.encode("utf-8")) > 32000:
            raise ValueError("too_large")
    text = text.strip()
    if not text:
        raise ValueError("empty_transcript")
    return text


def emit(value):
    sys.stdout.write(json.dumps(value, ensure_ascii=True, separators=(",", ":")) + "\n")
    sys.stdout.flush()


def watch_pipe(pending=None):
    """Poll the Windows anonymous pipe without holding the CRT stdin lock."""
    import ctypes
    import msvcrt
    import time
    from ctypes import wintypes
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    peek = kernel.PeekNamedPipe
    peek.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD,
                     ctypes.c_void_p, ctypes.POINTER(wintypes.DWORD), ctypes.c_void_p]
    peek.restype = wintypes.BOOL
    handle = msvcrt.get_osfhandle(0)
    available = wintypes.DWORD()
    data = bytearray()
    while True:
        if not peek(handle, None, 0, None, ctypes.byref(available), None):
            os._exit(1)
        if not available.value:
            time.sleep(0.05)
            continue
        if pending is None:
            os._exit(1)
        chunk = os.read(0, min(available.value, 65536))
        if not chunk:
            os._exit(1)
        data.extend(chunk)
        if len(data) > MAX_LINE:
            os._exit(1)
        if b"\n" in data:
            if not data.endswith(b"\n") or data.count(b"\n") != 1:
                os._exit(1)
            try:
                pending.put_nowait(bytes(data))
            except queue.Full:
                os._exit(1)
            data.clear()


def run_worker():
    pending = queue.Queue(maxsize=1)
    threading.Thread(target=watch_pipe, args=(pending,), daemon=True).start()
    model = load_model(model_path())
    emit({"ready": True, "model": "small"})
    while True:
        raw = pending.get()
        try:
            text = transcribe(model, json.loads(raw))
            emit({"text": text})
        except Exception:
            emit({"error": "transcription_failed"})


if __name__ == "__main__":
    if os.name == "nt":
        import msvcrt
        msvcrt.setmode(0, os.O_BINARY)
    try:
        if sys.argv[1:] == ["prepare"]:
            threading.Thread(target=watch_pipe, daemon=True).start()
            load_model(model_path(download=True))
        elif sys.argv[1:] == ["worker"]:
            run_worker()
        else:
            sys.exit(2)
    except Exception:
        sys.exit(1)
