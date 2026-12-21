# zam memory proxy, stage 1: enabling for the agent, project mode, session write (0.0.36)

[Documentation](../../README.md) · **English** · [Русский](../../specs/2026-12-07-memory-proxy-stage1.md)

Date: 2026-12-07.

**Basis:**
- Task k:01M966QQP1E8CBX44N64PKY3D8.
- Owner decisions:
  - A proxy between the agent and the model API — i:01M966PXDDEKGB9FF51RH1AJNK.
  - The proxy is enabled for the agent as a whole, globally on the machine. The context usage mode is set for the
    project in the UI, and the proxy handles requests according to the project mode — i:01M98AEZX5EW0VXN8CDPHBWFA5.
  - Enable at `zam init` if the option is set. Without the option, apply the administrator default. Until savings and quality are
    proven, default to off — i:01M98A0YCFEWMTV3ZF39MEWJM7.
  - Modes "Normal", "Compression by token limit", "Clean memory" — i:01M983FSJWE3Y8G1KJZ6V4RM0T.
  - Enable the proxy on subscription sign-in — i:01M984162ZEFXSP9V6P2TZ9000.
  - To the API — through the agent's own proxy, to the zam server — directly — i:01M982E7M6EP4A0DJ6ZCFW1X45.
  - The proxy can answer compression requests itself — i:01M984MM4EEZB98NZXA1MRSD1X.
  - A drop in quality is a reason to improve memory — i:01M984MP3XEMN9N34E1BQHX2JW.
- `docs/research/2026-12-07-memory-formed-context.md` research: sections 3–7 and 10.1, section 11 — the stage plan.
- Live probes: i:01M985A10KEF3A1S68NJA5BJP5, i:01M985PZ6SEEETCFJAWF82PCT1, i:01M9864VFVEH9RXPN0S4RNSA3C.
  i:01M986TMCDEPXSYS0ZTZWHA700, i:01M9877RRNE8V879JX9FY4YBBH, i:01M9882RKPE30VD3RP25YV5CQJ, i:01M988CP2YEEK9JXE0QCRH6PGX;
  Probe of the Claude address from project settings — pf-claude (section 4.1).
- Behavior sample — the `.tmp/research/mfc/probe/probe_proxy.py` trial proxy (outside git, Python, aiohttp).
- `файл:строка` links are given from commit `15d7b5fc` (branch m8.10, version 0.0.35-m8.10).

**Not goals of stage 1:**
- Changing requests: rebuilding, memory package, the proxy's compression response — stage 2. The "Compression by limit" and "Clean memory" modes are stored and displayed in stage 1, but behave as "Normal".
- Masking old tool outputs — stage 3.
- A/B testing of modes — stage 4.
- `zam claude|codex|kimi` wrappers: not needed when enabled globally. They may be needed later — for a one-off run through the memory proxy without enabling it.
- Codex WebSocket: the memory proxy returns 426 and the client switches to HTTP on its own (verified by probing).
- Desktop agent applications (Claude Desktop, the Codex application): they have their own routing settings.
- Kimi quota: `/usages` bypasses the memory proxy (section 3 of the report).

---

## 1. Goal and acceptance criteria

**Purpose.** The local `zam proxy` memory proxy sits between the agent (Claude Code, Codex, Kimi Code) and the model API:
- it is enabled for the entire agent on the machine — all agent sessions go through the memory proxy.
- For sessions connected to zam projects, it writes the session flow to memory: user requests, tool calls, final answers, exact token consumption, and quotas.
- It handles requests according to the project mode that the user selects in the WebUI. At stage 1 only "Normal" is active — the request and the response pass through unchanged.
- It passes sessions outside zam projects through transparently.

**Immediate value:**
- **Exact session flow recording** without parsing agent journals. These journals break when agents are updated.
  (i:01M942W6AJEK2V1TEF57KXGBBB);
- **Exact consumption** by agent, model, project, and session: fresh input, cache reads and writes, output, reasoning, and also the subscription quota.

**Foundation for stage 2:**
- routing of all agent requests through the memory proxy.
- knowledge of the project and its mode for each session.
- request classification.
- normalized step entries — the source of the memory package.
- state on disk.
- a request interception point.

**Acceptance criteria:**

| № | Criterion | How it is verified. |
|---|---|---|
| P1 | After `zam proxy enable`, all three agents work through the memory proxy in any directory when signed in via subscription: interactively, in `-p`/`exec` mode, Claude — and from the IDE extension. The user sees no difference. | Live verification (section 16.4). |
| P2 | The model response reaches the client byte for byte: SSE and JSON streams, and zstd/gzip compression, are preserved. | Integration test with a stub server, comparing sha256. |
| P3 | First-byte latency through the memory proxy is no more than +10 ms over the direct path (median, loop). | Measured in the integration test. |
| P4 | For a zam project session on the server there are the following steps: user request, calls (name, arguments, start and end of result), final response, usage. Secrets are masked. Sessions outside zam projects contain only consumption figures, without content. | Integration test with an injected secret, live verification. |
| P5 | Usage in entries matches the agent's own counters: `message.usage` Claude, `token_count` Codex, `usage.record` Kimi. | Live verification on a session of each agent, discrepancy 0. |
| P6 | The proxy is killed mid-turn → the supervisor restarts it within ≤ 2 s and the agent's turn completes. | Integration test and live verification (Claude repeats the request in ~177 s, i:01M986TMCDEPXSYS0ZTZWHA700). |
| P7 | After logging out and back in (reboots), the proxy works without any user action. | Live verification on Windows and Linux. |
| P8 | The proxy fails to start → the hook returns agents to the direct path and reports this once. The next session runs directly. | Integration test (port occupied by a foreign program). |
| P9 | `zam proxy disable` restores the agent settings to their previous values. If the user has not changed them, the files match the pre-enablement files byte for byte. | Test on copies of the settings of three agents. |
| P10 | A project mode changed in the WebUI takes effect from the next user request in an already running session, but not mid-turn. | Integration test. |
| P11 | The zam server is unavailable → the agent works as usual, entries accumulate on disk and are sent later. | Integration test. |
| P12 | The values `Authorization`, `x-api-key`, `cookie`, `chatgpt-account-id`, `x-codex-turn-state` and the proxy do not end up in the proxy journal or on the server. | Test searching for these values in the journal and in the request bodies. |
| P13 | `zam hook` cold start is no worse than before this stage (≤ 20 ms). The growth in `zam` size is recorded. | Measured before and after. |

---

## 2. Current state

**zam-cli:**
- A synchronous client without tokio, tracing and SQLite, in order to achieve a cold start of ≤ 20 ms (`crates/zam-cli/Cargo.toml:13`).
- HTTP — `ureq` 3 s `rustls`, without unpacking features (`Cargo.toml:50`).
- The client always connects to the zam server directly, with environment proxies disabled (`crates/zam-cli/src/client/mod.rs:363`);
- There is exactly one long-lived process — `zam mcp`: a stdio proxy over streams (`crates/zam-cli/src/cmd/mcp.rs`, `main.rs:2624`). This is the closest analogue of the memory proxy;
- Detached process run — `hook::procs::detach` (`crates/zam-cli/src/cmd/hook/procs.rs:248`).

**Hooks:** the agent is defined in `cmd/hook/mod.rs:154` (`Agent`, names `claude-code`/`codex`/`kimi-code`), the session — in `agent_session_from` (p. 1302). The session start event is `Kind::SessionStart` (p. 221). The session is registered on the `POST /api/v1/sessions` server (`api/mod.rs:430`). Codex hooks — in the project's `.codex/hooks.json` or `CODEX_HOME/hooks.json`. Kimi hooks — in the user-level `config.toml`, meaning they work in all directories.

The **session snapshot** is built from agent journals by the `cmd/hook/snapshot/{claude,codex,kimi}.rs` adapters:
- The model is `zam_core::snapshot::SnapshotData` (`crates/zam-core/src/snapshot.rs:209`), and it has no usage field;
- Masking before sending — `snapshot::mask_and_limit` (`cmd/hook/snapshot/mod.rs:580`), via `zam-secrets`
  (`mask_text`, `mask_flags`).

**There is no agent model usage accounting** on either the server or the client. There is only:
- `session_tokens` — how many tokens memory issued to the agent;
- `work_calls` — model calls for internal server operations.

Anthropic usage parsing is already written for server operations: `zam-server/src/works/anthropic.rs:158-180`.

**Settings:**
- **User-level** — `user_settings` (`crates/zam-server/src/api/user_settings.rs`); sample — the `ideas.mode` key (p. 135, 373). Flags are delivered to the client via the `hooks` field in the `/recall(session_start)` response;
- **Administrator-level** — `GET/PATCH /admin/settings` (`api/admin.rs:695`, `766`). The default sample for everyone is `preprocess.default_enabled` (M8.10 §17.5), in WebUI — `web/src/routes/Settings.svelte`;
- **A project has no settings of its own:** `solutions` (`migrations/system/0003_solutions.sql`) contains only the name, owner, and access;
- `zam init` receives the instruction block and settings fragments from the server via `GET /agent-setup`
  (`api/agent_setup.rs`, `cmd/init.rs:458`).

