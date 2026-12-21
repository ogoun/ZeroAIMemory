# ADR 0001. Qdrant Edge instead of managed Qdrant: prototype and solution

[Documentation](../../README.md) · **English** · [Русский](../../adr/0001-qdrant-edge.md)

- **Status:** accepted — do not migrate; Edge remains a prototype under feature `edge`.
- **Date:** 2026-10-20.
- **Task:** M2, task 16. Specification §4.3 (`edge` mode), §19 (M2). Research 05 §8.
- **Measurement:** `eval/results/2026-10-20-bench-edge.{json,md}` (`cargo xtask bench --edge`, code `2e7387a`; the `dirty` note in the report is an unprepared edit `CHANGELOG.md` and does not affect the code).

## Context

The ZeroAIMemory vector index is a local Qdrant 1.19 running as a separate process. It is managed by the `zam-server` supervisor: Job Object or PDEATHSIG, restart, store marker, random API key, gRPC. This works, but the process introduces costs:

- a second process and its RSS;
- startup before readiness (1–10 s on HDD, measurement from task 15);
- gRPC for every request;
- a complex supervisor.

Qdrant Edge (`qdrant-edge`) uses the same segment engine as the server, but as an embedded library without a process or network. If it is noticeably faster and lighter, the supervisor becomes unnecessary.

State of Edge as of 2026-10-20:

- the latest version on crates.io is 0.8.0 from 2026-08-05 (0.6 — March, 0.7 — May–June 2026);
- Apache-2.0 license, about 19 thousand downloads;
- on the Qdrant website the product is marked as beta: "The API and functionality may change in future releases"; there is no information about a 1.0 version or a compatibility policy;
- Windows is not officially supported, but the crate builds.

Research 05 criterion: **do not migrate before 1.0 if the p95 gain is less than 2× or RSS is higher than the managed variant.**

## Options

1. **Managed Qdrant** (current) — a process under the supervisor, `QdrantIndex` over gRPC.
2. **Qdrant Edge in the server process** — `EdgeIndex` behind the same `VectorIndex` trait.
3. **Edge now, managed as a fallback mode** — two engines in the delivery. Two store formats, doubled tests and build. Makes sense only if option 2 provides a gain by the criterion.

## Prototype

`crates/zam-index/src/edge.rs`, feature `edge` (not enabled by default; not included in the server or the kits).

- **Collection schema** — the same as `QdrantIndex`:
  - `dense`: cosine, originals on disk (mmap, `ChunkedMmap` — same as `Memory::Cold`), int8 scalar
    quantization quantile 0.99 in RAM, search with rescoring;
  - `sparse`: on disk;
  - HNSW m=16, ef_construct=100, payload_m=16; payload on disk; 2 segments;
  - payload indexes the same, `user_id` with `is_tenant`;
  - hybrid query: prefetch dense and sparse by chunks and dense by summaries, RRF k=60.
- **`{model_id, schema, dim}` metadata**: Edge has none, so they are stored in `zam_meta.json` next to the shard (atomic write). A shard without the file is treated as "not ours", like a collection belonging to another model.
- **Write durability is not like Qdrant** (see "API maturity"): a confirmed upsert before `flush` does not survive process termination. The prototype is left as measured, without `flush` on every write.
- **Synchronous API**: every call goes through `spawn_blocking`. A panic inside Edge becomes an error rather than crashing the server (in the managed variant a Qdrant failure is isolated by the process).
- **Indexing**: Edge builds HNSW only on an explicit `optimize()`, which blocks until completion. It is triggered by a background thread after a pause in writes (2 s debounce).
- **Tests**: a shared contract suite `VectorIndex` — `crates/zam-index/tests/common/cases.rs`, 11 cases. It is run for managed Qdrant (`tests/qdrant.rs`) and for Edge (`tests/edge.rs`). Edge additionally has 3 of its own tests: reopening, `optimize`, and a background optimizer with `drop_all`. All pass on Windows with Rust 1.99.1. One more — `confirmed_upsert_survives_process_exit` — records an Edge defect (loss of a confirmed write) and is marked `#[ignore]`. Process-specific tests (key, unavailability, crash) exist only for managed.

## Measurement methodology

`cargo xtask bench --edge`, `crates/zam-index/examples/index_bench.rs` example.

**Test bench:** Ryzen 9 5900X (24 logical cores), 128 GB RAM, data on HDD, Windows 11.

**Builds:**

