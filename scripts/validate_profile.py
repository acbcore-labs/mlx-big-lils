"""Offline, tokenizer-only preflight for bounded-context MLX pilots."""
import argparse
import json
from pathlib import Path


def validate(model, window):
    from huggingface_hub import snapshot_download
    from mlx_lm.utils import load_tokenizer

    root = Path(snapshot_download(model, local_files_only=True))
    cfg = json.loads((root / "config.json").read_text())
    capacity = cfg.get("text_config", cfg).get("max_position_embeddings")
    if not capacity or window > capacity:
        raise ValueError(f"unverified window {window} for {model}, maximum {capacity}")
    tokenizer = load_tokenizer(root)
    if not tokenizer.has_chat_template:
        raise ValueError("missing model template")
    samples = ["", "π💡e\u0301\t\r\n" * 160, "def run(x): return x + 1\n" * 180,
               "\n".join(f"src/lib.rs:{i} error[E0308]: expected usize" for i in range(100))]
    reserve = max(512, (window+9)//10)
    overhead = []
    for sample in samples:
        for enabled in (False, True):
            messages = [{"role": "system", "content": "Implement the edit.\n" + sample},
                        {"role": "user", "content": "Return only code.\n" + sample[:64]}]
            tokens = tokenizer.apply_chat_template(messages, tokenize=True, add_generation_prompt=True,
                                                   enable_thinking=enabled, tools=None)
            size = sum(len(m["content"].encode()) for m in messages)
            overhead.append(len(tokens) - size)
    if max(overhead) > reserve:
        raise ValueError("chat template exceeds admission reserve")
    return dict(model=model, revision=root.name, window=window, model_capacity=capacity,
                max_sample_overhead=max(overhead), samples=len(overhead))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("model")
    parser.add_argument("window", type=int)
    parser.add_argument("metadata", type=Path)
    args = parser.parse_args()
    metadata = json.loads(args.metadata.read_text())
    metadata["tokenizer_check"] = validate(args.model, args.window)
    args.metadata.write_text(json.dumps(metadata, indent=2))
