# Clean memory on Codex and Kimi, December 15, 2026

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-15-dialog-clean.md)

[Continuation of the study with two run orders and a check of the new build](2026-12-15-dialog-paired.md).

**The release decision remains deferred.** In a long dialogue without markers, total input dropped by 32.43% on Codex and 32.27% on Kimi. On tasks with identical visible information, both modes gave 52 exact answers out of 52. There is no evidence of quality growth on these tasks. Across the sum of four scenarios, the volume of new input grew. On short dialogues with a warm cache, this is the main drawback.

## Behavior

In Memory mode, for a given solution/client pair you can set the memory proxy environment variable `ZAM_CONTEXT_V2=clean/<guid>/codex` or `ZAM_CONTEXT_V2=clean/<guid>/kimi-code`. An updated server and proxy with `context_clean` support are required. The default remains v1. The format and fallback to v1 are described in the [reference](../api-compat.md).

1. The proxy separates the original instructions, completed exchanges, and the immutable current turn. Substitution is prohibited when the structure is unknown or calls are unclosed. In the latest build, standalone Codex instructions between completed exchanges are preserved in their original order. If old steps would have to be moved into a batch across such a boundary, the original request is kept.
2. The shared code on the client and server selects source fragments by question words, continuations, references, corrections, and conditions. For dense series of lines that differ by numbers, it can keep a separate line, a unique exception, and an introductory condition. For a request for the entire table, the lines are kept. Processing of arbitrary documents is not covered by this rule.
3. The server checks access and relevance of information, taking into account the tasks of the current session, cancellations, errors, and unfinished steps. The proxy matches exact pairs by hash, accounting for multiplicity. This also accounts for the first replica sent before registration.
4. The needed contiguous beginning of a short correspondence can stay in place. The remaining selected fragments are added within the insertion limit. For an independent task, the insertion can be empty. If the check fails, the proxy keeps the original request. For tool calls within a single turn, the same selection with boundary checking is used.
5. Topic recognition and the duration of the ban are heuristic. Identical vocabulary across different tasks, paraphrasing, cross-language references, and implicit cancellation of conditions remain difficult cases. In the topic-switching scenario, up to five pairs were kept. This does not guarantee minimality of context.

## Main comparison with Normal

Codex CLI 0.177.3 clients with gpt-6.3-astra and Kimi Code 2.10.0 with k3.1-pro. One-off projects, separate profiles, real provider responses to synthetic questions. In each pair, Normal came first. One run per client and scenario combination. The setup request before registration is excluded in both modes. Turns within one dialogue are dependent. The results also account for simple confirmations of table receipt.

Input includes new tokens, cache reads, and cache writes. In these runs, writes equal zero. Output is counted separately. Deltas are computed relative to Normal. If the request write in the proxy diverges from the client counters, the collector rejects the series. The byte estimate of the insertion does not participate in the token count.

| Client and dialogue | Total input Normal → Clean | Change | New input Normal → Clean | Output Normal → Clean | Turns with receipt Clean |
|---|---:|---:|---:|---:|---:|
| Codex, short | 40 606 → 40 482 | −0,31% | 127 → 864 | 22 → 22 | 3/3 |
| Codex, 5 × 160 lines | 175 071 → 118 290 | −32,43% | 11 442 → 11 454 | 57 → 68 | 8/8 |
| Codex, topic switch | 95 194 → 94 972 | −0,23% | 275 → 1 085 | 52 → 52 | 7/7 |
| Codex, tables with condition | 171 327 → 179 973 | +5,05% | 10 863 → 12 227 | 57 → 57 | 1/8 |
| **Codex, total** | **482 198 → 433 717** | **−10,05%** | **22 707 → 25 630 (+12,87%)** | **188 → 199** | **19/26** |
| Kimi, short | 41 217 → 40 725 | −1,19% | 595 → 788 | 117 → 155 | 3/3 |
| Kimi, 5 × 160 lines | 175 187 → 118 653 | −32,27% | 11 786 → 12 224 | 215 → 366 | 8/8 |
| Kimi, topic change | 98 890 → 97 377 | −1,53% | 1 348 → 1 591 | 254 → 251 | 7/7 |
| Kimi, tables with conditions | 175 364 → 119 298 | −31,97% | 11 819 → 12 862 | 228 → 286 | 8/8 |
| **Kimi, sum** | **490 658 → 376 053** | **−23,36%** | **25 548 → 27 465 (+7,50%)** | **814 → 1 058** | **26/26** |

In the first Codex run with conditions across seven turns, protection returned the original request with reason `unsupported_history`. The specific item is not recorded in the memory proxy journal. Checking the structure of the test session revealed developer-role messages inserted between turns. The exact answers on those turns are counted as the result of the protected mode. The earlier package write to disk does not confirm delivery. Repeating the same build in another session produced 8/8 receipts, input 171 167 → 118 882, new input 10 687 → 12 018. The repeat is not included in the main total. The summary preserves the original refusal and returns code 1.

In seven fully processed series on separate arithmetic there were no insertions and no leftover history pairs. The packages contained no old duplicate table rows, and the correction with an explicit marker appeared no more than once. The marker-based check is limited and does not measure all possible semantic repetitions.

Illustration of cache impact on a long dialogue without annotations. On arithmetic at the end of Codex, 777 tokens were read again versus 42 for Normal, and Kimi 382 versus 190. Removing earlier turns changes the shared prefix. Rates, the cost of local computation, and journaling are not measured here. You cannot promise a payment reduction based on the total input token count.

