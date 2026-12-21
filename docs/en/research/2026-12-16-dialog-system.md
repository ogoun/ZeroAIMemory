# What prevents completing the release of the conversation context

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-16-dialog-system.md)

December 16, 2026. [Work order](../plans/2026-12-16-dialog-release.md) and [previous experiments](2026-12-16-dialog-continuity.md). The release decision remains open. Results from different versions are separated below.

## Where data is lost

When searching memory, we extract the user's words from the message. As a result of this parsing, the text of a system message can become empty. The original message is still needed when assembling the request to the model.

Reproduction on synthetic messages in `proxy/context/clean.rs` produced two cases.

* In Codex, project rules and the environment changed between two weather questions. After switching to arithmetic, both updates disappeared. Now the request retains the exact `AGENTS.md`, `environment_context` blocks and the current question in their original order.
* In Kimi, after two reports with differing notifications, the old notification was retained and the new one disappeared. Now both are retained. Truncation is allowed only for intermediate copies of an identical reminder in a homogeneous chain of simple exchanges.

The retry request is compared against the first submission. For a mixed Codex message or an ambiguous boundary within an exchange, the original request is used. For the legacy mode, history replacement is rejected if it would lose a protected block. Order verification and calculation of the removable portion share the same constraints. Artificial removal of an update now changes the preservation signal from 1 to 0 in both formats. This check alone does not prove that the user constraint is correctly interpreted by the model.

## What the client harness verifies

In [dialogue_clients.py](../../../eval/tools/dialogue_clients.py), registration occurs after the first turn. Its stdout remains with the harness process. Success of text scenarios requires the absence of tool calls. The Codex profile is launched with `--ignore-user-config`, and hooks and MCP are disabled in the Kimi test profile. Such an experiment is useful for comparing history selection methods. It does not measure delivery of a single hint through multiple channels or project work with tools.

In [dialogue_hooks.py](../../../eval/tools/dialogue_hooks.py), a separate run with `--proxy-test` has been added. Real hook processes receive events for run, request, command, error, and topic switch on an isolated server. In a new project without tasks, the initial output was empty in all four cases. To verify a non-empty start, an active task is now created in advance. Only test project data is passed via stdin. Counters are preserved in the report.

In the scenario, the tool returns an error and the assistant response reports only the failure. On a `Continue debugging.` request, the current question and hints remained, but the original command and result disappeared. In the variant with a starting task, 293 bytes of Codex and 337 bytes of Kimi were lost. The pair-closure check missed the case where both parts were removed. Therefore, on a continuation, an exact match of the original exchange is required, and on an independent question, the absence of the old pair is required. Retry and additional invocation are verified separately.

The roles and placement of messages in this experiment are defined by the scenario. In particular, the error hook result in Codex is presented as a separate `developer`, and it is preserved even on a topic switch. Receiving such a message by a real client and its validity period require verification against an actual request. Until this verification, deleting it by text match is dangerous. The next control is a real client session with startup, a rule, MCP, safe reading, an error, and a retry with verification on the receiving server side.

## What the volume comes down to

Repeated parsing of the [Codex series 47](../../../eval/results/2026-12-16-dialog-episode-codex-47.json) across nine source files with SHA-256 and sequence verification in journals. `dialogue_prefix_cost.samples` and `dialogue_budget.budget` were used. Below are the total serialized body sizes in bytes across 222 turns after a run per variant.

| Part of the request | Normal | Clean before transformation |
|---|---:|---:|
| Messages before the first user turn | 14 890 710 | 14 890 762 |
| History | 2 361 529 | 2 386 584 |
| Current part | 204 654 | 204 660 |
| Remaining fields and formatting | 386 724 | 386 573 |
| Total | 17 843 617 | 17 868 579 |
| Total after transformation | 17 843 617 | 16 349 178 |

In Clean, the prefix accounts for 83.33% and the history for 13.36%. There are no changes in the prefix between adjacent measurements. The individual `tools` and `instructions` fields outside the message array had zero length. The prefix content cannot be reconstructed from sizes alone. These shares do not set a limit on new token savings. The order and the point of the first change affect cache reuse.

Taking a run per successful session, Normal has 107 362 / 18 = 5 965 new tokens and Clean has 134 350 / 17 = 7 903. Each completed run in Clean adds about 1 938 new tokens and saves about 10 230 tokens read from the cache. Counting input only, the cost break-even occurs at a cached token price of about 18.95% of the new token price. This is a computed boundary for a specific series. Rates, output cost, and assistant work are not included in the calculation. The PR15 target saving is not achieved here.

## When the estimate could have allowed a release by mistake

Three counterexamples were checked on synthetic pairs. With zero successes, the base calculation returned zero relative cost. When p95 grew from 20 to 2 000 ms, the filter let the candidate through. Finally, both clients got by on the control sample alone. Now the first two cases return `undetermined` and `hold`, and client acceptance requires tasks of both types. The +5% threshold is applied to the p95 of the full episode under comparable load as a working assumption. The counter check accepts the old entry without `clear` and the new one with `clear=0`, and a real cleanup counts as a change.

Recalculating [the old pairs v2](../../../eval/results/2026-12-15-dialog-episodes.jsonl) left the overall result `hold`. Each client has 34 control groups and 4 groups with a memory need. Insertions are present in all control groups. This is a separate sample, and no conclusion about the current Clean can be drawn from it.

| Client | Successes across 38 pairs | New input on success, ratio | p95, ms | Decision |
|---|---:|---:|---:|---|
| Codex | 38 → 38 | 0,960 | 57 847 → 29 710 | undetermined |
| Kimi | 37 → 37 | 0,985 | 47 740 → 45 896 | hold |

## Repeat after the changes

The [hook check](../../../eval/README.md) used the server and CLI of series 49, Kimi version 2.10.0, and a test proxy binary from the working tree. One run per client and trigger combination, before and after the change to continuation recognition. Sizes in bytes. Integrity is verified by exact matching of messages.

| Scenarios | Initial task | Original continuation request | Sent before the fix | Sent after the fix | After the topic switch in both runs |
|---|---:|---:|---:|---:|---:|
| Codex, control | 296 | 805 | 512 | 805 | 546 |
| Codex, hint after an error | 296 | 978 | 685 | 978 | 719 |
| Kimi, control | 300 | 866 | 529 | 866 | 563 |
| Kimi, hint on continuation | 300 | 1 115 | 778 | 1 115 | 563 |

After the `dialogue_proxy_window.py` fix, nine previous histories were replayed. Comparing the original policy with the new one gave zero changed turns out of 111 in each format, and all additional controls passed. A separate enumeration of Festival boundaries also passed. The SHA-256 of the test binaries before and after is `127bc5071183381335f72c10894eeafdc4847062b274359f7f28314251fd7f3f` and `d53490ac79d2910db5bcb7414e794e2d11ced866815099312d41211384360307`. This is a projection check without a model call.

On Windows, 837 CLI unit tests passed with four threads, 53 `zam-core` tests for the `dialogue::` filter, and 114 Python tests matching the `test_dialogue*.py` mask. Of the five scenarios skipped as usual in the CLI, three were checked separately. On the previous build with standard parallelism, the flush timeout in `usage_batch_id_kept_on_lost_response` expired once. A separate repeat passed. The cause of the delay remains open.

Formatting and Clippy for all workspace targets with `-D warnings` passed. The full Windows and Linux matrix was not run on these changes. The Kimi quota limits independent acceptance with the provider.

Until independent acceptance, the standard mode is used. To disable the experiment, remove `ZAM_CONTEXT_V2` from the test process and select Normal in the stand profile. The owner's working settings were not changed in these trials.
