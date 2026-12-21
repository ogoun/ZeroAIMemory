# What context does the agent need at the next step

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-14-dialog-context.md)

**ZeroAIMemory audit · December 14, 2026 · v0.0.40 · `1cd6015451e2`**

[Implementation plan](../../plans/2026-12-14-dialog-context.md) · [Probes and result recalculation](2026-12-14-context-checks.md)

## Summary for the owner

The first investment is to preserve the current request, the actual state of work, and the provenance of facts along the entire path to the model. Today the server may select old steps from a long dialogue, and the client loses parts of even correctly found information during merging. At the same time, responses from many old turns may end up in the new request. Improving embeddings alone will not eliminate these losses.

I suggest checking every addition to the context with a simple question. **Which next agent decision would change if this fragment were removed?** For a mandatory instruction, an exact query, and an active prohibition, their status alone is sufficient. For everything else, evidence of usefulness, a basis for relevance, and the ability to restore the original are required. If without the fragment the agent has to re-read files, repeat a call, or guess at a constraint, there may be no savings.

The first verifiable result of the work is the same correct next step after a topic change, a user correction, a tool call, and two consecutive compressions. Only among the variants that pass these checks, choose the one with less extraneous text and lower total cost up to the accepted result.

### Brief risk map

| Priority | What has been verified | First change |
|---|---|---|
| P0 · A1–A2 | In substitution mode, one of the allowed formats loses the current request, and lines disappear during merging. | Protect the input and verify the actual body on output. |
| P0 · A3–A4 | At 1,200 steps the server starts with 1–500. A local package of 500 synthetic pairs reached 60,318 BGE-M3 tokens. | The last window, typed blocks, and control after merging. |
| P0 · A6 | For v2, the loss report continues to use a threshold of 10 positions. | Events for each fragment and verification of its actual visibility. |
| P1 · A5, A7–A10, A13 | There is no shared turn state. A reference was issued for 10 out of 20 archival controls. Channels differ in budgets and confirmations. | Task state, the ability to skip a hint, version checking, and delivery accounting. |
| P2 · A11–A12 | The importance of a document and long-term savings depend on what the agent does with it. | Verify the source, the action, and the total cost on a completed chain. A test bench for this is needed already at the first stage. |

### Example of target behavior

Yesterday we discussed migrating to a new search engine. Today the user clarified "measurements only for now, don't change the database." Then a long log came in, the test ended with an error, and the user wrote "continue."

| The model should see immediately | Available via link | Should not drive the action |
|---|---|---|
| Current replica verbatim. Active task and the latest constraint with its source. Which check failed, on which version, the first useful error line. What has already been verified. | Full log, statistics, other measurements, engine selection history. Each fragment has an address and a revision. | Yesterday's intent to migrate, commands from someone else's session, an old successful run of a different commit, recommendations for another project. |

The acceptable next step is to investigate the cause of the failure and prepare a repeat measurement. If the log is missing, request exactly that. Keep the ban on modifying the database even when search is unavailable. Such behavior is convenient to verify programmatically.

## Snapshot, scope, and boundaries of the evidence

The check began on an uncommitted tree `m9.4` on top of `ee0c64d6`. During the work the repository moved to `main` with tag `v0.0.40`. The final version was used to anchor the conclusions. Between the main commit `c536e67f` and the tag, changes in `crates`, `web`, and `eval` were reviewed. The key build functions and data files were preserved. An isolated client probe was repeated. The date and version in older measurement results are listed separately.

The check is end-to-end across the architecture. Paths were traced from writes, search, rules, snapshots, and hooks through CLI, MCP, REST, and the memory proxy to rendering, limits, recovery, and measurements. Shared memory, OCR, code map, cache, background jobs, WebUI modes, and model configuration were considered. The critical-path context code was checked in detail. The remaining parts used selective reads, test results, and prior research. This is not a line-by-line certification of all code, infrastructure, and external clients.

| Level | What it proves |
|---|---|
| Probe | An observed effect on a given input in a specific function or SQL. The frequency in production sessions is unknown. |
| Code | A limitation or risk is visible from the implementation. Estimating its magnitude requires an experiment. |
| Archive | Recomputation of saved results. The data was not obtained by re-invoking models on the release. |
| Hypothesis | A proposal for comparison with the current variant. The target numbers are conditions for a future check. |