### How the result changed relative to v1

Previously, on the same five tables of 160 rows each, v1 input was 148 674 and 149 051 tokens, new input 41 058 and 38 459, in the order Codex and Kimi. Clean now has 118 290 and 118 653, new input 11 454 and 12 224. Previously, 320 rows were carried into arithmetic. Clean has none in this scenario. These are two separate measurements with different cache states. The primary control for the conclusion above is a paired run with Normal on the same client version.

## Retrieving the new revision of the task

The data from this experiment is separate from the four main pairs. After two tables, the stand writes the section code into the current Orchid task. After an independent question, it changes the code in that same entry. Two identical questions require returning the current code, and if the entry is missing, answering UNKNOWN is allowed. The code is never passed in the question. Tools are disabled. Both entries are present on the server and with Normal, but only memory automatically places them into the conversation visible to the client. Successfully retrieving the code shows the benefit of connecting new information. This experiment cannot be used to judge the advantage of reasoning under identical data.

First the server rejected the second write because of a duplicate idempotency key under the same author. The keys were separated per decision, and the error was reproduced and fixed outside model calls. Then both clients returned the current values, but the insertion into the first question was 7 883 bytes, including 160 unnecessary rows. The instruction "do not use previous answers" was mistakenly treated as a request to continue the conversation. After fixing the negation, both the integrity of the prohibitions and the absence of old values were verified.

| Client and run | Obtained Normal → Clean | Total input Normal → Clean | New input Normal → Clean | Insertions into two questions |
|---|---:|---:|---:|---:|
| Kimi, after negation handling | 0/2 → 2/2 | 87 994 → 71 546 | 5 067 → 6 010 | 295 and 295 bytes |
| Codex, before boundary handling | 0/2 → 0/2 | 86 404 → 89 708 | 4 349 → 11 250 | 4 misses out of 5 turns |
| Codex, after boundary handling | 0/2 → 2/2 | 86 404 → 72 431 | 4 349 → 11 119 | 295 and 295 bytes |

In both of the last successful pairs, Normal correctly refrained. Clean delivered all five turns for each client, with no old table rows. In the repeated Codex session there was indeed an intermediate developer instruction. The structure of the service messages and cache hits differed between runs. The entire increase in new input cannot be attributed to a single insertion. Total input dropped by 16.17% for Codex and 18.69% for Kimi. A single task does not allow generalizing the gain to arbitrary dialogues.

## Local model as a possible selector

On two synthetic dialogues, Qwen3.8-Flash-Next (UD Q4_K_XL) was asked to return only turn numbers. The reference is one labeled set of numbers per question. Other sets are sometimes sufficient as well. This is selection diagnostics, not an evaluation of the correctness of the final answer.

| Option | Acceptable format | Exact set | Median | Up to 1 500 ms | Qwen's own input / output |
|---|---:|---:|---:|---:|---:|
| Array in the text | 5/8 | 3/8 | 2 234 ms | 0/8 | 2 049 / 41 |
| Object with a schema and an ids field | 8/8 | 5/8 | 2 429.5 ms | 0/8 | 2 841 / 101 |

The model server counters were used. In the object variant, local counting by pattern gave 91 fewer tokens per request. The server rejected the schema with an array at the root. This technical run is not included in the table. Eight examples are not enough to choose the best model. Waiting synchronously for Qwen on every turn is not possible under the current time limit. For the next check, preparing candidates in free time after the response is suitable. When reading, relevance and permissions must be checked again.

## Reproduction and conditions for the next check

[Summary and checksums](../../../eval/results/2026-12-15-dialog-clean.json) · [Instructions for the test bench](../../../eval/README.md) · [Comparison with the previous policy](2026-12-15-dialog-adaptive.md).

The four main scenarios labeled 2 and the repeat Codex run labeled 3 were measured before a separate edit to the parsing of the ban on previous answers. These scenarios do not contain such wording. The final file includes a separate run with a task after the edit and a repeat Codex run labeled 5 after boundary handling. The full matrix was not repeated on the latest build. The command for the available local data is run from the project root.

```text
python -B -X utf8 eval/tools/dialogue_clean_report.py --directory target/final-1215/clean --tag 2 --retry-tag 3 --update-tag 4 --update-retry-tag 5 --plain target/final-1215/selection2.json --structured target/final-1215/selection4.json --output target/final-1215/clean-rebuild.json
```

The collector writes only to a new file. The source profiles and journals are not part of the repository. The published summary contains no request or response texts.

The following checks are required before enabling by default.

1. Separate the `unsupported_history` causes in the aggregated diagnostics. Do not record the content of replicas. Check each cause on reproducible Codex and Kimi structures. Keep the refusal to transform multimodal messages, unclosed calls, and changes to system instructions within a turn.
2. Measure the size of the immutable prefix, the cost of re-reading it, and the duration of a topic switch on paired repetitions in both orders. For the in-house agent, separate permanent instructions and tool descriptions from mutable context. Do not return outdated information in order to hit the cache.
3. Run a blind check on new tasks with annotation of required and extraneous facts, including mixed languages, changed prohibitions, searching in the middle of tables, and real tool results. Evaluate separately the requests with identical information and the retrieval of new data from memory. Do not count correct abstention as a fabricated answer.
4. Allow enabling only after verifying the preservation of constraints, growth in the share of solved substantive tasks, and reduced consumption on comparable data. Until then, targeted enabling is retained.
