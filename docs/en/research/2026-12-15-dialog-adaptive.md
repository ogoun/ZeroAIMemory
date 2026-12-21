# Recheck of the dialogue context

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-15-dialog-adaptive.md)

December 15, 2026 · base 0.0.40, `1cd6015451e2` · [previous acceptance](2026-12-15-dialog-acceptance.md) · [methodology](../../../eval/README.md)

**Decision — keep the explicit enablement of Memory v2.** On short dialogues the extra memory insertions were removed. Self-contained tasks still retain unnecessary old turns. The threshold for trimming excess context has not been reached. Codex rating — `undetermined`, Kimi — `hold`. Overall result — `hold`.

[Summary and measurements](../../../eval/results/2026-12-15-dialog-adaptive.json) · [76 paired outcomes](../../../eval/results/2026-12-15-dialog-episodes.jsonl)

## 1. How to keep the current context

In a short dialogue the model already sees the original turns. Re-inserting the same facts broke the shared prefix of requests. Now the v2 client for Codex and Kimi compares the selected paired blocks against the input. The text match must be exact. One pair cannot be counted twice. The server computes the fingerprint after masking only for a completed step with no tool calls. Cancelled and failed steps are excluded. Access, currency, and cancellation checks are performed again. The input changes only when there are missing blocks, or when a long history can be safely replaced.

