# Research 03. Stack: bge-m3, Qdrant, reranking, chunking, language, SQLite

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-10-17-03-stack-rag-language.md)

Date: 2026-10-17. "(from memory)" means not verified against a source during the session.

## bge-m3
- XLM-R large, ~568M parameters, dense 1024 (CLS pooling), 8192 tokens. In a single pass: dense, sparse (lexical weights), multi-vector (ColBERT).
| Server | Dense | Sparse | ColBERT |
|---|---|---|---|
| FlagEmbedding (Python) | yes | yes | Yes (no server required, a wrapper is needed, e.g. `m3serve`) |
| HF TEI | yes | No (sparse only for SPLADE) | none |
| Infinity | yes | none | For ColBERT models |
| Ollama / LM Studio / llama.cpp | yes | none | none |
| **ONNX in-process** | yes | yes | yes |
- ONNX: `yuniko-software/bge-m3-onnx` (C#/Java/Python, tokenizer also in ONNX), `onnx-community/bge-m3-ONNX`, `philipchung/bge-m3-onnx` (int8 available). Rust: `ort` + `tokenizers`.
- Caveats: discard the CLS token in ColBERT. Sparse = max-pool by token-id without special tokens and zeros.

## Qdrant
- Named vectors: dense, sparse (modifier IDF), colbert (multivector, `max_sim`).
- Query API (1.10+): nested prefetch. Fusion RRF (parameter k since 1.16, weighted since 1.17), DBSF (1.11). Formulas/decay (1.14). group_by (1.11).
- Typical pipeline: prefetch dense+sparse → RRF/DBSF → rescore ColBERT. Disable HNSW for colbert (`m=0`).
- 1.15: multilingual tokenizer, stemming, phrases. Server-side BM25 via Inference API.
- Multitenancy: a single collection + payload index with `is_tenant` (from memory).
- Links: https://qdrant.tech/documentation/search/hybrid-queries/, https://qdrant.tech/blog/qdrant-1.15.x/, https://qdrant.tech/documentation/inference/inference-bm25/

## Rerankers
- bge-reranker-v2-m3 (568M, multilingual): CPU ~200–400 ms per query with multiple documents. T4 ~80 ms. L4 p50 ~40 ms. `bge-reranker-v2-m3-onnx-o3-cpu` is available.
- Alternatives: jina-reranker-v2-multilingual (278M, faster), Qwen3-Reranker-0.6B, mxbai-rerank-v2.
- Tip: 30–50 candidates, truncate to 512 tokens, reranking is optional on CPU.
- MemReranker (reranking for agent memory): https://arxiv.org/pdf/2605.06132

## Chunking and hierarchical RAG
- Anthropic Contextual Retrieval (https://www.anthropic.com/news/contextual-retrieval): chunk context reduces retrieval failures by 35%, +BM25 −49%, +rerank −67%. A deterministic low-cost version is a breadcrumb built from the path and headings.
- Late chunking (https://arxiv.org/abs/2409.04701): ~+3% on BEIR, but bge-m3 dense is trained on CLS → not the primary method.
- RAPTOR (https://arxiv.org/abs/2401.18059): for notes, a natural tree (folders/headings) is better than synthetic clustering.
- Pipeline: AST → split at H1–H3, do not break code/tables/lists, frontmatter into metadata. Leaf 300–500 tokens (max 800), overlap 10–15% only within a section, merge sections under 100 tokens. Breadcrumb prefix. Section/note summaries as "virtual chunks" with `level`. Hybrid on leaves → group_by note → small-to-big. For broad queries, go top-down via summaries. `content_hash` at nodes, targeted invalidation.

## Summarization
- Server + LLM: ready-made cacheable summary, but 1–10+ s, requires GPU/API, risk of hallucinations.
- Chunk retrieval: fast, deterministic, the agent compresses for its own task, but consumes context.
- Recommendation: `mode=chunks` by default, `mode=summary` with a pluggable provider, cache by `(session, query, set(chunk_hash))`, include source links in the summary. MCP sampling / MRTR (specification 2026-07-28) — the ability to use the client's LLM, check client support.

## Language
| | C# .NET 10 | Go | Rust | Python |
|---|---|---|---|---|
| Qdrant client | official 1.19 | official | official (primary) | official, the most complete |
| MCP SDK | official v2.0 (2026-07) | official v1.7 (2026-07) | `rmcp` (official) | official + FastMCP |
| SQLite+FTS5 | Microsoft.Data.Sqlite | mattn (cgo)/modernc | rusqlite (bundled) | built-in |
| ONNX | first-class | onnxruntime_go (cgo), tokenizer — friction | `ort` + `tokenizers` (excellent) | yes |
| Markdown AST | Markdig | goldmark | comrak / pulldown-cmark | markdown-it-py |
| Single binary | AOT/single-file | best | excellent | poor |
- Author (ogoun) — a C# developer (ZeroLevel, ZeroLevel.SqLite/HNSW/Qdrant), but speed and memory are the priority → chose **Rust** (see the specification, "Stack" section).

## SQLite
- Separate database per user: isolation, backup by copying, own WAL. Downsides — migrations across N files (`PRAGMA user_version`, lazy on open), cross-search via traversal.
- PRAGMA: WAL, synchronous=NORMAL, busy_timeout=5000, foreign_keys=ON. One writer per file. Do not store in OneDrive.
- FTS5: external content + triggers. `unicode61 remove_diacritics 2` + `trigram` for code and substrings. No Russian stemming → covers sparse bge-m3.
- History: `note_revisions` append-only.
- sqlite-vec: pre-v1, brute force (~68 ms/100k×384). DiskANN/IVF under development → Qdrant remains the primary store, with the vector index behind an abstraction.
