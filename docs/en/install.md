# ZeroAIMemory: installation

[Documentation](../README.md) · **English** · [Русский](../../deploy/README-install.md)

The package includes the `zam-server` server, the `zam` client, ONNX Runtime and pdfium libraries, Qdrant (`qdrant/<version>/`), the bge-m3 tokenizer (`tokenizers/bge-m3-int8/tokenizer.json`, 17 MB, MIT license — `LICENSES/BGE-M3-TOKENIZER-LICENSE-MIT.txt`), the `ppocr-ru` OCR set (`models/ppocr-ru/`, about 19 MB, licenses — `LICENSES/PPOCR-RU-LICENSE.txt` and `LICENSES/PPOCR-RU-NOTICE.txt`), a `config.example.toml` sample configuration, copies of the `deploy/` manifests (what is downloaded from where — `qdrant fetch`, `models fetch` and `cuda fetch`, embedded in `zam-server`) and licenses (`LICENSES/`). Windows x64 and Linux x64 are supported.

| Release archive | What's inside |
|---|---|
| `zam-server-<version>-<os>-x64-cpu` | package with ONNX Runtime for CPU |
| `zam-server-<version>-<os>-x64-gpu` | the same, but with ONNX Runtime using the CUDA EP, no NVIDIA libraries included (see "GPU (CUDA)"), runs on CPU without a GPU |
| `zam-<version>-<os>-x64` | client only, `zam`, and from 0.0.11-m6 also `LICENSES/`: a summary of its dependency licenses (`THIRD-PARTY-RUST.html`) and notifications for code map tag requests (`TREE-SITTER-QUERIES-MIT.txt`) |
| `zam-models-<version>-<model>.zip` | one model with `bundle = true` — for machines without internet access (see "Models") |
| `zam-cuda-<version>-<os>-x64` | NVIDIA libraries for the GPU package — for machines without internet access |

`<os>` — `windows` (zip) or `linux` (tar.gz). Checksums for all archives are in `SHA256SUMS`.

## Ports and data

| What | Default value |
|---|---|
| Server (WebUI and API) | `0.0.0.0:7700` (`[server] bind`) |
| Qdrant HTTP / gRPC (started by the server, beginning with milestone M2) | `6333` / `6334` (`[qdrant]`) |
| Data directory | `./data` (`data_dir`), the relative path is resolved from the current directory |
| Release checks (since 0.0.33-m8.9) | outbound HTTPS to `api.github.com` once every 6 hours, and on update — downloading the package from GitHub (`[update]`, `check = false` — the server does not access the network) |

The data directory holds the databases, indexes and the lock file, and a second server instance cannot run against the same directory. `zam-server backup` takes a backup without stopping the server (since 0.0.11-m6, see "Moving to another machine"), and copy the directory file by file only while the server is stopped. The `master.key` Vault master key is not part of the backup, so store it separately (see "Vault: secrets and master key"). Automatic backups run once a day — `[backup] schedule = "daily"` (the time is `at`, UTC, the `keep` most recent backups are kept, and they are disabled by default: a backup on the same disk can be as large as the databases and fill the disk). The time of the last backup is the `backup` field in `GET /api/v1/index/status`, and the `no_recent_backup` warning stays there until a backup exists or is newer than `warn_days` days (7). Only directory backups in `[backup] dir` (`<data_dir>/backups` by default) count: a `--zip` archive and a `--dir` copy elsewhere do not clear the warning, and `keep` does not delete them. Since 0.0.15-m7.2 the backup can also be taken from the WebUI, and the warning is visible there too: a banner above the admin pages and the "Backups" block on the "Index" page (see "Backups from the WebUI").

**Write durability** (since 0.0.22-m8.1). By default the SQLite databases are written in `synchronous=NORMAL` mode: after a sudden power loss the database stays intact, but changes made after the last checkpoint may be lost even though the server already replied "written". A background checkpoint runs once a second, so normally this is the last second, and if a checkpoint is delayed (a long export, a backup, disk load) the window is larger — it has no upper bound. `[server] durable_commits = true` enables `synchronous=FULL`: each commit waits for `fsync`, and a confirmed write survives a power loss, and after the second audit the same applies to attachment files: the file's directory is synchronized before the database entry about it. The cost is latency on every write (noticeable on HDD). Enable it on a machine without a UPS where losing the latest writes is unacceptable. A backup from a previous backup reuses attachment files only after verifying their SHA-256: a corrupted file from the previous copy does not carry over into the new one, it is copied from the store again (with a warning in the journal). Re-uploading the same file replaces the corrupted one on disk. Backup generations in one directory share immutable attachment files with hard links: corrupting such a file after a backup affects all those generations at once, and the backups
in `<data_dir>/backups` are lost along with the data disk. To protect against disk loss, periodically move the backup or the `--zip` archive to another medium.

On Windows, the full path to the data directory must be no longer than 190 characters. Files inside it have paths 60–160 characters longer: SQLite databases are opened with regular Win32 paths (MAX_PATH = 260 limit), and the Qdrant process working directory is also limited by MAX_PATH. The Qdrant store handles paths longer than 260 characters. With a longer path, `serve` and commands that require the data directory (`migrate`, `reindex`, `qdrant status`, `qdrant reset`, `models …` without a specified `ml.models_dir`) fail immediately, before any downloads, with the error "data directory … is too long for Windows" — move the directory or specify a shorter one (`data_dir`, `ZAM_DATA_DIR`, `--data-dir`). `cuda fetch`, `qdrant fetch`, and `models …` with a specified `ml.models_dir` data directory do not use it and do not check its length. The `\\?\` prefix is not included in the length. Linux has no such limit. If Qdrant still fails with "os error 3" ("the system cannot find the path specified") in the journal (`component=qdrant`), the cause is the same — the actual data directory path is too long (for example, part of the path is a symlink or mount point): move the data directory closer to the drive root.

**Small machine** (since 0.0.17-m7.4). Large JSON bodies — MCP reports with base64 images up to `[reports] mcp_max_bytes` and `/mcp` bodies larger than `[limits] note_max_bytes` — are held entirely in memory while the request is being processed. No more than `[limits] big_body_permits` such requests are processed concurrently (default 2, range 1 to 8). Excess requests receive a 503 `/problems/busy` with `Retry-After`. On a small machine (LXC 8 GB), set `big_body_permits = 1`. Large reports are still better sent as `zam report` (multipart streamed, without base64). When rolling back to 0.0.16-m7.3, remove the key from the configuration.

**Session tasks and MCP tools** (since 0.0.28-m8.7):
- `[recall] task_stale_min` — the step stall threshold for a task in minutes, default 30, valid range 1..=1440. A session task that is in progress and has not been updated for longer than the threshold produces an action line for the agent: "update status and next_step".
- `[mcp] always_load` — tools that Claude Code keeps in context without ToolSearch. Default: `memory_search`, `memory_read`, `memory_log`, `memory_update_entry`. An empty list means no marking.

Server 0.0.27 and older do not recognize these keys and will not start with them — remove them from the configuration when rolling back.

## First run

The administrator is defined in the configuration, not in the database. Two options:

1. Password hash in `config.toml` (recommended). Run the command without arguments and enter the password at the prompt (input is not displayed and does not enter shell history):

   ```
   zam-server hash-password
   ```

   Paste the result (`$argon2id$...`) into `[admin] password_hash`. Do not pass the password through `echo ... |`: in Windows PowerShell 5.1, the pipeline changes the encoding of non-ASCII characters, `cmd` appends a space to the password before `|`, and the command itself remains in history. For scripts on Linux — read without display:

   ```
   IFS= read -rs -p 'Пароль: ' PW && echo >&2 && printf '%s\n' "$PW" | zam-server hash-password; unset PW
   ```
2. `ZAM_ADMIN_PASSWORD` environment variable (password is hashed in memory, convenient for testing).

Copy `config.example.toml` to `config.toml`, modify the values if needed, and run:

```
zam-server serve --config config.toml
```

`--bind` and `--data-dir` parameters override the configuration. `ZAM_<SECTION>__<KEY>` environment variables (for example, `ZAM_SERVER__BIND`) also override it.

### First administrator token

On the very first start, the server issues an administrator token and displays it **once**, bypassing the journal (`zam-server.log`). Where it goes depends on whether stderr is a terminal:

- **stderr is a terminal** (manual run in console): a framed token is displayed, no file is written:

  ```
  ==== ZeroAIMemory: первый токен администратора (показывается один раз) ====
  ZeroAIMemoryToken=<token>
  ==========================================================================
  ```

- **stderr is not a terminal** (systemd service — its stderr goes to journald and is stored there, Windows service, `2> файл` redirection): the token is **not printed** to stderr but written to `<data_dir>/first-admin-token.txt` with owner-only permissions (Linux — `0600`, Windows — DACL for owner, SYSTEM, and administrators, same as `master.key`). The file path is printed to stderr:

  ```
  ==== ZeroAIMemory: первый токен администратора записан в файл (показывается один раз) ====
  ZeroAIMemoryTokenFile=/var/lib/zeroaimemory/first-admin-token.txt
  Прочитайте токен, сохраните его и удалите файл: в журнал службы токен не пишется.
  ```

  Read and **delete the file** after saving the token:

  ```
  sudo cat /var/lib/zeroaimemory/first-admin-token.txt
  sudo rm /var/lib/zeroaimemory/first-admin-token.txt
  ```

  While the file remains in the data directory, every start writes a WARN entry to the journal: "delete the file after reading" (contents are not displayed).

  If the file could not be written (read-only directory, no space), the token is **not printed** and is immediately revoked. A warning is written to stderr: "failed to write <path>:
  <error>". Access is not lost: log in to the WebUI with the administrator password and issue a token
  (Accounts or Users).

Save the token: it is not shown again. New tokens are issued in the WebUI (`http://<host>:7700/`, administrator login) or through the admin API.

**The first token is an agent token and does not open the admin API.** Any token, including this one, is an agent token (owner decision 2026-10-26, §11.4 of the specification): `zam`, hooks, and MCP work with it, while `/api/v1/admin/*` respond to it with 403 "admin route: administrator sign-in required (POST /api/v1/auth/login, cookie and x-csrf-token); the token is an agent token". Issuing your own tokens (`/api/v1/auth/tokens`) by token is also 403: an agent does not issue tokens. The admin API is available only through administrator sign-in, as in the WebUI:

1. `POST /api/v1/auth/login` with body `{"login": "<login>", "password": "<password>"}` (login is `[admin] login`, default `admin`) → 200, cookie `zam_session` and body `{"csrf": "…"}`. The session ends after 7 days without requests and does not live longer than 30 days from sign-in. There are 5 sign-in attempts per minute from a single address.
2. Reads (`GET`) use this cookie. Modifying requests (`POST`, `PATCH`, `DELETE`) use the cookie and the `x-csrf-token: <csrf>` header (without it, or with a token from another sign-in, you get 403 `/problems/csrf`. `GET /api/v1/auth/me` returns the token for this session).
3. Your own administrator token is `POST /api/v1/auth/tokens {"name": "…", "access": "rw"|"ro"}`. A token for a user is `POST /api/v1/admin/users/<id>/tokens` with the same body (`id` comes from `GET /api/v1/admin/users`). Revocation is `DELETE /api/v1/admin/tokens/<id токена>`. The issuance response is 201 `{"info": {…, "prefix": "zam_XXXXXXXX"}, "plaintext": "<token>"}`: the token is shown in full only once. Human tokens do not exist: `"human": true` returns 400.
4. **Token by projects** (since 0.0.23-m8.2, flag `token_scope`): an optional `"scope": {"solutions": ["<agent_solution_id>", …], "knowledge": true|false}` field in the issuance body. The token sees only these projects (its own and shared projects the user has access to) and the global Knowledge area by flag. Rules are available to any token. Without the field, the token covers everything, including projects created later (all tokens issued earlier work this way). An empty list with `"knowledge": false` and a project the user has no access to return 400. Tokens have no expiration date: to change access, issue a new token and revoke the old one. For another person, issue a separate token with the required projects and revoke it when it is no longer needed. Outside its scope, the token receives 403 `/problems/token-scope` ("the token does not grant access to project …"). In the WebUI, use the "Access" block of the issuance form and the "Access" column of the token lists.

Example (Linux, `curl` and `jq`): the password is entered without display and does not end up in history or command arguments (`printf` is a built-in bash command, `jq` reads the password from stdin). The cookie is stored in file `jar`, accessible only to the owner (`umask 077` is for the duration of the example: you can run the commands one at a time, substituting `<id>` from the list, and the last line restores the previous umask):

```bash
old_umask=$(umask); umask 077
IFS= read -rs -p 'Пароль администратора: ' PW && echo >&2
CSRF=$(printf '%s' "$PW" | jq -Rs '{login: "admin", password: .}' |
  curl -sf -c jar -H 'Content-Type: application/json' --data-binary @- \
    http://localhost:7700/api/v1/auth/login | jq -r .csrf); unset PW
curl -sf -b jar http://localhost:7700/api/v1/admin/users | jq '.[] | {id, name}'
curl -sf -b jar -H "x-csrf-token: $CSRF" -H 'Content-Type: application/json' \
  -d '{"name": "laptop", "access": "rw"}' \
  http://localhost:7700/api/v1/admin/users/<id>/tokens | jq -r .plaintext
curl -sf -b jar -H "x-csrf-token: $CSRF" -X POST http://localhost:7700/api/v1/auth/logout
rm -f jar; umask "$old_umask"
```

The same in Windows PowerShell 5.1 (`-WebSession` stores the cookie. Log in from `GetNetworkCredential().UserName` without the domain prefix: the 5.1 dialog may return `\admin`, and the sign-in would respond with 401. Send the body as UTF-8 bytes so a password with non-ASCII characters is not re-encoded). A login with `@` or `\` `GetNetworkCredential()` splits into domain and name. Enter such a login as a single string: `login = '<login>'`:

```powershell
$c = Get-Credential -UserName admin -Message 'Вход администратора ZeroAIMemory'
$n = $c.GetNetworkCredential()
$b = @{ login = $n.UserName; password = $n.Password } | ConvertTo-Json
$r = Invoke-RestMethod -Method Post http://localhost:7700/api/v1/auth/login -SessionVariable zam `
  -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes($b))
Remove-Variable b, c, n
Invoke-RestMethod http://localhost:7700/api/v1/admin/users -WebSession $zam
(Invoke-RestMethod -Method Post http://localhost:7700/api/v1/admin/users/<id>/tokens `
  -WebSession $zam -Headers @{ 'x-csrf-token' = $r.csrf } -ContentType 'application/json' `
  -Body '{"name": "laptop", "access": "rw"}').plaintext
Invoke-RestMethod -Method Post http://localhost:7700/api/v1/auth/logout -WebSession $zam `
  -Headers @{ 'x-csrf-token' = $r.csrf } | Out-Null
```

A WebUI user session (not administrator) receives 403 "administrator only" on admin routes.

Check the connection from the client:

```
zam status --url http://127.0.0.1:7700 --token <token>
```

`zam status` exit codes: 0 means everything is fine, 1 means a configuration error, 2 means the server is unavailable, and 3 means the token was rejected.

For other 401 failures, the `zam` commands explain the source (the exit code is the same 3): "the memory server did not accept the token: …; check the token — zam status" is the memory server response. "The 401 response is not from the memory server (intermediate node?) — check the server address" is the proxy or gateway response on the path to it.

`zam status` prints the server address and where it came from, the token, the user, the decision, the role in it, and the instruction block version for each project agent (Claude Code, Codex, Kimi Code as a string with the block file name; in `--json` it is `agent_blocks`). The token is not printed in full: `zam status` and `--json` show the `zam_XXXXXXXX…` prefix, the same one shown in the WebUI token list, so you can identify and revoke the token by it. The decision (since 0.0.13-m6.6) is the `Решение:  «<имя>» (<GUID>) — <путь solution.toml>` string. In `--json`, it is the `solution_id` and `solution_name` fields. If it was renamed on the server (`zam solution rename`), show the registry name with the note "(in solution.toml — "<file name>")" (in `--json`, it is the `solution_name` registry and `solution_file_name` file). If the file cannot be read, show the path and the reason (`solution_error`).

Without flags, `zam` looks up the address and token in order: `--url`/`--token`, `ZAM_URL`/`ZAM_TOKEN` variables, a block in project files from the current directory upward (the nearest directory takes precedence; within a directory — `CLAUDE.local.md`, then `CLAUDE.md`, then `AGENTS.md`), then `~/.zeroaimemory/config.toml`. The address and token are looked up independently, but the token from `~/.zeroaimemory/config.toml` (since 0.0.14-m7.1) applies only to the found address: via the `[servers."<address>"]` key or the former top-level `url`/`token`, if `url` is that address. A token for another server is not sent to this one (see "Tokens for multiple servers" below). The upward file search (and the `.zeroaimemory/` project) does not enter directories from `ZAM_CEILING_DIRECTORIES` or above them (the path list is as in `PATH`, the meaning is as in `GIT_CEILING_DIRECTORIES`, since 0.0.12-m6.5), so tests and nested projects do not pick up a connection from an external directory. The `zam` memory server connects directly: the `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY` environment variables (including the environment of the agent running the hooks) have no effect on it. The block in `CLAUDE.md`:

```
<!-- zeroaimemory:begin v1 -->
ZeroAIMemoryUrl=http://<host>:7700
ZeroAIMemoryToken=<token>
<!-- zeroaimemory:end -->
```

**Axioms** (`certainty: axiom`, §7.5 of the specification) are set by a human in the WebUI or by an agent on the user's explicit instruction, using a regular token (`zam insight certify <id> axiom --reason "…"`). An agent may change a status only with a reason, which remains in the entry history. Human tokens and the `--human` flag no longer exist since 0.0.5 (owner's decision of 2026-10-26): the `human_token` key in `~/.zeroaimemory/config.toml` is no longer read, and previously issued human tokens work as regular (agent) ones — the server logs a single WARN line about them at startup.

It is more convenient to keep a personal token in `CLAUDE.local.md` (usually not committed) or in `~/.zeroaimemory/config.toml` (this is what `zam init` does). The v2 block written by `zam init` does not contain a token, and since `zam init --url-to home|local` (0.0.13-m6.6) it also contains the server address (see "Agent connection").

## Agent connection (`zam init`)

The `zam` client is distributed by the server itself, without sign-in: `GET /downloads/zam/windows-x64` and `GET /downloads/zam/linux-x64` (the server package includes `zam` for both OSes: the native one next to `zam-server`, the other in `downloads/<platform>/`; the directory can be overridden with `server.downloads_dir`). Installation commands with the server address are provided by `GET /api/v1/agent-setup` (the `install` field) and the "Agent connection" WebUI page:

```
# Windows (PowerShell)
$d = "$env:LOCALAPPDATA\Programs\zam"; New-Item -ItemType Directory -Force $d | Out-Null
Invoke-WebRequest 'http://<host>:7700/downloads/zam/windows-x64' -OutFile "$d\zam.exe"
$p = [Environment]::GetEnvironmentVariable('Path', 'User'); if (($p -split ';') -notcontains $d) { [Environment]::SetEnvironmentVariable('Path', $(if ($p) { "$p;$d" } else { $d }), 'User') }
# zam, hooks and zam mcp (.mcp.json) read the token from ~/.zeroaimemory/config.toml (zam init --token). HTTP MCP uses ZAM_TOKEN
[Environment]::SetEnvironmentVariable('ZAM_TOKEN', '<token>', 'User')
# use one machine name for the X-Zam-Machine header across zam, hooks and MCP
[Environment]::SetEnvironmentVariable('ZAM_MACHINE', $env:COMPUTERNAME, 'User')

# Linux
mkdir -p ~/.local/bin && curl -fsSL 'http://<host>:7700/downloads/zam/linux-x64' -o ~/.local/bin/zam && chmod +x ~/.local/bin/zam
case ":$PATH:" in *":$HOME/.local/bin:"*) ;; *) echo 'Добавьте ~/.local/bin в PATH' ;; esac
# zam init --token saves the token to ~/.zeroaimemory/config.toml (mode 0600) for zam,
# hooks and zam mcp. MCP over HTTP uses ZAM_TOKEN. Set it in a file only you can read
# use one machine name for the X-Zam-Machine header across zam, hooks and MCP
[ -n "$ZAM_MACHINE" ] || echo "Добавьте в профиль оболочки: export ZAM_MACHINE=$(uname -n)"
```

After that `zam` updates itself from this server (since 0.0.33-m8.9): at agent session start or with the `zam update` command — see "Update" and "`zam` clients". Therefore install it, as here, in a directory you have write access to.

Token `zam`, hooks, and `zam mcp` are taken from `~/.zeroaimemory/config.toml` (permissions 0600) — `zam init --token` writes it keyed by the `[servers."<address>"]` server address. `ZAM_TOKEN` is needed only for MCP over HTTP (see below).

**Tokens for multiple servers (since 0.0.14-m7.1).** One project connects to one server: the address comes from the project (or from `url` of the home config), the token is matched to that address. The home config stores a token for each address:

```toml
url = "http://<host>:7700"          # default address for directories without one

[servers."http://<host>:7700"]
token = "zam_…"

[servers."http://<test-host>:7700"]
token = "zam_…"
```

The key address is normalized: scheme and host in lowercase, no trailing `/`, port and path as-is (`http://Host:7700/` and `http://host:7700` are the same server). Aliases of one server — hostname and IP, `localhost` and `127.0.0.1`, an explicit `:80` port — are different addresses: each has its own key. `zam init --token` for a second server writes its own entry and does not touch the first server's token. The top-level `zam init` `url` in `block` mode writes if it does not yet exist (another address is not replaced), `--url-to home` is its own, and `--url-to local` does not touch it. The former format (top-level `url` and `token`) is read as before — the token belongs to the top-level `url`; the first `zam init` token entry migrates it to `[servers."<url>"]` (`url` remains). A top-level `token` without `url` — a key without an address (as written by `zam init --url-to local` 0.0.13-m6.6) — goes to any address as before, until the config contains `[servers]` entries with a token; once they appear, it is no longer used. In both cases `zam status` writes a note: "key without an address … — bind it: `zam init --url <address> --token …`". `zam init --token` with the same key binds it to the project address (the key is removed from the top level), and with a different one leaves it as-is and warns that the former key no longer
is used and does not write `url` next to it (that one would make it the key for this address). The same warning applies to `zam init` without `--token` and to a duplicate without an entry. `zam init --url-to home` writes the top-level `url`, so it must resolve the key without an address. If it is the same token (written or found for the address, for example `ZAM_TOKEN`), the key is moved into `[servers."<address>"]`. If it is a different token, it refuses (code 1) before any write. Bind the key to its server (`zam init --url <address> --token …`) or delete the `token` line and retry. For an address without a token (the config has tokens only for other servers), `zam`, `zam status` and `zam init` return code 1 before any network call with the hint `zam init --url <address> --token <token>`. If there is no token at all, code 3 is returned, as before. Hooks in such a project do not go to the server. The hint is written to `.zeroaimemory/logs/hooks.log` and, as a single line "ZeroAIMemory: … no token for &lt;address&gt; … zam init --url &lt;address&gt; --token …", to the `session-start` output, so the agent and the user see it at session start. The `--token` flag, `ZAM_TOKEN` and tokens in project files still take precedence over the home config. `zam status` writes the source: `Источник токена: ~/.zeroaimemory/config.toml [servers."<адрес>"]`.

In the project root:

```
zam init --url http://<host>:7700 --token <token> --agent claude   # claude | codex | both | kimi
```

`zam init`:
- creates `.zeroaimemory/solution.toml` (a new GUID and directory name; `--id` and `--name` are their own) or reads the existing one and registers the solution on the server.
- inserts the instruction block between `<!-- zeroaimemory:begin vN -->` and `<!-- zeroaimemory:end -->` in `CLAUDE.md` (`claude`) and/or `AGENTS.md` (`codex`). Text outside the block is not changed.
- After confirmation (`--yes` — without prompting), adds the `zam hook …` hooks to `.claude/settings.json` / `.codex/hooks.json` and the `zeroaimemory` server to `.mcp.json` (with M6 — the `"command": "zam", "args": ["mcp"]` stdio proxy). Third-party hooks and servers are left intact. `--no-hooks` and `--no-mcp` — skip. Hook events: `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `SubagentStart`, `SubagentStop`, `Stop`, `PreCompact`, `SessionEnd`, and for Claude Code also `PostToolUseFailure` and `PostCompact`. `SessionEnd` and `PostCompact` are with M6: a session snapshot (see "Session snapshot" below) and a session-end marker, with no output to the agent. `SubagentStop` is available since 0.0.29: the subagent result to the main agent (see "Subagent result" below). The hook timeout (`timeout`) is a generous upper bound on waiting, not execution time: 30 s for tool and subagent hooks, 60 s for `SessionStart`, `Stop`, `PreCompact`, `PostCompact` and `SessionEnd` (for Codex `SessionEnd` is 3 s, Codex accepts nothing more), and 330 s for `UserPromptSubmit` (see "Local request preprocessing"). Earlier `zam init` entries are raised to these limits, while Codex `SessionEnd` is lowered to 3 s. The session start itself raises entries with a timeout below these limits, only upward, with a copy in
  `.zeroaimemory/cache/backups/` (see "Hook timeouts" in the "Local request preprocessing" section).
- writes `.zeroaimemory/.gitignore` (`cache/`, `logs/`, `agent-memory.json`).
- saves the token in `~/.zeroaimemory/config.toml` keyed by the `[servers."<address>"]` server address (not in project files; since 0.0.14-m7.1). It is taken from `--token` or from the old v1 block (in which case it advises issuing a new token, since the old one was stored in a project file). A different token for the same address is replaced only by an explicit `--token`, and tokens for other addresses are left untouched. In `block` mode (the default), the project takes the address from the `ZeroAIMemoryUrl=` line of the block — this is the `server.public_url` server address (or the request address). If it differs from `--url` (a proxy, a hostname instead of an IP), the same token is also written under the block address if there is no token there — `Токен сохранён … [servers."<--url>"] и [servers."<адрес блока>"]`. A repeated `zam init` without `--token` appends the block address if it is missing. A different token under the block address is not replaced, even with `--token` (the address was given by the server — it may point to a different server). `zam init` writes "a different token already exists under address &lt;address&gt; — not replaced; the project with this address block will use the previous token" — check `server.public_url`.
- For `--agent codex`, `.mcp.json` is not written (Codex reads MCP from `config.toml`, see below).
- For `--agent kimi` — the block goes into `AGENTS.md`, MCP into `.kimi-code/mcp.json`, and hooks into the user-level `~/.kimi-code/config.toml` (see "Kimi Code" below).
- After the hooks, it migrates the agents' built-in memory entries for the project to ZeroAIMemory and disables it for the project (see "Agents' built-in memory" below). `--keep-agent-memory` — neither.

**Agents' built-in memory.** In a project connected to memory, the agents' built-in coding memory is not needed. `zam init` migrates its entries to the solution and disables it through the project setting. An agent is considered in use in the project if `zam init` connects it (`--agent`), its directory or settings file exists in the root (`.claude/`, `.codex/`, `.qwen/`, `.gemini/`, `opencode.json`), or the agent has memory for this project. No files are created for third-party agents.

| Agent | Where entries are migrated from | Disabling per project |
|---|---|---|
| Claude Code | `~/.claude/projects/<slug>/memory/*.md` except `MEMORY.md` (`CLAUDE_CONFIG_DIR`, `CLAUDE_CODE_PROJECT_DIR_NAME`, `autoMemoryDirectory`; the slug is the repository path, characters outside `[A-Za-z0-9]` → `-`) | `"autoMemoryEnabled": false` in `.claude/settings.local.json` (personal file; the same key in `.claude/settings.json` also disables it) |
| Codex | `$CODEX_HOME/memories/` and `memories_v2/` (otherwise `~/.codex/…`): `## Thread` files and sections containing the `cwd:` string inside the project | `[features] memories = false`, `[memories] generate_memories = false`, `use_memories = false` in `.codex/config.toml` — Codex reads it only in a trusted project |
| Qwen Code | `~/.qwen/projects/<project-path>/memory/` with `pinned/` and subdirectories, except `MEMORY.md` (`QWEN_CODE_MEMORY_BASE_DIR`, `QWEN_RUNTIME_DIR`, `QWEN_HOME`; `QWEN_CODE_MEMORY_LOCAL=1` — the `.qwen/memory` of the project) | `memory.enableManagedAutoMemory` and `memory.enableManagedAutoDream` = `false` in `.qwen/settings.json` |
| Gemini CLI | `~/.gemini/tmp/<slug>/memory/*.md` (slug — from `~/.gemini/projects.json`; `GEMINI_CLI_HOME`) | `experimental.autoMemory = false` in `.gemini/settings.json`; writing the model to a private `MEMORY.md` key cannot be turned off — a new run carries over the `zam agent-memory import` repeat |
| OpenCode | `<XDG_DATA_HOME или ~/.local/share>/opencode/files/memory/projects/<имя проекта>/` | `experimental.home_memory = false` in `opencode.json` (or in an already existing `opencode.jsonc`) |
| GitHub Copilot | — (memory in the GitHub cloud) | advice only: Repository Settings → Copilot → Memory; Copilot CLI — `"memory": false` in `~/.copilot/settings.json` |
| Kimi Code, Cursor, Antigravity | — (no memory, or the format is not confirmed) | — |

- **Transfer** (the same as `zam agent-memory import`): `feedback` and `project` → insight, `decision`, `reference`, and entries without a known type → `discovery` in the solution, `user` → `discovery` in Knowledge; the title is the `description` of the entry (otherwise `name`), the body is the entry text and the `Источник: встроенная память <агент>, <файл>` string, tags `agent-memory`, `<agent>`, `<type>`; `certainty` is not set. A file in a different format (Claude Code and Qwen Code have no frontmatter) is skipped with a reason. Agent files are not modified or deleted.
- **Duplicates**: a `.zeroaimemory/agent-memory.json` registry (entry hash → id, personal, outside git), a server-side check for similar entries (since 0.0.28), and the server 409 "a similar insight already exists" — a duplicate with a link to the entry. A repeated `zam init` does not create new entries.
- **Possible duplicates** (server 0.0.28 and later): before writing, the server searches memory for similar content — solution insights and Knowledge, notes, Rules rules — by meaning (similarity entirely from `[insights] similar_threshold`, 0.70, and by individual rule and note items), by shared keywords, and by title. A near-verbatim repeat is a duplicate (not transferred). An entry with a similar match found is not transferred: the output shows it and the match with a reason ("Rules rule/communication "…" — similarity with the item "Ask the owner — one at a time…" 0.70") so that a human decides. Transfer anyway — `zam agent-memory import --include-similar`. The same is visible in advance in `zam agent-memory import --dry-run`. On an older server, transfer works as before, plus the line "update zam-server to 0.0.28".
- **Disabling** happens after the transfer and only if it completed without errors. Settings files are covered by the common question about agent files (or `--yes`), merged in place: other keys, order, TOML comments, BOM, and CRLF are preserved. A file that cannot be parsed (for example JSONC with comments) is left untouched — the output names the key. Global user files are never modified.
- **Output**: "Built-in memory of <agent> (<directory>): transferred N, possible duplicates P, duplicates M, skipped S, errors K" with `i:<id>` links, the matches found for possible duplicates and the reasons, then per agent — what was disabled and where, plus advice. A possible duplicate is not an error: the agent's memory is disabled and its file stays in place. On a transfer error: "<agent>: built-in memory not disabled — K errors during transfer; fix the cause and run zam init again" (exit code `zam init` — 0).
- `zam agent-memory import [--agent <a>] [--dry-run] [--include-similar] [--min-score <0.5–1>]` —
  Transfer without disabling (`--dry-run` — a plan without writing, with possible duplicates and duplicates; `--min-score` — its own similarity threshold; a write error — a non-zero exit code); `zam agent-memory status` and the `zam status` line "Built-in memory of <agent>: disabled (<file>) | enabled — to disable: …" — the state without the server.

The `zam init` one-liner from `GET /api/v1/agent-setup` (`init_cmd.linux` / `init_cmd.windows`) is already escaped: values made of letters, digits, and `. _ : / + -` (an address like `http://host:7700`, a token, a GUID) go without quotes, a name with a space goes in double quotes; such a string works for sh, PowerShell, and cmd.exe alike, and the "Agent connection" page shows a single card. Values with other characters go in single quotes of your shell (two cards: sh and PowerShell). In cmd.exe single quotes are ordinary characters: `zam init --url 'http://…'` there rejects it with "server address must start with http:// or https://… address in quotes" — remove the quotes or run the command in PowerShell.

**Server address outside repository files (`--url-to`, since 0.0.13-m6.6).** By default the block contains the `ZeroAIMemoryUrl=<address>` line (`--url-to block`, as before), and `CLAUDE.md` is usually committed: in a public repository this is an internal network address. Block without an address:

```
zam init --url http://<host>:7700 --token <token> --url-to home    # store the address in ~/.zeroaimemory/config.toml
zam init --url http://<host>:7700 --token <token> --url-to local   # store the address in CLAUDE.local.md
```

- `home` — the key `url` at `~/.zeroaimemory/config.toml` (the token goes into `[servers."<address>"]`). Tokens of other addresses and other keys in the file are left untouched. There is one address per machine: if a different one is already written, the command refuses (code 1) with the advice `--url-to local`. If it is the same one (host and trailing `/` are case-insensitive), nothing changes. The mode also works for worktrees: the file is shared.
- `local` — the `ZeroAIMemoryUrl=<address>` line in `CLAUDE.local.md` at the project root (the file's own text is preserved, the previous address line is replaced). `CLAUDE.local.md` is added to `info/exclude` of the repository (the path is `git rev-parse --git-path info/exclude`, the file is shared by all worktrees, the line is `/<project-path-relative-to-repository-root>/CLAUDE.local.md`, the template characters `[`, `]`, `*`, `?` and `\` in the path are escaped) after a prompt, and `--yes` does it without a prompt. A refusal produces a warning. If the line is already there, no prompt. After the write, `zam init` checks `git check-ignore`: the `!` rule in `.gitignore` takes precedence over `info/exclude`, in which case instead of "added" you get a warning. If `CLAUDE.local.md` is already in the git index (committed), the exception does not apply and the address would end up in the repository: `zam init` refuses (code 1) before writing files and registering the solution — `git rm --cached CLAUDE.local.md` or `zam init --url-to home`. The home config address is not changed — this is the mode for several servers on one machine. `CLAUDE.local.md` exists only in its own worktree: in a new worktree you get `zam init --url-to local` (without the repeat flag it would pick `home`, since the address line is not yet in the new worktree). With Codex (`--agent codex|both`), `zam init`
  warns: the Codex agent does not read `CLAUDE.local.md` and will not see the server address in context (as in `home` mode), while `zam`, the hooks and the `zam mcp` address are found — the order in which the agent finds the address does not matter.
- `zam` cuts the address line out of the block itself, so the modes work with a server of any version. If the address also appears somewhere else in the block (a custom administrator template, "Settings → Instruction template"), `home` and `local` refuse (code 1) before writing files: remove `{url}` from the rest of the template text or connect with `--url-to block`.
- A repeated `zam init` without the flag preserves the mode: the old block has no address line, so the address is outside the block (in `CLAUDE.local.md` if it has an address line, otherwise in the home config). Therefore updating the block to the new version does not bring the address back into `CLAUDE.md`. To put the address back into the block —
  `--url-to block`.
- Switching from `local` (`--url-to home` or `--url-to block`) removes the address line from `CLAUDE.local.md`: it takes precedence over both the home config and the block, and a repeat without the flag would pick `local` based on it. The file's own text stays. A file that contained nothing but the address line is deleted. In `block` the line is removed only if the block contains a `ZeroAIMemoryUrl=` line (a custom template with `{url}` elsewhere has none — then the line stays with a warning, otherwise the address would be lost). The `CLAUDE.local.md` symlink is not deleted: text without the address line is written to its target inside the project, and a link pointing outside the project is left untouched by `zam init` with a warning.
- A custom `ZeroAIMemoryUrl=` line outside the block in `CLAUDE.md`/`AGENTS.md` (manual setup) remains in the `home` and `local` modes — it is the user's own text — but `zam init` warns: the address will end up in the repository together with the file.
- In `block` mode inside a git repository, `zam init` warns if `CLAUDE.md` (`AGENTS.md` for Codex) is not excluded from git or is already in the index: "the server address will end up in the repository: zam
  init --url-to home».

After `home` or `local`, `CLAUDE.md`, `.mcp.json` and `.claude/settings.json` contain neither the address nor the token — you can commit them, and then they are available both in the worktree and to colleagues. On another machine, the colleague sets the address with their own `zam init --url-to home` (or the `ZAM_URL` variable).

**Connect without a trace in the repository (since 0.0.19).** If `CLAUDE.md` is shared by the team and tracked by git, but you need the connection only for yourself:

```
zam init --url http://<host>:7700 --token <token> --block-to local --exclude-local --yes
```

- `--block-to local` — the Claude Code block (with the server address) is written to `CLAUDE.local.md` at the project root, and `CLAUDE.md` is not changed. `CLAUDE.local.md` is added to `.git/info/exclude` (with a prompt or via `--yes`), and if it is already in the git index the command refuses (code 1): `git rm --cached CLAUDE.local.md` or `--block-to agent`. A block that was already in `CLAUDE.md` is moved: it is cut out (the rest of the text, the BOM and the line endings are unchanged), and `zam init` prints "block moved from CLAUDE.md — check git diff", so the tracked `CLAUDE.md` returns to its committed state. `--url-to home` also removes the address line (the address goes to `~/.zeroaimemory/config.toml`). A repeat without the flag keeps the mode. Codex does not read `CLAUDE.local.md`: with `--agent codex|both` you get code 1, so connect Codex with `--url-to home --exclude-local` (the block without the address goes into `AGENTS.md`).
- `--exclude-local` — connection files that git does not track (`.mcp.json`, `.claude/settings.json`, `.zeroaimemory/` in full, `CLAUDE.local.md`, `AGENTS.md`, `.codex/hooks.json`) are added to `.git/info/exclude`. If a file is already tracked by git and `zam init` edits it, show the warning "… tracked by git — the edit will end up in the repository" (do not commit such a file or restore `git checkout -- <file>`). With `.zeroaimemory/` excluded, the solution GUID does not end up in the repository: in another clone, run `zam init --id <guid>` (`zam init` prints it). Outside git — "not git — nothing to exclude".
- On the "Agent connection" page, the same result is produced by the "Connect locally" checkbox (server 0.0.19 and later): for Claude Code, a command with these flags and "Text for CLAUDE.local.md"; for Codex and others, a block without an address and a command with `--url-to home --exclude-local`.

The agent's context compression threshold is `--compact auto` (150 thousand tokens) or `--compact <token-count>`. Without the flag, the thresholds are not changed. What is written where is covered in the "Clean context" section below. The "Agent connection" page shows the same command with the flag as a separate fragment.

Memory proxy (since 0.0.36) — `--proxy on` routes agents on this machine through a local proxy. `zam`, `--proxy off` — do not enable (an already enabled one is not disabled). Without the flag, the administrator checkbox "Memory proxy: enable when connecting a project" applies ("Administration → Settings", disabled by default). At any time, run `zam proxy enable` and `zam proxy disable`. For what the proxy does and what it changes in agent settings, see the README, "Memory proxy".

Running it again breaks nothing: it updates the outdated block the same way (`zam status` and the digest at the start of the agent session remind you about it). It does not overwrite broken JSON in `.claude/settings.json` or `.mcp.json` `zam init` — fix the file and repeat.

**MCP Claude Code (M6).** `.mcp.json` connects the stdio proxy `zam mcp`. It takes the address, token (`~/.zeroaimemory/config.toml` or `ZAM_TOKEN`), solution, and machine name the same way `zam` does, and there is no token in the file. The proxy is a subprocess of the agent, like the hooks, so it finds the agent session (see "`zam mcp` session" below). Without it, there are no "already issued" markers and no per-session token accounting. `.mcp.json` from earlier versions (`"type": "http"`, `Bearer ${ZAM_TOKEN}`) keeps working, but without a session — recreate it: `zam init` or the fragment from the "Agent connection" page. The HTTP transport still works for agents without hooks. It needs the `ZAM_TOKEN` variable in the agent's environment (Windows — the command above; Linux — `export ZAM_TOKEN=<token>` in the profile file with `chmod 600`).

The **WebUI "Agent connection" page** assembles the same fragments from the selected options (agent, solution, MCP, hooks, writing to Rules, language), with a "Copy" button for each. You can issue a token there as well — it goes into the installation commands and `zam init`, but not into the block and not into `.mcp.json`. After creating a user or issuing a token, the WebUI opens this page itself. Also there are "Hook hints": which hint types (`session_start`, `prompt`, `pre_tool`, `post_tool`, `checkpoint`) to show to this user's agent. A type is disabled if it is disabled here or in `[hooks]` of the client's `config.toml` file. The administrator edits the block text in "Settings → Instruction template".

**Tokens in the WebUI (since 0.0.19).** "Token name" is a label for yourself, not the token itself: the server shows the token only once, right after issuing. Without a name, the token is not issued (an error appears under the field). On "Agent connection", the name is already filled in as "<agent> · <solution> · <date>" until you edit it. A mistakenly issued token is revoked there with the "Revoke this token" button (after revocation, the commands show the `<token>` placeholder again) or in the lists: "Account" → "My tokens", and for administrators, "Administration" → "Users". A revoked token stops working immediately and permanently. The row is not deleted (history, audit) and moves to the collapsed "Revoked (N)" list.

**Connect with data migration (since 0.0.19).** For a project where the agent has already been working, it is convenient to connect it together with migrating the accumulated data: on the "Agent connection" page, check "Connect with data migration" — "Task for the agent to perform the migration" appears below the text for CLAUDE.md/AGENTS.md. Copy it and give it to the agent at the project root: it will connect the project (`zam init` without a token — the address and token `zam` are taken from `~/.zeroaimemory/config.toml`), migrate its memory and session history, documentation, decisions, pitfalls, tasks, and terms, synchronize the code map, verify the digest and search, and send a report (`zam report`) with numbers, risks, and questions. This takes a long time and consumes tokens. The agent stores secrets only in Vault. You accept the Rules candidates ("Proposals"). The agent does not set axioms. The text depends on the selected agent, solution, and language. The same text is `GET /api/v1/agent-setup?migrate=true` (field `migration_prompt`). Servers older than 0.0.19 do not provide the task — the checkbox is disabled. If `CLAUDE.md` is tracked by git, the task instructs the agent to connect with `--block-to local --exclude-local` (together with "Connect locally" — already in the command).

**Codex.** Hooks are `.codex/hooks.json` (Codex will ask you to confirm them in `/hooks`). MCP Codex reads from `config.toml`: `zam init --agent codex` (without `--no-mcp`) appends the memory server to the project's `.codex/config.toml` — Codex reads this file only in a trusted project. Foreign tables, comments, BOM, and CRLF are preserved. If your own `[mcp_servers.zeroaimemory]` table already exists — the file is not modified. If the server is already in the user-level `config.toml` (`$CODEX_HOME`, otherwise `~/.codex`) — it is not written to the project ("MCP Codex is already in ~/.codex/config.toml"). The (M6) variant is the `zam mcp` stdio proxy: the address, token, and solution are the same as for the other `zam` commands, and the session comes from the `session-start` hook binding. The same text manually — for the user level (`~/.codex/config.toml`, all projects):

```toml
[mcp_servers.zeroaimemory]
command = "zam"
args = ["mcp"]
```

MCP call approval (verified with Codex 0.171.0). Codex asks for approval before calling a tool that can irreversibly change data. With server 0.0.24-m8.3 (M8.3) and newer (the `mcp_tool_hints` flag), this is only `memory_vault`: the secret value is replaced and removed without history. It calls the other memory tools without asking — notes have revisions and a trash, and journal entries are overwritten, not deleted. Codex asks about `memory_vault`, and in `codex exec` with `approval_policy = "never"` it immediately rejects the call ("MCP tool call requires approval, but approval policy is never"). To allow without asking — all tools at once or one by one:

```toml
[mcp_servers.zeroaimemory]
command = "zam"
args = ["mcp"]
default_tools_approval_mode = "approve"   # allow every tool without prompting

# or allow selected tools only (omit default_tools_approval_mode)
[mcp_servers.zeroaimemory.tools.memory_vault]
approval_mode = "approve"
```

The `zam` command from the Codex sandbox (`--sandbox workspace-write`) has no network access by default: in the command environment `CODEX_SANDBOX_NETWORK_DISABLED=1`, on Windows — `os error 10013`, and the `zam log` write does not reach the server. Write through MCP or open network access for the sandbox: `[sandbox_workspace_write] network_access = true` in `config.toml` Codex.

Codex on Windows runs commands in Windows PowerShell 5.1: text passed through a pipe (`'…' | zam log …`) goes to stdin in the console encoding, and Cyrillic turns into `?`. Since 0.0.35-m8.10, commands with a body from stdin or a file — `zam log`, `zam write`, `zam report`, `zam task new`, `zam question ask`, `zam idea new`, and `idea review`, `zam insight supersede`, and `insight append`, `zam cache put`, `zam release add --notes-file` — do not write such a body: code 6 and advice. The flag is: the body is ASCII only, `?` characters occupy no less than a quarter of its visible characters, and there are no fewer than two runs of three or more `?` in a row if the command arguments contain Cyrillic, otherwise no fewer than five (or two if `?` — no fewer than half of the visible characters). `??` code (`a ?? b`, `x ??= y`) and masks where runs are joined by a single character without a space (`????-??-??`, `????.??.??`, `??/??/????`, `?_?`) do not count (a period at the end of a word followed by a space or end of text does not count as a mask). Pass the body as a file (`--body-file F`, for `zam write` and `zam cache put` — `--file F`, file in UTF-8) or set the pipe encoding before the command:

```powershell
$OutputEncoding = [Text.UTF8Encoding]::new($false)
```

If the file itself is already corrupted (not written in UTF-8) — the rejection "body from F without Cyrillic …: the text in the file is already corrupted — rewrite the file in UTF-8": the advice about the pipe will not help here.

An empty body for the `gotcha`, `failure`, `discovery`, `experiment` insight types and for `zam report` is also code 6: parsing without text is useless.

Codex 0.174 command errors: hook `post-tool` takes the exit code `CommandExecution` from the session journal, not from the tool response, which contains only output. A non-zero exit code means an error: its text is stderr, and without stderr it is "Exit code N" plus the tail of the output. The entry for the hook run does not exist in the journal yet, so the hook looks for it a second time after 100 ms, and if it still does not find it, the command is considered successful (as before). Session misses are counted in `.zeroaimemory/cache/codexexit-<session>.json` (`misses` — consecutive, `missed` and `found` — total misses and hits). After three consecutive misses, the hook searches for the entry only in the last 256 KB of the journal, without retry, and one line per session appears in the hooks journal `.zeroaimemory/logs/hooks.log`: "Codex exit code not found in the session journal (consecutive misses: 3, …)". The first hit restores the full search.

The HTTP transport also works, but without a session (no "already issued" markers and no per-session accounting).

```toml
[mcp_servers.zeroaimemory]
url = "http://<host>:7700/mcp"
bearer_token_env_var = "ZAM_TOKEN"
http_headers = { "X-Zam-Solution" = "<agent_solution_id из solution.toml>" }
```

**Kimi Code (with M8, verified against the installed Kimi Code 2.7.3).** In the project root:

```
zam init --url http://<host>:7700 --token <token> --agent kimi --yes
```

- The block goes into `AGENTS.md`, the same one as for Codex (both agents read a single file, and the block template for Kimi is the Codex template).
- MCP — the `zeroaimemory` server (`"command": "zam", "args": ["mcp"]`) in `.kimi-code/mcp.json` of the project, UTF-8 without BOM. Other servers are left intact, and our previous one is replaced. Kimi reads this file after the project is trusted.
- `zam` in the `Bash` tool command of Kimi Code writes to the agent session (since 0.0.24-m8.3). Kimi Code (verified against 2.8.1) sets the `Bash` commands a `KIMI_CODE_SESSION_ID` variable containing the id of its session. `zam` uses it to detect that it was launched by an agent and credits the write (`zam log changelog` and others) to that session, so the `Stop` reminder does not arrive after a write.
- Hooks go into the **user** `~/.kimi-code/config.toml` (or into its `config.toml` if `KIMI_CODE_HOME` is set). Kimi has no project-level hooks, so they are **shared across all of the user's projects**. `zam init` writes `[[hooks]]` entries with the `zam hook <command> --agent kimi` commands and only the `event`, `matcher`, `command`, `timeout` fields (Kimi rejects extra fields, and the whole file would stop loading). Our own previous entries (a command starting with `zam hook ` and containing `--agent kimi`) are replaced, while other hooks and other settings stay in place and the file formatting is preserved. Before writing, a `config.toml.bak-zam` copy is made. If `config.toml` is a symbolic link (a shared config in the settings repository), its target is written. The result is the line "Kimi hooks written to <path> — they are shared across all of the user's projects". A broken `config.toml` is not overwritten by `zam init` (exit code 1). To check the file, use `kimi doctor`. `--no-hooks` — without hooks.
- In a project without memory (no `.zeroaimemory/` and `solution.toml` found going up from the directory), Kimi hooks stay silent: no requests to the server and no files in the project.
- The Kimi hook text reaches the model only together with the user request (`UserPromptSubmit`). Therefore the session start digest (and the recovery package after `resume`), the hints before an edit and a command (`PreToolUse`), the error hints (`PostToolUseFailure`) and the knowledge about a file read arrive as the first text of the **next** request — the digest first, then the rest in order, without repeats. A new hint about the same subject (tool error, trigger, file) and a new digest replace the previous ones. File knowledge lives for 2 h, everything else for a day. The queue holds no more than 32 hints. Beyond that, file hints are dropped first, and the digest never is. More than three file hints are combined into a single line. An error hint counts as shown only after delivery. The server does not mark a hint dropped by expiry or eviction, so it may arrive again. The reminder to write up the results at `Stop` works as in Claude Code. Kimi has no package for a subagent (`SubagentStart` writes only the session journal), and after context compaction the agent takes the recovery package itself — `memory_recall event=recovery`. The subagent result (`SubagentStop`) reaches the main agent with the next request.
- Kimi Code 2.9.0 expects the `PostToolUse` hook on tool success and accepts a result replacement, while the startup digest is the `additionalContext` field. From 0.0.40 on Kimi 2.9.0 and later, hints arrive immediately: attached to a short tool result (under 2000 UTF-16 characters — Kimi passes only the beginning of the output to the hook), after a blank line the queued hints are appended — to an error, triggers, others, file knowledge. Long results are left untouched and hints wait for the next short result or request. The startup digest goes straight into the session context. `session-start` determines the version: `kimi --version` (the Kimi process that launched the hook, otherwise `~/.kimi-code/bin/kimi`) only when a threshold is set and the binary changes, cache is `~/.zeroaimemory/kimi-version.json`. If the probe does not respond in time, retry after an hour. The session start makes the decision and writes a line to `.zeroaimemory/logs/hooks.log` ("Kimi 2.9.0: hints — with the tool result" or "… — with the next request"). If the Kimi binary changes mid-session, hints go with the next request until the next session start. To disable, set the `ZAM_KIMI_INJECT=0` variable in the Kimi Code environment.
- The session snapshot comes from the `~/.kimi-code/sessions/<working-directory>/<session>/agents/main/ wire.jsonl` journal (hooks find the path via `session_index.jsonl`). Manually — `zam session snapshot --transcript <wire.jsonl>` (the format and session id are taken from the file).
- On the "Agent connection" page there is the "Kimi Code (AGENTS.md and Kimi hooks)" option: a block, `.kimi-code/mcp.json` and `~/.kimi-code/config.toml` fragments, and the `zam init --agent kimi` one-liner. "Connect with data migration" is the same task, plus Kimi memory and journals.

**`zam mcp` response ordering.** The proxy handles up to 16 requests in parallel, so responses arrive **out of request order** — JSON-RPC allows this, and a response is matched to its request by `id`. A client that sends dependent requests (for example, `memory_vault set` followed by `get` with the same name, or writing a note and then reading it) must **wait for the response** to the first before sending the second, otherwise the second may execute first. MCP clients (Claude Code, Codex) wait for responses on their own. This matters for your own scripts over stdio.

**`zam mcp` session (M6).** The "already issued" markers and per-session token accounting work only with an explicit session. `zam mcp` takes it in order: the `ZAM_SESSION_ID` variable (scripts, benchmark runs), then the `.zeroaimemory/cache/agent-<pid>.json` binding file written by the `session-start` hook (`zam mcp` finds it by the agent process shared with the hook, no more than once per second. The file must be no older than 12 h, and if several match, the newest is used. A new session after `/clear` is picked up on the next call). The Claude Code MCP subprocess does not pass a session id variable. Without a session, MCP works but without "already issued" markers and without per-session accounting: issued tokens go into the user's shared counter (`GET /api/v1/sessions/unattributed`. From 0.0.15-m7.2 — `zam sessions tokens --unattributed`). Long calls (attachments, CPU reranking) — `zam mcp` waits up to 10 min. `zam` must be in the agent's `PATH` — `zam init` will warn if it is missing. How much memory each session received is `zam sessions tokens [<id> | --last N]` (the "event · calls · tokens · already issued" table and the share of repeated reads. `--subagents` includes the session's subagents. From 0.0.18-m7.5 — the line "hints shown: N/M (p %)": how many
hints shown the agent opened. On server 0.0.17 it is "—") and the WebUI "Sessions" page.

**Your own MCP or REST client (M6).** An agent without `zam` passes the session itself: via the `X-Zam-Session` header or the `session_id` argument on `memory_search`, `memory_read`, and `memory_recall` — one persistent id per session, up to 128 characters. If both are set and differ — error 400 (before M6, the argument won over `memory_recall`). Without a session everything works, but without "already issued" markers, and the write is credited to the user's hooks' last session (top-level sessions only, not subagents). The client learns what the server supports from the `features` list in `GET /api/v1/health`. Compatibility rules and the meaning of each flag are in [`docs/api-compat.md`](api-compat.md).

**Session snapshot (M6).** An agent session can be interrupted (limit, closed window, crash) before the agent writes its summary. For this case, hooks `zam` during the session — at `Stop` (no more than once a minute, if the journal has grown by 16 KiB or a new request has arrived), on context compression, and at `SessionEnd`, and after an interruption — at the next startup — take from the agent journal (`transcript_path`; without an LLM and without agent tokens) a short snapshot: the tail of the compression summary, the latest human requests (up to 5, 500 characters each), changed files (up to 20 paths inside the project), and commands (up to 10, first line only, without output). Agent responses and reasoning, tool output, and file contents are not included. Secrets are masked (`‹secret›`) by the client before sending and again by the server; in commands the client also masks flag values that the scanner does not know (`--password X`, `--token X`, `-pXXX` for mysql and `sshpass`, `-u user:pass` for curl, wget and similar, headers `Authorization:` and `X-Api-Key:`). The snapshot is up to 16 KiB, one per session; it is stored on the server in the user database for 14 days (`[snapshot] keep_days`) and is visible on the WebUI "Sessions" page. The next session of the same solution receives it in the digest as the "Last known state" section —
— only if the previous session was interrupted (after a normal session end and after `/clear` the section is absent) and its task has not been updated for a long time (or there is no task and files were changed); after context compression — in the recovery package (without the summary). Hook `session-start` determines whether the session was interrupted on the same computer by its agent processes: bindings `.zeroaimemory/cache/agent-<pid>.json` and the last session startup file `agent-s-<name>.json` store the pid, creation time, and agent process name of each session startup. If the process of the last startup is alive and this is its last session — the session is running, no matter how long it is silent; if the processes of all its startups have terminated — the session is interrupted immediately. The rule "silent for more than 10 minutes — interrupted" (both the session itself and its subagents are silent) remains when processes decide nothing: sessions of other computers and other environments (WSL and Windows with a shared project directory, container); a previous session of a process that is already running a new one; a session continued in a second process when the second has terminated but the first is still alive; the agent is not found among the hook's ancestors; the binding is older than 12 hours (a session without a new startup); server up to 0.0.35-m8.10. Startups older than 12 hours are not taken into account: a session opened in the first process more than 12 hours ago and
continued in the second, after the second has terminated, is considered interrupted, even if the first is still working with it. The scanner does not recognize a password named in words — do not dictate secrets in chat.

The toggle is in `~/.zeroaimemory/config.toml` (or `<project>/.zeroaimemory/config.toml`, which is stronger):

```toml
[hooks]
session_snapshot = false   # leave the agent log closed. Defaults to true
```

There too, `snapshot_tail_kb` (2048 — how many KiB of the journal tail to read, 64..16384) and `snapshot_ms` (250 — snapshot build time limit, 5..5000 ms; for `PreCompact`, `PostCompact`, and `SessionEnd` — no less than 1000). Other client keys `[hooks]`: hint types
`session_start`, `prompt`, `pre_tool`, `post_tool`, `checkpoint`, `subagent_start`,
`file_context`, `session_journal`, `recovery`, `code_map` (`false` — disable; see "Hook hints" above), with M6 — `checkpoint_impact` (`false`; `true` — before completion the hook names the knowledge that the edit could have made incorrect) and `holdout` (0; share of control-group sessions in A/B measurements, up to 0.5), with M8.7 — `late_delivery` (`true`; `false` — a digest that did not make it to the hook's deadline is not delivered by the next hook) and `remind_cooldown_min` (60, 1..1440 — no more often than this a reminder at `Stop` about a task with an outdated step), with M8.8 — `subagent_handoff` (`true`; `false` — the subagent's summary is not collected and not passed to the main agent) and `subagent_min_actions` (20, 1..10000 — from this number of actions the subagent without memory writes returns once to writing findings, for Claude Code, and the main agent receives the line "subagent did not write findings"). On the server, `recall.snapshot_tokens = 0` disables the snapshot display (the snapshot is still stored). An agent without hooks takes the snapshot itself: `zam session snapshot --transcript <file> [--format claude|codex|kimi] [--session <id>]`.

The full protocol of the agent's work with memory is `zam guide` (`GET /api/v1/agent-guide`).

**Agent connection check (since 0.0.19-m7.6).** Checklist after `zam init`: the connection works, and the memory issued is considered to belong to its own session. The `.zeroaimemory/logs/hooks.log` lines and `.zeroaimemory/cache/` files are in the project root; sessions and what it issued are `zam sessions tokens` (without id — the agent session) and the WebUI "Sessions" page.

*Claude Code* (items 1–3 — the agent in its session, 4 — the human in the agent window):
1. `echo $CLAUDE_CODE_SESSION_ID` in the Bash agent is a non-empty id, the same as in `.zeroaimemory/cache/session.json` (written by the `session-start` hook): `zam` commands run by the agent count toward this session.
2. After the first memory tool call in `.zeroaimemory/cache/` there is `agent-<pid>.json` with the same `session_id`, and `zam sessions tokens` shows MCP calls in this session — `zam mcp` and hooks in one session. `zam sessions tokens --unattributed` does not grow in the meantime. `zam status` at the project root finds the solution — the `zam mcp` directory is the same.
3. A subagent writes to memory through the same `zam mcp` — its calls go to the parent session (`zam sessions tokens --subagents`).
4. Closing the window — `hooks.log` shows the end-of-session snapshot line, and on "Sessions" the session is completed. `/clear` — a new id in `session.json`, and the previous session has no "Last known state" section. `resume` — the session with the previous id continues. Send the `hooks.log` lines and the `zam sessions tokens --last 3` output if anything is wrong.

*Codex* (snapshot verified against the Codex 0.174.0 journal, no live hook verification for this release): `zam init --agent codex` in a test project, confirm hooks in `/hooks`, MCP — `zam mcp` in `config.toml` (above). Run a short session with a memory request, then close it. What to check: in `hooks.log` — the `session-start` hook lines and the snapshot line (the "agent journal not read" line or its absence shows whether Codex passed `transcript_path` to the hook), the end-of-session line (`SessionEnd`). `echo $CODEX_THREAD_ID $CODEX_SANDBOX` in the agent command. `zam sessions tokens` — the Codex session and MCP calls in it. Send `hooks.log`, the output of these commands, and the Codex version. The Codex journal itself — only with your permission, one at a time, for test fixtures.

*Kimi Code* (live verification — after release): `zam init --agent kimi` in a test project and `kimi doctor` (`config.toml` — OK). In Kimi — trust the project and `/mcp` (`zeroaimemory` server). Short session: in the first reply the agent sees the digest in its response. Edit a file with a trap — in the next reply the `ZeroAIMemory: для …` hint appears. On close — `hooks.log` shows the `session_end` snapshot line. Send `hooks.log`, the `zam sessions tokens --last 3` output, and the Kimi version.

**Block templates** are edited by the administrator: `PATCH /api/v1/admin/settings {"agent_setup": {"templates": {"claude.ru": "…"}}}` (`<claude|agents|codex>.<ru|en>` keys. Kimi Code takes the Codex template, `null` — restore the default template. `{url}` substitution is required, there is also `{solution}` and `{rules}`). Each save increments the block version — agents receive a reminder to update it.

## Working with notes from the CLI

`zam` finds the address and token the same way as `zam status`. Each command has `--url`, `--token`, and `--json` flags (JSON output). The full token is not printed (`zam status` shows the `zam_XXXXXXXX…` prefix, like the WebUI token list).

**Target** — `[пространство:]путь`: `knowledge` namespace, `rules`, `human`, `solution`, or the solution GUID. Without a prefix — the solution from the nearest upward `.zeroaimemory/solution.toml` (`id` and `name` fields), and if there is none — `knowledge`. A single name without `/` (`zam read Сборка`) resolves the same way. In `read`, `history`, `write`, and `attach` you can pass a node id (26 characters, as printed by `zam`) or a `n:<id>` reference instead of a path. `zam read` also accepts `zam search` result references to journal entries — `i:<id>` (insight), `c:<id>` (changelog), `e:<id>`, `r:<id>`. The entry text is printed (`--tier L0` — the title), with `--json` — the `/read` response element. Quote paths that contain spaces or Cyrillic characters.

```
# tree with short summaries (L0). Set --depth from 1 to 5
zam tree knowledge:
zam tree "knowledge:Инструменты" --depth 2

# write from stdin or --file and print <id>@<revision>
echo "# Bash скрипты" | zam write "knowledge:Инструменты/Bash скрипты" -m "первая версия"
zam write "knowledge:Инструменты/Bash скрипты" --file note.md --base-rev 3 --l0 "Полезные скрипты"

# read Markdown exactly as stored, preserving bytes and line endings
zam read "knowledge:Инструменты/Bash скрипты"
zam read "knowledge:Инструменты/Bash скрипты" --section "Установка > Linux"
zam read "knowledge:Инструменты/Bash скрипты" --section "Linux"   # unique suffix of a heading path. PATCH requires the full path
zam read n:<id> i:<id> --batch                   # references from zam search in one batch
zam read <id> --tier L1                          # L0 summary and L1 table of contents
zam read <id> --rev 2                            # specific revision
zam read knowledge:a knowledge:b                    # each result starts with a line like “--- target ---”
zam read n:<id> --focus "настройка прокси"       # focus (since 0.0.11-m6) returns the table of contents and the most relevant sections
zam read n:<id> --range r7:1200-3400             # read an omitted range such as range:r7:1200-3400 from a focus result

# revision history (rev, time, author, machine, message), diff and rollback
zam history "knowledge:Инструменты/Bash скрипты"
zam history "knowledge:Инструменты/Bash скрипты" --diff 1..3
zam history "knowledge:Инструменты/Bash скрипты" --revert 1

# search Markdown in the current solution, Knowledge and Rules. Use --all for all solutions
# matching glossary terms appear first, up to two cards. Capitalize acronyms
# (since 0.0.20-m7.7). Set terms_first = false in [search] for normal ranking
zam search "bash скрипты"
zam search docker --all --mode notes --top-k 5
# budget and filters (since 0.0.13-m6.6) for file-specific gotchas and failures with history
# stderr reports how many cards were shown, cut by --budget or omitted for low scores
zam search "сборка" --kind insight --insight-kind gotcha --insight-kind failure \
  --file src/build.rs --history --budget 2000

# print an _attachments/… link to insert into a note
zam attach "knowledge:Инструменты/Bash скрипты" ./схема.png
```

`write` creates a note if it does not exist, and replaces the text of an existing one with a revision check (`--base-rev` or current). If the note was modified from another machine, the command prints a diff from your base revision to the current one to stderr and exits with code 4. Before the first write to a solution, it is registered on the server via `solution.toml`. The machine name is recorded in the revision history: `ZAM_MACHINE`, otherwise `COMPUTERNAME` (Windows), `HOSTNAME`, or `/etc/hostname` (Linux). `ZAM_MACHINE` is set by the `zam` install command. `zam mcp` finds the machine name the same way, so hooks and MCP from one machine belong to one session. MCP over HTTP knows the machine only from the `X-Zam-Machine` header (the previous `.mcp.json` fragment passed
`"X-Zam-Machine": "${ZAM_MACHINE:-}"`).

Command exit codes: 0 — success, 1 — configuration (no address, broken `solution.toml`), 2 — server unavailable, 3 — no token or it was rejected (including no write permissions), 4 — revision conflict, 5 — not found, 6 — invalid input (arguments, path, not UTF-8).

**Journal commands from the CLI** (`zam log insight`, `zam task`, `zam question`, `zam idea`). The shared scope is Knowledge: the `--global` flag applies to feeds, entries, and Vault (for `zam log insight` it is `--scope global`). `--knowledge` is its synonym (since 0.0.13-m6.6; before that, `zam idea` only had `--knowledge`). `zam insight|task|question|idea list` feeds print one page at a time — insights at 50 entries per page (the server default), tasks, questions, and ideas at 200. There is also a line in stderr: "shown N, more available: --limit 200 or --all". `--all` walks the feed to the end. Since 0.0.13-m6.6:

```
# ADR fields for --kind decision only. Repeat --option for up to eight rejected alternatives
zam log insight --kind decision --title "Кэш сборки: sccache" --context "сборка 20 минут" \
    --option ccache --option "без кэша" --chosen sccache --rationale "работает с MSVC" \
    --decided-by human --revisit-if "появится удалённый кэш" < решение.md
# record verified findings with all three evidence flags or --evidence-file F
zam log insight --kind discovery --title "sccache ускоряет сборку вдвое" --certainty theorem \
    --evidence-checked "3 сборки" --evidence-method "чистая и повторная сборка" \
    --evidence-result "20 мин → 9 мин" < вывод.md
# task owner, estimate in minutes, references and priority (server 0.0.12-m6.5 or later)
zam task new --title "Кэш сборки" --next "замерить" --owner human --estimate 90 \
    --link https://example.invalid/pr/1 --priority high < план.md
zam insight list --global --all
```

Solution flags have a different form (for `zam insight supersede` without `--kind` — the type of the replaced entry) — code 6 before the entry. Without `--certainty`, the agent's insight receives `hypothesis`, and `zam` writes a line about it in stderr: "certainty: hypothesis (agent default; verified — --certainty theorem and proof)". stdout remains `<id>@<rev>`. A flag value starting with "-" is passed via "=": `zam log term … --code=--dry-run`.

**Hint usefulness** (since 0.0.16-m7.3). `zam insight show` prints "shown: N · opened: M · useful: K · not useful: L". "Opened" is how many agent sessions read the entry (`memory_read`, `zam read`, `zam insight show` in the agent session) after it was delivered to them as a hint in the same session. This is a lower bound: the agent may have had enough from the hint line itself, in which case it "did not open" it. Opens are counted from the server update to 0.0.16-m7.3. A server of an earlier version — a line without "opened". "Noisy" entries (often shown but never opened or marked useful) are selected by the server via the `kind=insight&noisy=1` feed (`docs/api-compat.md`, "Hint opens").

## Note export (since 0.0.27-m8.6)

A note is exported as a file — Markdown or PDF. In the WebUI — "Export…" in the note's context menu and in the action panel of an open note. From the CLI — `zam export <[пространство:]путь | n:id> --format md|pdf -o <файл>` (without `--format` — by file extension). API — `GET /api/v1/nodes/{id}/export?format=md|pdf` (`docs/api-compat.md`, "Note export"). The file name is the note name.

- **Markdown** — text as stored, with frontmatter. By token (agent, `zam`), secret values are replaced with `‹secret›`. The source is exported from the WebUI.
- **PDF** is built by the server itself, without external programs: the [Typst](https://typst.app) library (Apache-2.0) inside `zam-server`, fonts embedded — Noto Sans, JetBrains Mono, Noto Sans Math, and Noto Sans Symbols 2 (SIL OFL 1.1, `LICENSES/PDF-FONTS-OFL.txt`; licenses of Rust dependencies are in `LICENSES/THIRD-PARTY-RUST.html`). Text in the PDF is selectable and searchable, headings become bookmarks, links are clickable. The PDF contains headings, paragraphs, bold, lists and tasks, tables, code with highlighting, quotes and callouts, footnotes, and inline images (PNG, JPEG, GIF, WebP, SVG). Mermaid diagrams and formulas are rendered as source text in a monospace font. Wiki-links and attachment links are rendered as text. External images are not downloaded (caption-link). Emojis and CJK characters are rendered as empty squares. Long code words without spaces (hashes, base64) contain invisible break points (U+200B) — when copying from the PDF, they end up in the text.
- **Limits.** PDF — for notes up to 1 MiB (larger — 413, export Markdown instead). One PDF is built at a time (busy — 503 with `Retry-After: 5`). A build longer than 60 s — 503. Building 1 MB of text takes about 2 s and up to 0.5 GB of memory. A typical note — a fraction of a second. Images — up to 64, file up to 20 MiB, all together up to 64 MiB, raster up to 50 Mp. The rest — as a caption.
- The `zam-server` executable with PDF export is about 38 MB larger (Typst and fonts).

## Vault: secrets and master key

Vault stores credentials, tokens, and links (§7.6 of the specification). The value is encrypted (XChaCha20-Poly1305) with the user's data key, which in turn is protected by the server master key. Values do not enter search, FTS, Qdrant, the server journal, or audit. Every reveal is written to audit (`vault.reveal`: token, session, machine, time).

Entries are created and edited in the WebUI (the "Vault" page of the solution or personal Vault: "New entry", "Edit", "Delete" with confirmation; since 0.0.19-m7.6), by the `zam vault set` command, and via REST. The value in the form is write-only: after saving it is not shown, and when editing, an empty field leaves the previous value (the server re-encrypts it under the new revision). If the entry was changed elsewhere — the dialog reports the new revision, and the typed input is kept.

**Master key** — 32 bytes in base64:
- `ZAM_MASTER_KEY` (takes priority over the file), otherwise
- file `[vault] master_key_file`, default `<data_dir>/master.key`. The file is created automatically on first run while `system.db` contains no Vault keys: atomically (via `master.key.tmp` and a hard link, without overwriting an existing file). On Linux the file permissions are 0600. On Windows the file receives a protected DACL: full access only for the owner, SYSTEM, and administrators (inheritance from the directory is disabled). Permissions are set at file creation time (Linux — `0600`, Windows — DACL inside `CreateFileW` itself): a file with directory permissions never exists for even a moment. A key placed manually keeps its own permissions — restrict them yourself (the server checks them at startup, see below).

**Back up the master key separately from the data directory backup.** A backup without the key does not expose secrets, but they also cannot be restored without the key.

**By default the key is stored inside the data directory itself** (`<data_dir>/master.key`), alongside the wrapped user keys (`system.db`) and ciphertexts (`users/*.db`). Therefore a full backup of the data directory (`tar data/`, a copy of the folder) **together with `master.key` exposes the entire Vault** to anyone who obtains it. To prevent this:
- store the key outside the data directory: the `ZAM_MASTER_KEY` variable (base64, 32 bytes; set in the service environment, not in `config.toml`) or the `[vault] master_key_file` / `ZAM_VAULT__MASTER_KEY_FILE` path on another volume or in a directory with restricted access;
- if the key remains in `<data_dir>`, exclude `master.key` from the data directory backup and store a copy separately (password manager, separate media);
- when restoring from a backup, return owner-only permissions to the key (Linux — `chmod 600`; Windows — access only for the service account and administrators): the server preserves the permissions of the restored file as-is.

**Permission check at startup.** If the master key file can be read by anyone other than the owner, the server writes a warning (WARN) to the journal and continues running, the Vault is not blocked:

```
WARN файл мастер-ключа Vault доступен не только владельцу: ограничьте права (Linux: chmod 600;
     Windows: только владелец, SYSTEM и администраторы) path=… access=…
```

`access` — what exactly is wrong: on Linux `права 644` (any group or other bit, that is, broader than 0600), on Windows `DACL разрешает чтение: S-1-5-32-545, …` — account and group SIDs other than the server account, SYSTEM, and administrators, whose DACL grants read access (for example, `S-1-5-32-545` — "Users", `S-1-1-0` — "Everyone", `S-1-5-11` — "Authenticated Users"). The file owner (and `OWNER RIGHTS`) is not considered foreign only if it is the server account or administrators: a key restored from a backup by another user and still owned by that user will produce a WARN with that user's SID — change the owner (`icacls "<data_dir>\master.key" /setowner <service-account>`) or recreate the file as the service account. The warning repeats at every startup until the permissions are fixed. How to fix:

```bash
# Linux (owned by the service user)
chmod 600 <data_dir>/master.key
```

```powershell
# Windows. Disable inheritance and keep only the owner, SYSTEM and administrators
icacls "<data_dir>\master.key" /inheritance:r /grant:r "*S-1-3-4:F" "*S-1-5-18:F" "*S-1-5-32-544:F"
```

Permissions set intentionally (for example, 0640 for a backup agent) are not changed by the server — it only warns. If the file cannot be checked, the journal contains a WARN "failed to check permissions of the Vault master key file".

Moving the key to `master_key_file` or `ZAM_MASTER_KEY` — same value, no new key needed: copy the contents of `master.key` (server stopped), set the path or variable, delete the file from the data directory, and start the server. The value must match the previous one, otherwise the Vault will be blocked (see below). If the key is lost, replaced, or `ZAM_MASTER_KEY` differs from the previous one, the server runs but the Vault is blocked: Vault endpoints return 503 `/problems/vault-locked`, the reason is a single WARN line in the journal. A new key is not silently created in this case. Restore the previous file or variable and restart the server.

```
# pass the value via stdin or a hidden terminal prompt. Never use command arguments
printf '%s' "$GITHUB_TOKEN" | zam vault set github --type token --link https://github.com --global
zam vault set postgres --type connection_string --username app      # Vault for the current solution with hidden input
zam vault list --global --q git                                      # search public fields without revealing values
zam vault set stage --type host --purpose 'приёмочный стенд' --address 192.0.2.5:22 --limits 'только ночью' --global  # environment variable with an optional value (--secret-stdin)
zam vault get github --global --raw                                  # print only the value to stdout
zam vault rename stage stage-old --global                            # renaming creates a revision (If-Match)
zam vault mv postgres --to global                                    # move from the solution Vault to your personal Vault with --to global|solution|<GUID>
zam vault rm stage-old --global                                      # soft delete
```

`add` — synonym for `set`, `delete` — synonym for `rm`.

`--global` — personal Vault (Knowledge, for all projects), without it — the solution Vault from `solution.toml` (`--solution GUID`). The solution Vault is stored in your user database: the owner and other participants of the shared solution cannot see it. A repeated `set` with the same name creates a new revision; previous values are revealed only to an administrator (`GET /vault/{id}/revisions?reveal=1&rev=N`).

A host or stand shared across projects (workstation, memory server) goes into the personal Vault (`--global`); project-only goes into the solution Vault (no flag). The default is the solution Vault, so `zam vault set --type host|environment` without `--global` and `--solution` when creating an entry prints to stderr the line "written to solution Vault «<solution name>»; shared across projects — --global (move: zam vault mv "<name>" --to global)". A new revision of an existing entry does not print this. If an entry landed in the wrong place — `zam vault mv <name> --to global|solution|<GUID>` (from where — `--global` or `--solution`, as with other commands; `--to solution` — the solution from `solution.toml`): write permissions in both scopes and an unlocked Vault are required. A move is a new revision with the same name, data, and value (id and history are preserved, the value does not go through the client). Moving into the same scope does not create a revision. Audit — `vault.move` with `from` and `to`. If the name is already taken at the target — code 4, the entry stays in place. The server before `0.0.13-m6.6` does not know about moves (no `vault_move` flag in `GET /health`): code 1 "server does not support Vault entry moves: zam-server 0.0.13-m6.6 or later is required".

`rename` passes `If-Match` to the revision that was read: if the name is taken in the same scope or the entry changed between reading and editing — code 4. Deletion (`rm`) is soft: the name is freed, revisions and audit `vault.delete` remain (the administrator can see the history of a deleted entry). The agent via MCP (`memory_vault action=delete|rename|move`, fields `new_name` and `to`) under the `zam guide` protocol deletes only its own erroneous entry or acts at the request of a person.

When the Vault is locked, the list and metadata still respond: `GET /spaces/{space}/vault`, `GET /vault/{id}` without `reveal` and `GET /vault/{id}/revisions` — 200 with the `locked: true` field and `reason` (only open fields: name, type, binding, dates). `zam vault list` prints the list and to stderr the line "Vault is locked: <reason>". The WebUI shows the list with a banner and a disabled "Show" button. Values (`reveal=1`), creation, editing, deletion, and moves — 503.
`vault-locked`.

If `ZAM_MASTER_KEY` is set, the key file is neither created nor read: back up the variable value the same way as the file. Key rotation (re-encryption) is not supported in M3.

## Shared access to a solution

A solution (agent project, `agent_solution_id` from `solution.toml`) is stored in the database of the user who first registered it — the owner (§11.6 of the specification). Another user whose agent accesses the same GUID receives an access request `pending` and, until the owner responds, gets 403 `/problems/solution-access` (`state: pending`) for reading and writing the solution. Search excludes the solution with a `solution access pending` warning. `GET /triggers?solution=` for an unavailable solution (`pending|rejected|revoked`, unknown GUID) responds with 200 with Knowledge triggers and `warnings` instead of a denial.

```
zam solution access requests               # owner view of pending requests for the current solution
zam solution access approve Борис          # grant read/write access (rw) or use --ro for read-only access
zam solution access mode Борис ro          # change the approved access level (rw | ro)
zam solution access reject Борис --reason "не наш проект"
zam solution access revoke Борис           # revoke access starting with the next request using this token
zam solution access list                   # all requests and members
zam solution rename "Новое имя"            # rename a solution as its owner or an administrator
```

The same applies to `POST /api/v1/solutions/{guid}/access/{user}/approve|mode|reject|revoke` and the WebUI pages "Administration → Solutions" (for the administrator) and "My solutions" (for the user — their own solutions): the "Access" button next to a solution reveals the participants. The mode in the table is either "write" or "read-only". For a pending request — "Approve with write", "Approve read-only", "Deny" (with a reason). For an approved participant — "Make read-only" or "Allow write" (under the button — what they will be able to do: "Can only read and search" / "Can edit notes and journals"; the dialog asks for confirmation, focus is on "Cancel") and "Revoke". Changing the mode is the same as `zam solution access mode <user> rw|ro` (`POST …/access/{user}/mode {"access": …}`): only for an approved participant — if revoked or denied in another tab, it does not approve again but responds with a denial (409). It takes effect from the participant's next request, and the audit journal records `solution.access.mode`. The participant sees only the solution space in the owner's database: the owner's Knowledge, Rules, Human, and Vault are unavailable to them (404). Their edits go into the owner's database as revisions under their user and token, and they keep their own Vault for the solution in their own database. Permissions are checked on every request: after revocation, already
the next request from the same agent gets 403 (`state: revoked`). `zam status` shows the role in the current solution and the number of pending requests to your solutions.

What a `ro` participant (read-only) sees in the WebUI: notes, journals, search, "Links", revision history with diff, space export, and "Useful / Not useful" ratings on insights. They have no write actions: in the tree — "New note/folder", "Rename/move", "Delete" (a space keeps only "Export (.zip)"), for a note — "Edit" (and file attachment), "Revert to this", in journals — "New insight / task / idea / term", "Modify", "Delete", "Trash", "Replace", "Revoke", "Review", "Change reliability status", "Triggers", "Edit ADR", status change and task step (step — as text), answer to a question (options — as a string), decisions on an idea, "New entry", and Vault editing. In the journal header — a "read-only · owner <name>" label with the hint "… To write, ask the owner to grant write access", for a note — the line "Read-only: access granted by the decision owner": writing becomes possible when the owner clicks "Allow write" in "My decisions" (or
`zam solution access mode <user> rw`, `POST /api/v1/solutions/{guid}/access/{user}/mode {"access": "rw"}`). If the mode changes while the page is open, the buttons appear or disappear on
the next opening of the journal or note, and an earlier click gets the rejection "Insufficient permissions: write denied: participant access to the decision is ro". A `rw` participant, the owner, and the administrator see all actions.

## WebUI: user sign-in

WebUI sign-in is shared: the administrator signs in with the login and password from the configuration (`[admin]`), a user — with their own name (case-insensitive) and the password set by the administrator.

1. "Administration → Users" → "Set password" for a user (no shorter than 10 characters, same for `POST /api/v1/admin/users/{id}/password {"password": "…"}`). The password is stored in `system.db` as argon2id.
2. Pass the password to the user. On first sign-in the WebUI prompts them to change it, and until the change other sections are closed (403 `password-change-required`).
3. "Close sign-in" (`DELETE /api/v1/admin/users/{id}/password`) erases the password and closes the user's sessions, while their agents' tokens keep working. A disabled user cannot sign in (401), and their open sessions stop working.
4. A session lasts 7 days without activity and no longer than 30 days from sign-in. When it expires, the WebUI shows the sign-in window over the open page, and text typed in open windows is preserved. Signing out in one tab closes the other tabs of the same browser (sign-in screen), and signing in opens them.

A user sees only their own memory (Rules, their own Human, Knowledge, their own decisions) and the shared decisions available to them. They have no "Users", "Administration", "Settings", or full "Index" sections (403 on the server), but they have "My decisions" (access requests for their own decisions), "Account" (password change, issuing and revoking their own tokens `rw`/`ro` — `GET/POST /api/v1/auth/tokens`, `DELETE /api/v1/auth/tokens/{id}`), and a banner for re-splitting their own database. They write as a person (`author_kind = human`), and the `certainty` change reason is not required of them. The sign-in attempt limit is shared with the administrator — 5 per minute per IP. `auth.login.user` and `auth.login.user_failed` are written to the audit log (without the entered login and password),
`user.password.set|clear|change`.

## WebUI: notes

The WebUI opens at the server address (`http://<host>:7700/`) after the administrator or a user signs in.

- On the left is the tree of users and their spaces (Knowledge, Rules, Human, decisions). Creating notes and folders, moving, and deleting to trash are done from the context menu, and a space's same menu has "Export (.zip)" and "Import archive (.zip)…" (see "Moving to another machine"). Since M8.6, a folder, note, and space have "Import…": a window where you drag documents (PDF, Word, OpenDocument, RTF, HTML, Markdown, text, PowerPoint, spreadsheets, EPUB), the server analyzes them, and for each one you see the title (editable), the beginning of the text, and warnings or the reason for rejection. "Import (N)" creates notes in that folder (the source file as an attachment, unless the checkbox is cleared). A note has "Export…" to Markdown or PDF (and the "Export…" button on the open note, including for a participant with read-only access). The items appear only if the server supports import and export (`doc_import`, `note_export` flags).
- When Rules has a large set of rules, it shows a "many rules" label and a note "There are many rules…" with a "Settings" link (since 0.0.22-m8.1). It leads to the "Rules" block on the "Agent connection" page, where the warning thresholds are set — number of rules (1–100, default 10) and their combined text in tokens (100–50 000, default 1500). Rules reach the agent at the start of every session, over budget. If the agent's model accepts a larger volume (a local model with a large context — 4000 tokens or more), raise the thresholds. The digest returns up to 20 rules, and when the number threshold is above 20, up to that threshold. Each rule's text is up to 200 tokens, and the entire rules section is up to 4000 tokens or up to the token threshold if it is higher (after the second audit: the number threshold itself does not bloat the agent's context). The agent sees surplus rules from the end of the priority order as the line "not shown — rules: N". The "Settings" link on another user's banner opens their thresholds (for an administrator).
- The document is displayed with a table of contents, code highlighting, formulas, Mermaid diagrams, images, and video.
- "Edit" opens the editor with preview, and Ctrl+S saves. If the note was already changed from another machine, a diff is shown along with a choice: overwrite on top, copy your text and open the current version, or return to editing. In a window 1024 px or wider, the text and preview sit side by side. In a narrower window (phone, tablet), they use the "Text | Preview" tabs.
- The "History" tab provides revisions, diffs, and rollback.
- Search is Ctrl+K or the "Search" button in the header.
- Journals (since 0.0.15-m7.2): "Edit" is available on a changelog entry, release, task, and open question. "Delete" (to the trash) is available on those, as well as on insights and terms, and a question also gets "Outdated" (with a reason). The journal's "Trash" holds deleted entries with "Restore". The trash is visible to anyone who can restore: for reports, the solution owner, and for the rest, everyone with write access (including a `rw` participant of the shared solution). A `ro` participant gets a refusal. Text typed into a journal form (editing an entry, replacement, withdrawal, and insight reliability, plus the idea and term forms) is never silently lost. "← <journal>" on a phone, following a link, or Ctrl+K, "back", and another card form first ask whether to close the form without saving.
- Close an entry card (since 0.0.20-m7.7) with "✕" above the card (next to the list and next to the task board panel), with "← <journal>" on a narrow screen, or with Esc (focus in the card or in the journal list). The same applies to "Proposals". The address again contains no write: refreshing the page does not open the card. If unsaved text was typed into the card, it first asks "Close without saving?".
- Task board numbers (since 0.0.16-m7.3). The "Tasks" journal number in the tree and in the journal bar counts all entries, while the board by default shows tasks without plan steps (`part_of` subtasks). Steps are collapsed under the parent tasks ("Subtasks ▸"). A line above the board explains the difference — "37 tasks · 72 plan steps inside them — show on the board" — and "+K steps" appears next to a column number. On a narrow screen, this is a line in the status tab panel: "4 more plan steps for this status — inside parent tasks", or, when empty, "No tasks — 2 plan steps …" with "Show on the board". The journal number's hint reads "109 entries: 37 tasks and 72 plan steps". "show on the board" (or the "Subtasks on the board" toggle) places steps into columns by status, and then the column numbers add up to the journal number. "Collapse" restores the previous view. With the "From ideas" filter, the line states how many tasks and steps from ideas are on the board.
- Attach a file with the "Attach file" button, by pasting from the clipboard, or by dragging into the editor. A `_attachments/…` link is inserted into the text.

## Documents (attachments)

Attachments: DOCX, PPTX, XLSX, XLS, ODS, CSV/TSV, PDF, PNG/JPEG/WebP, multi-page TIFF, and text files (`.txt`, `.text`, `.md`,
`.markdown`, `.log`, `.json`, `.jsonl`, `.yaml`, `.yml`, `.toml`, `.ini`, `.cfg`, `.conf`, `.xml`,
`.html`, `.htm`, `.rst`, `.adoc` — UTF-8 without null bytes) are parsed into text with location references — `locator`: `page:12` (PDF page or image), `slide:3`, `sheet:Итоги!A1:F40` (sheet and range), `para:40` (DOCX paragraph). Fragments are indexed as the `attachment` level: they are found by search (`zam search`, `POST /search`, MCP `memory_search`) together with notes and read via `locator` (`zam read`, `POST /read`, MCP `memory_read`). The WebUI shows them in viewers (the "Attachments" tab of a note). The file type is determined by content, not by extension. Other files (audio, video, archives, source code, DOC/PPT of legacy formats) are stored and downloaded but not indexed (`unsupported`). Attachments in the Human space exist only in the full-text index, without vectors.

**What is included.** `pdfium.dll` (Windows) or `libpdfium.so` (Linux) next to `zam-server` is the `chromium/8100` [pdfium-binaries](https://github.com/bblanchon/pdfium-binaries) build without V8: JavaScript and PDF attachments are not executed or extracted. Licenses are `LICENSES/PDFIUM-LICENSE.txt` (PDFium is BSD-3-Clause, the pdfium-binaries build is MIT) and `LICENSES/PDFIUM-THIRD-PARTY.txt` (components inside pdfium). The library's other location is `[docs] pdfium_dylib` (relative path from the `zam-server` directory). Without pdfium, PDFs are not indexed (`failed`, reason `pdfium_unavailable`), while the other formats work. After restoring the library, restart the server — PDFs are extracted again. No external office suites (LibreOffice and the like) are required.

**Isolation and limits.** Each file is parsed in a `zam-server doc-worker` worker process (the same executable, launched by the server) with a memory limit and a timeout. A crash or hang during parsing does not bring down the server — the attachment receives `failed` with a reason, and the process is restarted. Defaults of the `[docs]` section (`config.example.toml`):

| Key | Default | What it limits |
|---|---|---|
| `max_bytes` | 100 MiB | file size: larger files are rejected (`too_large`) |
| `max_unpacked`, `max_ratio`, `max_entries` | 500 MiB, 100, 10,000 | zip bombs in DOCX/XLSX/PPTX/ODS |
| `max_cells`, `max_chars`, `max_pages` | 2 million, 20 million, 5000 | sheet cells, text characters, PDF pages |
| `workers`, `preview_workers` | 2, 2 | concurrent parses for indexing and for previews (import analysis uses no more than `preview_workers − 1` of them) |
| `worker_memory_mb` | 2048 | process memory (Windows — Job Object, Linux — `RLIMIT_AS`) → `parse_oom` |
| `timeout_ms` | 600 000 | timeout of the first file parsing attempt. If it does not finish in time, two more attempts run with a timeout of ×2 and ×4, then `parse_timeout` |

Exceeding volume limits yields partial text with a `truncated: <limit>` warning. Failure reasons: `parse_error: …` (corrupted file), `parse_crash`, `parse_timeout`, `parse_oom`, `pdfium_unavailable`, `too_large`, `blob_missing` (the blob file is not on disk). The worker process cannot spawn child processes (Windows — Job Object with a single process, Linux — `no_new_privs`, working directory `/`). A full OS sandbox (seccomp/landlock, AppContainer) is not available in this version — it is planned for M7. JavaScript and CSS attachments are downloaded as `application/octet-stream`: they cannot be linked to a page from the server address. A scan without a text layer first receives `ocr_needed`, then is recognized by a separate OCR process. Until it is ready, the pages stay out of search. The state and failure reason are in the `ocr_state` and `ocr_error` fields of the attachment.

The worst-case memory footprint of the worker processes is `(workers + preview_workers) × worker_memory_mb`: with the defaults, (2 + 2) × 2048 MiB = 8 GiB (each process hits its own limit, but usually uses only tens of MiB, and preview processes are launched on demand). On a machine with little memory, reduce `preview_workers` to 1 — then document import and attachment viewing share a single process.

**Parse again.** A file that does not finish within the timeout is parsed two more times (timeout ×2 and ×4). Only after the third failure does the attachment receive `parse_timeout`. If you raise `[docs] timeout_ms` and restart the server, files that did not finish within the previous timeout and were parsed only partially due to the timeout (`truncated: timeout_ms`) are parsed again automatically — once per timeout increase. A manual retry is triggered by:

- WebUI — the "Parse again" button on the attachment in the "Attachments" tab of a note and on a failure in the "Index" section. For a partially parsed file, the label "parsed only partially: did not finish in time" is shown.
- CLI — `zam docs retry` (without an id, all failures in the space) or `zam docs retry d:<id> …`
  (`--space`, `--json`);
- API — `POST /api/v1/spaces/{space}/attachments/retry` `{ids?}` (the `docs_retry` flag in
  `/health`).

Without an id, parsing failures are retried (`parse_timeout`, `parse_crash`, `parse_oom`), `blob_missing` if the file has returned to disk, and files parsed only partially due to the timeout. With an id, `parse_error` and `unsupported` are also retried (for example, after a server update with fixed parsing). `too_large` is not retried: raise `[docs] max_bytes` and restart the server. Write access to the space is required: a read-only token receives 403.

**How to verify.**

```bash
zam write knowledge:test/docs <<< "# Документы"
zam attach knowledge:test/docs ./отчёт.pdf
# extraction status moves from extract_state = pending to done or failed (with extract_error)
curl -s -H "Authorization: Bearer $ZAM_TOKEN" http://127.0.0.1:7700/api/v1/nodes/<id>/attachments
zam search "фраза со страницы отчёта"
#   a:<fragment> knowledge/test/docs › report.pdf · page 3
zam read a:<fragment> --locator page:3
```

`<id>` is what `zam write` prints before `@`. Failures are visible in `failed_items` `GET /api/v1/index/status` (attachment, note path, reason); the pdfium failure reason is also in `docs.pdfium_error` (administrator only: it contains the server-side path). The bundle smoke test (`cargo xtask smoke`) checks the same thing: pdfium from the bundle directory is loaded by the worker process, PDF and DOCX are located by the fragment with `locator`, read by it, an XLSX sheet and a PDF thumbnail are displayed.

## Scanned document recognition, OCR (since 0.0.40)

The server recognizes printed text on PDF pages without a text layer and in PNG, JPEG, WebP, and multi-page TIFF. Recognized pages receive `locator page:N`, participate in full-text and hybrid search, and are read through `zam read`; the WebUI shows the text, confidence, rotation angle, and processing progress. A mixed PDF uses the text layer where it exists and applies OCR only to scans. Orientation of 0/90/180/270° is determined automatically.

The `ppocr-ru` set is already included in the bundle's `models/ppocr-ru/`: no recognition network is required. It is designed primarily for Russian Cyrillic and English Latin. Additional sets are installed in `<models_dir>` and selected by the `[ocr] model` setting:

```bash
zam-server models fetch --ocr-model ppocr-ru-medium
zam-server models fetch --ocr-model ppocr-ru-paddle
zam-server models status
zam-server doctor --full   # run the ocr:config, ocr:models and ocr:ort checks
```

`ppocr-ru-medium` is noticeably more accurate but significantly slower on CPU; `ppocr-ru-paddle` is a fallback official Cyrillic recognizer. For offline operation, these sets are also included in the `zam-models` archives. If a set is corrupted or a source build does not include it in `models/`, the regular `zam-server models fetch` downloads the base `ppocr-ru` to `<models_dir>`.

OCR runs in its own process pool, separate from document parsing and previews. Defaults for the `[ocr]` section: one process, four ONNX Runtime threads, up to 2048 MiB of memory per process, PDF rendering up to 300 dpi and 4096 pixels on the long side. A long document is processed in batches and does not block writes or search on already completed pages. The number of processes and threads is set by `workers` and `threads`; timeouts, image and memory limits, batch publishing, and result retention period are the remaining keys in `config.example.toml`. Queue state and unavailability reason are shown in the WebUI on the "Index state" page and in `GET /api/v1/index/status`.

Limitations: handwritten text is not a target of the set; tables are converted to text without restoring cell structure; lines rotated within an upright page are not corrected separately. TIFF supports 8/16-bit bilevel, grayscale, RGB, YCbCr, and CMYK pages, strips, tiles, BigTIFF, and no compression, LZW, PackBits, Deflate, new JPEG, and CCITT Group 4. CCITT Group 3, RLE, old JPEG, palette, and CIELab are not supported — such a page receives a clear `tiff_unsupported` error. Video and audio are not recognized: there is no speech recognizer in the bundle.

**Retry.** The WebUI "Parse again" button and `zam docs retry --ocr` retry failed OCR pages; completed pages are taken from the cache and are not re-recognized. Without `--ocr`, both parsing failures and OCR failures are retried.

**Attachment with recognition.** The "Attach file" button, drag and drop, and paste in the editor open the "Attach files" dialog. Without the "Recognize" checkbox, the file is attached as before. With the checkbox, DOCX, ODT, RTF, EPUB, PPTX, HTML, text, tables, and text PDFs are converted to Markdown; scanned PDFs, images, and TIFFs are processed by a background job. "Keep original" leaves the source file as an attachment and adds a link to it after the text.

The dialog shows upload and pages; it can be closed — the note keeps a marker with progress, and the server itself replaces it with the completed text in a new revision. An open editor preserves unsaved edits. The job survives a server restart; it can be cancelled, and after a failure retried or the source attached as a file. If the text does not fit in the note, Markdown download is available. A completed but not inserted result is stored by `result_ttl_hours` (24 hours by default). In the CLI, `zam attach <note> <file> --recognize [--keep-original] [--append] [--no-wait]` does the same; state and actions are
`zam recognize list|status|cancel|retry`.

The file size is limited by `limits.blob_max_bytes` (200 MiB by default), and regular document parsing by `docs.max_bytes`. The administrator changes the first limit without a restart in "Administration → Settings → Files"; a reverse proxy in front of the server must also have a sufficient request body limit.

## Document import (since 0.0.27-m8.6)

Documents are converted into Markdown notes: in the WebUI use the "Import…" item in the tree's context menu (a window with file drag-and-drop, a title for each file and the reason for rejection), in the CLI use `zam docs import`. The server parses files in the same worker process `doc-worker` as attachments (`[docs]` limits, `preview_workers` preview pool), so no external programs are needed.

| Type | Extensions | What you get |
|---|---|---|
| Markdown | `.md`, `.markdown` | As is, frontmatter is preserved |
| Text | `.txt`, `.text`, `.log` | Paragraphs as is. Encoding is UTF-8/UTF-16 with BOM, otherwise detected heuristically (Windows-1251, KOI8-R, CP866, Windows-1252), with a warning. |
| Source code and settings | `.json`, `.yaml`, `.toml`, `.xml`, `.sql`, `.py`, `.rs`, `.js` … | A single code block |
| Word | `.docx`, `.docm` | Headings by style, paragraphs, lists, tables, bold/italic, links, footnotes |
| Word 97–2003 | `.doc` | Text as paragraphs (warning: "formatting is not preserved") |
| OpenDocument | `.odt` | Headings, paragraphs, lists, tables, highlighting, links |
| RTF | `.rtf` | Text as paragraphs (warning) |
| HTML | `.html`, `.htm`, `.xhtml` | Headings, paragraphs, lists, tables, code, links, highlighting, quotes |
| PDF | `.pdf` | Text in reading order as paragraphs, list items. Headings by font size only when the rule is reliable. Headers and footers are removed. Scanned pages are recognized by OCR in the background. |
| Images | `.png`, `.jpg`, `.jpeg`, `.webp`, `.tif`, `.tiff` | Printed text recognized by OCR. Multi-page TIFF is processed page by page. |
| PowerPoint | `.pptx` | `## Слайд N. <заголовок>`, text, tables, speaker notes |
| Spreadsheets | `.xlsx`, `.xlsm`, `.xls`, `.ods`, `.csv`, `.tsv` | `## <sheet>` and a Markdown table: up to 2000 rows and 50 columns per sheet, beyond that the data is truncated with a warning. |
| E-book | `.epub` | Chapters in reading order |

The note title is taken from the document properties (Title, `dc:title`, `<title>`, PDF metadata), otherwise from the first heading in the document, otherwise from the file name. You can edit it before the write. The note is `<folder>/<title>` (`/` in the title becomes "-"). If the name is taken, that file is rejected without overwriting. By default the source file is saved as an attachment to the note with an "Source file: …" link at the end (`--no-original` — without it). The write proceeds as usual: secret scanner, indexing.

**Rejections with a reason:** audio and video, archives (for a memory archive use "Import archive (.zip)"), executables and other binary files, unknown type, PowerPoint 97–2003 (`.ppt`) and other unsupported formats (save as DOCX/PDF/PPTX/XLSX), password-protected and encrypted documents (including EPUB with DRM), empty documents, files larger than `limits.blob_max_bytes` (attachment limit) or `docs.max_bytes` (regular document parsing limit). A scan or image is rejected only when OCR is disabled or unavailable. A file too large for regular PDF parsing can be recognized by setting the limit within `limits.blob_max_bytes`.

**Limits.** A package holds up to 50 files (the 51st and beyond are rejected with "no more than 50 files in one package"), and the request body is up to 512 MiB (but no less than a single attachment). A Markdown note is no longer than `limits.note_max_bytes` without the 8 KiB reserve: longer content is truncated at a block with a warning. Analysis results are kept in `<data_dir>/tmp/import/<token>/` for 30 minutes (up to 4 analyses per user) and are deleted after the write. Expired results are removed at the next import and at server start, and they do not end up in a copy. Without pdfium, PDFs are rejected with "the server has no pdfium library".

**Timeouts.** The server parses analysis files one at a time, up to `[docs] timeout_ms` (10 min) per file, and replies only after all of them: `zam docs import` waits for the analysis reply up to "files × 10 min + 1 min", and writes up to "files × 1 min + 1 min". The client does not learn about a server with a large `[docs] timeout_ms` and waits by default. Behind a reverse proxy you need a timeout no shorter than this (see "Behind a reverse proxy (Traefik)", item 5).

A scanned PDF, image, or TIFF creates a note immediately with a background job label. The recognized text is inserted as soon as it is ready. `zam docs import` shows progress and waits for the insertion, and `--no-wait` finishes after the jobs are created. You can close the WebUI import window: progress stays in the created notes.

```bash
zam docs import ./отчёт.docx ./договор.pdf ./заметки.txt --to knowledge:Документы/2025
#   created n:01J… Documents/2025/Annual report
zam docs import ./скан.pdf --to knowledge:Документы/2025 --no-wait
#   created n:01J… Documents/2025/Scan — recognition continues in the background
zam docs import ./a.docx --to solution:Материалы --title "Требования v2" --no-original
```

## Attachments: garbage collector (since 0.0.17-m7.4)

Attachment and report files are stored in `<data_dir>/blobs/<user>/<aa>/<sha256>`, and identical content is stored only once. Once a day (the first pass runs an hour after startup), the maintenance worker removes the following for each user:

- a blob with no references (`refcount = 0`: the attachment has been detached) — the row and the file, if the file has not changed for `limits.blob_gc_days` days (7 by default);
- a file with no row (rejected upload, rolled-back report, interrupted import) of the same age;
- `.incoming/*.part` older than a day (aborted uploads);
- a row with no references and no file (after a `restore` copy where such a file does not exist).

Files that have references are left alone, including notes and reports in the trash (there is no permanent deletion from the trash), the text extraction cache, and `previews/`. Age is the file modification time: detaching the last reference and re-uploading the same content set it to "now", so a blob that was accessed within `blob_gc_days` days is not deleted.

```toml
[limits]
blob_gc_days = 7   # 0..=365. Set to 0 to disable garbage collection
```

Deletion is two-phase: the file is first moved to `blobs/<user>/.gc/`, then the row is deleted from the database, and only after that the file is erased. If the server goes down between steps, the next pass or `zam-server doctor --fix` processes the files in `.gc/`: a file with a row is put back in place, and one without a row is deleted. While a copy is running (the `.zam-backup` flag or a copy from the WebUI), the pass is skipped entirely. A user whose attachments are being uploaded or imported at that moment is skipped until the next pass. The result is a `blob gc: user=… rows=… files=… bytes=…` journal row and a `blobs.gc {users, rows, files, bytes}` audit entry. A copy (`zam-server backup`, "Copies" in the WebUI) takes only blobs that have references: garbage does not go into it. `zam-server doctor` (the `blobs:<user>` row) shows what the collector will delete on the next pass.

Rollback to 0.0.16-m7.3: remove `blob_gc_days` from `[limits]` — the previous server does not know the key.

## Code map (`zam code`, since 0.0.9-m5.6)

The code map is built by the `zam` client on the agent machine: it parses the working copy (Rust, TypeScript/TSX, JavaScript/JSX, Python, Go, Java, C#) and sends only symbol metadata to the server — names, kinds, lines, signatures (the first line of the definition, ≤ 160 characters; the server masks secrets), and name references. File bodies never reach the server. The map is stored in the solution owner's database.

```
zam code sync                 # index all files initially, then only changed files
zam code status               # files by language, skipped files and central symbols
zam code map --focus crates/zam-store/src/lib.rs --tokens 1000
zam code sym Store::open      # card with definition, references and related knowledge
zam code impact               # affected areas for working tree changes
```

- Synchronization is started from the solution directory (the root with `.zeroaimemory/solution.toml`). The solution owner and a `rw` participant can write, and anyone with access can read. `session-start` and `checkpoint` hooks start a background synchronization themselves, no more than once every 30 min or when `HEAD` changes (the result is a row in `.zeroaimemory/logs/hooks.log`).
- Client settings — the `[code]` section in `~/.zeroaimemory/config.toml` or `.zeroaimemory/config.toml` of the solution: `enabled`, `auto` (background sync), `auto_interval_min` (30), `languages`, `exclude` (masks, for example `["gen/**"]`. They supplement the default exclusion `**/tests/fixtures/**` — test fixtures with common names interfered with map ranking), `exclude_defaults` (`true`. `false` — test fixtures in the map), `exclude_gitattributes` (`true`. `false` — vendor and generated code in the map), `max_file_bytes` (1 MiB), `max_files` (50,000), `parse_timeout_ms` (2000, 10..=60,000), `send_signatures` (`false` — without signatures). With M6, files under `**/tests/fixtures/**` leave the map on the first sync (if they make up more than half of the map, `zam code sync --prune` is required), and the client reloads the whole map once (the new parsing version: calls by recipient `x.f()` weigh less than direct ones). Since 0.0.18, files with the `linguist-vendored` or `linguist-generated` attributes from `.gitattributes` of the project root and its subdirectories (`vendor/** linguist-vendored`, `*.pb.go linguist-generated`. `-linguist-vendored` and `=false` bring the file back) are not included in the map. `zam code status` shows "excluded by .gitattributes: N", and removing such files from the map does not require `--prune`.
  Server 0.0.18 ranks the map more accurately: a reference from another file does not count toward a closed definition (without `pub`, `export`, `public`) with the same name. Map ranks computed by the previous version are recalculated automatically on the first map request. The server is the `[code]` section in `config.toml` (see `config.example.toml`). `enabled = false` — map routes return 404.
- Knowledge about a function is bound by the `путь#Тип::метод` reference (`zam log … --ref crates/a.rs#Store::open`, `refs:` notes): it becomes outdated only when the body of that symbol changes.
- Map hints (a line in the digest, the "Code" section of the package for the subagent, background sync) are turned off by the `code_map` type ("Agent connection" → "Hook hints" or `[hooks] code_map = false`).
- Only the owner can clear the solution map — with the button on the "Code" page in the WebUI.

## Ideas (`zam idea`, since 0.0.10-m5.7. Parsing by the agent — since 0.0.12-m6.5)

The "Ideas" journal holds the human's concepts that have not been started yet. In the WebUI it is the "Ideas" journal of the solution and of Knowledge. The `ideas.mode` mode ("Agent connection" → "Hook hints" → "Ideas: parse myself / suggest to me") sets what the agent does with a new idea from the human:

- **`review` — parse myself** (the default since 0.0.12-m6.5). A new idea arrives as "Unreviewed". The agent learns about the queue from the session start digest (`### Идеи на разбор` section). When it finishes the current step, it receives a parsing package (the idea, previous parsings and the human's arguments, similar solution entries — including rejected ideas), compares the idea with the plan, the specification and the work already done, and issues a verdict with a parsing for the human: "In the plan" (a `open` task in "Tasks" linked to the idea, with the step plan in its body), "Needs work" (what to add), "Rejected" (why) or "Done" (a link to the completed work). The agent takes a plan item from the idea itself once it finishes the current work and you have not assigned another one. You can remove or postpone it in "Tasks".
- **`propose` — suggest to me** (the 0.0.10-m5.7 behavior): the agent offers the idea in place with the question "start / postpone / decline". "Start" creates a task.

```
zam idea new "Экспорт отчётов в PDF" --priority high --tag pdf   # human idea
zam idea list [--status S]… [--origin human|agent] [--global] [--limit N | --all]   # --global — Knowledge
zam idea queue [--limit N]                                       # agent review batch (1–20, default 5)
zam idea review w:<id> --plan|--return|--decline|--done --summary-file F \
    [--missing T] [--basis ID]… [--similar w:ID]… \
    [--task k:ID | --task-title T --task-body-file F --task-priority low|normal|high] [--key K]
                                    # agent review outcome (review). Prints “Reviewed w:<id> …”
zam idea propose w:<id> [--text "почему сейчас"] [--space <guid>]   # agent question for the user
                                    # if the associated task was removed or deleted, ask whether to restore it. Requires --text
zam idea accept w:<id> [--by human] [--channel chat|cli] [--space <guid>]   # start → task k:<id>
zam idea defer w:<id> [--until ГГГГ-ММ-ДД]                      # defer (UTC date)
zam idea decline w:<id> [--reason R]
zam idea reopen w:<id> --reason "почему" [--by human] [--channel chat|cli]   # return to review
zam idea adopt w:<id> [--by human] [--channel chat|cli]   # adopt an agent idea as your own (server 0.0.19)
```

- **Parsing** (`zam idea review`, MCP `memory_update_entry action=review`): the parsing (`--summary-file`) runs from `[ideas] review_min_chars` (200 by default) to 8000 characters. `--return` requires `--missing` (questions to the human, up to 2000 characters). For `--done`, `--basis` requires a link to the completed work (`c:`, `r:`, `commit:<sha>`, `k:` of the `done` task). `--task k:<id>` — the idea is already covered by an open plan task, so no new task is created. `--key` — the key that makes a parsing idempotent (a retry after a connection failure does not create a second task. The same key after editing the idea returns code 6, and a new parsing gets a new key). Only an idea from the human in the "Unreviewed" status in the solution is parsed. An idea "from the agent", one already parsed, or one resolved by the human returns code 4 (409). A Knowledge idea returns code 6. On a server without idea parsing (before 0.0.12-m6.5) the code is 1, "the server does not support idea parsing: zam-server 0.0.12-m6.5 or newer is required".
- **What the user sees** in the WebUI: status chips with counters and "Group by status", and in the row — the decision ("To plan → k:<id> «…»", "Missing: …", "Rejected: …"). In the card — the "Agent analysis" section (outcome, whose agent analyzed it — "your agent" or "agent <name>" of a shared decision participant, the analysis, what it relied on, similar items, task) and a collapsed "Analysis history". For a returned idea — "Agent asks to add:" and "Edit": after saving, the idea becomes "Unreviewed" again ("Sent for analysis") and the agent re-analyzes it. You can also decide yourself — "Start", "Defer", "Decline". For a rejected idea — "Delete" (to trash), leave as is (the agent won't accept a repeat without new arguments), or "Return for analysis" with an argument. In "Tasks", a task from an idea is marked "from idea", with an "From ideas" filter.
- The agent does not revisit the user's decision ("Start", "Defer", "Decline" in the WebUI or their words in chat — `--by human --channel chat`). Your words from chat are appended by the agent to a returned idea with `by: human` — MCP `memory_update_entry action=append` with `by: human`, CLI `zam insight append w:<id> --by human` (REST — `PATCH` with `by: human`). It also goes back for analysis. An append by the agent itself does not change the status.

- Under the agent (`CLAUDECODE`, Codex variables, `KIMI_CODE_SESSION_ID` Kimi Code, `ZAM_AGENT=1`) `--origin` at `new` and `--by` at decisions are required (code 6). An idea from the user's words — `--origin human`, their own — `--origin agent` (such are not offered until the user accepts it as their own in the WebUI). A user decision from chat — `--by human --channel chat`. Codes: 403 — 3, repeat `accept` — 4 (with a task), 422 — 6.
- "Return for analysis" and "Accept as own" are also available in the CLI (since 0.0.19). `zam idea reopen w:<id> --reason …` and `zam idea adopt w:<id>` — the agent executes them only on your words (`--by human --channel chat`). On its own behalf (`--by agent`) the server does not allow "accept as own" (403). A server older than 0.0.19 `adopt` does not accept by token — `zam` exits with code 1 "server older than 0.0.19 — 'Accept as own' in WebUI". `reopen` works with it too.
- If a task from an idea was canceled (`dropped`) or deleted, the idea remains "started". The agent sees it with the mark "task canceled, can suggest restoring" and may ask the user "Restore the idea?" (`zam idea propose w:<id> --text "почему пора"`, prints `Предложено вернуть w:<id> → вопрос q:<id>`). The answer "restore" returns the idea to new (the next "start" creates a new task), "decline" removes it. Only the user decides (WebUI "Questions" or their words in chat).
- To disable both analysis and suggestions (digest section, hints, plan row): for a user — checkbox "Agent connection" → "Hook hints" → "Ideas: digest section and hints (analysis and suggestions)" (`ideas.proactive`). For everyone — `[ideas] proactive = false` of the server. The toggle "Ideas: analyze myself / suggest to me" below the checkbox does not disable analysis, it only selects the mode (`ideas.mode`). The default mode for everyone is `[ideas] default_mode` (`review` or `propose`). In a shared decision, the mode of its owner applies.

## Change buffer (`zam changes`, since 0.0.26-m8.5)

The agent updates the changelog and documentation not at every step, but at **key points** — a release, a branch merge into main, the end of a stage, or your request. During work it writes one `changelog` entry to memory summarizing the task outcome (type, what and why, links to changed files `--ref путь`) and does not open CHANGELOG.md — large files do not occupy its context until the end of the session. At a key point, one command collects everything accumulated:

```
# write [Unreleased] to stdout from memory entries since the last release of the solution
zam changes flush
# update the project changelog (default CHANGELOG.md at the root) or a specified file
# reruns skip duplicates and remember the project-relative path (since 0.0.35-m8.10)
zam changes flush --write
zam changes flush --write docs/CHANGES.md
# starting point can be a release version, Git tag, date or the entire log
zam changes flush --since 0.0.24-m8.3
zam changes flush --since v1.2 --json
zam changes flush --since 2026-11-01
zam changes flush --since all
```

- **Section** — [Keep a Changelog](https://keepachangelog.com/ru/1.1.0/) format: `feat` →
  `### Added`, `fix` → `### Fixed`, `refactor`, `ops`, `other` → `### Changed`, `docs` →
  `### Documentation`, `research` → `### Research`. Entry text is verbatim, without a model: the heading and the first paragraph of the body (if long — up to the end of the sentence within 300 characters). Each line has an invisible `<!-- zam:c:<id> -->` marker: it prevents a repeat `--write` from adding the entry a second time, and `zam read c:<id>` opens it in full. `--write` inserts lines into the `## [Unreleased]` section (if missing — creates it before the latest release. If the file is missing — creates the file). The rest of the file text is not changed, BOM and CRLF line endings are preserved. Entries already written to the file are not repeated in the output (`--all-entries` — show them too).
- **Project changelog** (since 0.0.35-m8.10). The `--write <file>` path inside the project is remembered in the project's `.zeroaimemory/config.toml` (other file settings are not changed):

  ```toml
  [changes]
  file = "ZeroTranslator/docs/CHANGELOG.md"
  ```

  Then `zam changes flush --write` without a path writes to this file and, by its markers, counts digest entries as lines (see "Reminder"). If the key is absent, the project journal is `CHANGELOG.md` in the root. The path can also be set manually, relative to the project root, via `/` (an absolute path inside the project is also valid). A journal without an explicit `--write <file>` — both the remembered one and the default `CHANGELOG.md` — stays only inside the project root: no network paths and no links outward. A path from `..`, an absolute path outside the root, on Windows a path from the drive root (`\x`) or with a drive letter (`C:x`), a network path (`\\host\share\…`, `//host/share/…`) and a device path (`\\.\…`) are not used — `zam` rejects them by their text without accessing them. A path through a directory symlink, a junction point or a file symlink leading outward, as well as a dangling link, is not used either. Then `zam changes flush` without an explicit `--write <file>` refuses (code 6), pointing to `[changes] file` or `CHANGELOG.md`, and the digest line does not read such a journal: the remembered one is counted by `CHANGELOG.md` of the root, as without the key, and a `CHANGELOG.md` link is treated as if there were no journal. An explicit `--write <file>` inside the project is checked the same way (a link outward or dangling — refusal, code 6, advice — replace the link with a regular
  file or specify another file inside the project); a path outside the project is written wherever it is specified.
- **Reference point** — by default the latest solution release (`zam release add`; entries after it), and if there are no releases, the entire journal. After a release, create a release — the buffer starts over.
- **Documents to review** — in the same output: project documents (`*.md`, `*.markdown`, `*.mdx`, `*.rst`, `*.adoc`, `*.txt`; in git — excluding those ignored by `.gitignore`; outside git — only files in the root and the `docs/` directory, plus the project changelog directory — likewise, its files and its `docs/`, and the directory named `docs` — in full; since 0.0.35-m8.10) that mention the changed files (the full path or its tail such as `api/entries.rs`) and symbols (`--ref путь#Тип::метод`), and memory entries with links to these files — with the reason "mentions `src/x.rs` (c:<id>)". Entry documents of their own time — a name with a date or number (`2026-11-30-план.md`, `0001-adr.md`), `CHANGELOG`, `HISTORY`, `NEWS`, `RELEASES` — are not edited retroactively and are not shown (`--all-docs` — show). A document edited in the same entry is not shown by that entry. Entries without `--ref` do not help find documents — the line "Entries without `refs.files`: N". Scanning and reading documents takes no more than 2 seconds (scanning directories — no more than the first second): the rest of the section is built from what was read, with the line "document scan stopped on timeout: N files", and if the timeout expired during the scan itself — "document scan stopped on timeout:
  not all directories were traversed, read N files out of M found" (in `--json` — `stopped_after: N`, otherwise `null`, and `walk_complete: false` if the scan is not finished). `--no-docs` — without the section.
- **Reminder.** The digest at the start of a new agent session reminds at the key point with one line "ZeroAIMemory: the change buffer has N changelog entries …, not yet in CHANGELOG.md (…)" — `zam changes flush` — if the buffer has entries without a marker in the project changelog (the remembered `[changes] file`, otherwise the root `CHANGELOG.md`) and at the same time `HEAD` has a git tag, `HEAD` is a merge commit on the `main` or `master` branch, or there are 20 or more entries. At all other times the line is absent. Without a changelog (neither `CHANGELOG.md` in the root nor a remembered path) the line is never shown (since 0.0.35-m8.10): create the journal with the first `zam changes flush --write`. Its own thread computes the line in parallel with the digest request, so its place (about 360 bytes for Codex and Kimi Code, 270 characters for Claude Code) is always left by a new project session start with the solution and the changelog: the tail of the digest is not truncated, and if the line turns out to be absent, the space stays empty. An updated `zam` is required; the server — any one with journals (the command reads the entry feed and the link index, there are no new routes).

## Internal operations and the nightly check (since 0.0.16-m7.3)

Internal operation is memory working on its own entries where model text is needed: trial questions for the nightly check (`probes` type) and Rules candidates (`rules`). The result of the operations is only trials and suggestions for a person: the model and the agent do not change knowledge, a person creates the Rules note by accepting a candidate in the WebUI. There is no model bundled with the server, and everything works without it.

**Executor mode** — each user has one (WebUI "Internal Jobs"; `PATCH /api/v1/auth/settings` `{"works": {"mode": "…", "kinds": {…}}}` — WebUI session, by token — 403):
- `off` — no jobs; this applies to everyone until a mode is selected (`[works] default_mode = "off"`);
- `agent` — the agent performs the job in its own session: at the first session start the digest line "Internal jobs pending: …" appears, the agent takes the `memory_recall event=work` package (`zam work next`) and submits the result `memory_log kind=work` (`zam work put`) — rules in the `zam guide` protocol, "Internal Jobs"; claiming a job — token `rw` only;
- `model` — the job is performed by the model selected for the view type on the "Local Models" tab (the "Connected model" section below): at night within the window and via "Run now" (manual run — immediately, with the same limits; its own limit — 4 view packages per UTC day). A view without its own mode model `model` does not receive — 422 with a list of tasks without a model; in WebUI such a view shows the line "No model selected for the task" with a link to "Local Models".

The mode can also be set per view type (`kinds: {probes: …, rules: …}`). `[works] enabled = false` disables everything at once: no jobs, no nightly check, no model calls, manual runs — 409. `[works] model_access` — where data may be sent (`any`, `lan`, `off`); key descriptions — `config.example.toml`, section `[works]`.

**Server settings in WebUI** (since 0.0.19-m7.6). The administrator changes all `[works]` keys on the "Administration → Internal Jobs" page, "Server Settings" form: each field has a description, the current value, and its source ("configuration file" or "set in WebUI"). **The WebUI value overrides the file** and takes effect without a restart: token limits, destinations for data, parallelism, retention period and package size — from the next model call, night time and window, digest and nightly check — from the next night scheduling. The file remains the default: while a key has a WebUI value, editing that key in the file has no effect — "Revert to file" on the field clears the WebUI value. The ranges are the same as in the file; two administrators at the same time — the second one gets "settings changed by another administrator", their input remains in the fields. Changes are recorded in the audit log (`admin.works.settings`, "was → became"). REST — `GET/PATCH /api/v1/admin/works/settings` (administrator session only; `docs/api-compat.md`). Values are stored in `system.db` and are included in the server backup; after rolling back to 0.0.18 the server does not see them and uses the file.

If the administrator narrowed "Allowed data destinations" (or unchecked "Allow server machine addresses") and a user has a saved connection to an address that is now forbidden, the connection is not deleted: data is not sent there, and the user sees a banner "Administrator has blocked sending to this address" on the connection card on the "Local Models" tab. If the address is allowed again, calls resume automatically.

**User token limits.** There is also a table: model usage per UTC day and month, personal limit and effective limit (the lesser of the server ceiling and the personal one), "Edit" — the "Token limit" window. The user sets their own limit via "Edit limit" in "Model tokens" on the "Local Models" tab (one limit for all connections and tasks). The limit cannot exceed the server ceiling; an empty field means the ceiling.

**Night time.** `[works] at` (`HH:MM`) in the `tz` timezone (IANA name — `Europe/Moscow`, `UTC` or `±HH:MM`; the timezone database is built into the server, the `tzdata` package is not required), the window is `window_min` minutes (10..720, default 120); the window does not break at midnight, daylight saving time transitions are accounted for. Outside the window, nightly jobs are not executed, a missed night (the server was off) is not caught up during the day; manual runs are not limited by the window. At night — first a check of all users, then jobs; a running backup is waited for by the check, a reindexing run is skipped. `[backup] tz` — the timezone for the automatic backup (default `UTC`, behavior unchanged). WebUI shows the night time in the server timezone and next to it — in the browser timezone ("04:30 Europe/Moscow (04:30 your time)").

**Nightly memory check** (`[works] check = "nightly"` — enabled by default; the user has a separate toggle on the "Internal jobs" page, `works.check`). The server runs probes against each store — questions drawn from active cache digests, 30 unrelated questions, and executor probes — using the same search and hints the agent uses, from inside the process and without leaving traces: impression counts, sessions, and the digest cache are left untouched. The check requires no model. The run limit is `check_max_min` (60 min). The result is compared against the median of the five most recent nightly runs with the same fingerprint (model, device, reranker, Qdrant mode). The first five nights are used to build the baseline. On regression (search or hints find 8 percentage points fewer results, unrelated hints increase by 10 percentage points, p95 is 1.5× slower and 500 ms slower, stable probes are lost, or search falls back to non-vector mode), the agent shows the line "Nightly memory check: degradation … — zam check report" at the first session start and notifies the user. An expected degradation (for example, after a model change or editing `[search]`) can only be cleared by the user: "Accept as normal" on the "Memory check" page (audit `check.accept`) — the baseline starts over. Manually — "Check now" or `zam check run` (`check = "off"` disables only the nightly
run). The report — `zam check report` (metrics against the median, failed probes with recommendations). Runs are retained for 365 days.

**Manual probes** (since 0.0.17-m7.4). A question that memory should be able to find can be added to the set manually: `zam check probes add "<question>" --target n:<id> [--target i:<id> …] [--space knowledge]` (via the agent or from the console — any `rw` token; `ro` — 403) or the "Memory check" page. The target must be a live note or journal entry in the same space. A duplicate question (case- and whitespace-insensitive) and a limit of 500 active probes — rejected with 409. The list — `zam check probes list [--kind manual] [--status active]`. **Only a user can remove a probe** — on the "Memory check" page, with a reason (audit `check.probe.retire`). An agent token receives 403. If the agent finds a faulty probe, it reports it to the user rather than removing it — this prevents regressions from being hidden. With server 0.0.16-m7.3, `add` and `retire` return code 1 with a hint to update `zam-server`.

**Rules candidates.** The agent proposes a rule (`memory_write {path: "rules:/…", content, candidate: {reason}}`, `zam rules candidate`), the model — through nightly jobs `rules`. On the "Proposals" page, "Rules" tab (up to 0.0.18-m7.5 — the "Rules candidates" page; in the header — "Proposals N", cleaned up together), the user decides: "Add to Rules" — the path and text can be edited, the Rules note is written on the user's behalf, and the origin is recorded in the revision message. "Do not add" — this source will not be proposed again. Up to 50 open candidates per user. Since 0.0.20-m7.7, the card shows the source (project, type, date, quote on expand), the Rules entries the candidate intersects with (same heading, similar meaning, or shared words): "Append to «<rule>»" adds text to it on your behalf, "Do not add: already covered" — rejects with a ready-made reason. Under "Add to Rules" — how many tokens the rule will add to every session across all projects.

**Memory cleanup** (since 0.0.18-m7.5). During the night, the server finds near-duplicates, unresolved contradictions, outdated and noisy entries, and entries that probes cannot find among your decisions and Knowledge — up to 20 per night. The agent or a connected model (type "Memory cleanup" on the "Internal jobs" page) proposes one operation for each: merge, retract, send for review, replace triggers, create a term or aliases, append — or leave as is. Nothing changes automatically. On the "Proposals" page, "Cleanup" tab, you can see what and why was proposed (signals, entry texts, and for merges — the differences). "Apply" performs the operation on your behalf on the current entry revision (merge text and appends can be edited). "Reject" — the candidate for these entries will not be proposed again. There is no deletion: entry history is preserved. If an entry changed after the proposal, "Apply" is unavailable and the candidate returns the next night.

**Review in the card (since 0.0.20-m7.7).** Everything needed to resolve a proposal is on the "Proposals" page, with no detours and no terminal. Each row and card shows the entry's project (the solution name or "Knowledge"), and above the list there is a "Project" filter. Buttons name the action and the kind of entry, and under each one states what will happen: "Recall the trap" / "Do not recall", "Send the failure for review" / "Entry is correct", "Merge into one" / "These are different entries", "Append to the solution" / "Do not append", "Confirm the hypothesis" / "Do not confirm". For "possibly outdated", "Entry is correct" confirms the entry's links to files (the "possibly outdated" mark is removed) and closes the proposal. This decision concerns the files as of that moment: if the entry's file changes again later, the entry may again become a candidate. After a decision the card closes, focus moves to the next row, and above the list a line reads "Dismissed: "…"". The card shows why the entry was selected: which files changed, when (how long after the entry), how many times it was shown and how many times the agent opened it. The essence of the entry is its type, reliability, the first lines, and the full text on expansion. Each entry has "Open entry" (a panel over the card), "Append", "Link to…" (search across all your spaces; the link type in words — "related to", "clarifies",
"contradicts", "depends on", "fixes", "part of"), "Confirm the hypothesis" or "Change reliability", and "Triggers". Related entries (those with the same files, linked ones, and those the executor saw) are linked with a single click. After such an action the proposal stays open until you decide. Links to files that changed during the failure lesson (`failure`) or within the first 24 hours after the entry (`[works] stale_fresh_hours`, which the administrator also changes in the WebUI) are a weak signal: they do not produce candidates on their own.

**"Explain" (since 0.0.20-m7.7).** Under the decision buttons is "Explain": the connected model or agent explains the card in plain language — what the entry is about, why it was selected (with facts: which files changed and when, how many times it was shown), what each button will do, what it recommends and how confident it is, and what to check yourself. Who does the explaining is set by the "Explanations in "Proposals"" view mode on the "Internal operations" page (like other views; the default is the shared mode). The model is the one selected for the "Explanations in "Proposals"" task on the "Local models" tab: the model responds immediately while you wait at the button (up to the request timeout, with a "Cancel" option). The agent responds when it picks up the work in its session, and the status is visible in the card. In "off" mode the button is inactive, with a hint about whom to select. The explanation is saved in the proposal with the caption "Model explanation by <name> — please verify". Showing it again requires no request. "Explain again" works after confirmation (and consumes tokens again). The model receives the same data as for other operations (the owner's entries with secrets masked, without Human and Vault). The cost is within the token limits and appears in the submission journal (view "explanation"). The daily limit of explanations per user is no more than `[works] explain_daily` (20; 0 disables the button, and the administrator changes it in the WebUI).

**What is sent to the model.** Only the work package: the view's instructions and the texts of the solution entries, Knowledge, and the database owner's Rules — in agent mode, with secrets masked under `‹secret›`. Never sent: Human, Vault values and names, attachments, session snapshots, the event journal, audit logs, tokens, entries from other databases, and entries that a participant in the shared solution has edited at least once (a participant does not know about the owner's configuration). Before sending, the server checks the body once more with the secrets scanner: any item with a finding is discarded. The call journal (`GET /api/v1/works/calls`, "Local models" tab) contains no text.

**Work summary (since 0.0.20-m7.7).** On the "Internal work" page, each work item shows its project (the solution name, "Knowledge", or "Rules"), and the row expands ("Details"): what was accepted and where (a probe — "Memory check", a Rules candidate and cleanup — "Proposals"), what was rejected and why ("23 words in the question — 4–20 required"), what the executor declined and what was left without a result. Each row shows the entry and its project. A "failure" work item with "response is not JSON" shows what is wrong with the model's response in each of the two attempts — without the response text: "syntax error, line 2, column 1 — extra comma", "object not closed — the response appears to be truncated". The same reason appears in the submission journal row. Tip: use the "Response — JSON object" recipe in the model connection (`response_format`, if the provider supports it). "Run now" writes a summary next to the button when a run finishes: how many packages, and if none — why: "matching entries were already sent today — the next ones will go tonight" (an entry goes into a once-a-day package type, with any outcome), "no entries for this type", "the previous run of this type is still queued", the limit on manual runs (4 packages of a type per day), probes for today, cleanup for today, or open candidates ("resolve them in
"Proposals""). In the terminal — `zam work status`: the project and the result of the finished work as a line.

**Commands.** `zam work status | next | put | release`, `zam check status | report | run | probes`, `zam rules candidate | candidates`. With a server older than 0.0.16-m7.3 (for `zam check probes add` and `retire` — older than 0.0.17-m7.4) — exit code 1 with a hint to update it.

**Example: a working memory server** (this is how the owner's server is deployed; the address and model key are stored only in Vault). In the server configuration:

```toml
[works]
tz = "Europe/Moscow"   # nightly at 04:30 Moscow time (default at = "04:30")
```

Everything else is default (`allow_loopback = false`: the model is on another machine on the local network). The owner connects the owner's local model in the LAN on the "Local models" tab through a personal Vault entry (`data.url` — the model server's base address with `/v1`) using the "Qwen without reasoning" recipe — `body_extra` `{"chat_template_kwargs": {"enable_thinking": false}}`. "Check" — `ok` without `thinking`. The model is selected for all tasks, and the mode on "Internal work" is set to "model". The test stand has no `[works]`: there is no work and no calls to the model, and the nightly check runs on unrelated questions and cache.

## Connected model (internal work, since 0.0.16-m7.3)

The agent performs memory internal work (nightly check probes, Rules candidates) in its own session, or the model that the user connected and selected for the task type (`works.mode = "model"`). No model is included with the server. There are two protocols, both without streaming and tools: **OpenAI-compatible Chat Completions** (`POST <address>/chat/completions`) and, since 0.0.19-m7.6, native **Anthropic Messages** (`POST <address>/v1/messages`, the "Anthropic (native protocol)" row in the table below).

**Local models (since 0.0.35-m8.10).** Each user has a list of connections (up to 8, each with a name) and a separate model for each task: "Query context for the agent" (`preprocess`, the "Local request preprocessing" section below), "Explanations in "Proposals"" (`explain`), and "Memory self-reflection" — "Nightly check probe questions" (`probes`), "Rules candidates" (`rules`), "Memory cleanup" (`tidy`). All of this is on the WebUI "Local models" tab (section menu, right after "Agent connections". If not all sections fit in the header — "Models"): "Connections" (name, address, model, "off local network" flag, tasks. "Edit", "Check", "Delete" — with a list of tasks that will be left without a model), "Tasks" (select a model or "not selected" — immediately, without a button. For work items — the active executor mode with a link to "Internal work". For context — its settings), "Model tokens" and "Call journal" (collapsed by default, the header shows the number of entries for the selected period. Each row shows the connection name). The administrator selects the user at the top of the tab (`#/models?user=<id>`) and edits their connections — under their own name in the audit log. REST — the `models` settings field, `docs/api-compat.md`, the "Local models" section.

**Connecting in WebUI (step by step).** Go to the "Local models" tab → "Add connection" (or "Add connection" in the row of a task without a model — the new connection is immediately selected for it):
1. **Connection name** — the model is selected by it in tasks: 1–60 characters on a single line, unique ignoring case. If empty, the model name is used.
2. **Protocol** — "OpenAI-compatible (Chat Completions)" (OpenAI, Qwen, DeepSeek, Kimi, OpenRouter, Ollama, llama.cpp, vLLM, LM Studio) or "Anthropic Messages" (Anthropic and local servers that accept this input format).
3. **Vault entry** — where the model's API address and access key are stored. The list shows only entries from your personal Vault that have an API address (`http(s)://…`), displayed as "<name> — &lt;address&gt;". Host entries that have a description instead of an address are not shown. If the needed entry is missing, use "New entry…": "Name", "API address" (for OpenAI-compatible — with `/v1`, for Anthropic — `https://api.anthropic.com`), and "Access key". An empty key means the model server requires no key (the entry is stored without a value, and the connection shows "no key"). "Edit entry" modifies the address or key of the selected entry: an empty key preserves the previous one. After saving, the entry is selected in the list. A new address for an already-saved connection is confirmed when the connection is saved (since you entered it yourself — no "address changed" pause appears).
4. Below the selection: the entry's address, its class (LAN, outside LAN, same machine), and **where the request will be sent**. For OpenAI-compatible, an address without a path triggers the warning "Address without /v1 — the request will be sent to
   &lt;address&gt;/chat/completions; usually &lt;address&gt;/v1 is needed" and a "Fix address" button (the entry
   is edited, the key is not touched). If the address is a complete endpoint (`…/chat/completions`, `…/v1/messages`) — the same applies with the fix.
5. "Model name" (as provided by the provider), "Key" (the entry's value or "no key (local server)"), "Response limit". For OpenAI-compatible — "Limit field" (Anthropic does not have this: the limit is always `max_tokens`). `body_extra` — recipes via buttons (see table below).
6. "Test connection" in the dialog — tests the entered values without saving (the server checks them against the current Vault entry address). For a saved connection — use "Test" on its card. On failure, the reason and **full request address** are shown: "key rejected" (401, 403), "no API at this address — check the address" (404 without a model list), "model '…' not found on it — available: …" (404, when the server returns a model list `GET <address>/models`, for Anthropic — `<address>/v1/models`; the request contains no memory data or tokens and is not logged), "server not responding" (no connection, expired).
7. Click "Save", then set the model for the task — select it in the "Tasks" section. In "model" mode — set it globally or per work type on the "Internal tasks" page (only for work types whose task uses a model).

Vault entries can also be created and edited on the "Vault" page (buttons "New entry", "Edit", "Delete"): the value is only for the entry, is not shown after saving, and when editing, an empty field preserves the previous value (the server re-encrypts it under the new revision).

**Connection via REST.**
1. **Personal Vault** entry (`POST /api/v1/spaces/knowledge/vault`): `data.url` — the provider's base address as given in its documentation (for OpenAI-compatible — with `/v1`; without `user@`, `?…`, `#…`; fallback field — `data.address`), value — the API key. For a local server without a key — create a `host`-type entry without a value (or with any value) and `auth: "none"` in the connection.
2. `PATCH /api/v1/auth/settings` (WebUI session; 403 by token): `{"models": {"add": {"name": "Qwen в LAN", "protocol": "openai", "vault": "<имя записи или v:<id>>", "model": "<имя модели>", "max_tokens": 4000, "token_field": "auto", "body_extra": {…}}, "for": {"explain": "new", "probes": "new", "rules": "new", "tidy": "new"}}, "works": {"mode": "model"}}` — the connection (id is issued by the server, returned in `models.list`) is immediately selected for tasks (`"new"` — connection `add` of the same request). Then — one operation per list item per request: `{"models": {"update": {"id": "<id>", …поля, которые меняются}}}`, `{"models": {"remove": "<id>"}}` (tasks remain without a model, work types in `model` mode — `off` with reason `no_model`), task model — `{"models": {"for": {"tidy": "<id>" | null}}}`. Field errors — 422 `models.new.<field>` or `models.<id>.<field>`; the previous field `works.model` — 400 "field replaced with models". `protocol` — `openai` or `anthropic` (otherwise — 422 with a list). `max_tokens` — 256..=32000. `token_field` — `auto` (for `api.openai.com` — `max_completion_tokens`, otherwise `max_tokens`), `max_tokens` or `max_completion_tokens`. For `anthropic` — only `auto` (otherwise — 422 "for the anthropic protocol the limit is always max_tokens").
   `body_extra` — JSON up to 4 KiB, merged into the request body at the top level. Keys set by the server trigger 422: for `openai` — `model`, `messages`, `stream`, `max_tokens`, `max_completion_tokens`, for `anthropic` — `model`, `messages`, `system`, `stream`, `max_tokens`, and sampling parameters `temperature`, `top_p`, `top_k` (API version `2026-10-21` rejects them for all models). `temperature` and other sampling parameters are not sent by the server.
3. The server checks the entry address and **pins** it (scheme, host, port, path). If the `data.url` entry later changes (for example, the agent token), requests are paused `vault_changed` ("was → became" — full addresses: scheme, host, port, path; on a new change "became" is updated). Only a person confirms, and only explicitly: saving the connection with the `"confirm_url": "<address shown under "now">"` field (`{"models": {"update": {"id": "<id>", "confirm_url": "…"}}}`) — the entire address is verified (scheme, host, port, path); without it or with a stale one (the address was changed again in the meantime) — 409 `{code: "vault_changed", was, now}`, the pause remains. Changing a single pause key does not help.
4. Check: `POST /api/v1/models/test` `{"id": "<id>", "task": "probes"}` (saved) or `{"conn": {…вход как у add, без имени}, "task": "…"}` (unsaved, against the current Vault entry address) → `{ok, ms, class?, hint?, thinking?, url?, models?, total_slots, host, external}` — a fixed request without memory data using the connection protocol; the slot bar is per task (`preprocess` — its own, the rest — background); `host`, `external` — where the request went; `thinking` and `hint` suggest turning off model reasoning (for Anthropic — lower `effort`; recipes are in the table below); failure after sending — with the full request address `url`, for `not_found` — server model names `models` (up to 50), if it provides them (since 0.0.19-m7.6). Without a request: `[works] enabled = false` or `model_access = "off"` — 409 `/problems/works-disabled` (reason in `detail`), pause `vault_changed` — 409 `{code: "vault_changed", was, now}`, a request is already in progress — 409 `model_busy`, not exactly one of `id` and `conn` — 400, unknown `id` or `task` — 422.

**Where it is allowed.** **All** addresses of the name are checked, the connection goes only over the verified ones (a DNS spoof after the check does not divert the request — except for requests through a proxy, see below), redirects are not followed (3xx — `bad_response`):
- outside the LAN — only `https://`; saving responds with `warnings: ["models_external: <id> <host>"]` (audit `models.external {id, host}`), call journal lines carry `external: true`;
- LAN (`10/8`, `172.16/12`, `192.168/16`, `100.64/10`, `fc00::/7`) — `http://` is also allowed;
- loopback (`127.0.0.1`, `localhost`, `0.0.0.0`, `::1`), the server machine's own addresses (including its LAN address) and link-local (`169.254/16`, `fe80::/10`) — only with `[works] allow_loopback = true` (administrator): this is how a model on the same machine as the server is connected;
- IPv6 with nested IPv4 (`::a.b.c.d`, NAT64 `64:ff9b::/96`, 6to4 `2002::/16`): loopback, own address and link-local inside — as with IPv4, everything else (including private IPv4) — outside the LAN: such an address goes out to the outside;
- `[works] model_access = "lan"` — not allowed outside the LAN, `"off"` — there is no `model` mode.

**Proxy.** Same as for loading dependencies: `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY` from the service environment — only for addresses outside the LAN; to the LAN and loopback — directly. Through a proxy the provider name is resolved by **the proxy itself**: there is no binding of the connection to the verified addresses (outside the LAN only `https` is allowed — a spoofed address will not get a certificate for the data and key provider name). **SOCKS proxies are not supported** (the client is built without `socks-proxy`) — an HTTP CONNECT proxy is required.

**Rollback to 0.0.18 with `protocol = "anthropic"`** (verified against the code of tag `v0.0.18-m7.5`). Server 0.0.18 does not lose the connection and does not check the protocol when reading: it sends requests to OpenAI-compatible Chat Completions at `<address>/chat/completions` with `Authorization: Bearer` — an address without `/v1` (`https://api.anthropic.com`, local root) gives 404 and a `not_found` pause, an address with `/v1` at `api.anthropic.com` goes into the compatibility endpoint, where native-protocol recipes also pass through as-is (`output_config`, `thinking`); `PATCH works.model` with `anthropic` — 422, and saving the WebUI 0.0.18 form silently sets `openai`. Therefore **before rolling back** either restore the connection to `openai` (address with `/v1`, `body_extra` without native-protocol recipes) or disable the executor (`works.mode = "off"`).

**Limits and pauses.** Server ceilings `[works] max_daily_tokens`, `max_monthly_tokens` (24 hours and 30 days UTC, 0 means no requests), user limits `works.limits` — no higher than the ceilings. Before a call, evaluate "input + `max_tokens`". If it does not fit in the remaining budget, `limit`, stop until the next night. At the same time, `max_parallel` background requests per server (night, manual run, "Explain", connection check. Request preprocessing help goes on its own track `preprocess_parallel`, see the "Local request preprocessing" section), and one per user. Timeout is `call_timeout_s` (1800 s: a local model on slow hardware responds slowly). If no response arrives in time, immediately retry once with a doubled timeout (no more than 3600 s. In the send journal — a `timeout` line, in the audit — `works.model.timeout_retry`). A second consecutive timeout for the same request counts as `unavailable` (the model is hung). If the connection does not establish in time, immediately `unavailable`. At night, a request must not exceed the remainder of the night window. When the window ends, write a `aborted` line, no retry, remaining work continues the next night. A hung model does not hold the executor after the window. Before **every** request (and before a retry) the server checks the mode and the pause:
If the mode was turned off while waiting for a retry, there are no more requests. Classes: `auth`, `not_found`, `blocked`, `vault` (including a key with a line break), `vault_changed` — pause. `quota`, `limit`, `rate` (except a single retry when `retry-after` ≤ 60 s) and three `unavailable` per night (retries after 10 and 60 s) — stop until the next night. The send journal remembers it (lines from its own night or its own manual run), and a server restart does not clear it. `bad_request`, `thinking`, `max_tokens`, `refused`, `bad_response`, `bad_json` — work failed. The pause is per executor connection (assigned to a work type. `works.pauses`, each has its own `model_id`. `works.pause` — the first one). In the WebUI it is on the connection card on the "Local models" tab with "Confirm address". The pause only stops tasks of its own connection: the types in `model` mode whose task is assigned to it, and the help if it is assigned to it. Work of other connections continues. A pause without a connection (set before connection migration, no "Work models") stops all tasks until any connection or task edit clears it. Saving its connection with fields (renaming does not count) or a successful check (for
`vault_changed` — only saving with `confirm_url`), deleting this connection, and assigning other connections to work types clears the pause. Saving or checking another connection does not clear it, and a connection failure does not set a help pause. A server of a previous version (after a rollback) sees the pause only if it is the only one. A server shutdown does not wait for a hanging model call: it is discarded (a
`aborted`).

**Call journal** (send journal) — `GET /api/v1/works/calls?days=` (1..=180, default 7. Administrator — `&user=<id>`. By token — 403. In the WebUI — the "Local models" tab): time, work, type (`test` — connection check), host, model, connection (`model_id`, `model_name`. If deleted — `null`), tokens (`estimated` — estimate when the provider did not return `usage`), ms (`null`, in the WebUI — "—": no response), outcome (`ok`, class, `aborted` — interrupted by server shutdown (ms — "—") or by the end of the night window (with ms), `internal` — server failure without sending), HTTP code, `external`, number of items, run (`run`: `night:<date>` or `manual:<id>`) — **without the text** of the request and response. Stored for 180 days. Audit (on behalf of whoever acted: a person or `system`. If it was not recorded — WARN, and a request with a key without a `key_use` line is not sent): `works.model.key_use {vault, host, model_id}` (once per night, manual run, and check),
`works.model.paused {class}`, `works.model.vault_changed {from, to}`, `works.model.pause_cleared {class, by}` (`by` — also `remove`, `reassign`, `migrate`), `models.external {id, host}`
(connection saved outside LAN), `user.settings.update {key: "models", from, to}`.

**Data sent out.** Only the work payload goes to the models — the masked agent view without Human, Vault, attachments, and entries of participants in a shared solution. Before sending, the scanner checks the body once more: an item with a finding is dropped, the rest is sent.

**Providers** (verified against the documentation on 2026-11-23 and re-verified on 2026-11-28. Links are in the stage journal):

| Provider | `data.url` | `auth` | `body_extra` and fields |
|---|---|---|---|
| OpenAI | `https://api.openai.com/v1` | `key` | `token_field: "auto"` → `max_completion_tokens` (`max_tokens` is deprecated). Reasoning — `{"reasoning_effort": "none"}` (or `"minimal"` if the model does not know `none`). JSON — `{"response_format": {"type": "json_object"}}` |
| Anthropic (native protocol, `protocol: "anthropic"`, since 0.0.19-m7.6) | `https://api.anthropic.com` (with `/v1` at the end — also. The request — `<address>/v1/messages`, `/v1` is not doubled) | `key` — the `x-api-key` header | The server sends `anthropic-version: 2026-10-21`, `system` separately, `max_tokens`; `temperature`, `top_p`, `top_k` in `body_extra` — 422 (version `2026-10-21` rejects them for all models); reasoning depth — `{"output_config": {"effort": "low"}}` (`low`…`max`; `medium` by default for Claude Opus 5.5); disable reasoning — `{"thinking": {"type": "disabled"}}` only for models that accept it (Claude Opus 4.8, 4.7, Sonnet 5; Opus 5 and Haiku 5.5 — when `effort` is not above `high`); for Claude Opus 5.5 and Fable 5.x — 400, for Sonnet 5.5 — `{"thinking": {"type": "between_tools"}}`. Reasoning counts toward `max_tokens`: for models where it cannot be disabled, set a limit with headroom (8000 or more). The response consists of `text` blocks (`thinking` does not count as a response); `refusal` — `refused` (the category goes to the server journal); monthly spending limit (429 without `retry-after`) — `quota`, the organization's own spending limit (400) — `bad_request` |
| Anthropic (compatibility input) | `https://api.anthropic.com/v1` | `key` | `response_format` — only `json_schema` with `strict: true` (`json_object` — 400): JSON — per the package instructions; for Claude 5, reasoning is enabled and does not appear in the response — account for it in `max_tokens`; for others — `{"thinking": {"type": "enabled", "budget_tokens": 1024}}`; `reasoning_effort` is ignored. The input is "for verification and comparison"; the key is the workspace key (the server does not send the `anthropic-workspace-id` header); since 0.0.19-m7.6 — native protocol (the line above) |
| DeepSeek | `https://api.deepseek.com` (without `/v1`) | `key` | Disable reasoning — `{"thinking": {"type": "disabled"}}` (enabled by default, the text goes to `reasoning_content`); JSON — `{"response_format": {"type": "json_object"}}`: on invalid JSON the provider returns an empty response, and the server retries once |
| Kimi (Moonshot) | `https://api.moonshot.ai/v1` | `key` | `token_field: "max_completion_tokens"` (`max_tokens` is deprecated); K2.6 — `{"thinking": {"type": "disabled"}}`; for the K3 series, reasoning is always — `{"reasoning_effort": "low"}`; JSON — `{"response_format": {"type": "json_object"}}` |
| Qwen (DashScope) | `https://dashscope-intl.aliyuncs.com/compatible-mode/v1` (Singapore), `https://dashscope.aliyuncs.com/compatible-mode/v1` (Beijing), or the workspace address `https://<WorkspaceId>.<region>.maas.aliyuncs.com/compatible-mode/v1` | `key` (same region) | `{"enable_thinking": false}` — disable reasoning for hybrid models (for commercial Qwen Plus and Flash it is disabled by default); "reasoning-only" models cannot disable it, and some open models work only with streaming — such models cannot be connected |
| OpenRouter | `https://openrouter.ai/api/v1` | `key` | Disable — `{"reasoning": {"effort": "none"}}` (if the model allows it); `{"reasoning": {"exclude": true}}` — hide, but tokens are still billed; reasoning (`reasoning`) is not counted by the server as a response |
| Ollama | `http://<host>:11434/v1` (cloud — `https://ollama.com/v1`) | `none` (cloud — `key`) | Disable reasoning — `{"reasoning_effort": "none"}` (for models with a toggle; GPT-OSS cannot disable reasoning — `none` becomes `low` for it); JSON — `response_format` |
| llama.cpp (`llama-server`) | `http://<host>:<port>/v1` — port `--port`; listens on `127.0.0.1`, for LAN — `--host` | `none` (`key` — when `--api-key`) | Qwen3 — `{"chat_template_kwargs": {"enable_thinking": false}}` (as the model has it on the memory server) or `--reasoning-budget 0` at startup; reasoning in `reasoning_content` — `--reasoning-format deepseek` |
| vLLM | `http://<host>:8000/v1` | `none` (`key` — when `--api-key`) | Qwen3 — `{"chat_template_kwargs": {"enable_thinking": false}}`; JSON — `{"response_format": {"type": "json_object"}}` |
| LM Studio | `http://<host>:1234/v1` | `none` (`key` — if server authentication is enabled) | — |
| Local servers with Anthropic Messages input (`protocol: "anthropic"`) | Server root without `/v1`: llama.cpp `llama-server` (builds since 2026-01) — `http://<host>:<port>`, Ollama (versions with Anthropic input) — `http://<host>:11434`, vLLM 0.11.1+ — `http://<host>:8000`, LM Studio 0.4.1+ — `http://<host>:1234` | `none` (`key` — if the server verifies `x-api-key`) | The input is a subset of Messages over their OpenAI-compatible path; reasoning recipes are the same as for the OpenAI-compatible input of the same server (`chat_template_kwargs` and similar in `body_extra` are passed through as is) |

## Local request preprocessing (since 0.0.25-m8.4)

Before the user's request reaches the agent model (Claude Code, Codex, Kimi Code), the memory server searches memory on its own and gives the agent a short brief of **verbatim** excerpts with entry ids (the line "ZeroAIMemory: local preprocessing for the request (…)"). The expensive agent model does not spend turns on search; the agent verifies the excerpt against the source (`memory_read <id>`). Search and selection run without a model: query keys weighted by word rarity in memory, several subqueries, 1–3 best sentences from each found fragment. The **local model** makes one short call: it marks which of the first five excerpts are needed for the request. The model does not write its own text — the server assembles the brief from memory entries, and the model cannot remove the strongest matches. If there is no confident match (too few query keys found in the best fragment), regular hints are used and the model is not called.

**Server default (since 0.0.35-m8.10).** The administrator sets it in WebUI under "Administration → Settings" — the checkbox "Local model brief for users by default" (`preprocess.default_enabled`; enabled initially). It applies to those who have not made their own choice; without a selected model the brief does not apply (reason `no_model`). Below the checkbox is a link to the "Local models" tab: there each user changes their own choice. REST — `PATCH /api/v1/admin/settings {"preprocess": {"default_enabled": false}}`, the change takes effect immediately and is written to the audit log
(`settings.update`).

**How to enable it.** WebUI → "Local models" tab → "Agent request hints" row (each user has their own): the hint model is selected in this row from the tab's connections (the "Connected model" section above; hints and jobs may use different models), "Check" — verifies this model with a hint strip; three positions — "As on server" (default), "Enabled", "Disabled" — plus a caption showing the current value ("Currently: enabled (as on server)"); "Enabled" becomes available after selecting a hint model. In REST — `preprocess.enabled`: `true`, `false` or `null` ("as on server"), hint model — `models.for.preprocess`; timeout (30–300 s, default 30), model calls (1–12, default 1; currently a single call applies), hint size (300–4000 tokens, default 1200), below how many characters not to process the request (default 24: "yes", "continue" — skip preprocessing). REST — `PATCH /api/v1/auth/settings {"preprocess": {…}}` (WebUI session; by token — 403; the former `preprocess.model` field — 400 "field replaced by models"), hint model check — `POST /api/v1/models/test {"id": "<id>", "task": "preprocess"}`. Internal jobs must be enabled
on the server (`[works] enabled = true`, section above) and `model_access`, not `off`; a cloud model is allowed by the `[works]` policy, as with internal jobs, but the request and memory excerpts are sent to it — the form warns about this.

**Hook timeouts.** `zam init` passes the request hook (`UserPromptSubmit` in `.claude/settings.json`, `.codex/hooks.json` and `[[hooks]]` `~/.kimi-code/config.toml`) a timeout of 330 s: with preprocessing the hook waits for the hint up to "timeout + 1.5 s" (timeout up to 300 s). Without preprocessing the hook fits within its budget (10 s) — the agent waits as long as the hook runs. Any hook's budget is no more than its timeout in the agent file minus 1 s (if the timeout is not found — 1.7 s). An entry without the `timeout` field uses the agent's default timeout for the event:
- Claude Code — 600 s; `UserPromptSubmit` has 30 s (`zam init` passes 330 s); `SessionEnd` has 1.5 s for all event hooks, a larger `timeout` raises it no higher than 60 s;
- Codex — 600 s; `SessionEnd` and `Interrupt` have 1 s, Codex does not accept more than 3 s;
- Kimi Code — 30 s for all events; `UserPromptSubmit` `zam init` passes 330 s.

If any of our hooks has a timeout below what the client requires, session start (`zam hook session-start`) raises it in the files that `zam init` edits: project `.claude/settings.json` (and the `CLAUDE_PROJECT_DIR` directory), project `.codex/hooks.json`, `[[hooks]]` `~/.kimi-code/config.toml`. The raise happens on every start, even if start output is disabled (`[hooks] session_start = false`), there is no token, the project is in the control group, or the start failed; its trace is in `.zeroaimemory/logs/hooks.log`. First the hook pins the timeouts the agent started this session with, and only then raises them: if there is no session id or pinning fails, timeouts are not raised on this start (a line in `hooks.log`), and the raise happens on the next start. Only `zam` hook entries with a timeout below the required value are raised, and only upward: a larger timeout, other hooks' entries and other keys in the file stay as they were. An entry without a timeout is checked against the agent's default: if it is below the required value (Claude Code `UserPromptSubmit` — 30 s, Kimi Code — 30 s for start hooks and `checkpoint`) — the timeout is written in, if it is not below (Claude Code `PreToolUse` — 600 s) — the entry is left untouched and the old one is not counted. The edit is surgical: only the timeout number changes (or the `timeout` field is appended to the end of the entry, formatted like the neighboring fields), the rest of the text
of the file is preserved byte for byte, including indentation, line breaks, BOM and TOML comments.

The hook writes project files only inside the project, as `zam init`: a symlink to a file or directory inside the project — its target is written, the link stays a link; a link outside the project or a dangling one — the file is left untouched, the advice is "file <path> is a link outside the project; fix the timeouts manually" (`zam init` will refuse on the same link). `config.toml` Kimi Code — a link to it is written to its target. The previous file text is saved as a copy, each raise — a new one:
- project files — in `.zeroaimemory/cache/backups/<agent>-<filename>.<UTC YYYYMMDDTHHMMSSZ>` (for example `claude-settings.json.20261205T101500Z`); the `cache/` directory — in `.zeroaimemory/.gitignore`, copies are not committed to git, cache cleanup does not delete them. The `.claude/settings.json` and `.codex/hooks.json` edit itself is visible in `git status` — commit it so that all project participants get the new timeouts;
- `~/.kimi-code/config.toml` — alongside it, `config.toml.bak-zam` if it does not exist yet; a `zam init` copy is already there — it is not overwritten, the raise copy — `config.toml.bak-zam-<label>`.

The digest starts with the line "ZeroAIMemory: ZeroAIMemory hook timeouts raised in <files> (previous —
<copies>); they take effect from the next agent session." (a copy in the project — a path from the project root, at
Kimi Code — the full path), while Claude Code shows the user "ZeroAIMemory: hook timeouts updated — they take effect from the next session." A restart with the new timeouts does not write files and produces no lines about timeouts. The agent reads hooks at session start: the current session uses the previous timeouts (the hook pins them to the session at its start), and the new ones apply from the next session. If two sessions start at once — one raises the file, the second re-checks it and produces no lines about the old timeouts.

If the raise fails (the file is read-only, changed during the write, or cannot be parsed; for Codex, `SessionEnd` exceeds its 3 s limit — it will not lower the hook) — the digest starts with the line "ZeroAIMemory: the agent has old ZeroAIMemory hook timeouts: <event> N s (M required) in <file>, …" with advice to run `zam init`, and Claude Code shows the user "update the integration — zam init (hook timeouts)". The reason is in `.zeroaimemory/logs/hooks.log`. The timeouts for this session are not pinned (no session id, or `hookto-<session>.json` did not write) — the raise is deferred until a start at which pinning succeeds. Until then, the same old-timeout line appears. User-level files
(`~/.claude/settings.json`, `CLAUDE_CONFIG_DIR`, `settings.local.json`, `$CODEX_HOME/hooks.json`)
The hook does not edit them: the line advises fixing the timeout in them manually. A project file that is a symlink outside the project or a dangling one also requires manual work: "file <path> — a symlink outside the project. Fix the timeouts manually" (`zam init` will refuse on that same symlink). For Claude Code, a `SessionEnd` timeout above 60 s is not counted as old: Claude itself trims it to 60 s.

The request hook timeout for this session does not fit the reference wait — there is no preprocessing in it, only regular hints, and at the beginning of the start digest (after the hook timeout lines) there is a line "ZeroAIMemory: preprocessing is enabled, but the agent's request hook timeout is old in this session — the new timeout is already in the agent files and takes effect from the next session" (raised) or "ZeroAIMemory: preprocessing is enabled, but the agent's request hook timeout is old — update the hooks: `zam init`" (not raised). Kimi Code hooks are shared across all of the user's projects. An old `hooks.preprocess` server does not send it: the hook works as before.

**Request latency.** The agent receives the request later — by the duration of preprocessing: typically 2–3 s (search and selection — 1–2 s, a local model call on 500–800 input tokens — 1–3 s on an RTX 3090), no longer than the timeout. A short request, a forwarded message (a subagent report), and disabled request hints — no preprocessing. If the model did not respond, did not fit the timeout, or selected nothing — a reference from the best search matches (first line "ZeroAIMemory: for the request — best search matches (<why>; …)", result `fallback`). If there is no reference at all — regular hints, and once per session the line "ZeroAIMemory: preprocessing unavailable (<reason>) — regular hints". The result, other than the reference and silence, the hook writes to `.zeroaimemory/logs/hooks.log`. Every run — a journal line of calls (the "Local models" tab; `GET /api/v1/works/calls`, view `preprocess`: request start, model calls, found, selected, tokens, time, result — without memory text). Tokens are within `works.limits`. The reference fits into the agent's channel (Claude Code — 9000 characters, Codex and Kimi Code — 7500 bytes) in whole excerpts. For Kimi Code, the first request also carries the start digest: the reference gets no less than 4500 bytes, the digest gets the rest (the server fits it into 3000 bytes, Rules —
first).

**Model.** The connection selected for hints on the "Local models" tab (hints and jobs may use different ones) works like internal jobs: OpenAI-compatible Chat Completions or Anthropic Messages, with the address and key stored in a personal Vault entry. The address is pinned, and network access follows policy `[works]`. A local model is preferable: it receives the request and the user's memory excerpts, and it is called on every agent request. A small model is sufficient: input is 500–800 tokens, and the response is JSON excerpt numbers per the schema (`response_format: json_schema` for OpenAI-compatible input; llama.cpp `llama-server`, vLLM, LM Studio, Ollama; for Anthropic — JSON in the response text). **Disable model reasoning**: it is unnecessary and doubles the call time. The server adds `{"chat_template_kwargs": {"enable_thinking": false}}` to LAN or loopback addresses automatically (Qwen3 in llama.cpp and vLLM); otherwise use recipe `body_extra` from the "Providers" table above (Ollama — `{"reasoning_effort": "none"}`, llama.cpp — and `--reasoning-budget 0` at startup); custom keys `body_extra` take priority.

**Model slots (since 0.0.35-m8.10).** Request hints do not wait for nightly or manual jobs: they have their own lane — `[works] preprocess_parallel` hints concurrently per server (1–8, default 2; Admin WebUI → "Internal jobs" → "Concurrent request hints", takes effect immediately without restart). `max_parallel` counts only background calls. The model server must accept a hint alongside the nightly batch:

- llama.cpp `llama-server` — `-np 2` or more (without `-np` — auto, 4 slots) and `-c` large enough to fit both the nightly batch and a hint (about 2 thousand tokens per hint): the `-c` context is shared across slots, and with a shared KV cache, overflow in one slot brings down all of them.
- Ollama — `OLLAMA_NUM_PARALLEL=2` (or more) in the Ollama service environment.
- vLLM and cloud APIs — nothing is needed: requests run in parallel.

The server discovers the `llama-server` slot count on its own — `GET <scheme>://<host>:<port>/props` (field `total_slots`) for OpenAI-compatible connections on LAN or loopback, with the Vault entry key, once every 10 minutes and on "Check connection". The check displays "Model server slots: N." and with a single slot recommends running `llama-server` with `-np 2`. If no slot is free (the lane is occupied by other hints or all model server slots are busy with nightly work), the hint waits no longer than 2 s (a tenth of the deadline if it is under 20 s) and arrives without a model: "ZeroAIMemory: best search matches for the request (model is busy with another job; …)". The send journal records the reason "model busy" and no tokens are spent. A server without `/props` (Ollama) with a single slot — the hint waits in the model server queue until its deadline, as before: set
`OLLAMA_NUM_PARALLEL=2`.

## Clean context (since 0.0.26-m8.5)

Memory replaces the agent's enormous context. The cost of a long session is the number of model steps multiplied by the average context per step: in a session of hundreds of requests, each step re-reads hundreds of thousands of tokens of history. Starting a new task with a clean context is cheaper — memory carries over the work state.

**How to use.**

- **Start a new task with `/clear`** (`/new` for Codex and Kimi Code). The new session digest includes a "Previous work" section: what was requested in recent project sessions (up to three, within the last 24 hours), what was written to memory (`c:…`, `i:…`), tasks with status, failed commands, and changed files. In-progress tasks with `next_step` appear in the "Tasks" section as before. Before `/clear`, ask the agent to record the outcome: `next_step` of the task and `changelog`.
- **Context hint.** When the session context grows (by default — from 150 thousand tokens), the request hook adds the line "ZeroAIMemory: session context ~N thousand tokens — start a new task with `/clear`" (`/new` for Codex and Kimi Code), no more than once every 10 requests. In Claude Code, the user also sees it. The estimate is based on the latest token entry in the agent journal, without reading the entire journal. Client settings — `[hooks]` in `~/.zeroaimemory/config.toml` or the project `.zeroaimemory/config.toml`: `context_hint_tokens` (threshold, 0 to disable), `context_hint_every` (requests between lines).
- **Compression threshold — `zam init --compact auto`** (150 thousand tokens) or `--compact <token-count>` (100 thousand–1 million, `150k` allowed). Without the `zam init` flag, it does not touch thresholds. Agents by default compress history only near the window edge (Kimi Code — around 891 thousand out of 1 million), and with memory the lower threshold is safe: after compression, the hook delivers a recovery package and "Previous work". What is written:
  - Claude Code — `autoCompactWindow` in the project `.claude/settings.json` (alongside the hooks);
  - Codex — in the project `.codex/config.toml`: `model_auto_compact_token_limit` (threshold mid-turn),
    `model_post_turn_compact_threshold_percent` (compression after a response: 30 % of the 500 thousand token
    `auto`) and `compact_prompt` (short summary, state kept in memory. It applies when Codex compresses on its own — with a provider that has no remote compression: for OpenAI models the summary is built by the OpenAI server, and this instruction does not apply);
    Codex reads the file in a trusted project;
  - Kimi Code — `max_input_size` of the `default_model` model in `[models."<model>".overrides]`
    of the user `~/.kimi-code/config.toml`. The file is shared across all projects, so `zam init`
    asks separately (or `--yes`) and saves a `config.toml.bak-zam` copy. If the
    `default_model` model is not in the file — refuse without writing an entry.
  The WebUI "Connect agent" page shows the command with the flag as a separate fragment, "zam init with a context compression threshold". REST — `GET /api/v1/agent-setup?compact=auto` (the flag in `init_cmd`).
- **Compression backed by memory.** Before compression, the Claude Code `checkpoint` hook provides the instruction for the summary: briefly — the goal, decisions, open questions. Memory carries the work state. A captured task in progress — as a line with its `next_step`. The hook puts the compression digest (`PostCompact`) into the session snapshot.

**What memory does.** The "Previous work" section is built by the server in the response to session start (`startup`, `/clear`) and after compression (`compact`, for an agent without hooks — `memory_recall` `session_start` and `recovery`). After `resume` the section is absent — the agent context is intact. Lines from the agent journal are data, not instructions: secrets are masked and markup is neutralized. The size is `recall.handoff_tokens` (600 tokens inside the digest, 0 — disable), the window is `recall.handoff_hours` (24). For Kimi Code the section arrives with the first request of the new session together with the digest (after digest preprocessing, 3000 bytes remain — the handover section is kept in it before pointers and indexes). Kimi Code has no `SessionStart compact`: after compression mid-turn, the `checkpoint` hook (`PreCompact`/`PostCompact`) sets a marker, and the recovery package (tasks with `next_step`, "Previous work", decisions) arrives as the first text of the next request — in place of the deferred output, next to the preprocessing reference (which gets 4500 bytes out of 7500). The A/B control group (`hooks.holdout`) does not receive the section, nor any hook output. The server flag is `fresh_context` in `GET /api/v1/health`.

## Subagent result (since 0.0.29-m8.8)

When an agent delegates part of the work to a subagent, the subagent result reaches the main agent together with references to what was done and survives `/clear`: the next request knows what the subagent already found out and does not explore the same thing again. No model is needed for this — memory parses the subagent journal on its own.

- **To the main agent right away.** After the subagent finishes, the main agent receives a "subagent result" line: which files the subagent changed, how many it read, what it wrote to memory (`i:…`, `c:…`), which command failed, and a link to the full breakdown — `memory_read s:<subagent-session>` (for Kimi Code, without MCP — a ready-made `zam read s:<session>` command). The agent sees the subagent's response text anyway, so the line does not repeat it. For Kimi Code the line arrives with the next request.
- **After `/clear`.** The "Previous work" section of the new session shows, under the lines of the previous session, the lines of its subagents: the task title, the beginning of the result, files, entries. A truncated result ends with the `весь итог: zam read s:<сессия>` command — memory stores the subagent result up to 8000 characters.
- **WebUI.** On the session page there is a "Subagents" section: type, task, result, files, memory entries, failed commands.
- **Discipline.** The task package reminds the subagent to write its findings to memory and return a result with references. If a Claude Code subagent made 20 or more actions and wrote nothing, the hook returns it to writing once. For Codex and Kimi Code the main agent receives a "subagent did not record findings" line.
- **Connecting.** The `SubagentStop` hook is required — it is added by `zam init` (after an update, run `zam init` in the projects; for Codex, changed hooks wait for confirmation in `/hooks`). Without `SubagentStop` the result is assembled from the response of the tool that launched the subagent — without the subagent journal. The full breakdown appears on the server at the nearest turn end.
- **Settings** — `[hooks]` in the project `~/.zeroaimemory/config.toml` or `.zeroaimemory/config.toml`: `subagent_handoff = false` — disable. `subagent_min_actions` (20) — the action threshold for the reminder. The server flag is `subagent_handoff` in `GET /api/v1/health`.

## Qdrant

The vector index is native Qdrant from the kit (`qdrant/<version>/`), without Docker. `zam-server` (`[qdrant] mode = "managed"`) starts and manages it itself:

- Working directory is `<data_dir>/qdrant/` (config `config/zam.yaml` is generated on every start, store `storage/`, pid file `qdrant.pid`, marker `zam-storage.json`).
- Qdrant listens only on `127.0.0.1` on ports `http_port`/`grpc_port`. The API key is new on every start and is passed only through the process environment.
- Qdrant shuts down together with the server, even if the server is killed (Windows — Job Object, Linux — `PR_SET_PDEATHSIG`). A process left over after a crash is terminated on the next start.
- If Qdrant crashes, it is restarted (delay 1→60 s). After 5 crashes in 10 minutes, restarts stop and search falls back to full-text with the `degraded` marker.
- The index is derived: when rolling back the Qdrant version, jumping more than one minor version, or on a migration error, the store is wiped and the index is rebuilt from the database without inference.

Commands (same `--config`/`--data-dir` as `serve`):

```
zam-server qdrant status --config config.toml     # mode, version, ports, PID and storage. Use --json for scripts
zam-server qdrant fetch                           # download the binary if missing and verify SHA-256
zam-server qdrant reset --yes --config config.toml   # clear storage with the server stopped
```

External Qdrant: `mode = "external"`, `url` is its gRPC address (for example `http://10.0.0.5:6334`), key is `api_key` or the `ZAM_QDRANT__API_KEY` variable.

## Models

Vector search runs on built-in ONNX models (§8.4 of the specification). Without models, the server starts in full-text search mode (FTS-only): `degraded: true` in search responses, with the reason and a hint in the journal.

The vector search channel (query embedding and the request to Qdrant) is limited to `[search] vector_timeout_ms` (default 15 000 ms, 0 means no limit). If it does not fit in time, the response is built only from full-text search with `degraded_reason: vector_timeout`, and a WARN is written to the journal. In normal operation the limit is not reached: p95 of the entire search on CPU is about 160 ms. It exists so that a hung Qdrant or an overloaded processor does not delay the fast FTS response. Hook hints (`/recall`) also wait for vectors no longer than the remainder of the hook timeout minus a reserve for full-text search and response assembly (500 ms or 20 % of the remainder). With a slow Qdrant, the agent gets hints from FTS instead of an empty response.

Response sizes and budgets for the agent (`budget_tokens`, `~N tok`) are counted in bge-m3 tokens. The counter is taken in order: the tokenizer of the installed model, without a model — `tokenizer.json` from `tokenizers/` of the bundle, without it — an estimate with a margin (the budget is met, the response is about 15 % shorter). The active counter is the `token_counter` field in `GET /api/v1/health` (`model`, `bundled`, `estimate`). The bundle tokenizer does not change note chunking without a model: it is calculated as an estimate and re-chunked after the model is installed.

| Model | Purpose | Device | License | Size |
|---|---|---|---|---|
| `bge-m3-int8` | Embeddings | CPU | MIT | 586 MB |
| `bge-m3-fp16` | Embeddings | GPU (CUDA) | MIT | 1.15 GB |
| `bge-reranker-v2-m3` | Reranker (`rerank=on`) | GPU (CUDA) | Apache-2.0 | 1.15 GB |
| `jina-reranker-v2` | Reranker (`rerank=on`) | CPU | CC-BY-NC-4.0, by consent | 297 MB |

Models are downloaded from Hugging Face by revisions and SHA-256 pinned in `deploy/models.toml` (the manifest is embedded in `zam-server`). If the size or hash does not match, the download fails and partial files are deleted. The directory is `ml.models_dir`, default `<data_dir>/models`:

```
zam-server models fetch --config config.toml               # embedding model for the device
zam-server models fetch --config config.toml --reranker    # also install the reranker for the device
zam-server models fetch --device gpu --reranker            # explicitly select the GPU package
zam-server models status --config config.toml [--verify]   # list installed files and use --verify for SHA-256
```

The default device is `gpu` if CUDA EP (GPU bundle) is present next to ONNX Runtime and `ml.device` is not `cpu`, otherwise `cpu`. A GPU bundle without available CUDA runs on CPU with `bge-m3-int8`, so install the CPU set (`--device cpu`) on such a machine as well. The GPU model (`bge-m3-fp16`) does not run on CPU: if CUDA fails to come up and `bge-m3-int8` is not installed (or `ml.embed_model = "bge-m3-fp16"` with `ml.device = "cpu"`), the server runs in FTS-only mode with reason `gpu_model_on_cpu` and hint `zam-server models fetch --device cpu` — CPU vectors are not mixed in one collection with CUDA vectors. The directory of each model contains `LICENSE` (license and links) and `model.toml`. A repeated run does not re-download files with a correct hash. Restart the server after downloading. Changing the model disables vector search until reindex (vectors of different models are not mixed).

Notes are split into chunks by the model's tokens (`[index] chunk_*`). Without installed models, tokens are estimated (characters / 3.5). Such databases are marked, and on the first run after `models fetch` their notes are re-chunked in the background by the model tokenizer (with reindexing, while search keeps working). If the `tokenizer.json` model is in place but ONNX Runtime is missing, chunks are split exactly right away. `chunk_hard_max` does not exceed the model window minus 64 tokens for the context prefix (bge-m3: 1024 → 960). Larger thresholds are reduced with a WARN in the journal.

For machines without internet access, models with `bundle = true` are published as `zam-models-<version>-<id>.zip` archives, one per model (together they exceed the 2 GiB per-release-file limit): `bge-m3-int8` for CPU, `bge-m3-fp16` and `bge-reranker-v2-m3` for GPU. Extract the ones you need into the models directory (`<data_dir>/models`). `<id>/` directories with the model files, `LICENSE` and `model.toml` will appear, along with `models.toml` next to them — a copy of the manifest with the SHA-256 of each file (it is identical across all archives, so you can confirm the replacement). Verification — `zam-server models status --verify`. The `jina-reranker-v2` reranker (CC-BY-NC-4.0) is not included in the archives.

## Index status and reindex

`GET /api/v1/index/status` (any token; a token is visible only to its own user, an administrator sees the user from `X-Zam-User` or the sum across all users) shows: whether vector search is enabled and why not (`vector.reason`, Russian text in `vector.text` and `vector.hint` with the command, for example `zam-server models fetch`), the model and device (`cpu`/`cuda` with the reason), Qdrant (status, version, resident memory of the process `rss_bytes`, number of points, restarts), the indexing queue, up to 20 failed jobs, the last reindex, and the databases excluded from rebuilding (`rebuild_skipped`).

The same in the WebUI — the "Index" section (`http://<host>:7700/#/admin/index`): the page refreshes every 5 seconds, the reason vector search is disabled is written in Russian along with the command (for example, "download the models: `zam-server models fetch`"), it shows corrupted databases (`unavailable_dbs`) and those excluded from rebuilding, and the "Reindex from embeddings" and "Full reindex" buttons start a reindex (with confirmation). When the vector channel is off, Ctrl+K search writes above the results that full-text search results are shown.

Vectors are stored in SQLite (`embeddings` cache), so the Qdrant index is rebuilt without the model. Reindex is needed after changing the model or device (a collection from another model disables vector search: `vector.reason = "model_mismatch"`), after losing or manually clearing the Qdrant store, and after restoring a user database from a backup.

On a running server — as an administrator, response 202 and `job_count` (notes in the scope):

```
POST /api/v1/admin/reindex  {}                                   # all databases from cache
POST /api/v1/admin/reindex  {"user": "<id>", "space": "rules"}   # one space
POST /api/v1/admin/reindex  {"full": true}                       # rebuild chunks and schedule jobs
```

On a stopped server — the same operation from the command line (the data directory is opened under a lock: if the server is running, the command will refuse and point you to the API):

```
zam-server reindex --config config.toml                      # all databases from cache
zam-server reindex --config config.toml --user <id> --space knowledge
zam-server reindex --config config.toml --full               # rebuild chunks and send jobs to the server
```

Without `--full`/`full`, scope points are deleted and rewritten from the embeddings cache in batches of 256 (the goal is at least 2000 chunks/s). Notes that have no embedding in the cache (for example, after a model change) get jobs and are vectorized by the server worker. With `--full`, all notes in the scope are re-chunked and queued (the model runs only for texts that are not in the cache). A collection from another model is recreated for the current one, and then all databases are rebuilt. An interrupted reindex (stop, failure) is retried automatically on the next run. After a full rebuild of a user database, embeddings that no chunk references anymore are removed from the cache. The server does this on its own, in idle time, once an hour. The result is written to the audit log (`index.reindex`, `index.reindex_done`) and to `reindex.last` status.

On Windows, deleting a collection from another model sometimes does not succeed on the first try: Qdrant cannot rename the collection directory while another process holds its files (antivirus, search indexer). Reindex retries the deletion up to 5 times with a pause of 0.5 to 2 s. If that still does not help, reindex ends with the error "collection zam_chunks partially deleted …", and a new collection is not created over the leftovers. Managed Qdrant: stop the server, run `zam-server qdrant reset --yes`, and start the server again — the index will be rebuilt from the embeddings cache. External Qdrant (`qdrant.mode = "external"`): delete the `zam_chunks` collection on your Qdrant (`DELETE /collections/zam_chunks`) or switch to managed Qdrant, then repeat the reindex.

Starting with 0.0.18, when a collection is partially deleted (absent from the Qdrant listing but with the `storage/collections/zam_chunks` directory still present), the server repairs it on the first collection check: it removes the remainder once (with the same retries on Windows), recreates the collection, and queues reindex in all databases from the embedding cache (without the model; an interrupted retry repeats on the next run). The journal logs WARN "collection partially deleted — remainder removed, index will be rebuilt". The same applies to an external Qdrant: the `zam_chunks` collection belongs to the memory server, so do not store anything of your own under that name. If the remainder cannot be removed, the previous error "… partially deleted" with the advice above remains, and the server retries the check on its own.

If a user database is corrupted (not a SQLite file, or its schema is newer than the program) or fails to open five times in a row during a rebuild after the Qdrant store has been wiped, it is excluded from the rebuild (WARN in the journal, `index.rebuild_skipped` audit, `rebuild_skipped` status field), while the remaining databases are rebuilt and the rebuild flag is cleared. The exclusion is stored in `system.db` and survives a restart. Once the database can be opened again (restored from a `users/<id>.db.bak-v*` copy or a backup), the server queues reindex for it from the cache and clears the exclusion. Restore with the server stopped and delete `users/<id>.db-wal` and `users/<id>.db-shm` next to the previous file, otherwise SQLite applies them to the copy and corrupts it. The `bak-v*` copy is a snapshot taken at the moment of the update, and everything written to the database after it is lost (see "Update" → "How to substitute a copy"). The administrator status command, reindex of all databases, and `zam-server reindex` skip and name the corrupted database without `--user` (`unavailable_dbs`, CLI report line). A database named explicitly is not skipped: that is an error.

## GPU (CUDA)

The GPU bundle includes ONNX Runtime with the CUDA EP but not the NVIDIA libraries (CUDA 13, cuDNN 9). The command installs them (about 1.9 GB of archives on Windows and 2.2 GB on Linux):

```
zam-server cuda fetch --config config.toml
```

The NVIDIA redist archives are downloaded from `developer.download.nvidia.com` via `deploy/cuda.toml` (size and SHA-256 are verified), and the required libraries are placed in `<ONNX-Runtime-directory>/cuda/` (by default, `cuda/` next to `zam-server`), with `.<component>.sha256` stamps alongside them. A repeated run skips an archive only if the stamp matches the manifest. After `zam-server` is updated with a new `cuda.toml`, the old libraries are replaced.

Run `cuda fetch` with the server stopped. On Windows, a running `zam-server` holds the loaded CUDA libraries and they cannot be replaced: the command checks this before loading and exits with the error "file … is in use or cannot be replaced … Stop zam-server", changing nothing (the stamps and the previous libraries remain). If all stamps match, the command replaces nothing and also passes with the server running. `zam-server qdrant fetch` behaves the same way when Qdrant is running (on Linux — "Text file busy" error, on Windows — file in use).

The first start with CUDA can take more than 10 s: the server answers `/api/v1/health` only after loading the model, and with CUDA it also loads the NVIDIA libraries (~1.4 GB). A normal start takes 4–5 s.

Without internet access, use the `zam-cuda-<version>-<os>-x64` archive of the same version as `zam-server`: extract it into the `zam-server` directory (the archive contains a single `cuda/` directory, which lands next to ONNX
Runtime):

```
# on Windows, extract the cuda directory from the ZIP next to zam-server.exe
# Linux:
sudo tar -xzf zam-cuda-<version>-linux-x64.tar.gz -C /opt/zeroaimemory
```

`cuda/` contains the libraries, the `.<component>.sha256` stamps, `cuda.toml`, and `LICENSES/` (CUDA Toolkit EULA, cuDNN license). Based on the stamps, `zam-server cuda fetch` considers the libraries installed and downloads nothing — this also verifies the extraction: the command should report "0 archives loaded" (with `--json` — `"downloaded": 0`). An NVIDIA driver with CUDA 13 support is required (R580 branch or newer). Installing the CUDA Toolkit is not necessary. The license for the NVIDIA libraries is
https://docs.nvidia.com/cuda/eula/index.html.

`ml.device = "auto"` (the default) enables CUDA if it comes up, otherwise it runs on CPU. `"cuda"` does the same but logs a warning on fallback. `"cpu"` makes no CUDA attempt. The actual device and the reason for the fallback are written to the journal at startup. In the CPU bundle, the `cuda fetch` command refuses: it does not need the NVIDIA libraries.

## Reranker and license

Server-side reranking is enabled in the search request (`"rerank": "on"`, disabled by default, not used in hooks): the first 20 candidates (`ml.rerank_top`) are reordered by the reranker score, and `rerank_score` appears for them in the response. The model is selected based on the device used for the embedding model and is loaded on the first such request: on CPU — `ml.rerank_model_cpu` (`jina-reranker-v2`), on CUDA — `ml.rerank_model_gpu` (`bge-reranker-v2-m3`). If the reranker is not installed, search responds without reranking and with `warnings: ["reranker not installed"]`.

**The jina-reranker-v2 license is CC-BY-NC-4.0: non-commercial use only.** Therefore the model is not included in the `zam-models` package and is downloaded only with explicit consent:

```
zam-server models fetch --device cpu --reranker --accept-nc-license
```

Without the flag the command exits with an explanation and downloads nothing. For commercial use on CPU, set `ml.rerank_model_cpu = "bge-reranker-v2-m3"` (Apache-2.0) and download it (`zam-server models fetch --id bge-reranker-v2-m3`). On CPU it is noticeably slower (about 8 s for 20 candidates versus 1.3–1.5 s for jina on 12 cores; on an RTX 3090 GPU — 0.08 s).

jina is a dynamic int8 model: "query — passage" pairs are scored one at a time (in a batch the scores would depend on neighboring items), in parallel across `ml.rerank_sessions` sessions (default 0 — auto: up to 2, the `ml.index_threads` cores are shared between them). Each session holds its own copy of the weights, about 0.3 GB: more sessions means faster and more memory (1 — 1.9 s, 2 — 1.4 s, 4 — 1.15 s for 20 candidates on 12 cores). After a server update, repeat `zam-server models fetch --device cpu --reranker --accept-nc-license`: the command rewrites `model.toml` of the model (the `dynamic_quant` flag), the weights are not re-downloaded. An outdated descriptor is visible in `zam-server models status` ("model.toml is outdated … `models fetch` is required") and in the server journal (WARN when loading the model).

## Windows

1. Extract the `zam-server-<version>-windows-x64-cpu.zip` archive (or `-gpu.zip`), for example to
   `C:\ZeroAIMemory`.
2. `zam-server.exe` and `zam.exe` are built with a static CRT, and the MSVC runtime libraries required by ONNX Runtime (`msvcp140*.dll`, `vcruntime140*.dll`) and Qdrant (`vcruntime140.dll` next to `qdrant.exe`) are included app-local: a separate VC++ Redistributable installation is not needed.
3. Create `config.toml` and run `zam-server.exe serve --config config.toml`.
4. To run in the background, register a Windows service — from PowerShell or cmd **as administrator** (without rights — an error and exit code 3):

   ```
   C:\ZeroAIMemory\zam-server.exe service install --config C:\ZeroAIMemory\config.toml
   C:\ZeroAIMemory\zam-server.exe service start
   C:\ZeroAIMemory\zam-server.exe service status
   ```

   The `zam-server` service (`--name` — a different name): autostart, LocalSystem account, `binPath = "<exe>" service run --config <absolute-path>`, recovery — restart after 10 s, three times. Without `--config`, `config.toml` next to `zam-server.exe` is used. A relative `data_dir` is resolved from the `zam-server.exe` directory. `service install --print` shows the parameters without registering anything. The service has no console: the journal goes to `<data_dir>\logs\zam-server.log.*`, an error before the journal (the config cannot be read) goes to `zam-server-service-error.log`, and the first administrator token goes to `<data_dir>/first-admin-token.txt` (read and delete the file). The administrator password for the service is only `[admin] password_hash` in the config (`ZAM_ADMIN_PASSWORD` from your console is invisible to the service). `service stop` waits for the server's normal exit, `service uninstall` stops and removes the service. `zam-server service run` is not called manually (from the console — an error and exit code 2). A run longer than the start limit (`[update] start_timeout_s` + 60 s, no less than 1800 s) or a stop longer than the stop timeout (below) is treated as a hang: the server writes ERROR, marks the service as stopped with an error, and exits —
   Windows restarts the service. The `ZAM_*` variables from your console are invisible to the service (`install` warns about them): everything needed goes in the config.

   The service is updated by a button in the WebUI ("Administration → Update", since 0.0.33-m8.9): the server starts the update helper itself, nothing needs to be installed for this (see "Update").

   **Directory permissions.** Before registering the service, `service install` makes everything the service trusts read-only (owner — BUILTIN\Administrators, inheritance from the parent disabled):

   | Object | Permissions |
   |---|---|
   | installation directory (the `zam-server.exe` directory) | SYSTEM and administrators — full access, "Users" — read and execute |
   | `--config` | SYSTEM and administrators only (that is where `password_hash`, `[qdrant] api_key`, `[update] api_url` are) |
   | data directory | SYSTEM and administrators only |
   | `[ml] models_dir` / `[backup] dir` outside the data directory | as the installation directory / as the data directory |
   | the `[vault] master_key_file` directory outside the data | is not changed (check only). Key file: owner — your account (the one that ran `service install`) — is changed to administrators, another foreign owner — the error "the owner of key file <name> — check whether the key has been replaced; …", the file is not changed. If written or read by others — "owner, SYSTEM, administrators". A file via a link (itself a symlink or a junction in its path) or with other names (hard link) — a warning, permissions are not changed. |

   Inside directories: the foreign owner is changed to Administrators, explicit entries for other accounts are removed (inherited ones remain). `master.key` and `<data_dir>\update\bin` keep their protected permissions unchanged, and the data directory inside the installation directory receives its own permissions. Before making changes, run the checks: a link (junction, symlink) in the tree or a hard link to a file outside it — refuse with a list, nothing is changed (hard links between generations of copies inside the data directory are allowed). Installation in a user profile (`C:\Users\<name>\…`), a parent directory that non-administrators can rename (for example, a drive with "Modify" permission for "Authenticated Users"), a volume without stored permissions (FAT, exFAT, network resource) — warning: the installation continues, but the update button in WebUI will be unavailable with a reason (the line "the update button will be unavailable: …" — under the same conditions the service checks). `service install` does not change parent directories, so it states what to do about the parent: "parent directory <path> is writable by <account>: remove write permission from <account> on <path> or move the installation/data to a directory that is closed to users". A directory
   that `service install` creates at the data path (for example `C:\ZeroAIMemory` for `data_dir = C:\ZeroAIMemory\data`) inherits the permissions of the drive root, where "Authenticated Users" get "Modify" on new directories — there is a warning about this in advance (and in `--print`), and after the changes the created directories are checked. Create such a directory in advance with closed permissions or choose `C:\ProgramData\ZeroAIMemory` (the permissions of the drive root itself do not need to be changed). For each object, "was → became" (SDDL) is printed — immediately, before service registration, and at the end — "permissions closed: …". `service install` does not skip already closed directories. `service install --print` — a permissions plan without changes.

   Recommended layout: installation — `C:\Program Files\ZeroAIMemory`, data — `C:\ProgramData\ZeroAIMemory` (`data_dir` in `config.toml`). From a user profile, updating by button is unavailable until you move it.

   After `service install`, the data directory is accessible only to SYSTEM and Administrators: run `zam-server doctor`, `zam-server backup`, and `config.toml` editing in PowerShell **as administrator**. Do not click the Explorer "Continue" button ("You don't have permission to access this folder"): it adds your account as an explicit entry and opens the directory again. If the directory was previously open to users, compare the installation files with `SHA256SUMS` of the release or reinstall from the archive.

   While permissions are not closed (the installation directory, `zam-server.exe`, data, or configuration is writable by anyone other than SYSTEM, Administrators, and TrustedInstaller), the service writes one WARN line at startup, WebUI shows the update without a button with the `service install` command, and the update helper refuses: "update helper not started: <object> is writable by
   <account> — do …". If a parent directory is open, instead of the command there is text about the parent
   (what to remove or where to move it). The check — `zam-server doctor` in an administrator console, `acl:*` lines (section "Server check: doctor").

   **Check permissions on your own installation** (administrator console, paths — your own):

   1. Before: `icacls "C:\Program Files\ZeroAIMemory" /T > acl-before.txt` and the same for the data
      directory. `zam-server.exe service install --config <config.toml> --print` — the plan.
   2. `zam-server.exe service install --config <config.toml>`. Then `icacls … /T > acl-after.txt` and compare: the roots have no `(I)`, the entries — SYSTEM and Administrators `(F)`, and
      the installation also has `BUILTIN\Users:(OI)(CI)(RX)`. The owner (`(Get-Acl <path>).Owner`) is
      `BUILTIN\Administrators`. `master.key` and `update\bin` — as in `acl-before.txt`.
   3. As a regular user (PowerShell without elevation): `New-Item "C:\Program Files\ZeroAIMemory\x.txt"`, `Get-Content <config.toml>`, `Get-ChildItem <data_dir>` —
      "Access denied".
   4. Back in the administrator console: `zam-server doctor --config <config.toml>` — `ok acl:*` lines, 0 errors. `zam-server backup --config <config.toml>` — the copy is created.
      `service stop`, `service start` — in WebUI "Administration → Update" the button is available.

   The service runs under LocalSystem: if `master.key` was created by a run from step 3 under your user, `service install` makes Administrators the owner of the file (the file permissions are not changed). Until then, the server warns at every startup that the key is readable by your user (see "Vault: secrets and master key").

   An alternative is NSSM or Task Scheduler. If the NSSM service runs under a different account (LocalSystem by default), the same note about `master.key` applies.

Stop: press Ctrl+C in the server window; the server also recognizes Ctrl+Break; for the service use `service stop` or the "Services" snap-in. All paths lead to the same normal shutdown: immediately after a write it waits for Qdrant journal confirmation for up to 14 s (`[qdrant] shutdown_flush_wait_ms`): a shutdown after a write usually takes 10–20 s, and in the worst case (an unfinished inference batch on CPU) up to 94 s. The stop timeout is `max(90, ceil(shutdown_flush_wait_ms / 1000) + 80)` s: 80 s of margin (inference batch, re-encoding, Qdrant SIGTERM) plus waiting for the Qdrant WAL; with the default `shutdown_flush_wait_ms = 14000` it is 94 s, and with the maximum 60000 it is 140 s. `service install` sets it as the `Preshutdown` service timeout (shutdown on Windows shutdown); during shutdown the service reports `StopPending` s to the SCM, increasing by `checkpoint` every 2 s. After changing `shutdown_flush_wait_ms`, run `service install` again (with the same `--name` and `--config` as during installation) — otherwise the server will warn at startup under the service that the timeout is too small. By default NSSM sends Ctrl+C and waits only 1.5 s, then kills the process — for `zam-server` set a larger value: `nssm set <service-name> AppStopMethodConsole 94000` (with 60000 it is `140000`). A hard process kill lengthens the next start (see "Known
limitations").

## Linux

1. Extract the `zam-server-<version>-linux-x64-cpu.tar.gz` (or `-gpu.tar.gz`) archive into `/opt/zeroaimemory` (an extra top-level directory in the archive is discarded):

   ```
   sudo install -d /opt/zeroaimemory
   sudo tar -xzf zam-server-<version>-linux-x64-cpu.tar.gz --strip-components=1 -C /opt/zeroaimemory
   ```

   Executables: `/opt/zeroaimemory/zam-server`, `/opt/zeroaimemory/zam`, `/opt/zeroaimemory/qdrant/<version>/qdrant`.
2. Create the user and directories:

   ```
   sudo useradd --system --home /var/lib/zeroaimemory --shell /usr/sbin/nologin zam
   sudo install -d -o zam -g zam /var/lib/zeroaimemory
   sudo install -d /etc/zeroaimemory
   sudo cp /opt/zeroaimemory/config.example.toml /etc/zeroaimemory/config.toml
   ```

   In `config.toml`, specify `data_dir = "/var/lib/zeroaimemory"` and `[admin] password_hash` (hash: `/opt/zeroaimemory/zam-server hash-password`, the password is entered when prompted).

   Permissions expected by the button-based update (see the "Update" section): the data directory must be owned by the service user and group, not root; `/opt/zeroaimemory`, `/etc/zeroaimemory`, `config.toml` and the directories above them must be owned by root, with no write permission for the group or others. The commands above create everything exactly this way.
3. Install the systemd unit and start the service:

   ```
   sudo /opt/zeroaimemory/zam-server service install --config /etc/zeroaimemory/config.toml
   sudo systemctl start zam-server          # or run sudo /opt/zeroaimemory/zam-server service start
   sudo journalctl -u zam-server -n 50      # path to the first token file
   sudo cat /var/lib/zeroaimemory/first-admin-token.txt && sudo rm /var/lib/zeroaimemory/first-admin-token.txt
   ```

   `service install` writes `/etc/systemd/system/zam-server.service` from the `systemd/zam-server.service` template in the package (`--name` — a different name, `--user` — the service user, `zam` by default; it must exist) and runs `systemctl daemon-reload` and `enable`; without root it returns an error and exit code 3. From the configuration it substitutes `ExecStart` (`zam-server serve --config …`), `WorkingDirectory` (the `zam-server` directory), `ReadWritePaths` (`data_dir`; the `[vault] master_key_file` directory and `[backup] dir`, if they are outside `data_dir`, are added with `-`: systemd skips a nonexistent path; if any of the paths lies in `/home`, `/root` or `/run/user` — `ProtectHome=read-only`) and `TimeoutStopSec` — `max(90, ceil(shutdown_flush_wait_ms / 1000) + 80)` s (94 s with the defaults): an unfinished inference batch (up to 60 s), re-encoding (up to 10 s), Qdrant SIGTERM (up to 10 s), and waiting for the Qdrant WAL `shutdown_flush_wait_ms = 14000` (14 s); usually after a write it is 10–20 s. To stop, use `SIGTERM` (`KillSignal=SIGTERM`; the server also recognizes SIGINT). After changing `shutdown_flush_wait_ms`, run `service install` again (with the same `--name`, `--user` and `--config` as during installation): at startup under systemd the server checks `TimeoutStopUSec`
   of the unit and writes WARN if it is insufficient.

   In addition to the service unit, `service install` writes four update helper units (`systemd/zam-server-update*` templates from the package; details in "Update" and "Helper units on Linux"): `zam-server-update.path` watches the `<data_dir>/update/request.json` request file, `zam-server-update.service` is the root helper (`zam-server update apply … --request`), started by the path unit; `zam-server-update-recover.service` and `zam-server-update-rescue.service` complete an interrupted update. With `--name <name>` the units are named `<name>-update.path`, `<name>-update.service`, `<name>-update-recover.service` and `<name>-update-rescue.service`. The path unit is enabled and started immediately — this is how the "Update" button in the WebUI works (see "Update"); `-recover` is enabled for the service (`RequiredBy=zam-server.service`). A unit with no changes is not rewritten; if nothing has changed and systemd does not hold outdated units (`NeedDaemonReload`: the previous `install` was interrupted before a reload) — `daemon-reload` is not run ("units unchanged — daemon-reload not needed").

   `service install --print` prints all five units without writing anything, each under a `# --- <unit-path> ---` line; root and an existing user are not required for this. `service start|stop|status` are `systemctl` wrappers (its exit code is used). `service uninstall`: `systemctl disable --now` the path unit; if an update is in progress — it stops the helper and waits for its result ("server update in progress — waiting for its result, up to N min": on signal the helper rolls back the task within its own `TimeoutStopSec`; the helper state cannot be determined — error, exit code 1, the helper is not stopped, the units are not removed, the path unit is already disabled); if `-rescue` or `-recover` finalization is in progress — it waits for its result without interrupting ("update finalization in progress — waiting for its result, up to N min"; if it does not wait long enough or the finalization state cannot be determined — error, exit code 1, the units are not removed: the path unit is already disabled, the helper is stopped); then `disable --now` of the path unit again (helper rollback and finalization restore the previous units and enable it again), `disable` `-recover`, `disable --now` of the service, removal of all five units, and `daemon-reload`.

   Manually: `sudo cp /opt/zeroaimemory/systemd/zam-server.service /etc/systemd/system/`, then
   `sudo systemctl daemon-reload && sudo systemctl enable --now zam-server`; `ReadWritePaths`
   must match `data_dir`, with `shutdown_flush_wait_ms = 60000` — `TimeoutStopSec=140`. Assistant units are likewise taken from `systemd/zam-server-update*` (what to fix — "Update", "Assistant units on Linux").
4. `zam-server` is built for `x86_64-unknown-linux-gnu` on Ubuntu 22.04 (glibc 2.35 and later), `zam` is static (musl).

## Behind a reverse proxy (Traefik)

The server can be published over HTTPS under a path prefix, for example `https://example.com/memory`.

1. In the `config.toml` server:

   ```
   [server]
   bind = "0.0.0.0:7700"
   public_url = "https://example.com/memory"
   base_path = "/memory"                 # prefix with no trailing slash
   trusted_proxies = ["172.18.0.2"]      # Traefik address or subnet as seen by the server
   ```

   `X-Forwarded-For` and `X-Forwarded-Proto` are accepted only from addresses in `trusted_proxies`: they are used to determine the client IP (limits and audit) and HTTPS. If the last `X-Forwarded-Proto` from a trusted proxy equals `https`, the WebUI session cookie gets the `Secure` attribute. Without `trusted_proxies` all clients behind the proxy appear as a single IP (the server warns about this once in the journal), and the cookie stays without `Secure`.
2. Traefik passes the path through as is: the prefix is **not** stripped (`StripPrefix` is not needed), the server itself serves routes under `base_path`. Example Docker labels:

   ```
   labels:
     - traefik.enable=true
     - traefik.http.routers.zam.rule=Host(`example.com`) && PathPrefix(`/memory`)
     - traefik.http.routers.zam.entrypoints=websecure
     - traefik.http.routers.zam.tls=true
     - traefik.http.services.zam.loadbalancer.server.port=7700
   ```

   The same route in the file provider (`dynamic.yml`):

   ```
   http:
     routers:
       zam:
         rule: "Host(`example.com`) && PathPrefix(`/memory`)"
         entryPoints: [websecure]
         tls: {}
         service: zam
     services:
       zam:
         loadBalancer:
           servers:
             - url: "http://10.0.0.5:7700"
   ```

   Traefik adds `X-Forwarded-For` and `X-Forwarded-Proto` by default.
3. Clients specify the full address with the prefix: `ZeroAIMemoryUrl=https://example.com/memory`.
4. Stopped server behind a proxy. Agent hooks and `zam` detect "server is restarting" by a connection failure or a 502–504 response: they retry the request, and hooks mark it unavailable after a prolonged failure. They treat a 404 response as a server response. The Docker provider removes the stopped container from the configuration along with the route, and while it is stopped Traefik returns 404. To make it return 503:
   - the `traefik.docker.allownonrunning=true` container label of the server (Traefik 3.6 and later) —
     the route remains for the stopped container as well, the response is 503,
   - `providers.docker.allowEmptyServices=true` in the Traefik static configuration — the route
     remains for the container without ready servers (the `HEALTHCHECK` check has not yet passed or is
     failing), the response is 503.

   The file provider does not remove the route: a stopped process returns 502. The server in a container runs as an ordinary process, not as a systemd or Windows service. Therefore it has no "Update" button (see "Update → Where the button is available"). Update means replacing the image and recreating the container entirely, after first taking a copy of the data directory (see "Update → Manually").
5. Long requests. The server prepares some responses for minutes and sends nothing before the response: preprocessing help (`/recall` with `deep`) — up to 300 s, document preview and import — up to 600 s per file (`[docs] timeout_ms`, `zam docs import` waits up to "files × 10 min + 1 min"), model connection check — up to 600 s. The proxy timeout must be at least 660 s, otherwise the proxy will cut the request off before the server:
   - Traefik does not limit the response wait time by default (`writeTimeout` of the entry point is 0 s).
     The `readTimeout` of the entry point (60 s in Traefik 3) limits reading the entire request with its body:
     it will cut off uploads of large files over a slow network — raise it
     (`entryPoints.websecure.transport.respondingTimeouts.readTimeout`);
   - nginx waits 60 s for a response by default — in the `location` server:

     ```
     proxy_read_timeout 660s;
     proxy_send_timeout 660s;
     ```

     Importing several heavy documents at once takes longer than 660 s — raise the timeout for it
     to "files × 600 s + 60 s".

## Server check: doctor (since 0.0.17-m7.4)

```bash
zam-server doctor [--full] [--fix] [--json] [--config <file>] [--data-dir <directory>]
```

**Modes.** Without `--fix` the command only reads: databases are opened without migrations and without writes, and the catalog lock is not taken — it can be run while the server is running (a database the server opened in the middle of the check is checked again, so there is no false error). `--full` — a full check of the databases (`integrity_check` instead of `quick_check`) and SHA-256 of the embedding model files: on large databases and gigabyte-sized models this takes minutes. `--fix` works only on a stopped server (otherwise "data catalog in use: zam-server is running — stop the server", exit code 1).

**Checks** — `ok | info | warn | error <code>: <text>` lines:

- `data_dir` — catalog, lock (server running — `info` with the pid as reported by the OS), signs of an unfinished recovery or rollback — `error` with the command to repeat (`restore` or `rollback`), signs of a copy (in progress — `info`, abandoned — `warn`), leftovers
  `.restore-staging` — `warn`.
- install permissions — only for the service installed by `service install` for this `zam-server` (otherwise a single `info` line "not a service — skipped"). Windows: `acl:install` (catalog,
  `zam-server.exe`, `*.dll`, `qdrant\`), `acl:config`, `acl:data`, `acl:models`, `acl:backups`
  (outside the data catalog), `acl:key`, write access not only for SYSTEM, administrators and TrustedInstaller, or a foreign owner — `error` (for ancestor directories of the key outside the data — `warn`), read access to configuration, data, copies or the key by others — `warn`, the object itself, its inherited entries and ancestor directories up to the volume root are checked, with `--full` — the whole tree as well (links, hard links going out, foreign owners and entries), a root that is a link (junction, symlink) — `error` "… specify the real directory (service install does not resolve links)", a key file behind a link — `error` "key file behind a link — move it to a regular directory that is closed to users", a foreign owner of the key file (not your account) — `error` "owner of the key file <name> — check whether the key has been replaced, …". An error in the objects themselves that `service install` fixes is a `info` line with its command, an ancestor gets its own line "ancestor directory
  <path> is writable …: remove write access … or move …" (its `service install`
  does not change that). Without `--config` — the service configuration from its command line: the settings (`data_dir` and others) are read from there too, and relative paths are resolved from the install directory, as for the service. Run it in an elevated console: without elevation the permissions of closed directories cannot be read — such objects are collected into a single `info` line with this request, and the configuration after `service install` (closed by service permissions) cannot be read at all without elevation — `doctor` exits with code 2: "error: configuration not read: …" and the line "configuration is closed by service permissions — run zam-server doctor as administrator …". Linux (`sudo zam-server doctor`, without root — `info`): `perm:install` and `perm:config` — the install directory, `zam-server` and the configuration belong to root and are closed for write to the group and others along with the directories on the path, `perm:data` — the data catalog is not root and belongs to the service user, the update helper checks the same things.
- `disk` — free space on the volume of the data catalog: less than 512 MiB — `error`, less than 2 GiB — `warn`.
- `db:system`, `db:<user>` — opening, `quick_check`, schema version (older than the program — `info` "will be updated at startup", newer — `error`), migration checksums (changed — `error`, database older than 0.0.17 — `info`), comparison of the schema with the reference (differences — `error`, the first five), FTS5 (`error`), `-wal`/`-shm` without a database — `warn`, copies `bak-v*` — `info`.
- `vault_key` — master key against the Vault keys: the key is missing or does not match — `error`.
- `qdrant` — mode, for a managed one the binary and the `.zam-reindex` mark (`info`), databases excluded from vector rebuilding — `warn`.
- `models` — embedding model (as in `models status`): missing — `warn`, search without vectors.
- `blobs:<user>` — attachment rows without a file — `error` (the file is in `.gc/` — "will be restored by --fix"), how much the garbage collector will delete and what lies in `.incoming` — `info`.
- `links:<user>` — explicit and system links of live entries to a deleted or nonexistent target — `warn` (count and the first five), unresolved wikilinks — `info`.
- `backup` — the latest copy against the `no_recent_backup` condition (`backup.warn_days`) — `warn`.
- `check:<user>` — the last nightly memory check run: an open regression — `warn` with the verdict, with `works.check = "nightly"` and active probes there is no completed run for two days
  — `warn`.

`--json` — `{checks: [{code, level, text, data}], errors, warnings}` (in `data` — details: paths, lists of differences, versions). The last line of the text — `итого: ошибок N, предупреждений M (T мс)`.

**`--fix`** only performs safe repairs. It removes leftover `.restore-staging` files, abandoned backup markers (the process has exited and the time limit has elapsed) and `.incoming/*.part` files older than a day. It rebuilds FTS5 (`rebuild`) for tables that failed the check, restores files from `.gc/` to their rows and runs garbage collection (see “Attachments and garbage collection”, audit `blobs.gc` with `by: "doctor"`). Garbage collection and `.gc/` processing only run on databases that pass all checks, including the program version, checksums, schema and `quick_check`. `--fix` leaves the schema, migration checksums and damaged databases unchanged. The check lists `zam-server restore` (backup) or `zam-server rollback --to v<N>` (pre-migration backups). The `fix:…` lines at the end summarize the repairs. Subsequent checks show the repaired state.

**Exit codes:** 0 — no errors (warnings are acceptable), 1 — there are `error` (or `--fix` when the server is running), 2 — configuration not read. Convenient to run before and after an update:

```bash
zam-server doctor && echo "можно обновлять"
```

## Known limitations (0.0.20-m7.7)

- WebUI refinements and internal work (0.0.20-m7.7): when a dictionary term named in a query is a homonym of the query's actual meaning (for example, git "hooks" when the term concerns agent hooks), the search ranks it first and the correct answer comes as the second card — to disable this, use `[search] terms_first = false`. "Entry is correct" clears only the current suspicion: if the entry file changes, it can again become a candidate for "outdated"; the server does not see file edits made between the confirmation and the next hooks message. "Explain" via the model waits while the same user's nightly model batch is running ("Explaining…" and "Cancel" are shown); a model response that does not match the schema is not fixed by a second request — click "Explain" again; cancelled and failed explanations also count toward `[works] explain_daily`. After a server restart, the "Run now" result for a model shows "run result unknown." Participant mode changed while a page is open is recognized by its WebUI on the next open (until then the entry shows "Insufficient permissions"); short role labels in the tree still read "participant ro/rw"; the participants table scrolls horizontally on phones. The "Project" filter in "Suggestions" applies to the 200 suggestions loaded in the tab. A word that lacks a line is moved to any
  location (including in the label of a too-narrow row's button); the PDF viewer toolbar on phones is a single line with horizontal scrolling.

- Clients and integrations (0.0.19-m7.6): the native Anthropic protocol was verified only against a test stub server — there is no live check with a provider key (once a key appears, use "Check connection"). The "Model connection" window warns "address without `/v1`" for any OpenAI-compatible provider, while for DeepSeek a `https://api.deepseek.com` database without `/v1` is correct (see the "Connected model" table) — you can ignore this warning. Cursor and VS Code (Copilot) run Claude Code hooks from `.claude/settings.json` with their own input: in a project connected for Claude Code, hints, session accounting, and snapshots are not guaranteed for their invocations (the hooks do not block the agent's work); identifying the agent from the hook input is the next stage of M8, "Other agents" (in Cursor, reading Claude hooks is disabled under Settings → Agents → Third-Party Imports). A live session on another computer that stays silent for more than 10 minutes without `SessionEnd` still appears disconnected — its snapshot is visible to a parallel session (display only; for a session on the same computer, since 0.0.35-m8.10 it is reported by the process of its agent if that process is found among the hook's ancestors and it is the agent's latest session); there is no snapshot history. The Codex 0.174.0 journal has been verified against a live instance; for other Codex matters, see "Agent connection check."
  In "Server settings" for internal work, the "configuration file" source also applies to values coming from the `ZAM_WORKS__*` environment; "Night start" in a browser with an English locale uses AM/PM. The code map still covers 5 of 10 key types in the first 15 (the goal is 6).

- Search and hints quality (0.0.18-m7.5): grids with a rule recorded before the run did not pass TS-1 ranking, hint silence without a model, and error wording — defaults are unchanged (`search.fts_stop_words = true`, `search.max_per_node = 3`, `recall.prompt_fts_coverage` and `recall.post_tool_diag_words` keys are absent), TS-1 coverage is still below the M6 target (CHANGELOG `[0.0.18-m7.5]`, "Known limitations"). Code map: 5 of 10 key types appear in the top 15 among all symbols (target is 6), 3 in the top 15 of the JSON map. After rolling back to 0.0.17 and updating again, the 0.0.17 ranks remain until the map changes. Cleanup: up to 20 candidates per night, near-duplicate entries only when an embedding model is on the server, no noise during the first 30 days after 0.0.16. There is no deletion or moving of an entry from a solution into Knowledge. Cold first `pre-tool` on HDD (`zam` run from disk) may exceed the hook budget. On Windows the hook deadline is exceeded by up to 15.6 ms when the server does not respond in time. `reject_secrets` does not purge a secret from old revisions. The release has no live acceptance — the administrator checks the number of cleanup candidates after the first night (`zam work status`, "Suggestions").

- Server administration (0.0.17-m7.4): migration checksums for databases updated to 0.0.17 are accepted as-is on first open — a migration edited before 0.0.17 is detected only by comparing the schema against the reference (`doctor`, `rollback`). A modified released migration causes an open refusal, not a warning. `zam-server rollback` exists only in 0.0.17 and later packages (releases before 0.0.17 — "How to supply a copy"), `system.db` only with `--system`, a database without a `bak-v<N>` copy is refused. `doctor --fix` works only on a stopped server and only performs safe operations, it does not modify the schema or checksums. There are no checks in WebUI or REST. The garbage collector calculates age by file time: copying the data directory without preserving timestamps delays deletion. Blobs in the trash (no permanent deletion) and `blob_extract` and `previews/` orphans are not cleaned up. An agent can also enter a manual probe (`rw` token), but only a human can remove one. Of the `/mcp` edits, only `limits.big_body_permits` was included. The release has no live acceptance — `doctor` during deployment.

- Internal workings (0.0.16-m7.3): a connected model is an OpenAI-compatible Chat Completions or (since 0.0.19-m7.6) native Anthropic Messages, both without streaming and tools. Provider specifics are documented manually in `body_extra` (the "Connected model" table). Release 0.0.19 has no live verification of the native Anthropic protocol with a provider key — only a stub in tests. Through an environment proxy (only outside LAN), the proxy resolves the provider name — there is no binding of connections to verified addresses there. SOCKS proxies are not supported. There are no custom root certificates — a model in LAN over `https` with a self-signed certificate cannot be connected (`http` in LAN is possible). A night during which the server was off is not caught up (there is "Run now"). An entry whose response was interrupted waits for the next night. The knowledge model does not change: candidates in Rules and cleanup suggestions (since 0.0.18-m7.5) wait for a human. There is no "model" mode for idea parsing.

- Nightly check (0.0.16-m7.3): during the first five nights after an update, after a model or device change, and after "Accept as normal" — database accumulation, metric regression is not caught. Thresholds are pending calibration after 14 nightly runs. The "after update" digest line names only the version — what has worsened is visible in `zam check report` and on the "Memory check" page (since 0.0.17-m7.4 — with trend, probe entry and removal, and an administrator block). Probes cover only entries not touched by a participant in a shared solution, not attachments or the code map. "Open" is a lower bound, during the first 30 days after an update the "Noisy" filter is incomplete.

- WebUI forms and cards (0.0.16-m7.3): the form window with the on-screen keyboard and the "Back" gesture on a live phone and tablet is verified by live acceptance (tests emulate a phone in Edge). Navigating away by address with unsaved data prompts the browser's system dialog. With two forms containing typed input, the question concerns only the top one, and consent loses the typed input in both. On a 409 conflict the typed input remains, but the person resolves a single-field discrepancy themselves. On a phone the form window holds a history entry while open. On a tablet and desktop "Back" changes the address as before.

- WebUI on phones and tablets (0.0.15-m7.2): verified by emulating a phone and a tablet in Edge (Chromium with touch input). Live Safari on iOS and Chrome on Android have not been checked yet. The 44 px touch targets and 16 px field font apply only when the primary pointer is touch. A laptop with a touchscreen and a mouse keeps the previous sizes. Vault entries are created and edited in WebUI starting with 0.0.19-m7.6 (before that, values were placed by `zam vault set` and agents). There is no hybrid editor mode. In a narrow window, the editor switches between "Text | Preview".

- Unsaved text in journals (0.0.15-m7.2): the status form, the new task form, and the next step form on the task board do not prompt when you leave via a link, Ctrl+K, or "back" (a prompt does appear for "Edit", for closing the panel, and for "← Tasks"). The Insights, "Dictionary", and "Ideas" forms close without carrying over typed text if the entry was changed elsewhere in the meantime (409). Cancelling the departure restores the address and the history entry. In browsers without the Navigation API (older than Chromium 102, Firefox 147, Safari 26.2), a cancelled history navigation in a tab opened before the update may roll back to the wrong place in a tab from the previous version. Open WebUI in a new tab instead. If a heavily loaded browser records a rollback longer than 1 s, one history entry becomes a copy of the current one ("back" once does nothing; closing the panel with Esc fixes it).

- Journals and the board (0.0.15-m7.2): the `ro` WebUI participant does not see write actions (starting with 0.0.20-m7.7). The server checks permissions and denies with the text "Insufficient permissions: …". Navigating to a Changelog entry (from search or via a link) before 0.0.17-m7.4 reloaded the feed and reset the view and scope filters. Journal counts update after a write from WebUI. An agent's write appears in the count the next time the space is expanded, the journal is opened, or the tab is refocused (no more than once every 30 s). The "Tasks" number in the tree counts subtasks too, while the board columns and tabs count only the top level (starting with 0.0.16-m7.3, a line above the board and "+K steps" on the columns show the difference, see "WebUI: notes"). A subtask is a task in the same space only. The "no updates for a long time" threshold is 12 h, with no configuration key. The agent sees the progress of a parent task only in `zam task show` and JSON, not in the digest or hints.

- Backups, audit, import, reports, and graph (0.0.15-m7.2): you cannot download or restore a backup from WebUI (see "Backups from WebUI"). With `[backup] schedule = "off"`, backups from WebUI accumulate, so delete the extras yourself. Starting with 0.0.17-m7.4, the "Audit" filters run on the server (previously they ran on the loaded data). The import result from WebUI is visible while the window is open. On the report page, previews are generated only for PNG files larger than 512 KB. Heavy JPEG and WebP files (photos from a phone) load in full, and Ctrl+P without "PDF / print" prints the on-screen page with previews up to 1024 px. The link graph covers only the open note or entry (1–2 steps, up to 60 nodes). On a node with about fifty neighbours, the "By size" labels are small. Increase them with "+" or a pinch gesture.

- Secrets in agent output (0.0.14-m7.1): a token-based query returns labels that resemble secrets instead of values — `‹secret›` — and in the edit text (L2 note, journal entry fields) — `‹secret-T-N›`; a human sees the source in the WebUI, and the agent obtains the key from Vault. A label is valid only for the object it was read from (from any of its revisions: a second consecutive edit of the same kind of value preserves it), and only until a server update: if it is moved to another note, read before an update, or rewritten, it is written as a literal (warning `secret_mark_kept`), and the value in the current revision is lost — it remains in the history; the view of an old revision (`?rev=N`, history) carries no labels. After a server update, the agent must re-read the text before editing. Labels of previous revisions are restored for no more than 8 revisions closest to the current one (and no more than 4 × `limits.note_max_bytes` of their text) — beyond that, a literal; a value not from the base revision arrives with warning `secret_mark_from_rev`: if the secret has changed since then (key rotation), verify the edit in the WebUI. An edit that unmasks a value returns 422 `secret_context_changed`; this refusal lets a deliberate agent with a token learn properties of the value (entropy, prefix), but
  not the value itself — and only for objects it can already read (a foreign entry returns 404, same as for reading): this is protection against an agent error, not against a hostile agent. Replacing text with labels from the CLI requires the revision of the entry being replaced: `zam insight supersede <id> --rev <rev>`, `zam log insight --supersedes <id> --supersedes-rev <rev>` (without it — 428). Command-line flags (`mysql -pX`, `curl -u user:pass`) are masked only inside Markdown code — not in prose or in a block indented by four spaces; tables (`| Пароль | X |`) are not parsed. Token-based export (`zam export`) masks texts (`zam export` writes a line about this to stderr), but not attachment blobs; a full copy with secrets is an export from the WebUI or `zam-server backup`; `zam read` → `zam write` transfers labels, not values. An address `range` issued before a server update that changed scanner rules may point to shifted bytes — re-read with `focus`.

- Hints for command errors (0.0.14-m7.1): exit code 1 without stderr is not an error only for simple commands (`grep`, `rg`, `diff`, `cmp`, `test`, `[`, `git diff --quiet|--exit-code` without `|`, `;`, `&&`, substitutions); frequent words (`[recall] post_tool_coverage.common_pct`, 10 % by default) are counted over the active insights of the solution and Knowledge, and on a small or heterogeneous memory an unrelated trap with listing words may still arrive. The key `common_pct` is unknown to server 0.0.13-m6.6 and it will not start with it — include it only if you change the value.

- Qdrant on Windows (0.0.14-m7.1): collection deletion during reindex is retried up to 5 times only when renaming the directory fails; the server does not remove a partially deleted collection on its own — reindex ends with an error and advice (`zam-server qdrant reset --yes` for managed Qdrant), see "Index state and reindex".

- Explicit package timeout (idea breakdown since 0.0.12-m6.5, the rest since 0.0.13-m6.6): an explicit call `/recall` — MCP `memory_recall` (any event), `brief`, `recovery`, and `idea_review` from REST, and `zam` (`zam idea queue`) without the `code_map` field — waits up to 30 000 ms by default (`max(recall.max_timeout_ms, recall.timeout_ms)`); hooks (`session_start`, `prompt`, `post_tool`, and the subagent package from hook `subagent-start`) send the timeout themselves in the `timeout_ms` field (the remainder of their budget), without the field — `recall.timeout_ms` (2000). On a server without a GPU, package search and embedding of similar breakdown entries may not fit in time, and the package arrives partial (`warnings: ["recall timeout"]`, for breakdown — "Similar: not built") — then the agent finishes reading via search (`memory_search`), and the administrator can raise `[recall] max_timeout_ms` (which is also the limit of the `timeout_ms` field). CPU measurement (2 cores, `bge-m3-int8`): a breakdown package with 5 ideas without background work — 48–71 ms, right after a bulk write the 2 s timeout expires (1–4 ideas out of 5 without similar ones). Similar entries are selected by search on words and meaning without a language model: whether an idea is already done or covered by a plan is decided by the agent through its own cross-check. Breakdown of general Knowledge ideas and "from agent" ideas (before "Accept as own") is not performed — they
  remain as in 0.0.10-m5.7.

- Glossary (0.0.13-m6.6). The `term_alias` warning and query hints skip aliases in code (`` `…` ``, ```` ``` ```` and `~~~` blocks) and inside identifiers (`zam-server`, `hooks.rs`, `ZAM_X`). Four spaces of indentation alone do not mark code. Abbreviations (`ZAM`, `MCP`) are case-sensitive. Other aliases ignore case. A capitalized word without backticks in prose, such as `Authorization: Digest` with the alias `digest`, still triggers `term_alias`. Wrap code in backticks. A hyphen or slash between Latin and Cyrillic letters is a word boundary. Thus MCP, API, ZAM and summary followed by a hyphen or slash and Cyrillic text match `MCP`, `API`, `ZAM` and `summary` respectively. Within a single script, the same separators form an identifier (`zam-code`, `summary/cache`, or a hyphenated word in Russian), so embedded aliases do not match. A term with an uppercase name such as MCP is not suggested for the lowercase query mcp. Add a lowercase alias (`mcp`) for case-insensitive matching.

- The v9 instruction block (0.0.24-m8.3) is 5 tokens shorter than v8 in bge-m3 ru and 3 in en (with the same substitution); in the worst case for v8 (long address, name and GUID) it is 500 ru and 497 en against a limit of 500, while v9 is about 495 and 494: the margin is small, so add new rules to the block only by moving text into the `zam guide` protocol.

- Connection without an address (0.0.13-m6.6): without the "Connect locally" checkbox (since 0.0.19-m7.6) the WebUI "Agent connection" page provides a block with a `ZeroAIMemoryUrl=` line — copy it manually into the committed `CLAUDE.md`, remove the line yourself, or connect `zam init --url-to home`. Token `zam` in 0.0.13-m6.6 stored one per machine (`~/.zeroaimemory/config.toml`), and the `zam init --token` of a second server replaced the first server's token; since 0.0.14-m7.1 each address has its own token (`[servers."<address>"]`, "Tokens of multiple servers"), and the workaround via `--url-to local` and `ZAM_TOKEN` for a second server on the same machine is no longer needed.

- Trial run: the trial-run journal notes (`docs/plans/2026-11-15-m6.5-dogfood-log.md`) were fixed in 0.0.13-m6.6, except search ranking (note 10: the needed note may fall outside the 800-token budget — the agent can raise `budget_tokens`, the tail line "did not fit within budget" hints at this) — M7. The package for a subagent (`memory_recall event=brief`) on a server without a GPU no longer breaks at the hook timeout (the "Explicit package timeout" item above). `zam` subagent reports are recognized by Claude Code markers (`[Subagent hand-back]`, `<agent-message`, `<task-notification>`); how they are passed to the Codex prompt hook has not been verified. The 403 texts for `/api/v1/auth/tokens`, `/auth/me`, `/auth/settings` on a token remain the previous "access denied" (M7).

- For building from sources (0.0.13-m6.6): the `zam-index` tests that write to Qdrant (`supervisor.rs`) are skipped with the line `SKIP …` when free space is less than 4096 MB (`ZAM_TEST_MIN_FREE_MB`) (they fail in CI and with `ZAM_REQUIRE_DISK=1`): on a nearly full disk Qdrant either does not confirm the WAL or fails («No space left on device»). Data from successful tests is deleted, leftovers from previous runs — `cargo xtask clean-test-tmp`. Take timing measurements for acceptance (`hook_budgets`, `acceptance_recall_p95_with_50_ideas`) only with `--ignored`, when the machine is idle. A full test run still writes several gigabytes to `target/` — keep at least 15 GB of free space on the disk.

- Token savings (0.0.11-m6): the stage goal is 30 % fewer tokens than 0.0.5-m4 on the agent question set. The result is `R` 0.888 [0.833–0.919], i.e. 11.2 % fewer: the goal was not met, and answer completeness within tolerance is not confirmed — an honest budget of 800 tokens sometimes cuts off the needed card (the agent may request a larger `budget_tokens` search). Focused reading works only on the agent's explicit request, and its savings do not count toward the goal (the owner's principle: "quality matters more than tokens"). Full-session consumption as of 0.0.9-m5.6 is `R` 1.087 (Claude Code) and 1.088 (Codex). Growth up to 15 % is acceptable (owner's decision): the startup digest now always carries the Rules rules and ideas. The Codex session snapshot is built from the journal, whose format was verified against the live Codex 0.174.0 journal. The snapshot section after an interrupted session in Codex, from the interruption to the display, has not been verified live (see "Session snapshot" below).

- Code map (0.0.11-m6): among the first 15 central symbols of this repository's map, 3 of the 10 key types are present against a target of 6. The owner accepted the result as is. The method for scoring symbol importance is under review in M7. The mini-map in the digest is disabled by default (`recall.digest_code_map_tokens = 0`). The digest contains only a pointer line to the map.

- Session snapshot (0.0.11-m6): only the compression summary, human queries, paths of changed files, and the first line of commands are captured. Agent responses, tool output, file contents, and subagent entries do not enter the snapshot. Flag values (`--password X`, `-pXXX`, `-u user:pass`, `Authorization:`) are masked by the client only in commands and only according to its own list. The server repeats the secret scanner, and the flag rules in it (since 0.0.14-m7.1) apply only inside Markdown code. A custom client that sends snapshots masks commands on its own. A password named in words is not recognized. The "Last known state" section arrives only after an interrupted session. A session on the same computer is alive as long as its agent process is running and it is that process's latest session. Otherwise (a different computer, or a previous session of the same process), it is alive as long as it or its subagent contacted the server no more than 10 minutes ago. Therefore, a session that has been silent longer without `SessionEnd` (the agent is waiting for the human, or the snapshot was taken manually via `zam session snapshot`) appears interrupted, and its snapshot can be retrieved by a parallel new session of the same solution. The Codex journal format was verified against a live Codex 0.174.0 journal (the previous format is based on documentation and source code). Transmission
  of `transcript_path` in hooks and the `SessionEnd` event in Codex is based on documentation and source code. If Codex does not transmit the journal, `zam session snapshot` remains. For an old server (without snapshots), the client sends a snapshot no more than 3 times per session and keeps it in a local queue.

- Memory migration (0.0.11-m6): in WebUI since 0.0.15-m7.2 — copies ("Administration → Copies", see "Copies from WebUI") and import (the "Import archive (.zip)…" item in the space menu next to "Export (.zip)", see "Migration to another machine" → "Single space"). `rollback --to` and `doctor` are available since 0.0.17-m7.4 (see below and "Server check: doctor"). The import result from WebUI is visible only while the import window is open. If you close it after the task starts, you cannot see the result (the import still runs to completion) — check logs and audit only. You cannot cancel a started task — you can only interrupt the archive upload before the task begins. `zam export` token does not export Human and reports (WebUI exports those), and `zam import` skips archive reports ("report import is only from WebUI session"). Reports are migrated via WebUI import (into the solution space) or a full `backup` copy → `restore`. Texts in the export archive from WebUI are stored as-is, including content that the secret scanner masks during indexing — treat the archive as the data itself. Token-based export (`zam export`, since 0.0.14-m7.1) masks secrets in texts except attachment blobs — the `secrets_masked: true` manifest and the stderr line "archive without secret values" confirm this, and such an archive
  cannot restore those values. File names in the archive may be modified: characters invalid in Windows are replaced (`%XX`), case-insensitive collisions are resolved (`~N`), and long names are truncated (`~h<hash>`). Attachments are stored in `_attachments/` at the archive root, so a link from a nested note will not open in a standard Markdown viewer (WebUI and import resolve it). Paths in the archive are not shortened: on Windows, extract to a short directory or enable long paths (`LongPathsEnabled`). A path prefix with a comma cannot be set in `zam export --path` (the comma separates prefixes). At most two concurrent exports per server and one per user (otherwise 503 — retry later). Exports longer than `[export] max_secs` (4 hours) are interrupted. Server memory for export is several MiB plus about 1 KiB per node (100k nodes is approximately 100 MiB). Before 0.0.17-m7.4, `restore` without a master key wrote "key does not match" even though the key was simply absent, and after `restore --replace`, `first-admin-token.txt` from previous data remained, and (with `--no-reindex`) the Qdrant store of the old server persisted without any notice. Since 0.0.17, the messages are distinct, the token is migrated together with the databases, and a summary line reports on the store. Qdrant rebuild from cache after `restore` on Windows with HDD
  Slower than on Linux: 25–172 s per hundred points versus about 6 s (measured during the migration check).

- MCP and sessions (0.0.11-m6): the Claude Code subagent reaches MCP through the same `zam mcp` as its parent, so its calls count toward the parent's session, while its `memory_recall event=recovery` starts a new epoch of the parent's session: the parent will receive some fragments again (without an "already issued" marker) but will lose nothing. MCP over HTTP (`.mcp.json` in earlier versions, Codex with `url`) works without a session: no "already issued" markers, and what has been issued counts toward the user's shared counter.

- Ideas (0.0.10-m5.7): a deferred idea does not change its status after the "not earlier than" date — it becomes a digest candidate again on its own (there are no background jobs). "Restore" and "Accept as mine" are in the WebUI, and from 0.0.19-m7.6 also via `zam idea reopen|adopt` (only on a human's word). Shared Knowledge ideas are suggested for a query only when linked to a task `in_progress` captured by the agent's session.

- Code map (0.0.9-m5.6): references between symbols are resolved by name, without types — for shared names (`is_empty`, `new`) the links are noisy, and the central symbols of the map do not always match the project's key types. Reference fixtures in the repository (`tests/fixtures`) are best excluded with the `[code] exclude` mask (from 0.0.11-m6, `**/tests/fixtures/**` is excluded by default). Parsing runs in the `zam` process without an OS sandbox (protection consists of limits, a time cutoff, and a crash journal).

- Reports (0.0.8-m5.5): PDF is available only through browser printing ("PDF / print" → "Save as PDF" in the print dialog); neither the CLI nor the agent can produce a PDF. In Safari, after the first wait for images and formulas to load, printing may not open — press "PDF / print" again (a ready copy prints immediately) or use Ctrl+P. A deleted report stays in the trash indefinitely, and so do its files (there is no permanent deletion). From 0.0.17-m7.4, the garbage collector removes the file bytes of a rejected multipart request (a rejection after a large file was written) via `limits.blob_gc_days` ("Attachments: garbage collector"). The feed thumbnail is the original image (loaded lazily). A very tall image in a PDF is scaled by width only.

- Documents (0.0.7-m5): from 0.0.40, scans and images are recognized by OCR. Handwriting and table structure in a scan are not restored, and the TIFF limitations are listed in the "Scan recognition" section. When OCR is disabled or unavailable, an attachment keeps its `ocr_needed`, but its scan pages are absent from search. DOC, PPT, and XLSB are not supported (they are stored and downloaded). There is no visual preview of PPTX — only slide text. Tables in PDFs are read by columns (word search works, reading a table row does not). XLS (BIFF) dates come through as numbers, and the date format in the query must match the cell text (`15.03.2021` does not find `2021-03-15`). Document fragments in shared results rank below notes (recall@5 0.73 versus 0.98 among attachments only; with `rerank: on` — 0.93): search with `filters.kinds = ["attachment"]` when you specifically need a document. An external `kill -9` of the parsing workflow on Linux is marked as `parse_oom` (the same way the kernel's OOM-killer looks). The preview cache is not cleared when a file is deleted — it is evicted at the `[docs] preview_cache_mb` limit.

- Not all performance targets of §17 of the specification are met on CPU — the deviations were accepted by the owner: bge-m3 int8 indexing runs at 690–770 tokens/s (target: 3 chunks of 400 tokens per second), and full-text-only search gives p95 of 30–32 ms on 10k notes (target 20 ms; data on HDD). Details are in `docs/journal.md` in the repository.
- The first run after a hard stop (crash, process kill) during mass indexing on HDD can take 5–14 s on GPU (median 6.6 s, maximum 13.8 s) and 14–19 s on CPU before vector search is ready: Qdrant replays the journal (WAL) and flushes segments synchronously. During this time, search answers from full text with `degraded: true`. A normal stop (Ctrl+C, SIGTERM) immediately after a write waits for WAL confirmation for up to 14 s (`[qdrant] shutdown_flush_wait_ms`; with `flush_interval_sec = 3` it arrives in 4–9 s), after which startup takes about 2 s (Windows, HDD, GPU and CPU; without the wait — 5–8 s).
- The jina reranker on CPU adds about 0.6 GiB to the server's memory with one session and 0.9 GiB with two (`ml.rerank_sessions`, default 0 — auto, up to 2): fewer sessions means less memory but slower operation.
- `zam-server doctor` (since 0.0.17-m7.4, "Server check: doctor") does not fix the schema, migration checksums, or corrupted databases — it reports `restore` or `rollback`. `--fix` works only on a stopped server. It does not verify links to the solution in another user's database (shared solution), and it does not show the pid of a running server on Windows (the file is locked). Service mode (`zam-server service …`) requires `0.0.5-m4`. NSSM, Task Scheduler, and manual unit installation remain alternatives.
- `zam-server rollback --to` (since 0.0.17-m7.4, "Update" → "Rollback by command") restores databases only to the `bak-v<N>` copies that the migrator left alongside them during the update. Everything written after the copy is lost. If a database has no copy of the required version (for example, a user created after the update), the entire command is rejected until it is manually removed from `users/`. The command does not change the release bundle files: the previous release must be installed manually, and until then `zam-server` of the new version would update the databases again on startup. It does not touch blobs (files referenced only by rolled-back data become orphaned). Vectors are rebuilt from cache on the first run of the previous release (since 0.0.11-m6; for older releases, `zam-server qdrant reset --yes` is required before startup). Releases prior to 0.0.17 are rolled back manually (`Как подложить копию`). A migration modified after release (checksums, `zam_migrations`) is detected only for databases updated by 0.0.17 or later. Earlier edits are visible only through schema comparison against the reference (`zam-server doctor`).
- `qdrant.mode = "edge"` mode is a prototype and is not connected to the server. Vector search is disabled in this mode (see `docs/adr/0001-qdrant-edge.md`).
- GPU on Linux (NVIDIA driver and `zam-cuda`) has been verified through build and CPU smoke tests in CI. A manual run on Linux with GPU has not yet been performed.
- `ml.unload_after` (unloading models on idle) is not implemented. The value is accepted, the server logs WARN and keeps the model in memory. The embedding model is loaded at server startup, the reranker — on the first request with `rerank: on`.
- Shared access: links between a participant's personal memory and the shared solution return 422. Owner-users manage access through CLI, REST, and the "My solutions" WebUI page. A participant's Vault becomes inaccessible to them when `ro` is applied and remains inaccessible after access is revoked until access is restored (entries stay in their database).
- `axiom` agent sets and changes only on the user's direct instruction — this is a rule of the agent instructions, and the server does not enforce it (owner decision 2026-10-26). Every status change is visible in the entry history with reason, token, and machine.
- The Vault master key is stored by default in the data directory. Backing up the directory together with `master.key` exposes the Vault (see "Vault").
- Rolling back to a previous version using `bak-v<N>` copies loses everything written after the update. `-wal`/`-shm` of the current databases must be deleted before restoring a copy (see "Update").
- The trash is not cleared automatically. Old revisions retain the original text, including content that the secrets scanner masks during indexing. Vault values in revisions are only encrypted. They can be deleted manually — "Administration → Cleanup" (since 0.0.23-m8.2, "History cleanup" section). In already-made copies, deleted content remains until the copies are rotated.
- Only Vault values are encrypted on disk. Notes, journals, attachments, caches, and copies are stored in plaintext under filesystem permissions. For critical installations, encrypt the data volume and backup media using OS-level tools (BitLocker, LUKS) and do not store `master.key` alongside copies.
- Agent hooks stay silent when they exceed the budget (fail-open). The budget is a generous limit for a slow server, and the fast path is not slowed down: `session-start` 15 s (`compact`, `resume` — 30 s), `subagent-start` and `subagent-stop` 15 s, `prompt` (no preprocessing), `post-tool` (error) and `checkpoint` on `Stop` 10 s, `checkpoint` on `PreCompact`, `PostCompact`, `SessionEnd` 20 s, `pre-tool` and `post-tool` success (no network) 50 ms, and no more than the agent's hook timeout minus 1 s. On a network failure (server restarting: connection refused, 502–504 on read) the hook retries within its budget with pauses of 0.2, 0.5, 1, 2, 4 s and then every 4 s. A host that goes silent on connection sets an unavailability mark for 60 s. While the mark is active, hooks make a single attempt with a 1 s connection window (the line about the mark is in `hooks.log`, and the server's response clears it). The exception is `session-start`: if it does not receive a digest (server unavailable, no response in time, or responded with an error), starting from 0.0.23 it writes one line to the agent: "ZeroAIMemory: memory server … — digest and Rules for this session were not received", so the agent can distinguish a failure from empty memory and request it later (audit 3). Token rejected (revoked, invalid) — a line about this and about replacing the token (`zam init --token`).
  The reason for each such silence is written as a line in the project's `.zeroaimemory/logs/hooks.log`. Starting from 0.0.11-m6, the session snapshot summary is also there (trigger, size, completeness, server response; the snapshot text is not included), the `снимок <повод>: журнал агента не прочитан` line if the journal was not read in time, and lines of the form `… бюджет исчерпан до запроса к серверу (прошло N мс)` and `files/changed: очередь не отправлена — …`: the request was not started, the data remains in the queue and will be sent by the next hook.
- `pre-tool` hint displays (local, no network) are not visible to the server — they do not appear in the insight display counters. The reminder to write summaries appears only on `Stop`, and the hook stays silent on `PreCompact`.
- Codex: the `zam hook … --agent codex` hook line and the `zam` run indicators by the Codex agent have been verified on a live Codex 0.171.0 (Windows, `codex exec`). The agent's command environment contains `CODEX_THREAD_ID` (hook session id) and `CODEX_SANDBOX_NETWORK_DISABLED=1`. In another version without these variables, a write through `zam` is not counted toward the hook session (set `ZAM_AGENT=1`). What to check and send — "Agent connection check" → Codex.
- With `rerank: on`, a reliable write (`axiom`, `theorem`) takes precedence over a contradicting hypothesis only if the hypothesis is linked to it by a `contradicts` relation (since 0.0.6-m4.5, instruction block rule v3, `[search] contradicts_order = true`). Without the relation, the reranker sometimes scores the hypothesis an order of magnitude higher (`reliable_first` 0.786 on the eval set, with relations — 1.000). For questions where "what to believe" matters, see `certainty` in the card.
- Working memory (0.0.6-m4.5): knowledge about a file in hooks is updated only on `session-start` (links that became stale during the session will be shown by the hook in the next session; search and `/read` mark them immediately). The server does not normalize the case of Windows paths — an MCP client without `zam` may send a path in a different case. `term_alias` warnings search for terms only in the write space. The card for a term named in the query, starting from 0.0.20-m7.7, comes first (owner decision 2026-11-29, `[search] terms_first`). The package for a subagent is selected by subagent type — when launching subagents of the same type in parallel, it may go to a neighbor in the same session.
- Codex (0.0.6-m4.5): the `additionalContext` event recipient, the `SubagentStart` event, and the MCP tool name in `PostToolUse` are not confirmed by documentation. A write through `memory_log` via MCP in Codex does not enter the session journal — a "write gotcha/failure" reminder may arrive after the write has already been made.
  insight.
- The MCP machine name over HTTP (`.mcp.json` in earlier versions) comes only from `ZAM_MACHINE`. If the variable is not set (`zam` was not installed by the command from the "Agent connection" page), a write through MCP is counted toward the user's last session regardless of machine — with two simultaneously active machines, a foreign session is possible (an extra or missed `checkpoint` reminder). Recreate `.mcp.json` (`zam init`: stdio `zam mcp` finds the machine and session on its own) or set `ZAM_MACHINE` (see "Agent connection") and restart the agent.
- The Windows service has been verified by tests and build. Registration in SCM on the development machine was not performed — on first installation, check `sc qc zam-server` and the stop journal.
- During reindex and index rebuild, vector output is incomplete: `/search` adds `warnings: ["index rebuilding"]` (CLI and WebUI write this in Russian), and `pending_count` shows how many notes in the scope are still awaiting indexing.

## Copies from WebUI

Since 0.0.15-m7.2, "Administration → Backups" (administrator only) creates and deletes server backups without leaving the browser:

- **Create.** "Create backup now" → "Create backup": the server takes a full copy of the data directory into the backup directory (`[backup] dir`, `<data_dir>/backups` by default) using the same code as `zam-server backup`, in its own process, without stopping: writes and searches keep working. While the backup is running, the page shows "Backup started at HH:MM" and refreshes progress every 3 s. The result appears as a line, just like the command: "backup 2026-11-23_101500: 3 bases, 120 blobs (118 linked, 2 copied), 1.2 GB, 40 s". Only one backup runs at a time. While one is running, a second run does not start — the page responds "backup already in progress" and shows the progress of the running one. An automatic backup whose scheduled time is `at` is deferred to the next minute and runs once the lock is released. A backup started from the WebUI after today's `at` deadline counts as today's automatic backup: no second one is taken that day. With `schedule = "daily"`, extra backups beyond `keep` are deleted after a WebUI backup, just as with automatic backups. With `off`, backups accumulate — delete the extras yourself.
- **Delete.** "Delete" next to a list entry → confirmation. Only a completed backup directory in the backup directory is deleted — the `yyyy-MM-dd_HHmmss[-N]` directory with `manifest.json` (`-N` is the second and subsequent backup in the same second). `--zip` archives, `--dir` backups in other locations, incomplete `*.partial` ones, failed `*.failed` ones, and symlinks or junctions pointing to backup directories are not visible to the page and are not deleted.
- **Restore and download are not available.** Backups contain token hashes and Vault ciphertexts, so they are not served through the browser. Restore is still done with the `zam-server restore` command on a stopped server (see "Migration to another machine", steps 8–9: the master key comes before `restore`). To migrate to another machine, create the archive on the server machine: `zam-server backup --zip <file>`.

The pre-update backup button (the "Update" section) uses the same code, writes to the same directory, and uses the same name `yyyy-MM-dd_HHmmss`. In "Completed backups" it is not marked in any way: it is the most recent backup taken before the update started, and its name is recorded in the audit journal (`server.backup` with `by: update`). The label "(before update)" appears only in the "Backup started at …" line and in the "Done at …" result line — until the server is restarted (the server remembers the backup result only until restart).

Every backup and deletion is recorded in the audit journal ("Administration → Audit"): `server.backup` (who started it — `webui`, `schedule`, or `update`, the result, backup name, size, time) and `server.backup.delete`. The backup directory path is visible only on the "Backups" page. The "No backups" / "Last backup N days ago" banner above admin pages and the "Backups" block on the "Index" page show no paths.

## History cleanup

Since 0.0.23-m8.2, "Administration → Cleanup" (administrator only). The server does not delete anything on its own: old revisions, trash, audit journal, and view counters accumulate until an administrator cleans them up. Cleaned data cannot be recovered — there is no restore from trash after cleanup.

- **What to clean up** (checkboxes): note versions, journal entry versions, Vault versions (old ciphertexts), trash (notes, entries, and Vault items in the trash — permanently, along with their revisions, attachments, graph links, and index points), view counters (views, ratings, and hint opens — used to calculate "Noisy" and hint ordering), and the audit journal (the entire system database, not per user).
- **Whom:** all users or a single user.
- **Condition** — one of: "older than date" (by revision time, trash deletion time, or row time; start of the selected day in local time) or "keep the last N" — for versions this means the N most recent revisions of each note, entry, or Vault item; for trash, audit, and counters it means the N most recent rows.
- **Never deleted:** the current revision. The latest revision of each other participant in a shared solution (internal processes use it to avoid sending someone else's edit to the connected model). A trash folder that still contains something. Active notes and entries. Audit rows about cleanups.
- **Procedure:** "Show what will be deleted" — a table of counts by type and user, nothing changes. If you change the fields, show it again. "Purge…" → confirmation with counts → the purge runs on the server, and the page shows progress ("running since HH:MM, N deleted") and the result. You can close the page: the purge continues. One purge at a time.
- **Load:** deletion runs in batches of roughly 500 rows — agents and WebUI write between batches, and the database writer is not busy for minutes even on HDD.
- **Disk space:** `VACUUM` does not run (it is slow on HDD) — database files do not shrink, and the freed space is taken by new entries. Unreferenced attachment files are deleted by the blob garbage collector within `limits.blob_gc_days` days (see "Attachments: garbage collector").
- **Copies:** deleted data remains in existing copies until the copies are rotated out by `keep` or deleted on the "Copies" page. To make the data disappear from copies too, take a new copy after the purge and delete the old ones.

Each purge is a `admin.purge` line in the audit journal: types, condition, user, and counts.

## Migrating to another machine

The server moves as a whole `zam-server backup` copy → `zam-server restore` (since 0.0.11-m6), including to a machine with a different OS (Windows ↔ Linux). The copy carries the databases (`system.db`, `users/*.db`: notes, journals, ideas, reports, Vault in encrypted form, the code map, tokens, the embeddings cache) and the attachment blobs that are referenced (since 0.0.17-m7.4, detached ones are not: the garbage collector removes them, see "Attachments: garbage collector"). The copy does **not include**: the Vault master key (migrated separately, steps 2 and 8), the server configuration (the new machine has its own, step 5), models (step 6), the Qdrant store and previews (rebuilt from the databases automatically), and journals. There are no absolute paths from the old machine in the databases: note, attachment, and code map paths are relative. The machine name remains only in revision attribution (who wrote from where). WebUI login cookies are invalid after `restore` — log in again. Agent tokens stay the same.

The commands below are for the `C:\ZeroAIMemory` bundle with the `C:\ZeroAIMemory\data` data directory (Windows) and `/opt/zeroaimemory` with the `/etc/zeroaimemory/config.toml` config and `/var/lib/zeroaimemory` data directory (Linux), as in the "Windows" and "Linux" sections. Substitute your own paths.

**Do not start the server on the new machine before step 9 (`restore`).** The first run on an empty data directory creates new databases, a first administrator, and — if there is no key yet — a new `master.key`. `restore` will then refuse ("data directory is not empty…"), and with `--replace` it moves the created databases into `<data_dir>/backups/pre-restore-<time>/`, but the `master.key` created by the server stays in place and will not match the restored secrets. If you did start the server: stop it, replace `master.key` with the original (step 8), and perform step 9 with `--replace`. Since 0.0.17-m7.4 it migrates into `backups/pre-restore-<time>/` and `<data_dir>/first-admin-token.txt` (the token from it remained in the moved databases). On earlier releases, delete this file yourself.

**On the old machine**

1. **The copy** — without stopping the server (writes continue, and each database copy is consistent). A single archive is more convenient: it is easier to transfer.

   ```powershell
   # Windows (PowerShell)
   New-Item -ItemType Directory -Force D:\zam-transfer
   C:\ZeroAIMemory\zam-server.exe backup --config C:\ZeroAIMemory\config.toml --zip D:\zam-transfer\zam-backup.zip
   ```

   ```bash
   # on Linux, only the service user owns and can access the backup directory
   sudo install -d -o zam -g zam -m 700 /var/backups/zam-transfer
   sudo -u zam /opt/zeroaimemory/zam-server backup --config /etc/zeroaimemory/config.toml --zip /var/backups/zam-transfer/zam-backup.zip
   ```

   The result is a line with the number of databases, blobs, and bytes. Exit code 0 means the copy is verified (SHA-256 checksums are in `manifest.json` inside the archive). Without `--zip`, the copy is the `<data_dir>/backups/<yyyy-MM-dd_HHmmss>/` directory (`--dir` is a different directory). Before writing, the command checks available space: you need at least the size of the databases and blobs plus 10 %, and with `--zip` — twice as much (the copy is assembled next to the archive, in `<archive>.partial`, and then packed).
2. **The master key — separately.** The command reminds you of this: "The Vault master key is not included in the copy…". Without the original key, Vault secrets cannot be decrypted on the new machine, but everything else works. The key is the `[vault] master_key_file` file (`<data_dir>/master.key` by default) or the `ZAM_MASTER_KEY` value. Transfer it by a different route than the copy (a password manager, a separate medium): a copy together with the key exposes the entire Vault. Example — to removable media (`E:` and `/media/usb` are your medium, and the directory is created by the first command):

   ```powershell
   # Windows
   New-Item -ItemType Directory -Force E:\zam-key
   Copy-Item C:\ZeroAIMemory\data\master.key E:\zam-key\master.key
   ```

   ```bash
   # Linux
   sudo install -d -m 700 /media/usb/zam-key
   sudo install -m 600 /var/lib/zeroaimemory/master.key /media/usb/zam-key/master.key
   ```

   Check and note the embedding model of the old machine — the new one needs the same (step 6):

   ```powershell
   C:\ZeroAIMemory\zam-server.exe models status --config C:\ZeroAIMemory\config.toml
   ```

   ```bash
   sudo -u zam /opt/zeroaimemory/zam-server models status --config /etc/zeroaimemory/config.toml
   ```

3. **Transfer the copy** to the new machine by any method: removable media, a shared folder, `scp` (built in on Windows 10/11):

   ```powershell
   # from Windows
   scp D:\zam-transfer\zam-backup.zip admin@new-host:
   ```

   ```bash
   # from Linux, take a private copy first because only the service user can read the original
   sudo install -m 600 -o "$USER" /var/backups/zam-transfer/zam-backup.zip ~/zam-backup.zip
   scp ~/zam-backup.zip admin@new-host:
   rm ~/zam-backup.zip
   ```

   The file will end up in the home directory of the `admin` user on the new machine (`~/zam-backup.zip` on Linux, `C:\Users\admin\zam-backup.zip` on Windows with OpenSSH).

**On the new machine**

4. **Your own OS bundle** — an archive `zam-server-<version>-<os>-x64-cpu` (or `-gpu`) of the same or a newer version than the one on the old machine (older databases are migrated on first open, newer ones — `restore` will refuse). Unpack it as described in the "Windows" section (step 1) or "Linux" section (step 1). On Linux, create the user and directories (step 2 "Linux"). Do not start the server.
5. **Your own config.** `config.toml` from the old machine contains its paths — do not copy it blindly. Take `config.example.toml` from the bundle, set `data_dir` (an empty directory), `[admin] password_hash` (the administrator password is stored in the config, not in the copy: set the previous one or a new one — `zam-server hash-password`), and transfer the needed settings from the old config (port,
   `[qdrant]`, `[ml]`, `[vault] master_key_file`).

   ```powershell
   # Windows
   Copy-Item C:\ZeroAIMemory\config.example.toml C:\ZeroAIMemory\config.toml
   notepad C:\ZeroAIMemory\config.toml      # data_dir = 'C:\ZeroAIMemory\data', [admin] password_hash
   ```

   ```bash
   # Linux
   sudo cp /opt/zeroaimemory/config.example.toml /etc/zeroaimemory/config.toml
   sudo nano /etc/zeroaimemory/config.toml  # data_dir = "/var/lib/zeroaimemory", [admin] password_hash
   ```

6. **Model — before `restore`**, the same one as on the old machine (`model_id` of vectors is recorded in the copy manifest, `embedding_models`). In that case the index is built from the copy's embedding cache without inference. A different model (for example, `bge-m3-fp16` on GPU instead of `bge-m3-int8` on CPU) or a different chunking (`[index] chunk_*`) means the vectors will be recalculated: this is correct, but slow — about 700 tokens/s on CPU, and hours on a large database with 2 cores.

   ```powershell
   C:\ZeroAIMemory\zam-server.exe models fetch --config C:\ZeroAIMemory\config.toml
   ```

   ```bash
   sudo -u zam /opt/zeroaimemory/zam-server models fetch --config /etc/zeroaimemory/config.toml
   ```

   Without internet access — an archive `zam-models-<version>-<model>.zip` (see "Models").
7. **Qdrant — before `restore`.** The managed Qdrant is included in the bundle. The command will check it and download it if it is missing. For an external Qdrant, set `[qdrant] mode = "external"` and `url` in the config.

   ```powershell
   C:\ZeroAIMemory\zam-server.exe qdrant fetch --config C:\ZeroAIMemory\config.toml
   ```

   ```bash
   sudo /opt/zeroaimemory/zam-server qdrant fetch --config /etc/zeroaimemory/config.toml    # write to the package directory
   ```

8. **Master key — before `restore`**: place it at `[vault] master_key_file` (`<data_dir>/master.key` by default) with owner-only permissions. The key file in the empty `restore` data directory does not interfere, and `restore` will verify the key against the restored secrets on its own (step 9).

   ```powershell
   New-Item -ItemType Directory -Force C:\ZeroAIMemory\data
   Copy-Item E:\zam-key\master.key C:\ZeroAIMemory\data\master.key
   icacls "C:\ZeroAIMemory\data\master.key" /inheritance:r /grant:r "*S-1-3-4:F" "*S-1-5-18:F" "*S-1-5-32-544:F"
   ```

   ```bash
   sudo install -o zam -g zam -m 600 /media/usb/zam-key/master.key /var/lib/zeroaimemory/master.key
   ```

   On Windows the file owner remains your user — this is correct for this step: `restore` (step 9) reads the key on your behalf, from a regular console. The file is passed to the service later, at step 10.

   The key is set via the `ZAM_MASTER_KEY` variable rather than a file — set it in both the server environment and the console where you run `restore` (otherwise `restore` will not see the key).
9. **Restoration** — the server is not running, and the data directory contains no databases or blobs (the model directory and `master.key` inside it do not interfere). `restore` checks checksums and schema versions of all files before the first write, copies databases and blobs, clears WebUI sessions, and marks each database "rebuild vector index from cache." It also writes in advance what to expect for vectors: "from cache" or "recalculation: different model / different chunking, N chunks."

   ```powershell
   C:\ZeroAIMemory\zam-server.exe restore $HOME\zam-backup.zip --config C:\ZeroAIMemory\config.toml
   ```

   ```bash
   sudo install -o zam -g zam -m 600 ~/zam-backup.zip /var/lib/zeroaimemory/zam-backup.zip
   sudo -u zam /opt/zeroaimemory/zam-server restore /var/lib/zeroaimemory/zam-backup.zip --config /etc/zeroaimemory/config.toml
   sudo rm /var/lib/zeroaimemory/zam-backup.zip
   ```

   The result — the number of databases and blobs, schema versions, and the vector expectation:

   ```
   восстановлено: баз 2, блобов 3; схемы: system.db=7, users/<id>.db=25
   векторы: векторы из кэша
   ```

   **The key matched — the third line is absent.** If after these lines the following is printed

   ```
   Vault: мастер-ключа нет (ни ZAM_MASTER_KEY, ни C:\ZeroAIMemory\data\master.key) — секреты недоступны, положите прежний master.key
   ```

   this means `restore` did not find the key: the file does not exist at the path from the line (`[vault] master_key_file`, `<data_dir>/master.key` by default) or cannot be read, and the `ZAM_MASTER_KEY` variable is not set in the console. If the following is printed

   ```
   Vault: ключ не подходит — секреты недоступны, положите прежний master.key
   ```

   this means the key was found, but it is not the one from the old machine (before 0.0.17-m7.4 this line was also printed when no key was present). The data is fully restored in this case, and there is no need to repeat `restore`. Check:
   - the file is located where `[vault] master_key_file` points (by default
     `<data_dir>/master.key`), and is readable by the user on whose behalf `restore` was run,
   - it is the old machine's file copied without changes (not opened in an editor, not
     truncated. A server started before step 9 may have created its own key — see the warning at the
     beginning of the section),
   - there is no other `ZAM_MASTER_KEY` in the console: the variable takes precedence over the file.

   Place the correct key and continue with step 10: at startup the server verifies the key again — the journal must not contain WARN "Vault locked: …", and `zam vault get` at step 12 will output the secret.

   The data directory is not empty — refusal. `--replace` moves the previous databases, blobs, and (since 0.0.17-m7.4) `first-admin-token.txt` to `<data_dir>/backups/pre-restore-<time>/` (nothing is deleted). The managed Qdrant store `restore` is wiped on first run (rebuild flag). With `--replace --no-reindex` it is kept with the previous data points — `restore` prints the line "previous data Qdrant store remains: zam-server qdrant reset --yes or reindex."

   **Migrate without a key.** If the previous key is unavailable (or will arrive later), skip step 8: the line "Vault: no master key…" (up to 0.0.17-m7.4 — "Vault: key does not match…") is then expected. The server runs, but the Vault is locked: `zam vault get` and decryption respond with `503 /problems/vault-locked` ("Vault is locked: master key file ([vault] master_key_file) not found, and Vault keys already exist: a new key is not created…"), the secrets list — with `locked: true`. Notes, search, attachments, journals, and the code map work. When the key appears, place it with the commands from step 8 and restart the server.

   **Access as of the copy point** (summary line "access as of the copy point…", since 0.0.22-m8.1). `system.db` from the copy returns tokens, user deactivations, and solution permissions as they were at the time the copy was taken: a token revoked later, a deactivated user, or revoked solution access becomes active again. When restoring after an incident, repeat these revocations before bringing the server back online (WebUI: "Users" — tokens and deactivation, "Solutions" — access). WebUI sessions `restore` are removed automatically.
10. **Run.** On first opening each database, the server rebuilds Qdrant from the embedding cache
    (without a model, thousands of chunks per second). While the rebuild is in progress, search responds with
    `warnings: ["index rebuilding"]` and `pending_count`. Progress — `GET /api/v1/index/status` or
    the "Index" section of the WebUI.

    ```powershell
    C:\ZeroAIMemory\zam-server.exe serve --config C:\ZeroAIMemory\config.toml
    # or run as a service, see Windows step 4
    ```

    Windows, server running as a service (LocalSystem): the key copied in step 8 remained
    owned by your user account, and the server would write a WARN on every start: "Vault master key file is accessible to more than the owner…" with your user's SID. Before starting the
    the Vault key master is available not only to the owner…" with the SID of your user. Before the run
    of the service — already **after** `restore` — hand the file to it (administrator console):

    ```powershell
    icacls "C:\ZeroAIMemory\data\master.key" /setowner SYSTEM
    ```

    After that the file cannot be read from an ordinary console (see "Vault: secrets and master key"). If
    `restore` has to be repeated, run it from the administrator console.

    ```bash
    sudo /opt/zeroaimemory/zam-server service install --config /etc/zeroaimemory/config.toml
    sudo systemctl start zam-server
    ```

11. **Clients** — new address, tokens unchanged: `ZeroAIMemoryUrl` in `CLAUDE.md`/`CLAUDE.local.md`,
    `url` in `~/.zeroaimemory/config.toml`.
    `.zeroaimemory/solution.toml` is rebuilt from scratch.
    `.zeroaimemory/cache/` is rebuilt from scratch.
12. **Verification** — after the rebuild finishes: the "Index" section of the WebUI or
    `GET /api/v1/index/status` — vector search is enabled, the queue is empty,
    `reindex.running = false`, no errors in `reindex.last`. In the first seconds after startup, search
    responds with full text and `degraded: qdrant_down` plus the warning "index is being rebuilt" —
    this is not a failure. Address and token — via environment variables (this keeps the token out of the process
    list). `zam` — from the kit or from the agent machine:

    ```powershell
    $env:ZAM_URL = 'http://new-host:7700'; $env:ZAM_TOKEN = '<token>'
    zam status                                              # exit code 0
    zam search "<word from your note>"                   # the same notes
    zam vault get <secret-name> --raw --solution <GUID>     # secret value. Use --global for your personal Vault
    ```

    ```bash
    export ZAM_URL=http://new-host:7700 ZAM_TOKEN='<token>'
    zam status                                              # exit code 0
    zam search "<word from your note>"                   # the same notes
    zam vault get <secret-name> --raw --solution <GUID>     # secret value. Use --global for your personal Vault
    ```

    In the WebUI — attachments, ideas, and reports.

**Single space: `export` / `import`.** When not the whole server but a single space moves (for example, Knowledge to another server where you already have a user), archive the `.zip` of the space:

```
zam export --space knowledge -o knowledge.zip                     # on the old server
zam import knowledge.zip --space knowledge --own                  # use ZAM_URL and ZAM_TOKEN for the new server
```

Since 0.0.14-m7.1, `zam export` replaces secret values in texts marked `‹secret›` by token (inventory `secrets_masked: true`, the line "archive without secret values" in stderr): such an archive carries the space without values. If your notes and entries contain secrets, take the transfer archive in the WebUI — the "Export (.zip)" item in the space menu (human session, texts as-is) — and import it with the same `zam import … --own` on the new server.

The archive includes notes (`.md` with frontmatter), attachments, journal entries, links, and history. It does not include the Vault, the code map (`zam code sync` rebuilds it), embeddings, or the trash. By token (`zam export`) it also omits the Human space and reports: the "Export (.zip)" item in the space menu in the WebUI exports them, and only `backup` → `restore` transfers them to another server (`zam import` skips reports, see "Known limitations"). On the new server you have a different `user_id`, so import your own archive **with `--own`**: then ids and axioms are preserved. Without the flag the archive is treated as foreign — new ids, axioms downgraded to `theorem`. `zam import` sends the archive and polls the import job until it finishes (progress goes to stderr). Embeddings are recomputed by the new server's model — on CPU this takes as long as indexing the entire space. Re-importing the same archive is safe (matching items are skipped).

**Import from the WebUI** (since 0.0.15-m7.2) — the "Import archive (.zip)…" item in the space menu (right-click or "⋯" next to the space row in the tree), next to "Export (.zip)". For your own spaces and solutions, and for an administrator — for any user's spaces. For another participant's solution the item is absent (import writes on behalf of the database owner, and the server would return 403). The dialog takes a file (an export archive or a zip of a folder with `.md`) and flags, as with `zam import`: "This is my archive (transfer from another server)" — `--own`. "If an entry already exists: skip / new revision" — `--on-conflict`. "Axioms from a foreign archive: downgrade to theorem / keep" — `--axioms` (for your own archive, by inventory or with the flag — axioms are preserved regardless of the choice). "Check without writing" shows what the import would do and writes nothing (`--dry-run`). "Import" writes. While the dialog is open you see the upload, the stage (queued, archive check, attachments, writing with progress), and the result: created, new revisions, skipped, conflicts (first 50 with reason and "total"), axioms downgraded, ids replaced, links skipped, unresolved references, warnings (including "secrets in the archive are masked and will not be restored" for an archive taken by token). After the import, the tree and the counts
of sections are reloaded. **Reports are transferred only this way** — by import from the WebUI and only into a solution space (in Knowledge a report archive ends up in conflicts: "reports — only into a solution space"). `zam import` skips them. The dialog names the rejection by code: 403 — "import is owner-only", 413 — archive larger than `[import] max_bytes`, 503 — "server busy, retry in N s", 507 — insufficient space, 408 — upload too slow. Closing the dialog while the archive is still uploading prompts "Abort upload?": "Abort upload" stops the transfer and no job is created (under the space row — "Import: upload aborted, job not created."). "Continue upload" keeps the dialog open. After the job starts, closing the dialog does not cancel the import — it continues on the server, but the result is not shown after closing: you can see the outcome in the logs and in "Administration → Audit" (`space.import.done`).

## Update

**Upgrading from 0.0.43 to 0.0.44.** No database migration is required. Notes tagged `tainted` remain readable and searchable. Reflection skips them and discards results from any jobs already running on them.

**Upgrading from 0.0.42 to 0.0.43.** The interface opens in English on first sign-in. To switch to Russian, choose **EN ◐** → **Russian** → **Apply**. Save drafts before switching languages as the page will reload. Set `ZAM_LANG=ru` for Russian help in the terminal. This version has no new database migrations.

**From 0.0.41 to 0.0.42.** Before a manual update, make a full backup. When the user database is opened, the server applies migrations 0031 and 0032. They add the self-reflection schedule and saving of intermediate results. For existing notes the schedule stays off. One-off Human assignments stay in effect until the server restarts, within their validity period. To continue them, you must issue them again.

From 0.0.33-m8.9 the server tracks releases on GitHub itself and updates via a button in the WebUI, and `zam` clients update from the server on their own. The first move to 0.0.33 is manual, as before (see "Manually" and "From 0.0.32-m8.8.3 to 0.0.33-m8.9" below). After that, use the button.

**Button in the WebUI.** "Administration → Update" (administrator only). The server checks the repository releases 2 min after startup, then once every `[update] interval_hours` hours (6 by default). "Check now" runs no more than once a minute (during a background check: "Release check is already running: try again in a minute"). If there is a new version, a dot appears next to the "Administration" section and the "Update" item. The page shows the version and release date, the bundle archive for this platform and build (`cpu` or `gpu`), "What's new" (the release text as is), a link to the release, and an "Update to X" button. Before starting, the page warns that the server will stop for the duration of the update (usually 1–3 min, longer if databases are updated). Everything then runs automatically:

1. a copy of the data directory (`[update] backup = true`, by default. See "Copies from the WebUI"). If the copy fails, the update does not start.
2. downloading the bundle from GitHub and verifying it: size, SHA-256 checksum from the `SHA256SUMS` release, and the unpacked `zam-server --version` reports the new version.
3. stopping the service.
4. replacing the bundle files in the installation directory. The previous files are kept for rollback. The update does not touch the configuration, the data directory, models, CUDA libraries, or other files that are not part of the bundle.
5. run and wait for the `/health` response of the new version — up to `[update] start_timeout_s` seconds (default 900: migrations of large databases on HDD take a long time).
6. done — or rollback (see "Rollback during a button update" below).

The page shows the steps "copy → download → verify → stop → install → start → done" and refreshes itself every 3 s. While the server restarts, it shows "Server is restarting…" (if it has not responded even when the page was opened: "Server unavailable, waiting…"). The result is the line "Last update: A → B, date — done" (or "rollback: <reason>", "failed: <reason>"), and if a copy was taken, "copy before update: <name>". After the update, click "Refresh page": the open tab still runs the old WebUI. The request and the result are in the audit journal: `server.update.apply` and `server.update.result`. If a release appears without a bundle for this platform, you get the line "X is out, but there is no bundle …": update manually. There is no button for downgrading: the update only goes to a version newer than the installed one.

**Where the button is available.**

- Linux, systemd service with the update helper — yes. The helper consists of the `zam-server-update.path` and `zam-server-update.service` units with the `-recover` and `-rescue` finalize units (and `<name>-update…` with `--name <name>`). `sudo zam-server service install` installs them (see "Linux", step 3, and "Helper units on Linux" below). The server writes a `<data_dir>/update/request.json` request, systemd uses it to start the helper as root, and the helper replaces the files and restarts the service.
- Linux, service installed before 0.0.33 (no helper) — no. The page prints the command in full. Run it once: `sudo <path>/zam-server service install --name <name> --user <user> --config <config.toml>` — the path, service name, user, and configuration of the running server (whatever the server does not know, it takes the `service install` defaults: user `zam`, `/etc/zeroaimemory/config.toml`. Check against your installation). You do not need to restart the server afterwards: the button appears right away.
- Windows, service (`zam-server service install`) — yes. The server starts the helper itself: a copy of `zam-server.exe` in `<data_dir>\update\bin\` runs as a separate process under the same LocalSystem account. Nothing needs to be installed if the service was installed with `--config`. Without it, there is no button: the page prints the `"<path>\zam-server.exe" service install --name <name> --config <config.toml>` command (run it from an administrator console) and then asks you to restart the service (`service stop` and `service start` with the same `--name`): the service reads the configuration file at startup.
- Console, NSSM, Task Scheduler — no: update manually or with the `zam-server update apply --to <version>` command (see "By command" below).

**Assistant units on Linux.** There are four of them (with `--name <name>` — `<name>-update…`):

- `zam-server-update.path` — watches the request file `<data_dir>/update/request.json` and launches the assistant;
- `zam-server-update.service` — the assistant running as root (oneshot, `TimeoutStartSec=3h`, `TimeoutStopSec` — `start_timeout_s` + 60 min + 5 min, `KillMode=mixed`); if it dies mid-task, `OnFailure=` launches `-rescue`;
- `zam-server-update-recover.service` — runs before every service start (`RequiredBy=` and `Before=` of the service), only if an entry about the `<installation-directory>/.update/pending.json` intent remains: `update apply … --recover`, up to 70 min; if there is no entry, it does not run and the service starts as usual; exit code 1 (installation files inconsistent) prevents the service from starting;
- `zam-server-update-rescue.service` — the assistant died within the same boot (killed by `TimeoutStopSec`, crash): the same condition, `update apply … --recover --restart`, and timeouts — same as the `TimeoutStopSec` assistant. Not enabled: it is launched only by `OnFailure=` of the assistant.

`service install` writes them from templates in `zam-server`; on every update and rollback via the button the assistant runs `service install` again — the main service unit is rewritten (if it changed) and the service is enabled (`enable`). Make your own unit edits only as additions (`sudo systemctl edit zam-server.service`, `sudo systemctl edit zam-server-update.service`): edits to the main unit file will be lost on update. To install the assistant units without `service install`: `sudo zam-server service install --print …` (the same keys) outputs the finished units; or copy the samples of the set — `sudo cp systemd/zam-server-update* /etc/systemd/system/` — and fix the paths in them (`PathExists=` — the data directory; `WorkingDirectory=`, `ExecStart=`, `ConditionPathExists=`, `RequiresMountsFor=` and `ReadWritePaths=` — the installation and data directories, `--config`), and with your own service name — the file names, `Unit=` in `.path`, `OnFailure=`, `Before=`, `RequiredBy=` and `--service` in `ExecStart`; on systemd 256 and newer remove `CAP_SYS_ADMIN` from `CapabilityBoundingSet=` (see "Linux permissions" below); then `sudo systemctl daemon-reload`, `sudo systemctl enable <name>-update-recover.service` and `sudo systemctl enable --now <name>-update.path`.

You manually rolled back to a version before 0.0.35-m8.10 — the tuning units will remain; they do no harm (without an intent entry they do not run). To remove them:

```
sudo systemctl disable zam-server-update-recover.service
sudo rm /etc/systemd/system/zam-server-update-recover.service /etc/systemd/system/zam-server-update-rescue.service
sudo systemctl daemon-reload
```

**Proxy.** The assistant unit does not inherit `Environment=` and `EnvironmentFile=` from the service unit. The server reaches GitHub through a proxy — give the assistant the same proxy:

```
sudo systemctl edit zam-server-update.service
# edit the file that opens
[Service]
Environment=HTTPS_PROXY=http://proxy.example:3128
```

**Windows: service start timeout.** The Windows service must reach "running" (opening databases with migrations, loading models) within the `max(1800 с, [update] start_timeout_s + 60 с)` start timeout — 1800 s by default; the update assistant waits `/health` for the new version up to `start_timeout_s`, and the service does not clear a long start before that. The service itself considers a start longer than that hung: it stops with an error and the assistant rolls back the update. A normal start takes a few seconds; for a long migration of large databases raise `start_timeout_s` (up to 7200 s).

**Linux permissions.** The assistant runs as root, so it trusts only root-owned files:

- the configuration file (`/etc/zeroaimemory/config.toml`), the installation directory (`/opt/zeroaimemory`), `zam-server` and the set's subdirectories in it, and all directories on the path to them — owned by root, without write permission for the group and others (`sudo chown root:root …`, `sudo chmod go-w …`);
- the data directory — owned by the service user (`User=` in its unit) and that user's group, not root (`sudo install -d -o zam -g zam /var/lib/zeroaimemory`; the directory already exists — `sudo chown -R zam:zam /var/lib/zeroaimemory`). The assistant checks this before stopping the service; a different owner results in "failed" with a command. The assistant writes files in the data directory with that user's permissions and does not open the databases.

Otherwise the assistant refuses to work and writes the reason to the journal (`sudo journalctl -u zam-server-update -n 50`). The commands of the "Linux" section create everything as needed. Keep the `[update]` and `data_dir` keys in `config.toml`: the assistant does not see the service environment (`Environment=ZAM_…` in its unit). It keeps the download and the previous files in `/opt/zeroaimemory/.update/` (accessible only to root); the installation volume needs free space of at least three times the size of the set archive. Before stopping the service the assistant checks the space for the replacement (new files, a copy of the replaced ones and a 64 MiB reserve); if there is not enough, the result is "failed: not enough space on volume …" and the service was not stopped.

The assistant and the tuning units (`-recover`, `-rescue`) run in a systemd sandbox — one for all three units:

- write access — only to the installation directory, the data directory, the `[vault] master_key_file` directory outside the data (with `-`: the path may not exist) and `/etc/systemd/system` (units during a version replacement); everything else is read-only (`ProtectSystem=strict`, writing outside gives "Read-only file system"); `/home`, `/root` and `/run/user` are hidden (`ProtectHome=yes`), and if the assistant's path lies there — read-only (`read-only`). `[backup] dir` is not needed by the assistant: the server takes the copy before the update, and the service unit `service install` adds `[backup] dir` outside `data_dir` in `ReadWritePaths` (with `-`) as the key directory;
- `UMask=0022` (new kit directories, for example `lib/…`, are readable by the service), `NoNewPrivileges`, `PrivateTmp`, `PrivateDevices`, deny kernel modules, its settings and journal, cgroup, clocks, hostname, namespaces, realtime, setuid files, `MemoryDenyWriteExecute`, network only to `AF_UNIX AF_INET AF_INET6 AF_NETLINK` (GitHub and name resolution), syscalls — `@system-service`, a denied call — error `EPERM` (and rollback), not a crash;
- Permissions (`CapabilityBoundingSet`): `CAP_SETUID CAP_SETGID CAP_KILL CAP_CHOWN CAP_DAC_OVERRIDE CAP_DAC_READ_SEARCH CAP_FOWNER` — work in the data directory as its owner and child `zam-server rollback`; on systemd up to 256 (Debian 12, Ubuntu 22.04/24.04, RHEL 9) there is also `CAP_SYS_ADMIN`: without it PID 1 does not let `systemctl` from root run and restart units. The `service install` version is taken from `systemctl --version`; if it cannot be determined, `CAP_SYS_ADMIN` is left and it writes "warning: systemd version not determined …". If you change the systemd version, repeat `service install`.

An honest boundary: the update helper by design writes systemd units and calls `daemon-reload`, so its compromise still gives root through PID 1. The sandbox prevents accidental and indirect damage: writes outside the three directories and `/etc/systemd/system`, planted symlinks in system directories, kernel modules, `ptrace`, remounting. The systemd assessment is `sudo systemd-analyze security zam-server-update.service` (and `-recover`, `-rescue`). If a child process of the helper breaks on your system (`journalctl -u zam-server-update`), relax the sandbox with an addition (`sudo systemctl edit zam-server-update.service`, the same for `-recover` and `-rescue`; additions survive updates): first `MemoryDenyWriteExecute=no`, then an address family restriction: an empty `RestrictAddressFamilies=` string removes it (`AF_NETLINK` in the list — for name resolution with `AI_ADDRCONFIG`).

**If the update did not go through.**

- The helper did not pick up the request for 10 min — the server cancels the task itself: result "failed: the update helper did not pick up the request for 10 min" with a hint, the button is available again. The 10 min are counted from step `requested` — after the data directory copy is taken, not from pressing "Update". On Linux a common cause is that the helper refused (permissions above, configuration cannot be read). The request remains, the path unit restarts the helper until systemd hits the start limit, and after that it stops watching requests. Fix the cause (`sudo journalctl -u zam-server-update`, `<data_dir>/update/update.log`), then restore the path unit:

  ```
  sudo systemctl reset-failed zam-server-update.path zam-server-update.service
  sudo systemctl start zam-server-update.path
  ```

  More than 10 min have passed since step `requested` (the copy is already taken) — the task is already cancelled: press "Update" again. The server has no timer — it cancels the task on start, on opening and polling the "Update" page, and on "Check now".

- The helper picked up the task and went silent (the process was interrupted) longer than `start_timeout_s` + 3 h — the server also cancels it: "update task interrupted: the helper reported no progress since <time>; check the service and <journal>".
- While a task is running, a second one does not start: the button reports that one is already running and from what moment the task will be considered hung.
- The progress of the last task and the path to the helper journal — `zam-server update status --config <config.toml>`. The helper journal is `<data_dir>/update/update.log`.
- Linux: the helper was stopped (`sudo systemctl stop zam-server-update.service`, system shutdown): before replacing files it starts the service again, result "failed: interrupted by signal …"; after replacement — it rolls back: restores the files and waits `/health` for the previous version up to `start_timeout_s`. For this it has a `TimeoutStopSec` unit timeout — `start_timeout_s` + 60 min for the base rollback + 5 min of margin (`service install` sets it in seconds, the default is 80 min, the kit sample is 4800 s); if it did not make it in time and was killed — the task is completed by `-rescue` (below, "If the update was interrupted"); you raised `start_timeout_s` — repeat `service install` (the server will warn in the journal at startup if the helper unit timeout is less than needed). The base rollback (`zam-server rollback`) the helper waits up to 60 min, longer — it stops it, result "failed" with advice to roll back the bases manually. The helper's child processes (`systemctl`, `zam-server rollback`) run in their own process group: Ctrl+C and an SSH disconnect when starting the helper from the console do not interrupt them.
- The "Update" page waits for the server until it responds; if it does not respond for 20 min, the page suggests what to check (`zam-server update status`, the helper journal, `journalctl -u <name>-update`).

**Rollback via the button.** If the new version does not respond to `/health` within `start_timeout_s` or the service fails at startup, the helper rolls back on its own: it stops the service, restores the databases to the pre-migration copies if the new version managed to update them (`zam-server rollback` with the new binary), restores the previous files, starts the previous version, and verifies `/health`. The result is "rollback: <reason>". A failure before the files are replaced (startup, checksum verification) leaves the service untouched or starts it again, and the result is "failed". If the rollback itself also fails, the "failed" result lists what did not succeed. In that case roll back manually:

- The previous files and their manifest `rollback.json` — in `/opt/zeroaimemory/.update/rollback-<version>/` (Linux) or `<data_dir>\update\rollback-<version>\` (Windows). The exact path to the manifest is in the helper journal line "file replacement X → Y; rollback manifest — …" and in the reason of the cleared stuck task. Only one copy is kept — that of the last replaced version. Manually, with the service stopped: for each path in the `replaced` manifest list, copy from `rollback-<version>/<path>` to `<installation-directory>/<path>`, and delete the files in the `added` list from the installation directory (paths are relative to the installation directory). On Linux, then run `sudo <installation-directory>/zam-server service install` with the previous keys.
- Databases — `zam-server rollback` (below, "Rollback by command"). If the migration copies belong to user databases with different schemas, the helper does not roll back the databases — this is done manually.
- The data directory copy taken before the update — its name appears in the task result ("pre-update copy:
  <name>") on the "Update" page and in the `zam-server update status` output, the `backup` field — in
  `zam-server update status --json`) and in the "Audit" (`server.update.result`, `server.backup` with `by: update`). On the "Copies" page it is the latest one by time before the update started. `zam-server restore` restores it.

**By command.** `zam-server update` — the same from the console:

```
zam-server update check --config <config.toml> [--json]     # current and available versions from GitHub releases
zam-server update status --config <config.toml> [--json]    # latest task progress (status.json) and helper log
zam-server update apply --config <config.toml> --to <version> [--service <name>] [--install-dir <directory>] [--no-service]
zam-server update apply --config <config.toml> [--service <name>] [--install-dir <directory>] [--no-service] --recover [--restart] [--force-rollback]
```

- `update check` — exit codes: 0 — verified, 1 — verification error or verification disabled.
  (`[update] check = false`). `--json` — `{enabled, checked_at, next_at, error, available, newer_without_asset}`.
- `update status` — exit codes: 0 — there is a task or no updates yet, 1 — error (configuration cannot be read). `--json` — `status.json` as is, no task — `null`. The server and the helper write `status.json` under the lock `status.lock` next to it (an empty file): one side's progress does not overwrite what the other has recorded.
- `update apply --to <version>` — the same steps as the button, but without a data directory copy (take one yourself: `zam-server backup`) and without querying the server. On Linux — as root (`sudo`), with the same configuration as the service. The service by default is `zam-server` (`--service` — a different name). On Windows — from an administrator console. `--install-dir` — the installation directory (by default — the directory of this `zam-server`). `--no-service` — the server is not running as a service: it must be stopped, the helper replaces the files and does not start it. Exit codes: 0 — updated, 1 — other (rollback, failure, refusal). The result is the same as for `update status`.
- `update apply --request` is invoked by the update helper itself (the systemd unit or the server on Windows). It is not needed manually.
- `update apply --recover` — finishing an interrupted update (below, "If the update was interrupted").

**If the update was interrupted.** Before each replacement step (stopping the service, replacing files, units, starting the new version, rollback, confirmation) the helper writes an intent record `pending.json` and deletes it after the task result. Linux — `<installation-directory>/.update/pending.json` (permissions 0600, directory 0700, root only), Windows — `<data_dir>\update\pending.json` (SYSTEM and administrators only). A record left in place means the helper was interrupted mid-task (power loss, `kill`, crash): the installation files may be mixed. A record owned by another user or writable by others is not used (a warning is logged). Finish the task:

```
zam-server update apply --config <config.toml> [--service <name>] [--install-dir <directory>] --recover [--restart] [--force-rollback]
```

- What the finishing does — based on the step in the record and the task result in `status.json`: interrupted before the files were replaced (and at the replacement step if the rollback manifest has not been written yet: it is written before the first replacement) — result `failed`, files untouched. Mid-replacement or mid-units — the previous files are restored from the manifest `rollback-<version>/rollback.json` (the copy directory is next to the record), each copy is verified by size and SHA-256 before the first restore. After the new version has started — roll back the databases to this task's migration copies (with the new binary), restore the files, restore the previous units. If the new version has already responded to `/health` — result `done`. `zam-server(.exe)` is written last during replacement and first during restore.
- The task is already final (the server removed it as hung — the new version may have been running for hours) — the new version remains, databases are not rolled back: write "error: …" to the journal with command `--recover --force-rollback`, and the entry is deferred to `pending.json.held`. `--force-rollback` picks it up and rolls back (data written after the update will be lost). The same applies if the helper dies after already writing the rollback result: a repeated database rollback would overwrite data from the previous version.
- Without `--restart`, the service does not manage finalization (the server must be stopped). With `--restart`, it stops the service, finalizes, starts it, and waits for `/health` of the previous version (result `rolled_back`). On Linux — as root (`sudo`), on Windows — from an administrator console. If the server is not a service — `--no-service`.
- Codes: 1 — only if installation files are not brought to a consistent state (a copy of the previous file is corrupted — "copy <path> is corrupted: file restoration not started, installation files not touched — do not start the server", databases are not rolled back in this case; restoration failed, the rollback manifest cannot be parsed at any step, or is missing after file replacement — "rollback manifest <path> … installation files … may be mixed — do not start the server"): the entry remains, restore the previous version set manually (see the "Manual" section). Any other result — 0: no entry; the helper is running ("helper is running"); configuration cannot be read or permissions fail validation (line "error: …"); the entry is corrupted (not JSON, foreign format) — it is deferred to `pending.json.bad`, and "error: …" is written to the journal; the entry is not trusted (different owner, written by another) — "warning: …", the entry remains.
- Any `update apply --to` and `--request`, upon acquiring the helper lock, first finalizes the found entry (the service — with stopping and starting it). If finalization fails, the update does not begin.
- The Windows service finalizes the entry itself at startup, before the server (a long database rollback — up to 70 minutes in the "Starting" state). If the previous `zam-server.exe` is returned instead of a running one, the service stops with an error (code 3), and the service manager starts the previous version after 10 seconds. If finalization is not performed (configuration cannot be read, permissions fail validation, the entry is corrupted or not trusted), the service starts, and the reason is in `<data_dir>\logs\zam-server-service-error.log`. While the service is running, it checks once per minute: the update task is not completed, the entry is in place, and the helper is not running — it starts `update apply --recover --restart` itself. If the entry does not change after finalization, it retries with a doubling pause — up to one hour.
- `zam-server serve` from the console does not start with such an entry and names command `--recover`. If the entry is corrupted or not trusted, the server starts, but first prints "warning: …" with the entry path and the same command.
- Linux finalizes the entry itself using finalization units ("Helper units on Linux"): `zam-server-update-recover.service` — before every service start (after reboot, on `systemctl start`, and on restart), `zam-server-update-rescue.service` — immediately if the helper died within the same boot (then it starts the service and waits for `/health` of the previous version). Their journals are `sudo journalctl -u zam-server-update-recover -b` and `sudo journalctl -u zam-server-update-rescue -b`. The service does not start with "Dependency failed" — `-recover` exited with code 1 (files are inconsistent, see "Codes" above). `service uninstall` during the update waits for the helper result, `-rescue`, and `-recover`. If entry `pending.json` remains after that, finalize it manually: `sudo <installation-directory>/zam-server update apply --config <config.toml> --no-service --recover` (`--no-service`: the service is already removed — units are not reinstalled).
- A task removed by the server as hung names the finalization command in the reason ("Update" page, `update status`). The finalization journal is `<data_dir>/update/update.log`.

**Trust.** The helper takes the set only from GitHub via `https://` (`[update] api_url`) and verifies it by size from the GitHub API and by the `SHA256SUMS` of the release. There is no release signature: trust is the same as with a manual download from GitHub. The helper takes only the version number from the server request and reads the release itself — the service user (`zam`) cannot substitute their own file. The `zam` client trusts its memory proxy: it takes `zam` from it and verifies the checksum reported by the server — the same as when installing from it ("Agent connection").

**`zam` clients.** `zam` (since 0.0.33-m8.9) updates from its memory server (`/downloads/zam/<platform>`): on its own at the start of the agent session or on command. Builds are released for `windows-x64` and `linux-x64`. On others (macOS, arm64) there is no auto-update, and `zam update` responds "Y is available, but no zam builds are released for this platform — update manually" (code 0).

- `zam update` — check the server version (`/health`) and update to it: download next to `zam` into `zam.new.<pid>` (up to 64 MiB), verify the SHA-256 checksum against the one reported by the server, check its `--version` (the version must be newer), replace the file. Result: "zam updated: X → Y". If the server is not newer: "zam X is up to date (server Y)". A client newer than the server is not downgraded. The address is the same as for other commands, no token is required.
- `zam update --check` — check only: "Y is available: zam update".
- **On its own at session start.** The `session-start` hook sees the server version in its responses. If the server is newer, `zam update --background` runs in the background: no more than once per hour per version, one update at a time. At the next start, a line appears: "ZeroAIMemory: zam updated to Y" or "ZeroAIMemory: failed to update zam to Y (<reason>) — zam update" (for Claude Code — a message to the user, for Codex and Kimi Code — the first hint line). The reason is one of: network, checksum, version, file replacement, other.
- **Disable auto-update:** the `ZAM_AUTO_UPDATE=0` variable (or `false`, `no`, `off`) or in `~/.zeroaimemory/config.toml`:

  ```toml
  [update]
  auto = false
  ```

  Any one of the two is enough. `zam update` works manually even when auto-update is disabled.
- `zam` from a build directory (`target/debug`, `target/release`) is a developer build: it does not update on its own, and `zam update` refuses (exit code 1). `zam update --force` — update anyway.
- The directory with `zam` must be writable for you (as when installing from "Agent Connection"), otherwise: "failed to update zam … (file replacement)". On Windows, a running `zam.exe` is moved to `zam.old.exe` (if busy — `zam.old-<n>.exe`). The next `zam update` that receives a server response (including "up to date" and `--check`) deletes deferred copies and abandoned downloads older than one hour. Background auto-update is also a `zam update`, but it runs only when the server is newer.
- **`zam` is broken or missing.** If neither placing the new file nor restoring the previous one succeeded, `zam update` writes what to do: "zam.exe is missing — restore it: rename <path to the deferred copy> to zam.exe" (the previous `zam`: `zam.old.exe` or `zam.old-<n>.exe`. The downloaded new file also remains nearby). The same can be done manually — if `zam.exe` is missing and `zam.old.exe` is present. Or reinstall `zam` using the commands on the "Agent Connection" page.
- The result of the last update is `~/.zeroaimemory/update.json`. `zam status` shows the client version: `Клиент:   zam X` (and `— доступна Y: zam update` if the server is newer).
- WebUI "Update" → "zam clients": machines (name — `ZAM_MACHINE`, if absent — computer name), `zam` versions, platforms, and last request time. A client older than the server is marked "will update at session start". The list is kept in the server memory: after a restart it is repopulated. `zam` older than 0.0.33 does not report its version and does not appear in the list.

**Manually.** This is how the server is updated when not using the service and how servers up to 0.0.33 are updated (the first transition to 0.0.33). Steps: copy the data directory (`zam-server backup` — on a running server; manual copy — only after stopping), stop the server, replace the distribution files (do not touch the configuration or data directory), start: database migrations are applied automatically, a file copy is created before migration.

**First — copy the data directory before updating.** Preferably `zam-server backup` from the previous distribution (since 0.0.11-m6; the server does not need to be stopped): each database copy is consistent and verified — exit code 0 means the SHA-256 checksums from `manifest.json` matched (see "Moving to another machine", step 1):

```
zam-server backup --config <config.toml>                    # directory <data_dir>/backups/<time>/
zam-server backup --config <config.toml> --dir <directory>    # or --zip <archive>.zip
```

`zam-server restore` version 0.0.11-m6 and later restores it. It cannot be used to roll back to a version before 0.0.11-m6 (see "What a rollback loses" below). The Vault master key is not included in the copy.

Manual catalog copy (server older than 0.0.11-m6 or when a file-level copy is needed) — only with the server stopped, databases together with `-wal` and `-shm`. Do **not** check it with `du -sh`: on ZFS and Btrfs with compression it reports disk usage rather than file size (during testing of 0.0.12-m6.5 — 251 KB for a 503 MB catalog), and a copy on another filesystem looks like "the wrong size." Compare file sizes — `du -sh --apparent-size <directory>` (GNU coreutils) on the original and the copy — or the list and sizes of all files (databases, attachment blobs, and so on):

```bash
# on Linux, compare sizes and relative paths. Empty diff output indicates a complete copy
find /var/lib/zeroaimemory -type f -printf '%s %P\n' | sort -k2 > orig.txt
find /backup/zam-data -type f -printf '%s %P\n' | sort -k2 > copy.txt
diff orig.txt copy.txt && echo 'копия совпадает'
```

Quick check of databases only — the same with `-name '*.db*'` instead of `-type f`.

```powershell
# on Windows, compare source and backup sizes. Length gives file size in bytes
(Get-ChildItem C:\ZeroAIMemory\data -Recurse -File | Measure-Object Length -Sum).Sum
(Get-ChildItem D:\zam-data -Recurse -File | Measure-Object Length -Sum).Sum
```

**Copies before migration.** Every database whose schema a new version updates is copied alongside itself: `system.db.bak-v<N>` and `users/<id>.db.bak-v<N>`, where `N` is the schema version before the update (the copy is made `VACUUM INTO`, on an HDD it takes seconds per hundred megabytes). The server does not delete copies: each subsequent schema update adds a copy with the new `N` (a copy of the same version is overwritten), so you need space for them equal to the size of the databases for each update. Delete copies manually once you are sure the new version works.

**Rollback by command (since 0.0.17-m7.4).** The command restores databases to these copies with `zam-server rollback` — on a stopped server, with the same release bundle that updated the databases (or a newer one):

```
zam-server rollback --config <config.toml> --to v26 --dry-run       # show only the plan
zam-server rollback --config <config.toml> --to v26 --yes           # restore user databases to bak-v26
zam-server rollback --config <config.toml> --to v26 --system v6 --yes   # also restore system.db to bak-v6
```

- `--to v<N>` — restores `users/<id>.db` user databases to copies `users/<id>.db.bak-v<N>`; `system.db` changes only with `--system v<M>` (schema numbers differ between databases: `system.db` has its own). If a database is already on schema N — the line is skipped.
- **Before the first change** the command checks all required copies (`integrity_check`, schema version, migration checksums, schema comparison against the program's reference) and the space for them; any problem — exit code 1 with reasons, the data catalog is left untouched. A database below N or without a copy (for example, a user created after the update — its database has no copy) — is also a refusal: move such a database out of `users/` yourself (a release with the old schema will not open it) and repeat.
- Without `--yes` (and without `--dry-run`) — a plan and exit code 1: lines per database and "everything written to these databases after <copy time> is lost" (see "What rollback loses"). `--json` — the same result in JSON.
- **Nothing is deleted:** current databases together with `-wal`/`-shm` are moved to `<data_dir>/backups/pre-rollback-<time>/`, the `bak-v<N>` copy is copied into place and kept for a retry; vectors of all databases are rebuilt from the cache on first start; the audit log records
  `server.rollback`.
- A failure midway (power loss, `kill`) — the catalog is marked as an unfinished rollback: the server and `zam-server backup` refuse ("rollback … not finished: repeat the same zam-server rollback command"); repeating the same command continues into the same `pre-rollback-…`.
- Then **replace the bundle files with the release on schema N** and start it — this `zam-server` would update the databases again on startup (the command output reminds you of this). Configuration — as for a manual rollback to the required release (below, "Rollback" for each transition).

The manual procedure ("How to insert a copy" below) remains for releases up to 0.0.17: their bundles are unknown to the `rollback` command.

**From 0.0.2-m1 to 0.0.3-m2** (vector index appears):

1. Download the models (`zam-server models fetch`, see "Models") — before or after the update: without them the server works as in M1, full-text only, and reports this.
2. The first opening of each database takes longer than usual: migrations user 0004–0006 (copy `users/<id>.db.bak-v3`, `system.db.bak-v1`), then a one-time background re-chunking of all notes with the new chunker (for 10k notes — about 30 s on an HDD; search and writes work during this time). Until a database is opened, its first query waits for the migration.
3. Then — full vectorization of all notes: M1 had no embedding cache, so every chunk goes through the model. Duration ≈ note volume in tokens / speed: CPU (bge-m3 int8) — about 700 tokens/s, i.e. roughly an hour per 2.5 million tokens (≈ 10k notes of 250 tokens each); GPU (RTX 3090, fp16) — 4–7k tokens/s. Progress — `GET /api/v1/index/status` and the "Index" section of the WebUI (queue), for search — `pending_count`. Until it finishes, vector search does not find everything; full-text search works immediately.
4. The first restart right after mass indexing may take 5–10 s before vector search is ready (Qdrant replays the journal), afterwards — 1–2 s.

**From 0.0.3-m2 to 0.0.4-m3** (journals, graph, Vault, concurrent access):

1. The first database open applies system migrations 0003–0005 and user migrations 0007–0012 (copies `system.db.bak-v2` and `users/<id>.db.bak-v6`). M2 solutions are registered in the registry at server startup (a single INFO line with the summary). When two users share one GUID, the first becomes the owner, the second solution is renamed under a new GUID, and an access request is filed against the original.
2. In the background, without interrupting search or writes: re-slicing notes with boundary strength taken into account (vectors are taken from the cache, inference runs only for changed sheets), graph edges derived from wiki links, secret rescanning, and backfilling `certainty` from frontmatter.
3. On first startup, the Vault master key `<data_dir>/master.key` is created. Save a copy of it separately from the data directory backup and exclude it from the backup, since backing up the directory together with the key exposes the Vault. To place the key outside the data directory from the start, set `[vault] master_key_file` before the first run (see "Vault").
4. The systemd unit from the package uses `TimeoutStopSec=90`. For NSSM, use `AppStopMethodConsole 90000` (see "Windows" and "Linux").

**From 0.0.40 to 0.0.41** (context blocks and delivery receipts):

1. Save a data backup, the configuration, and the previous package. Update the server through the WebUI, or replace the package files manually as described above. There are no database migrations.
2. Check the version in `GET /api/v1/health`. `zam` clients update from the server, and manually with `zam update`. Repeating `zam init` is not required. Proxy settings are preserved.
3. By default, the proxy uses the previous protocol. For an experiment on a separate test stand, see [Context blocks](https://github.com/ogoun/ZeroAIMemory/blob/v0.0.41/docs/api-compat.md#блоки-контекста-context_blocks_v2).

To roll back, remove `ZAM_CONTEXT_V2` from the proxy environment and, if you added it, remove the `dialogue_retrieval` parameter from the `[recall]` section or the corresponding server environment variable. Stop the server, restore the 0.0.40 package, and start the server with the previous data directory. Check the version and data reads. To roll back a client, replace it with the previous `zam`.

**From 0.0.38-m9.2 to 0.0.40** (M9.4: Clean Memory fixes, help v2, OCR, and shared Team memory): update with the WebUI button or by replacing the package files entirely. The package now includes the `models/ppocr-ru/` directory, which must be copied along with the other files so that OCR works offline. On first open, migrations `system.db` 0009 and database migrations 0029–0030 are applied. Copies `system.db.bak-v8` and `users/<id>.db.bak-v28` are created beforehand.

Existing scanned attachments are reprocessed and recognized in the background. The first pass can noticeably load the CPU. Workflows and threads are set with `[ocr] workers` and `[ocr] threads`, and if necessary you can temporarily disable OCR with `[ocr] enabled = false`. Already finished notes and text pages remain available during processing. Rolling back to 0.0.38 means `zam-server rollback --to v28 --system v8` and restoring the previous package, and everything written after the migration copies is lost.

**From 0.0.37-m9.1.1 to 0.0.38-m9.2** (M9.2 stage, "Memory proxy, stage 2". There are no migrations, and the instruction block remains the same v11): update the server with the "Update to 0.0.38-m9.2" button (above, "Button in the WebUI") or manually. `zam` on agent machines updates itself from the server (above, "`zam` clients") or with the `zam update` command. Repeating `zam init` is not required.
- After the update, the proxy mode remains the previous "Standard". "Token limit compression" and "Clean Memory" are enabled in the WebUI under "Solutions → Agent context" and take effect from the agent's next turn.
- After replacing `zam`, the proxy supervisor starts the new `zam proxy serve` on its own. There is no need to restart it manually.

To roll back to 0.0.37-m9.1.1, replace the files. The database is unchanged.

**From 0.0.36-m9.1 to 0.0.37-m9.1.1** (fixes from live testing of the memory proxy on Codex and Kimi Code. There are no migrations, and the instruction block remains the same v11): update the server with the "Update to 0.0.37-m9.1.1" button (above, "Button in the WebUI") or manually. `zam` on agent machines updates itself from the server (below, "`zam` clients") or with the `zam update` command. Repeating `zam init` is not required.
- The memory proxy enabled for Codex now records Codex usage, calls, and responses. In 0.0.36-m9.1, these were empty for Codex accessed through ChatGPT. Codex usage rows from the 0.0.36-m9.1 period remain zero.
- If `zam proxy status` shows the old line "Agent … switched to direct path" after an emergency fallback and the proxy for the agent is already disabled, `zam proxy disable <agent>` clears the flag without touching the agent settings.
- In projects with Codex, a repeat `zam init --agent codex` (optional) warns if Codex does not trust the project: without trust it does not load hooks and memory MCP from `.codex/`.

Rollback to 0.0.36-m9.1 by replacing files: the database is unchanged.

**From 0.0.35-m8.10 to 0.0.36-m9.1** (stage M9.1 "Memory proxy, stage 1" and project rules, user database migration 0028, instruction block unchanged — still v11).

1. **Before updating — the `rules/` folder in every solution.** Starting with 0.0.36, the root `rules/` folder of a solution workspace holds the **project rules**: its notes are delivered to the agent at the start of every session of that project under the "Project rules" section (right after Rules and, like Rules, outside the digest budget), and for an agent without `rules.agent_write` rights ("Administration → Settings" → "Agents can write to Rules") writing to it is blocked: 403 with a hint to offer a rule as a candidate. Check what is in it in every solution: `memory_tree solution:/rules` or `zam tree solution:/rules` from the project catalog, or the WebUI tree. If it holds rules for the agent, rename the folder before updating. Folders with other names (`правила/`, `Rules/`, `rules-old/`) do not become project rules and are not migrated on their own: move the notes you need into `rules/…` in the WebUI ("Rename/move").
2. Using the **"Update to 0.0.36-m9.1"** button (above, "Button in WebUI") or manually (above, "Manually"). `zam` on agent machines updates itself from the server (above, "`zam` clients") or with the `zam update` command. `zam init` does not need to be repeated.
3. **Migration 0028.** On first opening of each user database — `0028_proxy_steps.sql` without a rebuild: new tables `session_steps` (memory proxy session steps), `model_usage_daily` (daily model usage), `usage_batches` (keys of accepted usage batches), `agent_quota` (latest agent quotas), column `sessions.last_step_at` and partial index `sessions_open_root`. Existing tables and their indexes are unchanged. Before it, take a `users/<id>.db.bak-v27` copy. `system.db` is unchanged: the proxy default (`settings` `proxy.default_enabled`) and project modes (`user_settings` `proxy.project.<GUID>`) are stored as strings without migration. No new `config.toml` keys.
4. **The memory proxy is disabled by default:** after updating, agents call the model API directly as before. A person enables it on the agent machine — `zam proxy enable` (or `zam init … --proxy on` when connecting a project). `zam init` without `--proxy` follows the administrator flag "Memory proxy: enable when connecting a project" ("Administration → Settings", off by default). See the README, "Memory proxy" for what the proxy does, the `zam proxy …` and `zam usage` commands, monitoring, and emergency fallback. Without an agent proxy the memory proxy calls the API directly. If an agent proxy is set, only HTTP(S) proxies are supported: the agent with a SOCKS proxy `zam proxy enable` does not enable it (an already enabled one gets a 502 response if the proxy sees the same proxy — `zam proxy disable <agent>`).
5. The **WebUI** is included in the package: after replacing files, reload any open tabs. New: "My solutions" (for administrators — "Solutions") → "Agent context" (project mode, only "Normal" available in this version), "Sessions" — model usage by steps and over 7 days, the proxy flag under "Administration → Settings", the "Memory proxy" section on "Agent connection". The description of the "Agents can write to Rules" flag now also mentions project rules. Each solution in the tree has a "Rules" item (project rules), an open rule note has "To project…" and "To shared", and in "Proposals" the candidate target is shown ("Shared (Rules)" or "Project «…»").
6. **Rollback to 0.0.35-m8.10.** Server 0.0.35 does not open a version 28 database. Procedure:
   1. Before stopping, resolve any pending candidates for project rules ("Proposals" → "Rules"):
      Server 0.0.35 does not know the candidate target and will write an accepted candidate to shared Rules after rollback.
   2. Stop the server. User databases — one of two approaches:
      - **`bak-v27` copy** with the command from this package (above, "Rollback by command"; everything written to
        databases after the update — notes, journals, proxy steps — is lost):

        ```
        zam-server rollback --config <config.toml> --to v27 --dry-run
        zam-server rollback --config <config.toml> --to v27 --yes
        ```

      - **without loss** — manually, with the server stopped and **on a database copy** (a SQL error
        corrupts the database; `DROP COLUMN` requires SQLite 3.35 or later). Take the copy after a normal
        shutdown: there must be no `users/<id>.db-wal` next to the database (if one remains after a crash —
        open the database in `sqlite3`, run `PRAGMA wal_checkpoint(TRUNCATE);`, and close it;
        you cannot simply delete `-wal` — data written to it will be lost). In each copy
        `users/<id>.db` delete objects 0028 and restore the schema version:

        ```sql
        DROP TABLE session_steps; DROP TABLE model_usage_daily; DROP TABLE usage_batches;
        DROP TABLE agent_quota; DROP INDEX sessions_open_root;
        ALTER TABLE sessions DROP COLUMN last_step_at;
        DELETE FROM zam_migrations WHERE version = 28;
        PRAGMA user_version = 27;
        ```

        Verify — `PRAGMA integrity_check` (`ok`); then close `sqlite3`, replace the database
        with this copy, and delete the `-wal` and `-shm` files of the previous database: the WAL journal is not tied to
        the database file, and SQLite would apply it to the copy. The proxy steps and expenditure are lost in the process,
        everything else stays as before.
   3. Replace the kit files with 0.0.35-m8.10 and start the server.

   After the rollback, the project rules remain ordinary notes in the `rules/` folder of the solution: the digest does not expose them, and the agent again has write access to them. The server 0.0.35 does not read the `proxy.*` lines in `system.db`. `zam` does not downgrade itself on agent machines: the enabled proxy still forwards agent requests but does not record steps (the server has no `memory_proxy` flag) — if it is not needed, run `zam proxy disable` on those machines.

**From 0.0.34-m8.9.1 to 0.0.35-m8.10** (stage M8.10 "Refinement after 0.0.33"; no schema migrations, the instruction block is the same v11). From 0.0.33-m8.9 — the same: the server did not change in 0.0.34-m8.9.1.

1. **Via the button** "Update to 0.0.35-m8.10" (above, "Button in WebUI"); manually — as usual (above, "Manually"). `zam` on agent machines updates from the server on its own (above, "`zam` clients") or with the `zam update` command.
2. **Linux.** The new units — the assistant sandbox and the refinement units `-recover` and `-rescue` (above, "Assistant units on Linux", "Permissions on Linux") — the new version writes them itself during the file replacement step, `service install` is not needed manually. The first transition is still without refinement: assistant 0.0.34 does not keep `pending.json` intent records — restore an update interrupted mid-replacement manually (above, "Rollback on button update"); the refinement ("If the update was interrupted") takes effect from the next update.
3. **Windows.** The button updates the service as usual: assistant 0.0.34 does not check directory permissions. After the update, run `"<path>\zam-server.exe" service install --name <name> --config <config.toml>` once in an administrator console and restart the service (`service stop` and `service start` with the same `--name`): `service install` closes the installation and data directories from writing and `config.toml` (above, "Windows", "Directory permissions"). Before that, the update button is not available: the service writes WARN at startup, `zam-server doctor` — `acl:*` errors, the "Update" page prints this command. After `service install` the data directory is accessible only to SYSTEM and administrators: a console without elevation loses access to data — run `zam-server doctor`, `zam-server backup` and `config.toml` editing in an elevated PowerShell. Do not click the Explorer "Continue" button ("you do not have permissions to access this folder"): it adds your account as an explicit entry and reopens the directory. Recommended locations — installation `C:\Program Files\ZeroAIMemory`, data `C:\ProgramData\ZeroAIMemory`; from a user profile (`C:\Users\<name>\…`) the button update is unavailable until migrated.
4. **Document parsing after the first start.** Attachments that did not fit the parsing deadline (`failed: parse_timeout`), and those only partially parsed by the deadline, the server re-parses on its own — once, on the first opening of each database (the journal shows "document parsing deadline exceeded: N documents are being re-parsed"). While this spike is running, parsing processes are busy, and new attachments are indexed behind them. A file that missed the deadline is now parsed two more times, with deadlines ×2 and ×4 (above, "Parse again").
5. **`[docs] preview_workers` — 2** (was 1): document import no longer occupies the process needed for preview. Peak memory usage of worker processes — `(workers + preview_workers) × worker_memory_mb`, 8 GiB by default instead of 6 GiB (the preview process is started on demand). An explicit `preview_workers = 1` in `config.toml` is preserved — remove the line (or set 2) if the machine has enough memory.
6. **Local model assistance** is now enabled by default for everyone who has a model connected. If you disabled it yourself — disable it again: "Local models" tab → "Assistance for agent requests" → "Disabled". The default for everyone is "Administration → Settings".
7. **Local models.** On first start the server moves each user's connections into the "Local models" list (once, without schema migration; Vault entries are not copied): `works.model` — "Work model", selected for explanations, drafts, Rules candidates and cleanup; own `preprocess.model` — "Help model" at the help for the agent request (matches the work connection in all fields — one connection); if there is no own one, help also gets "Work model". A paused executor without a connection falls back to "Work model" or is cleared. Nothing needs to be configured: the "Local models" tab shows the same models for the same tasks. Model connection, "Model tokens" and the call journal moved from the "Internal jobs" page, and help for the agent request moved from "Agent connection" to the "Local models" tab.
8. **Codex.** In every project with Codex, run `zam init --agent codex` again: it will write the memory server into the project's MCP `.codex/config.toml` (above, "Agent connection", "Codex"; Codex reads this file only in a trusted project). If the server is already in `~/.codex/config.toml`, nothing is written to the project.
9. **Rollback to 0.0.34-m8.9.1** is manual, by replacing files (the button does not downgrade the version; above, "Manually"), database schemas are the same. The previous `works.model` and `preprocess.model` are intact: the old server sees connections as they were at the time of the move; connections added or changed in 0.0.35, and task assignments, are invisible to it, and a paused executor is visible only if it is the only one. Help for users is "as on the server" and is turned off again after rollback — anyone who needs it can enable it under "Agent connection". Linux: the finalize units remain (no harm: without an intent record they are not started). To remove them:

   ```
   sudo systemctl disable zam-server-update-recover.service
   sudo rm /etc/systemd/system/zam-server-update-recover.service /etc/systemd/system/zam-server-update-rescue.service
   sudo systemctl daemon-reload
   ```

   From `--name <name>` — `<name>-update-recover.service` and `<name>-update-rescue.service`.
10. **Going back to 0.0.35 after a rollback:** the connection move does not run again (the list already exists) — if
    after the rollback you edited a connection in 0.0.34, assign the connection again under "Local models".

**From 0.0.33-m8.9 to 0.0.34-m8.9.1** (urgent client fix; no migrations, the instruction block is the same v11): the server — via the "Update to 0.0.34-m8.9.1" button (above, "Button in WebUI") or manually; `zam` on agent machines updates itself from the server (below, "`zam` clients") or with the `zam update` command; `zam init` does not need to be repeated. The new `zam` connects to the memory server directly and does not take a proxy from the environment: hooks run in an agent environment with a proxy (for example, Codex with `~/.codex/.env`) no longer reach the server on the local network through an external proxy ("CONNECT proxy failed: proxy server responded 503", "hook timed out"). The server address in `NO_PROXY` is no longer needed for `zam`. A memory server behind a reverse proxy (Traefik) is still specified by its address in `url`. Rollback to 0.0.33-m8.9 — by replacing files.

**From 0.0.32-m8.8.3 to 0.0.33-m8.9** (the M8.9 stage "One-click update" and fixes for known issues; no migrations, the instruction block is the same v11):

1. Copying the data directory and replacing the files of the server package — manually, as in the previous release (0.0.32 has no button); `zam-server doctor --config <config.toml>` before and after — exit code 0. The new configuration keys are optional, defaults apply without them: `[update]` (see `config.example.toml`) and `[search] vector_timeout_ms` (15,000). Release checks are enabled by default: the server contacts `api.github.com` once every 6 hours. If there is no internet access or it is not needed — `[update] check = false`.
2. Linux: after replacing the files, run `sudo /opt/zeroaimemory/zam-server service install --config /etc/zeroaimemory/config.toml` once (with the same `--name` and `--user` as during installation) — the `zam-server-update.path` helper and `zam-server-update.service` units will appear. Check the permissions (above, "Permissions on Linux"). Windows: nothing needs to be done for a service installed with `--config`; without `--config` — run `zam-server service install --name <name> --config <config.toml>` once from an administrator console and restart the service (the "Update" page will show the command).
3. `zam` 0.0.32 cannot update itself: replace it manually on agent machines one last time (the "Agent connection" commands). After that `zam` updates itself from the server. The old `zam` works with the new server as before, but does not appear in the "zam clients" list.
4. The timeout for the local query-parsing model (`preprocess.budget_ms`, "Agent connection") is now 30–300 s, 30 s by default. A saved value below 30 s is read as 30 s. The query hook needs a 330 s timeout. `zam` 0.0.33 raises its hook timeouts in the agent files itself on the first session start (a copy is in the project's `.zeroaimemory/cache/backups/`, and in Kimi Code it is `config.toml.bak-zam` or `config.toml.bak-zam-<label>`). The new timeouts take effect from the agent's next session. Commit the raised `.claude/settings.json` and `.codex/hooks.json` so that everyone on the project gets the new timeouts. `zam init` is only needed if the digest starts with the line "the ZeroAIMemory hook timeouts on the agent are still old …" with the `zam init` advice (the file is read-only or changed during the write; if the session timeouts did not stick, the raise will happen on the next start without `zam init`). For a line about a user-level file or a project file, a link outside the project, fix the timeout manually (see the "Hook timeouts" section). Server wait timeouts have become more generous (the result is no longer lost due to a timeout): `[recall] max_timeout_ms` 30 000 and `timeout_ms` 2000, `[works] call_timeout_s` 1800 and `check_max_min`
   60, `[read] focus_timeout_ms` 1000 and `focus_timeout_max_ms` 3000, `[code] rank_timeout_ms` 5000, `[docs] timeout_ms` 600 000. Old values written explicitly into `config.toml` (and saved in the WebUI internal-settings) override the new defaults. Remove them unless you changed them on purpose (only `focus_timeout_max_ms` is set below 1000 — the default focus timeout equals it, and the server starts). Linux: the helper unit gets the new `TimeoutStopSec` on `service install` from step 2.
5. The WebUI is included in the package. After replacing the files, reload the open tabs — "Update" will appear under "Administration".
6. **Roll back** to 0.0.32-m8.8.3 by replacing the files (the same schemas apply). Remove the `[update]` section and the `[search] vector_timeout_ms` key from the configuration if you set them (and `ZAM_UPDATE__*`, `ZAM_SEARCH__VECTOR_TIMEOUT_MS` from the service environment). The previous server does not know them and will not start. Linux: the previous `service uninstall` does not know the helper units — `sudo systemctl disable --now zam-server-update.path`, delete `/etc/systemd/system/zam-server-update.path` and `/etc/systemd/system/zam-server-update.service`, then `sudo systemctl daemon-reload`.

**From 0.0.31-m8.8.2 to 0.0.32-m8.8.3** (refinements, no migrations, the instruction block is the same v11): replace the files of the server package and `zam` on the agent machines, as in the previous release. `zam init` does not need to be repeated. Update both the server and `zam`. The new server stores the subagent result up to 8000 characters (it was 2000) and provides a link to it in "Past runs" with the ready-made `zam read s:…` command. The new `zam` passes the subagent's task title and does not truncate a long result to 2000. The old `zam` works with the new server as before. Roll back to 0.0.31-m8.8.2 by replacing the files.

**From 0.0.30-m8.8.1 to 0.0.31-m8.8.2** (fixes, no migrations, the instruction block is the same v11): replace the files of the server package and `zam` on the agent machines, as in the previous release. `zam init` does not need to be repeated. Update both the server and `zam`. The new `zam` in Kimi Code gives one result line per subagent and returns it with the next query. The new server does not let a partial subagent snapshot overwrite the full one, adds a link to the full result in "Past runs", and does not present a subagent snapshot as an interrupted run. Roll back to 0.0.30-m8.8.1 by replacing the files.

**From 0.0.29-m8.8 to 0.0.30-m8.8.1** (fixes, no migrations, the instruction block is the same v11): replace the files of the server package and `zam` on the agent machines, as in the previous release. `zam init` does not need to be repeated. After the server update, the startup digest and the package for the subagent are built again within the hook timeout (the `recall: сервер не принял timeout_ms` lines in `hooks.log` will disappear). Roll back to 0.0.29-m8.8 by replacing the files.

**From 0.0.28-m8.7 to 0.0.29-m8.8** (stage M8.8, "Handing off work from the subagent", no migrations, the instruction block is the same v11):

1. Copy the data directory and replace the files of the server package and `zam` on the agent machines, as in the previous release. The database schemas do not change, and `zam-server doctor --config <config.toml>` before and after is code 0. `[recall] handoff_tokens` defaults to 600 (it was 400): the "Past runs" section now carries subagent lines. A value you set yourself works as before.
2. After the update, run `zam init` in each project: the `SubagentStop` hook and the delegation tool matchers will be added (see "Subagent result"). In Codex, the changed hooks wait for confirmation in `/hooks`. In Kimi Code the hooks are shared — `~/.kimi-code/config.toml`. The new client keys `[hooks] subagent_handoff` and `subagent_min_actions` are optional.
3. The WebUI is included in the package. After replacing the files, reload the open tabs — a "Subagents" section will appear on the session card.
4. **Rollback** to 0.0.28-m8.7 — by replacing files (the schemas are the same). Subagent results in snapshots stay in the database, and the old server does not show them. The `SubagentStop` hook is unknown to the previous `zam`: it exits with code 0 and an error line in stderr, and does not block the agent. The hook entry in the agent settings can be removed manually.
5. Mixed versions: `zam` 0.0.29 with server 0.0.28 — the main agent receives the summary lines (they are assembled on the agent machine), but the server has no summaries: the `memory_read s:…` link shows "not found", "Previous work" and the WebUI show no subagents. `zam` 0.0.28 with server 0.0.29 — no subagent summaries.

**From 0.0.26-m8.5 to 0.0.27-m8.6** (M8.6 stage "Document import and export"; no migrations):

1. Copy the data directory and replace the server package and `zam` files on agent machines — same as in the previous release. Database schemas and configuration are unchanged, no new keys, `zam-server doctor --config <config.toml>` before and after — code 0. The server binary is about 38 MB larger (PDF engine and fonts).
2. The WebUI is included in the package: after replacing files, reload open tabs — "Import…" and "Export…" appear in the tree (see "Document import" and "Note export"). Temporary import analysis files — `<data_dir>/tmp/import/`, live for 30 minutes and are removed automatically.
3. **Roll back** to 0.0.26-m8.5 by replacing files (schemas are the same). Notes created by import remain ordinary notes.

**From 0.0.25-m8.4 to 0.0.26-m8.5** (M8.5 stage "Clean context" — instruction block v10; no migrations):

1. Copy the data directory and replace the server package and `zam` files on agent machines — same as in the previous release. Database schemas are unchanged, `zam-server doctor --config <config.toml>` before and after — code 0. The new configuration keys are optional, defaults apply without them: server — `[recall] handoff_tokens` (400 tokens; 0 — no "Previous work" section) and `handoff_hours` (24); client — `[hooks] context_hint_tokens` (150000; 0 — no context hint) and
   `context_hint_every` (10).
2. After updating, run `zam init` in each project (or copy the block from the "Agent connection" page): the instruction block is v10, the write line is "change → `changelog`; CHANGELOG.md and documents — at key points (`zam changes flush`)". While a project still has the v9 block, it works, and the server reminds the agent to update it. Hooks and the 11 MCP tools are unchanged. Optionally, set the auto-compaction threshold `zam init --compact auto` (150k tokens; see "Clean context"): for Claude Code and Codex — project settings, for Kimi Code — the shared `~/.kimi-code/config.toml`, write only after separate confirmation (or `--yes`) with a `config.toml.bak-zam` copy. The `zam init` flag does not affect thresholds.
3. Start a new task with `/clear` (`/new` for Codex and Kimi Code): the "Previous work" section arrives automatically — in the digest of the new session and after compaction (see "Clean context"). At key points — release, branch merge, end of stage — use `zam changes flush` (see "Change buffer"). The WebUI is included in the package: after replacing files, reload open tabs — "Agent connection" shows the fragment "zam init with context compaction threshold".
4. **Roll back** to 0.0.25-m8.4 by replacing files (schemas are the same). Remove the `handoff_tokens` and `handoff_hours` keys from `[recall]` if you set them — the previous server does not know them and will not start. The `[hooks] context_hint_*` keys are skipped by the previous `zam`. The previous server considers the v10 block newer than its own and does not remind about it, but the previous `zam` has no `zam changes` commands: the v9 block will return a repeated `zam init`. Compaction thresholds written by `--compact` remain in the agent settings; restore the previous ones manually (for Kimi Code — the `config.toml.bak-zam` copy).
5. Mixed versions:
   - `zam` 0.0.25 with server 0.0.26: the "Previous work" section is present — the server builds it in the digest of a new session and in the recovery package after compaction. There is no hint about large context,
     of the new session and in the recovery package after compaction. There is no hint about a large context,
     the `PreCompact` summary instructions, the recovery package in Kimi Code after compaction mid-turn,
     `zam init --compact` and `zam changes`. `zam init` installs the v10 block (the block is provided by the server), and the commands
     The `zam changes flush` is missing from the old `zam` — update `zam`;
   - `zam` 0.0.26 with server 0.0.25: the "Previous work" section is missing (the old server has no flag
     `fresh_context`), and the recovery package in Kimi Code after compaction mid-turn arrives without it.
     the context hint, the summary instructions (without `next_step` tasks — the old server does not return it in
     `claimed_tasks`), `zam init --compact`, `zam changes flush`, and the buffer reminder
     changes work — they only need the existing routes; `zam init` installs block v9.
6. For your own scripts and clients: the `fresh_context` flag; the `### Прошлая работа (за N ч)` section in the `text` of the `POST /recall` response (`session_start`, `recovery`), `next_step` on `claimed_tasks` in `GET /sessions/{id}`, the `compact` parameter on `GET /agent-setup` (the old server silently skips it); routes and texts — `docs/api-compat.md` and the CHANGELOG `[0.0.26-m8.5]`.

**From 0.0.24-m8.3 to 0.0.25-m8.4** (stage M8.4 "Local request preprocessing"; no migrations):

1. Copying the data directory and replacing the server kit and `zam` files on agent machines — same as in the previous release. Database schemas do not change, there are no new configuration keys, and `zam-server doctor --config <config.toml>` before and after is code 0.
2. After updating, run `zam init` in each project (or copy the hooks fragment from the "Agent connection" page). The request hook (`UserPromptSubmit`) needs a 130 s timeout instead of 2 s. Kimi Code hooks are shared across all of the user's projects, so a single `zam init --agent kimi` is enough. The new timeout takes effect from a new agent session. While the old timeout is still in place there is no preprocessing — regular hints, and when preprocessing is enabled the startup digest begins with the line "…update the hooks: `zam init`". Without preprocessing the request hook, as before, fits within 250 ms — the agent waits as long as the hook runs.
3. Local request preprocessing is a user setting and is **disabled by default**: WebUI → "Agent connection" → "Local request preprocessing" (from 0.0.35-m8.10 — the "Local models" tab, the "Hints for agent requests" row; see the "Local request preprocessing" section above). Connect the model the same way as for internal work — either your own connection or "same as internal work". You need `[works] enabled = true` and `model_access`, not `off`. A local model with reasoning disabled is preferable: it receives the request and memory excerpts, and the call happens on every agent request. Preprocessing requires both the server and `zam` 0.0.25. Each run produces a `preprocess`-style line in the "Internal work" send journal, and tokens stay within `works.limits`.

   The v9 instruction block and the 11 MCP tools are unchanged, and `memory_recall` has a new `deep` field. The WebUI is included in the kit: after replacing the files, reload the open tabs. The model connection window is now shared between internal work and preprocessing.
4. **Roll back** to 0.0.24-m8.3 by replacing the files (schemas and configuration are the same). The saved `preprocess.*` settings remain in `system.db`, but the previous server does not read them: there is no preprocessing, and after updating again the settings take effect once more. The 130 s request hook timeout after the rollback does not cause problems (without preprocessing the hook fits within 250 ms). To restore 2 s, run `zam init` again.
5. Mixed versions:
   - `zam` 0.0.24 with server 0.0.25: hooks, MCP, and commands work, and `zam init` sets a 130 s timeout
     (the hooks fragment is provided by the server), but there is no preprocessing — the old `deep` hook does not send it. For
     preprocessing, update `zam`.
   - `zam` 0.0.25 with server 0.0.24: everything works as in 0.0.24. The old server does not return
     `hooks.preprocess` (there is no `preprocess` flag), so the `deep` hook does not send it and waits the usual
     250 ms, and `zam init` sets a 2 s timeout.
6. For your own scripts and clients: the `preprocess` flag. The old server ignores `deep` on `POST /recall` (a regular `prompt`), and the `deep` field on `memory_recall` comes from server 0.0.25. Routes and texts — `docs/api-compat.md` and the CHANGELOG `[0.0.25-m8.4]`.

**From 0.0.23-m8.2 to 0.0.24-m8.3** (stage M8.3 "Lightweight memory protocol" — instruction block v9; no migrations):

1. Copying the data directory and replacing the server kit and `zam` files on agent machines — same as in the previous release. Database schemas do not change, there are no new configuration keys, and `zam-server doctor --config <config.toml>` before and after is code 0.
2. The agent instruction block is v9 (lightweight protocol: rely on hook hints, search only when needed, write at the end of the task and only the essentials). After updating, run `zam init` in each project or copy the block from the "Agent connection" page. The v8 block keeps working: agents using it receive a single reminder, "The ZeroAIMemory block is outdated (v8 → v9)". If the administrator saved a custom block template, it stays as is — port the lightweight protocol into it yourself or restore the default template (`null`, "Block templates").
3. New, with no configuration required:
   - **Codex writes to memory without confirmation** (flag `mcp_tool_hints`; "Agent connection"
     → Codex): the MCP tools have the `openWorldHint: false` hint, and irreversible
     (`destructiveHint: true`) is only `memory_vault`. Codex still asks about it, and
     `codex exec` with `approval_policy = "never"` rejects the call — how to allow it is described there as well.
     The server provides the hints: updating it is enough, and `zam mcp` only passes them through.
   - **A `zam` write from Kimi Code counts toward its session** (`KIMI_CODE_SESSION_ID`, requires `zam`
     0.0.24): there is no extra reminder on `Stop` after a write. Under Kimi, `zam question answer` and
     other solutions, like those of other agents, require `--by`;
   - `zam log changelog` without `--kind` and `memory_log`, a changelog without `data.kind`, writes `other`
     (previously 422); hidden command synonyms by MCP tool names — `zam memory_log` =
     `zam log`, as well as `memory_search`, `memory_read`, `memory_write`, `memory_tree`,
     `memory_vault`, `memory_link` (requires `zam` 0.0.24); the `triggers` element schema in MCP — fields
     `type`, `pattern`, `tools`.

   MCP — still 11 tools. The WebUI is included in the package: after replacing files, reload any open tabs.
4. **Roll back** to 0.0.23-m8.2 by replacing files (the schemas and configuration are the same). Server 0.0.23 projects do not consider the v9 block outdated and do not remind you about it; to restore v8, run `zam init` again. Server 0.0.23 again returns 422 for a changelog without `data.kind`, and Codex again asks for confirmation from the writing MCP tools (`codex exec` with `approval_policy = "never"` rejects them).
5. Mixed versions:
   - `zam` 0.0.23 with server 0.0.24: hooks, MCP, and commands work, `zam init` installs the v9 block
     (the block is provided by the server), MCP hints for Codex are in effect; however, a `zam` write from Kimi Code is not
     counted toward the session (an extra reminder on `Stop`), there are no `zam memory_*` synonyms,
     `zam log changelog` requires `--kind` — with Kimi Code, update `zam`;
   - `zam` 0.0.24 with server 0.0.23: everything works, `zam init` installs the v8 block; `zam log changelog`
     without `--kind` sends the `other` view on its own; a changelog via MCP without `data.kind` and Codex writes via
     MCP — as in 0.0.23 (422 and confirmation).
6. For your own scripts and clients: the `mcp_tool_hints` flag; for a changelog, `data.kind` may be omitted only for server 0.0.24 and later; routes and texts — `docs/api-compat.md` and CHANGELOG
   `[0.0.24-m8.3]`.

**From 0.0.22-m8.1 to 0.0.23-m8.2** (stage M8.2 — per-project tokens and history cleanup, fixes from the second and third audits; migration `system.db` 0008):

1. First, make a copy of the data directory (see above; "Administration → Backups" in the WebUI or `zam-server backup`), then replace the server package files and `zam` on the agent machines. The first run applies migration `system.db` 0008 (the `tokens.scope` column — token scope) and leaves a `system.db.bak-v7` copy alongside; the user database schema (v27) does not change. There are no new configuration keys.
2. Check before and after — `zam-server doctor --config <config.toml>` (see "Server check: doctor"): before the update, use the 0.0.23 package unpacked alongside (for `system.db`, `info` "schema v7, program v8: will be updated when the server starts"); after, use the installed one: exit code 0, and for `system.db` the line "backups before migration: v7 …".
3. New, with no configuration required:
   - **Per-project tokens** (the `token_scope` flag; "First administrator token", item 4): all
     tokens issued earlier are "all", behavior is unchanged; the token issuance form in the WebUI has a
     "Access" block (all projects and the global scope, or selected projects and the "Global
     scope (Knowledge)" checkbox). Rules are visible to any token, even one restricted to projects (owner decision
     of 2026-11-30). A project-restricted token in a project outside its scope receives 403
     `/problems/token-scope`: hook `session-start` and `zam` write that a token with this project is required;
   - **"Administration → Cleanup"** (flag `purge`, "History cleanup" section): the server does not
     delete anything on its own. Version cleanup keeps the latest version of every other participant
     in a shared project (owner decision 2026-11-30).
   - When hook `session-start` does not receive a digest (server unavailable, no response within the deadline, or an error
     response), it writes the agent a single line about it on a rejected token (401) — a line about token
     replacement (`zam init --token`). Previously it stayed silent.

   The agent instruction block is still v8: `zam init` does not need to be repeated. MCP provides 11 tools with no new schema fields. The WebUI is included in the package: after replacing files, reload any open tabs.
4. **Rollback** to 0.0.22-m8.1 — with a `system.db` schema rollback: server 0.0.22 cannot open a v8 database ("database schema is newer than supported: file has 8, supported is 7"). Procedure:
   1. Stop the server. Using the 0.0.23 package (still in place), restore `system.db` to a copy of
      `bak-v7` — first the plan, then the rollback (see "Rollback by command" above):

      ```
      zam-server rollback --config <config.toml> --to v27 --system v7 --dry-run
      zam-server rollback --config <config.toml> --to v27 --system v7 --yes
      ```

      User databases are already on schema v27 — skip that line. Notes and journals are not touched.
      The current `system.db` is moved to `<data_dir>/backups/pre-rollback-<time>/`.
   2. Everything written to `system.db` after the update is lost (see "What a rollback loses"): tokens
      issued after it (project-scoped ones too: none will become an all-scope token;
      agents with them — a new token and `zam init --token`), users, passwords, permissions on solutions,
      settings, and audit. A rollback does not restore anything removed by "Cleanup": it has been deleted from the user
      databases.
   3. Replace the kit files with 0.0.22-m8.1 and start the server; `zam-server doctor` — exit code 0.
      A copy of `zam-server backup` taken by server 0.0.23 will not be restored by server 0.0.22 (the schema
      `system.db` is newer than the program) — for rollback, the copy from item 1 works (the one written after it
      is lost).
5. Mixed versions:
   - `zam` 0.0.22 with server 0.0.23: hooks, MCP, and commands work; when a token scope is denied (403
     `/problems/token-scope`), it outputs the server text without the `zam init --token` advice, and the hook
     `session-start` stays silent, as with any digest failure — with scoped tokens, update
     `zam`;
   - `zam` 0.0.23 with server 0.0.22: everything works, and the line about the digest that did not run is written by the server itself.
     `zam`. Server 0.0.22 has no token scopes and no "Cleanup".
6. For your own scripts and clients: `token_scope` and `purge` markers. Send the token issuance field `scope` only to a server with `token_scope` — server 0.0.22 silently ignores it and issues a token for everything. See `docs/api-compat.md` and the CHANGELOG `[0.0.23-m8.2]` for routes and texts.

**From 0.0.21-m8 to 0.0.22-m8.1** (fixes from the first audit and Rules thresholds; no migrations):

1. Copy the data directory and replace the files of the server package and `zam` as in the previous release. Database schemas do not change, `zam-server doctor` before and after.
2. New key — `[server] durable_commits` (default `false`, no need to set it): `true` — a confirmed entry survives a sudden power loss at a cost of `fsync` per commit (see "Ports and data" and "Entry durability"). Server 0.0.21-m8 does not know this key and will not start with it: when rolling back, remove the key from `config.toml`.
3. New, with no configuration required: the user sets the "Many rules" thresholds (link "Settings" on the panel in the tree → "Agent connection", "Rules" block; `rules_thresholds` marker). The browser now checks attachments and previews against the server on every display (`Cache-Control: private, no-cache`, an unchanged file returns 304). The `restore` result is the line "access as of the time of the copy…".
4. **Rollback** to 0.0.21-m8 is done by replacing files (without `durable_commits` in the configuration). The previous server does not read saved Rules thresholds — 10 rules and 1500 tokens apply.
5. Mixed versions: `zam` 0.0.21 with server 0.0.22 and vice versa work. Server 0.0.21 has no Rules thresholds block in the WebUI.

**From 0.0.20-m7.7 to 0.0.21-m8** (M8 stage "Other agents", wave 1 — Kimi Code; no migrations):

1. Copy the data directory and replace the files of the server package and `zam` as in the previous release. Database schemas do not change, there are no new configuration keys, `zam-server doctor` before and after.
2. New, with no configuration required: `zam init --agent kimi` and the "Kimi Code" option in the WebUI "Agent connection" (`GET /agent-setup?agent=kimi`, `agent_kimi` marker). Kimi hooks are written to the user-level `~/.kimi-code/config.toml` (shared across all projects, copy `config.toml.bak-zam`). In a project without `.zeroaimemory/` the hooks stay silent. The agent instruction block is v8, MCP has 11 tools with no new schema fields.
3. **Roll back** to 0.0.20-m7.7 by replacing files. If Kimi was connected, first restore `~/.kimi-code/config.toml` from `config.toml.bak-zam` (or delete the `[[hooks]]` entries from `zam hook … --agent kimi`): `zam` 0.0.20 does not know `--agent kimi`, and every Kimi hook will fail with an error.
4. Mixed versions: `zam` 0.0.20 with server 0.0.21 and `zam` 0.0.21 with server 0.0.20 work. Server 0.0.20 has no "Kimi Code" option in the WebUI (connect via the `zam init` command).

**From 0.0.19-m7.6 to 0.0.20-m7.7** (M7.7 wave "WebUI polish and internal work"; no migrations):

1. First copy the data directory (see above; "Administration → Backups" in the WebUI or `zam-server backup`), then replace the files of the server package and `zam` on the agent machines. There are no migrations: the `system.db` (v7) and user database (v27) schemas do not change, and the release creates no `bak-v*` backups. `zam-server doctor` before and after is as in the previous release.
2. New configuration keys have defaults, so you do not need to set them (explanations —
   `deploy/config.example.toml`):
   - `[works] explain_daily = 20` — how many "Explain" explanations in "Suggestions" the user
     receives per day (UTC); `0` — the button is disabled;
   - `[works] stale_fresh_hours = 24` — editing entry files within this many hours after the write gives
     a weak "outdated" signal (it does not make the entry a cleanup candidate on its own); `0` — the rule is disabled;
   - `[search] terms_first = true` — a dictionary term named in the query comes first in the
     search results; `false` — the default order is as in 0.0.19.

   The administrator changes the first two in the WebUI as well ("Administration → Internal work" → "Server settings"), without a restart.
3. New features require no configuration: "✕" and Esc on journal cards. On "Internal jobs" — "Details" for a job and the reason for an empty "Run now". "Suggestions" — a review workspace and "Explain" (the executor — a model or an agent — is set in the "Executor for explanations in 'Suggestions'" view, shared mode by default). A "read-only" member does not see edit buttons, and the owner changes their mode in "My solutions". The agent instruction block is still v8: `zam init` does not need to be repeated. MCP has 11 tools, and no new schema fields. New protocol lines `zam guide`: view `explain`, `confirm` cleanup operation, terms first in search results. The WebUI is bundled with the package: after replacing files, reload any open tabs.
4. **Roll back** to 0.0.19-m7.6 by replacing files. Databases are not touched:
   1. **Before rolling back**, remove the `explain_daily` and `stale_fresh_hours` keys from the configuration file
      (`[works]`) and `terms_first` (`[search]`), if you had set them, and from the service environment —
      `ZAM_WORKS__EXPLAIN_DAILY`, `ZAM_WORKS__STALE_FRESH_HOURS`, `ZAM_SEARCH__TERMS_FIRST`: in
      0.0.19 these sections are strict, and the server will not start with an unrecognized key. Values for these keys
      set in the WebUI are passed over by server 0.0.19 with a warning in the journal.
   2. Stop the server, replace the package files with 0.0.19-m7.6, and start it. `zam-server rollback` is not needed — this release did not make `bak-v*` copies. Server 0.0.19
      skips "Explain" jobs when reading the queue (it does not recognize the view) and does not show saved explanations. Its
      "Entry is correct" is permanent. The search result ordering is shared.
5. Mixed versions:
   - `zam` 0.0.19 with server 0.0.20: hooks, MCP, and commands work. `zam work status` has no project name
     and no summary lines with reasons.
   - `zam` 0.0.20 with server 0.0.19: everything works. `zam work status` has no project name or reasons
     `bad_json` (the server does not return them).
6. For your own scripts and clients: the `works_result_reasons`, `proposals_workbench`, `proposals_explain`, `search_terms_first` flags. Send the new request fields (`verify_refs`, `append_to`, `buttons`, `again`) only with the flag. When a request names a term, the `POST /search` result ordering is different. See the `docs/api-compat.md` routes and texts and CHANGELOG `[0.0.20-m7.7]`, "Response changes".

**From 0.0.18-m7.5 to 0.0.19-m7.6** (M7.6 wave "Clients and integrations", the last stage of M7. No migrations):

1. First, make a copy of the data directory (see above. "Administration → Backups" in the WebUI, or `zam-server backup`). Then replace the server package files and `zam` on the agent machines. There are no migrations: the `system.db` (v7) and user (v27) schemas do not change, and this release creates no `bak-v*` copies. `zam-server doctor` is the same before and after, as in the previous release. There are no new configuration keys.
2. New features require no configuration: on "Agent connection" — "Connect with data migration" and "Connect locally", and the token form has "Revoke this token". For a connected model — "Protocol" (native Anthropic Messages, see "Connected model"). For Vault entries — "New entry", "Edit", and "Delete" on the Vault page. For administrators — "Administration → Internal jobs": "Server settings" (the WebUI value overrides the `[works]` file and takes effect without a restart, and "Revert to file" goes back to the file) and "User token limits".
3. The agent instruction block is still v8: `zam init` does not need to be repeated. MCP still has 11 tools, and no new schema fields. New protocol lines `zam guide`: data migration, `[[пространство:путь]]` in connections, `--block-to local`, `--exclude-local`, `zam idea reopen|adopt`. The WebUI is bundled with the package: after replacing files, reload any open tabs.
4. **Roll back** to 0.0.18-m7.5 by replacing files. Databases are not touched:
   1. **Before rolling back**, restore each user with `works.model.protocol = "anthropic"` to
      a connection on `openai` (address with `/v1`, `body_extra` without native protocol recipes), or
      disable the executor (`works.mode = "off"`). Server 0.0.18 sends to the saved
      `anthropic` OpenAI-compatible requests (details in "Connected model" and "Roll back to 0.0.18").
      with `protocol = "anthropic"`»).
   2. Stop the server, replace the distribution files with 0.0.18-m7.5, and start it. `zam-server rollback` is not required — this release did not make `bak-v*` copies. The snapshot fields (`task_id`, dates
      of the session) are silently discarded by server 0.0.18. "Server settings" from the WebUI (line `works.server`
      in `system.db`) is not read by it — the values from the `[works]` file apply. After the next update
      the WebUI values take effect again.
   3. `zam` 0.0.18 does not know `--block-to local` and `--exclude-local`: the already written `CLAUDE.local.md`
      and the `.git/info/exclude` lines remain and work, the block in `CLAUDE.local.md` is the old `zam status`
      is not found ("Instruction block: not found").
5. Mixed versions:
   - `zam` 0.0.18 with server 0.0.19: hooks, MCP, and the previous commands work (the new response fields
     the client does not read it, strict query parsing does not affect the `zam` and WebUI parameters); session dates in
     The old client has no session dates in the snapshot, no retry limit for "no session", and no deferred session end.
   - `zam` 0.0.19 with server 0.0.18: `zam idea adopt` — code 1, "server is older than 0.0.19" — "Accept as
     "own" in the WebUI. `zam idea reopen`, `--block-to local` and `--exclude-local` work. Snapshot dates
     the server does not store. Its "Agent connection" screen has no transfer checkboxes and no "Connect locally" option.
6. For your own scripts and clients: the `agent_setup_migrate`, `snapshot_m76`,
   `agent_setup_local`, `idea_adopt_token`, `vault_agent`, `recall_m76`, `strict_list_query`,
   `mcp_error_meta`, `link_space_path`, `admin_works_settings` flags. Send the new request fields only with the flag. An unknown query parameter on `GET /spaces/{s}/vault`, `…/entries`, `…/entries/counts` now returns 400. Routes and texts are in `docs/api-compat.md` and in CHANGELOG `[0.0.19-m7.6]`, "Response changes".

**From 0.0.17-m7.4 to 0.0.18-m7.5** (M7.5 wave "Search quality and hints". No migrations):

1. First make a copy of the data directory (see above. "Administration → Copies" in the WebUI, or `zam-server backup`). Then replace the server kit files and `zam` on the agent machines. There are no migrations: the `system.db` (v7) schemas and the user databases (v27) do not change, and the release creates no `bak-v*` copies. `zam-server doctor` before and after is the same as in the previous release (see "Server check: doctor").
2. The previous configuration works without changes. The new keys are optional and their defaults give 0.0.17 behavior (the eval rule grids did not pass). On the server: `[search] fts_stop_words` (`true`), `[recall] prompt_fts_coverage` (no key means off) and `post_tool_diag_words` (`false`). On the client: `[code] exclude_gitattributes` (`true`: at the next `zam code sync`, files with `linguist-vendored` and `linguist-generated` leave `.gitattributes`. `false` is as in 0.0.17). The server reranks code maps itself on the first map request.
3. **Memory cleanup** is a new kind of internal work, `tidy` (see "Memory cleanup"). It runs at night, and only when the internal work executor is enabled (the agent or a connected model). The mode setting is `works.kind.tidy` on the "Internal work" page, "off" (`off`), which means no cleanup. The cleanup itself changes nothing: a person applies or rejects the suggestions on the "Suggestions" page, "Cleanup" tab.
4. The agent instruction block is still v8: you do not need to repeat `zam init`. MCP still has 11 tools (the `memory_write` schema has the `reject_secrets` field). New `zam guide` protocol lines: the `tidy` kind in "Internal work", `reject_secrets` when transferring other people's texts, `data.kind` at `changelog`, `filters.file` with `query`, `zam sessions show` and `--tail-kb`.
5. The WebUI is included in the kit: after replacing the files, reload the open tabs. The "Rules candidates" section is now called "Suggestions" (tabs "Rules" and "Cleanup". The number in the header is the open Rules and cleanup candidates together). The "Internal work" page has the "Memory cleanup" kind.
6. **Roll back** to 0.0.17-m7.4 by replacing the files. The databases are not touched:
   1. Stop the server. Remove `[search] fts_stop_words`, `[recall] prompt_fts_coverage` and `post_tool_diag_words` from the configuration, and the environment variables from the service environment.
      `ZAM_SEARCH__FTS_STOP_WORDS` and `ZAM_RECALL__…` of these keys (where to set them — as during rollback
      0.0.17, lower): server 0.17 will not start with them.
   2. Replace the kit files with 0.0.17-m7.4 and start the server. The lines of sentences and work
      of the form `tidy` the old server skips with WARN and does not show. `zam-server rollback` is not needed —
      this release did not make copies of `bak-v*`. After the new update they are back in place.
   3. When restoring `zam` 0.0.17, remove `exclude_gitattributes` from the `[code]` client configuration:
      `zam` 0.0.17 will not read the section with it.
7. Mixed versions:
   - `zam` 0.0.17 with server 0.0.18: hooks, MCP, and the previous commands work (the tool schemas
     are provided by the server — `reject_secrets` is visible through the old `zam mcp` as well). The old `zam` trigger cache
     updates only at the start of the session. `zam sessions show`, `--tail-kb`, and `--reject-secrets` are not available in it.
     None.
   - `zam` 0.0.18 with server 0.0.17: `zam write` and `zam import` with `--reject-secrets` — exit code 1 with
     the hint to update `zam-server`, nothing was written; `zam sessions tokens` — "open
     hints: —"; everything else works.
8. For your own scripts and clients: the `tidy`, `search_m75`, `sessions_opened`, `recall_m75`, `reject_secrets` flags; send the `reject_secrets` field only with the `reject_secrets` flag (the old server silently skips it and writes the text); `hints_shown`/`hints_opened` on sessions — only with `sessions_opened`; routes and texts — `docs/api-compat.md` and the CHANGELOG `[0.0.18-m7.5]`, "Response changes".

**From 0.0.16-m7.3 to 0.0.17-m7.4** (M7.4 wave "Server administration"; no numbered migrations):

1. First make a copy of the data directory (above; "Administration → Backups" in the WebUI or `zam-server backup`), then replace the server kit files and `zam` on the agent machines. There are no numbered migrations: the `system.db` schemas (v7) and the user databases (v27) do not change, and the release creates no `bak-v*` backups. On the first opening of each database the server creates a `zam_migrations` migrator service table in it and records the totals of its migrations (one transaction: on a 406 MB database copy on an HDD — 357 ms, 9.9 MB — 148 ms; subsequent openings — 4–9 ms). Server 0.0.16 does not notice this table.
2. Check before and after — `zam-server doctor --config <config.toml>` (read-only, can run while the server is running; see "Server check: doctor"): before the update — with the 0.0.17 kit unpacked alongside, after — once it is installed. Exit code 0 means no errors; before the first opening by server 0.0.17 the databases show the line "migration totals will be recorded on the first server opening" (`info`).
3. The previous configuration works without changes; new in `[limits]` are `blob_gc_days` (7; 0 — disabled) and `big_body_permits` (2; 1 on a small machine). **The garbage collector is enabled right away:** an hour after startup and then once a day it removes unreferenced blobs whose file has not changed for 7 days (see "Attachments: garbage collector"); `doctor` shows in advance how much it will remove (the `blobs:` line). To keep anything from being deleted during the trial period — `blob_gc_days = 0` (remove the key before rolling back anyway, item 6).
4. The agent instruction block is still v8: `zam init` does not need to be repeated; MCP still has 11 tools (the `memory_search` and `memory_cache_put` schemas contain the `include_history` field). In the `zam guide` protocol, "Memory check": the agent does not remove a faulty probe but describes it to the person; a new one is added by `zam check probes add`.
5. The WebUI is included in the kit: after replacing the files, reload the open tabs. New: "Memory check" — trend, probe set, "Add probe" and "Remove"; "Internal operations" for the administrator — the "All users" block; "Audit" — server-side filters (action, user, period; the "no user" filter is gone).
6. **Rollback** to 0.0.16-m7.3 — by replacing the files, the databases are left untouched:
   1. Stop the server. Remove the `blob_gc_days` and `big_body_permits` keys from `[limits]`, and from
      the service environment — `ZAM_LIMITS__BLOB_GC_DAYS` and `ZAM_LIMITS__BIG_BODY_PERMITS` (for systemd —
      the `Environment=` lines and the unit's `EnvironmentFile=` file, then `systemctl daemon-reload`;
      NSSM — `AppEnvironmentExtra`; `service install` on Windows — system environment
      variables): server 0.0.16 will not start with them.
   2. Replace the distribution files with 0.0.16-m7.3 and start the server. The `zam_migrations` table
      does not interfere with the old build and stays in the databases — on the next update, 0.0.17, it will reconcile the totals against it.
      `zam-server rollback` is not needed here: this release made no copies of `bak-v*`.
   3. Manual probes (`manual` type) and removed probes remain — 0.0.16 knows them; blobs removed
      by the builder will not come back (there were no references to them). If the issue is not the version but the data
      (`doctor` finds database errors), — `zam-server restore --replace` copies from item 1 (see
      "Migrating to another machine"): anything written after the copy is lost.
7. Mixed versions:
   - `zam` 0.0.16 with server 0.0.17: hooks, MCP, and the previous commands work (the tool schemas
     are provided by the server — `include_history` is visible through the old `zam mcp` too); `zam check probes` commands
     are not available in the old `zam`;
   - `zam` 0.0.17 with server 0.0.16: `zam check probes list` works, `add` and `retire` return code 1 with
     a hint to update `zam-server` to 0.0.17-m7.4; everything else works.
8. For your own scripts and clients: the `audit_filters`, `admin_works`, `check_probes_manage`, `health_components` flags; send the `GET /admin/audit` filters only with `audit_filters` (the old server silently skips them and returns the entire journal); the `GET /admin/works`, `POST /check/probes`, `DELETE /check/probes/{id}` routes and the `components` field of `/health`; the new audit actions `check.probe.retire`, `server.rollback`, `blobs.gc` — `docs/api-compat.md`; response texts — CHANGELOG `[0.0.17-m7.4]`, "Response changes".

**From 0.0.15-m7.2 to 0.0.16-m7.3** (M7.3 wave "Internal maintenance"; user database migration 0027):

1. First, back up the data directory (as above; from 0.0.15-m7.2 also "Administration → Backups" in the WebUI), then replace the server distribution files and `zam` on the agent machines. On first opening of each user database, migration `0027_internal_works.sql` runs: only new tables (`probes`, `check_runs`, `check_results`, `works`, `work_calls`, `proposals`, `usage_opened`) and the `meta.usage_opened_since` row, existing tables are unchanged; before it, a `users/<id>.db.bak-v26` copy is made (`VACUUM INTO`: a 406 MB database on an HDD takes about 5 s, the SQL itself — 41 ms). `system.db` is not changed.
2. The previous configuration works without edits: the `[works]` section and the `[backup] tz` key are optional. By default the internal maintenance executor is disabled for all users (nothing is sent to the model), and the nightly memory check runs every night at 04:30 UTC — a few CPU minutes, no model needed; to shift it use `[works] at` and `tz`, to disable it use `[works] check = "off"` (see "Internal maintenance and nightly check"). While a rollback is still possible, it is better not to add the new keys — or to remove them before rolling back (item 5).
3. The agent instruction block is still v8: `zam init` does not need to be repeated; MCP still has 11 tools (new: the `work` event on `memory_recall`, `work` type on `memory_log`, `candidate` field on `memory_write`). The `zam guide` protocol has the "Internal maintenance", "Rules candidates", and "Memory check" sections. Until the `off` executor mode and regression testing are in place, the agent does not see the new items in the digest.
4. The WebUI is included in the distribution: after replacing the files, reload any open tabs. New: "Internal maintenance" (account menu on mobile, next to the login on tablet and desktop), the "Check" and "Candidates N" sections in the header (sections that do not fit go under "More ▾"), "open" and the "Noisy" filter in Insights; forms with fields open in a window (full screen on mobile, the system "Back" closes the window), the entry card is immediately visible; "→ in progress" and "→ open" on a task work immediately, without a form; "Revoke" for a token and access, and "Reset to default" for a template — with confirmation.
5. **Rollback** to 0.0.15-m7.2. Server 0.0.15 does not open a version 27 database, and with the `[works]` section or the `[backup] tz` key it will not start at all; its `ZAM_*` variable layer is just as strict as the file. Procedure:
   1. Stop the server. Remove the `[works]` section and the `[backup] tz` key from the configuration, and
      from the service environment — the `ZAM_WORKS__*` and `ZAM_BACKUP__TZ` variables (for systemd — the lines
      `Environment=` and the unit's `EnvironmentFile=` file, then `systemctl daemon-reload`; NSSM —
      `AppEnvironmentExtra`; the `service install` service on Windows — system variables
      of the environment).
   2. User databases — by one of two methods:
      - **`bak-v26` copy**: replace each `users/<id>.db` with its `users/<id>.db.bak-v26` (files
        `-wal` and `-shm` of the old database — delete them); everything written after the update — notes, journals,
        probes, candidates — is lost. Build 0.0.17-m7.4 and later does this with `zam-server rollback --to v26 --yes` (see "Rollback by command" above);
      - **without loss** — manually, with the server stopped and **on a database copy** (a SQL error
        corrupts the database). Take the copy after a normal shutdown: there must be no
        `users/<id>.db-wal` next to the database (if one remains after a failure — open the database in `sqlite3`, run
        `PRAGMA wal_checkpoint(TRUNCATE);` and close it; you cannot simply delete `-wal` — the
        data written into it will be lost). In the copy of each `users/<id>.db`, delete the seven tables of 0027 (their
        indexes go along with them) and the `meta` row, then restore the schema version:

        ```sql
        DROP TABLE probes; DROP TABLE check_runs; DROP TABLE check_results; DROP TABLE works;
        DROP TABLE work_calls; DROP TABLE proposals; DROP TABLE usage_opened;
        DELETE FROM meta WHERE key = 'usage_opened_since';
        PRAGMA user_version = 26;
        ```

        Verify — `PRAGMA integrity_check` (`ok`); then close `sqlite3`, replace the database
        with this copy, and delete the `-wal` and `-shm` files of the previous database: the WAL journal is not tied to
        to the database file, and SQLite would apply it to the copy.
   3. Replace the build files with 0.0.15-m7.2 and start the server. Probes, verification history,
      the work queue, the send journal, and unresolved candidates are lost on rollback (they are not present in
      0.0.15); Rules notes accepted from candidates remain as ordinary notes.
6. Mixed versions:
   - `zam` 0.0.15 with server 0.0.16: hooks and MCP work — the digest rows about works and about
     verification regression, the package and the work result, and the candidate in Rules are produced by the server, while `zam mcp`
     only proxies them; the `zam work`, `zam check`, `zam rules` commands are missing from the old `zam`, `zam insight show` — a row without "open";
   - `zam` 0.0.16 with server 0.0.15: `zam work`, `zam check`, `zam rules` — exit code 1 with a hint
     to update `zam-server` to 0.0.16-m7.3; `zam insight show` — the old row; everything else works.
7. For your own scripts and clients: the `works`, `memory_check`, `proposals`, `usage_opened` flags; new fields `works` of user settings, `usage.opened` of entries, `opened_since` of the feed with `noisy=1` (send `noisy` only with `usage_opened` — the old server silently skips it); the `work` event on `/recall` (only with `works`); the `/works*`, `/check/*`, `/proposals*` routes; new audit actions `works.model.*`, `check.accept`, `proposal.accept`, `proposal.decline` — `docs/api-compat.md`; response texts — CHANGELOG `[0.0.16-m7.3]`, "Response changes".

**From 0.0.14-m7.1 to 0.0.15-m7.2** (the M7.2 "WebUI" wave; no migrations):

1. First — copy the data directory (above; in 0.0.14-m7.1 the WebUI has no copy pages yet — `zam-server backup`), then replace the server build files and `zam` on the agent machines. There are no migrations: the user databases and `system.db` are unchanged, and the release creates no copies of `bak-v*`. The configuration is the same, there are no new keys.
2. The agent instruction block is still v8: `zam init` does not need to be repeated. MCP still provides 11 tools, and the Markdown output to the agent (MCP, digest, hooks) is unchanged. The `zam guide` protocol contains the line "progress — `zam task show k:<shared>`".
3. The WebUI ships with the server package: after replacing files, reload any open WebUI tabs (the lazy page from the previous build will show "Page failed to load" with "Refresh page"), or better yet open the WebUI in a new tab — it detects leaving an unsaved form more accurately (see "Known limitations"). The browser now checks code highlighting styles (`highlight.css`) against `ETag`, so you do not need to clear the cache manually.
4. New in the WebUI: "Administration → Copies" and "Audit" (admin only, see "Copies from the WebUI"), a "No copies" / "Last copy N days ago" banner above admin pages, "Import (.zip)…" in the space menu ("Move to another machine" → "Single space"), "Edit", "Delete", and "Trash" in journals ("WebUI: notes"), entry counts next to journals in the tree, plan steps (`part_of`) collapsed under the parent task on the task board (the previous view is available via the "Subtasks on the board" toggle), and "List / Graph" on the "Links" tab. On phones and tablets, sections and the tree are behind the ☰ button. A copy from the WebUI returns a 202 response and is then polled every 3 seconds, so the reverse proxy request timeout will not cut it off.
5. **Rollback** to 0.0.14-m7.1 is done by replacing files: databases did not migrate, and the configuration is the same. Copies taken from the WebUI are regular copies of the copies directory: `zam-server restore` and the `keep` rotation of the previous server see them. Journal trash is not available in WebUI 0.0.14-m7.1 (except for reports): an entry deleted from WebUI 0.0.15-m7.2 can only be restored there by `POST /api/v1/entries/{id}/restore` by id.
6. Mixed versions:
   - `zam` 0.0.14 with server 0.0.15: hooks, MCP, and commands work. The old `zam` ignores new task fields
     (the `zam task show` card shows no subtasks), `--parent` flags, `--top`,
     and does not have `--unattributed` or `--subagents`.
   - `zam` 0.0.15 with server 0.0.14: `zam task list --parent|--top` and `zam sessions tokens --subagents` return code 1 "… update zam-server", and the task card uses the old layout. `--unattributed` and
     the "no session for 30 days" line work. `cargo xtask ab` counts subagents as a session list traversal
     with a warning.
7. For custom scripts and clients: `task_subtasks`, `sessions_parent`, `space_counts`, `backup_api`, `entries_trash` flags, new task fields `parent`, `subtasks`, `last_activity_at`, `stale`, and `top_level` and `parent` filters (send them only with `task_subtasks` — the old server silently ignores them), new audit actions `server.backup` and `server.backup.delete` — `docs/api-compat.md`. The `zam` text changed: the last line "no session for 30 days: …" at `zam sessions tokens`, " · 8/13" after the parent task heading at `zam task list`. Response texts are in the CHANGELOG `[0.0.15-m7.2]`, "Response changes".

**From 0.0.13-m6.6 to 0.0.14-m7.1** (M7.1 "Foundation and security" release, no migrations):

1. First, take a copy of the data directory (see above), then replace the server package files and `zam` on agent machines. There are no migrations: user and `system.db` databases are unchanged, and this release does not create `bak-v*` copies. The secret scanner rules version is 3: when each database is first opened by the new server, entries where the new rules find something are re-masked once in the index and search, in the background (the original text is not changed, 2,000 entries take about 0.5 s, after which the server recalculates embeddings only for changed chunks). The new configuration key is `[recall] post_tool_coverage.common_pct` (default 10, commented out in `config.example.toml`): do not set it if a rollback is possible — 0.0.13-m6.6 will not start with it.
2. The agent instruction block is still v8: `zam init` does not need to be repeated. New agent rules are in the `zam guide` protocol (secrets tagged, `‹secret-…›` tags on edits, idea queue line, code 1 on `grep`/`diff`, "do not repeat" line, Vault deletion by exact name). MCP still provides 11 tools.
3. **Masking output for the agent.** After the update, the agent sees `‹secret›` instead of values that look like secrets (`‹secret-T-N›` in the text used for editing) — in reads, search, hints, digests, and token-based exports. A human in the WebUI sees the original. Put the keys the agent needs in the Vault (`zam vault set <name> --type … --secret-stdin`, WebUI). The agent retrieves them via `memory_vault get` / `zam vault get`. When editing a note or entry, the agent leaves the markers as-is — the values are preserved (see "Known limitations"). Your own scripts that read notes by token and expect values will receive the markers. Token-based export (`zam export`) now masks texts (`secrets_masked: true` in the listing). Make a copy for migration by exporting from the WebUI or `zam-server backup`. Importing such an archive by token from `on_conflict=revision` returns 422.
4. **Token by server address** (client home config, "Tokens for multiple servers"). The previous `~/.zeroaimemory/config.toml` works without `zam init`. A second server on the same machine is `zam init --url <second-address> --token <token>`: the first server's token is left untouched, and the previous workaround (`--url-to local` and `ZAM_TOKEN` in the agent's environment for the second server) is no longer needed — leave `ZAM_TOKEN` only for MCP over HTTP. A key without an address (`token` without `url`, written by `--url-to local` 0.0.13-m6.6) is treated by `zam status` as a note — bind it: `zam init --url <address> --token <token>`.
5. If you build from source: `cargo xtask fetch-deps` pulls ONNX Runtime 1.31.0 from NuGet packages (`api.nuget.org`: `Microsoft.ML.OnnxRuntime`, `.Gpu.Windows`, `.Gpu.Linux`, 160–245 MB per package). This requires access to `api.nuget.org` (use a proxy — `HTTPS_PROXY`). The libraries are the same as in the previous GitHub archives, but `target/deps/<platform>/onnxruntime*` will be re-downloaded under a new sha256 stamp. The previous archives in `target/deps-cache` are removed by `cargo xtask fetch-deps --prune-cache`. `ONNXRUNTIME-THIRD-PARTY-NOTICES.txt` has been added to the `LICENSES/` server package.
6. **Rollback** to 0.0.13-m6.6 is done by replacing the package files. The databases were not migrated (remove `common_pct` if you added it). The old server does not downgrade the database rules version and does not re-validate it: data written before the re-update will remain masked by rules version 2 (workaround — `reindex --full`, see "Index state and reindex"). Client: if `zam init --token` 0.0.14-m7.1 has already converted the home config to `[servers."<address>"]`, `zam` 0.0.13-m6.6 will not find the token (code 3) — restore the top-level `token = "…"` line next to `url` or set `ZAM_TOKEN`.
7. Mixed versions:
   - `zam` 0.0.13 with server 0.0.14: hooks and MCP work. Markers, value restoration on
     write (and via `zam write`), the idea queue line, and error hints by subject keywords
     are handled by the server. Expected codes `grep`/`diff`, the "do not repeat" line, and token by address are
     client-side features that the old `zam` does not have.
   - `zam` 0.0.14 with server 0.0.13: the server returns the original to the token (headers in hook lines
     are masked by `zam` itself). The queue line is one line per idea. Token by address, expected codes, and
     the "do not repeat" line work.
8. For your own scripts and clients: flags `idea_queue_line`, `post_tool_subject`, `agent_text_masked`. Markers `‹secret›` and `‹secret-T-N›`, `secret_mark_kept`, 422 `secret_context_changed`, 428 for substitution with markers without a revision, and field `supersedes_rev` (send it only when you see `agent_text_masked`). Field `path_words` at `post_tool` — `docs/api-compat.md`. Response text formats — see CHANGELOG `[0.0.14-m7.1]`, "Response changes".

**From 0.0.12-m6.5 to 0.0.13-m6.6** (shakedown fixes, no migrations):

1. First, make a copy of the data directory (above), then replace the server package files and `zam` on agent machines. No migrations: user databases and `system.db` are not changed, and the release does not create `bak-v*` copies. No new configuration keys (`[recall] max_timeout_ms` now has a second role — the default TTL for explicit packages, see "Known limitations").
2. The agent instruction block is still v8: `zam init` does not need to be repeated, and there are no reminders. New agent rules are in the `zam guide` protocol (Vault, trigger editing, plan-based tasks, a new idea line for review, a "did not fit within budget" line). MCP still has 11 tools.
3. Keep hosts and environments shared across projects in your personal Vault. Entries placed in the solution Vault are moved by `zam vault mv <name> --to global` (MCP — `memory_vault action=move`) as a new revision with the same id. Erroneous entries are handled by `zam vault rm <name>` (soft delete).
4. The server address outside the committed `CLAUDE.md` is `zam init --url-to home` (address in `~/.zeroaimemory/config.toml`) or `--url-to local` (`CLAUDE.local.md` in `info/exclude`). See "Agent connection". Without the `zam init` flag, it still writes the address into the block and warns if the file is not excluded from git.
5. Tasks closed before the update retain their previous "next step" (new closures clear it automatically). To clear it on an old one, use `zam task status <id> done --next ""`.
6. **Roll back** to 0.0.12-m6.5 by replacing the distribution files: the databases do not migrate. Vault entries moved to another scope stay there — 0.0.12 reads them as ordinary ones.
7. Mixed versions:
   - `zam` 0.0.12 with server 0.0.13: everything works. New hints for the request, "Open tasks" and
     the digest trap order are assembled by the server, and the old hook delivers them. For the subagent report
     the old hook still contacts the server and gets an empty response. It has no new CLI commands —
     the agent uses MCP.
   - `zam` 0.0.13 with server 0.0.12: `zam vault mv` replies "the server does not support moving
     Vault entries: zam-server 0.0.13-m6.6 or later is required" (code 1). Everything else works. `zam search` has no "showing K of L" line.
8. For your own scripts and clients: the `vault_move` and `POST /vault/{id}/move` flags, the `omitted` field and the `X-Zam-Omitted` search header, the new `reason` request hint values, and `next_step` clearing on task close — `docs/api-compat.md`. MCP response texts, 403 and 422 — see CHANGELOG `[0.0.13-m6.6]`, "Response changes".

**From 0.0.11-m6 to 0.0.12-m6.5** (trial run: the agent reviews ideas, `zam` fixes):

1. Replace the server distribution files (leave the configuration and data directory alone) and `zam` on the agent machines. The new `zam idea review|queue` commands and the trial-run fixes (proxy, project file search ceiling — item 7) exist only in `zam` 0.0.12.
2. User database migration 0026 (there are no system ones; copy — `users/<id>.db.bak-v25`): rebuild of the `entries` table — the `returned` idea status ("For rework") — with a `foreign_key_check` check. The report immutability triggers are dropped and recreated verbatim. Previous data does not change. On a large database, the first open takes longer than usual.
3. **Ideas mode by default — `review`**: the agent reviews new human ideas on its own (see "Ideas"). "Unreviewed" ideas (`new`) recorded before the update immediately become a review queue, and the agent's first session gets the `### Идеи на разбор` section. Ideas proposed as a question (`proposed`) still wait for the human's answer, as before. To keep the 0.0.11 behavior, the user goes to "Agent connection" → "Hook hints" → the "Ideas: review on my own / propose to me" switch and sets it to "propose to me" (`ideas.mode = propose`). For everyone else — `[ideas] default_mode = "propose"` of the server.
4. New server keys `[ideas]` — `default_mode` (`review`) and `review_min_chars` (200, 50..=2000; a shorter agent review gives 422) — see `config.example.toml`. Without them, the defaults apply.
5. The agent instruction block is v8 (the line about ideas: "review new human ideas on your own (action=review) after the current step. In `propose` mode, propose them and let the human decide"). Agents with the v7 block get a single reminder. Update `zam` and **then** run `zam init` in each project, or copy the block from the "Agent connection" page. The `zam guide` protocol is a new subsection, "Idea review". If the administrator saved a custom template for the block, fix the ideas line in it yourself. MCP still has 11 tools (the new `memory_update_entry action=review` and `memory_recall event=idea_review`).
6. **Proxy.** `zam` 0.0.12 takes the proxy from the environment by address scheme, like curl: for `http://` — `http_proxy`/`HTTP_PROXY`, for `https://` — `HTTPS_PROXY`, then `ALL_PROXY`. `NO_PROXY` understands names, domains with subdomains, IP addresses and CIDR subnets. Previously `HTTPS_PROXY` also applied to `http://`, and a server on the local network behind such a proxy returned "CONNECT proxy failed". If the machine has `HTTP_PROXY` set and the memory server is on the local network by `http://`, add its address or subnet to `NO_PROXY`.
7. **Project file search ceiling** — the `ZAM_CEILING_DIRECTORIES` variable (like `GIT_CEILING_DIRECTORIES`: a list of absolute paths, like `PATH`, set through `;` on Windows and `:` on Linux). If the current directory lies inside such a directory, the `CLAUDE.md`/`AGENTS.md`, `.zeroaimemory/` and `solution.toml` search does not look upward into that directory itself or anything above it. Usually not needed. Useful for nested projects and tests.
8. **Rollback** to 0.0.11-m6 is manual only (no rollback command exists prior to M7): stop the server and wait for the process to exit. Remove `users/<id>.db` along with `users/<id>.db-wal` and `users/<id>.db-shm`. Rename `users/<id>.db.bak-v25` to `users/<id>.db` (these were updated together starting from 0.0.10-m5.7 — `bak-v24`: 0.0.11 will apply 0025 to it automatically). Restore the 0.0.11-m6 kit files and run it. The `system.db` schema is not changed by this release — leave it alone. The `user_settings` table may contain `ideas.mode` rows (the choice of "parse on my own / suggest to me"): 0.0.11 does not read them, and after rollback the 0.0.11 behavior applies. Everything written to user databases after the migration (parsed items, tasks derived from them, new ideas) is lost. 0.0.11 cannot open a database belonging to a user created after the update (no copy exists for that user) (`SchemaTooNew`) — remove it from `users/`. See "How to provide a copy" and "What rollback loses" below for details.
9. Mixed versions:
   - `zam` 0.0.11 with server 0.0.12: everything works. The "Ideas for parsing" section of the digest arrives and
     the old hook (built by the server); `zam idea list` 0.0.11 returned ideas ("At
     `returned` 0.0.12 with server 0.0.11: `--status returned` and `zam` respond "server not
     `zam idea review|queue` is absent — the agent parses via MCP (`memory_update_entry action=review`) or REST;
   - `zam` 0.0.12 with server 0.0.11: `zam idea review` and `zam idea queue` respond "server not
     supports idea parsing: zam-server 0.0.12-m6.5 or later is required» (code 1); `zam idea list` without
     `--status` repeats the request without `returned`.
10. For your own scripts and clients: the `idea_review` flag in `features` `GET /api/v1/health`, the route
    `POST /entries/{id}/review`, `GET /spaces/{space}/entries/counts` counters, filter
    `from_idea`, `event: idea_review` at `POST /recall` — `docs/api-compat.md`, the "Idea parsing
    ideas" section. In `review` mode, `propose` of a new idea, a person responds with 409 `/problems/idea-mode`
    (previously — a question to the user): propose an idea as a question only in `propose` mode.

**From 0.0.10-m5.7 to 0.0.11-m6** (token savings, session snapshot, memory transfer):

1. Replace the kit files entirely: it contains a new `tokenizers/` directory (`tokenizer.json` bge-m3) — sizes and response budgets for the agent are calculated in bge-m3 tokens and without the model installed (see "Models").
2. User database migration 0025 (no system ones; copy — `users/<id>.db.bak-v24`): rebuild of the `session_seen` table with `foreign_key_check` verification ("already issued" marks receive the session epoch, previous ones receive epoch 0), new session columns (`seen_epoch`, `holdout`), repeat-read accounting (`reread_calls`), code map (`recv_count`) and import provenance (`imported_from` for notes and entries), new tables — issued without a session (`tokens_unattributed`), session snapshots (`session_snapshots`), note write deduplication keys (`node_idempotency`). Previous data is not changed.
3. A database that has already been opened by an intermediate (non-release) M6 build — for example, on a trial stand — will receive the missing parts of schema 0025 upon opening, and the server writes WARN "user database: schema 0025 completed (database was opened by an intermediate M6 build)". It is more reliable to recreate such a database or restore its `bak-v24` copy and open it with the release again.
4. **Rollback** to 0.0.10-m5.7 — only manually (there is no rollback command before M7): stop the server and wait for the process to exit, remove `users/<id>.db` along with `users/<id>.db-wal` and `users/<id>.db-shm`, rename `users/<id>.db.bak-v24` to `users/<id>.db` (updated together starting from 0.0.9-m5.6 — `bak-v23`: 0.0.10 will apply 0024 to it on its own), restore the 0.0.10-m5.7 kit files and run it. `system.db` is not changed by this release — do not touch it. Everything written to user databases after the migration is lost, and 0.0.10 will not open a user database created after the update (there is no copy of it) (`SchemaTooNew`) — remove it from `users/`. Details — "How to supply a copy" and "What rollback loses" below.
5. New server keys — see `config.example.toml`; without them, defaults apply:
   - `[search]`: `budget_tokens` (800 — search output budget without an explicit `budget_tokens`, in
     bge-m3 tokens), `brief_min_rel` (0 — no cutoff for weak cards), `kind_boost_mode`
     (`always`), `w_attach` (1.0 — weight of attachment fragments); the `boost_area` default is 1.0 (was
     1.10): measurements showed that the current-area boost did not help;
   - `[read]`: `focus_leaves` (3), `focus_min_tokens` (600), `focus_timeout_ms` (80),
     `focus_timeout_max_ms` (300) — focused reading;
   - `[recall]`: `digest_entries` (5), `digest_code_map_tokens` (0), `snippet_tokens` (60),
     `prompt_min_score_fts` (not set — same as `prompt_min_score`), `post_tool_coverage`
     (`{divisor = 2, cap = 6, word_match = "plain"}`, was `{3, 4}`), `max_timeout_ms` (2000),
     `snapshot_tokens` (400), `snapshot_stale_min` (30), `snapshot_digest_days` (2); Rules rules
     digests now return up to `digest_tokens` (1500)
   - new sections `[snapshot]` (`max_bytes` 16384, `keep_days` 14), `[backup]` (`dir`, `schedule`
     `off`, `at` `03:30` UTC, `keep` 7, `warn_days` 7, `flag_max_hours` 6), `[export]` (`max_secs`
     14400) and `[import]` (`max_bytes` 2 GiB, `max_files` 100000, `max_text_bytes` 256 MiB,
     `min_free_bytes` 2 GiB). There is not a single copy of `zam-server backup` yet, so `GET /api/v1/index/status` warns `no_recent_backup` (see "Ports and data").
6. Update `zam` on the agent machines and **then** run `zam init` in each project (the order matters: `zam init` pulls fragments from the server, and `zam mcp` of the previous version cannot find the session). Events for the `SessionEnd` (Claude Code and Codex) and `PostCompact` (Claude Code) hooks are added — a session snapshot and a marker for its end. `.mcp.json` is replaced by the stdio `zam mcp` — MCP is now bound to the agent session ("already issued" markers, per-session token accounting). The previous HTTP fragment `.mcp.json` still works, but without a session. The changed Codex hooks require confirmation in `/hooks`. Codex MCP is `[mcp_servers.zeroaimemory]` with `command = "zam"` (see "Connecting an agent"). The first `zam code sync` of the new `zam` reloads the entire code map once and removes `**/tests/fixtures/**` from it (if such files make up more than half of the map, a `zam code sync --prune` is required, see "Code map").
7. The agent instruction block is v7 (focused reading: "long and an expensive model — one `focus`". Two phrases moved to the `zam guide` protocol). Agents with the v6 block receive a single reminder. The block updates the same `zam init` or the "Connecting an agent" page. If the administrator saved a custom template, add the `focus` line to it yourself. MCP still has 11 tools.
8. The session snapshot is enabled by default: the hooks read the tail of the agent journal and send a snapshot to the server after masking secrets (what it includes — "Connecting an agent", "Session snapshot"). To disable it, set `session_snapshot = false` in `[hooks]` of the `~/.zeroaimemory/config.toml` file (or the project `.zeroaimemory/config.toml`). To hide it from the agent, set `recall.snapshot_tokens = 0` on the server.
9. Mixed versions:
   - `zam` 0.0.10 with server 0.0.11: the hooks work. MCP works without session binding (no "already
     issued" markers), and there are no snapshots. The new `SessionEnd` and `PostCompact` events are silently skipped by the old `zam hook`.
     silently skips; a new session epoch after compression and `resume` begins only if the
     client does not have `[hooks] recovery` disabled; the old client receives the digest within a limit of 7500 bytes
     (it does not report its own agent channel limit to the server), and the journal summary after compression may
     be truncated at the tail.
   - `zam` 0.0.11 with server 0.0.10: the hooks work, but the old server fragments `SessionEnd` and
     `PostCompact` are not installed. The snapshot stays in the local queue (no more than 3 attempts per
     session). The new epoch and `hooks.holdout` are rejected by the old server — the hook silently continues without
     them. `zam mcp` passes the session id, and the old server tracks hint delivery and display markers by it,
     but without "(issued)" markers in the MCP responses. `zam read --focus` returns 400
     ("unknown field `focus`"). `zam export` and `zam import` respond "the server does not support
     space export (import): zam-server 0.0.11-m6 or later is required".
10. For your own scripts: `memory_search`, `memory_read` and `memory_recall` take the `session_id` argument
    and header `X-Zam-Session` with different values — error 400 (previously `memory_recall`
    took precedence over the argument). Time in text output `zam` (`history`, `cache show`, `code status`,
    `task show|claim`, access requests) and in responses to the agent — UTC `yyyy-MM-dd HH:mm:ss`, in `--json`
    and the JSON API — still RFC 3339. What the server can do — the `features` list in `GET /api/v1/health` (`docs/api-compat.md`).

**From 0.0.9-m5.6 to 0.0.10-m5.7** (ideas):

1. User database migration 0024 (no system ones, copy — `users/<id>.db.bak-v23`). Rebuilds the `entries` table (`idea` view) with a `foreign_key_check` check — on a large database the first open takes longer than usual. Report immutability triggers are dropped and recreated.
2. **Rollback** to 0.0.9 is only possible by restoring `users/<id>.db.bak-v23`. Server 0.0.9 cannot open a v24 database (`SchemaTooNew`), and ideas and tasks created after the migration are lost.
3. New `[ideas]` section of the server (`proactive` true, `digest_max` 3, `prompt_max` 1, `prompt_top_k` 5, `defer_days` 30) — see `config.example.toml`. Defaults apply without it.
4. Update `zam` on agent machines. `zam` 0.0.9 cannot read the `w:<id>` reference (workaround — `zam read e:<id>`). New commands — `zam idea …` (see "Ideas").
5. Agent instruction block — v6 (line about ideas). Agents with a v5 block get a single reminder. Update the `zam init` block or copy it from the "Connecting an agent" page. MCP still has 11 tools (new `propose` and `decide` actions).

**From 0.0.8-m5.5 to 0.0.9-m5.6** (code map):

1. User database migration 0023 without rebuilding tables (no system ones, copy — `users/<id>.db.bak-v22`). Adds the `symbol` and `symbol_hash` columns to file references and to the code map tables. Existing references stay in place.
2. New `[code]` section of the server (`enabled`, input limits, `map_tokens` 1000, `brief_tokens` 150, `rank_timeout_ms` 1000) — see `config.example.toml`. Defaults apply without it.
3. Update `zam` on agent machines (19.25 MB instead of 7.7 — it contains the tree-sitter grammars) and run `zam code sync` in your projects, or wait for background synchronization from hooks. To disable it, use `[code] auto = false` in the client's `config.toml`.
4. Agent instruction block — v5 (line about symbol references and the code map). Agents with a v4 block get a single reminder. Update the `zam init` block or copy it from the "Connecting an agent" page. MCP has 11 tools (new `memory_code`).

**From 0.0.7-m5 to 0.0.8-m5.5** (reports):

1. User database migration 0022 (no system ones, copy — `users/<id>.db.bak-v21`). Rebuilds the `entries` table (`report` view) with a `foreign_key_check` check — on a large database the first open takes longer than usual. Adds the `entry_attachments` table and the report immutability triggers.
2. New `[reports]` section (`max_files` 64, `max_total_bytes` 200 MiB, `mcp_max_bytes` 16 MiB) — see `config.example.toml`. Defaults apply without it. The size of a single report file is
   `[limits] blob_max_bytes`.
3. Agent instruction block — v4 (line about `zam report` reports). Agents with a v3 block get a single reminder. Update the `zam init` block in each project or copy it from the "Connecting an agent" page. If the administrator kept a custom template, add the line about reports to it yourself — in that case there will be no reminder.
4. Large JSON bodies (more than `[limits] note_max_bytes`) `POST /spaces/{space}/entries` and `/mcp` are processed no more than two at a time. The third gets a 503 `/problems/busy` with `Retry-After`. A body not fully read within 60 s gets a 408. Send large reports `zam report`.
5. Printing any WebUI page now produces a light layout (the dark theme applies to the screen only).

**From 0.0.6-m4.5 to 0.0.7-m5** (documents):

1. The distribution includes `pdfium.dll`/`libpdfium.so` alongside `zam-server`. Replace the distribution files entirely. Without the PDF library, documents get `failed: pdfium_unavailable` and the other formats work. PDFs are extracted on their own at the next run with the library.
2. User database migrations 0019–0021 (no system ones, copy — `users/<id>.db.bak-v18`). Adds `attachment_docs` attachment documents and the `blob_extract` extraction cache (with a parse view and a `[docs]` limits fingerprint: after the limits change, documents truncated under the old limits and `too_large` that the new `max_bytes` is enough for are extracted again). All existing attachments become `pending` and are parsed in the background (view by content, images and the like — `unsupported`). Progress — `GET /api/v1/nodes/{id}/attachments` and `failed_items` in `/api/v1/index/status`. Chunk vectorization runs after extraction through the regular queue.
3. New `[docs]` section (workflows, parsing limits, preview) and keys `[search] max_per_attachment` (2) and `attach_prefetch` (30) — see `config.example.toml`. Defaults apply without them. Worst-case workflow memory is `(workers + preview_workers) × worker_memory_mb` (8 GiB at defaults, typically tens of MiB). The server itself holds request and response frames plus the parsed response per parsing slot — up to ≈ 420 MiB per slot (`≈ 1,33 × max_bytes + 11,5 × max_chars + 64 МиБ`), up to ≈ 1.6 GiB with four slots.
4. Search defaults: the `attachment` type is included in results by default. The digest cache key includes type defaults, so digests saved by a previous search with defaults are not found by such a search (they are written again). `POST /read`: `locator` on a note or in an invalid format — `422 /problems/locator-invalid` (was `locator-unsupported`).
5. Downloading an attachment of an unavailable solution returns 404 (was 403 `solution-access`).

**From 0.0.5-m4 to 0.0.6-m4.5** (working memory):

1. User database migrations 0015–0018 (no system migrations, copy — `users/<id>.db.bak-v14`): 0015 rebuilds the `entries` and `edges` tables (new `term`, `task`, `question` types, `contradicts` relation) with `foreign_key_check` validation — the first open takes longer than usual on a large database. 0016 adds file links (`file_refs`, backfilled from `refs:` notes and `data.refs.files` changelog on database open). 0017 adds subagent sessions and token accounting. 0018 adds search across open Vault fields (`vault_fts`, backfilled immediately).
2. Search defaults: the `term` and `question` (answered) types are included in results by default, tasks only via explicit `filters.kinds`. The digest cache key includes type defaults, so digests saved by a previous search with defaults are not found by such a search (they are written again). New keys `[search] w_fts_alias` (0.5) and `contradicts_order` (`true`), `[recall] recovery_tokens` (2000) and `brief_tokens` (800), `[insights] decision_conflict_threshold` (0.80) — see `config.example.toml`.
3. Vault search by words of 3 or more characters matches word prefixes, not substrings (`hub` does not find
   `github`).
4. Reconnect agents — `zam init` in the root of each project: the v2 block is replaced by the v3 block (tasks, questions, dictionary, `refs.files`, `contradicts`, `recovery`/`brief`), `PostToolUse` and `SubagentStart` are added to `.claude/settings.json`, and `PreToolUse` receives `Agent|Task`. For Codex — `PostToolUse` `Bash|apply_patch` and `SubagentStart` (modified Codex hooks require confirmation in `/hooks`). Until the block is updated, the digest reminds you of this.
5. New hook hint toggles (`subagent_start`, `file_context`, `session_journal`, `recovery`) are enabled by default on both the old client and the old server.

**From 0.0.4-m3 to 0.0.5-m4** (agents, index and search):

1. The `[index] chunk_boundary_lambda` default is 0 (was 0.5): on the first open of each database it is re-indexed once in the background (vectors come from the cache, inference runs only for changed sheets, search and writes keep working). The server writes a single WARN line "re-indexing database <user>: changed <keys> — <N> entries", the step is visible in `GET /api/v1/index/status` (`rechunk`) and as a banner on the "Index" page of the WebUI. To keep the M3 indexing, set `chunk_boundary_lambda = 0.5` in `config.toml`.
2. Qdrant defaults — `flush_interval_sec = 3` (was 5) and `shutdown_flush_wait_ms = 14000` (was 10000). Service stop timeout is `max(90, ceil(shutdown_flush_wait_ms / 1000) + 80)` s: at defaults 94 s — update `TimeoutStopSec=94` in your systemd unit and `AppStopMethodConsole 94000` in NSSM.
3. With `rerank=on`, type, scope and `certainty` boosts are also applied to the reranker score: `rerank_score` in the response is the raw reranker score, `score` includes boosts (on the eval set, reliable is above hypothesis in 0.786 of cases instead of 0.571 in M3).
4. Migrations: system 0006 (WebUI user passwords), 0007 (`user_settings` — hook hint types), user 0013 (sessions, impressions, `usage`), 0014 (digest cache). Copies — `system.db.bak-v5` and `users/<id>.db.bak-v12`.
5. Human tokens are no longer used (a human is only a WebUI session): `human: true` on issuance returns 400, and the CLI does not read the `human_token` key from `~/.zeroaimemory/config.toml`. Tokens issued as human tokens work as agent tokens (the server writes a WARN about them at startup).
6. `PATCH`/`DELETE /entries/{id}` require `If-Match: <rev>` (428 without it). Your own scripts over REST that modify journal entries must pass the revision.
7. Reconnect agents — `zam init` in the root of each project (see "Connecting an agent"): the v1 block is replaced by the v2 block without a token, the token from the old block is moved to `~/.zeroaimemory/config.toml` (issue a new token — the old one was stored in the project file), and hooks and `.mcp.json` are added. Until the block is updated, the digest at agent session start reminds you of this.

**What a rollback loses.** `bak-v<N>` copies are database snapshots taken at the moment of an update (the first time the new version opens the database). Rolling back to a copy loses **everything** written after that moment, not just the new entities of the stage: new and modified notes and their revisions, the trash, attachment links (their files in `blobs/` become orphaned), users and tokens issued after the update (copies have no new users at all), settings, and audit. Since 0.0.11-m6 there is a space export (`zam export`), but import is also only available since 0.0.11-m6: the version you roll back to will not accept the archive (`zam import` will respond "server does not support space import: zam-server 0.0.11-m6 or later is required"). Therefore, before rolling back:
- save what you need while the new version is still running — as a space archive from the WebUI: the "Export (.zip)" item in the space menu (human sessions: texts as-is, with secrets; Human and reports too). This is a regular zip with `.md` files: a note from it can be written into the previous version of `zam write --file` by removing the frontmatter service block at the beginning of the file (the first `---` block), and after the new update to 0.0.11-m6 the archive is imported as a whole (`zam import`, matching entries are skipped). You cannot save this way by token: starting from 0.0.14-m7.1, `zam read` and `zam export` return `‹secret›`/`‹secret-T-N›` to the agent instead of values, and a note written after a rollback will get labels instead of secrets (`zam export` writes a line about this to stderr); notes without secrets are available anyway — `zam read <цель> > файл.md` (`zam tree` is their list; in Windows PowerShell 5.1, `>` re-encodes the output to UTF-16 — redirect from `cmd.exe`), and after a rollback — `zam write --file`. A `zam-server backup` copy is not suitable for rollback: only 0.0.11-m6 and later can restore it;
- Save the current databases in full so you can return to the new version: with the server stopped, copy the data directory or at least `system.db`, `users/*.db` **together with their `-wal` and `-shm`** if they exist (if 0.0.11-m6 or later is running — `zam-server backup` is more convenient). Verify the copy not by `du -sh` but by file size or by checking the file listing — see "First — copy the data directory before updating" at the beginning of the section.

**How to swap in a copy (for any rollback).** Since 0.0.17-m7.4, `zam-server rollback --to v<N>` handles this (above, "Rollback by command"): steps 1–3 below are its job, with copy verification before making changes. Manually — with bundles up to 0.0.17. Databases are opened in WAL mode: alongside `system.db` and `users/<id>.db` there are `system.db-wal`/`system.db-shm` and `users/<id>.db-wal`/`users/<id>.db-shm`. The WAL journal is not tied to the database file: if you leave it next to the swapped-in copy, SQLite will apply frames from the new schema to the old one — the database will be corrupted. Procedure:
1. Stop the server normally (Ctrl+C, `systemctl stop`, service stop) and wait for the process to exit. Make sure `zam-server` is not running.
2. Remove the current `system.db`, `users/<id>.db` **and their `*-wal`, `*-shm`** from the data directory (move them to the saved copy from the previous step or delete them).
3. Rename the copies: `system.db.bak-v<N>` → `system.db`, `users/<id>.db.bak-v<N>` → `users/<id>.db`. Remove user databases without a copy of the required version (created after the update) from `users/`: the restored `system.db` does not contain such users.
4. Restore the files from the previous bundle. If the target version requires an index reset (rollback to 0.0.3-m2 — see below), run `zam-server qdrant reset --yes` from the previous bundle now, before starting.
5. Start the previous bundle.

The same applies when restoring a single database from a `bak-v*` copy or backup (see "Index state and reindex"): the server is stopped, and the `-wal`/`-shm` files for that database are removed.

**Rollback to 0.0.3-m2.** `users/<id>.db.bak-v6` and `system.db.bak-v2` copies — follow the procedure above. At step 4, before the first start of the previous version, reset the index — `zam-server qdrant reset --yes`: M2 does not know about journal record checkpoints. The index will be rebuilt from the embedding cache without inference. The rollback to 0.0.3-m2 itself has not been verified by testing.

**Rollback to 0.0.2-m1.** `users/<id>.db.bak-v3` and `system.db.bak-v1` copies — follow the procedure above (M1 does not open databases with the new schema and will fail with an error). The `<data_dir>/qdrant/` directory and `<data_dir>/models/` files from the previous version are not needed and can be deleted.
