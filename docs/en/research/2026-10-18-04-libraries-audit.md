# Research 04. Library audit and delivering Qdrant without Docker

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-10-18-04-libraries-audit.md)

Date: 2026-10-18. Versions verified on 18.10.2026 against crates.io, npm, the GitHub API and the source code. Bundle sizes measured with an esbuild build `--bundle --minify` followed by `gzip -9`. The label "not verified" means the fact was not confirmed from a source in this session.

The reason is two remarks from the owner:
1. Qdrant is better installed without Docker: on Windows and Linux it ships as a single executable file.
2. We need to check whether the chosen libraries are optimal, especially for Markdown.

## 1. Qdrant without Docker

### 1.1. Binaries
- **Stable version:** v1.19.2 from 2026-10-05 (https://github.com/qdrant/qdrant/releases/tag/v1.19.2).
- **Where to get it:** ready-made binaries are available only in GitHub Releases. The installation page (https://qdrant.tech/documentation/installation/) offers Docker, Kubernetes, Cloud or a build from source.
- **Release contents:**
  - `qdrant-x86_64-pc-windows-msvc.zip` — inside there is a single `qdrant.exe` of 86 MB;
  - Linux x86_64 in gnu and musl variants;
  - Linux aarch64 — musl only;
  - macOS x86_64 and arm64;
  - `.deb` and AppImage.
- **Dependencies:**
  - **Windows:** `VCRUNTIME140.dll` is required. Place an app-local copy next to the exe or require the VC++ Redistributable.
  - **Linux gnu:** glibc ≥ 2.39 is required, so we ship the **musl builds**.
  - **Allocator:** jemalloc is available only outside MSVC. On Windows the system allocator is used, and its impact on speed and memory has not been measured.

### 1.2. Run (source code v1.19.2)
- **Arguments:** `--config-path`, `--disable-telemetry`, `--version`.
- **Configuration layer order:**
  1. built-in `config.yaml`;
  2. `config/*` from the **current directory**;
  3. file from `--config-path`;
  4. environment variables `QDRANT__…`.

  Therefore, set the process working directory explicitly.
- **Side file:** on startup Qdrant creates `.qdrant-initialized` in the working directory. Change the path via `QDRANT_INIT_FILE_PATH`.
- **Default values that need to be changed:**

  | Parameter | Default | Set to |
  |---|---|---|
  | `service.host` | `0.0.0.0` | `127.0.0.1` |
  | `enable_cors` | `true` | `false` |
  | telemetry | enabled, along with panic reports | `telemetry_disabled: true` |

- **Health endpoints:** `/healthz`, `/livez`, and `/readyz` in single-node mode always return 200 and do not require a key. Check readiness by collection status and get the version from `GET /`.
- **Shutdown:**
  - **Linux:** SIGTERM or SIGINT.
  - **Windows:** Qdrant only listens for Ctrl+C. The reliable approach is to first stop writes (writes go through `wait=true`), then call `TerminateProcess`. Qdrant's WAL ensures integrity, and our index is derived.
- **Storage directory lock:** not found (not verified). We protect ourselves with our own lock file.
- **Data placement:** in 1.19, `on_disk` is deprecated and replaced by `memory: cold|cached|pinned` levels. Recommended schema: original vectors in `cold` (mmap), int8 copies in `pinned`.
- **Memory estimate for 1 million × 1024:**
  - int8 in RAM — about 1 GB;
  - HNSW (m=16) — about 0.15 GB;
  - sparse vectors and payload — hundreds of MB;
  - **total 1.5–2.5 GB RAM;**
  - float32 originals — 4.1 GB on disk.
- **ColBERT** at the same volume takes hundreds of gigabytes. It can be stored only in `cold` without HNSW, or better yet not stored at all — in that case it belongs to v2.

### 1.3. Process management
- **Binding to parent:**
  - **Windows:** Job Object with `KILL_ON_JOB_CLOSE`. Startup order: `CREATE_SUSPENDED` → assign to job → `ResumeThread`. Flag `CREATE_NO_WINDOW`.
  - **Linux:** `prctl(PR_SET_PDEATHSIG)` in `pre_exec`. Spawn the process from a long-lived thread, not from a blocking tokio pool.
- **Before startup:** check the pid file and the port, and kill any orphaned process.
- **Restart:** backoff from 1 to 60 s with jitter, plus a circuit breaker.
- **Logs:** Qdrant output (`logger.format: json`) through the pipe goes into our `tracing`.
- **Version and integrity check:** verify `--version` and `GET /` against the delivery manifest, and SHA-256 against the same manifest.
- **Storage format updates:** minor versions must not be skipped (https://qdrant.tech/documentation/upgrades/). Our index is derived, so when jumping across several versions, rolling back, or hitting a migration error, delete the storage and rebuild it from SQLite without inference.
- **Client compatibility:** `qdrant-client` 1.19.0 works with a server within ±1 minor version.

### 1.4. Qdrant Edge (embedded library)
- **What it is:** crate `qdrant-edge` 0.8.0 dated 2026-08-05, Apache-2.0, officially in **beta** status (https://qdrant.tech/documentation/edge/).
- **Capabilities:** named dense vectors, multivector, sparse vectors, quantization, filters, payload indexes, Prefetch, RRF, MMR, BM25. Windows support is confirmed by the `win_amd64` Python wheel, but the Rust crate build under MSVC has not been verified.
- **Limitations:**
  - one shard;
  - `optimize()` is synchronous and has no background optimizers — you need your own background thread;
  - works only inside a single process.
- **Risks:**
  - beta, with 4 minor versions released in half a year;
  - a crash or out-of-memory condition in Edge brings down the entire server;
  - build time and binary size grow.
- **Conclusion:** keep it as a second adapter behind the `VectorIndex` trait under a feature flag. Switch over if the prototype shows a gain and version 1.0 is released.

### 1.5. Alternatives
None is better than Qdrant for our set of "dense + sparse + filters + RRF":
- **lancedb** — no sparse vectors;
- **usearch, hnsw_rs** — ANN index only;
- **sqlite-vec** — full scan;
- **tantivy** — no dense vectors.

## 2. Markdown

### 2.1. Server

| | comrak 0.56.0 | pulldown-cmark 0.13.4 | markdown-rs 1.0.0 |
|---|---|---|---|
| Model | AST (arena) | event stream | mdast |
| Positions | line:column, with the column given in UTF-8 bytes | exact byte-level `Range`, including for inline | line/col/offset |
| GFM autolinks | yes | **no** | yes |
| Wikilinks | yes (`NodeWikiLink`) | yes (since 0.13) | **no** |
| Alerts `> [!NOTE]` | 5 GitHub types | 5 GitHub types | none |
| Math, frontmatter, heading attributes | yes | yes | partially |
| Highlighting | adapter, syntect is available | none | none |
| Activity | active, BSD-2 | active, MIT | frozen since 2025-04 |

**Conclusion: comrak stays.** Requirements for its use:
- version **≥ 0.56**: it fixes the DoS in autolink (GHSA-xg9p-p4jc-c46g) and pathological emphasis cases;
- inline positions are unstable: "all known issues" were closed only in 0.47 (2025-10). We need our own property tests and fuzzing, and if necessary cross-checking against pulldown-cmark in tests;
- comrak does not support Obsidian-style callouts (`[!info]`, `+/-` collapsing), so we write our own AST pass;
- we apply section PATCHes only as byte-level replacement of a fragment of the source (`splice`), without reverse serialization through `format_commonmark`.

### 2.2. Key finding: the v0.4 specification has two independent parsers
The server parses Markdown through comrak, while the WebUI uses markdown-it with plugins. The plugins have their own semantics for wikilinks, alerts and anchors, so the sections, anchors and links the user sees may not match the ones the server indexes.

**Solution: the server is the single parser.**
- The server builds HTML through comrak (`data-sourcepos`, heading ids, allowed links), sanitizes it through `ammonia` and caches it by hash.
- The client only "brings to life" the finished HTML: formulas, Mermaid, media.
- Preview in the editor is `POST /render` with a debounce of about 150 ms. comrak renders a note in under a millisecond.
- There is no parser in the initial bundle.
- For the future: the same `zam-markdown` crate compiled to WASM provides offline preview. The ready-made `comrak-wasm` wrapper weighs 1.06 MB gzipped, and a custom minimal build will be smaller (not measured).

### 2.3. Client libraries

| Primary | Was | Now | Reason (gzip — measured) |
|---|---|---|---|
| Parser | markdown-it (41.6–47.9 KB with plugins) | — | parsing on the server |
| Highlighting in the viewer | highlight.js | syntect on the server (comrak adapter), CSS classes | 0 KB on the client. Compare with arborium (tree-sitter) later |
| Highlighting in the editor | — | Lezer (included in CM6) | 0 KB beyond the editor |
| Formulas | KaTeX | KaTeX 0.19, lazy-loaded | 76.9 KB plus fonts on demand. Temml is 59 KB, but it requires a math font. MathJax 4 weighs 281+ KB. Promising option is server-side `math-core` → MathML (young, unverified) |
| Diagrams | Mermaid | Mermaid 12, lazy loading, `securityLevel: 'strict'`, isolation | About 206 KB for flowchart. beautiful-mermaid weighs 492 KB |
| Editor | CodeMirror 6 | CM6 `minimalSetup` + `lang-markdown` + custom Lezer extensions (wikilinks, alerts, math, footnotes) + custom hybrid live-preview based on decorations | 104 KB, a separate lazy chunk. ProseMirror, Milkdown and Tiptap break byte-level preservation of the source. Ready-made CM6 live-preview packages are immature |
| Sanitization | DOMPurify | ammonia 4.2.4 on the server (primary) + DOMPurify 3.4 only at insertion points on the client (Mermaid SVG) + CSP | A single source of truth for allowed HTML |

## 3. Remaining stack (Rust)

| Purpose | Was | Verdict | Key |
|---|---|---|---|
| HTTP | axum, tokio, tower-http | Keep | axum 0.8.9 |
| MCP | rmcp | Keep, **3.x** | 3.5.1, MCP specification 2026-07-28 (stateless) + compatibility with 2025-11-25. Integrated into axum via `nest_service`. Bearer is verified by our own middleware (OAuth in rmcp is client-side only). Pin the minor version |
| SQLite | rusqlite bundled | Keep | 0.40.2. sqlx introduces extra overhead. turso/Limbo has no FTS5 |
| ONNX | ort 2.0 | Keep, pin `=2.0.0-rc.14` | ONNX Runtime 1.31. `load-dynamic`. Ready-made binaries are built only for CUDA 13. With rc.14, explicit creation of `Environment` is required |
| GPU on Windows | DirectML | **CUDA as primary, DirectML as fallback** | DirectML is in sustained engineering mode, Microsoft is promoting WinML. No support for WinML in ort was found |
| Tokenizer | tokenizers | Keep, `default-features = false` | 0.23.2, 1.0-rc is available |
| Embedding wrapper | Custom | Custom. **fastembed-rs as a reference** | fastembed 7.1.1 supports bge-m3 dense + sparse + ColBERT, but pulls in hf-hub and its own version of ort |
| candle, burn, tract | — | Do not adopt | int8 on CPU is slower than ORT (expert assessment, no independent benchmark) |
| PDF | pdfium-render **or** pdf-extract | **pdfium-render as primary + A/B testing with pdf_oxide** | Discard pdf-extract and lopdf: they have a low rate of successfully parsed files. pdf_oxide 0.3.78 is pure Rust, but the benchmark is author-provided only. mupdf is under AGPL — exclude it |
| DOCX, PPTX | zip + quick-xml | Keep | — |
| XLSX | calamine | Keep | 0.36.1. For large sheets, use streaming reads |
| Images | image | **image + fast_image_resize** | Faster thanks to SIMD. AVIF and HEIC require C libraries (dav1d, libheif under LGPL) and are disabled by default |
| Crypto | argon2, chacha20poly1305, blake3, sha2 | Keep | — |
| Configuration | figment | **replace**: serde + toml + custom env and CLI layer | The last figment release was 2024-05 |
| Logs, metrics | tracing, metrics | Keep | Do not initialize tracing in the `zam` hook path |
| CLI parser | clap | Keep | Negligible impact on startup time |
| HTTP in CLI | reqwest | **ureq 3** | Synchronous, without tokio, faster cold start |
| Trigger cache | — | **rkyv** (zero-copy, mmap). Ready-made DFA via regex-automata | Most of the startup time is spent on regex compilation |
| ID | ULID | **UUIDv7** in the store, text form — Crockford base32, 26 characters (compatible with ULID) | Native Qdrant type. Short text form saves tokens |
| Time | — | jiff 0.2 (pin) | — |
| Diffs | — | similar (UI), imara-diff (large texts) | — |
| Token counting | — | bge-m3 tokenizer | already loaded |
| Sentence splitting (L0) | — | unicode-segmentation + abbreviation rules | — |
| WebUI delivery | — | memory-serve 2.4 | brotli/gzip compression at build time, ETag |

## 4. WebUI (except Markdown)
- **Framework:** Svelte 5.57 — keep.
- **Components:** bits-ui 2.x.
- **Virtualization:** @tanstack/svelte-virtual.
- **PDF:** pdf.js 6.4 — keep. EmbedPDF (pdfium wasm) is only needed for annotations.
- **DOCX:** docx-preview — keep. mammoth loses layout.
- **XLSX:** calamine on the server + a custom virtual table. SheetJS and Univer are overkill.
- **Graph:** local — d3-force (SVG); shared for thousands of nodes — sigma 4 + graphology (WebGL, ForceAtlas2 in a worker).

## 5. Sources
- Qdrant: https://qdrant.tech/documentation/installation/, https://github.com/qdrant/qdrant/releases, https://qdrant.tech/documentation/upgrades/, https://qdrant.tech/documentation/capacity-planning/, https://qdrant.tech/documentation/guides/quantization/, https://qdrant.tech/documentation/edge/, https://crates.io/crates/qdrant-edge, https://crates.io/crates/qdrant-client
- Markdown: https://github.com/kivikakk/comrak (CHANGELOG), https://github.com/pulldown-cmark/pulldown-cmark/releases, https://github.com/wooorm/markdown-rs, https://github.com/rust-ammonia/ammonia, https://github.com/cure53/DOMPurify, https://github.com/KaTeX/KaTeX, https://github.com/ronkok/Temml, https://github.com/bearcove/arborium, https://github.com/1jehuang/mermaid-rs-renderer
- Stack: https://github.com/modelcontextprotocol/rust-sdk, https://github.com/pykeio/ort/releases, https://ort.pyke.io/setup/linking, https://github.com/Anush008/fastembed-rs, https://pdf.oxide.fyi/docs/comparison/rust, https://docs.turso.tech/sql-reference/functions/fts
- The downloaded Qdrant binaries for verification and bundle measurements are stored in `.tmp/` (not in git).
