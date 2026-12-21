# Dialogue context. Re-verification on December 15, 2026

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-15-dialog-followup.md)

[Plan](../../plans/2026-12-14-dialog-context.md) · [First run](2026-12-15-dialog-results.md) · [Data](../../../eval/results/2026-12-15-dialog-followup.json) · [Contract](../api-compat.md#context-blocks-context_blocks_v2) · [Commands for the model](../../../eval/README.md#генерация-на-сетевой-модели)

**Release decision.** Default modes are preserved. Moving to v2 requires sufficient data on independent tasks, client verification, and compliance with the time boundary from PR12. Replaying saved examples, comparing search quality, and executing specially composed assignments answer different questions. Their results cannot be combined into a single accuracy metric.

## Changes after the first run

| Item | Implementation and verification method |
|---|---|
| 03, 08 | Separate checks for source availability, window hit, phrase visibility, number selection, and match with the response phrase. The quote is evaluated against a predefined expression and the presence of a matching fragment in the selected source. This is an automated check. It does not assess the completeness or meaning of the answer. |
| 05 | The model tokenizer is applied to the full request after the server-side dialogue template. Input, cache, output, stop reason, and the difference from actual consumption are recorded separately. The budget for other providers remains conservative. |
| 06 | Each of the eight fictional projects has a continuation, a path correction, and a self-contained assignment. The comparison includes the first call, the result of the permitted tool simulation, and the check of the conclusion about its success. An erroneous command ends the episode with failure. |
| 07 | State is built from the main agent's steps in journal order. Explicit cancellation `/zam cancel step:12` removes only the specific constraint. Deferred calls and the last error remain. Event repetition, topic change, ambiguous continuation, task by identifier, and block reason are accounted for separately. Up to 4,096 steps and 16 MiB of string fields. When history is incomplete, the proxy preserves the original messages. |
| 08 | If an available active contradiction exists for the selected solution, the disputed material is excluded. The HTTP check records the transition from an answer by exact ID to a clarification. An unknown skip reason or unresolved read blocks history substitution in the proxy. |
| 09 | Revisions of entries and notes are selected as of `as_of` under active permissions. An empty list is returned before the entry is created. Revoked, deleted, and superseded sources strip the dependent text digest. OCR has a page address and fingerprints. Before insertion, the client verifies linked files within the working copy. For CLI, the check is limited to 4 MiB per request. |
| 10 | The reference Python client verifies the exact text in the final message, its provenance mark, source version, status, session, epoch, representation, and confirmation deadline. Permission changes, fragment loss, restoration, and missing confirmation do not allow suppressing the required block. The end-to-end check hook → MCP → proxy was performed on a fixture. For clients that do not provide the actual window composition, global duplicate suppression is not enabled. |
| 11 | Separate voluntary input of raw tool output with length and fingerprint verification, masking before slicing, session check, and range-based access. Up to 30 minutes in process memory, up to 512 KiB per item, 512 items, and 16 MiB total. At five restorations, an error was read from the middle of a UTF-8 sequence. Repetition, substitution, expiration, foreign session, and character boundary were verified. Bytes lost before loading cannot be restored. |
| 12 | Local isolated server, startup and login time, first request of each session in a series, and subsequent context and search requests. Included an interrupted connection after server shutdown and concurrent read during write. |
| 13 | A separate series on set C with the boundary 1.3 fixed before the run. The paired report accounts for changes in fragment availability and document rank. |
| 15 | CI on Windows and Linux adds a set of contract and metric checks on Python 3.12. There is no automatic expansion. The enablement and rollback order is documented in the [reference guide](../api-compat.md#experiment-management). |

## Search and fragments

On CPU, 212 notes and 137 insight entries were loaded, and the index contains 1,457 points. Loading took 21.2 s, and indexing took 385.9 s while running in parallel on the machine. These times do not serve as a performance comparison between models. The text of none of the 28 `eval/kind-queries-c.toml` queries appears in the original 326. The document corpus is shared. This is a transfer check on new queries against a known corpus.

| Option | Recall@5 | MRR@10 | nDCG@10 |
|---|---:|---:|---:|
| Hybrid search BGE-M3 int8 | 0,661 | 0,620 | 0,655 |
| With Jina | 0,911 | 0,946 | 0,896 |
| Skip Jina when the fixed condition is met | 0,911 | 0,946 | 0,896 |

Jina has 12 improvements, 14 matches, and 2 regressions (`kc-24`, `kc-08`). The mean paired nDCG@10 difference was +0.2405, with a 95% bootstrap resampling interval over queries from +0.1297 to +0.3625. The rule allowed skipping 1 of 28 calls. This is a recalculation of ready-made lists. These data are insufficient to conclude about time savings.

C has no fragment markup. On the 70 annotated questions of the original set, the availability of the supporting fragment in the top five results dropped from 67/70 to 64/70. For `k-09`, `k-16`, `k-19`, and `k-72`, the position of the needed document changed to 2 → 2, 1 → 1, 1 → 3, and 2 → 2 respectively. The basis for the answer itself was lost. The single fix, `k-11`, coincided with a document rising from 10th place to 1st. The current configuration was kept. The next experiment should separately compare fragment selection within an already found document at the same final budget and check regressions on new examples.

## Recovery and context cost

The final rerun through Rust on 39 artificial cases kept the needed facts in 30/30 examples, left the context empty in 6/6 controls, and explicitly reported three overflows. For comparison, a simple tail kept all needed facts in 3/30. In total, the limited variant took 6,156 bytes, the full one 98,214 bytes, and the tail 23,329 bytes. On the 120 small sets, the best coverage and the minimal size were achieved simultaneously. These are local properties of the algorithm on these inputs. Bytes were not converted to tokens. The real cost of requests is measured separately.

With 20 writes and 40 reads running concurrently through two API versions, step 510 was confirmed. The fix and the call result independently changed the output beyond the first page. In the search test, an active task must be detected by name, and a completed task with the same name must be absent.

### HTTP on Windows

The server with an empty store was started on loopback. Startup, readiness wait, login, and user creation took 1,075 ms. Then each measured session had 32 steps. The first request for each branch and client is excluded from the percentiles and saved in JSON. The series with 4 and 8 clients include previously used sessions. These are the first calls of the series, and a new server is not created for each row. The order of v1 and v2 alternated, and search was run last. 1,950 repeat requests were measured without errors. The table shows the median and p95 in milliseconds.

| Clients | Repeats per branch | Context v1 | Context v2 | Task search |
|---:|---:|---:|---:|---:|
| 1 | 50 | 5,415 / 29,788 | 5,158 / 26,727 | 4,014 / 26,660 |
| 4 | 200 | 6,391 / 26,657 | 6,208 / 23,922 | 4,912 / 24,997 |
| 8 | 400 | 8,150 / 29,311 | 9,848 / 30,361 | 6,363 / 26,534 |

After the server was stopped, the connection refusal in Python took 2,043 ms. The packet receipt timeout in the CLI was checked separately. On eight clients, p95 for v2 grew by 3.58% and the median by 20.83%. In the first run under parallel CPU load (20 repeats), p95 for v1/v2 was 17.062/22.543, 17.808/26.476, and 28.935/30.086 ms. The pre-selected +5% bound for p95 was met in the isolated series and exceeded under load with 1 and 4 clients. The two runs differ in load, duration, and fixture composition. The difference cannot be attributed solely to the CPU effect. Control is needed under agent operating conditions with the real index and model.

### Control runs

| Set | Passed | Skipped by configuration |
|---|---:|---:|
| Workspace libraries | 1 295 | 12 |
| CLI after the latest fix | 804 | 2 |
| xtask | 276 | 0 |
| 43 integration binaries | 695 | 5 |
| Python | 16 | 0 |

Repeated runs did not add to the table. The additional zam-core check after the latest fix passed: 114 passed and 2 skipped. In the repeated proxy series under load, 55 of 56 tests passed. In `mode_refresh_never_blocks_pipeline`, 69 of 70 steps were processed against the 9 s deadline. Across three consecutive `proxy_mode` runs without another local build, all 5 tests passed each time. The deadline did not change. A causal link to the build has not been proven. Continue tracking this scenario on a loaded machine. The build, `cargo fmt --all -- --check`, the Clippy check with warnings denied, and `git diff --check` passed.

## Generation measurement conditions

Network model `qwen3.8-flash-next-unsloth-ud-q4_k_xl`, a 524 288-token window per `/props`. Generation checks use temperature 0, seed 1215, reasoning mode disabled, and `cache_prompt=false`. Before sending, the harness waits for the model to be released. Time spent waiting for free slots is not counted in call duration. The counter is cross-checked against `usage.prompt_tokens`. [tokenizer.json Qwen3.8-Flash-Next](https://huggingface.co/Qwen/Qwen3.8-Flash-Next/blob/812d96e10a0dd82b69d749e68693698cf6c36daa/tokenizer.json) was used, with SHA-256 verified against the manifest. The chat template was fetched from the server. For an already started assistant series, requests were reconstructed from the recorded inputs and recounted after the response. For pairs, counting was done before sending. Template and tokenizer fingerprints are stored in the data.

For the assistant, one fixed pass per profile and one response per combination were selected. Six hard questions, two ranking modes, four or eighteen sources, full archival excerpts or a 3 600-character limit, distributed evenly across positions. The same character cap leaves a different number of tokens. Each call is limited to 64 response tokens. Strict scoring requires the expected source number, the visibility of the marked feature, and its match with the response. This metric differs from the previous robustness measure on 41 questions.

The paired series compares the full set of memory texts with the `xtask dialogue` result. Both branches use identical instructions and the same format for joining the selected texts. The branch order is shuffled. The reference command, exit code, and success marker are defined in the harness. The exact action and the correct interpretation of the code are checked. The harness cannot pass commands from the response to the operating system. Short assignments, repeated templates, the absence of a real repository, and the lack of a specific agent's transport template limit the transferability of the result.

## Six problem questions

| Question | Source present among the candidates | Phrase visible | Correct source selected | Phrase confirmed | Abstention |
|---|---:|---:|---:|---:|---:|
| n30 | 8 | 0 | 8 | 0 | 0 |
| n31 | 8 | 8 | 8 | 2 | 0 |
| n51 | 0 | 0 | 0 | 0 | 2 |
| n56 | 0 | 0 | 0 | 0 | 4 |
| n57 | 8 | 4 | 4 | 2 | 4 |
| n58 | 8 | 0 | 0 | 0 | 3 |

Eight combinations per question, with some inputs overlapping. These are dependent observations. With the four-position limit, full excerpts and the limited versions gave the same token spend. In total, at width 4 there were 24 calls, 17 048 input tokens, and 0 strict matches. At width 18, the even limit gave 2/12 and 15 273 tokens, while full excerpts gave 2/12 and 33 877 tokens. The successful cases differ. With the text limit, n31 passes; with the full text, n57 does. Five responses ended at the limit. The whole series used 66 198 input and 1 199 output tokens, with 0 cached input tokens. Call time had a median of 5.27 s and p95 of 11.45 s. After waiting for the busy model, the run continued from 30 saved evaluations, and previously obtained responses were not replaced.

Practical implications for the next iteration

1. For n51 and n56, check candidate generation. Permuting the existing list will not surface a missing source.
2. For n30, the document is in the first position, but the phrase is not visible. Check targeted block expansion before using the fact.
3. For n57, the needed source is in position 18 without Jina and position 16 with Jina. For n58, it does not even fit within the 18-position window. Truncating to four positions worsens coverage. Tokens cannot be considered saved when the basis is skipped.
4. For n31, even a visible source does not guarantee a match. The automatic criterion can miss a correct paraphrase. These data do not allow the conclusion that all other responses are wrong. An independent assessment of meaning is needed before changing the policy.

The result does not justify switching models or reducing the default width. The old metric of stable hits with two repeats on 41 questions is reproduced separately from the archive.

## Paired episodes on network Qwen

| Metric | Full memory | Selected context |
|---|---:|---:|
| Success on continuations | 4/8 | 7/8 |
| Success after the path fix | 8/8 | 8/8 |
| Success on self-contained requests | 8/8 | 7/8 |
| Overall success | 20/24 | 22/24 |
| Critical errors by stand rules | 0 | 0 |
| Model calls | 44 | 46 |
| Full input of the first call, summed over 24 tasks | 4 970 | 2 111 |
| Full input of all calls | 9 607 | 4 600 |
| Of these, reused according to server data | 2 974 | 1 833 |
| New input | 6 633 | 2 767 |
| New input per success, accounting for the cost of failures | 331,65 | 125,77 |
| Output | 154 | 152 |
| Total call time, s | 98,876 | 119,414 |

Three improvements on `comet-resume`, `frost-resume`, `grove-resume`. A regression on `comet-control`. Both branches erred on `ember-resume`. In all six unsuccessful branches, the answer of the first call did not match the expected command. The stand does not store response texts, so the exact cause of the discrepancy is unknown. Selection preserved all annotated mandatory blocks. Matching the context composition with the annotation did not guarantee the correct action.

Full input dropped by 52.1%, new input by 58.3%. The server reported a nonzero number of reused tokens in 34 calls, despite the passed cache-disabling parameter. On 19 paired successes alone, full input was 8 366 → 3 836 and new input 5 392 → 2 186. The effect holds with the same number of completed actions. Separate assistant generation was not used for these pairs and is not included in the cost. Call time grew by 20.8% in total. The measurement depends on the queue, server work, and prefix reuse. The branch order was shuffled, and full memory came first 14 times out of 24.

The descriptive success difference is +8.33 pp, the resampling interval for eight groups is from 0 to +16.67 pp. The ratio of new input per successful task is 0.379 with an interval of 0.332–0.432. The groups are small and use a single task schema. These intervals describe the spread of the test examples, and transfer to user projects is not established. `undetermined` acceptance status. In JSON, the `split` field is used for consistency of calculations. The entire `simulated_pairs` section carries the `simulation=true` flag and is excluded from the independent sample.

**Token reconciliation.** In all 138 calls, the input volume matched the server reading exactly. In total for both series, 80 405 input tokens were sent, of which 4 807 were counted by the server as reused, and the output was 1 505 tokens. There are no calls with transport errors in the saved examples. Only generation on Qwen Next Flash and retrieval of service parameters were performed over the network. The Qwen3-0.6B weights were not used for the measurements. The match on short requests does not verify the 524 288 limit or the patterns of other models.

## Reproduction

Windows environment, working tree from `1cd60154`. Rust setup and the main checks are described in the [first report](2026-12-15-dialog-results.md#6-verification-and-reproduction). The project's dependencies and models must already be downloaded. Use a separate free directory `$dir` matching `CARGO_TARGET_DIR`. Complete the build and tests first. On Windows, the executable of the running server stays locked until the experiment finishes.

```powershell
$server = Join-Path $dir 'debug/zam-server.exe'
$xt = Join-Path $dir 'debug/xtask.exe'
python -B -X utf8 -m unittest discover -s eval/tools -p test_dialogue.py
python -B -X utf8 eval/tools/dialogue_http.py --server $server --repeats 50
& $xt eval --device cpu --mode hybrid --mode hybrid+rerank --model bge-m3-int8 --queries eval/kind-queries-c.toml --server-bin $server --out (Join-Path $dir 'confirm-c') --work (Join-Path $dir 'confirm-c-work') --label confirm
$runs = Get-ChildItem (Join-Path $dir 'confirm-c') -Filter '*.json' | Sort-Object Name
python -B -X utf8 eval/tools/dialogue_eval.py --binary $xt --search $runs[0].FullName --search $runs[1].FullName --output (Join-Path $dir 'summary.json')
```

For generation, use the [stand commands](../../../eval/README.md#генерация-на-сетевой-модели). The public files contain estimates and counters. The original closed question archives and real session messages are not attached to the results. The JSON `rust_runs` also includes repeats and the failed series under load. The values by rows must not be summed.

## What remains before mandatory enablement

1. **Real tasks.** Record the acceptance rules before the experiment and collect independent groups with real outcomes. Cases where memory is not needed are required separately, along with condition cancellation, retry after a failure, documents, and results of checks on modified code. A minimum of 30 groups for the planned calculation does not by itself guarantee the required power. Do not include artificial pairs in this sample.
2. **Loss control.** Analyze the `comet-control` regression on the new task variants. Check the four fragment losses on a separate set. Any tuning based on open answers requires a new control.
3. **Release.** Confirm CI on Linux, verify current Codex, Claude, and Kimi versions on real sessions with permission changes and recovery. Cross-check provider templates, rejections, and p95 under concurrent load. No WSL distribution and no local Docker are installed in the current environment. Remote branch publication and client switching were not performed.