- each variant is built from scratch in its own `CARGO_TARGET_DIR`;
- release delivery profile: thin LTO, 1 codegen unit, `crt-static`;
- for managed — without Edge in the binary;
- with M7.1 (task 7) the example is built with the `test-hooks` feature of the package: the `zam-index` dev-dependency on itself (`tests/worker.rs`) also applies to examples. Test points are not weighted; from the measurement path only the failure counter check under `drop_all` (one mutex per call) remains, and the worker and supervisor restart points are not covered by the benchmark. The ADR 0001 measurements were taken before this and have not changed.

**Isolation:** each measurement is a separate process. Managed RSS is the sum of the working sets of the Qdrant process and the client.

**Data:** 1,000,000 points × 1024, deterministic.

- Dense — a mixture of 1024 clusters on the unit sphere: point = center + noise, normalized. Cosine of neighbors within a cluster ≈ 0.5.
- Sparse — 761 windows of 200 bge-m3 tokens from the eval corpus (160 notes, vocabulary of 10,970 tokens, on average 118 nonzero). Weight grows with token IDF (0.02–0.35). Each point drops 20% of tokens, weights are scattered by ±20%.
- Payload — same as on the server: one tenant, 4 spaces, 3-level paths, levels
  chunk / section / note (85 / 10 / 5 %).

**Rebuild** — `reindex` from the `embeddings` cache:

- empty collection;
- upsert in batches of 256 points, up to 8 concurrently;
- waiting for indexing to finish: managed — collection status green for three consecutive polls, Edge — `optimize()`;
- 2 indexing threads, same as the `optimizer_cpu_budget` server;
- 2 search threads.

**Cache and memory tiers:**

- measurements were taken with a warm OS page cache: 128 GB of RAM holds both stores, so the HDD was barely read during search and open. Cold start was not measured.
- For managed, `sparse` is `Memory::Cached` (mmap with paging into cache), for Edge it is `on_disk` (`Memory::Cold`, on demand). In Edge, version 0.8 has no `Memory` in the sparse parameters, only `on_disk`. With a warm cache the latency difference is small. RSS favors Edge, since managed paging falls into Qdrant's working set.

**Search:**

- 3 runs per variant, each in a new process against a ready index;
- 100 warm-up queries, then 1000 hybrid queries in a row;
- a query is a perturbed target point (cosine ≈ 0.9) and its 12 sparse tokens;
- filter: tenant and 4 spaces, and for a quarter of the queries also a folder (1/8 of the corpus).

## Measurements

Search — median (min–max) across 3 runs.

| Metric | managed | Edge | Edge / managed |
|---|---|---|---|
| p50 of a hybrid query, ms | 17,84 (17,77–17,99) | 10,99 (10,89–11,00) | 0,62 |
| **p95 of a hybrid query, ms** | **21,89 (21,78–22,23)** | **13,72 (13,49–14,12)** | **1.60× speedup** |
| p99, ms | 23,48 (23,33–23,76) | 15,64 (15,47–16,31) | 0,67 |
| p95 with a folder filter, ms | 23,47 (23,29–23,57) | 14,72 (14,69–15,41) | 0,63 |
| Open (Qdrant start / shard load), s | 2,7 (2,5–3,0) | 5,9 (5,9–5,9) | 2,2 |
| RSS after open, MiB | 2 794 | 8 174 | 2,9 |
| **RSS after 1000 queries, MiB** | **4 264 (4 244–4 265)** | **9 196 (9 196–9 220)** | **2,16** |
| Target in top-10 / top-1 | 1,00 / 0,73 | 1,00 / 0,74 | — |
| Top-10 result overlap | — | 93 % | — |
| Rebuild: upsert, s | 531 | 4 363 | 8,2 |
| Rebuild: indexing (HNSW), s | 1 066 | 1 714 | 1,6 |
| **Total rebuild, min** | **26,8** | **101,3** | **3,8** |
| Peak RSS for the rebuild, MiB | 12 523 | 25 186 | 2,0 |
| On disk, GiB | 7,1 | 12,8 | 1,8 |
| Clean release build, s | 101 | 500 | 5,0 |
| exe size, MiB | 9,7 | 33,2 | +23.6 MiB |
| Delivery: exe + `qdrant.exe` 1.19.2, MiB | 9,7 + 82,5 ≈ 92 | 33,2 | −59 MiB |
| `zam-index` crates (host / all targets) | 235 / 276 | 433 / 529 | +198 / +253 |

