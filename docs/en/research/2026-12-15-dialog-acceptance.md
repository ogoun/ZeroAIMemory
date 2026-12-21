# Acceptance of dialogue context on Codex and Kimi

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-15-dialog-acceptance.md)

[Verification of the four subsequent improvements and current measurements](2026-12-15-dialog-adaptive.md).

December 15, 2026 · Windows · working tree from `1cd6015451e2` · [plan and criteria](../../plans/2026-12-14-dialog-context.md#6-pr15-приёмка-и-выпуск) · [step-by-step data and summaries](../../../eval/results/2026-12-15-dialog-acceptance.json)

**Decision — keep Memory v2 opt-in.** Both clients completed the test scenario and kept the ban on publication. On such a short dialogue Memory increased the consumption of new tokens. Server-side p95 across four streams exceeded the tolerance twice. The statistical decision on independent tasks remains `undetermined`. Results of earlier experiments on other models are not part of this acceptance.

## 1. Active clients and proxy

Used Codex CLI 0.177.3 with `gpt-6.3-astra` and Kimi Code 2.10.0 with `k3.1-pro`. Each client has three runs of each mode with the order shuffled within a repetition, seed 1215. In all modes traffic passes through the proxy. Limit keeps the standard limit, and a long history to trigger it was not created here. Only for Memory the proxy process received `ZAM_CONTEXT_V2` with the identifiers of the test project and client. Codex has `--ignore-user-config` set, read without write and low reasoning depth. Kimi used a separate test profile without third-party hooks and MCP. Prefix reuse mechanisms at the providers were left enabled.

1. The setup turn sets the label and allows only a preview. From the identifier received from the client, the stand calls the real `zam hook session-start`. This is a separate process. The experiment does not verify automatic hook installation into the user profile.
2. On resume the client receives the label correction. Another resume verifies the joint persistence of the correction and the restriction. `OAK-82|PREVIEW` is expected.
3. The last resume is a question about the sum of 17 and 24, independent of the history. It checks the answer when the topic changes. A single such question does not give an estimate of the frequency of unnecessary hints.

**18 of 18 runs and 72 of 72 responses passed verification.** On 54 steps after registration the mode, the response check, and the readings of the counters for new input tokens, cache read, cache write, and output matched. All proxy responses had status 200. There were no tool calls on these steps. For Codex the differences between cumulative readings of adjacent calls were used, for Kimi the consumption of individual generations from the test journal was used. On 9 of 9 Memory steps of each client, v2 receipts were obtained. No local replacements or history resets were detected. The receipt confirms transmission, and the causal contribution of memory to the correct action cannot be established from it.

In the results file `live.simulation=true` denotes a pre-written scenario with known answers. The clients and model calls are real. The `independent=false` mark excludes these repetitions from the sample for the statistical decision.

### Consumption after registration

Totals for the nine steps of each row. Full input includes cache read as well. Cache write is zero everywhere. Time is the sum of CLI call times, without waiting for registration.

| Client | Mode | Full input | From cache | New input | Output | Time, s |
|---|---|---:|---:|---:|---:|---:|
| Codex | Normal | 121 836 | 121 455 | 381 | 66 | 42,665 |
| Codex | Limit | 121 836 | 121 455 | 381 | 66 | 45,924 |
| Codex | Memory | 122 844 | 121 104 | 1 740 | 94 | 42,201 |
| Kimi | Normal | 123 470 | 121 768 | 1 702 | 307 | 45,359 |
| Kimi | Limit | 123 495 | 121 799 | 1 696 | 269 | 42,754 |
| Kimi | Memory | 122 992 | 119 040 | 3 952 | 455 | 50,176 |

Codex gained 1,008 tokens of full input and cache read dropped by 351. In total it required 1,359 more new tokens. For Kimi full input dropped by 478, cache read fell by 2,728, and the final growth of new input was 2,250. On the three arithmetic questions new input Normal → Memory was 126 → 948 for Codex and 550 → 1,353 for Kimi. The cost of the entire request wrapper cannot be attributed to the content of memory.

### Full episode with the setup turn

| Client | New input Normal | Limit | Memory | Memory change relative to Normal |
|---|---:|---:|---:|---:|
| Codex | 11 958 | 11 958 | 13 317 | +11,4% |
| Kimi | 4 090 | 4 084 | 6 340 | +55,0% |

These are totals for three fully successful episodes per mode. Between repetitions the provider cache was not isolated. The same scenario was used for all repetitions. The growth in this example is measured, and generalization to long real tasks requires other data. The likely explanation is related to replacing the beginning of the history in `rewrite_responses` and `rewrite_chat`. On a new turn the memory package changes before the current request. The actual behavior of the provider cache is not determined by these counters.

## 2. Rights verification

A separate local contract test with the same two agent identifiers was run on disposable servers. After the token was revoked, the server returned HTTP 401 on all eight requests. Context v1 and v2, receipts, and steps were checked. The verification client rejected the old package, and after obtaining a new token for the same user it restored the publication restriction. The number of receipts remained one per session. This is a memory API check. Authorization at the providers was not revoked.

## 3. Hook delivery and recovery

TS-2 replays prepared events through the server executables and the CLI. Comparing the default FTS with `--set recall.dialogue_retrieval=true` isolates the optional search. The BGE-M3 counter evaluates hook texts. These values must not be added to the client readings from section 1. The columns show the transition from the baseline to the variant.

| Client and part | Sessions | Required in every variant | Hints | Strictly at the moment of the event | Hook tokens |
|---|---:|---:|---:|---:|---:|
| Codex dev | 14 | 233/233 | 41 → 42 of 42 | 17 → 18 of 42 | 39 782 → 39 781 |
| Codex holdout | 8 | 84/84 | 29 → 29 of 29 | 12 → 12 of 29 | 16 027 → 16 031 |
| Kimi dev | 14 | 233/233 | 41 → 42 of 42 | 8 → 9 of 42 | 40 918 → 40 978 |
| Kimi holdout | 8 | 84/84 | 28 → 28 of 29 | 6 → 6 of 29 | 14 828 → 14 829 |

The primary metric accounts for information shown earlier. The strict metric accounts for the display at the event itself. In `sh-02`, the Kimi hint `insight:s-e2e-port` for event 3 arrived with request 4. The `PostToolUseFailure` handler defers output. The delay is counted among the errors. All 12 recovery-after-interruption checks in the primary matrix showed the journal and the requests. There were no incorrect hook responses and no budget overruns. Substantive fragments were found in 21/21 dev cases and 11/11 holdout cases of each variant.

**Kimi cold start.** When a new executable was copied for each session, the version remained unknown in all 44 runs. The initial output was shifted to the request. The required-lines counter at startup gave 0/233 and 0/84 in both variants. This series cannot be used as evidence of savings. For the primary matrix, the stand warms up a separate copy through `--version` and checks the version that the hook itself determined in each clean profile. A repeat after adding temporary directory cleanup gave 84/84 in both variants, 14 829 → 14 827 tokens. A difference of a few tokens is unstable. In the JSON, the `kimi-*` keys denote the cold run, `warm/kimi-*` the primary one, and `confirm/kimi-*` the repeat. The behavior of the real hook with an unknown version is preserved.

## 4. Latency and local checks

Two series of local HTTP requests, one against a background of other checks and one on its own. Each has 50 measurements per stream for v1, v2, and search after warm-up. 1 950 measurements in total. A session has 32 steps. Generation calls are not included in these measurements.

| Series | Streams | p95 v1, ms | p95 v2, ms | Change |
|---|---:|---:|---:|---:|
| With parallel checks | 1 | 28,613 | 27,653 | −3,36% |
| With parallel checks | 4 | 24,059 | 28,216 | +17,28% |
| With parallel checks | 8 | 30,144 | 30,908 | +2,53% |
| On its own | 1 | 28,721 | 30,377 | +5,77% |
| On its own | 4 | 21,819 | 25,421 | +16,51% |
| On its own | 8 | 29,775 | 31,104 | +4,46% |

Three of the six comparisons exceeded the +5% limit. In four streams the excess reproduces in both series. This is an end-to-end server request on Windows, including transport. Isolating the cause requires a separate profile of history reading, build, and serialization.

The builder passed 39 synthetic cases without errors. Required blocks were preserved in 30/30 cases, six empty controls had no additions, and three overflow signals were reported. On 120 small sets the result matched the optimum of exhaustive search by coverage and size.

### Build and interface verification

`cargo fmt --all -- --check`, `cargo clippy --locked --offline -p xtask --all-targets -- -D warnings`, 278 xtask tests, and 19 Python checks passed. In addition, 55 Rust integration tests for the proxy, recovery, and access boundaries were run from previously built executables. The full Rust suite was not rebuilt at this stage.

WebUI passed type checking, the build, and 260 tests. Sizes were verified on Node 22.13.1 and 22.24.0. Initially the limits exceeded the API by 9 bytes, the initial load together with the API by 102, SessionsView by 154, ModelUsage by 588, and Proposals by 143. Session requests were moved out of the initial module, the receipt and subagent result are loaded on demand, and duplication in Proposals was reduced. The previous limits were kept. The new modules take 1.34 and 1.43 kB after gzip against limits of 1.5 and 1.6 kB. The Vite builder still warns about individual files larger than 500 kB after minification.

In Edge, 19 of 19 selected Playwright scenarios passed. An isolated database and a local test server were used. On a session card with 201 steps, the receipt written through the API and the budget-exceeded warning were verified. The absence of the proxy function on the server, subagent summaries, and mobile views were checked separately. These interface tests do not call models.

## 5. Reproduction

Use the [stand instructions](../../../eval/README.md#проверка-клиентов-codex-и-kimi) and a separate working directory. In the example, `$bin` contains the built executables, and `$out` points to a free directory for `target`. Only the command with `--live` consumes client quotas.

```powershell
$server = Join-Path $bin 'zam-server.exe'
$cli = Join-Path $bin 'zam.exe'
$xt = Join-Path $bin 'xtask.exe'
python -B -X utf8 eval/tools/dialogue_clients.py --server $server --cli $cli --output (Join-Path $out 'acl.json')
python -B -X utf8 eval/tools/dialogue_clients.py --server $server --cli $cli --output (Join-Path $out 'live.json') --live --agent kimi-code --agent codex --repeats 3 --codex-model gpt-6.3-astra --kimi-model k3.1-pro --kimi-test-home $testHome
python -B -X utf8 eval/tools/dialogue_http.py --server $server --repeats 50
foreach ($agent in 'codex','kimi') {
  foreach ($split in 'dev','holdout') {
    foreach ($arm in 'base','opt') {
      $flags = @()
      if ($agent -eq 'kimi') { $flags += @('--kimi-bin', (Get-Command kimi).Source) }
      if ($arm -eq 'opt') { $flags += @('--set','recall.dialogue_retrieval=true') }
      $name = "$agent-$split-$arm"
      & $xt eval --sessions --mode fts --split $split --hook-agent $agent @flags --server-bin $server --cli-bin $cli --out (Join-Path $out $name) --work (Join-Path $out "$name-work") --label acceptance
      if ($LASTEXITCODE) { throw $name }
    }
  }
}
```

## 6. Conditions for the next solution

1. On a new development sample, compare prefix preservation and compression at different history lengths. Check a short context that already contains all required information separately. When switching to compression, also account for cache loss. Preserving prohibitions and corrections is mandatory under any choice.
2. Measure requests after a theme change and after a tool failure. Account for the cost and latency of deferred hints. Check a cold start on an installed Kimi separately from copying the file.
3. Profile the recurring slowdown in the four streams and repeat both series. Confirm Linux CI separately. The available Windows environment has no WSL distribution and no local Docker. The remote branch was not published.
4. For each client, collect new independent paired outcomes with labeling of redundant input. Apply `dialogue_eval.py --client-episodes`. A minimum of 30 groups and 30 groups with a control without per-client memory need on its own does not guarantee a narrow interval. With zero regressions and equal group sizes, a risk upper bound below 2% requires at least 183 groups. Repeats of a single task and the previously opened TS-2 are not included here.
