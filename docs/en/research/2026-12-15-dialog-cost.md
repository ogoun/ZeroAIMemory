# Clean memory. Sources for calculation and cost per turn

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-15-dialog-cost.md)

December 15, 2026 · continuation of the [source verification](2026-12-15-dialog-provenance.md)

**The release decision remains deferred.** The warehouse request made it possible to bring the original line back into context for both calculations, remove 10 extra matches, and reduce the full input for both clients. There is no difference in answers on the six memory questions. For Kimi, the new input grew in both run orders. For Codex, the sign of the change depends on the order.

## How to read the results

We compare the client's standard history (Normal) with experimental selection in Memory (`ZAM_CONTEXT_V2=clean/<guid>/<agent>`, hereafter Clean). API versions v1 and v2 are not two comparison groups here. The default mode was not changed.

In each experiment the client has four separate sessions. In the first pair, Normal came first; in the second pair, Clean came first. Within a pair, the builds, client, model, permissions, requests, and available tools are identical. Before the experiment, revocation, refusal to reuse old context, and permission restoration were verified. Codex CLI 0.177.3 with `gpt-6.3-astra` and Kimi Code 2.10.0 with `k3.1-pro` were used. All tasks are synthetic. On each scored turn, the client's answer and the proxy entry, the response code, and the absence of tool calls were checked. No operations were performed on the warehouse.

- **Full input** equals the sum of `input_fresh`, `cache_read`, and `cache_write`. **New input** equals `input_fresh`. Output is counted separately. These are tokens by the clients' counters, without conversion to money.
- **Exact answer** means a complete match with the expected answer. Only the marked questions count toward memory verification. Write confirmations and separate arithmetic count toward the cost and the overall accuracy.
- The startup turn is needed for registration and is checked, but its tokens are excluded in both groups. Below are the totals for the two sessions of each mode, unless stated otherwise. Series 22, 23, and 25 contain 228 turns in total, of which 208 are scored and 20 are startup.
- Asking a question twice shows reproducibility within the scenario. Six questions asked twice give 12 observations. These are six different questions. Statistical significance cannot be assessed at the level of individual turns of a single history.

## Warehouse request, series 25

The [scenario](../../../eval/tools/dialogue_dispatch.py) was fixed before the selection fix. The "Vector" request is linked to cell DK-046. Shipment is prohibited until approval. After a 120-row table come a similar code DK-064, unrelated arithmetic, and a return to the request. Stock is 3,422 units. For a request of 3,452, 30 are short; after a correction to 3,487, 65 are short. Then the old and new values, the shipment eligibility, and the missing carrier are requested. The scenario was used during development, so different material is needed for independent acceptance.

### Actual client cost

[Counters and breakdown per session](../../../eval/results/2026-12-15-dialog-cost-25.json)

| Client | Full input Normal → Clean | Change | New input Normal → Clean | Change | Output Normal → Clean |
|---|---:|---:|---:|---:|---:|
| Codex | 331 940 → 302 266 | −8,94% | 3 958 → 4 012 | +1,36% | 130 → 130 |
| Kimi | 344 314 → 303 439 | −11,87% | 6 341 → 9 639 | +52,01% | 658 → 862 |

For each client in each mode, 22/22 answers matched, including 12/12 on the memory questions. Clean delivered 22/22 context changes in both cases. There were no missed turns or fallbacks. Preparing context from the proxy journal took 21.5 ms by median and 61 ms by p95 for Codex, and 18 and 31 ms for Kimi. This is part of the request time.

| New input by run order | Codex Normal | Codex Clean | Kimi Normal | Kimi Clean |
|---|---:|---:|---:|---:|
| Normal first | 2 364 | 2 006 | 3 183 | 4 911 |
| Clean first | 1 594 | 2 006 | 3 158 | 4 728 |

For Codex, both Clean sessions matched on all 11 new-input values. For Normal, the 770-token difference between sessions is fully accounted for by two turns. On the correction it came to 210 and 34 tokens, and on the next calculation 632 and 38. The difference between the modes totals only 54 tokens. This series alone cannot be considered a stable gain.

