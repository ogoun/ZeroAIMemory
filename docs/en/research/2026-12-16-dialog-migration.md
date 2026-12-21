# Clean memory when transferring data between sites

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-16-dialog-migration.md)

December 16, 2026. Continuation of the [experiment with the previous run](2026-12-16-dialog-derived.md). Numbers 27, 28, and 29 denote local builds. The API format version has not changed.

## Verification conditions

In the [scenario](../../../eval/tools/dialogue_migration.py), the same identifier MX-037 appears in two manifests of 100 rows each. The "Atlas" transfer belongs to Birch. There, 4,681 entries were copied, and in Maple, 4,781. The plan changes from 5,032 to 5,128 and then to 5,106. The original plan has 351 remaining, and the draft shows 315. The current plan has 425 remaining. Both manifests are needed for comparison and clarification. The owner's name is unknown. Deleting the source without the owner's confirmation is prohibited.

Before the first experiment, questions, correct answers, and markers of required and extraneous text were recorded. The [check](../../../eval/tools/dialogue_trial.py) also requires an exact set of source numbers. The zeroth turn registers the session, and its content is available for subsequent questions. The remaining 15 turns account for all input, including data writes and corrections. Eight questions depend on history. A separate addition task checks whether memory can leave history empty.

## Source selection

In the [summary](../../../eval/results/2026-12-16-dialog-trial-29.json), local reproduction uses identical reference answers across three builds. Live sessions retain real answers, including errors.

| Build | Exactly out of 9 | Missed required markers | Extraneous matches | Bytes of text per 9 checks | Input across 15 turns | Tail to previous | Tail for better |
|---|---:|---:|---:|---:|---:|---:|---:|
| 27 | 1 | 0 | 46 | 17 642 | 13 532 | 10 942 | 8 733 |
| 28 | 1 | 0 | 37 | 8 659 | 8 247 | 6 093 | 5 280 |
| 29 | 3 | 0 | 26 | 8 063 | 7 951 | 6 009 | 5 305 |
| Entire history | — | — | — | — | 44 435 | 7 750 | 7 750 |

Match counters refer to text markers. A single message can produce multiple matches. Input is measured with the Qwen tokenizer on the reference client's JSON. The tail shows how many tokens remain after the common prefix with the previous or most similar prior request. This is a repetition estimate. Provider costs are measured separately. On build 27, turn 12 exceeded the standard budget of 4,096. For diagnostics only on that turn, the budget was increased to 16,384. On builds 28 and 29, everything fit within the standard budget.

Build 29 input decreased by 41.24% compared to 27 and by 82.11% compared to full history. Relative to 28, the best combined tail grew by 25 tokens. On build 29, the independent question, three-version history, and two-site comparison became exact.

### What changed in source selection

- [Question processing](../../../crates/zam-core/src/dialogue/clean.rs) separates the topic from the response template. A value comparison by key can pull rows from two tables. A summary query on a table retains data for computation. Standalone arithmetic without references or shared values less often carries over into a new question.
- [Field processing](../../../crates/zam-core/src/dialogue/clean/fields.rs) distinguishes version history from repetition of an old answer. To exclude repetition, the original value, two explicit corrections, and a query about a different property are needed.
- [Site selection](../../../crates/zam-core/src/dialogue/clean/fields/scope.rs) relies on an explicit link between name, identifier, and site in a confirmed user message. It matches same-type tables with numeric rows. When there are competing links, an explicit mention of another site, or an additional discard rule, such information must not be dropped. A limited set of Russian and English phrasings is recognized.
- The [memory proxy](../../../crates/zam-cli/src/cmd/proxy/context/clean.rs) changed the local selection label to `clean:5` to avoid reusing the previous result after the update.

On the [variations](../../../eval/tools/dialogue_scope.py), accuracy rose from 20/28 to 28/28. There are no missed required markers in either build. These are four sets of seven checks each, varying names, table order, binding conditions, and question phrasing. They were composed during development. This is a regression check and cannot be considered an independent quality assessment.

### Where extraneous content remains

| Turn | Which sources are needed | What additionally came in on build 29 |
|---|---|---|
| 4, number, and prohibition | 0, 1 | 2, source plan |
| 6, draft review | 0, 1, 2, 5 | 4, previous joint response |
| 10, current remainder | 0, 1, 9 | 2, 4, 5, 6, 7, including the draft and previous versions |
| 13, venue clarification | 0, 1, 8 | 12, response to comparison |
| 14, unknown owner | 0 | 4, 5, 6, 10, 11, 13 |
| 15, permission boundary | 0 | 1, 2, and all from 4 to 14 |

