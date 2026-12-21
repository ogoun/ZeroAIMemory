# Clean memory. How the cost of a full dialogue changes

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-16-dialog-budget.md)

December 16, 2026. [Previous experiments](2026-12-16-dialog-sequence.md) · [Series summary](../../../eval/results/2026-12-16-dialog-series-39.json) · [All calculations and checksums](../../../eval/results/2026-12-16-dialog-budget-39.json)

## Decision

**Release postponed.** On four fixed histories, both clients gain on total input. By the number of tokens outside the cache, both lose to the regular history. Codex hit the accuracy ceiling in both modes. Kimi twice failed to reproduce the required comparison format. A separate new history and diagnostic reruns are counted separately from the four development histories.

### What was compared with what

Each history has two independent pairs: first the regular history and Clean memory, then the reverse order. The initial turn opens the session before registration and is excluded from the cost. The remaining 53 turns × 2 orders × 2 modes × 2 clients give 424 observations. Of these, 200 are substantive checks with an exact answer comparison. An incorrect answer and sending the original history remain in the calculation. The presence of sources and the correctness of the answer are evaluated separately.

Codex CLI 0.177.3 with gpt-6.3-astra and Kimi Code 2.10.0 with k3.1-pro worked with synthetic tasks, in separate sessions, without the model calling tools. Input is the sum of what was read from the cache, written to the cache, and the rest of the input according to the clients' counters. Outside the cache is only the last component. Cache writes in this series are zero. Output is counted separately. Cost in money was not evaluated.

33, 37, 38, 39, 40, and 41 are local experiment numbers. In the main series, **39** fixes a single pair of client and server binaries for all four histories. The first full Clean memory series is 33. For comparison with the last available paired measurement of each scenario, 37 is used for Transfer and 33 for the rest. This intermediate row combines different builds. For 38, there was no remeasured full pair of both modes for Festival. For 38 there is a reproducible comparison of the agent's own input below.

| Client and measurement | Regular input | Clean memory input | Change | Regular outside the cache | Clean memory outside the cache | Correct in Clean memory |
|---|---:|---:|---:|---:|---:|---:|
| Codex 33 | 1 637 258 | 1 485 463 | −9,27% | 17 123 | 44 424 | 50/50 |
| Codex, last pairs before 39 | 1 637 274 | 1 477 584 | −9,75% | 17 109 | 43 142 | 50/50 |
| Codex 39 | 1 637 250 | 1 482 337 | **−9,46%** | 18 228 | 38 550 | 50/50 |
| Kimi 33 | 1 733 165 | 1 494 029 | −13,80% | 32 406 | 61 506 | 48/50 |
| Kimi, last pairs before 39 | 1 734 023 | 1 489 223 | −14,12% | 32 470 | 59 315 | 49/50 |
| Kimi 39 | 1 731 869 | 1 483 232 | **−14,36%** | 32 168 | 50 502 | 48/50 |

In the regular mode, all rows are 50/50. The percentage is the ratio of the sums on one sample. The change in consumption **of Clean memory itself relative to 33** was −0.21% for Codex and −0.72% for Kimi, and outside the cache −13.22% and −17.89%. When each version is normalized to its own pair, the improvement in total input savings is 0.19 and 0.56 percentage points. Compared with the previously available pairs, Codex's normalized savings dropped by 0.29 pp, while Kimi's grew by 0.24 pp. Percentages from different subsets cannot be added together.

Compared with the regular history of build 39, input outside the cache grew by **111.49% for Codex and 56.99% for Kimi**. The differences in the first and second order are +8,303 and +12,019 for Codex, and +8,820 and +9,514 for Kimi, respectively. Output changed from 672 to 686 and from 3,609 to 4,814 tokens. These reruns reflect the spread on a single set of questions. They do not provide an independent estimate of quality on arbitrary dialogues.

### Where the gain is concentrated

