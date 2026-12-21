# Agent memory. Separating retrieval from correction handling

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-16-raw-memory.md)

December 16, 2026

**Decision for this stage**. We keep the current retrieval model. In the ZeroAgent pilot we measure source hit rate, transition to the current version, and correctness of the final action separately. For permissions, a state check is performed at execution time. A permission phrase extracted from old correspondence does not grant permissions.

## Rationale

The [RAW-RAG paper](https://arxiv.org/abs/2610.30755) and [authors' code](https://github.com/Litmeb/RAW-RAG) propose preserving the original history, building overlapping windows with timestamps, searching by dense vectors, then refining the order with a cross-encoder. The question-answering model parses the event sequence. The authors report first place in six of seven test-and-model combinations. The [survey](https://arxiviq.substack.com/p/is-complex-agentic-memory-always) uses the available introductory part. A separate case matters for the agent: when the result of reading affects the action after a permission has been revoked.

[RuModernBertSmall](https://huggingface.co/MTSAIR/RuModernBertSmall) contains 34.4 million parameters, 21 layers, output 320, and supports up to 8192 positions. Pre-training on token recovery and distillation provide a foundation for ranking. We check simple mean pooling with a mask from the model card without fine-tuning. The next candidate for evaluation on a large corpus is a version trained on question-document pairs with hard negative examples.

## CPU experience

The [scenario](../../../eval/tools/dialogue_raw.py) contains 21 events, three projects, and 16 synthetic questions. There is a permission revocation, two format changes, a project change, a closed document, a historical snapshot, a query in another language, and an unrelated replacement. The [tests](../../../eval/tools/test_dialogue_raw.py) check visibility boundaries, the correction chain, a fork, and the absence of hints from the reference.

1. Before building windows, we keep all available events of a single project up to and including the specified number. Each window has two adjacent turns with a stride of one. The event number remains in the text. Score ties are resolved by window order.
2. For each ranker we take one or two top windows. The first branch receives the original IDs. In the second, each ID is replaced with the latest available version **only via explicit links** and duplicates are removed. Links come from the fixture, the model does not extract them. A fork stops the calculation. Positions for additional sources are not added, and the token count may differ.
3. "Full" means all required IDs are present. "Clean" additionally requires the absence of revoked IDs for the question topic. Question labels are used only in scoring. This is a test of evidence selection without a cross-encoder and without answer generation. The full RAW-RAG experiment and the production hybrid retrieval schema are not reproduced here.

| Ranking | Full, 1 window | Clean, 1 window | Clean, 1 window with links | Clean, 2 windows | Clean, 2 windows with links |
|---|---:|---:|---:|---:|---:|
| BM25 | 7 | 6 | 13 | 6 | 13 |
| MiniLM L6 int8 | 8 | 7 | 14 | 7 | 14 |
| BGE-M3 int8, CLS | 8 | 8 | 15 | 8 | 15 |
| RuModernBertSmall FP32, mean | 9 | 8 | 15 | 7 | 14 |

All values are from 16. For question 13, the first window with SQLite remains outdated across all four variants. The event about the migration to PostgreSQL does not contain a link to the replaced entry. Even two windows with both versions do not resolve the contradiction. An inference about the change with source verification or an explicit uncertainty marker is needed. For question 15, the second RuModernBertSmall window added an already incorrect fact.

The sample is selected to verify the mechanism. It contains many explicit links, the questions are interdependent, and the results do not estimate the share of successful tasks on real projects. It is not possible to conclude that the encoders are equivalent in quality or speed.

## Reproduction

```text
python -B -X utf8 eval/tools/dialogue_raw.py
python -B -X utf8 eval/tools/dialogue_raw.py --minilm .tmp/ci-models/minilm-l6-int8 --bge .tmp/ci-models/bge-m3-int8 --ru .tmp/ci-models/rumodernbert-d3a019b
python -B -X utf8 -m unittest discover -s eval/tools -p "test_dialogue*.py"
```

The first command works with the standard library. Additional models are connected independently from ready-made directories. There are no downloads at run time. ONNX requires numpy, onnxruntime, tokenizers, and the files model.onnx, tokenizer.json from the [build descriptions](../../../deploy/models.toml). For BGE, the hashes of two files were verified and the sparse head is disabled. For the [MTSAIR snapshot](https://huggingface.co/MTSAIR/RuModernBertSmall/tree/d3a019b2d1dab84c71763c9eb1bd29635bd0ee37), config.json, tokenizer.json, tokenizer_config.json, and model.safetensors were used, verified against the revision. Run on Python 3.13.11, PyTorch 2.11.0, Transformers 4.57.6 with RoPE parameter transfer and weight consistency check. Vectors are normalized, comparison is cosine, query and window limits are 128 and 256 tokens.

## Next checkpoint

* On independent RU/EN tasks, freeze the annotation and distribute projects entirely between development and acceptance testing. Under an equal token budget, compare baseline windows, current ZAM search, hybrid with reranker, and version resolution. Measure Recall@k, nDCG, evidence completeness, retracted facts, action fidelity, p95 latency, and memory. Test the no-answer case and conflicts when the latest version is unavailable. Repeat access control checks on every source read.
* For [WeMM-Embedding](https://github.com/Tencent/WeMM-Embedding) and the [Tencent collection](https://huggingface.co/collections/tencent/wemm-embedding), visual document search is of interest. The first test for Omni-0.9B is search over screenshots and tables with OCR losses versus OCR with standard text search. Measure the additional number of retrieved evidence items and memory overhead. A separate index with model versioning and rank-based list merging are required. Cosine values across different embedding spaces are not comparable. No multimodal data exists in the current sample, and WeMM has not been run.
* Do not modify the working index until a reproducible gain on end tasks and isolation verification is demonstrated. Evaluate recommendations and action access separately.
