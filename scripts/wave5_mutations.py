#!/usr/bin/env python3
"""Targeted mutation campaign in a disposable archive, never in the main tree."""
import argparse
import io
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile

MUTANTS = [
    ("embedding dimensions", "wit-core", "malformed_embeddings_fail_closed",
     "crates/wit-core/src/providers/local_inference.rs",
     "if dimensions.is_some_and(|n| n != values.len()) {", "if false {"),
    ("token boundary", "wit-core", "tokenizer_uses_template_and_validates_window",
     "crates/wit-core/src/providers/local_inference.rs",
     "if count.saturating_add(output as usize) > window as usize {",
     "if count.saturating_add(output as usize) >= window as usize {"),
    ("history compaction disabled", "wit-core", "compaction_preserves_recent_pairs_and_utf8_and_fits_budget",
     "crates/wit-core/src/chat.rs",
     "while pos >= systems + 2 && compacted < 16 {", "while pos >= systems + 2 && compacted > 0 {"),
    ("direct roots sent to embeddings", "wit-core", "reranks_without_sending_secret_or_direct_files",
     "crates/wit-core/src/context/semantic.rs",
     "file.status != WalkStatus::Text || root.is_some_and(|r| r.is_root)", "file.status != WalkStatus::Text"),
    ("ancestor symlink traversal", "wit-contract", "rejects_nonfollowed_final_symlink_and_fifo",
     "crates/wit-contract/src/safe_file.rs",
     "OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC",
     "OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC"),
    ("provider cache scope ignored", "wit-core", "endpoint_switch_never_serves_old_or_unscoped_entries",
     "crates/wit-core/src/providers/models_cache.rs",
     ".filter(|entry| entry.scope == scope)", ".filter(|_| true)"),
]

def run(root, env, package, test):
    result=subprocess.run(["cargo","test","-p",package,"--lib","--offline","--locked","-j","3",test,"--quiet"],
                          cwd=root,env=env,text=True,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=300)
    return result.returncode,result.stdout

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--repo",type=Path,default=Path("."))
    parser.add_argument("--revision",default="HEAD")
    parser.add_argument("--target-dir",required=True,type=Path)
    args=parser.parse_args()
    env=os.environ.copy()
    env["CARGO_TARGET_DIR"]=str(args.target_dir.expanduser().resolve())
    archive=subprocess.check_output(["git","-C",str(args.repo),"archive","--format=tar",args.revision])
    killed=0
    with tempfile.TemporaryDirectory(prefix="wit-mutations-") as d:
        root=Path(d)
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(root,filter="data")
        for name,package,test,path,old,new in MUTANTS:
            if package=="wit-contract" and os.name!="posix":
                print(f"SKIP {name}: Unix-only",flush=True)
                continue
            code,output=run(root,env,package,test)
            if code or "1 passed" not in output:
                print(f"BASELINE FAILED {name}\n{output[-3000:]}",flush=True)
                return 1
            source=root/path
            original=source.read_text(encoding="utf-8")
            if original.count(old)!=1:
                print(f"INVALID MUTANT {name}: expected unique anchor",flush=True)
                return 1
            try:
                source.write_text(original.replace(old,new),encoding="utf-8")
                code,output=run(root,env,package,test)
                if code and "test result: FAILED" in output:
                    killed+=1
                    print(f"KILLED {name}",flush=True)
                else:
                    print(f"NOT KILLED {name} ({code})\n{output[-3000:]}",flush=True)
                    return 1
            finally:
                source.write_text(original,encoding="utf-8")
    expected=len(MUTANTS)-(os.name!="posix")
    print(f"MUTATIONS={killed}/{expected}",flush=True)
    return int(killed!=expected)

if __name__=="__main__":
    raise SystemExit(main())