**Agent connection.** `zam init` writes:
- project-level agent settings;
- the user-level Kimi `config.toml` with a `config.toml.bak-zam` backup (`cmd/init/kimi.rs`).

There is no routing through the memory proxy anywhere.

**CLI tests:** `crates/zam-cli/tests/*.rs` on `assert_cmd`. There is an HTTP stub on `TcpListener` (`tests/common/mod.rs:301-347`) and a zam server in the test process (`tests/common/mod.rs:449`). A mock model server (Anthropic and OpenAI-compatible) exists only for the server: `crates/zam-server/tests/common/mock_model.rs`.

---

## 3. General schema

```
агент ──(маршрут из пользовательских настроек агента)──▶ zam proxy serve (127.0.0.1:7811) ──▶ API модели
  │                                                         │   ▲
  │ хук SessionStart: регистрация сессии (id → проект)      │   │ режим проекта (кэш 60 с)
  └──────────────▶ ~/.zeroaimemory/proxy/reg/ ──────────────┘   │
                                                            шаги, usage, квота ──▶ сервер zam
```

1. **Enabling** (`zam proxy enable`, `zam init --proxy`) writes the memory proxy address into the user's agent settings and sets up auto-start for the memory proxy. From that point on, all agent sessions on the machine go through the memory proxy (section 4).
2. The **zam hook** registers the session at session start in a connected project: session id → directory, solution, server (section 5).
3. The **proxy** looks up the registration by the session id from the request and decides:
   - a session of the zam project — project mode (section 6) and step entries (section 8);
   - a session without a registration — passed through transparently, only consumption figures are recorded.
4. The **supervisor** keeps the proxy running: autostart on login, restart on failure, checks via hooks, emergency fallback of agents to the direct path (section 9).

---

## 4. Enabling for an agent

### 4.1 What changes in the agent settings

| Agent | File | What is written | Verified |
|---|---|---|---|
| Claude Code | `~/.claude/settings.json`, key `env` | `ANTHROPIC_BASE_URL=http://127.0.0.1:7811/k/<key>/claude`; `CLAUDE_CODE_GATEWAY_HINT_HEADERS=1`; `127.0.0.1,localhost` is added to `NO_PROXY`. Amendment 2026-12-08, M9.1 T14: both keys are written, `no_proxy` and `NO_PROXY`, — each with its usual list of names (from the `env` settings, otherwise from the `enable` environment; if absent, the list of the other name) and the missing `127.0.0.1`, `localhost`: Claude Code reads `no_proxy` before `NO_PROXY` | the address from the `env` settings works on subscription login (probes P1–P11, pf-claude); the `env` settings override the process environment (`claude/docs/cc_env-vars.md:99-107`) |
| Codex | `CODEX_HOME/config.toml` (`~/.codex/config.toml` by default) | ChatGPT login — `openai_base_url = "http://127.0.0.1:7811/k/<key>/codex/backend-api/codex"`; API key login — `…/k/<key>/codex/v1` | ChatGPT login goes through `openai_base_url` (i:01M9882RKPE30VD3RP25YV5CQJ); the built-in Codex subscription routes are enabled only if the address ends with `/backend-api/codex` (`model-provider-info/src/lib.rs:716-722`) |
| Kimi Code | `<KIMI_CODE_HOME>/config.toml` (`hook::kimi_home`, `cmd/hook/mod.rs:211`) | provider `zam-kimi`, aliases `zam/<model>`; `default_model` → `zam/<прежняя модель>` | section 6.2 of the report; probe K6 (i:01M9877RRNE8V879JX9FY4YBBH) |

**Why for the agent as a whole and not for the project** — the owner's decision. For two of the three agents it cannot be done any other way:
- Codex forbids `openai_base_url`, `model_provider`, `model_providers` and `profile` in the project config
  (`PROJECT_LOCAL_CONFIG_DENYLIST`, `codex-rs/config/src/loader/mod.rs`);
- Kimi has only a user-level provider config (`app/bootstrap/bootstrap.ts:151`, `215`).

**Details per agent:**
- **Claude Code.**
  - The user's own `ANTHROPIC_BASE_URL` in `env` is kept as the upstream proxy address.
  - `ANTHROPIC_AUTH_TOKEN` and `ANTHROPIC_API_KEY` are not set, otherwise the subscription would be replaced (section 4.1 of the report).
  - If the project sets its own `ANTHROPIC_BASE_URL` in `.claude/settings*.json`, its sessions bypass the proxy. The hook
    sees this at registration and writes it to the journal. Amendment 2026-12-08, M9.1 T14: the check runs at
    `session-start`, a line in the project's `hooks.log` without an address; once per session, and if `session-start` did not reach
    servers — on first registration via a request (solution i:01M9B5DQ71EPKADBGVHSW6BCAN). Amendment 2026-12-08, review
    round: an empty value is still a string (the project key overrides the memory proxy address). The catalog is displayed.
    `CLAUDE_PROJECT_DIR` is not set — the project root. The memory proxy address (`localhost`, host case) is not taken into
    account. The string is written only after a successful registration write (solution i:01M9BM7MK4EZHS44K8J039758T).
  - The user's own `ANTHROPIC_BASE_URL` is taken from the `env` settings, and if it is not there — from the `enable` environment
    (with a warning if there is no value): the `env` settings override the environment after being enabled (amendment 2026-12-08,
    M9.1 T14).
- **Codex.**
  - The user's own `openai_base_url` is saved as the upstream address.
  - If a custom provider is selected (`model_provider` ≠ the built-in one), `openai_base_url` does not apply to it.
    `enable` warns about this.
  - The `enable` login type is determined by the `codex login status` command: it searches its output for the line "Logged in using ChatGPT"
    (`cli/src/login.rs:556`). The output itself is not printed and not written to the journal: when logging in by key, part of the key appears there.
    `auth.json` is not read. The address suffix is selected by login type: `/backend-api/codex` or `/v1`. The memory proxy displays the path unambiguously:
    `…/codex/backend-api/codex/*` → `https://chatgpt.com/backend-api/codex/*`, `…/codex/v1/*` →
    `https://api.openai.com/v1/*`. If the user later changes the login type, `zam proxy enable codex` rewrites the address.
  - Amendment 2026-12-08, M9.1 T14 — login type:
    - the user's own `openai_base_url` sets the address suffix as well, and `codex login status` is not run then;
    - no login — the `/v1` suffix and a warning to log in to Codex and repeat `zam proxy enable codex`;
    - `codex` (from `ZAM_CODEX_BIN`, otherwise from `PATH`) is not found, did not start, or did not respond within 10 s — code 1;
    - when the port or key changes, the addresses of enabled agents are rewritten with the previous login type, without
      `codex login status`.
  - `CODEX_HOME/.env` overrides the process environment (`codex-rs/arg0/src/lib.rs:272-300`). If `.env` sets a proxy,
    and its `NO_PROXY` does not contain a loop, `enable codex` stops and explains which line to add: the file
    contains secrets, and zam does not edit it.