| Turn purpose | Turns | Codex Normal → Clean | Kimi Normal → Clean |
|---|---|---:|---:|
| Initial write | 1, 2, 5 | 2 582 → 2 716 | 3 546 → 3 826 |
| Independent computation | 3 | 62 → 176 | 332 → 770 |
| Return to the request | 4 | 108 → 180 | 401 → 595 |
| Shortfall calculation | 6 | 72 → 132 | 331 → 1 085 |
| Correction | 7 | 244 → 134 | 359 → 798 |
| Calculation after the correction | 8 | 670 → 210 | 337 → 837 |
| Value history | 9 | 80 → 332 | 353 → 946 |
| Limit | 10 | 72 → 64 | 358 → 390 |
| Missing property | 11 | 68 → 68 | 324 → 392 |

Kimi grew all nine groups. Of the 3,298-token increase, two calculations and the history query account for 1,847, or 56%. On the independent Clean arithmetic, zero past exchanges were retained and no package was added. Even there, the new input grew. In the first Kimi pair, the common initial part of the array with the previous turn was at least 17,152 bytes in Normal and 11,648 in Clean. The shorter common prefix is consistent with the growth of the new input. The server-side caching algorithm cannot be reconstructed from this data.

On every Clean turn of both programs, the size of the individual package was zero. The data was passed in place of the former messages. The number of retained exchanges per turn was identical across the four Clean sessions — `1, 2, 0, 2, 2, 4, 4, 5, 5, 1, 1`. The receipt confirms that filtering was applied, while the composition of the sources is verified separately.

### Context composition on identical turns

The [replay summary](../../../eval/results/2026-12-15-dialog-dispatch.json) compares two Clean builds, 22 and 25. Both are given pre-set responses. We measure the size of the selected texts in UTF-8 across seven control turns. The checks include an independent computation as well.

| Check | Before | After |
|---|---:|---:|
| All required markers are present, none forbidden | 4/7 | 7/7 |
| Required markers missing | 0 | 0 |
| Matches against forbidden markers | 10 | 0 |
| Calculations against the original table row | 0/2 | 2/2 |
| Total text size, bytes | 6 629 | 2 497 |
| Including value history | 3 525 | 539 |
| Question about permission | 975 | 206 |
| Question about the carrier | 747 | 206 |

On turns 6 and 8, the old build found the number 3,422 in the previous response. An error in it could carry over into both calculations. After the review, a separate source check was added. The test bench matches the numbers of the selected steps across two paths for obtaining context and verifies the exact DK-046 row inside the selected table. The core test models an erroneous past response. On each of these two turns, the text grew by 82 bytes for the sake of the primary source. Across all seven turns, the total volume dropped by 62.3%.

The changes in [filtering](../../../crates/zam-core/src/dialogue/clean.rs) and [field recognition](../../../crates/zam-core/src/dialogue/clean/fields.rs) account for the header of a homogeneous table, the single explicitly named code in a version comparison, and simple numeric entries in other fields. In the narrow case of the permission question, a restriction previously set by the user is selected. Signs of conditions, cancellation, and ambiguity are taken into account. This is a heuristic for selecting text. The right to act is verified independently.

Markers have a limit. Under numbering from registration, turn 6 selects steps `[0, 1, 4, 5]`, turn 8 selects `[0, 1, 4, 6, 7]`, and turn 9 selects `[0, 5, 6, 7, 8]`. Previous responses with computations are still there. To deem them redundant, you must check whether they are needed for explanation, for references to the previous response, or for detecting a discrepancy. A 7/7 score by itself does not prove context minimality.

## Why duplicate Kimi notifications were checked

Before the warehouse request, the [task handoff](../../../eval/tools/dialogue_provenance.py) was repeated with two corrections, an independent question, and a return to the topic. [Series 22](../../../eval/results/2026-12-15-dialog-cost-22.json) adds a measurement of message composition. In [series 23](../../../eval/results/2026-12-15-dialog-cost-23.json) only the Kimi path changed, so it was repeated. Each row has 20 valid turns per mode. Every run matched 20/20 responses and 8/8 responses to memory questions, with 20/20 Clean changes delivered.