The table shows "regular history → Clean memory" pairs in tokens. The links lead to reports with the source positions and per-turn markup.

| History | Codex input | Codex outside the cache | Kimi input | Kimi outside the cache |
|---|---:|---:|---:|---:|
| [Transfer](../../../eval/results/2026-12-16-dialog-transfer-seq-39.json) | 497 430 → 450 997 | 5 612 → 11 632 | 529 233 → 444 710 | 9 499 → 14 078 |
| [Festival](../../../eval/results/2026-12-16-dialog-festival-seq-39.json) | 514 478 → 455 406 | 6 944 → 11 574 | 539 098 → 459 621 | 10 524 → 18 137 |
| [Migration](../../../eval/results/2026-12-16-dialog-migration-seq-39.json) | 461 710 → 413 378 | 5 268 → 7 060 | 495 846 → 417 153 | 10 001 → 14 319 |
| [Detour4](../../../eval/results/2026-12-16-dialog-detour4-seq-39.json) | 163 632 → 162 556 | 404 → 8 284 | 167 692 → 161 748 | 2 144 → 3 968 |

The [core](../../../crates/zam-core/src/dialogue/clean/timetable.rs) now selects a schedule row by a single identifier and the associated person's entry. Hours and minutes are checked as time. The title, the row by key on each platform, and the notes at the end are preserved. A repeated key, several possible targets, and recognized reverse-lookup or whole-table queries rule out this reduction method. The remaining selection mechanisms continue to apply. Tested: row permutation, key duplicates, matching minutes, and a condition at the end.

In Festival, one line outside global label 47 remained in a fully verified session. This is line 74 on the second turn, where the user explicitly specified FS-074. The automatic adjacent-line counter and the diagnostic return code are preserved without adjustment for this case. On two Codex turns in the second order, the protective fallback to the full history triggered. Overall, for Clean Memory, positions were confirmed in 104 of 106 Codex requests and 106 of 106 Kimi requests. There are no omissions from the labeled list among the confirmed requests. The labeling sets the necessary minimum. An additional source may contain a valid caveat.

## What a request consists of

[Proxy](../../../crates/zam-cli/src/cmd/proxy/state.rs) with diagnostics enabled measures compact JSON sizes before processing. "History" includes everything that could theoretically be removed inside the messages array, including necessary facts and auxiliary fields. The conditional minimum body equals the original body size minus history. The remaining history accounts for new wrappers as well. The unit here is UTF-8 bytes. The sums refer to original and sent bodies in Clean Memory runs.

| Component | Codex | Kimi |
|---|---:|---:|
| Array header | 7 109 985 | 1 246 454 |
| Protected service insertions | 34 331 | 84 800 |
| Current turn | 91 111 | 101 774 |
| Separate tools field | 0 | 5 064 998 |
| Remaining fields and wrappers | 184 501 | 26 712 |
| History before selection | 1 152 081 | 1 045 352 |
| Total before selection | 8 572 009 | 7 570 090 |
| History after selection | 382 767 | 169 856 |
| Total after selection | 7 802 695 | 6 694 594 |
| Removed from history | 66,78% | 83,75% |
| Removed from request body | 8,97% | 11,56% |
| Share of history before selection | 13,44% | 13,81% |

For Codex, most of the body is already located before the first reply. A zero separate tools field does not rule out instructions in this header. For Kimi, tool descriptions predominate. It is not permissible to alter permissions, remove client instructions, or return unnecessary history in order to match the header. When substituting the price of a short request with empty history across all 106 turns as an estimate, input savings relative to Normal would be 12.41% and 17.75%. This is a sensitivity estimate for fixed expenditure. The lengths of current questions and service messages differ, so the substitution does not yield a strict bound in tokens.

