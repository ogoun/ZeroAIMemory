# Research 01. Analogues: memory systems for AI agents

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-10-17-01-analogs-agent-memory.md)

Date: 2026-10-17. Method: README, source code, issue titles (sorted by comment count). Issue bodies were not read.

## OpenViking (volcengine) — https://github.com/volcengine/OpenViking
- ~40k★, AGPL-3.0. A "context database" as a virtual filesystem `viking://` (resources/, user/{id}/memories|resources|skills).
- **Context tiers L0/L1/L2**: L0 — a one-sentence abstract, L1 — an overview, L2 — the full source. Stored alongside `.abstract.md` and `.overview.md` files. Summaries roll up through the directory tree.
- Write: automatic. On "session commit" the LLM extracts memory (asynchronously, with a delay before entries appear).
- Search: first select a directory subtree, then vector search within it (TrieHI). `find` (direct) and `search` (with planning based on session context).
- Integration: CLI `ov` (ls/tree/read/ggrep/find), HTTP, SDK, MCP, plugins for Claude Code/Codex/Cursor, hooks.
- Claimed (own benchmark): LoCoMo 57%→80% for Claude Code, −34…91% input tokens.
- Issues: #1258 non-reproducible accuracy (7.66%). #1549 L0/L1 unreachable by vector search. #3508 breaks on unexpected LLM response format. #4612 directory L0 entries not generated (lock, no rollup). #4043 LLM splits the user. #1119/#368 empty results with filters. #5038 slow.
- Conclusion: the tier + hierarchy idea is strong. The automatic LLM write pipeline is fragile and slow.

## Graphiti (getzep) — https://github.com/getzep/graphiti, https://arxiv.org/abs/2501.13956
- Temporal knowledge graph: episodes → entity nodes → edges (facts) with bi-temporality (`valid_at/invalid_at`, `created_at/expired_at`), communities.
- Contradictions: the LLM compares a new edge against similar ones. Old edges are **invalidated, not deleted**.
- Search: cosine + BM25 + BFS over the graph, RRF/MMR/cross-encoder. No LLM at query time (<1 s).
- Integration: MCP (add_episode, search_*, group_id), FastAPI.
- Issues: small models fail to follow the JSON schema. Many LLM calls per episode. MCP hangs at 100% CPU. Heavy graph database dependency (Neo4j/FalkorDB).

## personal-os (amanaiproduct) — https://github.com/amanaiproduct/personal-os
- Not a service: a scaffold of markdown (BACKLOG.md, Tasks/*.md with frontmatter, Knowledge/, GOALS.md) + scenarios in AGENTS.md/CLAUDE.md.
- Optional MCP with deduplication (threshold 0.6, merge/link/cancel). `auto_create:false` — human confirmation.
- Strengths: strict limits (P0≤3), dedup before write, scenarios directly in instructions, GC of closed tasks after 30 days.
- Weaknesses: no search/embeddings, single machine only.

## Other analogues
- **basic-memory** (https://github.com/basicmachines-co/basic-memory) — closest match: markdown files = source of truth, SQLite = index, observations `- [category] факт #tag`, wiki-relations, hybrid FTS + vector (FastEmbed), ~20 MCP tools (many), `doctor` for consistency checks.
- **mem0/OpenMemory** — the LLM decides ADD/UPDATE/DELETE/NOOP. Criticism: silently deletes valid memories, confuses revocation with update (https://dev.to/mukesh_13/mem0-auto-resolves-memory-conflicts-for-you-until-it-silently-deletes-one-you-still-need-4f4m, https://tianpan.co/blog/2026-05-17-the-agent-that-remembers-what-you-took-back).
- **Letta** — core memory in context + archival vector + sleep-time consolidation. Experiment: an agent with only file tools (grep/open) — 74% on LoCoMo vs 68.5% for mem0 (https://www.letta.com/blog/benchmarking-ai-agent-memory). Counterargument: files are insufficient at large scale/multi-hop (https://buttondown.com/nicoloboschi/archive/file-based-agent-memory-great-demo-good-luck-in/).
- **Claude Code native**: CLAUDE.md (hierarchy), auto memory — `MEMORY.md` index (~200 lines) + thematic files on demand. No sync between machines. Anthropic memory tool (`memory_20250818`) — file operations over `/memories`. Conclusion: the vendor chose files + table of contents.
- **Cognee** — graph + vector, same problem of expensive LLM writes.

## MCP vs REST/CLI
- MCP bloats context with tool definitions (third-party measurements: 44k vs 1.4k tokens for CLI: https://www.apideck.com/blog/mcp-server-eating-context-window-cli-alternative.md), partially mitigated by deferred tools in Claude Code (https://www.checklyhq.com/blog/mcp-vs-cli-token-efficiency/).
- 2026 consensus: REST core, thin MCP (5–8 tools) + CLI/skill as adapters.

## Staleness and conflicts
| Approach | Where | Problem |
|---|---|---|
| Bitemporal invalidation | Graphiti | LLM solution, expensive |
| LLM UPDATE/DELETE | mem0 v1–v2 | Silent loss |
| Append-only + ranking | mem0 v3 | Stale entries surface |
| Human edits markdown | basic-memory, Claude Code | Transparent, but manual |
| Background consolidation | Letta, OpenViking | Non-determinism |

No one has found a response cache with invalidation on source changes — a niche for ZeroAIMemory.

## Takeaways for ZeroAIMemory
1. L0/L1/L2 tiers for each note and tree node. Index all levels.
2. Subtree search (filter by path/group), test with empty filters.
3. Hybrid search without LLM at query time. Use LLM only for summarization.
4. Bitemporality for insights: do not delete old entries, mark them. Revocation ≠ update.
5. Explicit writes (agent calls a tool). Auto-extraction only as suggestions with confirmation. Deduplicate before writing.
6. Cache with precise invalidation by source versions, check on read.
7. REST core + thin MCP + CLI + Claude Code hooks.
8. Human and vault are physically outside the index.
9. GC/archiving, digest size limit.
10. `doctor`: consistency across SQLite ↔ blobs ↔ vector index.
11. Explicit indexing status (`indexed/pending`), otherwise "just-written entries cannot be found."
12. The file metaphor (paths, tree/read/grep) is familiar to agents.