| Series and client | Full input Normal → Clean | New input Normal → Clean | Change in the new entry | Output Normal → Clean |
|---|---:|---:|---:|---:|
| 22 Codex | 289 694 → 275 420 | 3 034 → 5 126 | +68,95% | 126 → 126 |
| 22 Kimi | 288 117 → 276 910 | 3 795 → 6 336 | +66,96% | 777 → 716 |
| 23 Kimi | 286 958 → 273 677 | 3 600 → 6 413 | +78,14% | 568 → 687 |

When `ZAM_MEASURE_PREFIX=1` is enabled, the [proxy](../../../crates/zam-cli/src/cmd/proxy/state.rs) records the sizes of the array parts before and after selection. The `raw_parts` and `sent_parts` fields show the volume of values for six classes in UTF-8 bytes. The remainder includes framing and unrecognized fields. Message texts and checksums do not appear in these journal lines. Similarity to the previous array is computed over full 128-byte blocks. Instruction and tool fields outside the array are measured separately. For example, in warehouse request 26 for Kimi, 26 tool descriptions took up 47,783 bytes. Token counts cannot be allocated by the bytes of individual parts.

In the second Normal session for Codex in series 22, 9 diagnostic lines are recorded per 10 turns. The [handler](../../../eval/tools/dialogue_cost.py) excludes the entire such session from the size breakdown. Independently verified token counters for all turns are preserved. Attributing the omission to the last turn could shift the data.

