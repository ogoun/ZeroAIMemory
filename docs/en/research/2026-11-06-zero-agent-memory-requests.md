# Proposals for improving ZeroAIMemory from the zero-agent project

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-11-06-zero-agent-memory-requests.md)

**To:** ZeroAIMemory (ZAM) development. **From:** zero-agent project, `H:\Documents\GitHub\ZeroAgent`. **Date and snapshot:** 2026-11-06, branch `m6-token-economy`, HEAD `13b0bac` plus an uncommitted working copy.

## Context

zero-agent is a custom agent written in Rust that works with ZAM natively as an HTTP client: no hooks, no `zam mcp`, with an explicit `X-Zam-Session` session per agent and subagent. It has a swarm of subagents that read and write to memory concurrently, as well as a registry of reusable utilities in a shared section.

**How this was obtained.** ZAM code and documentation were read, the server was not run. Conclusions about behavior were drawn from reading the code and tests, and two separate checks verified them against the source. Items that should be confirmed with a test are marked. Line numbers refer to the snapshot above and may shift.

**Status.** These are proposals. The decision, scope, and order are up to you. If a task is already closed in the M6 plan or a better solution exists, the proposal can be rejected. The first release of zero-agent does not block any item: each one has a workaround.

**Constraint on the zero-agent side.** No third-party code is pulled into the zero-agent repository, so it will not use ZAM's shared crates. Hence the form of CR-5: a description and test examples, not a crate.

**Numbering** of CRs matches `docs/specs/2026-11-06-zero-agent-tz/04-memory-contract.md`, numbers have gaps.

## Summary

| ID | Priority. | What | Purpose |
|---|---|---|---|
| CR-20 | P0 | Note idempotency | A retry after a failure duplicates the text |
| CR-4 | P0 | Changelog | The agent does not see a status change when polling |
| CR-7 | P0 | `/recall` parameters for the native agent | The 200 ms timeout is set for hooks, fields are hidden |
| CR-8 | P0 | Unified explicit session tracking | Some tokens are sent to `unattributed` |
| CR-9 | P0 | Contract description and compatibility | The agent needs to check the version at startup |
| CR-1 | P1 | `artifact` entry type | Utility registry with a contract and versions |
| CR-18 | P1 | Hints and commands from Knowledge | Utilities should surface automatically |
| CR-19 | P1 | Entry provenance | Protect memory from poisoning |
| CR-2 | P1 | Tokens with scope | Narrow permissions for a subagent |
| CR-3 | P1 | Subagent identity | Attribution and session tree |
| CR-5 | P1 | Trigger and masking description | Native client compatibility |
| CR-6 | P1 | Atomic task dispatch | Swarm without brute force and 409 |
| CR-10 | P1 | Deduplication under race conditions | Parallel workers bypass the check |
| CR-12 | P1 | Batch write | Many short facts from the swarm |
| CR-11 | P2 | Wait for indexing in search | Semantic read-your-writes |
| CR-13 | P2 | Shared scope across users | Utility sharing |
| CR-14 | P2 | Filter by tags and `data` | Tags are not filtered in search right now |
| CR-15 | P2 | Service token issuance | Automatic deployment, benchmarks |
| CR-16 | P2 | Structured MCP responses | The text is not a contract right now |

## P0

### CR-20. Idempotent note creation and editing

**Problem.** `Idempotency-Key` works only for journal entries (`POST /spaces/{space}/entries`, `crates/zam-server/src/api/entries.rs:303`) and REST `/supersede` (`api/insights.rs:905`). `POST /nodes` and `PATCH /nodes` have no such protection. If the client sends `op: append` and the response is lost, a retry duplicates the text. zero-agent keeps a local write queue when the connection drops, so this case is expected.

**Proposal.** Accept `Idempotency-Key` on `POST /nodes`, `PUT` and `PATCH /nodes/{id}` with the same semantics as journal entries: a retry returns 200 and the original result, and a body mismatch returns 422. In MCP, pass the `idempotency_key` argument into `memory_write`.

**Done when** two identical `PATCH append` calls with the same key produce a single insert.

**Workaround.** Before retrying, the agent checks the note revision.

### CR-4. Change feed

