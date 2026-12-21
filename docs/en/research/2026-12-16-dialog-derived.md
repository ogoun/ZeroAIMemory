# Clean memory. Verification of past computations and spending across the entire dialogue

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-16-dialog-derived.md)

December 16, 2026. Series 25 and 27, local source verification and paired Codex and Kimi sessions.

The [next experiment](2026-12-16-dialog-migration.md) checks cross-platform transfer, the model's independent tool selection, and client spending across two run orders.

**The release decision remains deferred.** Clean memory selects source data more precisely and sends fewer tokens across the entire warehouse dialogue. For both clients, cache-miss input is still larger than usual. On resolved questions in live sessions, parity holds. This material does not allow confirming an improvement in answer quality.

## Source verification

Before the fixes, [22 cases](../../../eval/tools/dialogue_ledger.py) were recorded. Each case lists the numbers and roles of source messages, and in some cases also the forbidden values. The [check](../../../eval/tools/dialogue_ledger_report.py) compares the selected numbers against the full expected set, then verifies the entry text. For a regular receipt, a missing response is acceptable. For an error or explanation, a genuine response is required. A matching count alone is not sufficient.

| Set | Exact, 25 → 27 | Lost sources | Extra sources | Bytes of text, 25 → 27 |
|---|---:|---:|---:|---:|
| Main, [25](../../../eval/results/2026-12-16-dialog-ledger-25.json) and [27](../../../eval/results/2026-12-16-dialog-ledger-27.json) | 12/22 → 22/22 | 1 → 0 | 11 → 0 | 2 620 → 1 944 (−25,80%) |
| Variants, [25](../../../eval/results/2026-12-16-dialog-variations-25.json) and [27](../../../eval/results/2026-12-16-dialog-variations-27.json) | 10/25 → 25/25 | 5 → 0 | 10 → 0 | 3 672 → 2 924 (−20,37%) |

The main set was used during development. After the build, five variants of vocabulary and numbers were added for five verification types, including zero result, zero operand, underscores in identifiers, and Cyrillic. The question forms in these 25 cases are repeated. This is a transfer check to other values within supported constructs. All measurements in the table relate to context selection, without generating new responses from the model.

### How the number is verified

In one case, the user specified a budget of 860 and spending of 274. The assistant incorrectly stated the difference as 568 instead of 586. After correcting the budget to 901, the old selection kept 568 and removed 860. Verifying the old answer against such a context is impossible. Now both budget sums, the spending, and the disputed answer remain. When the past computation was correct, the question about the current difference requires only the new budget and spending. In additional variants, the incorrect answer deliberately matches the correct result after the correction.

- [Computation verification](../../../crates/zam-core/src/dialogue/clean/fields/derived.rs) proceeds in the order of original utterances. At the point of each qualifying response, only the preceding user entries are known. After the pass, the visibility of current numbers and replacement corrections is checked. The history of values for one field does not require adding correct differences with another field to it.
- Direct questions about the difference between two fields of one code and about a shortfall relative to a quantity in a table with a location name are supported. Integer non-negative values without units of measurement are used. Duplicates, unclear sources, out-of-range values, and extra conditions do not provide grounds for removing the computation. When there is a discrepancy, recovery of a missing source value from a separate single-line entry is possible. Recovery of an arbitrary fragment from a multi-line source is not guaranteed by this rule.
- [Property-based selection](../../../crates/zam-core/src/dialogue/clean/fields.rs) distinguishes a confirmed prohibition from a previous `NO` response. On the same question, an unnecessary repetition may be removed while the prohibition remains. After an unambiguous server-confirmed cancellation, the outdated response may also be removed. A command quote, a cancellation for a different object, and a `YES` response by themselves resolve nothing. The executor checks permissions separately.

## Warehouse dialogue

In the [previous experiment](2026-12-15-dialog-cost.md), five repeated activations were marked manually. In build 27, the selection is made without test turn numbers. In the [comparison of two builds](../../../eval/results/2026-12-16-dialog-dispatch-27.json), at turn 6 the sources 0, 1, 5 remained, at turn 8 — 0, 1, 7, and at turn 9 — 0, 5, 7. Here 0 denotes an introductory message with a constraint and a link to a cell. Both computations verified the presence of the line with the quantity from the table. Across seven checks, the source text volume decreased from 2,497 to 1,736 bytes (−30.48%).

| Reference client, 11 turns without registration | Full JSON | Tail to previous | Tail to the best previous |
|---|---:|---:|---:|
| Full history | 23 697 | 4 443 | 4 443 |
| Clean 25 | 3 858 | 2 804 | 2 651 |
| Clean 27 | 3 580 | 2 496 | 2 408 |

The automatic selection matched the [manual control](../../../eval/results/2026-12-15-dialog-operands.json) in volume. Relative to 25, the entire JSON became 7.21% smaller, and the tail 10.98% smaller than in the previous request. On turn 31 of the four preceding scenarios, both the sets of sources and the request hashes matched. The same local Qwen tokenizer was applied. The tail is determined by the common prefix of two token sequences. This is a reference point for the agent itself, it does not show the client's actual consumption.

## Consumption by client counters

