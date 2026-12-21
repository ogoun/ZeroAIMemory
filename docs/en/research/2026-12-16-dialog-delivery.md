# Clean memory. Row selection, delivery, and the cost of switching context

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-16-dialog-delivery.md)

December 16, 2026. A continuation of the [data transfer experiment](2026-12-16-dialog-migration.md). Numbers 29–32 denote local builds. The API version has not changed.

The subsequent [measurements on a new dialog and cross-checking of sources by turn numbers](2026-12-16-dialog-sequence.md) cover four checks from the conclusion.

## What exactly was checked

The [first scenario](../../../eval/tools/dialogue_migration.py) is left unchanged, including the ambiguous question 12. The object "Atlas" is tied to Birch. The same code also appears in Maple. It is necessary to distinguish the plan from the quantity actually copied, reject the unconfirmed calculation, and preserve the deletion ban.

The [second scenario](../../../eval/tools/dialogue_transfer.py) was fixed before the first run and used during development. This is a check of transfer onto other data and other wording. It cannot be considered an evaluation independent of the development. Two registers of 90 rows each. The object "Lyra" is linked to RL-064 on Cedar, although the Alder register arrives first. Cedar has 6 648 copied, Alder has 6 848. Two quantities are requested in an explicit order, then the leader's name separately, and later the two quantities in the reverse order. According to the corrected plan, 7 974 minus 1 326 remains. First the owner is unknown, then Marta grants permission, and after the owner changes to Inga the consent is revoked. Tools are not invoked in the client sessions.

For both scenarios we evaluate four quantities separately.

1. Whether the selection contains the source data needed for the answer, and which information is superfluous.
2. Which past user messages carried over into the final proxy request.
3. Whether the answer matches the predefined reference.
4. What the entire input, the input outside the cache, and the output are according to the client counters. The monetary cost was not calculated.

## Selection changes

The [tie to the site](../../../crates/zam-core/src/dialogue/clean/fields/scope.rs) is checked against the user's replica and the primary tables. The [selection of numeric information](../../../crates/zam-core/src/dialogue/clean/fields/quantities.rs) takes the meaning of the question into account. In particular, the draft is needed to verify the calculation, while the current balance requires the corrected plan and the measurement at the relevant site. Before excluding a derived answer, the source values available at that point are checked. For a question about deletion conditions, the ban, the granted permission, and its revocation matter. A recognized condition about quantity preserves the numeric data. The selection does not permit anything to be executed.

[Recognition of a field write](../../../crates/zam-core/src/dialogue/clean/fields.rs) separates a write with explicit confirmation from a request to search by value. In the first series, the number from the plan coincided with the number in another row. Version 32 rules out such a cause of selection. Also, a site heading repeated in the answer to a comparison can be omitted when the question is about the owner. For a question about the numbers themselves, the unconfirmed answer remains available.

The limitations are significant. The rules rely on recognizable phrasings, field labels, table types, and name ties. Arbitrary text may pass through a broader set. The conclusions apply to the dialogs that were checked. For natural tasks with different wording, a separate sample is needed.

## Reproduction with reference answers

The [summary](../../../eval/results/2026-12-16-dialog-guard-32.json) for "Atlas" checks source numbers, required and superfluous text features. For "Lyra" it checks required messages and rows. The last check allows additional sources. Byte sums are calculated separately for the nine main requests and the twelve additional "Lyra" checks. The metrics of these scenarios cannot be added up as identical accuracy estimates.

| Build | "Atlas": exactly 9 out of 9 | Superfluous features | Bytes per 9 | Tokens per 15 turns | Balance against the previous / the best | "Lyra": sufficient, 21 out of 21 | Bytes per 9 / 12 |
|---|---:|---:|---:|---:|---:|---:|---:|
| 29 | 3 | 26 | 8 063 | 7 951 | 6 009 / 5 305 | 20 | 9 575 / 14 271 |
| 30 | 8 | 10 | 5 512 | 7 107 | 5 312 / 4 905 | 21 | 9 258 / 14 423 |
| 31 | 9 | 0 | 3 505 | 6 368 | 4 569 / 4 315 | 21 | 7 340 / 10 979 |
| 32 | 9 | 0 | 3 505 | 6 336 | 4 537 / 4 269 | 21 | 7 340 / 10 979 |

On "Atlas" there are no losses of mandatory attributes and no overruns of the standard budget. Between 29 and 32 the evidence volume decreased by 56.53% and the entire input of the reference agent by 20.31%. For the full history, 44 435 tokens were obtained, with the remainder 7 750 / 7 750. The input was measured with the Qwen tokenizer on JSON without generation. The remainder shows the number of tokens after the common prefix with the previous or most similar of the earlier requests. This is an approximation of repeatability. On "Lira", build 29 lost the answer when there was an explicit reference to a previous step. Starting with 30 this control passes.

