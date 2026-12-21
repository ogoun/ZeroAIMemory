# ZeroAIMemory dialogue context. Implementation and verification of December 15, 2026

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-15-dialog-results.md)

Continued work and current statuses are covered in the [re-verification](2026-12-15-dialog-followup.md).

[Audit](2026-12-14-dialog-context.md) · [Baseline version probes](2026-12-14-context-checks.md) · [Plan PR01–15](../../plans/2026-12-14-dialog-context.md) · [Measurement aggregates](../../../eval/results/2026-12-15-dialog-context.json) · [Settings and rollback](../api-compat.md#experiment-management)

**The decision to expand — there is not enough data.** The working tree contains changes for all 15 directions. Reproducible losses of the current Responses line, the last steps, and the state after an interruption have been fixed. A separate contract for the agent has appeared. The reduction in the insertion has been measured. It is still unknown how often the agent solves independent tasks and how much it spends over an entire episode. There has been no publication, no migration of the live index, and no user switchover.

`1cd6015451e2` (0.0.40) is taken as the baseline. The measurements refer to the working copy with the edits. The environment is Windows, local development builds without debug symbols, CPU. Some tests and builds ran concurrently. The final HTTP measurement was taken after they finished. Archive replay, synthetic checks, the HTTP check, and the search measurement answer different questions. Their results must not be combined into a single quality metric.

| Question | Verified result | What this makes it possible to solve |
|---|---|---|
| Were the required data obtained | Both clients have 317/317 lines and matching content in all recovery checks | Keep the delivery fixes and check the cost of reading the shortened rules through |
| Is there a saving from selection | Across five Claude journals the local insertion volume dropped by 8.21%. The total cost of hooks and MCP barely changed when the search variant was switched | Measure the quality of the next action together with the full cost of the episode |
| Should reranking always be applied | nDCG@10 grows from 0.815 to 0.871, but there are 19 losses and p95 grows from 94 to 1698 ms on CPU | Until independent verification, keep the current setting and analyze the losses by query type |

## 1. Task integrity and cost

Previously the current user's line in Responses could disappear when memory was inserted. The transformation now moves the line into `input_text`, keeps the arrays and the following elements in their original order. An unsupported form passes through without transformation. The role, the content, and the tail with the call result are verified. The public GET v1 is assembled from the **last** 500 steps. The line count and the page are read in a single transaction. When a prefix is missing, the sequence is broken, or the text is truncated, we return an incompleteness flag. A large last step remains available by pointer.

### Growth of the local insertion

The baseline audit probes were reproduced. Each cell contains UTF-8 bytes and BGE-M3 tokens without special tokens. The text of the local insertion after assembly is counted. The current replica, the tool schemas, and the cost of subsequent turns are not included in the table.

| Previous pairs | Baseline version | Overall insertion limit | Token change | Additional v2 selection on a topic change |
|---:|---:|---:|---:|---:|
| 10 | 6 176 / 1 216 | 6 314 / 1 236 | +1,64% | 797 / 156 |
| 100 | 61 526 / 12 016 | 16 354 / 3 184 | −73,50% | 799 / 156 |
| 500 | 308 326 / 60 318 | 16 364 / 3 186 | −94,72% | 801 / 158 |

In the short history, additional markup costs 20 tokens. The reduction on 500 pairs in the third column is caused primarily by the 16 KiB limit. In the last column, the "new topic" query requires none of the old artificial facts, so only the last pair remains. This share of savings cannot be extrapolated to real work.

On five TS-2 journals, the local Claude collector was compared over ten consecutive replicas without access to the future. The insertions decreased from 8 631 to 7 922 bytes (−8.21%), and there were no overflow-driven returns to the original query. The presence of the mandatory marker and the ability to assemble the insertion were verified. An independent executor must verify semantic sufficiency.

### Paired test bench

In `eval/tools/dialogue_eval.py` there are 13 families with three sizes each, 39 cases in total. The data is generated in Rust separately from the selection. In the 30 positive cases the collector preserved the entire marked minimum, in six controls it added nothing, and in three cases with an impossible budget it refused the replacement. There are no extra blocks in this markup. Comparison against all admissible blocks gives 30/30, and against the last segment — 3/30. The inputs deliberately contain a long irrelevant ending. This is a stress test, and it is inherently unfavorable for simple selection from the end.

On 36 cases without mandatory overflow, the paired difference in insertion size averages −2 079 bytes against the full output (95% interval from −2 125 to −2 048) and −463 bytes against the tail (from −512 to −427). Levels within one family are dependent. The intervals here describe sensitivity to the composition of the examples. They do not estimate transfer to new projects.

### Selection check on small sets

For 120 sets of seven blocks, five query words, and four limits from 235 to 370 bytes, Python independently enumerated 128 subsets. The criterion is to cover the maximum number of distinct words, and for equal coverage to take the minimum bytes. The variants received identical input, including the order. Markup and separators are taken into account.

| Choice | Maximum coverage out of 120 | And the minimum bytes at the same time | Sum of matches | Sum of bytes |
|---|---:|---:|---:|---:|
| From the end | 62 | 45 | 342 | 31 260 |
| Greedy with respect to the remaining budget | 93 | 85 | 405 | 27 881 |
| Updated Rust | 120 | 120 | 437 | 29 722 |
| Full Python enumeration | 120 | 120 | 437 | 29 722 |

Previously, an overly long excerpt could count as coverage before the final limit excluded it. Now only variants that fit are available. For eight or fewer additional candidate blocks and up to 128 words, Rust compares all combinations. Above any of these thresholds, the selection remains greedy with respect to the remaining budget. The additional 32 matches required 1 841 bytes. The savings did not justify skipping available facts. The correctness of the semantic choice cannot be assessed from these numbers.

## 2. Sessions and restoration

Initially, the simulated interruption only invalidated the parent session. The server correctly saw the active child. In addition, the journal format was shared by two clients, and Claude's PreCompact text response was mistakenly treated as corrupted JSON. The test bench was fixed and a check for a separate branch was added. The first figures, 231/233 for Codex and 232/233 for Claude, cannot be used as a clean baseline.

After the test bench fix, Codex scored 232/233 and Claude 233/233. In sh-05 with a 7500-byte limit, Codex produced 7495 bytes and a pointer to four removed lines. In the package, the first substantive line of the snapshot now takes priority over reference pointers and yields to tasks, answers, and mandatory notifications. The marker for automatic extraction is paid for together with the header regardless of which lines are chosen. If there is not enough space, a separate trial layout checks whether a substantive line can be restored by leaving only the path and link for some rules. Without such an option, a rule cannot be shortened for the sake of the snapshot. The channel budget has not been increased.

One check per combination. FTS mode, MCP with an explicit session. "Experience" means `--set recall.dialogue_retrieval=true`. The flag is verified against `info.overrides`, and the `ZAM_*` variables are cleared in this stand. Hook outputs and MCP are measured here. The comparison does not include replacing the proxy history. Overall hint completeness accounts for hints issued earlier within the session, while strict mode covers only the answer to the current event. Facts in answers are the expected elements of the answer to the question, field `nuggets`. Ideas are counted separately.

| Sample | Client | Search to utterance | Mandatory | Hints | Strict | Facts in answers | Digest | Deadline overruns | Tokens |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|
| dev (14) | Codex | Standard | 233/233 | 41/42 | 17/42 | 21/21 | 14/14 | 0 | 39 808 |
| dev (14) | Claude | Standard | 233/233 | 41/42 | 17/42 | 21/21 | 14/14 | 0 | 44 828 |
| dev (14) | Codex | Experience | 233/233 | 42/42 | 18/42 | 21/21 | 14/14 | 0 | 39 924 |
| dev (14) | Claude | Experience | 233/233 | 42/42 | 18/42 | 21/21 | 14/14 | 0 | 44 762 |
| holdout (8) | Codex | Standard | 84/84 | 29/29 | 12/29 | 11/11 | 8/8 | 0 | 16 103 |
| holdout (8) | Claude | Standard | 84/84 | 29/29 | 12/29 | 11/11 | 8/8 | 0 | 17 540 |
| holdout (8) | Codex | Experience | 84/84 | 29/29 | 12/29 | 11/11 | 8/8 | 0 | 16 094 |
| holdout (8) | Claude | Experience | 84/84 | 29/29 | 12/29 | 11/11 | 8/8 | 0 | 17 608 |

Ideas — 15/15 and 7/7 across all relevant series. All outputs have been reviewed. Direct inspection of 12 answers after the interruption confirmed the "Queries" line and the provenance warning. The mere presence of the heading in TS-2 would have been a weaker check. In Codex, sh-05 and sh-02 answers occupy 7472 and 7471 bytes respectively. Restoring them cost a reduction of eight rules to a path and a reference in each of the two scenarios. If the content of a shortened rule affects the action, it must be read in full. This is a separate risk for the cost of the next turn.

On the previous build with protection against secondary pointers only, Codex lost the sh-05 snapshot. In the deferred part of this version, the sh-02 snapshot was also lost. The change was verified on sh-05. The deferred part has already been run and remains a regression check. In one preliminary series, Claude had two deadline overruns and 40/42 hints. Both sets of aggregates are preserved in JSON.

In the main part, experience returns one missed hint for the word form "price list". In the deferred part, the number of hits is the same. Across 22 Codex sessions, the spend changes from 55,911 to 56,018 tokens (+107), and for Claude from 62,368 to 62,370 (+2). A single repetition is not enough to assess small differences. There is no basis for attributing savings to this flag. In the deferred part, 51 repetitions of references remain across channels, out of 155 for Codex and 52 out of 156 for Claude. Without verifying the actual window, removing them is unsafe.

## 3. Search and the cost of additional processing

The standard corpus contains 212 notes and 137 entries. Modes of a single working build were compared on the same 326 queries. There are 46 queries with no shared words with the target. BGE-M3 int8, `jina-reranker-v2`, CPU, a separate index of 1457 points, indexing takes 404 s. Corpus and query fingerprints are `34aafe1af1e9c1ca` and `49a3b34b15e9b432`. This is a measurement of the search subsystem. Snapshot format changes and utterance hint settings were made later and do not take part in this comparison.

| Mode | Recall@5 | MRR@10 | nDCG@10 | No shared words, nDCG@10 | Fragments, nDCG@10 | p50 / p95, ms |
|---|---:|---:|---:|---:|---:|---:|
| FTS | 0,811 | 0,755 | 0,764 | 0,033 | 0,823 | 29 / 46 |
| Hybrid | 0,846 | 0,792 | 0,815 | 0,160 | 0,879 | 73 / 94 |
| Hybrid with Jina | 0,910 | 0,857 | 0,871 | 0,332 | 0,797 | 1 359 / 1 698 |

Resampled by query identifiers, 2000 repetitions with a fixed initial value of 1214. Hybrid versus FTS gives +0.0518 on nDCG@10 (95% interval 0.0333…0.0701), with 67 improvements and 16 losses. Adding Jina gives +0.0557 (0.0339…0.0777), with 62 improvements and 19 losses. On cross-lingual queries, growth from 0.768 to 0.979. On paraphrases, from 0.339 to 0.490. For identifiers, a decline from 0.998 to 0.986. The list of degraded queries is in the JSON. Among the largest losses are exact e-07, identifier g-14, and fragment queries k-19, k-10, and k-20.

**Exploratory experience.** Using the ready-made lists, skip Jina if the hybrid leader is found by both FTS and vector search, its score is positive and 1.3 times higher than the next candidate, or the candidate is single. Pre-reranking features were used. The threshold is taken from `preprocess/rank.rs`. The result is 73/326 potentially skipped calls, nDCG@10 0.8743, fragments 0.7937. b-24, e-07, g-14, and g-19 improved. f-19 got worse. The hypothesis was formed after reviewing the results. The time of such a route was not measured, and the token savings do not follow from the number of skipped calls. The policy remains in the stand only.

### Assistant archive of December 13

Six JSON `helper-needles-snap-*-choice-floor-*` files were re-analyzed. Of the 63 checks, 41 are available in the old snapshot, with two repetitions and 20 controls each. Here v2 denotes the previous assistant profile, which exists separately from the new API context.

| Archive | Stable M8.4 → v2 | Recall tokens | Assistant tokens |
|---|---:|---:|---:|
| Without the reranker | 33 → 37 | 65 499 → 63 574 | 64 470 → 155 934 |
| Without reranker, repeat | 33 → 38 | 65 687 → 62 729 | 64 224 → 159 350 |
| With a reranker | 32 → 37 | 64 876 → 58 498 | 62 327 → 72 504 |

All three v2 archives show a hit in 10 of 20 controls. Without necessity labeling this is not a false positive rate. In the first series without a reranker, n57 timed out even though the old report label pointed to top-10 RRF. The old fields are kept for compatibility. Unknown visibility is marked as `null`. Diagnostics now track separately the fragments actually shown to the assistant and the final output. Correctness of fact usage is checked by an external task resolution criterion. There is no new assistant run with answer generation here.

## 4. Contract of the future agent

[JSON Schema](../../context-v2.schema.json), [client example](../../../eval/tools/dialogue_agent.py), [HTTP check](../../../eval/tools/dialogue_http.py). The client registers a session, checks capabilities, claims a task if needed, passes a limited representation of the request, and handles missing data. The `read_required` response is returned even if only part of the explicit reference list is available. When the revision changes, the entry must be read again. A known previous output by itself does not grant the right to skip text. That requires both a confirmation and a key for the exact representation in the current input. The old server keeps `recall/read`.

On a temporary server with a separate user, Qdrant Edge, and disabled models, JSON Schema 2020-12, task creation with retry, claiming, revision conflict, reading, child branch, receipts, and recovery were verified. In four histories of 502 steps each, the user correction and the action source were varied independently. Verified are preservation of the correction text at step 501, the last result, the distinction between error and pending, an explicit marker for a skipped early page, and a second epoch after two recoveries.

A separate run with two parallel readers crossed the 500-step boundary. Twenty more steps were added one at a time to the initial 490. In each round, GET and POST could see the state before or after the next write. The text of the last step and the truncation flag were verified. Both API endpoints handled 20 reads each, and step 510 is visible at the end. Simultaneous cleanup and store failure were not modeled in this series.

The table shows the median and the 95th percentile. For selection, 39 cases were repeated 20 times in each process, for a total of 10,140 calls. The measurement inside Rust excludes process launch, network, database, and model. The adjacent columns are a separate HTTP measurement on a local server. Each client ran 32 steps in its own session, performed one warm-up per route and 40 alternating pairs, for a total of 520 measurements per version.

| Clients | Rust selection, µs | GET v1, ms | POST v2, ms |
|---:|---:|---:|---:|
| 1 | 120,1 / 309,9 | 5,907 / 22,781 | 4,777 / 25,723 |
| 4 | 124,2 / 348 | 7,718 / 27,795 | 6,229 / 28,749 |
| 8 | 137,6 / 454,3 | 9,709 / 31,34 | 8,079 / 30,437 |

The v2 median is lower in all three series. With one and four clients p95 is higher, and with eight it is slightly lower. No final conclusion about latency over the network or on requests with models can be drawn from this experience.

Server receipts are aggregated and kept in-process for up to an hour, with a maximum of 4096. The memory proxy queue holds no more than 32 notifications. Loss of telemetry is allowed when accounting fails. `included` means declared enablement. It cannot confirm model attention, a correct answer, or persistence after compaction.

## 5. Plan execution and boundaries

The ratings below separate implementation from evidence. "Verified" refers to the checks listed on Windows. Separate toggles are kept for the experimental parts.

| Step | What has been added | What is still needed for acceptance |
|---|---|---|
| 01 | Rows, arrays, and the tail of Responses, and dropping unsafe substitution. | A check with live clients at the epoch change boundary. |
| 02 | The last page, a consistent snapshot of count and data, visible gaps, and a pointer to an overly long step. | A separate long stress test of simultaneous write, read, and cleanup. |
| 03 | Candidate hits, ranks, actual preview, assistant output, and automatic scoring are separated. Tests with an assistant simulation have been added. | Repeat on this assistant and evaluate the solution to the task. The old traces are incomplete. |
| 04 | Common Rust and JSON types, blocks with sources, merging after masking, and the v1 fallback path. | v1 has no internal breakdown. Verify all formats and sizes of multimodal messages across providers. |
| 05 | Cap the final insertion, separate mandatory and additional bytes, service markup, validate the complete JSON with a reserve, and re-check before sending. | Use the exact tokenizer for each target model, reconcile against actual usage, and account for the full cost of the episode. |
| 06 | Automatic replay, paired intervals, isolation checks, the corrected TS-2 run, and verification of independent pairs. | Complete annotations of independent tasks by project, with success, cost, and timeouts. |
| 07 | The goal, corrections, constraints, unfinished steps and most recent error come from the journal. Completion clears pending items for the corresponding turn. Word boundaries distinguish the Russian pronoun “mne” (to me) from the negation “ne” (not). | Lexical rules. Explicit overrides of constraints, stable subtask dependencies, and fact recovery up to the 500-step limit are needed. |
| 08 | Select the need, use exact references, and optionally supplement per byte based on new coverage. During the experiment, merge dependent votes and allow one additional search. | Full enumeration was verified on 120 small sets. Still needed: separate factor disabling on a real assistant, and checks for topic shifts and contradictions. |
| 09 | The task revision is read together with its content, outdated sources are filtered, and reading verifies access. For the changelog, output of file links in both formats has been restored. | Improve working tree change detection, revocation of all derived views, historical query by date, and OCR binding to pages. |
| 10 | Receipts with scope and time to live, client-side state of the exact representation, idempotency, and explicit recovery. | There is no single proof that a fact is preserved simultaneously in MCP, hooks, and the provider body. On this basis, global suppression is prohibited for now. |
| 11 | When truncating observations, the edges and any detected error in the middle are preserved. Truncation is visible, and step addressing is supported. | Lost bytes cannot be recovered from already truncated outputs. Separate storage of the original with permissions and time to live, plus read-through verification, are needed. |
| 12 | Removed the redundant linear recomputation of the full tail. Timeouts and a bounded queue are in place, with a comparison of 1/4/8 clients. | Cold and warm runs are needed with search, network failures, generation, and the provider. The shared cache was not enabled. |
| 13 | Verified the active FTS, BGE-M3, and Jina. Added comparison of fixed lists M1–M4 and a trial of conditional routing. | Switching models requires an independent win on the target class and a separate index. Qwen3, new sparse models, and GPU were not tested in this experiment. |
| 14 | A Python REST client, a portable schema, an action sequence, and verification of real HTTP. | A measurement of task solving by a full agent is needed. This client implements the integration contract. |
| 15 | Shadow request without a second model call, enablement by project and agent, WebUI aggregates, admission criteria, and rollback commands. | Independent acceptance, Linux, the full release matrix, and verification in live clients remain outstanding. |

## 6. Verification and reproduction

On the final working copy, builds `zam-server`, `zam`, and `xtask` passed. The table contains the last run of each specified set. Intermediate series and repeat runs are not added.

| Check | Passed | Skipped | Errors |
|---|---:|---:|---:|
| Rust, 12 library packages | 1 293 | 12 | 0 |
| CLI `zam` | 802 | 2 | 0 |
| `xtask` | 262 | 0 | 0 |
| `proxy_mode` | 5 | 0 | 0 |
| Rust, 32 integration targets for the CLI, server, and store | 606 | 4 | 0 |
| Python `test_dialogue.py` | 14 | 0 | 0 |
| WebUI `test:build` | 259 | 1 | 0 |

- Clippy with `-D warnings` passed for the libraries, binaries, and tests `proxy_steps`, `preprocess` in the five selected packages, along with a rustfmt check of the changed files and `git diff --check`. The Svelte check passed with no errors or warnings, and the WebUI production build into a separate directory passed with a warning about bundle sizes exceeding 500 KB. The working `web/dist` is preserved.
- In an intermediate series of 37 integration targets, one task-link check ran concurrently with an edit and failed. After a rebuild, all 20 server-side `proxy_steps` passed. `attachments_search`, `read_attachments`, `graph`, and other related targets were verified separately. The attachments series was repeated under `ZAM_TEST_QDRANT_MAX=1` because of an index access error in parallel mode.
- Under concurrent builds, `spool_keeps_parent`, `usage_batch_id_kept_on_lost_response`, and `mode_refresh_never_blocks_pipeline` timed out. In the last case, 69 of 70 steps made it to the limit. The full CLI and `proxy_mode` were repeated sequentially with the same thresholds. High load on the machine remains a risk. A test string for the shortened rule was fixed separately, since it lacked its own link.
- The scope of testing is limited to the selected integration targets on Windows. Separate databases, temporary builds, and outputs are placed in the ignored `target`. None of the runs requires access to the owner's working dialogs. SHA-256 hashes of the changed sources after normalizing line endings to LF and of the pinned executables are available in JSON.

### Minimal commands

From the repository root in PowerShell. Local project dependencies are required. To rerun, use a separate, free directory name. Do not mix entries from several runs of one client in a single database.

```powershell
. ./scripts/dev-env.ps1
$dir = Join-Path $PWD 'target/dialogue-repeat'
$env:CARGO_TARGET_DIR = $dir
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_BUILD_JOBS = '8'
$env:CARGO_PROFILE_TEST_DEBUG = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:ZAM_TEST_QDRANT_MAX = '1'
cargo build --offline --locked -p xtask -p zam-server -p zam-cli --bins
cargo test --locked --offline --workspace --lib -- --test-threads=4
cargo test --locked --offline -p zam-cli --bin zam -- --test-threads=1
cargo test --locked --offline -p xtask --bin xtask -- --test-threads=2
cargo test --locked --offline -p zam-cli -p zam-store -p zam-server --test proxy_mode -- --test-threads=1
cargo test --offline --locked --quiet --no-fail-fast -p zam-cli -p zam-server -p zam-store --test project_rules_access --test code_memory --test proxy_snapshot --test proxy_settings --test recall_recovery --test recall_defer_ack --test recall_handoff --test preprocess --test recall_brief --test recall --test snapshot --test env_literals --test session_tasks --test proxy_steps --test glossary --test glossary_search --test proxy_context --test proxy_forward --test proxy_listen --test proxy_record --test read_since_rev --test usage_opened --test read_budget_memory --test team --test token_scope --test file_refs --test mcp --test search -- --test-threads=3
$bin = Join-Path $dir 'debug'
$xt = Join-Path $bin 'xtask.exe'
$server = Join-Path $bin 'zam-server.exe'
$cli = Join-Path $bin 'zam.exe'
$probe = (Get-ChildItem (Join-Path $bin 'deps') -Filter 'zam-*.exe').FullName
python -B -X utf8 -m unittest discover -s eval/tools -p test_dialogue.py
python -B -X utf8 eval/tools/dialogue_eval.py --binary $xt --proxy-test $probe --tokenizer target/models/bge-m3-int8/tokenizer.json --output (Join-Path $dir 'replay.json')
python -B -X utf8 eval/tools/dialogue_http.py --server $server --repeats 40
cargo test --locked --offline -p zam-cli --bin zam replay_sessions_corpus -- --nocapture
```

Search benchmark commands require local Qdrant, ORT, BGE-M3 int8, and Jina sets. The same output directory must not contain results from a previous series.

```powershell
& $xt eval --device cpu --mode fts --server-bin $server --out (Join-Path $dir 'queries-fts') --work (Join-Path $dir 'fts-work') --label dialogue
& $xt eval --device cpu --mode hybrid --mode hybrid+rerank --model bge-m3-int8 --server-bin $server --out (Join-Path $dir 'queries-hybrid') --work (Join-Path $dir 'hybrid-work') --label dialogue
$files = Get-ChildItem (Join-Path $dir 'queries-*/*.json')
python -B -X utf8 eval/tools/dialogue_eval.py --search ($files | Where-Object Name -Match 'fts').FullName --search ($files | Where-Object Name -Match 'hybrid-dialogue').FullName --search ($files | Where-Object Name -Match 'hybrid-rerank').FullName --output (Join-Path $dir 'search.json')
foreach ($agent in 'codex','claude') {
    & $xt eval --sessions --mode fts --split dev --hook-agent $agent --server-bin $server --cli-bin $cli --out (Join-Path $dir "base-$agent") --work (Join-Path $dir "base-$agent-work") --label dialogue
    & $xt eval --sessions --mode fts --split holdout --hook-agent $agent --server-bin $server --cli-bin $cli --out (Join-Path $dir "base-holdout-$agent") --work (Join-Path $dir "base-holdout-$agent-work") --label dialogue
    foreach ($split in 'dev','holdout') {
        & $xt eval --sessions --mode fts --split $split --hook-agent $agent --set recall.dialogue_retrieval=true --server-bin $server --cli-bin $cli --out (Join-Path $dir "$split-$agent") --work (Join-Path $dir "$split-$agent-work") --label dialogue
    }
}
```

Content after truncation is verified separately. For the three current journals, 12 entries are expected, with a provenance marker and a query string. If the composition of TS-2 changes, reconcile the expectations against the journals.

```powershell
$recovered = foreach ($agent in 'codex','claude') {
    foreach ($arm in 'base','dev','base-holdout','holdout') {
        $series = Get-Content -Encoding utf8 -Raw (Join-Path $dir "$arm-$agent.json") | ConvertFrom-Json
        foreach ($session in $series.sessions) {
            foreach ($step in $session.steps) {
                if ($step.label -ne 'session_start_after_abort') { continue }
                if ($step.text -notmatch 'Из журнала агента' -or $step.text -notmatch 'Запросы:') { throw $session.id }
                if ($agent -eq 'codex' -and [Text.Encoding]::UTF8.GetByteCount($step.text) -gt 7500) { throw $session.id }
                $session.id
            }
        }
    }
}
if ($recovered.Count -ne 12) { throw 'incomplete recovery trial' }
```

### Order of the next decision

1. Review the saved losses by fragments and f-19. Compare independent queries against the fixed threshold and the current search. Do not tune the threshold on deferred examples.
2. Assemble independent pairs of complete episodes in the [described format](../../../eval/README.md#контекст-диалога). Include task switching, clarification, cancellation, outdated information, child work, timeouts, and controls with no memory need. Keep instructions, model, permissions, and initial state identical, and randomize the order of variants.
3. Halt the extension on any critical loss. Admission requires a point estimate of the success difference no lower than zero and the lower bound of the 95% interval above −2 pp. In the absence of regressions, the conservative upper bound of the regression probability in the new group is also taken into account. Thirty groups is a preliminary filter, and that number alone is not sufficient.
4. After the quality check, evaluate new input tokens per accepted task, accounting for all attempts. The proposed thresholds are a 15% reduction with an upper bound of the ratio below 1, 30% excess tokens, and no more than 10% false insertions on controls. Compare assistant behavior, repeated reads, and latency separately. For the current series, this result remains undetermined.
