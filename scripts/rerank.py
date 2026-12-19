#!/usr/bin/env python3
"""
Zero-download local semantic reranker using already-cached Hugging Face models
(`BAAI/bge-reranker-v2-m3`, `Alibaba-NLP/gte-reranker-modernbert-base`, or
`BAAI/bge-reranker-base`) with HF_HUB_OFFLINE=1 enforced.

Reads JSON on stdin:
  {"query": "...", "documents": [{"id": "src/a.rs", "text": "..."}], "top_k": 8}
Writes JSON on stdout:
  {"ok": true, "model": "...", "ranked": [{"id": "src/a.rs", "score": 0.94}]}
"""

import json
import os
import sys

os.environ["HF_HUB_OFFLINE"] = "1"
os.environ.pop("HF_HUB_ENABLE_HF_TRANSFER", None)

PREFERRED_MODELS = [
    "BAAI/bge-reranker-v2-m3",
    "Alibaba-NLP/gte-reranker-modernbert-base",
    "BAAI/bge-reranker-base",
]


def main():
    payload = json.loads(sys.stdin.read())
    query = payload.get("query", "")
    docs = payload.get("documents", [])
    top_k = int(payload.get("top_k", 8))

    if not docs or not query:
        print(json.dumps({"ok": True, "model": "none", "ranked": []}))
        return

    try:
        import torch
        from transformers import AutoModelForSequenceClassification, AutoTokenizer
    except ImportError as exc:
        print(
            json.dumps(
                {
                    "ok": False,
                    "error": f"transformers/torch not available in venv ({exc}); falling back to lexical ranking",
                }
            )
        )
        return

    device = "mps" if torch.backends.mps.is_available() else "cpu"
    model = None
    tokenizer = None
    chosen = None

    for repo in PREFERRED_MODELS:
        try:
            tokenizer = AutoTokenizer.from_pretrained(repo, local_files_only=True)
            model = AutoModelForSequenceClassification.from_pretrained(
                repo, local_files_only=True
            ).to(device)
            model.eval()
            chosen = repo
            break
        except Exception:
            continue

    if model is None or tokenizer is None:
        print(
            json.dumps(
                {
                    "ok": False,
                    "error": "no cached local reranker model could be loaded offline",
                }
            )
        )
        return

    pairs = [[query, d.get("text", "")[:1500]] for d in docs]
    with torch.no_grad():
        inputs = tokenizer(
            pairs, padding=True, truncation=True, max_length=512, return_tensors="pt"
        ).to(device)
        scores = model(**inputs, return_dict=True).logits.view(-1).float().cpu().tolist()

    ranked = sorted(
        [{"id": d["id"], "score": round(float(s), 4)} for d, s in zip(docs, scores)],
        key=lambda x: x["score"],
        reverse=True,
    )[:top_k]

    print(json.dumps({"ok": True, "model": chosen, "ranked": ranked}))


if __name__ == "__main__":
    main()
