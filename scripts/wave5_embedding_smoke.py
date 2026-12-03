#!/usr/bin/env python3
"""Opt-in smoke of semantic ranking with an existing local embedding GGUF."""
import argparse
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time

from wave5_live_smoke import local_json,run_cli

class ChatFixture(BaseHTTPRequestHandler):
    calls=0
    def log_message(self,*args):
        pass
    def do_POST(self):
        size=int(self.headers.get("Content-Length","0"))
        if self.path!="/v1/chat/completions" or not 0<size<1024*1024:
            self.send_error(400)
            return
        body=json.loads(self.rfile.read(size))
        messages=json.dumps(body["messages"])
        if "RELEVANT_FIXTURE" not in messages or "IRRELEVANT_FIXTURE" in messages or "SECRET_FIXTURE" in messages:
            print("SELECTED_FIXTURE",messages,flush=True)
            self.send_error(400,"incorrect selected context")
            return
        type(self).calls+=1
        data=b'data: {"choices":[{"delta":{"content":"ranked"}}]}\n\ndata: [DONE]\n\n'
        self.send_response(200)
        self.send_header("Content-Type","text/event-stream")
        self.send_header("Content-Length",str(len(data)))
        self.end_headers()
        self.wfile.write(data)

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--server",default="llama-server")
    parser.add_argument("--model",required=True,type=Path)
    parser.add_argument("--cli",required=True,type=Path)
    args=parser.parse_args()
    assert args.model.is_file() and args.cli.is_file()
    with socket.socket() as listener:
        listener.bind(("127.0.0.1",0))
        port=listener.getsockname()[1]
    base=f"http://127.0.0.1:{port}"
    alias=f"wit-embedding-{os.getpid()}"
    env={k:v for k,v in os.environ.items() if not k.startswith("LLAMA_ARG_")}
    with tempfile.TemporaryDirectory(prefix="wit-embedding-") as directory, ThreadingHTTPServer(("127.0.0.1",0),ChatFixture) as chat:
        root=Path(directory)
        env["WIT_CONFIG_DIR"]=str(root)
        env["WIT_NO_UPDATE"]="1"
        corpus=root/"corpus"
        corpus.mkdir()
        for name,text in [
            ("a.txt","IRRELEVANT_FIXTURE A gardener waters roses, tulips and vegetable plants."),
            ("b.txt","RELEVANT_FIXTURE The password is checked against a salted hash before a session is issued."),
            ("c.txt","IRRELEVANT_FIXTURE The pianist practices scales and plays a concert."),
            (".env","SECRET_FIXTURE credential validation password login"),
        ]:
            (corpus/name).write_text(text,encoding="utf-8")
        (root/"config.toml").write_text(
            f'default_provider="chat"\n[context]\nmax_file_bytes=131072\nmax_total_bytes=1048576\nmax_files=1\n'
            f'use_gitignore=true\nfollow_symlinks=false\nskip_secret_files=true\nextra_ignore=[]\n'
            f'[providers.chat]\nkind="openai_compat"\nlabel="Chat fixture"\n'
            f'base_url="http://127.0.0.1:{chat.server_port}/v1"\nmodel="chat"\napi_key="none"\n'
            f'[providers.embed]\nkind="openai_compat"\nlabel="Embedding fixture"\nbase_url="{base}/v1"\n'
            f'model="{alias}"\napi_key="none"\n',encoding="utf-8")
        threading.Thread(target=chat.serve_forever,daemon=True).start()
        with (root/"server.log").open("wb") as log:
            server=subprocess.Popen([args.server,"-m",str(args.model),"-ngl","0","-t","8","-c","4096","-np","1",
                                     "--host","127.0.0.1","--port",str(port),"--alias",alias,
                                     "--embedding","--pooling","cls","--no-warmup"],
                                    env=env,stdout=log,stderr=subprocess.STDOUT)
            try:
                deadline=time.monotonic()+90
                while True:
                    if server.poll() is not None: raise RuntimeError("embedding server exited")
                    try:
                        if local_json(base,"/health").get("status")=="ok": break
                    except (OSError,ValueError): pass
                    if time.monotonic()>=deadline: raise RuntimeError("embedding startup timed out")
                    time.sleep(.5)
                assert local_json(base,"/v1/models")["data"][0]["id"]==alias
                import math
                texts=["Where are user credentials validated?"]+[(corpus/n).read_text(encoding="utf-8") for n in ["a.txt","b.txt","c.txt"]]
                result_vectors=local_json(base,"/v1/embeddings",{"model":alias,"input":texts})["data"]
                vectors=[item["embedding"] for item in sorted(result_vectors,key=lambda v:v["index"])]
                query=vectors[0]
                scores=[sum(a*b for a,b in zip(query,v))/(math.sqrt(sum(a*a for a in query))*math.sqrt(sum(b*b for b in v))) for v in vectors[1:]]
                print("COSINE",scores,flush=True)
                result=json.loads(run_cli(args.cli,env,"ask","--embedding-provider","embed","--json","-q",
                    "Where are user credentials validated?",corpus))
                assert result["answer"]=="ranked" and ChatFixture.calls==1
                files=result["context"]["files"]
                assert any(f["path"]=="b.txt" and f["status"]=="included" for f in files),files
                assert any(f["path"]==".env" and f["status"]=={"skipped":"secret"} for f in files),files
                print("REAL_EMBEDDING_RANK=PASS",flush=True)
            except BaseException:
                log.flush()
                print((root/"server.log").read_text(encoding="utf-8",errors="replace")[-3500:],flush=True)
                raise
            finally:
                if server.poll() is None:
                    server.terminate()
                    try: server.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        server.kill()
                        server.wait(timeout=10)
                chat.shutdown()

if __name__=="__main__":
    main()
