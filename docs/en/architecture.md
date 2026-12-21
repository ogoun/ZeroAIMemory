# ZeroAIMemory: architecture

[Documentation](../README.md) · **English** · [Русский](../architecture.md)

Server components, storage principles, and data catalog (moved from README on 2026-11-28). Full details — [Specification §4–§6](specs/2026-10-17-zeroaimemory-tz.md).

```mermaid
flowchart LR
  subgraph clients["Machines 1..N"]
    agent["Agent: Claude Code, Codex, …"]
    cli["zam (CLI)"]
    browser["Browser: WebUI"]
  end
  subgraph server["zam-server (Rust)"]
    api["REST /api/v1"]
    web["WebUI (embedded)"]
    auth["Auth: administrator + tokens"]
    store["Store: SQLite + FTS5"]
    blobs["Attachments (SHA-256)"]
    ml["ML: ONNX Runtime, bge-m3, reranker (CPU / CUDA)"]
    worker["Indexing worker"]
    search["Search: FTS5 + vectors → RRF → [rerank]"]
    sup["Qdrant supervisor"]
  end
  qdrant[("Qdrant (child process)")]
  agent --> cli
  cli -- "HTTP, Bearer" --> api
  browser -- "HTTP, cookie" --> web
  web --> api
  api --> auth
  api --> store
  api --> blobs
  api --> search
  store -- "outbox index_jobs" --> worker
  worker --> ml
  worker -- gRPC --> qdrant
  search --> store
  search --> ml
  search -- gRPC --> qdrant
  sup -- "запуск, перезапуск, остановка" --> qdrant
```

Principles (Specification §4.1):

- **SQLite and attachment files are the source of truth.** Qdrant is a derived index; it is rebuilt from the `embeddings` table without inference.
- **The core is REST.** CLI, WebUI, and MCP (`/mcp`, starting with M4) operate through it.
- **History is append-only.** Revisions are never overwritten; deletions are soft.
- **Self-sufficiency.** Models are downloaded by pinned revisions and SHA-256 checksums and executed in-process with the server. ONNX Runtime is loaded dynamically, so without it the server starts in FTS-only mode.

Data catalog (`data_dir`, Specification §6.1):

```
<data_dir>/
  system.db                      # users, tokens, web sessions, audit log, settings, solution registry
  users/<user_id>.db             # all memory for one user, including nodes, revisions, chunks, FTS, embeddings and the queue
  blobs/<user_id>/<aa>/<sha256>  # attachments
  models/<id>/                   # ONNX models (ml.models_dir), each with LICENSE and model.toml
  qdrant/                        # managed Qdrant working directory with config/zam.yaml, storage/ and qdrant.pid
  previews/<user_id>/<sha256>/  # document preview cache (sheets, thumbnails, text). Safe to delete
  backups/                       # zam-server backup output and automatic backups (M6). Set dir in [backup] to change this path
  logs/
```

Qdrant in `managed` mode (default) listens only on `127.0.0.1` and receives a new API key on each start. It is bound to the server process: on Windows via Job Object, on Linux via `PR_SET_PDEATHSIG`. If it crashes, the server restarts it with a delay of 1 to 60 seconds; after 5 crashes within 10 minutes, it switches to degraded mode. `external` mode connects to an already running Qdrant instance. See Specification §4.3 and the "Qdrant" section of the installation guide for details.
