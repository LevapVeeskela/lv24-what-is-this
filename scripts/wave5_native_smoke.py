#!/usr/bin/env python3
"""Windows WebView2/UIA smoke against an isolated synthetic provider."""
import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time
import urllib.request

class FixtureHandler(BaseHTTPRequestHandler):
    requests=0
    def log_message(self,*args):
        pass
    def do_GET(self):
        if self.path!="/v1/models":
            self.send_error(404)
            return
        data=json.dumps({"data":[{"id":"native"}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type","application/json")
        self.send_header("Content-Length",str(len(data)))
        self.end_headers()
        self.wfile.write(data)
    def do_POST(self):
        size=int(self.headers.get("Content-Length","0"))
        if self.path!="/v1/chat/completions" or not 0<size<1024*1024:
            self.send_error(400)
            return
        body=json.loads(self.rfile.read(size))
        text=json.dumps(body.get("messages",[]))
        if "NATIVE_FIXTURE_CONTEXT" not in text or "What color is the marker?" not in text:
            self.send_error(400)
            return
        type(self).requests+=1
        data=('data: {"choices":[{"delta":{"content":"NATIVE_FIXTURE_ANSWER_BLUE"}}]}\n\n'
              'data: {"choices":[],"usage":{"prompt_tokens":20,"completion_tokens":4}}\n\n'
              'data: [DONE]\n\n').encode()
        self.send_response(200)
        self.send_header("Content-Type","text/event-stream")
        self.send_header("Content-Length",str(len(data)))
        self.end_headers()
        self.wfile.write(data)

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--exe",required=True,type=Path)
    args=parser.parse_args()
    repo=Path(__file__).resolve().parent.parent
    exe=args.exe.resolve()
    assert exe.is_file()
    with socket.socket() as probe:
        probe.bind(("127.0.0.1",1420))
    with tempfile.TemporaryDirectory(prefix="wit-native-") as d, ThreadingHTTPServer(("127.0.0.1",0),FixtureHandler) as server:
        root=Path(d)
        fixture=root/"marker.txt"
        fixture.write_text("NATIVE_FIXTURE_CONTEXT The marker is blue.",encoding="utf-8")
        (root/"config.toml").write_text(
            f'default_provider="live"\n[ui]\nlocale="en"\ntheme="system"\n'
            f'[providers.live]\nkind="openai_compat"\nlabel="Native fixture"\n'
            f'base_url="http://127.0.0.1:{server.server_port}/v1"\nmodel="native"\napi_key="none"\n'
            f'context_window=4096\nmax_output_tokens=128\n',encoding="utf-8")
        thread=threading.Thread(target=server.serve_forever,daemon=True)
        thread.start()
        with (root/"vite.log").open("wb") as log:
            vite=subprocess.Popen(["node",str(repo/"apps/desktop/node_modules/vite/bin/vite.js"),
                                   "--host","localhost","--port","1420","--strictPort"],
                                  cwd=repo/"apps/desktop",stdout=log,stderr=subprocess.STDOUT)
            try:
                deadline=time.monotonic()+30
                opener=urllib.request.build_opener(urllib.request.ProxyHandler({}))
                while True:
                    if vite.poll() is not None: raise RuntimeError("Vite exited")
                    try:
                        with opener.open("http://localhost:1420",timeout=2): break
                    except OSError: pass
                    if time.monotonic()>deadline: raise RuntimeError("Vite startup timeout")
                    time.sleep(.25)
                subprocess.run(["powershell.exe","-NoProfile","-File",str(repo/"scripts/wave5_native_smoke.ps1"),
                                "-Exe",str(exe),"-Fixture",str(fixture),"-ConfigDir",str(root)],
                               check=True,timeout=140)
                assert FixtureHandler.requests==1, FixtureHandler.requests
                print("NATIVE_E2E=PASS",flush=True)
            finally:
                if vite.poll() is None:
                    vite.terminate()
                    vite.wait(timeout=10)
                server.shutdown()

if __name__=="__main__":
    main()