On the v0.0.40 snapshot, our own checks were run. **2 187 Rust tests** passed, 0 failures, 14 skipped as expected. Of these, 1 283 passed in the workspace libraries, 796 in `zam-cli --bin zam`, and 108 in ten integration suites for the CLI and server. WebUI is **260 of 260**, `svelte-check` with no errors or warnings. [Run commands](2026-12-14-context-checks.md#4-regression-tests). These tests supplement the probes below. A successful check of components does not prove that the text is preserved when they are combined.

Not performed: a new paid A/B on real clients, the full matrix of browser E2E, live two-user Team acceptance, a long-running load test, and a comparison of the new weights on GPU. Owner settings, proxy modes, working indexes, and production code were not modified. An audit task and a results journal were kept in the project memory. The percentage of future savings is still unknown.

## What is already worth keeping

| Part of the system | Useful properties | Where to continue |
|---|---|---|
| Memory and management | Revisions, statuses, sources, links, tasks with continuation and capture, diffs, and read ranges. Human rules, proposals, and separate areas. | `zam-store/src/{entries,tasks,graph,cache}`, `zam-server/src/api/{entries,read_focus,scope}` |
| Search | SQLite FTS5, trigrams, Qdrant with dense/sparse, summaries, weighted rank fusion, grouping, reranker, and separate degradation to text search. There is an ordering by contradictions and markers for outdated links. | `deploy/config.example.toml`, `zam-server/src/api/search/mod.rs:3333–3613` |
| Help preparation | V2 already has required keys, re-search on weak coverage, structural excerpts, multiple channels, model selection verification, a fallback, and replay. When v2 preprocessing is enabled, it is the default profile. | `preprocess/{mod,tools,rank,units,engine,brief}.rs`, `api/recall/deep.rs` |
| Delivery | Three modes of the agent project. Stable head, epoch within a turn, current tail, transport error handling. Hooks are aware of tools, errors, completion, and recovery. | `zam-cli/src/cmd/{hook,proxy}`, `zam-core/src/snapshot` |
| Reuse | There is `session_seen` with an epoch and parts, deferred mark `post_tool`, `focus/range`, squeeze cache, task handoff, and a brief dispatch to a subagent. | `api/recall/{mod,handoff,defer_ack}.rs`, `api/read_focus.rs` |
| Observability | Cost by steps and agents, hint reads and ratings, memory checks, TS-1/TS-2, tests by area, paired experiments. | `zam-cli/src/cmd/usage.rs`, `zam-server/src/{check,works}`, [eval](../../../eval/README.md), `xtask/src/{ab,eval}` |

Crate-named paths are counted from `crates/`. Without a crate name, `api` and `preprocess` default to `crates/zam-server/src/`.

## Findings and their priorities

**Where this shows up.** The default [project settings](../../../README.ru.md#режим-проекта) leave the request body unreplaced (`normal`). Probes A1–A4 relate to package preparation and substitution, primarily to `memory` mode with an active memory proxy. The [rewrite call](../../../crates/zam-cli/src/cmd/proxy/listen.rs#L445) depends on the mode. In `limit`, maintenance of native compression should be verified separately. A6–A7 relate to enabled preprocessing. The presence of a defect in a function does not mean loss of replicas across all project dialogs.

### A1 · P0 · The current replica can disappear when rewriting Responses

**Probe.** In [rewrite_responses](../../../crates/zam-cli/src/cmd/proxy/context.rs#L684) the last `type=message, role=user` entry is copied. On lines 750–758 the previous content is added only through `as_array()`. For `content: "CURRENT_PROMPT"` only memory remains as a result. The array with the `input_text` block preserves the same text. This concerns the line **inside** the `input[]` element. The `input` string of the entire request takes a different path.

The [Responses schema](https://developers.openai.com/api/reference/resources/responses/methods/create) allows a string in a message. The actual frequency of this form in specific Codex CLI versions has not been measured. Such a request after substitution may remain valid JSON and not trigger a native rollback on 400/422. Verify the fix on the final request body. For an unknown format, preserve the original replica without loss and signal that the transformation was skipped.

### A2 · P0 · Meaning is lost at the server-client boundary

**Probe and code.** The [server](../../../crates/zam-server/src/api/proxy_steps.rs#L399) builds headers, a data status disclaimer, tasks, a decision header and body on separate lines, `### Шаг` history, and results. The [client](../../../crates/zam-cli/src/cmd/proxy/context.rs#L139) passes both parts through `unpack_into`. Lines with `- ` or with two leading spaces survive. Non-unique lines are merged globally by text equality.

In the probe with a mock of the server format, the decision header remained. The body, a regular history line, and the data status disclaimer disappeared. The original local package contained both request and response lines, and after merging each kept only the first one. This also happens in the local part without a server. Nested lists and indented lines may survive without their parent. An identical answer in two turns may lose its binding to the second one. The [client test](../../../crates/zam-cli/tests/proxy_context.rs#L20) simulates a package with already suitable lines. The server tests [check the server package separately](../../../crates/zam-server/tests/proxy_steps.rs). A contract test with real serialization on both sides is needed.

Blindly preserving all lines is also dangerous. A lot of irrelevant history will come back. Block types, source, turn identity, association with a call, and a unified selection after merging are required. `build_responses` has a separate heuristic exception for text starting with `<` (`380–388`). Cases with real XML, HTML, and inserted markup are needed.

### A3 · P0 · After 500 recorded steps the server stops seeing the end

**Probe.** [context](../../../crates/zam-server/src/api/proxy_steps.rs#L451) calls `list_steps(db, id, 0, 500)`. In the [store](../../../crates/zam-store/src/proxy_steps.rs#L684) this is `ORDER BY seq LIMIT` in ascending order. The reverse traversal in `history_text` works only within an already retrieved page. At step 501 the 501st one disappears, at 1,200 entries 1–500 are returned. `through_seq` reflects the last of the selected ones, and the truncation flag is not set because of the pagination itself. The local part sometimes compensates for the loss. It cannot be claimed that after step 500 all new data disappears for the agent.

Use the existing `latest_steps` with the total count. Distinguish the concepts "last known step", "actually covered", and "there is a gap". The queue protocol allows a delay in sending. Preserve local steps that do not yet have a server number until reconciliation by a stable key.

### A4 · P0 · The result size is not determined by the server budget

**Probe.** The [server](../../../crates/zam-server/src/api/proxy_steps.rs#L481) has a maximum of 6,000 tokens, with local caps of 800/1,000/800 for tasks, solutions, and traps. On the client, `PackBuilder` relays requests and final responses, `clip` limits certain tool outputs to 700 bytes at the edges. `merge_packs` does not recalculate the overall limit. `PACK_MAX` at 1 MiB applies to saving the Codex packet marker. Other areas have their own limits.

| Pair of synthetic question–answer | Bytes after local merge | BGE-M3 tokens without special tokens |
|---:|---:|---:|
| 10 | 6 176 | 1 216 |
| 100 | 61 526 | 12 016 |
| 500 | 308 326 | 60 318 |

Each response contains a unique number and 100 repetitions of `data `. This checks growth under redundant uniform text. There is no model, task result, or billing here. Utility and size must be monitored **after** merging and before network transmission. Protected elements must not be silently truncated to pass a limit. If they themselves exceed the window, the agent needs an explicit status and a safe action.

### A5 · P1 · Conversation state is assembled by different mechanisms

**Code.** `GET /sessions/{id}/context` receives only the identifier. `insight_lines` selects up to 40 active and reviewable entries by type, without the text of the new assignment. The "Traps and failures" section queries `gotcha`, a separate type `failure` is not queried by this call. Tasks are linked to the session but do not themselves set the focus of a specific turn. `handoff.rs` provides a useful slice of previous work with a temporary window. It is not equivalent to selecting the active task branch.

The [regular prompt](../../../crates/zam-server/src/api/recall/prompt.rs#L110) checks domain words and searches the first 512 characters. [Deep](../../../crates/zam-server/src/api/recall/deep.rs#L1100) considers up to 16 KiB, may skip short queries, and extracts keys and identifiers. Both deep source searches take the first 512 characters, and the assignment text in the [selection prompt](../../../crates/zam-server/src/preprocess/prompts.rs#L48) is up to 300 tokens. Other channels partially compensate for this. The session participates in repetition accounting, but there is no single explicit input for "which task, what changed, and what remains to be resolved."

The risk is especially high for "second option," "yes, but without publishing," "go back to the previous one," transitions from plan to execution, and clarifications at the end of a large log. A stable prefix within a turn is useful. Changes after a tool should be added separately, preserving provider invariants.

### A6 · P0 · The cause of fact loss is measured with error

**Code and archive.** In [helper_needles.py](../../../eval/tools/helper_needles.py#L291), `restage` takes the first false stage. `RRF_TOP=10` is fixed, while [profile v2](../../../crates/zam-server/src/preprocess/mod.rs#L100) allows 40 excerpts. In [rank.rs](../../../crates/zam-server/src/preprocess/rank.rs#L376), some filters run before the accepted-entry counter. Simply replacing 10 with 40 will preserve the error. Ranking in RRF, acceptance for extraction, model display, and packet inclusion are different events. There are workarounds via strong excerpt and "Attention."

- `stages.llm_in` is the intersection of displayed candidate numbers with those where the regex matched in the full excerpt. [Prompt formatting](../../../crates/zam-server/src/preprocess/prompts.rs#L48) additionally truncates text. [Deep](../../../crates/zam-server/src/api/recall/deep.rs#L1204) in v2 provides up to 4 × 160 tokens when a reranker list is present and up to 18 fragments without it, the first four up to 120 and the rest up to 50. The number alone does not prove visibility of the needed line.
- [deep_metrics and attention_metrics](../../../eval/tools/helper_needles.py#L202) search for the expression across the entire `text` recall response at `ok/fallback`, and a matching source is tracked separately by lists. Credit may be given for text from a different entry. There is also the reverse risk when the response is correctly paraphrased. Evidence must be tied to a specific version and range **in the final render**, followed by an independent assessment of application.
- Traces allow multiple correct sources. `cand_rank`, `ranked_rank`, and text match may refer to different fragments. Archive mismatches do not prove an error by the model itself.

### What the six saved runs actually showed

[Original report](2026-12-13-helper-v2-stage1-result.md) and [recalculation](2026-12-14-context-checks.md#3-queries-without-an-expected-answer-and-analysis-of-losses). `eval/results/2026-12-13-helper-needles-snap-*choice-floor-*.json` records version `0.0.38-m9.2`. Of 63 questions, 41 have expected sources present in the snapshot. Repeating each twice gives 82 calls. There are 20 individual control queries with one call per profile. The remaining 22 cannot be automatically counted as a correct-refusal test. In the table, "both" means success in both repetitions under the old `needle` criterion.

| Profile | Both /41 | Hits /82 | Recall tokens /82 total | `model_tokens` /82 total | References /20 | Recall tokens total 20 across all runs. | Of these, those on calls with hints. |
|---|---:|---:|---:|---:|---:|---:|---:|
| M8.4 with reranker. | 32 | 64 | 64 876 | 62 327 | 10 | 11 299 | 8 250 |
| v2 with reranker. | 37 | 74 | 58 498 | 72 504 | 10 | 8 601 | 5 540 |
| M8.4 without it. | 33 | 66 | 65 499 | 64 470 | 12 | 12 227 | 9 783 |
| v2 without it. | 37 | 75 | 63 574 | 155 934 | 10 | 9 281 | 6 220 |
| M8.4 without it, repeat run. | 33 | 66 | 65 687 | 64 224 | 12 | 12 234 | 9 790 |
| v2 without it, repeat run. | 38 | 76 | 62 729 | 159 350 | 10 | 9 310 | 6 249 |

For v2 with the reranker, coverage on these calls increased, the recall text dropped by 9.8%, and the local model counter grew by 16.3%. With the reranker disabled, the v2 model counter more than doubled. Different tokenizers, machines, and functions mean the units cannot be added into a single "API bill". In the first full run, p95 time for the first retries of v2 without the reranker reached 17,793 ms against a threshold of 15,000. The repeat gave 14,927 ms. With the reranker, p95 was 5,579 ms. Toggling the reranker also changes the display width. The comparison does not isolate the benefit of ranking alone. This set was used during tuning. Its role is regression, and an independent check is needed.

| v2 example. | Observation | First action. |
|---|---|---|
| n51 and n56. | The expected sources are absent among the candidates in all three series. | Check the indexing at the time of the query, the scope, the source type, and the query variants. There is nothing for the reranker to rescue here. |
| n58 | With the reranker, rank 33, 35 after processing, the answer is in the excerpt, and the display is not confirmed. Without it, rank 41 and no excerpt. | Measure the availability of the exact fragment for DOCX and pandoc. Compare independent extraction by term and by task. |
| n57 | First full run without the reranker, one miss at position 18. `answer=true`, `llm_in=true`, `timeout`, `chosen=false`, "top-10 RRF" label. | Measure the actual input, the duration, and the fallback path. A timeout is recorded here, and the original loss label is incorrect. |
| n30 | Rank 1, `answer=true` and `llm_in=false` with the reranker. | Check the numbers of all valid sources and the fragment versions before drawing a conclusion about the cause. |
| n31 | Final credit even with `answer=false`. | Check the separate "Attention" branch. Such a path may be correct. |

### A7 · P1 · A verifiable "nothing to add" mode is needed.

In all three v2 series, the hint came for the same 10 of 20 controls — `c01–c05, c11, c14, c15, c18, c20`, including all five questions from the Unreal group. All ten contain "Attention". Even the ten calls without hints produced 3,061 recall tokens, from 286 to 326 per call. This is the entire accompanying answer. Some of it may be needed. Identical questions on the same snapshot do not give 60 independent observations. The control query label means the expected entry is missing. The actual uselessness of each rule should be annotated manually.

[Deep](../../../crates/zam-server/src/api/recall/deep.rs#L422) reviews rules, traps, and failures among the top results of lists, and assesses sufficiency by coverage, protected keys, and channel agreement. Similarity of stack queries sometimes leads to a hint in the wrong place. Matching "Attention" with controls does not prove causality. Compare packets without optional attention, with event/region checks, with current logic, and with one mandatory part. Do not disable mandatory rules for the sake of an empty answer. Introduce a separate state "need to finish reading X" for weak coverage, so that the absence of a need is not confused with the absence of a source.

### A8 · P1 · Relevance is partially lost between search and packaging

[Search](../../../crates/zam-server/src/api/search/mod.rs#L3512) can account for contradictions and mark `stale_refs`. [Conversion to Evidence](../../../crates/zam-server/src/preprocess/tools.rs#L185) carries source, time, fragments, location, and revision, but a separate field for this mark is not passed along this path. On re-ranking, priorities may diverge. A reference to changed code requires re-verification. An old entry sometimes remains a valid explanation of a historical decision.

Especially dangerous are answers about the current state based on a previous build, conflicts between a personal instruction and a general note, a revoked prohibition, and attempts to pull a result from the future during replay. Separate event time, write time, validity period, and observed revision. Support re-verification of changed dependencies without reading all documents. For queries about the past, apply an explicit time slice. For "what is now" queries, confirm mutable facts against current code, tests, or an authoritative entry. Preserve revocation and deletion in derivative caches.

### A9 · P1 · Delivery, usage, and recovery differ

Deferred acknowledgment `post_tool`, `session_seen`, and part accounting are a good foundation. Hook delivery, explicit MCP reads, proxy injection, and context surviving compaction do not form a single verified set of seen fragments. A sent link is not equivalent to read content. A successful HTTP response does not prove that the agent applied it. Measure the risk of re-delivery at the `session_start → recovery → prompt → read → proxy` junctions, and the risk of omission after an erroneous ACK, compaction, branch switch, or repeated invocation.

A receipt is proposed per region, query, epoch, source, revision, range, presentation type, and masking version. The "applied" state is filled by an explicit agent event or independent observation of the result. Unknown remains unknown. Relevance and rights verification precedes suppression of duplicates.

### A10 · P1 · Time cost and degradation depend on the path

[seed_with_profile](../../../crates/zam-server/src/preprocess/tools.rs#L517) launches a base search and a search with a reranker for a single query start. Internal calls bypass the results cache. Parallelism helps survive a slow reranker. Part of the extraction may be billed twice. Before merging, measure call counters for FTS, embedding, Qdrant, and fragment preparation, cancellation deadlines, actual equality of initial candidates, and ordering under partial failures. Try a shared immutable pool with independent projections while preserving an early base response.

Also profile the global `Vec::contains` over a growing list and recomputation of size during history assembly. These are optimization candidates, and their share in p95 is not measured. For the [proxy](../../../crates/zam-cli/src/cmd/proxy/listen.rs#L445), the server-side part retrieval has its own deadline (`CONTEXT_DEADLINE` 2 s). An expensive deep must not be placed on this path without verifying a separate mode. Under delays, compare the quality of server-side, local, and original packets. The mode is visible in [WebUI](../../../web/src/components/ProxyModes.svelte), but diagnostics require the actual conversion result. A saved `limit_tokens` and a standard compaction signal alone do not provide a common limit before sending.

### A11 · P2 · Documents, code, and shared memory need different grounds for inclusion

The [main list of types](../../../crates/zam-server/src/preprocess/tools.rs#L62) for this branch includes `note, insight, changelog, term, task`. Attachments and question answers require separate route verification. The conclusion applies only to this channel. The symbol search branch and explicit addresses already exist. Attach a document by intent and exact reference, returning the page, region, version, and recognition quality. For code, verify the file hash and current symbol; for logs, verify the run and result. An OCR error in a number or negation must not be turned into a rule.

Limiting the number of Team results in `api/search/mod.rs` helps diversity. Access rights must be checked separately when selecting, expanding an address, and reusing it. Data from tools, shared memory, documents, and generated summaries retains the role of information. Trust in the source and applicability of the instruction are different attributes. This audit did not establish a fact of data leakage.

### A12 · P2 · The success criterion must cover the entire workflow

In the [study dated November 30, with the final measurement on December 1 at 0.0.25](../../research/2026-11-30-memory-effect-study.md#L320), on 12 tasks of the old version the cost ratio with v9 to the variant without memory was 1.53 with an interval of 1.28–1.83, and with v9 and preprocessing — 1.51. The memory variants solved 10 and 11 out of 12, while the two series without memory solved 10 and 12. A short new task may have no useful history. The conclusion is limited to the specific pilot. It does not evaluate v0.0.40, repeatable multi-session work, or the value of a saved constraint.

It is useful to distinguish four outcomes. Memory helped and reduced cost. It helped at the cost of higher spending. It was indifferent and cost tokens. It led to an erroneous action. The last case is more critical than the sum of several successful savings. In the new experiment, account for all attempts before acceptance, including refusals and the cost of creating memory for the next episode.

### A13 · P1 · Starting and restoring have a separate fixed cost

**Code and a single observation.** The [recall contract](../../../crates/zam-server/src/api/recall/mod.rs#L88) provides a reserve for Rules beyond the budget. The text of the new protocol is also reserved when the block is outdated. At `recovery` the [epoch begins](../../../crates/zam-server/src/api/recall/mod.rs#L246), and human responses return as well, without a repetition filter. On an explicit MCP request, `event=recovery, budget_tokens=600` during the audit showed a response counter of about 2,516 tokens. This is a single observation in a specific project, including rules. Such an excess matches the purpose of the reserve. In that case, a client subtracting only 600 will lack room in the window.

Distinguish the budget of additional information from the full size. Return the cost of each section, the protocol version, and a stable identifier of the rule set. Skip a matching part only when its presence in the **actual** window of this epoch is confirmed. Constraints, changed rules, and the current request have unconditional priority. Matching restoration calls of one boundary must be distinguishable from two actual compressions. Do not use `recovery` as a harmless preview method.

### A14 · P2 · File references diverge in two journal formats

**Observation during audit formatting.** In `memory_log(kind=changelog)`, three top-level references `refs.files` were passed in object format with `path`, which is specified in the [MCP schema](../../../crates/zam-server/src/mcp/tools.rs#L322). The entry was accepted successfully. For it, `zam changes flush --no-docs --json` showed `files: []`, while a regular buffer view reported no references. In the [CLI](../../../crates/zam-cli/src/cmd/changes/docs.rs#L79), only `data.refs.files` with string elements is read. The server [checks these strings](../../../crates/zam-server/src/api/entries.rs#L162) separately from [top-level objects](../../../crates/zam-server/src/api/entries.rs#L439).

The consequence is limited to the verified path. Automatic document selection for review may miss materials, even though the agent passed the references in the standard way. The state of a separate link index was not checked by this experience. A future agent needs one documented method for passing provenance and compatibility with old entries. Until the fix, when generating a changelog for the CLI, specify string paths separately in `data.refs.files` if the client interface allows it.

## Modern approaches and their application here

Overview based on available primary publications, model cards, and documentation as of December 14, 2026. The autumn and December works below include fresh preprints. Metrics for other agents depend on tasks, models, and environment. Verifiable ideas and comparison designs were drawn from them. Make the adoption decision based on your own run.

| Work or implementation | Relevance to ZeroAIMemory | What to check first |
|---|---|---|
| [LongMemEval](https://arxiv.org/abs/2410.10813), [MemoryArena](https://arxiv.org/abs/2602.16313), [SWE-ContextBench](https://arxiv.org/abs/2602.08316) | Check individually: knowledge updates and refusals, dependent episodes, and reuse of experience in code. The project has a strong test for retrieving individual facts. | Triplets of "made a decision → changed a constraint → applied it in another session." Test the end state and extra calls. |
| [Compact-Bench, October 22](https://arxiv.org/abs/2610.31710) and [CompAct-Bench, November 19](https://arxiv.org/abs/2611.25673) | Two different works. The first compares continuations from a shared repository state and the loss of details needed again later. The second varies the compression point and the retained fraction with a fixed executor. | Clone the execution snapshot before/after a decision and before/after an error. Restore under identical conditions. Measure separately the loss of details, incorrect closure of an open question, and actual breakage of the continuation. |
| [MemTrace](https://arxiv.org/abs/2610.04838) | Test results are tied to their own file versions. The existing `refs.files`, code map, snapshots, rev, and statuses provide a basis for verifying dependencies. | Before reusing a check, reconcile the changed inputs. Measure the cost of a single hash-based confirmation against re-execution. |
| [Relevance Is Not Sufficiency](https://arxiv.org/abs/2610.09348), [RAG in a Trenchcoat](https://arxiv.org/abs/2611.22179) | A well-positioned individual entry poorly describes joint task coverage. Simple hybrid search with chronology is a strong baseline. | A "decision + exception" pair, an "error + suitable fix" pair. Another narrow query for the remaining gap only. Compare with the current v2 and simple chronology. |
| [Harness the Memory](https://arxiv.org/abs/2608.15008), [REM](https://arxiv.org/abs/2610.27377) | The need to answer a question and the need to select an action differ. Procedural advice may be useful only once. | Deliver the lesson at the point of the applicable action. Repeat on error return or a new version. A separate mode for permanent rules. |
| [JetBrains, The Complexity Trap](https://kairos.jetbrains.com/research/articles/the-complexity-trap), [Anthropic, Context engineering](https://www.anthropic.com/engineering/effective-context-engineering-for-ai-agents) | Old tool observations can be compacted into references. Compare with a generative summary. | Baseline variant without an LLM — result, error, changed paths, pointer, and selected exact lines. Preserve the current call chain in full. |
| [CTXAgent](https://arxiv.org/abs/2610.34425), [Letta, memory blocks](https://docs.letta.com/guides/agents/memory-blocks/) | A future agent can request expansion on its own and propose a compression boundary. The ability to control expenditure depends on the executor. | A small explicit state, a read-through command, and the right to propose saving. The server checks the budget, relevance, permissions, and integrity of the mandatory part. |
| [Hindsight](https://arxiv.org/abs/2512.12818), [Graphiti](https://github.com/getzep/graphiti) | Separating a fact from an inference, provenance, and applicability intervals are useful on top of existing entries. | A minimal change chain through existing links and the journal. Consider a separate graph database only when a shortfall has been measured. |
| [Beyond Recall, December 11](https://arxiv.org/abs/2612.18117), [MemoryDojo](https://arxiv.org/abs/2611.09721) | Evidence is sometimes found on a page attached by another session. Untrusted content can influence a subsequent action. | Separate source verification, preserving the data role during summarization, access revocation, and task handoff. |
| [OpenAI, prompt caching](https://developers.openai.com/api/docs/guides/prompt-caching/) | Prefix stability helps on repeated calls. Rewriting a long header can reduce the benefit of a short insertion to zero. | Measure reused tokens against the provider's actual behavior. Keep stable rules at the front and changes in the adapter's permitted place. Avoid artificially padding the window. |

### Models and engineering migration cost

The first experiment with a model is reranking fixed lists on an anonymized set. This isolates the effect and requires no database migration. Changing candidate retrieval makes sense only when there is a documented loss before ranking. The mandatory rules check must work when any of the models is unavailable.

| Candidate | Task and compatibility | Solution for the experiment |
|---|---|---|
| [BGE-M3](https://huggingface.co/BAAI/bge-m3), [bge-reranker-v2-m3](https://huggingface.co/BAAI/bge-reranker-v2-m3) | Current family. The [manifest](../../../deploy/models.toml) contains ONNX variants with different accuracy, CLS embedding, and 1 024 dimensions. The full set of the original model's capabilities depends on the specific export. | Benchmark on CPU and on an available accelerator separately. Measure the quantization effect, fragment boundaries, and the separate contribution of sparse and the reranker. Retain FTS on degradation. |
| [Qwen3-Reranker-0.6B](https://huggingface.co/Qwen/Qwen3-Reranker-0.6B) | A multilingual candidate under Apache-2.0. A dedicated instruction, a template, and yes/no token estimates are required. Replacing the current classifier file is not equivalent. | Start with a separate process on the existing candidates. Measure the gain on code, Russian clarifications, and distracting matches against latency and memory. Check the pair order and the length when truncating. |
| [Qwen3-Embedding-0.6B](https://huggingface.co/Qwen/Qwen3-Embedding-0.6B) | Apache-2.0, a query instruction, last significant state, configurable dimensionality. [embed.rs](../../../crates/zam-ml/src/embed.rs#L464) supports CLS and Mean. | A new adapter will be required. Start with a reference computation and matching tests. Use a separate index even when the dimensionality is the same. Separately assess the loss of the current sparse channel and the option of retaining it. |
| [Jina embeddings v5 text small](https://huggingface.co/jinaai/jina-embeddings-v5-text-small), [Jina reranker v3](https://huggingface.co/jinaai/jina-reranker-v3) | An alternative multilingual embedding and full-list reranking. The weights carry non-commercial restrictions. For Jina v2, already described in the project, explicit confirmation is required. | Low priority. Investigate only under suitable terms of use. For a listwise model, check sensitivity to permutation, length, and the number of competitors. Do not include it in the standard default delivery. |
| Active local assistant v2 | Decides on excerpts. Increasing the input without a reranker is already expensive on the archive. | Compare deterministic selection, an assistant on all permissible queries, and invocation only on ambiguity. The model returns fragment numbers or a refusal. The external text is composed from verified sources. |

[ruMTEB](https://arxiv.org/abs/2408.12503) is useful for preliminary evaluation of Russian-language representations. A place in such a ranking does not predict retention of a prohibition from a previous turn. For each model, record the revision, the license of the weights and the export, the tokenizer, the template, normalization, dimensionality, number type, length, and the execution provider settings. Also compare a simple variant without new ML. A model change is acceptable when there is an advantage on the tasks and reproducible operation.

## Decision on the order of work

1. Eliminate the loss of the current message and the end of history, reproduce the real server → client → provider path, and fix the measurement. This can be started without a GPU.
2. Align the turn state and the unified block selection after merging. Make gaps and cost visible. Start with the deterministic variant and reproduction on snapshots.
3. Check dropping unnecessary hints, freshness, reuse, brief tool results, and targeted read-through. Evaluate each contribution separately.
4. Connect the future agent through a versioned contract and run a paired experiment before the result. Leave the comparison of new models and complex structures for verifying the remaining losses.

[Plan with the list of changes, checks, and release conditions](../../plans/2026-12-14-dialog-context.md) · [reproduction of current issues](2026-12-14-context-checks.md).
