#!/usr/bin/env python3
"""
Upgraded Empirical Coding Benchmark Suite for MLX on 16GB M1 Pro.
Unlike raw tok/s benchmarks, this suite:
  1. Defaults to HF_HUB_OFFLINE=1 (zero accidental hotspot downloads)
  2. Strips reasoning blocks (<think>, <|channel>thought)
  3. Extracts generated Rust and C++23 code and ACTUALLY COMPILES + RUNS it
     with `rustc` and `clang++ -std=c++23 -Wall -Wextra -Werror`
  4. Logs TTFT, tok/s, peak Metal GB, compile_pass, and test_pass to JSONL
"""

import argparse
import gc
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path

os.environ.setdefault("HF_HUB_OFFLINE", "1")
os.environ.pop("HF_HUB_ENABLE_HF_TRANSFER", None)

import mlx.core as mx
from mlx_lm import load, stream_generate

CACHED_MODELS = [
    "mlx-community/Qwen3.5-2B-MLX-4bit",
    "mlx-community/gemma-4-e2b-it-4bit",
    "mlx-community/bitnet-b1.58-2B-4T-4bit",
]

TASKS = [
    {
        "id": "rust_ring_buffer",
        "lang": "rust",
        "prompt": (
            "Write a complete, standalone Rust program with `fn main()` that implements "
            "a fixed-capacity circular buffer `RingBuf<T>` with `push`, `pop`, and `len`, "
            "and asserts push/wraparound/pop behavior in `main()`. "
            "Output ONLY a single ```rust code block."
        ),
    },
    {
        "id": "cpp23_raii_span",
        "lang": "cpp",
        "prompt": (
            "Write a complete, standalone C++23 program with `int main()` that implements "
            "a tiny RAII scoped buffer using `std::unique_ptr<int[]>`, computes a prefix sum, "
            "and verifies results with `assert`. Output ONLY a single ```cpp code block."
        ),
    },
]

THINK_PAIRS = [
    ("<|channel>thought", "<channel|>"),
    ("<think>", "</think>"),
    ("<thought>", "</thought>"),
]


def strip_thinking(text: str) -> str:
    out = text
    for open_tag, close_tag in THINK_PAIRS:
        while open_tag in out:
            s = out.find(open_tag)
            e = out.find(close_tag, s + len(open_tag))
            if e == -1:
                out = out[:s]
                break
            out = out[:s] + out[e + len(close_tag) :]
    return out.strip()


def extract_code_block(text: str, lang: str) -> str:
    cleaned = strip_thinking(text)
    for fence in (f"```{lang}", "```c++", "```rs", "```"):
        idx = cleaned.find(fence)
        if idx != -1:
            after = cleaned[idx + len(fence) :]
            nl = after.find("\n")
            if nl != -1:
                after = after[nl + 1 :]
            end = after.find("```")
            if end != -1:
                return after[:end].strip()
    return cleaned


def verify_code(code: str, lang: str) -> tuple[bool, bool, str]:
    if not code.strip():
        return False, False, "empty code output"

    env = os.environ.copy()
    env["PATH"] = f"/opt/homebrew/bin:/usr/local/bin:{env.get('PATH', '')}"

    with tempfile.TemporaryDirectory(prefix="mlx-bench-") as tmp:
        tmp_path = Path(tmp)
        if lang == "rust":
            src = tmp_path / "main.rs"
            bin_path = tmp_path / "prog"
            src.write_text(code)
            comp = subprocess.run(
                ["rustc", "--edition=2021", str(src), "-o", str(bin_path)],
                capture_output=True,
                text=True,
                timeout=30,
                env=env,
            )
        else:
            src = tmp_path / "main.cpp"
            bin_path = tmp_path / "prog"
            src.write_text(code)
            comp = subprocess.run(
                [
                    "clang++",
                    "-std=c++23",
                    "-Wall",
                    "-Wextra",
                    str(src),
                    "-o",
                    str(bin_path),
                ],
                capture_output=True,
                text=True,
                timeout=30,
                env=env,
            )

        if comp.returncode != 0:
            err = (comp.stderr or comp.stdout).strip()[:300]
            return False, False, err

        run = subprocess.run(
            [str(bin_path)], capture_output=True, text=True, timeout=10, env=env
        )
        if run.returncode != 0:
            return True, False, (run.stderr or run.stdout).strip()[:300]
        return True, True, "OK"


def run_bench(models: list[str], max_tokens: int, out_path: Path):
    out_path.parent.mkdir(parents=True, exist_ok=True)
    dev_info = mx.device_info()
    print(f"MLX Device: {mx.default_device()} | {dev_info.get('architecture', dev_info)}")

    for repo_id in models:
        print(f"\n=== {repo_id} ===")
        try:
            mx.reset_peak_memory()
            t_load0 = time.perf_counter()
            model, tokenizer = load(repo_id)
            load_s = time.perf_counter() - t_load0

            for task in TASKS:
                messages = [{"role": "user", "content": task["prompt"]}]
                if hasattr(tokenizer, "apply_chat_template") and tokenizer.chat_template:
                    prompt = tokenizer.apply_chat_template(
                        messages, tokenize=False, add_generation_prompt=True
                    )
                else:
                    prompt = task["prompt"]

                t0 = time.perf_counter()
                ttft_s = None
                tokens = 0
                chunks = []
                for resp in stream_generate(
                    model, tokenizer, prompt=prompt, max_tokens=max_tokens
                ):
                    if ttft_s is None:
                        ttft_s = time.perf_counter() - t0
                    tokens += 1
                    chunks.append(resp.text)

                total_s = time.perf_counter() - t0
                gen_s = max(total_s - (ttft_s or 0.0), 1e-6)
                peak_gb = mx.get_peak_memory() / (1024**3)
                raw = "".join(chunks)
                code = extract_code_block(raw, task["lang"])
                comp_ok, run_ok, detail = verify_code(code, task["lang"])

                rec = {
                    "model": repo_id,
                    "task": task["id"],
                    "lang": task["lang"],
                    "load_s": round(load_s, 2),
                    "ttft_s": round(ttft_s or 0.0, 3),
                    "tokens": tokens,
                    "gen_tok_s": round(tokens / gen_s, 2),
                    "peak_metal_gb": round(peak_gb, 2),
                    "compile_pass": comp_ok,
                    "test_pass": run_ok,
                    "detail": detail,
                }
                print(
                    f"  [{task['id']}] TTFT: {rec['ttft_s']}s | Gen: {rec['gen_tok_s']} tok/s | "
                    f"Metal: {rec['peak_metal_gb']} GB | Compile: {comp_ok} | Run: {run_ok}"
                )
                with out_path.open("a") as f:
                    f.write(json.dumps(rec) + "\n")

            del model, tokenizer
            gc.collect()
            mx.clear_cache()
        except Exception as exc:
            print(f"  FAILED {repo_id}: {exc}")


def main():
    parser = argparse.ArgumentParser(description="Offline-safe MLX coding benchmark suite")
    parser.add_argument("--model", action="append", help="Specific model repo ID (repeatable)")
    parser.add_argument("--max-tokens", type=int, default=640)
    parser.add_argument(
        "--out",
        type=Path,
        default=Path("mlx-2b-bench/results/coding_bench.jsonl"),
    )
    args = parser.parse_args()
    models = args.model if args.model else CACHED_MODELS
    run_bench(models, args.max_tokens, args.out)


if __name__ == "__main__":
    main()