- **Kimi Code.**
  - The `zam-kimi` provider is a copy of the managed subscription provider: `type`, link `oauth` (this is a link to
    the store, not a secret; `app/auth/authService.ts:614-621`). `base_url` points to the memory proxy:
    `/k/<key>/kimi/<host>/coding/v1`, where the host is taken from the `base_url` original provider.
  - The `zam/<model>` aliases are copies of the source aliases with `provider = "zam-kimi"` and the " (zam)" marker in `display_name`.
  - Explicit model selection without `zam/` (`kimi -m X`, `/model`) bypasses the proxy.
  - Kimi loopback addresses are always routed past the proxy (`_base/utils/proxy.ts:24,92-103`), `NO_PROXY` is not needed.
  - Amendment 2026-12-08, M9.1 T14:
    - The `base_url` of the `zam-kimi` provider is `/k/<ключ>/kimi/<хост><путь прежнего base_url>` (for a subscription the path is
      `/coding/v1`);
    - `default_model` is already `zam/…` — it is kept (user's choice); a model not from the subscription provider is not
      switched, and a warning is shown;
    - if there is no `[providers."managed:kimi-code"]` or its `base_url` — `enable kimi` refuses (code 1), while `enable` without
      an agent lets Kimi Code through with a warning;
    - edits to the `zam/…` aliases after enabling (the `overrides` threshold `zam init --compact` and others) are
      preserved on re-enabling; `disable` moves only those `overrides` into the subscription alias, and an alias with other edits
      is left in place (warning).

**General:**
- Editing is done through `serde_json`, preserving the order of keys (Claude) and `toml_edit` (Codex, Kimi). The `<file>.zam-proxy.bak` backup is made once, on first enabling. This is not `.bak-zam` `zam init`: that one is rewritten on every Kimi hooks edit and does not store state before enabling (amendment 2026-12-08, M9.1 T14).
- The previous values of the changed keys are stored in `~/.zeroaimemory/proxy/agents.json`.
- **`zam proxy disable`** restores the original values. If the user edited a key after enabling the feature, leave it unchanged and display a warning. Without user changes the file must match its original bytes exactly (P9).
- Amendment 2026-12-08, M9.1 T14 — the `<file>.zam-proxy.bak` copy:
  - if the file was changed between enabling and disabling, the copy is deleted and the rollback is done key by key;
  - `disable` deletes the copy in both cases (the Kimi Code copy may contain an API key);
  - if there is no settings file at `disable` — the agent is disabled, the copy stays on disk, and its path is in the report line.
- A repeated `enable` is idempotent. When the port or key changes, the addresses are rewritten.

### 4.2 Commands and `zam init`

- `zam proxy enable [claude|codex|kimi|all]` — without an argument — the agents found on the machine.
- `zam proxy disable [claude|codex|kimi|all]`.
- **`zam init --proxy on|off`:**
  - `on` — `enable` for the connectable agents;
  - `off` — do not enable. An already enabled setting is not turned off: this is a global setting;
  - **without the option** — by default the `proxy.default_enabled` administrator from the `GET /agent-setup` response. Until
    the administrator changes it, the `false` value is — the proxy is not enabled;
  - the resulting line is `zam init`: "Memory proxy: enabled | not enabled (server default) | already enabled".
    Amendment 2026-12-08, M9.1 T14: also "not enabled" (`--proxy off`, nothing to enable, enablement failed), "not enabled —
    retry with --yes" (agent files not confirmed) and "already enabled (proxy addresses not updated — retry with
    --yes)" (port or key changed, files not confirmed); if the agent is not on the machine — the line "<agent>: not found on
    machine — not enabled". An enablement failure with `--proxy on` — exit code 1 after the summary, without the flag — a warning.
- **The first enablement** of any agent sets up proxy autostart (section 9.2). Disabling the last agent removes autostart and stops the proxy.

### 4.3 Agent proxy

Owner decision i:01M982E7M6EP4A0DJ6ZCFW1X45 rev2. The proxy reaches the API through the proxy of the agent whose request it is:

| Agent | Proxy source (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, `NO_PROXY`) |
|---|---|
| Claude Code | `env` from `~/.claude/settings.json` (without our `NO_PROXY`); if it is not there — the proxy environment |
| Codex | `CODEX_HOME/.env`, then the proxy environment |
| Kimi Code | `<KIMI_CODE_HOME>/.env`, then the proxy environment |

Rules:
- **Only these keys are read from the files.** Values are not written to the journal and are not sent to the server.
- **Re-read** when the file modification time changes.
- **`NO_PROXY` of the agent** applies to the upstream host.
- **To the zam server — always directly**, as with the client (`client/mod.rs:363`).
- Amendment 2026-12-08, M9.1 T14:
  - for Claude Code — only `https_proxy`, `HTTPS_PROXY`, `http_proxy`, `HTTP_PROXY`, `no_proxy`, `NO_PROXY`, as in the
    Claude Code documentation: one proxy for all addresses — the first non-empty value in this order, `ALL_PROXY`
    is not used; `NO_PROXY` — without the `zam proxy enable` suffix;
  - for Codex and Kimi Code — by address scheme: `https://` — `HTTPS_PROXY`, otherwise `ALL_PROXY`; `http://` —
    `HTTP_PROXY`, otherwise `ALL_PROXY`;
  - only HTTP(S) proxies are supported, always tunneled via `CONNECT`; SOCKS or an unparseable proxy address — response
    502, the request does not go through the agent proxy;
  - `zam proxy enable` and `zam init --proxy` check the agent proxy with the same parsing (agent file, command environment,
    `NO_PROXY` for upstream addresses): SOCKS or an unparseable address — a warning without a proxy value, the agent is not
    enabled, the rest are enabled; an already enabled one stays enabled with a warning: its requests will receive
    a 502 response if the memory proxy sees the same proxy (decisions i:01M9B5DQ71EPKADBGVHSW6BCAN,
    i:01M9BM7MK4EZHS44K8J039758T).

---

## 5. How the memory proxy learns the session project

### 5.1 Registration via hook

The `zam hook` hook of the `SessionStart` event (and `UserPromptSubmit`, if registration is not yet present — for example, for a session started before enabling) in the connected project writes the `~/.zeroaimemory/proxy/reg/<blake3(агент:id сессии)[..16]>.json` file:

| Field | Contents |
|---|---|
| `agent` | agent name, as with hooks |
| `session_id` | session id from the hook input |
| `cwd`, `root` | session directory and solution root |
| `solution` | Solution GUID |
| `server` | server address (without token) |
| `modes` | project modes from the `/recall(session_start)` response, `hooks.proxy` field (section 6) |
| `at` | write time |
| `holdout` | a session in control group A/B always has the "Normal" project mode (amendment 2026-12-08, M9.1 T14) |

A file, not an HTTP request to the memory proxy: registration does not depend on whether the memory proxy is running, and it survives its restart. Writing the file takes less than a millisecond. The hook writes the file only if the agent is enabled in `agents.json`.

### 5.2 Session id in the request

| Agent | Where the id is in the request | Matches the hook id |
|---|---|---|
| Claude Code | `x-claude-code-session-id` header (`claude/docs/cc_llm-gateway-protocol.md:125`) | [verify during implementation — test on a live agent] |
| Codex | `x-codex-turn-metadata.session_id` | yes: both are `sess.session_id()` (`core/src/hook_runtime.rs:167`, `core/src/session/turn_context.rs:1207`) |
| Kimi Code | `prompt_cache_key` in the body | yes: `cacheKey = sessionContext.sessionId` (`agent/profile/profileService.ts:612`); verified live on 2026-12-09 — `session_<uuid>` of the hook (i:01M9DAZ9EMEYQSH7Y4NB45P2W5) |

Subagents: the Claude id of the session is shared with the main agent. Verified live on 2026-12-09 (Codex 0.174.0, Kimi Code 2.9.0,
i:01M9DAZ9EMEYQSH7Y4NB45P2W5):
- **Codex** — subagent requests carry the parent's `session_id` in `x-codex-turn-metadata` and `x-openai-subagent: collab_spawn`. Steps go into the parent session with class `subagent`. The subagent hook (in a trusted project) creates a child session `<родитель>:<поток>`.
- **Kimi** — the same `prompt_cache_key`, `agent_role` ≠ `main`. The hook creates a child session `<sid>:agent-0`.

If a subagent has its own id, it is found through the parent id: for Codex, `parent_thread_id` in `x-codex-turn-metadata`.

Correction 2026-12-09, final review: a Codex subagent with its own id and parent registration writes steps under its own id, but passes `parent` — the parent id — in the batch (section 8.3). The server creates its session as a child (`parent_id`), and it does not appear in the digest's "Last known state".

### 5.3 Session without registration

This is a directory outside the zam projects, disabled hooks, or a service request before the hook.

- The request is passed through transparently.
- Only usage numbers are recorded (agent, model, class, usage) — sent to the server by default from `~/.zeroaimemory/config.toml` as "outside the project", without content **[author's decision]**.
- Registration is re-checked on every request until it is found. The file is looked up by hash, and the lookup result is cached for 5 s.

The memory proxy deletes registrations older than 14 days with no requests.

Correction in 0.0.37-m9.1.1, live check on 2026-12-09 (D3, i:01M9D982YMEZ79CHNKFH2BV8E2).
- Codex in an untrusted project does not read the project `.codex/` — there are no hooks, and all session steps go "outside the project". `zam init --agent codex` warns if the user's `config.toml` Codex does not have `[projects."<корень git>"] trust_level = "trusted"` (or it is marked `untrusted`). `zam init --agent kimi` prompts for Kimi Code trust ("Trust and continue" or `KIMI_CODE_TRUST_WORKSPACE=1`).
- A model without hooks called `zam hook session-start` itself, with a fabricated id: sessions multiplied on the server, and the memory proxy found the registration of the wrong session. Now `zam hook … --agent codex` in the model command (there is `CODEX_TOOL_CALL_ID`) does nothing and prompts `zam recall`. Without MCP, recall is `zam recall session_start|recovery|prompt|post_tool|brief`. The `zam` commands from Codex write to the root session.
  `CODEX_SESSION_ID`.
- Creating a session project from the `cwd` of the request when there is no registration is not done in 0.0.37-m9.1.1: not every agent has `cwd`, and a wrong project is worse than "outside the project". Deferred in 0.0.37 (k:01M9DDZRNGEWMS4D0KT4TW8W2B).

---

## 6. Project mode

### 6.1 Storage and access

**The mode is set for the project and the agent** and belongs to the user: each participant in the solution has their own choice, because usage and subscription differ per person **[author's decision]**. It is stored under the key `user_settings` `proxy.project.<guid решения>`. Value: `{"default": "normal", "agents": {"codex": "memory"}, "limit_tokens": {"claude-code": 120000}}`, where:
- `default` — the mode for all agents of the project.
- `agents` — overrides for individual agents.
- Modes: `normal` — "Normal", `limit` — "Compression by token limit", `memory` — "Clean memory".
- `limit_tokens` — the limit for mode `limit`, since stage 2.

No key — "Normal".

**API:**

| Route | Who | What |
|---|---|---|
| `GET /api/v1/proxy/settings?solution=<guid>` | Any user token with access to the solution, including an agent token. | `{solution, modes: {claude-code, codex, kimi-code}, limit_tokens, available: ["normal"], rev}` — active modes |
| `PUT /api/v1/solutions/{guid}/proxy` | a WebUI session or a human token with access to the solution | `{default, agents, limit_tokens}` → 200 with the active modes. A mode outside `available` → 400 with an explanation |
| `/recall(session_start)`, field `hooks.proxy` | hook | the same `modes` — for the registration file |

Amendment 2026-12-08, M9.1 T14 — API by code:
- the `GET /proxy/settings` and `PUT` response also carries `default` and `agents` (the saved selection). `PUT` writes the selection in full, so editing a single agent without them would erase the other agents' overrides.
- `PUT` accepts only a WebUI session. Any token, including a human one, returns 403 «to change the mode, use WebUI: Solutions → Agent Context» (`zam proxy mode` prints the same hint, code 3). The body is parsed strictly: an unknown field returns 400.
- `hooks.proxy` — `{modes: {default, agents, limit_tokens}, available}`: the saved selection, not the active modes per agent.
- A `proxy.project.*` value the server cannot parse is read as «no selection».

At stage 1 `available = ["normal"]`, so saving a different mode is impossible (400). In WebUI the `limit` and `memory` modes are visible but unavailable. If a value still ends up in the store (for example after a rollback from stage 2), the memory proxy works as «Normal» and writes the line «mode … is not supported by this version» to the journal.

Amendment 2026-12-10, M9.2: stage 2 is implemented. `available = ["normal", "limit", "memory"]`, all three modes are available in the API and WebUI. `limit_tokens` applies to the `limit` mode. A mode unknown to the current version is still safely read as «Normal». `GET /api/v1/sessions/{id}/context` returns the session memory package for the new epoch.

**Administrator default** `proxy.default_enabled` (bool, default `false`) — in `GET/PATCH /admin/settings` following the `preprocess.default_enabled` pattern (`api/admin.rs`). It is delivered to the client in the `GET /agent-setup` response as the field
`proxy.default_enabled`.

### 6.2 When the mode takes effect

- The memory proxy takes the modes from the registration file, then refreshes them with a `GET /proxy/settings` request (cache 60 s per solution).
- **A new mode applies only at the turn boundary** — starting with the first request of a new user message. A mode change mid-turn is not applied: switching in the middle of an epoch loses the model's reasoning (i:01M9864VFVEH9RXPN0S4RNSA3C). The turn boundary is a change of the turn key: `x-claude-code-prompt-id`, `turn_id`, `user_input_id` (section 7.3).
- If the server is unavailable, the last known mode applies. If there is none, «Normal».
- Amendment 2026-12-08, M9.1 T14:
  - a refresh is ordered by any session request but runs on its own thread — requests do not wait for it. The refresh timeout is
    10 s.
  - a server without the `memory_proxy` flag (cache 10 min) or a 404 response to `GET /proxy/settings` — silently «Normal»,
    with no line in the journal.
  - a control-group A/B session (`holdout` registration) — always «Normal», with no mode request.

### 6.3 WebUI

- **«Solutions»** (`web/src/routes/Solutions.svelte`), and for each project — «Agent Context»:
  - Mode selection for all agents and replacements for Claude Code, Codex, and Kimi Code.
  - In stage 1, modes outside `available` are visible but unavailable, with a note that they "will appear in stage 2."
    Correction 2026-12-10, M9.2: all three modes are available, there are no locked variants.
- Administrator **"Settings"** (`Settings.svelte`) — "Memory proxy: enable when connecting a project" —
  `proxy.default_enabled`.
- **"Agent connection"** (`AgentSetup.svelte`) — how to enable the proxy (`zam proxy enable`, `zam init --proxy on`) and how to disable it.
- **Usage:**
  - On the session page — usage per step and the total.
  - On the main page — usage by agents and projects over 7 days.

  This can be deferred together with task 12.

  Correction 2026-12-08, M9.1 T14: both blocks are on the "Sessions" page. In the session card, a "Model usage" table per step and the total (if there are no steps, the section is absent). In the list, after "No session," "Model usage over 7 days" by agents and, when expanded, by projects. There is no separate block on the main page.
- **"Agent connection"** — an additional row: "Without `--proxy`, `zam init` follow the server default: the proxy is currently enabled | not enabled" (correction 2026-12-08, M9.1 T14).

---

## 7. Routes, forwarding, breakdown

### 7.1 Addresses

| The proxy path | Where the request goes |
|---|---|
| `/k/<key>/claude/...` | `https://api.anthropic.com/...` or the saved upstream user address |
| `/k/<key>/codex/backend-api/codex/...` | `https://chatgpt.com/backend-api/codex/...` or the saved user address |
| `/k/<key>/codex/v1/...` | `https://api.openai.com/v1/...` or the saved user address |
| `/k/<key>/kimi/<host>/...` | `https://<host>/...`. The host must match the one saved when enabling in `agents.json`, otherwise 403 — the proxy does not forward requests to arbitrary hosts. |
| `/_zam/health`, `/_zam/status`, `/_zam/drain` | Management. Only with the `X-Zam-Proxy-Key` header. |

The installation key is 128 bits, `~/.zeroaimemory/proxy/key`. An invalid key returns 403, an unknown prefix returns 404. An unknown path inside the agent route is passed through as is. For Claude, for example, this is `count_tokens` and `HEAD /api/hello`.

### 7.2 Forwarding

**Request:**
- Headers are passed as is, except hop-by-hop ones (`Connection`, `Keep-Alive`, `Proxy-*`, `TE`, `Trailer`,
  `Transfer-Encoding`, `Upgrade`);
- For Claude Code subscriptions, the original `Authorization`, `anthropic-version`, and all `anthropic-beta` values, including OAuth-capability and repeated headers, are passed through unchanged and without an allowlist. This also applies after the M9.2 context rebuild and when the original body is retried after 400/422. The proxy does not set the OAuth flag itself and does not replace subscription input with its own key.
- `Host` — upstream;
- `Content-Length` is recalculated;
- In stage 1 and in `normal` mode, forward every byte of the request body unchanged, including Codex zstd data. M9.2 correction on 2026-12-10. In `memory` mode, rebuild the body for a new turn from the unchanged prefix, the memory packet and the current tail. On API status 400 or 422, retry once with the original body.

**Response:**
- Status and headers — as is, except hop-by-hop;
- Body — streamed without unpacking (section 10.1). Amendment 2026-12-10, M9.2: in `limit` a compression request may receive a local SSE from the memory proxy in the agent protocol instead of the API response.

**The rest:**
- `Upgrade: websocket` — respond with 426, Codex switches to HTTP SSE on its own (probe c1-codex).
- Timeouts: connection 30 s, no overall deadline for the body (SSE streams run for minutes).
- When the client closes the connection, the memory proxy closes the upstream connection.

### 7.3 Classification (probes from section 10.1 of the report)

| | Claude Code | Codex | Kimi Code |
|---|---|---|---|
| Session | `x-claude-code-session-id` | `x-codex-turn-metadata.session_id` | `prompt_cache_key` |
| Turn | `x-claude-code-prompt-id` | `x-codex-turn-metadata.turn_id` | `x-msh-client-metadata.user_input_id` at `step_reason=turn_start` |
| Class | `x-claude-code-request-class`: `main`, `subagent`, `auxiliary`, `compaction`, and others | `x-codex-turn-metadata.request_kind`: `turn`, `compaction`; subagent — `x-openai-subagent` | `x-msh-client-metadata`: `agent_role`; `step_reason`: `turn_start`, `tool_results`, `compact` |
| Subagent | `x-claude-code-agent-id` | `x-openai-subagent` (value — run type, `collab_spawn`) | `agent_role` ≠ main (verified 2026-12-09) |
| Compression request | class `compaction` (and manual `/compact`) | the last element of `input` — `compaction_trigger` | `step_reason=compact` |

The class headers at Claude Code include `CLAUDE_CODE_GATEWAY_HINT_HEADERS=1` (section 4.1). An unknown class is stored as the original string (for example, `session_title`): parsing does not fail, and the "write — read" round trip preserves the value (`RequestClass::Other`, amendment 2026-12-07, M9.1 T0).

### 7.4 Parsing the response copy

The response is parsed both as an SSE stream and as plain JSON. A compressed response copy (gzip, br, zstd) is unpacked only for parsing.

| Protocol | Text and calls | Usage | Quota |
|---|---|---|---|
| Anthropic Messages | `content_block_*`: blocks `text`, `tool_use` (name, `input_json_delta`), `stop_reason` | `message_start.message.usage`: `input_tokens`, `cache_read_input_tokens`, `cache_creation.ephemeral_5m/1h_input_tokens`; `message_delta.usage.output_tokens` | headers `anthropic-ratelimit-unified-*` |
| OpenAI Responses (Codex) | `response.output_item.done`: `message`, `function_call`, `custom_tool_call`, `local_shell_call` | `response.completed.response.usage`: `input_tokens` (with cache), `input_tokens_details.cached_tokens`, `cache_write_tokens`, `output_tokens`, `output_tokens_details.reasoning_tokens` | `x-codex-primary-used-percent`, `x-codex-secondary-used-percent`, `x-codex-plan-type`, and other `x-codex-*-window-*`/`*-reset-*` |
| Chat Completions (Kimi) | `delta.content`, `delta.tool_calls`. `reasoning_content` is not written | last chunk: `prompt_tokens`, `cached_tokens`, or `prompt_tokens_details.cached_tokens`, `completion_tokens`, `completion_tokens_details.reasoning_tokens` | none (`/usages` bypasses the memory proxy) |

Unified `Usage`:
- `input_fresh` — fresh input.
- `cache_read`;
- `cache_write_5m`;
- `cache_write_1h`;
- `output`;
- `reasoning`.

For Responses and Chat, fresh input is calculated as `input` minus `cached`. Fields absent from the provider are treated as 0.

The quota is stored as a set of name-value pairs: header names without secret values. Only known fields are normalized into percentages and reset time **[author's decision]**.

Parsing scratch memory is bounded (amendment 2026-12-08, M9.1 T14):
- Claude and Kimi response text accumulates only up to the `ANSWER_MAX + MASK_MARGIN` step head (32 KiB + 4 KiB) across all text blocks combined. Truncation occurs at a UTF-8 character boundary, and subsequent text chunks are skipped. This is not `partial`: the step receives the same head.
- Call arguments accumulate in full: the file path is extracted from them.
- The Codex SSE event is held in full, within `COPY_MAX` limits.

Measurement i:01M9B3AGQ1EDJ9XFSXQRKPFB6X, solution i:01M9B3B7BMEQHB2TWPZSPPYNYS.

Amendment 0.0.37-m9.1.1, live verification 2026-12-09 (D1, i:01M9D9P8JEEN49YWSBQSGZ01NM):
- Codex receives an SSE stream without `Content-Type` from ChatGPT input, and Codex accounting through the memory proxy was empty. Without `Content-Type` or with a different type, the body type is determined by its beginning (uncompressed — first bytes, compressed — after decompression): whitespace and BOM are skipped, `{` or `[` — JSON, `:` comment or `event:`, `data:`, `id:`, `retry:` field — SSE. Everything else (proxy page, empty body) is not parsed.
- A 2xx response that is neither SSE nor JSON is a `partial` step: consumption is unparsed, and the step's zero consumption is incorrect.
- Writing to the Responses cache: `cache_write_tokens` with `cache_write_tokens_details` breakdown — `ttl_30m_tokens` in `cache_write_5m`, `ttl_12h_tokens` in `cache_write_1h`, remainder without breakdown — in `cache_write_5m`
  (i:01M9DAZBSWETYT94V6Z93SW4ZD).

### 7.5 History delta

The agent request carries the entire history, but only new items need to be written. For each session and branch, the memory proxy stores the history item count and its prefix hash in `sessions/<hash>.json`. A branch is either the main agent or a subagent by its id.

**How new items are identified:**
- New items are those after the saved count: user messages or tool results.
- If the prefix hash does not match, this indicates client-side compression, `/rewind`, or `/resume` on another machine. In that case the step is marked `history_reset`, only the latest user message is written, and the state is updated.
- Claude tail directives `{role:"system", content:[]}` are skipped when searching for the last request (i:01M9864VFVEH9RXPN0S4RNSA3C, item 5).

**How the turn is parsed:**
- The turn result is the model's reply after the last call.
- The reply before a call is the input one (i:01M9882RKPE30VD3RP25YV5CQJ, trap 1).
- Call results arrive in the next request and are matched to calls by id: `tool_use_id`, `call_id`,
  `tool_call_id`.

Fix 0.0.37-m9.1.1, live check 2026-12-09 (D2, i:01M9DAB8N1EZQTZ20RPKQ2PZGE):
- After `resume`, Codex sends `reasoning` elements from earlier history with an extra `"content": null` key — the prefix hash did not match, and the step incorrectly received `history_reset`. The canonical form of an element for hashing omits keys whose value is `null`.
- The client closed the connection immediately after the final response event (`response.completed`, `message_stop`, `[DONE]`) — parsing is complete, the step is not `partial`. A break before the final event is `partial`, as before.

---

## 8. Writing to memory

### 8.1 Step

One request to the model in a project session is one step. `zam_core::proxy::Step` fields:

| Field | Contents |
|---|---|
| `seq` | step number within the session; strictly increasing, tracked by the memory proxy |
| `agent` | agent name, as with hooks (`cmd/hook/mod.rs:154`) |
| `class` | request class (section 7.3) |
| `sub_id` | subagent id, if any |
| `turn_key` | agent turn key |
| `mode` | active project mode |
| `model` | model from the request body |
| `started_at`, `ms` | start time and duration |
| `status` | response code |
| `partial` | parsing not completed (parse error, break) |
| `prompt` | new user request: up to 32 KB, without `<system-reminder>` blocks, the agent's own insertions, and memory links |
| `calls[]` | name; arguments up to 2 KB; result — first and last 2 KB, full length, first 16 characters of sha256; error flag |
| `answer` | final model text, up to 32 KB |
| `history_reset` | flag indicating that the client reset the history |
| `usage` | unified `Usage` |
| `quota` | "name — value" pairs |

Rules:
- **Content** (`prompt`, `calls`, `answer`) is written for classes `main` and `subagent`. For the remaining classes, only metadata and usage.
- **Masking** — as in the snapshot (`cmd/hook/snapshot/mod.rs:580`): `mask_text` for each text field, plus `mask_flags` for commands, then size limits.

### 8.2 Sending

**Queue:**
- a separate thread;
- a batch — up to 64 steps or once every 2 s;
- sending — `POST /api/v1/sessions/{id}/steps`.

**If sending fails:**
- steps go into an on-disk spool, up to 64 MB total. Beyond the limit, older entries are discarded with a counter in `/_zam/status`. During the trim of the sent prefix, the file offset (`cut_head`) is cut and the remainder is rewritten into a temporary file alongside, so the on-disk spool temporarily takes up to 2× the limit (amendment 2026-12-08, M9.1 T14);
- retry — with an increasing pause up to 5 min;
- at startup the memory proxy resends the spool;
- a spool entry is resent only to its own server (the server address is recorded in the entry). If the project server has changed, entries for the old server are discarded with a line in the journal and a counter `dropped` (amendment 2026-12-08, M9.1 T14).

The memory proxy finds the **server and token** by `root` registration — the same `locate::resolve` and `locate::find_solution` as the CLI (`crates/zam-cli/src/locate.rs:410`, `780`). The token is not transmitted either in the registration or over the control channel.

### 8.3 Server

**`crates/zam-store/migrations/user/0028_proxy_steps.sql` migration:**
- `session_steps`:
  - fields: `session_id`, `seq`, `agent`, `class`, `sub_id`, `turn_key`, `mode`, `model`, `started_at`, `ms`,
    `status`, `partial`, `prompt`, `calls` JSON, `answer`, `history_reset`, usage fields, `quota` JSON;
  - `UNIQUE(session_id, seq)`: resending a batch does not create duplicates;
- `model_usage_daily`:
  - fields: `day`, `agent`, `model`, `class`, `solution` (empty — "outside the project"), `requests`, `errors`, and six fields
    usage;
  - updated in the same transaction as the step insertion;
- `agent_quota` — the latest observation for each agent: time and pairs.

**API** (routes next to `api/mod.rs:430-447`):

| Route | What it does |
|---|---|
| `POST /api/v1/sessions/{id}/steps` | `{agent, solution?, steps:[…]}` → `{accepted, duplicates}`. Creates a session if one does not exist, as `POST /sessions`. Available to the agent token. |
| `POST /api/v1/usage/models` | Session spend figures "outside the project": `{rows:[{day, agent, model, class, requests, errors, usage}]}` — the agent in each row, one batch carries rows from different agents (amendment 2026-12-07, M9.1 T0). |
| `GET /api/v1/sessions/{id}/steps?since_seq=&limit=` | Session steps. |
| `GET /api/v1/sessions/{id}/context` | M9.2: `{version: 1, pack, through_seq, sha256, tokens, truncated}` — a package of up to 6000 tokens from steps, tasks, solutions, and pitfalls. |
| `GET /api/v1/usage/models?from=&to=&agent=&solution=&group=day\|model\|solution\|session` | Agent model spend. |
| `GET /api/v1/usage/quota` | Latest quota observations. |

Amendment 2026-12-08, M9.1 T14 — responses and fields by code:
- `POST …/steps` → `{accepted, duplicates, renumbered, warnings?}`: a step with an occupied number but different content is written under the next session number (`renumbered`). `warnings: ["secrets_masked"]` — the server found and masked secrets in step texts on its own. The body is up to 16 MiB, otherwise 413.
- `POST /usage/models {rows, batch_id?}` → `{accepted, duplicate}`: a batch with an already accepted `batch_id` (the server remembers the key for 7 days) is not added a second time.
- `GET /usage/models` without `group` — `day`, without `to` — today, without `from` — 7 days by `to`.
- `GET /sessions/{id}/steps` — `limit` 1–500, default 200 (in 0.0.40 the limit and default were lowered to 64 to limit repeated secret scanning on issuance).

Amendment 2026-12-09, final review:
- The `POST …/steps` body — `{agent, solution?, parent?, steps}`. `parent` — the parent session id (section 5.2): a new session is created with `parent_id` even if the parent does not yet exist on the server. A parent that is not valid as a session id or equals the session itself is skipped without rejection. For an existing session, the parent is not changed.
- The memory proxy truncates the model and request class to 128 characters (server limit): otherwise the server rejects the entire batch.

The `memory_proxy` flag (`features` flags are written with underscores) is added to `FEATURES` (`api/health.rs:31`) and to the `docs/api-compat.md` table. It covers all routes of the stage: steps, spend, quota, project modes.
`proxy.default_enabled`.

### 8.4 Snapshot from memory proxy entries.

This is the stage cutoff line. If a session has memory proxy steps, the server builds the `prompts`, `files`, and `commands` fields of the `SnapshotData` snapshot from them. Tool names by agent — as in the `cmd/hook/snapshot/*` adapters. A snapshot from the agent journal sent by the hook supplements the snapshot from the steps but does not replace it. If task 13 does not make it into the release, the snapshot stays as before (from the journals).

Correction in 0.0.37-m9.1.1, live check on 2026-12-09 (D4, i:01M9DAY736EXBAKDNK8JR477FQ). The `GET /sessions` session list derived `snapshot_at` solely from the hook snapshot, so WebUI displayed sessions that only had steps as missing a snapshot. `snapshot_at` now uses the later of the hook snapshot and the start of the most recent step with content (`sessions.last_step_at`), matching `taken_at` in `GET /sessions/{id}/snapshot`.

---

## 9. Supervision: the memory proxy always runs.

The route is specified in the agent settings. This means that if the memory proxy is not running, the agent cannot reach the model:
- Claude retries the request for about 177 s, then fails (P10).
- Codex retries 4–5 times.
- Kimi — 10 times (section 3 of the report).

Therefore memory proxy availability is part of the stage, not an improvement.

### 9.1 Processes

- **`zam proxy run` — supervisor.** Launches `zam proxy serve` as a child process and:
  - restarts it on an error or crash exit — immediately, then with delays of 1, 2, 5, 10, 30 s;
  - checks `/_zam/health` every 10 s. Three consecutive misses — the child process is killed and launched again
    (protection against hanging);
  - single instance — exclusive lock `~/.zeroaimemory/proxy/run.lock` (`File::try_lock`, Rust
    ≥ 1.89; the project uses 1.92).
- **`zam proxy serve`** is the proxy itself. It holds the `serve.lock` lock and the port.
- **A clean exit** of `serve` (code 0, triggered by `zam proxy stop`) also terminates the supervisor.
- Amendment 2026-12-08, M9.1 T14:
  - `zam proxy stop` terminates the supervisor from `run.json` itself, and `serve` closes the listener (`POST /_zam/drain`) and
    exits, finishing service of open responses. Only processes identified by name and creation time from
    `run.json`;
  - a failure also counts as `serve`, which did not receive `ready` within 5 s; a 503 response to `/_zam/health` means alive; `serve`,
    having run for 2 min, resets the failure count and the delays;
  - if `serve` closed the listener (`drained`) — the supervisor immediately launches a new one; `serve` the previous supervisor (code 4)
    is brought under supervision.

### 9.2 Autostart at login

Installed on the first `enable` and removed on the last `disable`. Does not require administrator rights.

| OS | Method |
|---|---|
| Windows | `zam-proxy` value in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`: `zam proxy run --background`. The console window is not shown: [verify at implementation — `conhost.exe --headless` or restarting itself via `procs::detach` with `CREATE_NO_WINDOW`] |
| Linux | user systemd service `~/.config/systemd/user/zam-proxy.service` (`Restart=always`), `systemctl --user enable --now`. Without systemd — only hook-based checks (section 9.3) |
| macOS | not available at stage 1: `zam` for macOS is not released (`zam_core::version::PLATFORM = "unknown"`), there is no macOS in CI. The supervisor is started by hooks (section 9.3) |

Amendment 2026-12-08, M9.1 T14 — as implemented:
- **Windows** — `"<SystemRoot>\System32\conhost.exe" --headless "<zam>" proxy run --background` value via `reg.exe` (`SystemRoot` is revealed when enabled, no variable — `C:\Windows`): live check on Windows 11 — with `--headless` there are no visible windows, without it there is one;
- **Linux** — service in `$XDG_CONFIG_HOME/systemd/user` (otherwise `~/.config/systemd/user`) with `Restart=always`, `RestartPreventExitStatus=0 1` (0 — the supervisor is already running or the proxy is stopped, 1 — emergency fallback) and `KillMode=process`: stopping the service does not break `serve` threads;
- Without systemd (`systemctl --user` is absent or not working) and on other OSes there is no autostart — hooks bring up the watchdog (section 9.3);
- Each enable (`zam proxy enable`, `zam init --proxy`) installs autostart. Disabling it shuts down the last agent and triggers the fallback (section 9.4).

The server's service code (`zam-server service …`: Windows SCM, systemd) does not apply: it installs a system service and requires administrator rights. The proxy is a user process.

### 9.3 Hook-based check

The `SessionStart` and `UserPromptSubmit` zam event hooks check the watchdog whenever at least one agent is enabled:
- They try to acquire `run.lock` without waiting.
- If they acquire it, there is no watchdog: the lock is released and `zam proxy run` is launched detached (`procs::detach`).

This takes less than a millisecond and involves no network. No connection to a port is used: on Windows, connecting to a closed port makes the loopback wait for SYN retries for about 2 s. Measurement on Windows 11 — 10 out of 10 failures, median 2040 ms, i:01M9B19FVCE4H889F3H4K5DCAZ (amendment 2026-12-08, M9.1 T14).

### 9.4 Fallback to the direct path

If `serve` fails to come up 5 times in a row within 2 min (the port is occupied by another program, the executable is broken), the watchdog writes `~/.zeroaimemory/proxy/failed.json` with the reason and exits. The nearest zam hook, seeing this file:
- Runs `zam proxy disable --auto` — the agents return to the direct path.
- Reports the reason and the `zam proxy enable` command to the user once.

The current session may not wait for the response (Claude waits up to ~3 min). The next one works directly. Without hooks (directory outside zam projects, Kimi without hooks), any subsequent `zam` command that sees `failed.json` performs the fallback.

Amendment 2026-12-08, M9.1 T14 — as implemented:
- If there is no `zam proxy disable --auto` command, the fallback is internal, the same one used by `disable`. The reason is written to the agent in `agents.json` (`auto_disabled`), and `failed.json` is renamed to `failed.handled.json`.
- The watchdog removes autostart along with `failed.json`. While `failed.json` exists, the watchdog is not started (code 1).
- The fallback is performed by the `session-start` and `prompt` hooks and by any human command, not only without hooks. Not performed by: service runs (`zam hook …` for other events, `zam mcp`, `zam proxy serve|run`, `zam update --background`, `zam code sync --background`), while `zam status` and `zam proxy status` only display the state.
- The `agents.lock` hook waits no longer than 200 ms: if busy, the next hook or command performs the fallback. If not all could be restored — the note names the switched ones and the remaining ones, and `failed.json` stays until the next time.
- If there were no enabled agents, there is no note. A command whose stderr is not a terminal, and the control-group hooks of Codex and Kimi Code, do not show the note — it is shown by the nearest hook outside the control group or by a command in the terminal (`noted` in `failed.handled.json`).
- `zam proxy enable` and `zam init --proxy` remove `failed.json` before writing the agent settings.

Correction in 0.0.37-m9.1.1, live check on 2026-12-09 (D7, i:01M9DDS3YJEAH8JBCSJX42R917).
- Kimi Code 2.9.0 rereads `config.toml` on every change, and a full byte-level file rollback mid-session broke it: the `zam-kimi` provider disappeared. The Kimi fallback does not remove the provider but switches its `base_url` to the subscription address (`retargeted` in the agent entry in `agents.json`). A running session goes directly, and a new one does too.
- `zam proxy disable` performs the full byte-level rollback and removes `auto_disabled`. `zam proxy enable` first rolls the file back after such a switch, then enables it again.
- The fallback note is addressed: to the command's terminal, to the hook's session, or to no one (`shown_in` in `failed.handled.json`). It is considered shown once a second hook of the same session confirms the session is alive. Otherwise it is shown by the nearest hook of another session or by a command in the terminal. The status line suggests "clear the mark: zam proxy disable <agent>".
- A fast failure in a session where the proxy has crashed (session A) is not resolved: the session already holds the proxy address until the agent rereads the settings. Kimi rereads them on its own, Claude Code and Codex do so on a new session.

### 9.5 Updating `zam`

After the executable file is replaced (`cmd/update/replace.rs`), `zam update` invokes `zam proxy restart`:
1. `serve` closes the listener on `/_zam/drain`.
2. The supervisor launches the new `serve` from the new file, and it takes over the port.
3. The old `serve` waits for active threads (up to 10 min) and then exits.

The supervisor itself remains the old version until the next sign-in. It only launches processes by the file path, so this has no effect.

---

## 10. Memory proxy architecture

### 10.1 Inside `zam`, without tokio

The proxy is part of the `zam` executable (`zam proxy run|serve` subcommands). It uses threads like `zam mcp` **[author's decision]** (section 13). Its components are listed below.
- **Listener:** HTTP/1.1 on `std::net::TcpListener`, `127.0.0.1` only, header parsing via `httparse` (already in the dependency tree).
  - Supported: keep-alive, request body with `Content-Length` and `chunked`.
  - Limits: headers up to 64 KB, body up to 256 MB, up to 256 connections, one thread per connection.
- **Upstream forwarding:** `ureq` 3 (`rustls`).
  - There is no decompression feature, so response bytes pass through as-is.
  - The agent proxy connects through `ureq::Proxy` (CONNECT for https).
  - A status is not converted to an error (`http_status_as_error(false)`), and redirects are disabled.
- **Response to the client is streamed.** Each chunk of the body read is immediately written to the client: in `chunked` format or with `Content-Length` if that is what the server sent.
- **Copy offloading.** A copy of the same chunk goes to the protocol parser in the same thread, with a bounded buffer. The parser does not block the thread: on a parse error it is disabled for the remainder of the response, and forwarding continues.
- **Writing to memory** uses a separate thread with a queue (section 8.2).
- The **interception point** (section 11) is called before upstream forwarding.

Cold start for the remaining commands is unchanged. Only the registration file write and an attempt to acquire the lock are added to the hooks.

### 10.2 Modules

Protocol-neutral types live in `zam-core` (new `zam_core::proxy` module) and are also used by the server:
- `RequestClass`;
- `Step`;
- `Usage`;
- `Quota`;
- `ProxyMode`;
- `ProjectModes`.

Client:

| Module | What it does |
|---|---|
| `crates/zam-cli/src/cmd/proxy/mod.rs` | `zam proxy run\|serve\|stop\|restart\|status\|enable\|disable\|mode` subcommands |
| `cmd/proxy/listen.rs` | HTTP/1.1 intake, limits, keep-alive |
| `cmd/proxy/control.rs` | `/_zam/*`, installation key, `run.json` |
| `cmd/proxy/route.rs` | Path parsing, upstream address by agent |
| `cmd/proxy/upstream.rs` | Upstream forwarding, header filter, 426 |
| `cmd/proxy/net.rs` | Proxy agent and `NO_PROXY` sources (section 4.3) |
| `cmd/proxy/classify.rs` | Session, turn, request class (section 7.3) |
| `cmd/proxy/tap/{anthropic,responses,chat}.rs` | Parsing the response copy: text, calls, usage, quota |
| `cmd/proxy/step.rs` | History delta, `Step` build, masking and limits |
| `cmd/proxy/project.rs` | Session registrations, project modes, turn boundary |
| `cmd/proxy/record.rs` | Send queue, spool, server and token by `root` |
| `cmd/proxy/state.rs` | Session state on disk (stage 2 placeholders) |
| `cmd/proxy/supervise.rs` | Supervisor, locks, `failed.json` |
| `cmd/proxy/autostart.rs` | Autostart: Run, systemd user |
| `cmd/proxy/agents/{claude,codex,kimi}.rs` | `enable`/`disable`: editing agent settings, `agents.json` |
| `cmd/hook/proxy.rs` | Hook: session registration, supervisor check, emergency fallback |

### 10.3 Directories and files

- `~/.zeroaimemory/proxy/key` — installation key. Permissions — owner only. On Windows — profile ACL.
- `~/.zeroaimemory/proxy/agents.json` — enabled agents, previous values of changed keys, enable time.
- `~/.zeroaimemory/proxy/run.json` — supervisor pid and `serve`, port, version, start time.
- `~/.zeroaimemory/proxy/{run,serve}.lock` — locks.
- `~/.zeroaimemory/proxy/failed.json` — emergency fallback reason.
- `~/.zeroaimemory/proxy/reg/` — session registrations (section 5.1).
- `~/.zeroaimemory/proxy/sessions/` — session state. Format with `v` field.
- `~/.zeroaimemory/proxy/spool/` — unsent steps.
- `~/.zeroaimemory/logs/proxy.log` — journal in `hook::log_line` style (`cmd/hook/mod.rs:940`): 1 MB rotation in `.log.1`, shapes only, no texts or header values.
- **Settings** — `[proxy]` in `~/.zeroaimemory/config.toml`: `port` (default 7811).
- Amendment 2026-12-08, M9.1 T14 — additional files: `agents.lock` (concurrent `enable` and `disable` wait for each other up to 10 s, hook — up to 200 ms), `failed.handled.json` (processed `failed.json` with `noted` mark), `spool/usage.jsonl` (session usage batches outside projects with `batch_id`). Installation key — 32 hex characters. On Unix, permissions 0600.

---

## 11. Stage 2 placeholders

Amendment 2026-12-10, M9.2: the placeholders listed below were used by the stage 2 implementation. The interception point rebuilds context and responds to compaction locally. Epoch state and Codex packets survive restart. `GET /sessions/{id}/context` assembles a packet from recorded steps and solution memory. Double delivery of the same content via hooks and packet remains a separate limitation: this stage does not change the hook protocol.

Historical description of stage 1:

Stage 1 lays down interfaces only. Behavior does not change:
- **Interception point.** `intercept(&Request, &SessionState, mode) -> Option<Response>` is called before upward delivery for project sessions with a mode other than `normal`. In stage 1, no such modes exist in `available`.
- **Session state on disk** (`state.rs`, `v` field). Reserved for:
  - epoch: anchor, head, packet byte-for-byte, hash of the first message.
  - packet store by id — for `zam-pack:<id>` labels in the `compaction` element at Codex (i:01M9882RKPE30VD3RP25YV5CQJ).

  Probes showed that all of this must survive a memory proxy restart (i:01M9864VFVEH9RXPN0S4RNSA3C).
- **Compaction request detection** for three agents (section 7.3) and a per-turn compaction counter — for the loop guard.
- **`session_steps` steps** — packet source: "request → calls → result", unfinished turn with results.
  (i:01M9877RRNE8V879JX9FY4YBBH).
- **Project mode in registration and in `hooks.proxy`.** Starting from stage 2, hooks do not deliver into context what is already in the packet (section 7.4 of the report, "no double delivery").

---

## 12. Security and fault tolerance

**What it protects:**
- The memory proxy listens only on `127.0.0.1`.
- The agent route requires the installation key (128 bits). The key is stored only in agent user settings and in the zam directory. A browser page cannot guess it and send a request through the memory proxy.
- Administrative paths require the key in the header.

**What the memory proxy does not do:**
- It does not add credentials and does not intercept TLS: upstream TLS goes through `rustls`, and to the client it is HTTP over loopback.
- Does not write to the journal and does not send: `Authorization`, `x-api-key`, `cookie`, `chatgpt-account-id`, `x-codex-turn-state`, proxy values, `oauth` links.
- Does not modify files containing secrets (`.env` of agents).

**What remains:**
- Step entries are masked (section 8.1).
- Another local user without a key cannot reach the memory proxy. Even with a key, the user connects with their own credentials and does not write into someone else's memory: registrations and tokens are stored in the owner's profile.
- The loopback port is shared across all users of the machine. Until the memory proxy is running (before autostart, after `zam proxy stop` or a failure, between restarts), another user's process can occupy the port and receive authorization headers and the routing key from agents. The memory proxy is designed for a single-user machine. The protection — challenge-response verification and `SO_EXCLUSIVEADDRUSE` on Windows — is task 0.0.37-m9.1.1 (amendment 2026-12-09, final review).

**Failure behavior:**

| Failure | Behavior |
|---|---|
| `serve` has crashed or hung | The supervisor restarts it within ≤ 2 s. Clients retry the request. |
| The supervisor is not running | The hook starts it (section 9.3). After sign-in — autostart. |
| `serve` does not come back up | Fallback to the direct path (section 9.4) |
| The zam server is unavailable | Spool to disk and resend later. Mode — last known. |
| Response parsing error | Forwarding continues, the step is marked `partial` |
| Upstream error (network, 5xx) | The client receives it as-is. Without the memory proxy the result would be the same. |
| Disk full | Writes are disabled, forwarding continues, a line is logged in the journal |
| `zam` update | Section 9.5 |

---

## 13. Decisions and rejected items

1. **Enable for the agent as a whole, mode — per project** — the solution of owner i:01M98AEZX5EW0VXN8CDPHBWFA5.
   - **Rejected** enabling per individual project via the project config: Codex forbids a model address in the config
     of the project, and Kimi has no project config (section 4.1).
   - **Rejected** wrappers as the main path: they do not work during a normal agent run or in the IDE.
2. **Memory proxy inside `zam`, on threads** **[author's decision]**.
   - **In favor:**
     - the zam-cli rule "no tokio — cold start ≤ 20 ms" (`Cargo.toml:13`);
     - precedent — `zam mcp` on threads;
     - load — a single user, dozens of connections;
     - a single executable and the same delivery and update process.
   - **Rejected:**
     - tokio, hyper and hyper-rustls in zam-cli: violates the rule and pulls in a second TLS stack;
     - a separate `zam-proxy` executable: a second delivery and update on all platforms.
   - **Revisit** if the P3 and P13 measurements or the load show a bottleneck.
3. **The session project comes from registration via a hook by session id** **[author's decision]**.
   - **Rejected:**
     - extracting `cwd` from the agent's system prompt is fragile and depends on the client version;
     - run labels in the address require wrappers;
     - HTTP registration at the memory proxy depends on whether it is running.
4. **Supervisor inside the same `zam`, with user autostart.** A system service was rejected: it requires administrator rights, while the memory proxy works with the user's files and credentials.
5. **Mode — per user, per project** **[author's decision]**. Spend and subscription are separate for each participant. A shared project mode for all participants was rejected.
6. **Change the mode only at a turn boundary**: switching mid-epoch loses reasoning (i:01M9864VFVEH9RXPN0S4RNSA3C).
7. **Record steps, not only snapshots.** Steps are the source for the stage 2 package and exact spend; a snapshot is built from them (section 8.4).
8. **Kimi via a provider and aliases.** `KIMI_CODE_BASE_URL` was rejected: it changes the storage key of the input
   (`managed-kimi-code.ts:307-361`).
9. **`.env` files for agents are not edited automatically**: the files contain secrets (section 4.1).

---

## 14. Questions for the owner

None are open. How to enable the memory proxy — see answer q:01M9899X11EMTVET9NZXN1D6TX and clarification i:01M98AEZX5EW0VXN8CDPHBWFA5.

---

## 15. Affected areas

- **Hooks** (`cmd/hook/*`): session registration and warden check in `SessionStart`/`UserPromptSubmit`. The cold-start budget includes the P13 measurement.
- **`zam init`** (`cmd/init.rs`, `cmd/init/kimi.rs`): option `--proxy`, read `proxy.default_enabled`. Kimi — shared `config.toml` edit with hooks: neither part may be lost.
- **`zam update`** (`cmd/update/*`): restarting the memory proxy.
- **`zam doctor`** on the client, if there is an environment check: memory proxy state and agent routes.
- **Server:** `user_settings` (key `proxy.project.*`), `admin.rs` (`proxy.default_enabled`), `agent_setup.rs` (field `proxy`), `recall` (`hooks.proxy`), `sessions` (steps), `health.rs` (`FEATURES`).
- **WebUI:** `Solutions.svelte`, `Settings.svelte`, `AgentSetup.svelte`, the session page, `web/src/lib/api.ts`.

---

## 16. Checks

### 16.1 Unit tests
- **Routes:** path parsing, key, 403 and 404.
- **Header filter.**
- **Classification** of the three agents — based on the forms from the probe journals.
- **Parsers for the three protocols** — on `crates/zam-cli/tests/fixtures/proxy/` stream fixtures (synthetic, based on the documentation and probe forms; live ones without texts and keys): text, calls, usage, quota, disconnect, unknown events.
- **History delta:** appending, reset, trailing directives, subagents.
- **Masking and limits.**
- **Proxy sources and `NO_PROXY`.**
- **`enable`/`disable` of the three agents** on settings copies: byte-exact restore (P9), someone else's edit of our key, idempotency, joint `config.toml` edit with Kimi with hooks.
- **Session registration and lookup, turn boundary for mode switching** (P10).
- **Warden:** restart, pauses, `failed.json`.

### 16.2 Integration tests
Memory proxy in the test process, a stub upstream server (extract `mock_model.rs` of the server into a shared test module or copy it), a stub HTTP proxy with CONNECT. Scenarios:
- byte-exact transfer of SSE, JSON, zstd and gzip (P2);
- first-byte latency (P3);
- 426 on WebSocket;
- client disconnect;
- session with registration — step sequence on the zam server during a test with a planted secret (P4, P12);
- session without registration — consumption figures only (P4);
- mode switch in the API mid-turn and at the boundary (P10);
- spool when the server is unavailable (P11);
- killing `serve` mid-stream and restart by the supervisor (P6);
- port occupied by a foreign process → `failed.json` → emergency fallback via hook (P8).

### 16.3 Server and WebUI
- Step API: idempotency, batches, agent token.
- `model_usage_daily` aggregates, including "outside a project".
- Quota.
- `proxy.project.*`: `PUT`, `GET /proxy/settings`, access by solution, 400 for an unavailable mode.
- `proxy.default_enabled` in `/admin/settings` and `/agent-setup`.
- `hooks.proxy`.
- WebUI component tests — following the pattern adopted in `web/`.

### 16.4 Live verification
`zam proxy enable all`, sign-in via subscription, one session per agent — in the zam project and outside projects:
- interactively and `-p`/`exec`;
- Claude from the IDE extension;
- 3–5 turns with tools;
- subagent;
- `/compact`;
- `resume`.

What is verified:
- P1;
- P5 — usage of steps with agent journal counters;
- P6 — kill `serve` mid-turn;
- P7 — Windows reboot; on the Linux test bench (210) — log out and log in;
- P9 — `disable` and comparison of settings;
- Session id of the hook and request at Claude and Kimi (section 5.2).

### 16.5 Measurements
- P13 — cold start of `zam hook` before and after, size of `zam`;
- P3 — first-byte latency;
- A 10 MB SSE stream through the memory proxy without memory growth (amendment 2026-12-08, M9.1 T14):
  - The stream does not accumulate for the agent, a slow client does not raise the peak, and there is no leak between streams;
  - Parsing memory must not exceed the head of `ANSWER_MAX + MASK_MARGIN` text at Claude and Kimi, nor
    a single SSE event at Codex, within `COPY_MAX` (section 7.4);
  - Measurement i:01M9B3AGQ1EDJ9XFSXQRKPFB6X, solution i:01M9B3B7BMEQHB2TWPZSPPYNYS;
- Connection to a closed loopback port on Windows (section 9.3).

---

## 17. Documentation and memory

**Documentation:**
- `README.md` — the "Memory proxy" section: enabling and disabling, project modes, supervision, emergency rollback;
- CLI reference — `zam proxy`, `zam init --proxy`, `zam usage`;
- `CHANGELOG.md`;
- Headers of new modules — following the `api/user_settings.rs` pattern;
- Consumer reference — current behavior only (rule n:01M8H77YKAEZT80FVVKEX4KKCZ).

**Memory:**
- The solutions from section 13 — `decision` entries referencing this specification;
- For each task — `changelog`;
- Live-verification pitfalls — `gotcha` with triggers.

---

## 18. Implementation tasks and scope

Scope is lines of code and tests, with tests at about 40–45 %. The estimate is based on analogues: M8.4 ≈ 8.9k, M8.5 ≈ 6.3k.

| № | Primary | Depends on | Scope, thousand lines |
|---|---|---|---|
| 0 | `zam_core::proxy` types: `Step`, `Usage`, `Quota`, `RequestClass`, `ProxyMode`, `ProjectModes`. Thread fixtures for the three protocols | — | 0,6 |
| 1 | HTTP/1.1 acceptance (`httparse`, keep-alive, `chunked`, limits), `/_zam/*`, setup key, `run.json`, `serve.lock` | 0 | 1,4 |
| 2 | Upstream delivery: `ureq`, header filter, byte-by-byte stream, 426, client disconnect, upstream addresses per agent | 1 | 1,4 |
| 3 | Agent proxy and `NO_PROXY`: settings.json `env`, `CODEX_HOME/.env`, `KIMI_CODE_HOME/.env`. CONNECT via `ureq::Proxy` | 2 | 0,6 |
| 4 | Request classification and response parsing for the three protocols: text, calls, usage, quota | 0, 2 | 2,0 |
| 5 | History delta, `Step` assembly, masking and limits, session state on disk | 4 | 1,2 |
| 6 | Session registration (hook and memory proxy), sessions without registration, write queue, spool, server and token via `root` | 5 | 1,2 |
| 7 | Server: migration 0028, `POST/GET steps`, `usage/models`, `usage/quota`, `FEATURES` | 0 | 1,8 |
| 8 | Project mode: `proxy.project.*`, `GET /proxy/settings`, `PUT /solutions/{guid}/proxy`, `hooks.proxy`, `proxy.default_enabled` in `/admin/settings` and `/agent-setup`. Apply the mode through the memory proxy at the turn boundary. `zam proxy mode` | 6, 7 | 1,0 |
| 9 | `zam proxy enable\|disable` for three agents: settings editing, `agents.json`, byte-by-byte return, `.env` Codex check. `zam init --proxy` | 1, 3 | 1,6 |
| 10 | Supervision: `zam proxy run`, locks, health check, autostart (Windows, systemd user), hook checks, `failed.json` and emergency return, restart on `zam update` | 1, 9 | 1,6 |
| 11 | `zam proxy status\|stop\|restart`, `zam usage` | 6, 7 | 0,6 |
| 12 | WebUI: "Agent context" in "Solutions", administrator default, hints in "Agent connection", spend per session and per agent | 7, 8 | 0,9 |
| 13 | Snapshot from memory proxy entries (section 8.4) is the cutoff line | 7 | 0,8 |
| 14 | Live check on three agents (Windows and Linux stand), P3/P5/P6/P7/P13 measurements, documentation | 1–12 | 0,5 |
| 15 | Release | 14 | 0,1 |

**Total — about 17.3k lines, ≈1.9 of M8.4.** Task 13 is the cutoff line. Without it — about 16.5k.