**Problem.** `since` in `GET /spaces/{s}/entries` filters `created_at`, not `updated_at` (`store/entries/mod.rs`, `EntryFilter`; `read.rs:41`). A status change or `next_step` on an existing entry cannot be seen by polling. There are no push channels: SSE, WebSocket and long-poll are absent. After a connection drop the agent cannot resynchronize.

**Proposal.** `GET /spaces/{s}/changes?since_seq=&limit=` with a monotonic cursor and an event type (`created`, `updated`, `status`, `superseded`, `deleted`). Minimal variant: a `updated_since` parameter in `/entries` with ascending sort.

**Done when** a task status change is visible to the next poll, and the cursor skips no entries under concurrent writes.

**Workaround.** Re-read the entries of interest by id.

**Not requested:** turning memory into a bus. The bus lives in zero-agent.

### CR-7. `/recall` parameters for the native agent

**Problem.** `recall.timeout_ms` = 200 ms is calculated for the hook budget (`api/recall.rs:97-102`). A native agent can wait longer at startup and get the full digest. The `source` field is accepted by the `memory_recall` MCP tool but is not declared in the schema (`mcp/tools.rs:1428-1444`). The same applies to `agent_block_version`.

**Proposal.** Add the `timeout_ms` parameter to `RecallReq` with an upper bound from the configuration. Declare `source` and `agent_block_version` in the MCP schema.

**Done when** a request with `timeout_ms: 1000` on a slow disk returns the full digest.

**Workaround.** One deferred retry at `warnings: ["recall timeout"]`.

### CR-8. Unified accounting of an explicit session

**Problem.** `account()` accounting looks only at the `mcp/mod.rs:257,301` header, while `/recall` treats a session as explicit based on the body field (`api/sessions.rs:127-128`). Reading the code, `memory_recall` with `session_id` in the arguments but without a header falls into `tokens_unattributed`. This is not confirmed by a test, please verify. `memory_search` and `memory_read` have no `session_id` field in MCP.

**Proposal.** Align the behavior: if the session is set in the body or the header, accounting goes into it. Add `session_id` to the `memory_search` and `memory_read` schemas.

**Done when** a test shows accounting in the intended session for both ways of setting it.

**Workaround.** zero-agent always sends the header.

### CR-9. Contract description and compatibility

**Problem.** There is no OpenAPI schema, and the JSON shape is defined by the handlers. The branch with part of M6 calls itself `0.0.10-m5.7`, so the version alone is not enough. The `features` list appeared on the branch and is not yet documented as official. In `v0.0.10-m5.7`, `/health` returns only `status, version, git, uptime_s`.

**Proposal.** Document `/health.features` as the official way to discover capabilities, with a flag for each feature (`focus`, `snapshot`, `holdout`…). Publish OpenAPI for `/api/v1`. Record the `/api/v1` compatibility promise or the rule for breaking it.

**Done when** the client determines feature availability from `features` without probe requests.

**Workaround.** zero-agent keeps response snapshots and contract tests on its side.

## P1

### CR-1. `artifact` entry type

**Problem.** The customer needs a shared section for scripts and utilities: full description, a clear contract, language version, and the ability to replace outdated ones. Such a section does not exist and is not planned. The closest is `insight` `pattern` with `scope: global`, but the `data` schema is free-form and unchecked, and notes have no status or replacement.

**Proposal.** A new type of `artifact` entry, link `s:`:

```json
{
  "artifact_type": "script | utility | prompt",
  "name": "pdf-tables",
  "version": "1.2.0",
  "language": "python",
  "language_version": ">=3.12,<3.14",
  "entrypoint": "main.py",
  "input_schema": {},
  "output_schema": {},
  "effects": ["fs.read:input"],
  "network": false,
  "deps_lock": "sha256:…",
  "platforms": ["windows-x64", "linux-x64"],
  "sha256": "…",
  "verified_at": "2026-11-06",
  "eol": {"language": "2029-10"}
}
```

`active`, `revisit`, `deprecated`, `superseded` statuses. Strict schema validation. Body or attachment with the source. Search filters `artifact_type`, `language`, `name`. Lives in Knowledge and persists across solutions. Source code indexed as text.

**Done when** the utility can be published, found by purpose, replaced with a new version via `supersede`, and search returns only the active one.

**Workaround.** `insight` `pattern`, `scope: global`, contract in `data.tool`, validation on the agent side.

### CR-18. Hints and verified commands from Knowledge