If all blocks are already in the input, receipt `preserved` reflects a zero insertion. The history itself and the system prompt are still billed. When missing information is added, the order of the history is preserved up to the new turn. If the mandatory part cannot be placed, the original request remains. The mode is enabled explicitly for a pair of solution and agent. [Contract and rollback](../api-compat.md#experiment-management).

### Comparison with differing history lengths

In a synthetic test without cache information, the serialized removable items were measured in UTF-8 bytes. The last column accounts for packet escaping and a 64-byte allowance for formatting. The packet size is the same for both clients.

| Previous pairs | Codex | Kimi | Packet with allowance | Action without window pressure |
|---:|---:|---:|---:|---|
| 3 | 1 866 | 1 823 | 1 587 | keep |
| 10 | 6 185 | 5 904 | 2 217 | keep |
| 32 | 19 803 | 18 774 | 2 219 | replace |
| 100 | 61 895 | 58 554 | 2 219 | replace |
| 500 | 310 295 | 293 354 | 2 221 | replace |

When replacing, the publication ban and the current fix `OAK-82` were preserved. The 16 KiB threshold and a minimum twofold reduction define the heuristic. This test cannot confirm savings at the provider.

On a live Codex with five tables of 160 rows each, a simple length check triggered four replacements. The answers remained correct, but the cost of reprocessing grew. Therefore a successful read of most of the input from the cache on the previous main step protects the prefix of the same model for up to five minutes. The decision does not survive a restart. When the specified window is exceeded, limits on length, replacement admissibility, and preservation of mandatory information apply.

In two full Codex pairs of nine turns per mode, all 36 answers matched expectations. Before cache protection, 14 529 new input tokens were recorded in Normal and 29 840 in Memory. After the change — 14 531 and 15 301. The new version preserved the history on eight steps out of eight. The residual difference of 770 tokens comes from two requests under the same preservation strategy. On the last three steps both modes used 43, 44, and 42 new tokens. An intermediate run in which Normal was not recorded is kept separately. The main comparison includes a rerun of both sides.

With five tables of 80 rows each marked "for reference only," the system treated all of these constraints as mandatory. For both clients the last three requests went through with the original history because of `required_overflow`. Only five receipts out of eight were obtained per client, with 36/36 exact answers in both modes combined. The full-coverage check returned an error. This is an example of excessive strictness in constraint extraction. The wording cannot be changed to obtain a positive result, so neutral tables are measured in a separate series.

On a synthetic set of 39 scenarios, 30/30 positive cases are covered, in six controls the insertion is empty, and in three cases overflow is explicitly detected. On 120 small random tasks the bounded enumeration matched the optimum in coverage and size in all 120 cases.

### Cache preservation control at two sizes

The table shows new input tokens only after registration. One complete pair per size, client, and policy version. Each pair contains two modes with nine requests each, including the initial one. On the neutral tables all 144 responses are accurate.

| Client, rows in each of the five tables | Normal before | Memory before | Normal after | Memory after | Replace before → after |
|---|---:|---:|---:|---:|---:|
| Codex, 80 | 5 472 | 5 472 | 5 472 | 5 472 | 0 → 0 |
| Codex, 160 | 10 672 | 25 983 | 10 672 | 11 442 | 4 → 0 |
| Kimi, 80 | 6 569 | 11 788 | 6 576 | 6 636 | 4 → 0 |
| Kimi, 160 | 11 768 | 21 132 | 11 773 | 11 858 | 4 → 0 |

For Kimi, across 160 rows for the entire episode, Memory dropped from 21,929 to 12,655 tokens. The control run came to 12,570. For Codex, across 80 rows, the cache share on the initial turn produced a difference of 3,072 tokens in either direction at the same cost after registration. Short series illustrate the mechanism and cannot be extrapolated to the average cost of a conversation.

### Short conversations

Codex 0.177.3 with `gpt-6.3-astra` and Kimi Code 2.10.0 with `k3.1-pro`. Three runs of each mode with four turns per client. All 48 responses are accurate. All 18 Memory calls after registration completed without injection. Access revocation was checked separately through the API, without revoking the providers' credentials.

| New input by client counter | Codex Normal | Codex Memory | Kimi Normal | Kimi Memory |
|---|---:|---:|---:|---:|
| Entire episode, sum of three runs | 11 940 | 11 940 | 4 337 | 4 140 |
| Of which the initial turns | 11 559 | 11 559 | 2 635 | 2 379 |
| Only after registration | 381 | 381 | 1 702 | 1 761 |
| Of which the topic switch to arithmetic | 126 | 126 | 543 | 584 |

In the first acceptance after registration, Memory consumed 1,740 and 3,952 new input tokens respectively. Kimi still has an addition of 59 tokens in the comparable part. The difference on the initial turns changes the total for the entire episode. This rules out any conclusion about savings based on the overall total for Kimi.

## 2. Hint after an error and topic switch

In the negative control, after an unrelated error, the hint about the occupied port appeared on the arithmetic question in all six runs. Full-text search matched English function words. In automatic selection for a turn, those words are excluded when meaningful words are present. Manual search and idea processing remain unchanged. The repeat result is zero hits out of six. In the positive control, Codex received the hint on the error three times out of three, and Kimi received it on the next turn three times out of three.

For each cold run, a separate profile without a cached version was used. The hook executed `kimi --version` at the installed path. All 12 profiles returned version 2.10.0 without a timeout. The entire `SessionStart` event was measured, including starting the hook process and calling the server. Without a parallel build, the median of six runs is 685 ms (621–738 ms), and under load it is 1,437 ms (688–4,037 ms). This is not the model's first-response time.

| When the hint was issued | Conditions | BGE-M3 tokens for three runs | Median with hint | Without hint |
|---|---|---:|---:|---:|
| Codex, error message | Without a build | 144 | 38 ms | 38 ms |
| Codex, error message | Under load | 142 | 58 ms | 54 ms |
| Kimi, next turn | Without a build | 147 | 30 ms | 25 ms |
| Kimi, next turn | Under load | 145 | 48 ms | 31 ms |

For Kimi, the error message itself shows zero tokens. The next turn in the experiment asked to continue debugging. Until it arrives, the user gets no hint. The table accounts for hook execution time, and the wait interval for the turn depends on the client. In one of the three Kimi runs under load, the hook on the next turn took 2 813 ms. Three repetitions are not enough to reliably estimate the tail of the distribution. The text size here is measured with a single tokenizer for comparison and does not add up to the actual input reported by the provider.

Replaying eight combinations of corpus, client, and mode showed the following.

- On the development set, the required information was preserved in 233 of 233 cases. Hint coverage within the allowed deadline rose from 41/42 to 42/42. Exact hits at the moment of the event rose from 17 to 18 for Codex and from 8 to 9 for Kimi.
- On the held-out set, 84/84 required entries were preserved. For Codex, 29/29 hints arrived on time, and for Kimi, 28/29. In `sh-02`, the hint about the port shifted from event 3 to 4. Under strict counting at the event itself, the clients had 12 and 6 hits out of 29, respectively. The replay found no incorrect hook responses and no budget overruns.

## 3. Context preparation time

Profiling separates reading state, checking sources, and assembly from HTTP and serialization. The internal cache remembers the sensitive-data check result only for clean, unchanged steps, up to 8 192 keys. The key accounts for the owner, the session, and the content. After eviction, the check is repeated. Permissions and access to the data itself are checked on every request. File checks are batched, and graph lookups are pre-filtered by suitable candidates.

Two environments on Windows were tested. In the first, a full test run was going on in parallel. In the second, the build and our tests were stopped. This is an ordinary work machine with no isolation from other processes. The server is local in both cases, and the build is a debug build. Three runs were performed for each environment, each with 100 measurements per stream for v1, v2, and search, in addition to the first request. The order of v1 and v2 was alternated. The table shows the p95 changes of each run relative to v1. A positive number means slower. The tolerance is +5%.

| Load | Streams | Run 1 | Run 2 | Run 3 | Median change |
|---|---:|---:|---:|---:|---:|
| Tests | 1 | +3,73% | −6,37% | +1,70% | +1,70% |
| Tests | 4 | −2,50% | −8,92% | −2,75% | −2,75% |
| Tests | 8 | −5,75% | +1,84% | −2,93% | −2,93% |
| Without a build | 1 | −29,72% | −12,62% | −18,28% | −18,28% |
| Without a build | 4 | −7,07% | −0,69% | −5,24% | −5,24% |
| Without a build | 8 | +2,35% | −0,86% | +0,53% | +0,53% |

The limit was met in 18/18 comparisons. In four threads under parallel tests, p95 for v2 ranged from 24.94 to 27.57 ms, and without the build from 21.47 to 25.33 ms. The earlier 16–17% slowdown did not recur. In all six runs, a separate check of concurrent writes and reads grew the history from 490 to 510 steps and restored five observations. First-request times are excluded from p95.

In individual runs, `dialogue_http.py --repeats 100 --profile-four` collected 400 warmed internal-time measurements for v2. The table shows p50 and p95 in microseconds. The sum of percentiles of individual phases does not equal the percentile of their sum.

| Phase | Under load, p50 / p95 | Without the build, p50 / p95 |
|---|---:|---:|
| Reading | 534 / 789 | 562 / 930 |
| Dialogue state | 143 / 180 | 147 / 227 |
| Source verification | 2 093 / 3 620 | 2 461 / 4 243 |
| Build | 355 / 436 | 360 / 453 |
| Total inside the handler | 3 141 / 4 794 | 3 576 / 5 928 |

The most expensive measured phase is source verification. The internal timers do not cover the entire HTTP request. This experiment does not determine the impact of each optimization separately.

## 4. Paired check on public projects

The pilot on six dependencies produced 71 exact answers out of 72. Kimi's error on the `rusqlite` setup turn is retained. All 48 answers after registration are correct. The pilot and repeated measurements of the same task do not increase the number of independent groups.

Deferred tasks use published manifests of individual packages from Cargo.lock. Checksums are verified before the request. Questions and answers are predefined for each package. The order of modes is balanced with a fixed initial value of 1216. Only individual public fields are passed. Client sessions, requests, and journals are not included in the repository.

The excess-input metric accounts for intentionally unnecessary old user turns by the BGE-M3 tokenizer. It does not include service instructions, model answers, or the cost of server-side reads. This is a lower bound. Automatically carrying the metric over to both modes is allowed only when input retention is confirmed and the counters match. The total number of new tokens is measured separately at the provider. The heterogeneity of independent tasks is limited by the common manifest format.

### Results on deferred tasks

The first group contains eight projects per client. The second adds 30 with a self-contained task. Each pair contains two episodes of three model calls each. The overall sample includes 38 groups per client, including 34 controls. Groups from different clients were not pooled when calculating confidence intervals. Short episodes were checked before the last cache-protection adjustment. They are intentionally shorter than the 16 KiB threshold, and all 152 v2 calls ended with a history write without an insert.

| Metric | Codex Normal | Codex Memory | Kimi Normal | Kimi Memory |
|---|---:|---:|---:|---:|
| Successful episodes | 38/38 | 38/38 | 37/38 | 37/38 |
| Exact answers after registration | 76/76 | 76/76 | 76/76 | 76/76 |
| All new input | 133 102 | 127 728 | 48 415 | 47 710 |
| Setup turns | 128 172 | 121 610 | 30 462 | 30 206 |
| New input after registration | 4 930 | 6 118 | 17 953 | 17 504 |
| Annotated excess input | 2 008 | 2 008 | 2 008 | 2 008 |
| Total call time, ms | 769 033 | 756 812 | 944 414 | 897 516 |

Kimi has incorrect first answers on `image` in Normal and `zip` in Memory. Both were obtained before registration, so a causal link to the memory policy is not established. For the full-episode criterion, one loss and one improvement are recorded. Neither client has critical violations. Two technical collection issues were not mixed with answer errors. The primary results and the number of repeats are reflected in the summary.

| Criterion | For admission | Codex | Kimi |
|---|---|---|---|
| Change in success rate | Estimate ≥ 0, lower bound above −2 pp. | 0 [−9,25…0] | 0 [−7,89…7,89] |
| New input on success, ratio | Estimate ≤ 0.85, upper bound < 1 | 0,960 [0,809…1,122] | 0,985 [0,908…1,047] |
| Ratio of extraneous input | ≤ 0,70 | 1 | 1 |
| Self-contained tasks with extraneous history | ≤ 10% | 34/34 | 34/34 |

The 95% intervals are calculated from 2,000 bootstrap resamples of groups. In the absence of regressions for Codex, the upper binomial bound on the regression probability in a new group is additionally taken into account. With 38 groups it equals 9.25%. Even with no regressions, 183 groups of the same size are needed for a bound below 2%. Increasing the number of examples alone will not eliminate extraneous turns. This metric accounts for all remaining irrelevant input, including messages already present in the dialogue. The absence of extraneous insertions from the proxy is compatible with extraneous history in all controls.

To reproduce the solution from anonymized data, run the command

```sh
python -B -X utf8 eval/tools/dialogue_eval.py --client-episodes eval/results/2026-12-15-dialog-episodes.jsonl --output target/dialog-verdict.json
```

For this set, exit code 1 and solution `hold` are expected. A technical data read error is not a measurement.

### Next experiment for your own agent

1. Before forming the request, separate active prohibitions, corrections, open calls, and reference data. For constraints, clarify the scope of applicability and verify that a table marked "for reference only" does not make all rows mandatory. Add negative examples with real prohibitions inside tables.
2. For explicitly self-contained questions, verify input preparation with minimal history on the agent side. Compare against prefix retention using two different metrics — the number of irrelevant tokens and the actual new input. When uncertain about links to a previous task, preserve access to the original steps.
3. Before the run, fix a new sample of real heterogeneous tasks and independently annotate the entire transmitted input. Measure omissions of required information, accuracy after errors and topic changes, the cost of a correct answer, and regression risk per client. The set from this report is suitable for regression testing after reviewing the results.

## Errors and re-verification

| Observation | Action and re-verification criterion |
|---|---|
| Late write of the setup step in task `url` | Match by number, reject omissions and duplicates. Repeat all eight Codex pairs. |
| The `tower` setup for Codex was interrupted before the second turn | Repeat both sides of the pair with the same data, order, and label. Report the technical failure separately. |
| Five tables marked "for reference only" | Verify preservation of the original request under overflow. Measure neutral tables separately and do not weaken protection of prohibitions. |
| The primary HTTP error is not visible when the barrier fails | Abort waiting for adjacent threads and report the original client error. Check the history up to step 510 in every series. |
| CLI is occupied by a running test client. | Run clients with copies of the executables outside the link directory. |
| gRPC timeout in the Qdrant index creation test on HDD. | Stop the duplicate run after recording the error. Rerun all tests with data on NVMe and the same timeouts. |
| Four background delivery timeouts during a parallel build. | Rerun the proxy tests in two threads. 226 of 226 passed. |
| The Windows stack overflow in `check_degraded_transition_then_steady` has been reproduced and isolated. | Move the state of the nightly run's async body off the stack. Recheck the scenario in isolation, then the entire suite with the standard stack size. |
| The prolonged M5.5 migration wait also recurred on a single run. | In the test database, notes were created without revisions. Re-slicing reads the missing text and goes into retries. Create correct revisions for all objects, confirm that background processing completes and that all 12 links are preserved. |
| On the same transition in `zam-store::code_map`, revisions were missing for five notes and six entries. | Populate the current revisions, verify that the background migration flags clear, and that all 20 links are preserved, including the deleted note and the previous staleness flag. |
| Three `previews` tests received results from the `unknown variant sleep` document handler. | During the run, the regular server was rebuilt in the same directory. Recheck with the test build and rule out rebuilding regular binaries during tests. |
| The browser test bench requires HTTP without a secure context. | Assign a local name for Edge and the Playwright network clients. Bind the server to loopback only. The test assertions are preserved. |

### Results of the local checks.

After the fixes, the transition scenario out of restricted mode, 8 M5.6 acceptance tests, 16 preview tests, and 47 store code map tests passed separately. In the last set, two tests were skipped as expected.

| Check | Result |
|---|---|
| Windows, `cargo nextest run --locked --workspace --profile full` | 5 836 of 5 836, 270 binaries, 70 skipped. In 622.505 s there were no errors or retries. The single slow test reproduces the re-slicing interruption with retry waits. |
| Rust | Formatting, the CLI build, the server and xtask builds, Clippy for all Windows targets, and the x86_64-unknown-linux-gnu cross-check passed, along with rustdoc with warnings denied. The doc-tests command completed; there are no executable examples. |
| WebUI | Type checking passed with no errors or warnings, 260/260 unit tests, and the build and size limits passed. Vite warns about a large build chunk. |
| Edge, Playwright | 1 439/1 439 in 25.5 min. The test bench copy is configured with local name resolution, loopback, and a startup wait of up to 60 s. The run preceded moving the background job state to the heap and the test database fixes. |
| Python | 27/27 with no external packages. The recalculation over the 76 published pairs matches the `combined.gate` section of the summary. |

Native Linux builds and tests are checked separately in GitHub Actions for the corresponding commit. A green result of the technical checks does not change the statistical decision on including v2.
