# ZeroAIMemory: development

[Documentation](../README.md) · **English** · [Русский](../development.md)

Environment, build, tests, eval, benchmarks, and CI (moved from README on 2026-11-28).

## Environment

The Rust toolchain is pinned in `rust-toolchain.toml` (1.99.1, edition 2024). It is installed not system-wide but into the project directory `.toolchain/`. Before working, activate the environment — the script sets `RUSTUP_HOME`, `CARGO_HOME`, `PATH`, and redirects temporary files and the npm cache to
`.tmp/`:

```
. scripts/dev-env.ps1        # PowerShell
source scripts/dev-env.sh    # bash
```

Create temporary files only in `target/` and `.tmp/`; both directories are under `.gitignore`. The WebUI requires Node.js 22. Packaging on Windows requires Visual Studio with VC Tools: the MSVC runtime directory is located via vswhere or set in `ZAM_VC_CRT_DIR`.

## Build and tests

```
cargo xtask fetch-deps --platform windows-x64      # Qdrant, ONNX Runtime for CPU and GPU, pdfium → target/deps/
cargo xtask fetch-models --test                    # MiniLM test model → target/models/
cargo nextest run --workspace                      # tests (cargo-nextest, see below)
cargo test --doc --workspace                       # doc tests. Run separately because nextest skips them
cargo build --release -p zam-server
cargo build --release -p zam-cli                   # separate command, see below
```