The managed size and crate counts do not include Qdrant itself: `qdrant.exe` (82.5 MiB on Windows, about 91.6 MB on Linux) ships as a ready-made binary. Its dependency tree — the same engine plus the HTTP and gRPC servers — is not covered by our audit, since the binary is verified against the SHA-256 manifest. Therefore "+198 crates" is growth of the *our* build's tree, not of the total volume of third-party code: with Edge, the Qdrant engine code moves from a ready-made binary into our process and under our audit.

Observations:

- **Search.** Edge is 37–40 % faster across all quantiles: there is no gRPC and no serialization. Run-to-run variance is small (≤ 5 %), so it is nowhere near 2×. Quality is identical: the target is in the top 10 for both every time, and the results match 93 % of the time. The difference is the ordering of RRF-close candidates from 1024-dimensional clusters.
- **Memory and disk — Edge WAL.** Edge holds twice as much in-process, 8 GiB right after the shard loads, even though the original vectors are the same `ChunkedMmap`/Cold as in managed. The reason is the WAL (verified against the 0.8.0 source, `.toolchain/cargo/registry/src/index.crates.io-*/qdrant-edge-0.8.0/src/…`):
  - The Edge WAL is **never truncated**: `EdgeShard::flush` (`edge/edge_shard/mod.rs:254`) only
    flushes the WAL and segments; `SerdeWal::ack` and `Wal::prefix_truncate` (`shard/wal.rs:219`,
    `wal/mod.rs:410`) are never called anywhere in the crate. All 1 million upsert operations (≈ 4 KiB
    for the vector, sparse vector, and payload each) remain in `wal/` — this is exactly the extra ≈ 5.7 GiB on
    disk (12.8 versus 7.1 GiB);
  - on open, each WAL segment is mapped in full and read for CRC verification
    (`wal/segment.rs:222–280`, `Segment::open`): all WAL pages end up in the process working set.
    The RSS difference after opening (8 174 − 2 794 ≈ 5.3 GiB) is close to the WAL size;
    5.9 s from startup — mostly reading ≈ 5.7 GiB from warm page cache;
  - peak 25 GiB during rebuild — WAL, growing appendable segment, and HNSW construction all in one
    process.

  In managed Qdrant the WAL is confirmed (`ack`) after segments are flushed and is truncated, so it does not accumulate either on disk or in RSS. Without truncation, the Edge WAL grows with every write over the entire lifetime of the shard — for the server this is a blocking defect regardless of the criterion.

  For the server this means: the index RSS is added to the `zam-server` RSS with the model, and the §17 RSS targets are not met anyway (task 15).
- **Rebuild** takes 3.8 times longer. Upsert is 8 times slower, and the rate dropped during the write (per the progress journal, with marks roughly every 10 min: from ~200k points per 10 min at the start down to ~100k at the end). While the write is in progress, Edge does not optimize (`optimize()` is explicit and blocking only), and all points accumulate in a single growing appendable segment. Managed Qdrant optimizes in parallel with the write. The prototype can be sped up by calling `optimize()` every N points, but that is its own optimization scheduler, which does not need to be written in the Qdrant server.
- **Opening** takes twice as long as starting the Qdrant process: reading the entire WAL is added on top of loading segments (see above).

## Dependency audit