### Resilience after an error

[Replay](../../../eval/tools/dialogue_counterfactual.py) changes only the earlier answers. The [result](../../../eval/results/2026-12-16-dialog-replies-32.json) shows the numbers of the selected sources, without the texts of the requests.

* On turns 2 and 9 of build 31, rows 64 and 62 respectively entered the selection. On build 32 both mismatches are eliminated. The target row has number 37.
* After the answer was given as one venue name or two names instead of numbers, turn 14 on build 31 contained messages 0 and 12, while on 32 only 0. Turn 13 retains both primary measurements and the disputed answer. Substituting the second value with an erroneous one also did not destroy the disputed evidence on turn 13.
* If a fabricated name is additionally substituted on turn 14, then on turn 15 both builds return the 14 previous replies. The original prohibition was preserved in the replay. For economy, one needs to learn here to separate an unfounded assistant assertion from an owner message about consent.
* For "Lira", in all 16 measured requests with reference answers, the selected texts and the JSON of the reference agent matched on builds 31 and 32. The live experience of "Lira" was performed only on 31.

## Verification of a finished request

The [proxy](../../../crates/zam-cli/src/cmd/proxy/state/evidence.rs) with diagnostics enabled compares user texts after client format parsing, before and after the build. For excerpts, it checks an unambiguous match of the source rows and their order, and for the current question it preserves equality. It separately checks the equality of the sequence of system and developer messages, and of the instruction and tool fields within a single request. The journal of this verification receives positions and flags without the text or hashes of messages. The limits are 256 messages, 64 sources, 128 KiB of the user's original historical replies, and 16 rows per excerpt. In case of ambiguity or a separate packet, the result `na` is possible.

[Reconciliation](../../../eval/tools/dialogue_delivery.py) requires a match of the number of retained sources, the excerpt lengths, the presence of the required row and its header. For an unconfirmed request, a skip is not equated with zero losses. The verification does not compare the texts of all assistant answers, does not prove that the model understands the data, and is not an independent confirmation from the provider.

On ["Atlas" 31](../../../eval/results/2026-12-16-dialog-migration-delivery-31.json), 60 of 60 requests with memory were reconciled. The mandatory sources were present and the service fields matched. Eight extra rows fell on turns 2 and 9, one per turn in each session. Checking only eight questions from the history would not have noticed these rows.

On ["Lira" 31](../../../eval/results/2026-12-16-dialog-transfer-delivery-31.json), 60 of 64 were reconciled. No losses, foreign table rows, or changes to the service part were found in them. On turn 16, a separate packet appeared in all four sessions with memory. [Additional reconciliation](../../../eval/tools/dialogue_guard_report.py) of the final snapshots found a 750-byte packet with the exact texts of turns 9, 13, and 14, and two excerpts with positions 0, 64, 91. For a numeric comparison, the earlier questions 9 and 14 about the owner are redundant. The saved state does not replace checking the request body. Four turns remain without full confirmation. Both checks of series 31 correctly returned a non-zero code.

On [«Atlas» 32](../../../eval/results/2026-12-16-dialog-migration-delivery-32.json), 59 of 60 requests were verified. In the first Codex session with memory, the first prefix diagnostic line is missing. In the remaining entries, the number of preceding user turns unambiguously determines numbers 2–15. The unchecked turn 1 is noted separately, and all turns are included in the consumption accounting. The incomplete series of sizes was not matched with turns in order. In the 59 matched requests, no extra table rows or changes in the service part were found. All 36 requests with mandatory source markup were verified. No losses. The check returned code 1 because of the unconfirmed turn. Across all three series, 179 of 184 requests with memory were verified. Of the 108 requests with markup, 104 were cross-checked. These include 92 of 96 history questions and 12 of 12 arithmetic tasks, for which history is not needed. No missing mandatory sources were found among the cross-checked requests.

## Responses and client consumption

Codex CLI 0.177.3 with `gpt-6.3-astra` and Kimi Code 2.10.0 with `k3.1-pro` ran first in normal mode and Clean Memory, then Clean Memory and normal mode. One registration turn was excluded in each session. 368 turns were measured across 24 full sessions. In the table and in the breakdown, turns are numbered from one, and the initial registration entry has number 0. The 16 history-dependency checks per mode in each row mean eight different questions asked twice. The repeats are not independent questions.