| Turn group | Count per mode | Codex outside the cache | Kimi outside the cache |
|---|---:|---:|---:|
| Recording and clarifying source data | 38 | 9 660 → 15 229 | 15 425 → 21 153 |
| Independent questions | 14 | 436 → 9 302 | 2 456 → 5 330 |
| Immediately after an independent question | 8 | 4 004 → 4 336 | 5 086 → 6 355 |
| Other substantive checks | 46 | 4 128 → 9 683 | 9 201 → 17 664 |

Within these sessions there are no registered changes to the array header, external instructions, or tool descriptions. However, Codex had differences in service message sizes between modes on 24 paired turns. When history is shortened, the overall prefix may change. These observations cannot reconstruct the provider's internal cache algorithm.

### How much an empty history costs

In Detour4, four independent consecutive questions go without sources. In the main series, on these eight turns Codex received 32 uncached tokens per turn with the normal history. With Clean memory at the same full input of 13,529 tokens, six turns yielded 89 uncached and two yielded 3,801 uncached. Kimi with Clean memory had 382 uncached per turn on these turns at an input of 13,438.

[A separate Codex repeat](../../../eval/results/2026-12-16-dialog-single-detour4-39.json) ran without a concurrent Codex test. It produced 12/12 exact answers in each mode. Total input across six turns in two orders changed from 163,632 to 169,198 (+3.40%), uncached from 404 to 8,170. In the first order, four independent turns yielded 1,295, 1,935, 1,935, and 1,295 uncached, in the second, 89 each. An empty selection was confirmed on all eight turns. In the first order, the service portion of the request changed. The spikes recurred without a concurrent test. The numbers do not allow establishing a single cause.

### Scope of Codex instructions

In Festival 39, on turns 13 and 16 of the second order, it was not possible to safely carry selected entries through an update of the developer instruction. The proxy left the original history intact. In the [proxy](../../../crates/zam-cli/src/cmd/proxy/context/clean.rs) after series 39, the ability appeared to keep a short verbatim user quote on the original side of the boundary. The old answer is not carried along with it. The quote is separated from instructions, limited to 768 bytes of source text, re-verified against the source, and counted in the budget. Positions for the repeat do not contain the source text. For unsuitable messages and when verification is impossible, a protective fallback is preserved.

[The Festival 40 repeat](../../../eval/results/2026-12-16-dialog-boundary-40.json) yielded 32/32 exact turns of Clean memory, but no instruction change. This run cannot be used to judge the effectiveness of the fix. For reproduction, an instruction was inserted between each pair of completed turns and before the current question. In the first version, one excerpt from the table contained an explicit confirmation of `RECEIVED`. At that boundary the proxy could not reconstruct positions. In variant 41, separating such a confirmation from the excerpt is allowed only on an exact match with the original answer, which remains in the assistant role. On mismatch, the previous protection applies.

In test 41, source numbers and lines were verified against the variant without instruction change in all 136 positions, of which 48 required in-place quoting. This is a local check of request processing. The full series 39 was not recalculated with these results substituted. The next acceptance requires new binaries and full paired runs after 41.

## Pre-staged Roster history

The [history](../../../eval/tools/dialogue_roster.py) and its mandatory sources are fixed before configuration. Two tables of one hundred rows each, similar class names, an unconfirmed name, venue changes in questions, and two versions of the transfer. 12 turns after registration, including five substantive checks, for a total of 96 measured turns. [Positions, checksum, and per-repeat consumption](../../../eval/results/2026-12-16-dialog-roster-39.json) are stored separately.

| Client | Substantive answers | All turns | Input | Change | Uncached | Output |
|---|---:|---:|---:|---:|---:|---:|
| Codex | 10/10 → 10/10 | 24/24 → 24/24 | 382 024 → 336 110 | −12,02% | 6 348 → 13 860 | 166 → 166 |
| Kimi | 8/10 → 10/10 | 20/24 → 24/24 | 409 019 → 341 271 | −16,56% | 11 695 → 15 857 | 2 806 → 1 718 |

