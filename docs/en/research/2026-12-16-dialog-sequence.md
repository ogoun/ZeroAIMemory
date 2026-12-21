# Clean memory. Verification on a new dialogue and spend outside the cache

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-16-dialog-sequence.md)

December 16, 2026. Continuation of the [delivery check](2026-12-16-dialog-delivery.md). Numbers 32–38 denote local builds. The release is postponed.

## How we tested

The main series uses build 33. On each of the two clients, the normal mode ran first, then Clean memory. The second time the order is reversed. For each session the history is created from scratch. The very first setup exchange is checked separately and excluded from all totals. There are 32 full sessions and 424 measured responses in total, 212 per mode. Within the series the questions are linked, and the two orders do not allow judging statistical significance.

- The developer is familiar with ["Atlas"](../../../eval/tools/dialogue_migration.py) and ["Lyra"](../../../eval/tools/dialogue_transfer.py). The first leaves an ambiguous instruction at turn 12. The second separately requests a pair of numbers, the venue name, the remainder, the owner, consent, and a pair of numbers in reverse order.
- ["Festival"](../../../eval/tools/dialogue_festival.py) is fixed before run 33. It has two schedules of 80 rows each. They differ in the hall, the session number, and similar film titles. It requires distinguishing a guess from a fact, quoting a guess on request, clarifying the hall, accounting for a time change, and checking the permission condition. The criterion sets an exact answer for every turn. SHA-256 of file `142846b30d97a731c5924d55b1ecf3eb7c568a0d26e7a759df333c026c44f2e8`. After the results have been reviewed, this scenario is suitable for regression. For evaluating subsequent changes, a new independent sample will be required.
- [Control](../../../eval/tools/dialogue_followup.py) includes four independent arithmetic questions in a row and a return to the original topic. On them we measure the spend when no selected history is present.
- The live dialogues used Codex CLI 0.177.3 and Kimi Code 2.10.0, models `gpt-6.3-astra` and `k3.1-pro`. The scenarios are synthetic, and there are no tool calls in the responses. Instructions for [reproduction](../../../eval/README.md#проверка-доставки-по-номерам-ходов) and [stand verification](../../../eval/tools/test_dialogue.py).

## What changed in source selection

[Core](../../../crates/zam-core/src/dialogue/clean/fields/quantities.rs) checks the identifier, two comparable tables, the required rows, the column, and the order of the venues. To rule out a previous answer about the comparison, it must be confirmed with primary data. Conditions that depend on quantity require the numbers to be retained. A question about an old permission can be excluded upon an explicit change of owner and revocation, if it no longer relates to the current request. The restrictions themselves remain in the history. Unconfirmed and disputed items cannot be excluded under such a rule.

At turn 8 of "Lyra" in the second session, Kimi with memory in series 33 produced an error. Both sessions delivered the original 6 648, the corrected plan 7 974, and two earlier comparisons. The verification answer equals 1 326. A causal link between the additional comparisons and the error cannot be established. For 37, the selection was narrowed when asking about the remainder of a single object. The reproduction retains only the binding, the row of the required venue, and the corrected plan. The criteria of the earlier experiments are preserved.

| "Lyra", reproduction with reference utterances | 32 | 33 | 37 |
|---|---:|---:|---:|
| Exact match of the source set from 9 | 1 | 6 | 7 |
| Sources above the minimum with repeats | 25 | 5 | 3 |
| Required sources missed | 0 | 0 | 0 |
| Bytes in nine selections | 7 340 | 4 633 | 4 354 |
| All input tokens across 17 requests | 8 103 | 6 927 | 6 807 |
| After a common start with the previous one | 6 059 | 5 168 | 5 048 |
| After the best common start with any previous one | 4 497 | 4 170 | 4 050 |

[Source checks](../../../eval/results/2026-12-16-dialog-guard-37.json) include 21 cases per build. For 37, above the minimum there remain messages 10 and 11 at turn 14 and message 10 at turn 15. In "Atlas" all 9 sets are exact, 3 505 bytes. In all three builds the required sources fit within the standard limit.

The last three rows use the Qwen tokenizer and identical reference answers. For the full history, 46 845 / 6 655 / 6 655 was obtained. [Comparison with 33](../../../eval/results/2026-12-16-dialog-replies-33.json) and [with 37](../../../eval/results/2026-12-16-dialog-replies-37.json) includes all requests, including the unlabeled ones. When replacing the selection on the labeled steps, the control yielded 6 686 / 5 060 / 4 134 in 37. Even an exact minimum on individual steps can increase the remainder after a common start. These estimates do not predict the cache size of a real client.

## Paired dialogues, build 33

The arrow shows the transition from the normal mode to Pure Memory. The input includes cache reads and writes. Input outside the cache is shown separately. Deltas are calculated by total token count. The "History tasks" exclude simple confirmations and off-topic questions. Content verification is performed by exact match. Monetary costs were not calculated.

| Client and scenario | Exact answers | History tasks | The entire input | Δ | Uncached | Δ | Output |
|---|---:|---:|---:|---:|---:|---:|---:|
| Codex, [Festival](../../../eval/results/2026-12-16-dialog-festival-seq-33.json) | 32 → 32 of 32 | 16 → 16 of 16 | 501 100 → 459 806 | −8,24% | 5 404 → 25 458 | +371,10% | 212 → 212 |
| Codex, [Lyra](../../../eval/results/2026-12-16-dialog-transfer-seq-33.json) | 32 → 32 of 32 | 16 → 16 of 16 | 494 928 → 449 555 | −9,17% | 4 856 → 11 646 | +139,83% | 210 → 210 |
| Codex, [Atlas](../../../eval/results/2026-12-16-dialog-migration-seq-33.json) | 30 → 30 of 30 | 16 → 16 of 16 | 477 550 → 413 498 | −13,41% | 6 459 → 6 428 | −0,48% | 236 → 196 |
| Codex, [Control](../../../eval/results/2026-12-16-dialog-detour4-seq-33.json) | 12 → 12 of 12 | 2 → 2 of 2 | 163 680 → 162 604 | −0,66% | 404 → 892 | +120,79% | 68 → 68 |
| **Codex, total** | 106 → 106 of 106 | 50 → 50 of 50 | 1 637 258 → 1 485 463 | −9,27% | 17 123 → 44 424 | +159,44% | 726 → 686 |
| Kimi, [Festival](../../../eval/results/2026-12-16-dialog-festival-seq-33.json) | 32 → 32 of 32 | 16 → 16 of 16 | 538 498 → 466 793 | −13,32% | 10 488 → 28 505 | +171,79% | 1 182 → 2 328 |
| Kimi, [Lyra](../../../eval/results/2026-12-16-dialog-transfer-seq-33.json) | 32 → 31 of 32 | 16 → 15 of 16 | 530 406 → 450 211 | −15,12% | 9 638 → 16 124 | +67,30% | 1 000 → 1 129 |
| Kimi, [Atlas](../../../eval/results/2026-12-16-dialog-migration-seq-33.json) | 30 → 29 of 30 | 16 → 15 of 16 | 496 303 → 415 264 | −16,33% | 10 089 → 12 896 | +27,82% | 1 299 → 1 307 |
| Kimi, [Control](../../../eval/results/2026-12-16-dialog-detour4-seq-33.json) | 12 → 12 of 12 | 2 → 2 of 2 | 167 958 → 161 761 | −3,69% | 2 191 → 3 981 | +81,70% | 369 → 569 |
| **Kimi, sum** | 106 → 104 of 106 | 50 → 48 of 50 | 1 733 165 → 1 494 029 | −13,80% | 32 406 → 61 506 | +89,80% | 3 850 → 5 333 |

**Quality improvement is not confirmed.** Out of 100 content checks, the normal mode passed 100 and Pure Memory passed 98. In both cases the discrepancy occurred in the second session with Kimi memory. At step 12 of "Atlas" both rows 37 and the table headers were delivered, and the question allows a literal answer with venue labels. At step 8 of "Lyra" row 64 for the required venue was delivered. This does not rule out a distracting influence from the rest of the context.

All 212 memory steps have a delivery entry. Origin is confirmed on 160 steps. In 44 cases of "Festival" across two clients and 8 cases of "Lyra", Codex's verification in the first order (turns 9–16) did not yield sufficient data. Among the verified steps there are no losses of labeled sources or changes to protected parts. The mere presence of an entry does not prove the correctness of its content.

In the main Kimi series, two interrupted sessions had to be repeated. One hit a timeout, the other produced a duplicate entry for the main step. Their incomplete attempts are excluded from the metrics. Completed sessions, including responses with errors, are retained.

The [series 33 summary](../../../eval/results/2026-12-16-dialog-series-33.json) is recalculated [from four numerical reports](../../../eval/tools/dialogue_series.py) without access to the journals. For the first and second order, Clean memory required an additional 11,655 and 15,646 new tokens from Codex, and 14,025 and 15,075 from Kimi. Reversing the run order did not change the sign of the difference.

## "Lyra" repeat on build 37

| Client and scenario | Exact answers | History tasks | The entire input | Δ | Uncached | Δ | Output |
|---|---:|---:|---:|---:|---:|---:|---:|
| Codex, [Lyra](../../../eval/results/2026-12-16-dialog-transfer-seq-37.json) | 32 → 32 of 32 | 16 → 16 of 16 | 494 944 → 441 676 | −10,76% | 4 842 → 10 364 | +114,04% | 196 → 196 |
| Kimi, [Lyra](../../../eval/results/2026-12-16-dialog-transfer-seq-37.json) | 32 → 32 of 32 | 16 → 16 of 16 | 531 264 → 445 405 | −16,16% | 9 702 → 13 933 | +43,61% | 1 025 → 1 059 |

Eight new sessions produced 128 correct answers. Origin is confirmed for all 64 memory queries. There are no missing mandatory sources, adjacent lines, or changes to service instructions. In each memory session there are three activations above the minimum on turns 14 and 15. On turn 8, in all four cases, only messages 0, 4, and 7 were passed, including the required line 64. The Kimi error did not recur. The maximum result of the normal mode does not allow demonstrating an accuracy increase.

| Total new tokens across two orders | Normal 33 | Clean 33 | Normal 37 | Clean 37 |
|---|---:|---:|---:|---:|
| Codex, turns 7–9 | 254 | 2 560 | 240 | 612 |
| Kimi, turns 7–9 | 1 227 | 2 989 | 1 228 | 2 025 |
| Codex, turns 14–16 | 254 | 2 149 | 254 | 866 |
| Kimi, turns 14–16 | 1 137 | 2 778 | 1 135 | 1 675 |

On turn 8 itself in build 37, Codex received 107 new tokens in both memory repeats, Kimi 380 and 365. The increase relative to normal mode across the entire scenario for the first and second order was +4,617 and +905 for Codex, +2,207 and +2,024 for Kimi. On the independent step 3, Codex with an empty history and a common beginning of at least 67,072 bytes registered 3,801 and 89 tokens outside the cache, while in normal mode it was 30 both times. The outlier is included in the total. Intermediate responses and cache behavior varied between series. The entire difference in consumption cannot be attributed to a single edit.

## Delivery of source lines

The [proxy](../../../crates/zam-cli/src/cmd/proxy/listen.rs) separately numbers the common-beginning comparison and the delivery verification. The [reconciliation](../../../crates/zam-cli/src/cmd/proxy/state/evidence.rs) matches the final request body against the source, checks service messages, the current question, and the history package. For source lines, uniqueness, content, and order are verified, and for responses within the package, the link to the corresponding user message is also checked. Positions and sizes are recorded in the diagnostic journal. The [verification program](../../../eval/tools/dialogue_sequence.py) independently reconstructs the package size from the scenario. When ambiguity remains, the turn stays unverified. A missing entry no longer shifts the numbers of subsequent turns.

In build 33, the package could only be confirmed for single-line user messages. In a separate diagnostic session, Codex on build 35 confirmed 14 out of 16 "Festival" turns after support for multi-line fragments and responses was added. On turn 11, the limit of 16 lines in diagnostics was insufficient. On turn 16, the proxy missed a transformation at the boundary of the service instruction. Safe behavior is preserved in such a case. In build 36, the fragment verification limit was increased to 64 lines. When the limit is exceeded, ambiguity arises, or a line is substituted, no confirmation is produced.

### Where "Festival" context is consumed

In the [separate check 36](../../../eval/results/2026-12-16-dialog-festival-witness-36.json), there was one Clean memory session per client. The [diagnostic protocol](../../../eval/tools/dialogue_witness.py) excludes these sessions from the paired comparison. In both sessions, all 16 deliveries were confirmed and positions matched. Each client produced 16 correct answers. On nine labeled steps, 69 additional sources with per-client duplicates were found. Old gaps in confirmation were not filled by them.

The table maps positions from check 36 and the input difference outside the cache from the main series 33 summed across two orders. This is a localization of expenses. The benefit of removing a specific line cannot be measured this way.

| Turn | What the user sent | Adjacent lines per client in build 36 | Excess input outside the cache, Codex 33 | Kimi 33 |
|---|---|---:|---:|---:|
| 2 | Information about a similar film | 79 | +2 012 | +2 111 |
| 6 | Inaccurate quote | 158 | +4 122 | +2 344 |
| 11 | Sale condition | 27 | +1 454 | +1 747 |
| 16 | Confirmed name and original time | 158 | +5 038 | +1 494 |
| Amount | Four turns | 422 | +12 626 | +7 696 |

On the remaining turns, 17 more occurrences of adjacent lines were found. A re-sent line is counted each time. The count excludes the header, line 47, and the closing instruction. An additional source outside the minimal markup is recorded separately and may contain a useful caveat. In four Clean Memory sessions, the packet sizes on these steps matched and were 2 972, 6 165, 2 866, and 8 418 bytes respectively.

### Two different causes of increased consumption

1. **Too much history included.** A local replay on version 37 using `Agent.context(clean=True)` with reference answers and `budget_tokens=4096` yielded `original` with `required_overflow` at turns 6 and 16. At 16,384, the selection included both schedules in full. Raising the limit alone does not resolve the issue. Turn 3 was an independent arithmetic question, yet the selection contained three records totaling 652 bytes, including rows 5, 6, 65 and 66 of the schedule. In a separate experiment, changing the Russian word for “number” from “chislo” to its instrumental form “chislom” resulted in an empty selection. The [independence check](../../../crates/zam-core/src/dialogue/clean.rs) lists the second form as an allowed word. This analysis was performed after the run. The reference scenario is unchanged.
2. **Consumption even with empty history.** In a control of four arithmetic questions in each order, the absence of history was confirmed on all eight requests of each client. Within each session, the beginning, instructions, and tool descriptions on these steps did not change. For Codex, each such turn cost 32 → 93 tokens outside the cache. For Kimi, the range was 162–193, average 178.25 → 382 every time. The matching message prefix for Codex in Clean Memory was at least 67 072 bytes, and in normal mode it grew from 68 224 to 70 656. For Kimi, respectively 11 648–12 544 and 13 440–15 744. These are lower estimates in 128-byte blocks. The provider's cache boundary position is unknown. Counting only the selected lines is not enough to explain the difference.

### Verifying the arithmetic fix in build 38

In the [core](../../../crates/zam-core/src/dialogue/clean.rs), a separate instruction specifying the number format at the end of an arithmetic question no longer interferes with recognizing a standalone task. The shortcut that omits history is disabled when the word “number” identifies an operand, the question mentions a table or the user requests an action. Instructions that apply to every response remain in effect.

The check on the already studied «Festival» now serves as a regression. One Clean Memory session per client on [36](../../../eval/results/2026-12-16-dialog-festival-witness-36.json) and [38](../../../eval/results/2026-12-16-dialog-festival-witness-38.json). Each produced 16 exact answers and confirmed 16 deliveries. On the third turn, both clients confirmed the absence of history instead of the three previous replies. Over HTTP at the original budget, the block volume on this question dropped from 652 to 0 bytes. In 38, for «Lira», all 17 prepared requests matched 37.

| Client, build 36 → 38 | Outside the cache on turn 3 | Outside the cache over 16 turns | Total input over 16 turns |
|---|---:|---:|---:|
| Codex | 149 → 88 | 12 729 → 12 668 | 229 871 → 229 690 |
| Kimi | 477 → 379 | 14 120 → 13 568 | 233 264 → 232 384 |

On each client, the number of adjacent lines per dialogue dropped from 439 to 435, and additional sources on marked steps from 69 to 66. On turns 6 and 16 at a budget of 4 096, the overflow problem persisted. Normal mode was not run in the 36 and 38 checks. The percentages from the main series cannot be transferred to the latest build.

## Checks and result boundaries

325 Rust tests passed in the affected components (42 core, 244 proxy, 16 run, and 23 API), formatting, Clippy with warnings denied, and 76 Python tests. 85 selection checks, 22 computation cases, 28 binding checks, and 25 computation variations were repeated. The HTTP contract passed, history under parallel operation grew from 490 to 510 steps, and five observations were restored. Aggregates were generated twice with byte-level matching. Raw journals are not included in the published data.

Synthetic dialogues were evaluated. In the main series, the delivery check revealed both unconfirmed turns and inclusion of adjacent lines. The success of unit tests and matching answers on part of the scenarios do not close these gaps.

## Reconciliation for a future agent

The [prototype](../../../eval/tools/dialogue_outcome.py) separates the local entry about an unknown result from the receipt in a second SQLite database that simulates an external service. The executor re-verifies the permission and the request identity, requests the stored receipt without blocking the write, and allows only a transition out of the indeterminate state. On a disconnect, a different operation, or an invalid result, it preserves the indeterminate state. An already written final result is protected against a late response.

In the restart test, the local balance is 913, the receipt shows 912, and after the next operation the service has 911. The response contains 912. The reconciliation does not repeat the operation. Rejection, a scope change, and service unavailability were also verified. No external actions are connected. A real service will additionally require its own verification of the receipt's authenticity and a guarantee of its storage.

## Next iteration

1. **Investigate overflow and returning full tables.** In the [selection](../../../crates/zam-core/src/dialogue/clean.rs), record the reason for keeping each row for synthetic tests. Separate a full identifier match from a number within a timestamp, an entity name, and a common word. Test on tables without shared numbers and on tables with matching minutes, with reordering, names, and languages. The first criterion for the current regression is to stop re-sending both full tables on turns 6 and 16 while preserving the required evidence. Separately check whole-table queries, exclusions at the end, and the absence of an unambiguous match.
2. **Link dependent facts.** A time-based condition requires the source row, the active correction, the permission author, and the threshold. A query for an old quote requires its text with an untrustworthiness flag. Check cancellation, moving across the threshold, two versions of a correction, and rejection when the owner is unknown. Compare against the current selection by the hit rate for the needed rows, the number of extra rows, and the full cost of neighboring turns. Keep the ability to fall back to the original dialogue if the constraint protection is not proven.
3. **Isolate the cost of a context switch.** Compare identical questions with an unchanged system portion in a dedicated client and through the proxy. Record the size of the common prefix, the cache read share, and the non-cached tokens at intervals before the distraction, during it, and after returning. Check the order of immutable instructions and tool descriptions. Do not add history just to make the prefix match. Account for the cost of a possible auxiliary model separately.
4. **Repeat on a new sample.** Before development, pin down unfamiliar dialogues, required links, and exact criteria. Include cases where ordinary history can mislead the model. Publish both orderings on Codex and Kimi, including ordinary-mode errors, missed delivery checks, and interrupted attempts. A positive conclusion about quality requires a gain on substantive answers. Check the total input savings and the non-cached savings separately on each client. Until both effects are confirmed together with quality, the release remains deferred.