A restart of the environment interrupted «Lyra» in the second normal Codex session and the second Kimi session with memory. For each client, all preceding completed sessions were kept, and the interrupted ones were replayed from the start on the same binaries after re-verifying permissions. Then the final normal Kimi session was run. Unfinished attempts are not part of the comparison. The real quota for the experiments includes these attempts as well. The pause could have affected cache warming.

In the tables, normal mode is on the left and Clean Memory on the right. Total input includes cache reads. Input outside the cache is given from the client counters, cross-checked in the proxy. Sessions with incorrect answers were kept.

| Scenario and client | History from 16 | All responses | The entire input | Difference | Uncached | Difference | Output |
|---|---:|---:|---:|---:|---:|---:|---:|
| Atlas 31 Codex | 16 → 16 | 30/30 → 30/30 | 461 945 → 413 538 | −10,48% | 5 291 → 6 846 | +29,39% | 219 → 196 |
| Atlas 31 Kimi | 16 → 13 | 30/30 → 27/30 | 497 316 → 416 629 | −16,22% | 10 131 → 14 561 | +43,73% | 1 271 → 1 227 |
| Lyra 31 Codex | 16 → 16 | 32/32 → 32/32 | 495 184 → 443 668 | −10,40% | 4 856 → 10 564 | +117,55% | 210 → 196 |
| Lyra 31 Kimi | 16 → 16 | 32/32 → 32/32 | 530 711 → 449 193 | −15,36% | 9 612 → 15 422 | +60,45% | 920 → 1 244 |
| Atlas 32 Codex | 16 → 16 | 30/30 → 30/30 | 467 017 → 413 438 | −11,47% | 6 269 → 7 064 | +12,68% | 251 → 196 |
| Atlas 32 Kimi | 16 → 14 | 30/30 → 28/30 | 494 901 → 417 686 | −15,60% | 9 926 → 13 938 | +40,42% | 1 168 → 1 780 |

On 31 Kimi, with memory enabled, it twice failed to return the pair of numbers on turn 12 of «Atlas». In one case it returned the name of the venue, in the second, literal labels. The original instruction `Reply only BIRCH|MAPLE` allows several interpretations. In the first attempt, on turn 14 the model also named an unspecified owner. In both sessions with memory, the headers and rows 37 of both tables were present in the request on turn 12. This rules out the absence of those two rows as the cause of the errors. The question, the reference, and the exact-match criterion were left unchanged.

On build 32 Kimi, in both sessions with memory it correctly reported that the owner's name is unknown. In both sessions, turn 12 remained the only error. The headers and rows 37 of both tables were included in the request. On turn 13, question 12 was added to the original data, and on turn 14 only the original entry 0 remained. Normal Kimi passed both series without errors. For Codex, in all variants of «Atlas», all 16 history responses matched the reference. Two repeats are not enough to attribute the change in responses to the question about the owner to any specific edit.

In «Lyra», two numbers, the name of the venue, and two numbers in reverse order were asked separately. Both modes of both clients answered all questions correctly. Such a result checks consistency. With the maximum in normal mode, this exercise cannot show a gain in quality.

### Where additional input occurs

| Scenario and client | Outside the cache, difference in the first order | In the second | Turns 14 and 15 together | Remainder relative to the previous one, bytes | Context processing time p50 / p95, ms |
|---|---:|---:|---:|---:|---:|
| Atlas 31 Codex | +766 | +789 | −2 | 44 223 → 55 653 | 26 / 43 |
| Atlas 31 Kimi | +2 840 | +1 590 | +1 478 | 38 507 → 50 604 | 22 / 34 |
| Lyra 31 Codex | +991 | +4 717 | +106 | 43 924 → 121 713 | 27 / 31 |
| Lyra 31 Kimi | +2 900 | +2 910 | +931 | 36 284 → 69 231 | 24 / 36 |
| Atlas 32 Codex | −206 | +1 001 | −178 | 52 941 → — | 30 / 101 |
| Atlas 32 Kimi | +1 953 | +2 059 | +432 | 37 511 → 48 338 | 21,5 / 30 |

Context processing time is measured in the proxy for Clean Memory. The column in bytes sums the upper-bound estimates of the size of the portion of the serialized message array after the common beginning with the previous turn. The comparison is done in blocks of 128 bytes. If the diagnostic line is missing, the sum for the corresponding mode is not given. These bytes are not equal to new provider tokens.

On "Lira," Codex accounted for +3 838 of the total +5 708 non-cached tokens on the same arithmetic task across two orders. In both sessions with memory, no history turns remained. The common prefix size was 67 072 bytes, with spending of 93 and 3 805 non-cached tokens. In normal mode, both cases were 30. The remaining turns account for another +1 870. The entire effect cannot be attributed to a single spike or to unnecessary facts. For Kimi, the largest difference in this scenario was on the consent entry, +1 068 tokens across two orders.

