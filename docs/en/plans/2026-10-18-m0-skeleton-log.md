# M0 — execution journal (decisions and deferred remarks)

[Documentation](../../README.md) · **English** · [Русский](../../plans/2026-10-18-m0-skeleton-log.md)

Carried over from the working journal of the SDD process (.superpowers/, not in git). Plan: [2026-10-18-m0-skeleton.md](../../plans/2026-10-18-m0-skeleton.md).


Spec: docs/specs/2026-10-17-zeroaimemory-tz.md (v1.0). Branch m0-skeleton, base commit 4913ebc.

## Pre-flight scan
| Pair / task | Produces → consumes | Finding |
|---|---|---|
| T0 ↔ all | workspace, toolchain | Rust portable in .toolchain, C: is full; an environment is needed for all subsequent commands → R1. git core.autocrlf=true on the machine → R2 |
| T1 → T5, T6 | Id (+ToSql feature sqlite), generate_token, hash_token, mask_token | agreed |
| T2 → T7 | ServerConfig, load, admin_secret(Option<&str>) | T2 creates only main.rs, T7 — lib.rs → R3 |
| T3 → T4..T6 | Db::open, write, read, Migration | agreed |
| T4 → T5..T7 | DataDir (holds a lock, not Clone) | T6 describes `UserDbs { dir: DataDir-paths }` → R4 |
| T5 → T7..T9 | SystemStore API | agreed |
| T7 → T8 | AppState, build, Router | ConnectInfo is needed by T8 (client_ip), and it is absent from the oneshot tests → R5 |
| T8 log test | global tracing subscriber in the test binary | → R6 |
| T8 → T11 | GET /spaces | T11 prints the user "by /spaces", but the response format is not specified → R7 |
| T7 ↔ T10 | build.rs | T7 creates, T10 modifies — consistent after the plan was corrected |
| T7 → T13 | the first token is printed to stderr | smoke reads it from stderr — consistent |
| T12 → T13 | target/deps/<platform>/<name>/ | agreed |
| T14 | push and tag | external action → stop point, ask the owner |
| Each task: its own internal consistency | tests ↔ code ↔ files | The T2 test helper test_util.rs is not in the Files list — acceptable (it is inside the crate); everything else is consistent |
| Temp rule | tests | unit tests do not have CARGO_TARGET_TMPDIR → R8 |

## Rulings
- R1: Ruling: the toolchain is installed in `.toolchain/` (RUSTUP_HOME, CARGO_HOME); Task 0 adds `scripts/dev-env.ps1` and `scripts/dev-env.sh`, which set RUSTUP_HOME, CARGO_HOME, PATH, and also TMP/TEMP=`<repo>/.tmp/systmp` and npm_config_cache=`<repo>/.tmp/npm-cache`; all subsequent commands are run after this script — the "temp only inside the project" rule and drive C being full — if this is wrong: an extra script.
- R2: Ruling: Task 0 adds `.gitattributes` (`* text=auto eol=lf`; `*.ps1`, `*.cmd`, `*.bat` → `eol=crlf`; binary formats → binary) — exactly the CRLF/LF scenario from specification §1.1. Shell scripts and YAML must be LF. If not: renormalize the files.
- R3: Ruling: Task 2 creates `crates/zam-server/src/lib.rs` (`pub mod config;`) and a thin `main.rs` right away. Task 7 extends lib.rs. This avoids moving modules later. Cost of error: zero.
- R4: Ruling: `UserDbs` stores the `PathBuf` of the `users/` directory (from `DataDir::users_dir()`), while `DataDir` (the lock owner) lives in `AppState`. DataDir is not cloneable. Cost: add a users_dir() method.
- R5: Ruling: the server is started through `into_make_service_with_connect_info::<SocketAddr>()`. Extractors take `Option<ConnectInfo<SocketAddr>>`, and a missing peer means `0.0.0.0` is considered untrusted. Tests use oneshot to insert ConnectInfo explicitly when needed. Cost: minor.
- R6: Ruling: move the "token is not in logs" test into a separate integration binary `tests/auth_logs.rs` with a single test, using a global subscriber that writes to a shared buffer. This rules out subscriber races. Cost: an extra test binary.
- R7: Ruling: `GET /api/v1/spaces` returns `{ "user": {"id","name"}, "access": "rw|ro|admin", "spaces": [...] }`. The specification does not define the form, and `zam status` is needed by the user. Cost: change the form later (M1).
- R8: Ruling: unit tests write to `<workspace>/target/test-tmp/<crate>/<test>` (path from `CARGO_MANIFEST_DIR`), integration tests write to `CARGO_TARGET_TMPDIR`. `std::env::temp_dir()` is forbidden — the owner's rule. Cost: zero.

