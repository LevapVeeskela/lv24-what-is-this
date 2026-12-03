#!/usr/bin/env python3
"""Isolated CPU llama.cpp smoke using synthetic data and an existing GGUF."""
import argparse
import json
import os
from pathlib import Path
import queue
import socket
import subprocess
import tempfile
import threading
import time
import urllib.request

def local_json(base, path, body=None):
    raw = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(base + path, data=raw, headers={"Content-Type": "application/json"})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with opener.open(request, timeout=30) as response:
        return json.load(response)

def run_cli(cli, env, *args, input_text=None):
    result = subprocess.run([str(cli), *map(str,args)], env=env, input=input_text,
                            encoding="utf-8", capture_output=True, timeout=120)
    if result.returncode:
        raise RuntimeError(f"CLI failed ({result.returncode}): {result.stderr[:500]}")
    return result.stdout

def mcp_ask(cli, env, path):
    with subprocess.Popen([str(cli),"mcp"], env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                          text=True, encoding="utf-8", bufsize=1) as proc:
        lines=queue.Queue()
        def reader():
            for line in proc.stdout:
                lines.put(line)
            lines.put(None)
        threading.Thread(target=reader,daemon=True).start()
        def send(message):
            proc.stdin.write(json.dumps(message)+"\n")
            proc.stdin.flush()
        def receive(request_id):
            deadline=time.monotonic()+120
            while True:
                line=lines.get(timeout=max(0.1,deadline-time.monotonic()))
                if line is None:
                    raise RuntimeError("MCP ended prematurely")
                msg=json.loads(line)
                if msg.get("id")==request_id:
                    if "error" in msg: raise RuntimeError("MCP protocol error")
                    return msg["result"]
                if time.monotonic()>=deadline: raise RuntimeError("MCP timeout")
        try:
            send({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25",
                  "capabilities":{},"clientInfo":{"name":"wit-live-smoke","version":"1"}}})
            receive(1)
            send({"jsonrpc":"2.0","method":"notifications/initialized"})
            send({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"wit_ask",
                  "arguments":{"paths":[str(path)],"question":"What color is the marker? Reply with the color only.",
                  "local_tokenizer":True}}})
            result=receive(2)
            assert not result.get("isError"), "MCP tool failed"
            payload=result["structuredContent"]
            assert json.loads(result["content"][0]["text"])==payload
            assert "blue" in payload["answer"].lower() or "cobalt" in payload["answer"].lower(), payload["answer"]
            return payload["usage"]
        finally:
            proc.stdin.close()
            try: proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.terminate()
                proc.wait(timeout=10)

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--server",default="llama-server")
    parser.add_argument("--model",required=True,type=Path)
    parser.add_argument("--cli",required=True,type=Path)
    parser.add_argument("--threads",type=int,default=4)
    args=parser.parse_args()
    assert args.model.is_file() and args.cli.is_file()
    with socket.socket() as listener:
        listener.bind(("127.0.0.1",0))
        port=listener.getsockname()[1]
    base=f"http://127.0.0.1:{port}"
    alias=f"wit-live-{os.getpid()}"
    env={k:v for k,v in os.environ.items() if not k.startswith("LLAMA_ARG_")}
    with tempfile.TemporaryDirectory(prefix="wit-live-") as directory:
        root=Path(directory)
        env["WIT_CONFIG_DIR"]=str(root)
        env["WIT_NO_UPDATE"]="1"
        (root/"config.toml").write_text(f'default_provider = "live"\n[providers.live]\nkind = "openai_compat"\nlabel = "Live fixture"\nbase_url = "{base}/v1"\nmodel = "{alias}"\napi_key = "none"\ncontext_window = 4096\nmax_output_tokens = 128\n',encoding="utf-8")
        fixture=root/"marker.txt"
        fixture.write_text("The marker is cobalt blue.",encoding="utf-8")
        log=root/"server.log"
        with log.open("wb") as output:
            server=subprocess.Popen([args.server,"-m",str(args.model),"-ngl","0","-t",str(args.threads),
                                     "-c","4096","-np","1","--host","127.0.0.1","--port",str(port),
                                     "--alias",alias,"--no-warmup","--reasoning-budget","0"],
                                     env=env,stdout=output,stderr=subprocess.STDOUT)
            try:
                deadline=time.monotonic()+90
                while True:
                    if server.poll() is not None: raise RuntimeError("llama-server exited during startup")
                    try:
                        if local_json(base,"/health").get("status")=="ok": break
                    except (OSError,ValueError): pass
                    if time.monotonic()>=deadline: raise RuntimeError("llama-server startup timed out")
                    time.sleep(.5)
                assert local_json(base,"/v1/models")["data"][0]["id"]==alias
                messages=[{"role":"user","content":"Reply with the word blue."}]
                prompt=local_json(base,"/apply-template",{"messages":messages,"model":alias})["prompt"]
                count=len(local_json(base,"/tokenize",{"content":prompt,"add_special":True,"parse_special":True})["tokens"])
                direct=local_json(base,"/v1/chat/completions",{"model":alias,"messages":messages,"max_tokens":64,"temperature":0})
                actual=direct["usage"]["prompt_tokens"]
                print(f"TOKENIZER count={count} provider_usage={actual}",flush=True)
                assert count==actual, "server tokenizer and reported prompt usage disagree"
                result=json.loads(run_cli(args.cli,env,"ask","--local-tokenizer","--json","-q",
                    "What color is the marker? Reply with the color only.",fixture))
                assert "blue" in result["answer"].lower() or "cobalt" in result["answer"].lower(), result["answer"]
                assert result["usage"]["input_tokens"]>0
                print("CLI_REAL_GENERATION=PASS",json.dumps(result["usage"]),flush=True)
                output_text=run_cli(args.cli,env,"chat","--local-tokenizer","--compact-history",fixture,
                    input_text="What color is the marker? Reply with the color only.\n:quit\n")
                assert "blue" in output_text.lower() or "cobalt" in output_text.lower(),output_text
                print("CLI_CHAT=PASS",flush=True)
                print("MCP_REAL_GENERATION=PASS",json.dumps(mcp_ask(args.cli,env,fixture)),flush=True)
            except BaseException:
                output.flush()
                print(log.read_text(encoding="utf-8",errors="replace")[-3500:],flush=True)
                raise
            finally:
                if server.poll() is None:
                    server.terminate()
                    try: server.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        server.kill()
                        server.wait(timeout=10)
    print("LIVE_SMOKE=PASS")

if __name__=="__main__":
    main()