- **`qdrant-edge =0.8.0`, Apache-2.0** (compatible with the project's MIT license).
  - This is a single crate of roughly 247k lines: `segment`, `shard`,
    `sparse`, `quantization`, `wal`, `posting_list`, `blobstore` from the Qdrant server are copied inside.
  - `unsafe` — 616 occurrences in 84 files: SIMD, mmap, bytemuck.
  - The C/C++ quantization code is built through `cc`, and an MSVC branch with `/arch:AVX2` exists.
- **`zam-index` tree**: +198 crates on the host, +253 across all targets (235 → 433 and 276 → 529).
  - Licenses of the new crates: MIT / Apache-2.0 / BSD / ISC / Zlib / CC0 / BSL / Unlicense —
    all from `about.toml`. We take `self_cell` under "Apache-2.0 OR GPL-2.0-only" as Apache-2.0.
  - Unmaintained (RUSTSEC unmaintained):
    - `serde_cbor` 0.11 (RUSTSEC-2021-0127);
    - `bincode` 2.0 (RUSTSEC-2025-0141);
    - `docopt` 1.1 (archived).
  - Heavy dependencies not needed for our scenario:
    - `charabia`, `jieba-rs`, `vaporetto`, `whatlang` — tokenization of Chinese, Japanese,
      Thai, and Hebrew for the Edge full-text index;
    - `geo`, `tonic` with `tls-ring`, `tokio` with `full`, `rand` 0.7 and 0.10 alongside our 0.9,
      `nix`, `sysinfo`, `env_logger`.
  - Features do not disable any of this: the crate has no `[features]`.
- **Build:** a clean release build takes 5 times longer (101 → 500 s), the exe is 23.6 MiB larger, while the distribution is ≈ 59 MiB smaller: `qdrant.exe` (82.5 MiB) is not needed.
- **API maturity** — notes from working with 0.8.0:
  - **WAL is not replayed on open**: `EdgeShard::load` (`edge/edge_shard/mod.rs:110–170`)
    opens the WAL and segments but does not apply the operations from the WAL (`SerdeWal::read_all`,
    `shard/wal.rs:114`, not called in the crate), and segments reach disk only in `flush`.
    A confirmed upsert before `flush` is lost when the process exits: in the test
    `confirmed_upsert_survives_process_exit` a child process writes 100 points and exits without
    `Drop`, after opening there are 0 points. For the server this violates the rule "a task is closed
    only after a confirmed upsert". The workaround is `flush` after every write (synchronous
    flush of all segments). Its cost has not been measured.
  - **The WAL is not truncated** (see "Memory and disk — WAL Edge").
  - `JsonPath::new` is available only with the `testing` feature.
  - Feature flags and the multi-mmap check cannot be initialized from outside. Edge logs WARN
    "Feature flags not initialized!" on every operation. In the benchmark it is silenced via
    `qdrant_edge=error`;
  - `optimize()` blocks without cancellation, so `drop_all` waits for it to finish.
  - Logging goes through `log`, not `tracing`.
  - On HDD, creating a shard takes about 3 s, and each payload index takes 0.4–2.7 s
    (Edge tests take 65–85 s versus 110–120 s for managed with process spawning).
- **Support:** Qdrant releases minor versions every 2–3 months. The store format and API change between them: 0.6 → 0.7 → 0.8 in 5 months.

## Decision

**Do not switch to Qdrant Edge.** The server stays on managed Qdrant under supervision. `EdgeIndex` remains a prototype under the `edge` feature:

- it is not part of the server or the bundles.
- Once a week and on changes, `zam-index` CI runs clippy with the `edge` feature on Linux (`.github/workflows/edge.yml`) so the prototype does not fall behind the trait and its dependencies.
- Integration tests and bench are run manually: `cargo test -p zam-index --features edge`,
  `cargo xtask bench --edge`.

Neither condition of research criterion 05 is met, and Edge is not yet 1.0:

- p95 wins by **1.60×** (≥ 2× required).
- RSS for Edge is **2.16× higher** (it must not be higher).

Edge 0.8 exceeds the criterion and has two durability defects: the WAL is not replayed (a confirmed write is lost on failure) and is not truncated (disk and RSS grow with every write). In addition, it rebuilds the index 3.8× longer, adds about 200 crates to our build's dependency tree (three of them unmaintained), and takes 5× longer to build. In Edge's favor, the delivery is about 59 MiB smaller without `qdrant.exe`. A gain of roughly 8 ms at p95 per request does not pay for this: the search budget in §17 is 50–120 ms, and most of it goes to query embedding and SQLite.

The feature is not added to the main CI (`ci.yml`): a build with it takes about 8 minutes on every OS on every push, for code that is not shipped. A separate weekly workflow on a single OS catches desynchronization with the trait and with new dependency versions.

## Conditions for revision

Revise upon any of the following events:

- `qdrant-edge` 1.0 is released, or a compatibility policy for the store format is announced;
- Edge gains background optimization during writes, or `optimize()` becomes cancellable;
- Edge confirms and truncates the WAL (`ack` after `flush`) and replays it on open — without this, a switch is impossible regardless of any measurements;
- the project moves away from a separate process for other reasons: mobile or embedded platforms, or a ban on a second process.

When revising:

1. Update the version (`=`) and run the common `VectorIndex` test suite with `--features edge`, including `confirmed_upsert_survives_process_exit` (drop `#[ignore]` if it passes).
2. Repeat `cargo xtask bench --edge` on the same test bench.
3. Switch only if all of the following hold at once:
   - p95 wins by ≥ 2×;
   - RSS after requests is no higher than managed;
   - a full rebuild takes no more than 25 % longer than managed;
   - the dependency tree passes an audit: no unmaintained crates on the live path;
   - a confirmed write survives process termination, and the size of `wal/` after `flush`
     does not grow with the number of writes.