## Tasks
Task 0: dispatched (base 4913ebc, implementer sonnet)
Task 0: Ruling: license MIT (as in the existing LICENSE) instead of Apache-2.0 from dispatch — LICENSE is already MIT, the error was in my brief. Cost: none. Change it if the owner of Task 0 wishes. Review 1 — approved with 1 Important (dev-env.ps1 without BOM). .gitignore verified by the controller (git check-ignore .toolchain .tmp .superpowers — ok). Task 0: minor (deferred): rust-toolchain.toml channel=stable floats (locally 1.99.1). targets in rust-toolchain.toml beyond the brief. [term] color=auto is redundant.
Task 0: fix round 1/5 (1 addressed, 0 open; commits 02e9341..f3ad0df)
Task 0: complete (commits 4913ebc..f3ad0df, review clean)
Task 1: dispatched (base f3ad0df, implementer sonnet)
Task 1: implementer DONE (3b25990); review dispatched
Task 1: minor (deferred): no mask_token test for non-ASCII/short strings. No test for Id monotonicity within a single millisecond. Display for Id ignores width (f.pad). rusqlite bundled in workspace deps.
Task 1: complete (commits f3ad0df..3b25990, review clean)
Task 2: dispatched (base 3b25990, implementer sonnet)
Task 2: Ruling: the Co-Authored-By trailer names the model that actually wrote the commit (Sonnet for the implementers) — honest attribution. Cost: none.
Task 2: implementer DONE (39a1b54); review dispatched
Task 2: Review 1 — Needs fixes: Important(plan-mandated): an env value as a TOML scalar breaks string fields (ZAM_ADMIN__LOGIN=123). Task 2: Ruling: fix it — if the probe fails with the parsed value, retry the probe as a string. The plan wording "on failure, take it as a string" is interpreted as "on type failure". The specification requires a working configuration via env. Cost: none. Task 2: Ruling: include minor 2 (an empty unknown table in TOML is silently accepted) and minor 3 (a syntax error quotes the file line with a hash) in the same round — cheap, and it concerns the "no secrets in logs" rule. Cost: slightly more work. Task 2: minor (deferred): base_path does not collapse internal //. Debug prints the password hash. Extra zam-core dependency. trusted_proxies from env only as a TOML array. No test for salt distinction.
Task 2: fix round 1/5 (3 addressed, 0 open; commits 39a1b54..e49c813)
Task 2: minor (deferred): the column in a syntax error is counted in bytes.
Task 2: complete (commits 3b25990..e49c813, review clean)
Task 3: dispatched (base e49c813, implementer sonnet)
Task 3: implementer DONE_WITH_CONCERNS (cc3919b) — RED not preserved (TDD violation, noted at review). Review dispatched (opus: concurrency). Task 3: minor (deferred): (1) the writer thread is not joined on drop — on Windows the file stays locked. (2) After catch_unwind/in PooledConn::drop, is_autocommit is not checked. (3) The cancellation semantics of write() are undocumented. (4) A panic is indistinguishable from Closed in the logs. (5) The journal_mode=WAL result is not verified. (6) Migration versions are not validated (duplicates/gaps). (7) to_string_lossy for the backup path. (8) Tests: writer PRAGMAs are not checked, the concurrent test does not prove writer uniqueness. (9) RED not preserved.
Task 3: complete (commits e49c813..cc3919b, review clean)
Task 3: Ruling: include minor 1, 2, 5, 6 from Task 3 in the scope of Task 4 (same crate zam-store, before the tasks where the DB is reopened and deleted) — cheap, and it removes nondeterminism on Windows. Cost: Task 4 slightly larger.
Task 4: dispatched (base cc3919b, implementer sonnet)
Task 4: implementer DONE_WITH_CONCERNS (d032469, f0d9e21); review dispatched
Task 4: review 1 — Needs fixes: Important1 Inner::drop closes the writer before readers → WAL without checkpoint, the rename test is misleading; Important2 the pool shrank to 0 → read() hangs forever. Task 4: minor (deferred): the savepoint test does not distinguish the fix; write errors for pid are swallowed and pid is unreadable on Windows under a lock (.zam.pid?); no doc about the blocking Drop; the rename test only distinguishes on Windows; subdirectories are created before the lock is taken; no test for journal_mode≠wal
Task 4: fix round 1/5 (2 addressed, 0 open; commits f0d9e21..be5679b)
Task 4: minor (deferred): if the future is cancelled while read() is running during drop of the last Db, the -wal file may remain; no end-to-end test for Closed on an empty pool
Task 4: complete (commits cc3919b..be5679b, review clean)
Task 5: dispatched (base be5679b, implementer sonnet)
Task 5: implementer DONE (21642cd); review dispatched (opus: token security). Task 5: minor (deferred): (1) TEXT time format with variable precision; (2) expired sessions are not deleted without a request; (3) last_used update error is swallowed without a log; (4) thundering herd on UPDATE last_used; (5) Unsupported for JSON errors; (6) ts_opt unwrap_or(None); (7) expect on OsRng; (8) admin_user ORDER BY id; (9) csrf in plaintext (acceptable)
Task 5: complete (commits be5679b..21642cd, review clean)
Task 5: Ruling: include minor 1, 2, 4 (WHERE clause), 5 from Task 5 in the scope of Task 6 (same crate; the time format is shared across all tables, better to lock it in before users/*.db appear) — cost: Task 6 grows slightly
Task 6: dispatched (base 21642cd, implementer sonnet)
Task 6: implementer DONE (50045c6 + ea211df); review dispatched
Task 6: minor (deferred): Db::open is synchronous under a global tokio Mutex (spawn_blocking); the concurrent_get test does not verify Db identity; .bak-v0 is only checked for existence; no partial UNIQUE(kind) for fixed namespaces; Corrupt for time overflow; the last_used threshold condition has no race test
Task 6: complete (commits 21642cd..ea211df, review clean)
Task 7: dispatched (base ea211df, implementer sonnet)
Task 7: implementer DONE_WITH_CONCERNS (4806e25) — RED not preserved; SystemStore::ping() added; log file with a date suffix; review dispatched. Task 7: review 1 — Needs fixes: 6 Important (side effects of run() before password/lock check; loss of the first token — non-transactional bootstrap and printing before bind; login conflict with a non-admin; rpassword prompt in stdout; build.rs git hash goes stale/rebuild; no tests for audit masking/Debug/503). Task 7: Ruling: the first token is printed after a successful bind; at startup, if the admin has no non-revoked tokens, a new "initial" one is issued (self-recovery instead of a 3-step transaction) — cost: an extra token in a rare case. Task 7: Ruling: an existing user with the login name but without is_admin → refuse to start with a clear message, no auto-elevation — security — cost: manual intervention. Task 7: minor (deferred): ctrl_c Err → immediate stop; no graceful shutdown timeout; try_init is silent; RUST_LOG is not taken into account; log file name with a date (document); no test for SystemStore::ping. Task 7: fix round 1/5 (5 addressed, 1 open — 2b: a bind failure after token issuance loses the token; commits 4806e25..115fb3e)
Task 7: Ruling: 503 /ready is covered only through ApiError::Unavailable — accept for M0, the seam for a system.db failure is tech debt — cost: the ready() branch has no integration test. Task 7: minor (deferred): ensure_admin_user does not account for token lifetime (no expiry in M0); no test that "build does not install a subscriber"
Task 7: fix round 2/5 (1 addressed, 0 open; commits 115fb3e..0101575)
Task 7: minor (deferred): the run_bind test only checks is_err, not AddrInUse
Task 7: complete (commits ea211df..0101575, review clean)
Task 8: dispatched (base 0101575, implementer opus — security)
Task 8: implementer DONE_WITH_CONCERNS (eb2eb82); target_user async → User; RateLimiter::peek; review dispatched (opus)
Task 8: review 1 — Needs fixes: Important1 — peek blocks valid tokens from the entire IP (DoS behind Traefik without trusted_proxies). Important2 — the admin_login_failed audit entry writes the entered login (password leak risk). Task 8: Ruling: when bad_token is exceeded, still check the token; a valid one passes, an invalid one → 429 without a repeated warn. Issue a single warn if X-Forwarded-For is present and the peer is not in trusted_proxies — a 238-bit secret cannot be brute-forced, the limit is against noise — cost: none. Task 8: Ruling: the admin_login_failed audit entry writes {"login_matches": bool}, without the entered value — this rules out password leakage — cost: less data for incident analysis. Task 8: Ruling: include minor 1 (compute the dummy hash in finish(), error → refuse to start), minor 2 (manual Debug Principal/AdminOnly with masking), and minor 8 ([profile.dev.package.argon2] opt-level=3) in the same round — cheap, security/test speed — cost: none. Task 8: minor (deferred): XFF with port/brackets is not parsed; trusted_proxies ::ffff:/… are not canonicalized; WWW-Authenticate Bearer on /auth/login; the limiter HashMap has no upper bound; no integration test for an expired session.
Task 8: fix round 1/5 (5 addressed, 0 open; commits eb2eb82..5666474)
Task 8: minor (deferred): the Forwarded header (RFC 7239) is not supported. Invalid tokens in the wrong format still hit the database when the limit is exceeded.
Task 8: complete (commits 0101575..5666474, review clean)
Task 9: dispatched (base 5666474, implementer sonnet)
Task 9: implementer DONE (ed55df3); review dispatched
Task 9: minor (deferred): create_user is not atomic (user→db→audit→token). patch_user performs two writes. There is no CSRF test for DELETE/PATCH, admin rename, or the 500 limit. Document limit=0 → 400. N+1 in list_users.
Task 9: complete (commits 5666474..ed55df3, review clean)
Task 10: dispatched (base ed55df3, implementer sonnet)
Task 10: implementer DONE_WITH_CONCERNS (056420a); review dispatched
Task 10: review 1 — Needs fixes: Important1 — F5 resets the session (CSRF is memory-only) → /auth/me returns csrf. Important2 — build.rs without web/dist restarts every time. Task 10: Ruling: /auth/me returns csrf (GET, SameSite=Strict, no CORS — safe). In the same round, return 404 problem+json for missing paths with a file extension under /assets — cheap — cost: none. Task 10: minor (deferred): no tests for assets/HEAD/non-GET on the SPA. Shared tokenName state across users. Copy errors are not visible in the dialog. Cache-Control no-store on admin GET. engines in package.json.
Task 10: fix round 1/5 (3 addressed, 0 open; commits 056420a..d3b33e7)
Task 10: minor (deferred): ZAM_WEB_REBUILD triggers only when the value changes. No test for bearer → 403 on /auth/me. /auth/me reads the session again.
Task 10: complete (commits ed55df3..d3b33e7, review clean)
Task 11: dispatched (base d3b33e7, implementer sonnet)
Task 11: implementer DONE_WITH_CONCERNS (9b3a1c7). Cold start mean 5.8 ms, p95 7.7 ms (Windows release). Proxy env disabled. Review dispatched. Task 11: review 1 — Needs fixes: Important1 — .proxy(None) breaks access through a corporate proxy. Important2 — a broken config.toml silently → "address not set". Important3 — reading CLAUDE.md has no size limit. Task 11: Ruling: honor the proxy from env (ureq by default, NO_PROXY), and for loopback hosts the agent runs without a proxy. In the same round, add manual Debug Found/Resolved with masking, timeout_global 10 s + timeout_resolve 2 s, and URL without a scheme → exit 1 — cheap, hooks path — cost: none. Task 11: minor (deferred): the semantics of multiple/unclosed blocks are not documented, placeholders <...>. --json is ignored on exit 1/2. 429 on /spaces → exit 2. 200 non-JSON on /health. No tests for 5xx or a token with quotes. ring under musl requires a C compiler (verify in CI).
Task 11: fix round 1/5 (6 addressed, 0 open; commits 9b3a1c7..66c5502)
Task 11: minor (deferred): case sensitivity in bypass_proxy/check_url (HTTP://, LOCALHOST). http://:80 passes check_url. A config.toml directory is silently skipped. Debug masks only values with zam_.
Task 11: complete (commits d3b33e7..66c5502, review clean)
Task 12: dispatched (base 66c5502, implementer sonnet)
Task 12: implementer DONE (c05f46f). pdfium chromium/8100. Rename in the manifest. Review dispatched. Task 12: review 1 — Needs fixes: Important1 — no cleanup/atomicity of target/deps/<platform>/<name>/ before extraction. Task 12: Ruling: in the same round, include minor 1 (validate 64 hex + https), 2 (distinguish FileNotFound in zip), 3 (regular files only; duplicate destination names — error), 4 (untrusted cache test + hint), and 5 (--print-hashes checks the platform) — the delivery chain, cheap — cost: none. Task 12: minor (deferred): zip/deflate pulls in zopfli/nix/typed-path (deflate-flate2 is lighter). Orphaned *.part files.
Task 12: fix round 1/5 (6 addressed, 0 open; commits c05f46f..a85091c)
Task 12: minor (deferred): the directory swap is not strictly atomic (out→out.old); validate checks all platforms; .tmp is not protected against concurrent runs; +x permissions on Linux are not set during extraction (→ account for this in Task 13 when packaging tar)
Task 12: complete (commits 66c5502..a85091c, review clean)
Task 13: Ruling: a local Linux smoke check is optional (the WSL toolchain would land on a full C: drive), mandatory in CI (Task 14); in tar.gz the executables carry mode 0755 — the trade-off: the Linux set is verified in CI for the first time
Task 13: dispatched (base a85091c, implementer sonnet)
Task 13: implementer DONE_WITH_CONCERNS (67de361); Windows SMOKE OK; review dispatched
Task 13: minor (deferred): (1) SHA256SUMS includes old archives from dist; (2) the Linux README has no --strip-components; (3) npx license-checker has no pinned version and excludePackages is hardcoded; (4) THIRD-PARTY-WEB has no license texts; (5) no smoke tests or zip mode tests; (6) qdrant --version has no timeout; (7) the vswhere path is hardcoded
Task 13: complete (commits a85091c..67de361, review clean)
Task 14: Ruling: include minor 1, 2, 3, 6 from Task 13 in Task 14 (they affect release correctness and CI) — the trade-off: Task 14 grows larger Task 14: Ruling: the executor does NOT perform step 2 (pushing the branch and tag v0.0.1-m0) — it is an external action, ask the owner at the end — the trade-off: CI is not verified until consent is given
Task 14: dispatched (base 67de361, implementer sonnet)
Task 14: implementer DONE_WITH_CONCERNS (4a20a47, 2b705c1); reusable package.yml; actionlint clean; push was not performed; review dispatched Task 14: review 1 — Approved, but Important (legacy of Task 13): zam-server.exe/zam.exe dynamically import VCRUNTIME140 — they will not run on a clean Windows, and CI-smoke does not catch it Task 14: Ruling: [target.x86_64-pc-windows-msvc] rustflags = ["-C", "target-feature=+crt-static"] for our binaries; the Windows smoke check verifies that zam-server.exe and zam.exe have no VCRUNTIME/MSVCP in their imports (dumpbin via vswhere); vcruntime140.dll remains with qdrant — the trade-off: slightly larger binary Task 14: Ruling: in the same round — minor 1 (literal "\n"), 4 (workspace version = 0.0.1-m0, release checks tag == workspace version), 5 (truncate ZAM_GIT_SHA to 12), 6 (cargo test in release before publish), 7 (concurrency for ci with cancel-in-progress on PR) — the trade-off: none Task 14: minor (deferred): ref links in CHANGELOG; write_sha256sums paths outside dist; the rust-cache cache is cleaned by target/deps-cache (order of post steps) and has a 10 GB limit; ping in the timeout test; a repeated release creates a second draft
Task 14: fix round 1/5 (6 addressed, 0 open; commits 2b705c1..59ab614)
Task 14: minor (deferred): numbering of the smoke steps (step 9 runs first); the multi-line STUB_INDEX literal in build.rs
Task 14: complete (commits 67de361..59ab614, review clean)
Final review: dispatched (opus, range 4913ebc..59ab614)
Final review: With fixes — Critical1 ZAM_GIT_SHA from the CI env crashes zam-server (deny_unknown_fields) → smoke will fail in CI on both OSes; Important: 2 there is no end-to-end check of CLAUDE.md→zam status; 3 the WebUI is not verified in a browser; 4 «Copy» does not work over HTTP on a LAN; 5 echo|hash-password is dangerous on Windows; 6 the toolchain is not pinned; 7 THIRD-PARTY-WEB has no license texts Final: Ruling: build variables (ZAM_GIT_SHA, ZAM_WEB_REBUILD, ZAM_WEB_INDEX, ZAM_VCRUNTIME_DLL) — put them in RESERVED_ENV; ZAM_GIT_SHA in the workflow only on the build steps; smoke clears the child process's ZAM_* except ZAM_ADMIN_PASSWORD — double protection — the trade-off: none Final: Ruling: browser verification of the WebUI — Playwright with an installed Microsoft Edge (channel msedge, without downloading browsers to the C: drive) over the machine's LAN IP, a local script in web/e2e, do not include it in CI for M0 — the trade-off: e2e only locally Final: Ruling: search order in the CLAUDE.local.md directory → CLAUDE.md → AGENTS.md (local is the place for the token) — the trade-off: a behavior change before release, acceptable
Final: Ruling: restoring the first token — only if the admin has no tokens at all (not «no non-revoked ones») — «revoked means revoked» — the trade-off: when all tokens are revoked, login is only through the WebUI (admin password), which is acceptable
Final: fix wave dispatched (opus)
Final: fix wave DONE (cec6010..cbe6135). E2E Edge over LAN-IP 1 passed. SMOKE OK with ZAM_GIT_SHA. Scoped re-review dispatched. Final: re-review — all 15 items ADDRESSED. New Minor items: (1) a hung zam-server when e2e global-setup fails; (2) Playwright writes profile/artifacts to %TEMP% (violates the owner's rule); (3) ZAM_E2E_SERVER is not in RESERVED_ENV; (4) e2e overwrites the host clipboard, smoke step numbering. Final: Ruling: fix items 1–3 with a separate small change, despite the "one wave" rule — item 2 violates the owner's explicit rule about temporary files, which takes precedence over the process — cost: one more commit. Final: Ruling: item 4 — parked (e2e is a local manual tool; the clipboard is an expected consequence of the copy check) — cost: overwritten clipboard when running e2e. Final: post-review fix 1add650 (e2e TMP inside the project, kill on setup failure, E2E_SERVER) — verified by the controller via diff. Final review clean.