The [series 27 summary](../../../eval/results/2026-12-16-dialog-cost-27.json) was compiled in two orders for each client. First Normal → Clean, then Clean → Normal. Normal means the standard dialogue, Clean — the experimental selection in Memory. There is no direct comparison of protocol versions v1 and v2 here. Codex CLI 0.177.3 with `gpt-6.3-astra` and Kimi Code 2.10.0 with `k3.1-pro` were used. A total of 96 turns across eight sessions, eight verified starting turns excluded from consumption. Full input consists of new input, cache read, and cache write. New input corresponds to `input_fresh`.

| Client | Total input Normal → Clean | Change | New input Normal → Clean | Change | Output Normal → Clean |
|---|---:|---:|---:|---:|---:|
| Codex | 328 772 → 302 884 | −7,87% | 3 188 → 4 706 | +47,62% | 130 → 130 |
| Kimi | 346 544 → 302 279 | −12,77% | 6 671 → 8 533 | +27,91% | 899 → 867 |

Both clients matched 22/22 responses in each mode, including 12/12 on memory questions. These are six different questions, each asked twice. All 44 Clean deliveries were confirmed. There were no skipped turns, no fallback path, and no tool calls. The median and p95 of context preparation time via the proxy were 25 and 44 ms for Codex, and 21.5 and 28 ms for Kimi.

| New input by run order | Codex Normal | Codex Clean | Kimi Normal | Kimi Clean |
|---|---:|---:|---:|---:|
| Normal first | 1 594 | 2 826 | 3 330 | 4 072 |
| Clean first | 1 594 | 1 880 | 3 341 | 4 461 |

### Where the spread comes from

On turns 10 and 11 of the first Codex pair, the volume of the `system` and `developer` fields in the input on Clean grew from 33 748 to 34 372 and 36 181 bytes. In Normal it remained 33 748 bytes. In both cases the proxy passed the same volume of service text that it received. On these turns the difference from Normal equals (208 + 804) − (36 + 34) = **942** new tokens out of the total increase of 1 518. The difference between the two Clean sessions equals (208 + 804) − (32 + 34) = **946**. The sizes themselves do not prove the cause of the cache miss.

In [series 25](../../../eval/results/2026-12-15-dialog-cost-25.json), the volume of these fields diverged already on turns 7–11 of the first pair. Then on such turns Clean had 548 fewer new tokens. In the second pairs the field sizes matched at all positions. In them the excess of new input for Codex decreased from 412 to 286 tokens. This is a separate observation. Both pairs and all turns are preserved in the final figures.

For Kimi, there were no discrepancies in the sizes of these fields in either series. The total new input on Clean changed from 9 639 to 8 533 (−11.47%). On the two calculations and the history question it changed from 2 868 to 2 066. Even an independent question with zero retained exchanges cost 764 versus 395 new tokens in Normal. When the topic changes, the common part of the history disappears. The gain in full input by itself does not guarantee savings in new input.

## Tools of the future agent

The [isolated executor](../../../eval/tools/dialogue_tools.py) works with two entries in memory. The reference to the required cell is taken from the context. The current value must be obtained by reading. Server-side confirmation of lifting the restriction does not grant reservation rights. The next turn receives a separate one-time permission from the calling code. The executor verifies the operation and the exact arguments. As a result, two reads and one reservation were performed, the remainder changed from 913 to 912, and the neighbouring cell did not change. 15 attempts were rejected: with extra arguments, a foreign object, a missing right, or a repeated call. Four context deliveries were confirmed.

| [Measured JSON order](../../../eval/results/2026-12-16-dialog-tools-27.json) | Input | Tail to previous |
|---|---:|---:|
| Description of the full catalog, size control only | 2 402 | 542 |
| Allowed tools after the instruction | 1 542 | 785 |
| Allowed tools after the data, before the question | 1 542 | 511 |
| Allowed tools after the question | 1 539 | 508 |

Four turns account for seven inputs, including three calls with a tool result. The first input is counted in full. The calls and responses are set by the scenario, their text took another 54 tokens. There were no provider calls, no auxiliary model, and no repeated generation attempts. This is a check of real execution in a test environment with a preset choice, the model's independent tool selection has not yet been verified.

The [reference client](../../../eval/tools/dialogue_agent.py) option `tools_last=True` reduced the tail by 35.29% relative to the same set of permissions after the instruction. The field values matched. The default order was preserved. The result applies to serialized JSON as long as the next component preserves this order. Provider behavior must be measured separately.

## Repetition and further work

The [reproduction commands](../../../eval/README.md#проверка-вычислений-отмен-и-инструментов) use separate profiles and a local test server. Seven numerical summaries were re-collected with byte-for-byte matching. Raw journals and client session texts remain in the local directory. 309 Rust tests passed (31 core, 239 proxy, 16 run, 23 API), along with 53 Python tests, the Rust format check, and Clippy with warnings denied for three packages. 85 previous context checks and nine additional source cross-checks were repeated. The HTTP check passed as history grew from 490 to 510 steps, and five observations were restored.

1. Define a separate set of working tasks with a deliberately unknown comparison result. Add long topic shifts, conflicting versions, a request to verify a past error, and an explicitly defined action boundary. Determine in advance, before gaining experience, at which turns a lack of information should lead to clarification.
2. For your own agent, verify the model's choice of the required tool with independent permission checking. Measure input, output, repeated calls, and assistant cost. For order comparison, keep identical data and identical permissions.
3. In paired Codex and Kimi checks, record changes in the volume of service messages and do not remove inconvenient sessions from the totals. Check each order separately. Do not return extra exchanges for the sake of caching. A release requires preservation of constraints and source data, improved solvability, and a sustained reduction of both kinds of input.