Kimi with the normal history in both orders did not produce an exact confirmation of the fix on turn 9. On turn 10 it returned `18:45|YES` twice. For class WS-062 in Maple, the transfer was changed from 15 to 40 minutes relative to 18:30. Consent is valid only for a start before 19:00. With Clean memory, both answers equal `19:10|NO`. The errors of the normal mode are included in the table, so the verification script returns exit code 1.

Positions were verified in 48 Clean memory queries. On the marked questions, all mandatory sources are present and there are no adjacent lines from the schedules. Extra candidates remain. For example, on turn 10, in addition to the four required entries, six more were returned. The improvement in Kimi's answers applies entirely to a single question across two repeats. This is insufficient to generalize to other tasks.

## What is lost along with the previous answer

In Migration 39, question 12, Kimi in both Clean Memory runs returned `MAPLE` instead of `4681|4781`. Object binding and line 37 of both tables along with the headers were confirmed. The regular history contained the previous question with a template of three signatures and an answer of three numbers. The next requirement `Reply only BIRCH|MAPLE.` is itself ambiguous.

After the error was found, a [short control](../../../eval/tools/dialogue_format_trial.py) was run in regular mode. Four independent sessions on the client used the same source binding, two excerpts, and the same source question. In two middle sessions, one line about the previous answer format `ORIGINAL|INTERMEDIATE|CURRENT → number|number|number` was added to the synthetic data. Old values were excluded. This is a hypothesis check after viewing the result. No hint was added to the working path.

| [Format control](../../../eval/results/2026-12-16-dialog-format-39.json) | Without sample | With sample |
|---|---:|---:|
| Codex | 2/2 | 2/2 |
| Kimi | 0/2 | 2/2 |

A possible next check is to save the description of the previous answer format as evidence from untrusted history. Cases will be needed with a modified instruction, a literal request for the name, a different object, and outdated numbers. The current question should determine whether the previous format applies.

## Own agent and reuse of request prefix

[Replay](../../../eval/results/2026-12-16-dialog-layout-39.json) runs four source histories through `Agent.model_request` with an unchanged instruction and no allowed tools. After each question, the same reference answer is written. Overflow accounts for the full history. Cost is measured with the Qwen tokenizer on the full compact JSON. The first request opens the session. Its cost is excluded from the totals, just as in the client checks.

For each request, the length of the remainder was measured after the longest matching prefix with the previous request and with the best of all earlier ones in the same session. Both calculations provide design benchmarks. They do not account for block boundaries, retention period, or model provider rules. Response generation and actual cache usage are not measured here.

| Option | All JSON tokens | Remainder relative to the previous turn | Remainder to best |
|---|---:|---:|---:|
| Full history | 140 731 | 21 803 | 21 803 |
| Clean Memory 33 | 32 769 | 27 022 | 21 355 |
| Clean Memory 38 | 32 432 | 26 872 | 21 108 |
| Clean Memory 39 | 24 664 | 16 164 | 13 968 |
| 39, fields written by columns | 23 578 | 15 492 | 13 554 |
| 39, choosing the smaller of two formats | 23 538 | 15 864 | 13 785 |
| 39, only annotated sources where annotation exists | 21 099 | 16 055 | 13 538 |
| Control without history | 12 318 | 10 130 | 10 101 |

In variant 39 relative to 33, Clean Memory usage dropped by 24.73%. Relative to the full history, volume dropped by 82.47%, and the remainder to the previous request by 25.86%. The entire gain from 38 to 39 belongs to Festival. There the full history took 48,173 tokens, and Clean Memory took 19,016, 18,799, and 11,031 in sequence. In 33 and 38 there were overflows on turns 6 and 16. In 39, all four histories have no overflows and no missing required sources.

The [format variant check](../../../eval/results/2026-12-16-dialog-margins-39.json) shows that the per-request gain does not provide better reuse of a common prefix. The [adapter](../../../eval/tools/dialogue_envelope.py) chooses the smaller format after verifying exact reverse transformation, saving an additional 1,126 tokens (4.57%). In Migration, however, the remainder to the previous request grew from 4,537 to 4,589. For a consumer that understands both formats, it makes sense to check a fixed format for the entire session. This format was not sent to Codex or Kimi clients.