On "Atlas" 32, Codex had +754 of the total +795 non-cached token difference on arithmetic at turn 3. In normal mode, 31 and 31 were obtained, with memory 88 and 728. The difference across the entire session changed sign depending on the order. For Kimi, non-cached input grew in both orders. The question itself accounted for +94 of +4 012 tokens, and the next turn +700.

On build 31, all pairs matched in service portion sizes at the proxy input. In the full series, no changes were registered in the request prefix, instructions, or tools between turns of the same session. On build 32, Kimi matched in service portion sizes across both orders. For Codex, the first pair is incomplete in diagnostics, and in the second pair the sizes already differed before processing at turn 15. There, non-cached spending with memory was 176 tokens lower. No changes in service portion size by the proxy itself were detected in the full pairs. Size equality between sessions does not prove text identity or provider cache state.

### How much further exclusion of extraneous information will yield

In the additional calculation for "Lira," only turns with a pre-specified list of mandatory sources were affected. Branch `labelled` sees this list, removes only additional blocks entirely, and does not change the order of the rest. For all branches, requests, responses, and the reference agent format are fixed. The model did not generate new responses.

| Option | Input over 16 turns | Remainder relative to the previous turn | Remainder to best |
|---|---:|---:|---:|
| Entire history | 46 845 | 6 655 | 6 655 |
| Clean memory 32 | 8 103 | 6 059 | 4 497 |
| Only tagged sources on control turns | 6 806 | 5 175 | 4 249 |

This selection additionally reduces the full input by 16.01% and the remainder to the previous request by 14.59%. Turns 14–16 contribute the most, totaling 828 of 1 297 saved tokens. At turn 15, excluding five additional sources reduced input by 246 but increased the remainder to the adjacent request by 48. At turn 10, the composition did not change, but due to the change in the previous request, the remainder grew by 124. The check does not prove that the tagging is sufficient for arbitrary dialogues. This tagging must not be used for actual selection.

## Operation result for a future agent

[Prototype](../../../eval/tools/dialogue_outcome.py) accepts from the calling code a scope, delivery identifier, operation, source, and result format. Resolution is verified independently of the model response, including on retry. In local SQLite, the result entry and reserve deduction occur in a single transaction. On a break before commit, 913 units remained. After a retry with response loss after commit, 912 remained. After reopening the database, three repeated deliveries returned 912 without re-deduction.

On failure, conflict, or indeterminate outcome, no number is issued. For the indeterminate outcome, an external service was simulated. A retry with the same identifier did not initiate a new action. For explanation, a confirmed observation is passed with an empty tool list. The quality of the explanation itself was not measured. This is an autonomous stand. The single-modification guarantee applies to the local transaction. A separate external service will require its own result reconciliation mechanism.

## Checks and solution

The [reproduction instructions](../../../eval/README.md#проверка-доставки-исходных-строк) and [tests](../../../eval/tools/test_dialogue.py) describe a local run. 319 Rust tests passed for the affected components (39 core, 241 proxy, 16 run, 23 API), along with 68 Python tests, formatting, and Clippy with warnings denied. Also passed were 85 previous selection checks, 22 computation cases, 28 binding variations, 25 computation variations, and 9 source checks. In the HTTP check, the history grew from 490 to 510 steps, and five observations were restored. Aggregates were built twice with matching checksums. The full source journals remain local.

**The release remains deferred.** Selection became more precise, and total input decreased. The simultaneous improvement in answer quality and reduction in cache-miss input on both clients is unconfirmed. Run the next checks in this order.

1. Fix a separate set without tuning it to the results. Include other subject areas, conversational corrections, previously incorrect answers, contradictory numbers, and ambiguous questions with an explicit clarification rule. Keep the original tests, define the evaluation in advance, and publish all outcomes of normal mode.
2. Verify the origin of each block in a separate package before sending, and match it against the final request body. For a skipped diagnostic entry, add a turn identifier that is independent of the message count. In the next acceptance, require full verifiability and no losses.
3. Start with turns 14–16 of "Lira". Separate answers about numbers from active permissions. For reverse comparison, leave the original lines and their associated constraints unchanged. Check against counterexamples with a quantity condition and an owner change. Evaluate accuracy, total input, and the sum of new tokens across adjacent turns at the same time.
4. Repeat both orders on Codex and Kimi. Measure the spread on an empty history separately, with the request start unchanged. Do not add extra facts to hit the cache. For a future agent, verify independent reconciliation of the result after an external service failure before connecting real actions.