- `ZAM_WEB_DIST` at `cargo build -p zam-server` sets the directory of the already built WebUI (default — `web/dist`); this allows keeping the WebUI build together with the other artifacts on a separate drive. After the first `npm run build`, if the content changes without a path change, `ZAM_WEB_REBUILD=1` is required.
- Tests are run by [cargo-nextest](https://nexte.st): each test is a separate process, and tests for all binaries run in parallel. It is installed as a ready binary into the project toolchain:
  `curl -LsSf https://get.nexte.st/latest/windows-tar | tar zxf - -C .toolchain/cargo/bin`
  (Linux — `.../latest/linux` and `tar zxf - -C .toolchain/cargo/bin`); verification — `cargo nextest --version`. Configuration — `.config/nextest.toml`:
  - group `qdrant` — tests with a real Qdrant: no more than 4 concurrently for the entire run, and while
    they are running, other tests are not started (as in `cargo test`, where the binary with Qdrant ran alone);
  - 12 test threads: on HDD the run is limited by disk, not by the processor;
  - zam-cli test files with timing measurements and hook budgets (`hooks*`, `m4*`, `m45*`, `m56*`,
    `m57*`, `m6_acceptance`) run exclusively, one at a time and first;
  - group `gpu` — CUDA tests `zam-ml` run one at a time;
  - per-test time limit — 30 min;
  - profile `default` — no retries; profile `full` — full run before release: no
    stop on first failure, a failed test is retried once. A test that passes on the second
    attempt is marked `FLAKY` and is visible in the run summary and in the JUnit report.
    (`target/nextest/full/junit.xml`).

  In-process test constraints (`static Mutex` "file tests — one at a time", `ZAM_TEST_QDRANT_MAX`) under nextest apply only within a single test. Therefore, a new test that starts Qdrant (`TestQdrant::start`, `qdrant_bin()`, `attach::world(.., true)`) must be added to the `qdrant` group filter. A new file with such a lock for timing measurements must be added to the exclusive list.
- Full run: `cargo nextest run --workspace --locked --profile full`, then `cargo test --doc --workspace --locked`. `cargo test --workspace --no-fail-fast` remains a working fallback. The test set is the same, but binaries run sequentially, and the run takes several times longer.

- The `zam` for release is built by a separate command: in a single command with `zam-server`, cargo merges features of shared crates, and `zam` ends up including server dependencies that are absent from the client archive license summary (`release_cli_is_built_separately` test in `xtask`).
- Packaging (`cargo xtask package`) requires cargo-about exactly 0.9.2 (`cargo install cargo-about@0.9.2 --locked --features cli`); any other version is an error. With M6, packaging succeeds without network access if the cargo registry, npm cache, `web/dist`, `target/deps`, and `tokenizer.json` have already been fetched: the refined license texts are stored in `deploy/licenses/` (`clarify.files` in `about.toml`), and their SHA-256 hashes and copyright lines are verified against the summary.
- ML and index tests are skipped if ONNX Runtime or the model is not available. With `ZAM_REQUIRE_ML=1` (as in CI), they fail instead.
- Integration tests launch a real Qdrant from `target/deps`; Docker is not required. `ZAM_TEST_QDRANT_MAX` limits the number of concurrently running instances within a single test process (default 4): in `cargo test` this is the entire binary, in nextest — a single test, and the overall limit there is set by group `qdrant` in `.config/nextest.toml`. On HDD this eliminates test failures caused by mutual load. Server and `zam-index` tests (`worker.rs`) wait up to 240 s without progress for collection creation: while payload indexes are being added, the wait is extended, but no longer than 900 s. Server tests print the readiness time as a `ZAM_TIMING векторный канал готов за …` line.
- Timing measurements for acceptance are marked `#[ignore = "замер времени для приёмки: тихое окно"]`:
  `m4_acceptance::hook_budgets`, `m57_acceptance::acceptance_recall_p95_with_50_ideas`,
  `m6_acceptance::acceptance_hook_budgets`. Under a shared run on a busy machine, their thresholds cannot be checked. Run them separately when the machine is free (no builds, games, or editors running), for example `cargo test -p zam-cli --test m4_acceptance hook_budgets -- --ignored --exact`. `m57_acceptance` is launched the same way, and `m6_acceptance acceptance_hook_budgets` — with `--release` and the previous release binary (`target/tags/<tag>/release`, see the test description). Their thresholds are not relaxed.
- Tests `zam-index` that write to Qdrant first check free disk space (4096 MB by default; the threshold is set by `ZAM_TEST_MIN_FREE_MB`). If there is not enough space, the test is skipped with the line `SKIP <тест>: свободно N МБ < M МБ на <путь> — освободите место (cargo xtask clean-test-tmp)`. In CI (variable `CI`) and with `ZAM_REQUIRE_DISK=1`, such a test fails. Data from successful tests `zam-index` is deleted immediately. Run directories from failed or interrupted runs are removed by the next run of the set.
- Test data accumulates in `target/tmp`, `target/<build>/tmp` (with `CARGO_TARGET_DIR`), and `target/test-tmp`. Remove it with the `cargo xtask clean-test-tmp [--older-than 6h] [--dry-run] [--target-dir DIR]` command. It deletes only entries whose tree has had nothing changed for longer than the threshold (no less than 1m), so data from running tests is preserved.
  `target/tags`, `target/models`, `target/deps`, `target/deps-cache`, `target/dist`,
  `target/release` and everything outside `target/` is left untouched by the command. `--target-dir` removes a different directory instead of `target/`, but only inside `target/` — for example, a copy used for verification.
- CI additionally checks `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings`.

## xtask commands

| Command | Purpose |
|---|---|
| `fetch-deps --platform windows-x64\|linux-x64 [--flavor cpu\|gpu] [--print-hashes]` | delivery dependencies from `deploy/*.toml` manifests with size verification (`size`, if specified) and SHA-256 |
| `fetch-deps --prune-cache` | remove from `target/deps-cache` archives whose sha256 does not appear in any `deploy/*.toml` manifest (previous versions, `*.part`) |
| `fetch-models [--test] [--id ID]… [--accept-nc-license]` | models from `deploy/models.toml` to `target/models/<id>/` |
| `package --platform … --flavor cpu\|gpu --version X.Y.Z [--with-models] [--cuda] [--no-kit]` | delivery archives in `target/dist/` and `SHA256SUMS` |
| `smoke --archive … [--cuda-archive …] [--expect-device cpu\|cuda]` | smoke test of the bundle: run, API, `zam`, Qdrant, vector search on a test model; documents — the bundle's pdfium is loaded by the worker process, PDF and DOCX are located by a fragment with `locator` and read by it, XLSX sheet preview and PDF thumbnail |
| `smoke-cuda --archive …` | verify the `zam-cuda` archive: stamps, contents, library format, licenses |
| `changelog-section <version>` | version section from `CHANGELOG.md` for the release notes |
| `eval [--device cpu\|cuda] [--mode fts\|hybrid\|hybrid+rerank]… [--quality-gate] [--grid FILE] [--check]` | search quality on the `eval/` set: recall@5, MRR@10, nDCG@10, int8 vs fp32 gate, weight and chunking selection; `--docs` — evaluation of attachments on `eval/docs/` (recall@5, `locator` accuracy, `--compare A --compare B` — pairwise differences); `--hints` — hook hints (M4); with M6 — `--tokens --via mcp` (token consumption on the TS-1 question set), `--sessions` (TS-2 sessions), `--grid` for hints and sessions, `--split dev\|holdout`; methodology — [eval/README.md](../../eval/README.md) |
| `docs-corpus` | `eval/docs/` document set is generated deterministically from a seed (DOCX, XLSX, PPTX, PDF, adversarial files; not committed to git) |
| `code-bench [--repo <path>]` | code map measurements (M5.6) on a copy of the `HEAD` repository: first and repeated `zam code sync`, file edit and deletion, second copy, `GET /code/map` 200–2000 tokens, key types among central ones, `zam --version` and background sync run p95 → `.tmp/m56/bench/report.json` |
| `bench --profile cpu\|gpu [--notes N] [--phase …]… [--keep] [--reuse]` | measurements of the targets in §17 of the specification on an eval corpus with copies of up to 10,000 notes: search with an empty and a full queue, FTS-only, rerank, indexing, write, reindex, RSS, startup, Qdrant failure |
| `ab --transcripts D --runs eval/ab/runs.toml [--server URL] [--out F] [--allow-missing]` | agent A/B (M6): per-arm report with intervals from agent journals (`usage` fields only) and `GET /sessions/{id}` server; methodology — [eval/README.md](../../eval/README.md), "Agent A/B" |
| `clean-test-tmp [--older-than 6h] [--dry-run] [--target-dir DIR]` | test data cleanup: `target/tmp`, `target/<build>/tmp`, and `target/test-tmp` entries whose tree has had nothing changed for longer than the threshold (`<number><s\|m\|h\|d>`, no less than 1m); `--target-dir` — a different directory, only inside `target/` |
| `transfer-check seed\|verify\|bindings` | verify migration to another machine (M6): corpus and expectations on the old server, the same data on the new one after `restore` (`--no-key` — without the master key), databases without the previous data directory or machine name |

```
cargo xtask package --platform windows-x64 --flavor cpu --version 0.0.0-dev   # → target/dist/
cargo xtask smoke --archive target/dist/zam-server-0.0.0-dev-windows-x64-cpu.zip
```

`package --flavor gpu` builds the GPU bundle, `--cuda` — the `zam-cuda` archive (verification — `cargo xtask smoke-cuda --archive …`), `--with-models` — `zam-models` archives (`cargo xtask fetch-models` first), `--no-kit` — only those archives, without bundles. GPU bundle smoke test on a machine with NVIDIA:
`--cuda-archive target/dist/zam-cuda-….zip --expect-device cuda`.

## Search quality (eval)

`eval/` set (specification §18.2): 160 notes in Russian and English, 197 queries of five types, of which 23% are paraphrases with not a single word in common with the answer. A run is required when chunking, weights, or models change; results are in `eval/results/`, how to run it and what the metrics mean — in [eval/README.md](../../eval/README.md).

```
cargo xtask eval --mode fts                                  # without models
cargo xtask eval --mode hybrid --mode hybrid+rerank          # bge-m3 int8 on CPU
cargo xtask eval --device cuda --mode hybrid --mode hybrid+rerank
cargo xtask eval --quality-gate                              # int8 against BAAI fp32
```

Latest run (2026-10-20, nDCG@10 across all queries): FTS-only 0.69; hybrid int8 CPU 0.75, 0.83 with jina reranking; hybrid fp16 CUDA 0.75, 0.83 with bge-reranker. The weights were tuned on the same set, so the post-tuning estimate is inflated. No search degradation from int8 relative to fp32 was found (95 % interval of Δ nDCG@10 −0.007…+0.012), but the int8 gate's dense cosine threshold of 0.99 is not met (0.978) — the solution and alternatives are in the journal
[docs/plans/2026-10-19-m2-index-ml-log.md](../plans/2026-10-19-m2-index-ml-log.md).

## Performance (§17)

`cargo xtask bench --profile cpu` and `--profile gpu` (data is in `target/bench/`, deleted after the run; results are in `eval/results/<date>-bench-<profile>.md`). Latest runs (2026-10-20, code `d1d2521`, Ryzen 9 5900X, RTX 3090, data on HDD, 10k notes, warm OS cache, p95): `chunks` search without reranking — CPU 71 ms (92 with a full indexing queue), GPU 37 (52); with reranking — CPU 1.45 s, GPU 114 ms; FTS-only — 30–32 ms; indexing — CPU 690–770 tokens/s (≈ 1.7–1.9 chunks of 400 tokens), GPU 7141 tokens/s on the eval corpus and 4323 on 10k notes (HDD-bound); write up to the vector index — CPU 1.98 s, GPU 0.46 s; `reindex` from cache — 2250–2520 points/s; startup until Qdrant is ready — 1.1–2.0 s.

Owner's decisions based on the measurements (2026-10-20, specification v1.7 §17): GPU indexing target is ≥ 3000 tokens/s (RTX 3090, HDD); RSS with the model on CPU is 1.5 GB (two sessions); jina reranker memory is per `ml.rerank_sessions`; the 5 s target until Qdrant is ready applies to a normal restart, while the first start after bulk indexing (CPU 9.6 s, GPU 5.4 s — Qdrant WAL replay) is investigated separately; FTS-only 30–32 ms (target 20), GPU search with a full queue 52 ms (target 50), and CPU indexing 690–770 tokens/s (target is 3 chunks of 400 tokens) are accepted as is. Open: RSS on GPU (808–1248 MiB against 0.6 GB), RSS without models on 10k notes (54 MiB against 50 MB). The table and the reasons are in [docs/journal.md](../journal.md).

## WebUI

The sources live in `web/` (Svelte 5, Vite, TypeScript). The built `web/dist` is embedded into the `zam-server` binary at build time. If `web/dist` is absent, the server is built with a stub.

```
cd web
npm ci
npm run check        # svelte-check
npm run build        # → web/dist
npm run size         # initial bundle size limit (size-limit)
npm run e2e          # Playwright with Microsoft Edge. Requires target/release/zam-server
```

After the first `npm run build`, rebuild the server with `ZAM_WEB_REBUILD=1`; otherwise the build script will not notice that `web/dist` has appeared.

## Repository structure

```
crates/
  zam-core/        # identifiers (UUIDv7, Crockford base32) and tokens
  zam-store/       # SQLite migrations, nodes, revisions, FTS5, attachments, embeddings and indexing queue
  zam-markdown/    # comrak parsing with source positions, sections, PATCH splicing, HTML, Typst for PDF, chunking, sentences and L0/L1
  zam-secrets/     # secret detection and masking (§7.6, regex only). Re-exports zam_markdown::secrets
  zam-pdf/         # note export to PDF with the Typst library and bundled OFL fonts
  zam-docs/        # format detection, bounded DOCX/PPTX/XLSX/XLS/ODS/CSV/PDF/text extraction, sheet previews, thumbnails and locators
  zam-ml/          # ONNX Runtime device selection (CPU/CUDA), tokenizer, bge-m3 embeddings and reranking
  zam-index/       # VectorIndex, Qdrant adapter, Qdrant process supervisor, worker and reindexing
  zam-search/      # hybrid retrieval with RRF, score adjustments and packing within a token budget
  zam-fetch/       # manifest downloads, SHA-256 verification, extraction, models and CUDA libraries
  zam-server/      # axum REST API, authentication, web UI and server commands
  zam-cli/         # zam client
web/               # Svelte 5 + Vite web UI with end-to-end Playwright tests
xtask/             # cargo xtask: fetch-deps, fetch-models, package, smoke, smoke-cuda, eval, docs-corpus, bench, code-bench, ab, transfer-check
eval/              # evaluation corpus, queries, parameter grids and results (eval/README.md)
tools/             # helper scripts for quantizing bge-m3 for the quality check
deploy/            # dependency and model manifests, sample configuration, systemd, licenses and README-install.md
scripts/           # dev-env.ps1, dev-env.sh
docs/              # specification, plans, research and work log
.github/workflows/ # ci, package, cuda, release
```

The target structure is described in specification §20. The `zam-docs` crate and the `benches/`, `docs/adr/` directories will appear in subsequent tasks and stages.

## CI and release

- `ci.yml` — every push and PR: web (check, build, size-limit), fmt, clippy, and tests on Windows and Linux, plus cpu and gpu bundles for both platforms with smoke (`package.yml`).
- `cuda.yml` — manually, and when `deploy/cuda.toml` or the CUDA download and packaging code changes: downloading the NVIDIA libraries and verifying the `zam-cuda` archive on both OSes.
- `release.yml` — on a `vX.Y.Z` tag: tests, all bundles and archives (`zam-cuda`, `zam-models`), verification of contents and the 2 GiB per-file limit, and a draft GitHub Release with text from `CHANGELOG.md`. The version in the tag must match the workspace version.
- **Dry run of the release without publishing** — push to a `release-dry-run` branch (for example, `git push origin HEAD:release-dry-run`) or a manual `release.yml` run (Actions → Release → Run workflow, from any ref, including a tag). Everything that runs on a tag runs here too, with version `0.0.0-dry`: build, `zam-cuda` and `zam-models`, smoke, and checks of contents, sizes, and `SHA256SUMS`. The `publish` job is skipped, and the archives remain as run artifacts. It is worth running before every tag if packaging, the `deploy/` manifests, or the workflow changed.

Changes are recorded in [CHANGELOG.md](../../CHANGELOG.md) (Keep a Changelog), and the work log is in
[docs/journal.md](../journal.md).