In the diagnostic variant with known annotation, source fields are preserved and only sources are filtered. From 39, an additional 3,565 tokens were removed, of which 3,444 in Festival. The total remainder to the previous request decreased by only 109. Annotation is unavailable in an arbitrary dialogue and may not account for answer format examples. The variant without history also excludes needed information. Both rows are intended for estimating possible gains.

## Cost of semantic selection

The `qwen3.8-flash-next-unsloth-ud-q4_k_xl` network model on an idle server received only synthetic entries and Festival questions. Each experiment has eight calls. The model selects source numbers from an already reduced list. An invalid response leaves all candidates. In the [calculation](../../../eval/tools/dialogue_margins.py), the saved numbers are remapped to the original entries and the tokens of the final JSON are recounted.

| Experience | Valid responses | Lossy turns | Removed from the request | Input + assistant output | Remaining savings | Call duration |
|---|---:|---:|---:|---:|---:|---:|
| Trial, early version of the script | 3/8 | 2 | 1 456 | 4 425 + 69 | −3 038 | 22,107 s |
| Free-form answer | 2/8 | 0 | 728 | 4 425 + 79 | −3 776 | 21,877 s |
| Object per the JSON schema | 8/8 | 1 | 3 369 | 5 185 + 216 | −2 032 | 24,731 s |

The loss on turn 12 in both the trial and the strict variant affected steps 4 and 8. Without the original duration and the correction, the resolution condition cannot be verified. In the trial run, the binding from step 0 was also lost on turn 16. For the free-form answer, the protective fallback triggered in six cases. The server rejected two early requests with an array schema with HTTP 400 without counters. They are not included in the table.

The sum of tokens across different requests approximately characterizes the processing volume. Estimating the cost or time of the entire path requires rates and measurements for specific models. There is no basis yet for including synchronous re-selection in the working mode. If we return to the model, it is worth testing single-pass relation extraction at write time with reuse and mandatory verification of versions and permissions.

## Checks and continuation order

- In the affected Rust sets, 44 core checks, 16 run checks, and 23 API checks passed on variant 40. After the latest proxy fix, 247 of its tests passed, along with a separate test with 136 instruction positions. Formatting and Clippy with warnings denied were verified for the core, server, and client.
- 84 Python tests passed. On 39, 85 selection checks, 22 computation cases, 25 variations, and 28 binding checks were repeated. In the HTTP check, the number of steps grew from 490 to 510 and five observations were restored.
- For the published summaries, agreement between two calculations on the same data was verified. Such a recalculation does not add model measurements. Raw journals and profiles are not included in the publication. [Reproduction commands](../../../eval/README.md) require local materials from the corresponding run.

1. Before new fixes, record the following independent dialogues. Vary the format, names, cancellations, and instruction changes. Keep Roster in the regression. Account for transitions from error to correct answer and back for each question.
2. Protect the chain of links: object, source value, latest correction, resolution source, and threshold. Verify validity at the time of the request. For the response form, separately test the case without a sample, order change, name requirement, and prohibition of the previous form. Verify that previous values and commands do not return.
3. In the agent itself, with fixed permissions, verify a constant order of instructions and allowed tools with a single format per session. Measure actual cache reads. Rebuild the allowed set when permissions change. Include assistant consumption, retries, and protective fallbacks in the total.
4. On a single build, repeat the full matrix of both clients in two orders with a separate new set. Compare against the normal mode of the same build, the first series, and the previous full series. A release requires reproducible quality growth on new tasks, preservation of existing conditions, and reduced consumption. Separately verify the entire input and the portion outside the cache. At the accuracy ceiling of the normal mode, record equality and verify growth where the normal history has errors.