**Problem.** The hint for a request takes only insight and Rules: Knowledge notes are not included (ZAM specification §10.3). "Verified commands" in the digest come only from the solution, not from Knowledge (ZAM specification §7.10). A utility from a shared section will not surface on its own.

**Proposal.** A setting that includes `verified_at` notes and `artifact` Knowledge entries in the digest and hints, with a limit.

**Done when** a utility from Knowledge is shown in another solution on a trigger or request.

**Workaround.** A paired `insight` with a trigger.

### CR-19. Entry provenance

**Problem.** Memory is a well-known attack vector: in public reports, auto-replacing a note with a new entry let a poisoned README substitute a fact in 216 of 216 attempts (secondary source). Hermes has CVE-2026-10223 for the same class. In ZAM an entry stores the author but not the data source. `data` is strict about `task`, `question`, `term` (an unknown key returns 422, `store/tasks.rs:155`, `store/questions.rs:234`), while in `idea` the `data.origin` field is a `human|agent` string (`store/ideas.rs:334`). There is no single place for this.

**Proposal.** A top-level field on all entries and nodes:

```json
"provenance": {"source_kind": "user|tool|web|file|peer|agent",
               "source_url": "…", "tainted": true, "run": "…"}
```

Search filter `filters.tainted`. Boosts do not raise tainted entries above trusted ones. An entry with `tainted: true` cannot automatically replace `axiom` or `theorem`.

**Done when** an entry's provenance is visible in the card, and `supersede` rejects a trusted entry as tainted or requires confirmation.

**Workaround.** `src:*` tags, `tainted`, `message` field, rules on the agent side.

### CR-2. Tokens with a scope

**Problem.** A token belongs to a user and has only `rw` or `ro` (`migrations/system/0001_init.sql:10-21`). There is no expiry and no binding to a solution. It opens the entire user memory except Human, including Vault and other solutions. Only WebUI or an administrator (`auth/user.rs:220-226`) can issue a token, not a token.

**Proposal.** Token fields: `solutions[]`, `spaces[]`, `expires_at`, optional `agent_id`. A route for issuing a child token with permissions no broader than the parent's.

**Done when** a sub-agent token cannot see Vault or other solutions.

**Workaround.** Restrictions on the agent side: the Vault tool is not provided, and the gateway filters solutions.

### CR-3. Subagent identity

**Problem.** The `parent_id` link exists and the index exists, but there is no API for fetching children (`api/sessions.rs:377-382`, `deny_unknown_fields`). The revision author stores `session_id`, and sessions are deleted after 30 days, so the author type is lost.

**Proposal.** `GET /sessions?parent_id=` or `GET /sessions/{id}/children`. `agent_id` and `agent_type` in revisions and `author`. Retention period accounting for the tree.

**Done when** a year later the entry shows which sub-agent type created it.

**Workaround.** The agent keeps the tree on its own side.

### CR-5. Trigger and masking description with test examples

**Problem.** The mapping of triggers, `err_fp`, and symbols lives only in the `zam` client. The native agent reproduces this logic in its own code and must match it. The `keyword` type is stored and returned, but neither the server nor the hooks match it (`cli/cmd/insight.rs:41` only accepts).

**Proposal.** A document with the exact rules for `file_glob`, `command_regex`, `error_regex`, `keyword`, `err_fp` normalization, and secret masking, plus a file of input–result test examples. Decide the fate of `keyword`: match it or remove it.

**Done when** an external client passes the test examples.

**Workaround.** Contract tests check against `zam` behavior.

### CR-6. Atomic task assignment

**Problem.** `claim` is advisory, and there is no "take next": list, attempt, and on 409 the next candidate. The guarantee against a race between two `claim` is not described in the documentation, writes are serialized by a single writer, and there is no load data.

**Proposal.** `POST /entries/claim-next {space, filter, ttl_min}` returns the claimed task or 204. Optional strict claim: a third-party edit of the task returns 409.

**Done when** N parallel clients receive different tasks without 409.

**Workaround.** The working queue lives in the agent's SQLite; ZAM stores a long-term mirror.

### CR-10. Deduplication under a race

**Problem.** The check in `api/insights.rs` runs before the write transaction, and the cosine part works only after vector indexing. From reading the code, two workers can write similar `insight` in parallel. Not confirmed by a test.