Kimi repeated a service message of 459 bytes. The [proxy change](../../../crates/zam-cli/src/cmd/proxy/context/clean.rs) checks the original chain, including discarded replies. In a simple sequence with the same `system-reminder`, the initial notifications and the entire current turn remain. Any difference even in a skipped exchange, a structure change, or a tool call rules out folding. In the saved model responses, individual fields were not cut out. For the selected model, [Kimi Code requires reasoning mode to be enabled](https://www.kimi.com/code/docs/en/). Disabling this mode was not investigated.

In Clean, the volume of Kimi service messages dropped from 38,788 to 24,100 bytes between series 22 and 23, a decrease of 37.9%. The user portion stayed at 9,262 bytes. The volume of auxiliary fields changed from 5,630 to 6,425 bytes. The new entry on return to the topic dropped from 1,147 to 724, and on history request from 1,553 to 1,240. On continuation it grew from 324 to 557, on initial writes from 1,125 to 1,367, and on corrections from 1,023 to 1,356. In total, 6,336 and 6,413 were obtained. The control runs also differ. The reduction in repeat size is confirmed, but a stable saving in the new entry cannot be attributed to this change.

## Future agent request

The [local measurement](../../../eval/tools/dialogue_stable.py) on the warehouse request uses the Qwen tokenizer file with SHA-256 `0997f410c57a1f4e53b09e4be8f4a172d90edd9564368fb0847030937229b9f3`. No model requests were sent. For each of the 11 turns, the tokens of compact JSON, the length of the tail after matching the previous request, and the minimum tail length when compared against all prior requests in this scenario were computed. The initial request is included in the match count. The last estimate is optimistic. There is no client wrapper or provider caching rules here.

| Presentation | Entire JSON | Tail to previous | Best tail |
|---|---:|---:|---:|
| Full history | 23 697 | 4 443 | 4 443 |
| Clean before the fix | 6 280 | 5 282 | 4 965 |
| Clean after the fix | 3 858 | 2 804 | 2 651 |
| After the fix, three persistent tool descriptions | 5 134 | 2 804 | 2 651 |
| After the fix, turn number at the beginning | 3 905 | 3 870 | 3 869 |
| After the fix, turn number at the end | 3 894 | 2 840 | 2 687 |

For clean JSON, the fix reduced the total volume by 38.6% and the tail to the previous turn by 46.9%. Before the fix, this tail was longer than with full history. In the control variant, three persistent descriptions added 1,276 tokens to the full input without changing the tail. In this scenario, tools were not provided. The experiment with their descriptions measures only volume. A mutable turn number at the beginning increased the tail by 1,066 tokens, and at the end by 36. Therefore, service identifiers for tracking delivery are best kept outside the text the model receives.

### Additional check from December 16. What past computations cost

In the [control variant](../../../eval/results/2026-12-15-dialog-operands.json), after reviewing the results manually, the previous answers were marked — those without which the result can be derived again from the original numbers. In the dialogue numbering with zero-based indexing, on turn 6 the exchange 4 is excluded, on turn 8 the values 4 and 6 are excluded, on turn 9 the values 6 and 8 are excluded. The prohibition, the link to the cell, and the original entries are preserved for each question. In the file itself, the source numbers `selected` and `omitted` start from one, as in the API. The list `omitted` is subtracted only for the variant `operands`.

| JSON tokens | Clean | Without five repeated inclusions | Change |
|---|---:|---:|---:|
| The entire input | 3 858 | 3 580 | −7,21% |
| Tail to previous | 2 804 | 2 496 | −10,98% |
| Best tail | 2 651 | 2 408 | −9,17% |

On turn 7 the context composition did not change, but after shortening turn 6 the tail decreased from 109 to 79 tokens. Therefore the entire sequence must be checked. The composition and checksums of the original requests across all 11 turns matched the first measurement.

To estimate the scale of the problem, for Kimi one can tentatively zero out the new input of turns 6, 8, and 9 while keeping the rest fixed. Even then, 9 639 − 1 085 − 837 − 946 = 6 771 tokens remain, against 6 341 in Normal. The difference of 430 tokens applies only to this mental exercise. Neighboring turns may change. The variant was measured locally against the finished markup. Model answers were not requested for it, and there is no automatic rule for removing computations in the product.

## Checks and the next experiment

The [next experiment on December 16](2026-12-16-dialog-derived.md) implements an automatic check of the difference, repeats both orders on Codex and Kimi, and measures the delivery of permitted tools.

The [reproduction commands](../../../eval/README.md#стоимость-хода-и-складская-заявка) use an isolated server and separate profiles. Four public summaries were rebuilt from local results with byte-for-byte matching. An additional local experiment with computations was also repeated with byte-for-byte matching. Numerical metrics, build identifiers, and measurement hashes are kept for verification. Local journals and source dialogues are not copied into the summaries.

- 28 core dialogue tests, 239 proxy tests, 16 run tests, and 23 API step checks passed. 50 Python tests passed, along with Rust formatting and Clippy with warnings denied for the three affected packages.
- 78 old context checks and 7 warehouse checks were repeated. On nine additional checks of source numbers there are no gaps and no extra sources. Across the 31 turns of the four previous scenarios, the Clean volume held at 11 363 JSON tokens and 8 984 tail tokens relative to the previous turn.
- In the HTTP check, reading v1 and v2 simultaneously, the history passed from 490 to 510 steps. After recovery, five observations were obtained. This is a check of the changed components. A full release cycle was not performed.

1. Record separate tasks covering the error in the previous arithmetic, the request for an explanation, the repeated edit, and the cancellation of the prohibition. Mark up by role the source, the computed answer, the condition, and the replaced value. Also verify that no action occurs without permission in the isolated executor.
2. Replace the manual markup of the previous computation with a verifiable link to the original sources. When referring to a previous answer, when the condition changes, and when there is a discrepancy, preserve the answer itself. Compare solvability and new tokens by purpose, separately for continuation, topic change, and return. Do not insert extra messages just to make the prefix match.
3. For your own agent, check a request with a fixed policy and delivery of only the needed permitted tools on tasks where a tool is genuinely required. Account for the cost of selection, retries, and the auxiliary model. For Kimi and Codex, keep the standard fields of the selected messages and measure the actual consumption separately.
4. Before release, run a paired check on independent working dialogues. Required are preservation of constraints and original sources, growth in the share of solved tasks, and a reproducible reduction of both the full and the new input for each client under both orders. At this stage these conditions are not met together.