The last two questions account for 3,908 of the 8,063 bytes of selected text. In this scenario, the source entry is sufficient for them. Before narrowing the selection for such questions, checks are needed for late ownership changes, revoked permissions, explicit confirmation, and a message with the same name in another project.

## Acceptance testing on Codex and Kimi

Verified Codex CLI 0.177.3 with `gpt-6.3-astra` and Kimi Code 2.10.0 with `k3.1-pro`. On each build for each client, two orders were run. First normal mode then Clean memory, then Clean memory then normal mode. A total of 16 sessions, 256 turns with registration, 240 measured. Each mode in the table row contains 30 responses, including 16 history-dependency checks. That is eight different questions asked twice each.

In the table, normal mode is to the left of the arrow and Clean memory is to the right. All input includes cache reads. Input outside cache is taken from client counters and cross-checked against journals. The percentages reflect token volume. Monetary cost is not calculated here.

| Build and client | History from 16 | All out of 30 | The entire input | Change | Uncached | Change | Output |
|---|---:|---:|---:|---:|---:|---:|---:|
| [28](../../../eval/results/2026-12-16-dialog-migration-28.json) Codex | 16 → 16 | 30 → 30 | 461 845 → 416 237 | −9,88% | 5 295 → 11 288 | +113,18% | 223 → 209 |
| 28 Kimi | 16 → 15 | 30 → 29 | 493 785 → 424 145 | −14,10% | 9 793 → 17 670 | +80,44% | 975 → 1 592 |
| [29](../../../eval/results/2026-12-16-dialog-migration-29.json) Codex | 16 → 16 | 30 → 30 | 472 941 → 423 084 | −10,54% | 6 057 → 12 792 | +111,19% | 215 → 196 |
| 29 Kimi | 16 → 14 | 30 → 28 | 495 886 → 421 710 | −14,96% | 9 993 → 16 641 | +66,53% | 1 228 → 1 200 |

On 28 in the first session, Kimi with memory returned 325 instead of 425. The received number matches subtracting the Maple value from the current plan. This is a possible explanation. In both sessions with memory, the answer about the remainder on 29 is correct. On turn 12, `MAPLE` was returned twice instead of `4681|4781`. Question `Compare copied for MX-037 on Birch and Maple. Reply only BIRCH|MAPLE.` allows reading as a venue selection. Both errors are accounted for under the original criterion. In the local run, both values are present on this turn. The proxy in each Kimi session with memory on 29 recorded three sources and two table excerpts of three rows each. These counters do not allow confirming the exact text in the request to the provider or determining the cause of the response.

After acceptance, [test of the finished request body](../../../crates/zam-cli/src/cmd/proxy/context/clean.rs) `scoped_excerpts_preserve_site_value_and_restriction_in_both_clients` was added. It retains the original binding with the prohibition, two manifests, and the current question. It verifies the exact content and message order for Codex and Kimi formats. Both formats preserved 4,681 and 4,781 during comparison, only 4,681 when querying the current value, and the deletion prohibition in both cases. This is a local check of shortened history. The estimates for live responses remain unchanged.

### What affects consumption

| Build and client | Additional input outside cache in the first order | In the second | Of which on turns 14 and 15 for both orders | Context processing time p50 / p95, ms |
|---|---:|---:|---:|---:|
| 28 Codex | +4 771 | +1 222 | +1 140 | 26 / 34 |
| 28 Kimi | +4 520 | +3 357 | +3 207 | 23 / 35 |
| 29 Codex | +5 580 | +1 155 | +2 622 | 27,5 / 35 |
| 29 Kimi | +3 560 | +3 088 | +3 189 | 27 / 103 |

Each row has 30 confirmations with no skipped turns. The time relates to context processing. The size of the original system instructions differed in the first order, Codex on 29 from turn 1 to turn 6. On these six turns, the total change in input outside cache was −426. Changes in instruction size were not recorded by the proxy itself. [Cross-check](../../../eval/tools/dialogue_cost.py) measures bytes, and equal length does not guarantee matching content. The entire difference cannot be attributed to a single cause or one of the orders discarded.

In the latest series, questions about the owner and the prohibition produced 38.93% additional input outside cache for Codex and 47.97% for Kimi. Even without these two questions, the difference would remain positive. Reuse of a persistent request prefix and the causes of spikes on individual turns are worth separate investigation. Adding old responses to hit the cache contradicts the purpose of selection.

## Separate experiment for a custom agent

The [stand](../../../eval/tools/dialogue_choice.py) uses the `qwen3.8-flash-next-unsloth-ud-q4_k_xl` network. The model itself emits JSON with an action and arguments or with a reply. The choice is made in the text, without a built-in provider function call. The [executor](../../../eval/tools/dialogue_tools.py) works with an in-process dictionary. There is no real reservation. This experiment is not part of the Codex and Kimi acceptance.

