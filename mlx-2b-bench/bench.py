import gc
import json
import time
from pathlib import Path
import mlx.core as mx
from mlx_lm import load, stream_generate

MODELS = [
    # "mlx-community/Qwen3.5-2B-MLX-4bit",
    "mlx-community/gemma-4-e2b-it-4bit",
    "mlx-community/bitnet-b1.58-2B-4T-4bit",
    # Uncomment after closing heavy apps / raising wired_limit_mb:
    # "LiquidAI/LFM2.5-24B-A2B-MLX-4bit",
]

PROMPT = (
    "Write a concise Rust function that implements a lock-free ring buffer "
    "for single-producer single-consumer (SPSC) byte streaming, then explain "
    "the memory ordering choices in 3 bullet points."
)
MAX_TOKENS = 256


def bench_model(repo_id: str) -> dict:
    mx.reset_peak_memory()
    t_load0 = time.perf_counter()
    model, tokenizer = load(repo_id)
    load_s = time.perf_counter() - t_load0

    messages = [{"role": "user", "content": PROMPT}]
    if hasattr(tokenizer, "apply_chat_template") and tokenizer.chat_template:
        prompt = tokenizer.apply_chat_template(
            messages, tokenize=False, add_generation_prompt=True
        )
    else:
        prompt = PROMPT

    t0 = time.perf_counter()
    ttft_s = None
    tokens = 0
    chunks = []

    for resp in stream_generate(model, tokenizer, prompt=prompt, max_tokens=MAX_TOKENS):
        if ttft_s is None:
            ttft_s = time.perf_counter() - t0
        tokens += 1
        chunks.append(resp.text)

    total_s = time.perf_counter() - t0
    gen_s = max(total_s - (ttft_s or 0.0), 1e-6)
    peak_gb = mx.get_peak_memory() / (1024 ** 3)

    result = {
        "model": repo_id,
        "load_s": round(load_s, 2),
        "ttft_s": round(ttft_s or 0.0, 3),
        "tokens": tokens,
        "gen_tok_s": round(tokens / gen_s, 2),
        "peak_metal_gb": round(peak_gb, 2),
        "sample": "".join(chunks)[:240],
    }

    del model, tokenizer
    gc.collect()
    mx.clear_cache()
    return result


def main():
    out_path = Path("results/bench.jsonl")
    out_path.parent.mkdir(parents=True, exist_ok=True)

    for repo_id in MODELS:
        print(f"\n=== Benchmarking {repo_id} ===")
        try:
            res = bench_model(repo_id)
            print(
                f"Load: {res['load_s']}s | TTFT: {res['ttft_s']}s | "
                f"Gen: {res['gen_tok_s']} tok/s | Peak Metal: {res['peak_metal_gb']} GB"
            )
            with out_path.open("a") as f:
                f.write(json.dumps(res) + "\n")
        except Exception as e:
            print(f"FAILED {repo_id}: {e}")


if __name__ == "__main__":
    main()