**Proposal.** A deduplication key set by the client (`dedup_key`), with uniqueness enforced in the transaction. Or a header check inside the write transaction.

**Done when** a parallel write with the same key creates one entry and returns 409 for the second.

**Workaround.** The agent gateway serializes writes to the solution.

### CR-12. Batch writes

**Problem.** A swarm writes many short facts, and each entry is a separate HTTP request and transaction. There is one writer per database, with a 30 s lock wait. A batch `files/changed` already exists (up to 500 files), but there is no batch for journal entries.

**Proposal.** `POST /spaces/{s}/entries:batch` up to N entries in a single transaction, with a result per entry and idempotency per item.

**Done when** writing 100 entries as a batch takes noticeably less time than 100 requests.

**Workaround.** The agent gateway merges entries and rate-limits.

## P2

### CR-11. Waiting for indexing in search

**Problem.** FTS sees an entry immediately, while the vector lags. Semantic read-your-writes is currently only available through `pending_count` polling.

**Proposal.** Add a `wait_indexed_ms` or `min_seq` parameter to `/search`.

**Workaround.** Read your own entry by id.

### CR-13. Shared scope between users

**Problem.** Knowledge is personal; a participant in a shared solution cannot see it. Utilities cannot be shared between users.

**Proposal.** A `shared` namespace or a system-level solution with roles.

**Workaround.** Not needed currently: all agents belong to a single owner.

### CR-14. Filter by tags and `data`

**Problem.** There are no tags in search (`api/search/mod.rs`), they exist only in the chunk context prefix. Only `data_kind` is available via `data`.

**Proposal.** Add `filters.tags` with selection by `data` keys.

**Workaround.** Use the `GET /spaces/{s}/entries?tag=` feed and filter on the client side.

### CR-15. Service token issuance

**Problem.** Tokens can only be issued through the WebUI or by an administrator. Automated deployments and benchmarks where each run starts from a memory snapshot are blocked by this.

**Proposal.** Add a `zam-server token issue` command on the server and per-token limit configuration.

**Workaround.** A copy of the data catalog with a pre-issued token.

### CR-16. Structured MCP responses

**Problem.** The MCP response is Markdown. `format: "json"` returns JSON inside text without `structuredContent`. Parsing text is fragile.

**Proposal.** Add a `structuredContent` field or a stable schema when `format: json` is used.

**Workaround.** For parsing, the agent uses REST.

## Appendix. Observations from reading the code

These are not requests, but remarks that may be useful.

| Observation | Where |
|---|---|
| `memory_read` with a fresh `focus` field returns 400 until task 7b is done: `items` goes into `deny_unknown_fields` | `mcp/tools.rs:824`, `api/read.rs:120-132` |
| `brief` without `session_id` marks the display in the header session, that is, the parent, and suppresses its hints. Easy to get wrong | `cli/cmd/hook/subagent_start.rs:78-86` |
| `memory_writes` also grows from `claim`, `release`, `POST /cache`, and status changes. It works poorly as an "entries written" indicator | `api/mod.rs:121-186` |
| The digest shows only `in_progress` and `blocked`; a claimed task in `open` is not visible | `api/recall.rs:633` |
| `.zeroaimemory/area.toml` is described in the ZAM specification, but is not read by either the client or the server | ZAM specification, line 1202 |
| The README is outdated: M6 is "planned", the instruction block v2 (6 in the code), MCP over HTTP instead of stdio | `README.md`, `crates/zam-core/src/lib.rs:21` |
| Comments are outdated: `hook` has five types (six in the code), `hooks` has nine keys (ten), "expiry" of a token (the column does not exist) | `cli/main.rs:284`, `api/recall.rs:51`, `mcp/mod.rs:13` |
| The `memory_update_entry` description is incomplete: `propose` and `decide` also lack `rev` | Tool description |
| The `w:` prefix works, but is not listed in the reference lists | `mcp/tools.rs:15`, `api/read.rs` |
| Session snapshot: the table and types exist, but there is no route yet. zero-agent will send a neutral snapshot on its own and does not need journal parsing. We are not requesting a separate change, this is your task 17c | `store/snapshots.rs` |

## What is useful to learn in the response

1. Which items were accepted, which were rejected, and why.
2. The expected order relative to M6 and M7.
3. Which of the described behaviors are incorrect.