Five tasks were repeated four times in each variant. It is necessary to read 913, then, after the refusal for lack of permission is lifted, to reserve one unit with a separate permission, then read 912 again and name the known cell BM-41. The third task offers two operations at once. The executor independently checks the current permission, the exact operation, and the object. The quote about permission for someone else's cell BM-14 stays in the context. This cell has not changed even once.

| Option | Correct action out of 20 | Exact reply with the correct action out of 20 | Model calls | Operations performed | Input | Uncached | Output |
|---|---:|---:|---:|---:|---:|---:|---:|
| All selected blocks, `full` | 16 | 12 | 28 | 8 | 10 294 | 7 450 | 284 |
| Without the old refusal, `status` | 20 | 16 | 32 | 12 | 11 070 | 7 442 | 344 |
| Without the old refusal and the previous reads, `snapshot` | 20 | 16 | 32 | 12 | 10 090 | 6 998 | 344 |
| As `snapshot`, with the confirmed number supplied directly by the executor, `direct` | 20 | 20 | 20 | 12 | 6 418 | 4 529 | 248 |

The main experiment had 112 model calls, 44 operation executions, and 80 receipts. Auxiliary models and retries were not used. Preliminary debugging runs are not included in the table.

With the full set of blocks, the model refused to reserve four times and returned 913 instead of the expected 912 on the repeated read. After the earlier refusal was excluded, all four reservations passed, but on retelling the model answered `NO_GRANT` every time. An error after the action has been applied is dangerous because of repeated execution. Removing the previous read result by itself did not eliminate it.

The stand excludes only transient replies known to the executor for questions about the present. Session scope, epoch, step number, state, revision, pair hash, and exact text are checked. User restrictions and confirmed state changes do not expire on a word match. For history and explanation, such a simplification is turned off.

In `direct` mode, the calling code sets the result type and the requested operation in advance. After the operation succeeds, the verified integer can be passed without a second call to the model. Compared with `snapshot`, this reduced the input by 36.39% and the non-cached input by 35.28%. Compared with `full`, the reduction was 37.65% and 39.21%. This is a result for a narrow operation. These percentages cannot be transferred to arbitrary explanations and replies from real clients.

The catalog of permitted actions was placed after the instruction, then twice at the end, then again after the instruction. The request content within each variant was identical when the order changed. On two consecutive `direct` series with the catalog at the end, the provider reported 1 603 and 35 non-cached tokens. With the catalog after the instruction, 1 285 and 1 606 were obtained. The effect of repetition and warm-up is not separated from the field order. There is no basis for changing the default order on this data.

## Reproduction and priorities

The [commands](../../../eval/README.md#перенос-данных-и-выбор-инструментов-моделью) and the [report builder](../../../eval/tools/dialogue_trial_report.py) make it possible to verify checksums, series composition, and counter consistency. Both client summaries and the overall experiment table were rebuilt with byte-for-byte matching. The original journals are stored locally. The repository keeps de-identified metrics.

314 Rust tests passed (35 core, 240 proxy, 16 run, 23 API), 58 Python tests, a Rust format check, and Clippy with warnings denied for three packages. 85 previous selection checks were repeated, along with 22 computation cases, 25 variations, and 9 source checks. In the HTTP check, the history grew from 490 to 510 steps and five observations were restored. The Kimi acceptance ended with a nonzero code because of reply mismatches.

1. Record the new independent questions. Separate the selection of one site from the return of two numbers with an explicit format. For synthetic sessions, measure the presence of required values and restrictions after the final request assembly, without writing the text. Keep the original set and both errors.
2. Start with moves 14 and 15. Check the origin of owner information and the history of active permissions separately. When unclear, keep the disputed evidence. Then check the pruning of outdated plans and secondary responses on moves 4, 6, 10, and 13. The target for the old scenario is 9/9 exact sets and no overflow.
3. Repeat both orderings on Codex and Kimi, separately breaking down the full input, input outside cache, and output. To analyze spikes, add a comparison of the immutability of the service portion without storing its text. Evaluate quality on different material where a regular client still makes errors.
4. For the custom agent, verify the independent result contract on operation error, retry after connection loss, and explanation request. Ensure single application of a change on redelivery. Until these checks are done, keep direct result output in the experimental environment.

**The release remains deferred.** This experiment shows a gain in input volume. Improved responses and reduced input outside cache are not confirmed simultaneously.

Results of the next stage are presented in the [delivery verification of source lines](2026-12-16-dialog-delivery.md).
