# ZeroAIMemory

**English** · [Русский](README.ru.md) · [Documentation](docs/README.md)

[![CI](https://github.com/ogoun/ZeroAIMemory/actions/workflows/ci.yml/badge.svg)](https://github.com/ogoun/ZeroAIMemory/actions/workflows/ci.yml)

ZeroAIMemory is a self-hosted memory service for AI agents. It keeps decisions, tasks, project notes, code references and previous findings available across sessions. Agents retrieve what they need through tools and hooks. You can inspect and edit the same records in a browser.

**Early development.** The API and storage format may change before 1.0. See the [releases](https://github.com/ogoun/ZeroAIMemory/releases), [changelog](CHANGELOG.md) and [project status](docs/en/status.md). The default branch and published packages may differ.

[Guides](#guides) · [Install](#install-the-server) · [Connect](#connect-an-agent) · [ZeroAgent](#zeroagent) · [Use memory](#work-with-memory) · [Maintenance](#maintenance) · [Reference](#reference)

## Guides

[Install ZeroAIMemory](#install-zeroaimemory) · [Install the agent](#install-the-agent) · [Install the Operator](#install-the-operator) · [Connect to a ZeroAIMemory server](#connect-to-a-zeroaimemory-server)

You can use the server with any supported MCP or CLI client. ZeroAgent and the Operator are optional. If you already have a server, [connect your client](#connect-to-a-zeroaimemory-server).

### Install ZeroAIMemory

Run one block on the server machine. It downloads [ZeroAIMemory 0.0.51 for CPU](https://github.com/ogoun/ZeroAIMemory/releases/tag/v0.0.51), checks SHA-256 and starts the server with full-text search. Set the `admin` password when prompted. Only its hash goes into `config.toml`. The server listens on loopback. For remote access, configure HTTPS through a reverse proxy.

**Windows x64 · PowerShell**

```powershell
& {
  $ErrorActionPreference = 'Stop'
  $pkg = 'zam-server-0.0.51-windows-x64-cpu'
  $url = 'https://github.com/ogoun/ZeroAIMemory/releases/download/v0.0.51'
  $zip = Join-Path $env:TEMP "$pkg.zip"
  $dir = Join-Path $env:LOCALAPPDATA $pkg
  if (Test-Path -LiteralPath $dir) { throw 'Already installed' }
  curl.exe -fL --retry 2 "$url/$pkg.zip" -o $zip
  if ($LASTEXITCODE -ne 0) { throw 'Download failed' }
  if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne 'd4ddc53bcc24dcda7fffd51c9ce8bc1cbd122bd13562d25a9dc824be48797f3a') { throw 'SHA256' }
  Expand-Archive -LiteralPath $zip -DestinationPath $env:LOCALAPPDATA
  Set-Location -LiteralPath $dir
  $hash = .\zam-server.exe hash-password
  if ($LASTEXITCODE -ne 0) { throw 'Password setup failed' }
  '[server]', 'bind = "127.0.0.1:7700"', '[admin]', ('password_hash = "' + $hash + '"') |
    Set-Content -Encoding ascii -LiteralPath config.toml
  .\zam-server.exe serve --config config.toml
}
```

**Linux x86-64 · Bash, glibc 2.35 or later**

```bash
(
  set -eu
  umask 077
  pkg=zam-server-0.0.51-linux-x64-cpu
  url=https://github.com/ogoun/ZeroAIMemory/releases/download/v0.0.51
  cd "$HOME"
  if [ -e "$pkg" ]; then
    echo 'Already installed' >&2
    exit 1
  fi
  curl -fL --retry 2 "$url/$pkg.tar.gz" -o "$pkg.tar.gz"
  echo "49ddbddf7817b927feeaae17794baa22537e6abf160f5428d72ad70101fb58c4  $pkg.tar.gz" | sha256sum -c -
  tar -xzf "$pkg.tar.gz"
  cd "$pkg"
  hash=$(./zam-server hash-password)
  printf '[server]\nbind = "127.0.0.1:7700"\n[admin]\npassword_hash = "%s"\n' "$hash" > config.toml
  ./zam-server serve --config config.toml
)
```

Keep the process running. Open [the local web interface](http://127.0.0.1:7700/), sign in as `admin` and create a personal account under **Administration → Users**. Store the initial administrator token securely. Issue a separate user token for the agent.

After Ctrl+C, restart from the same directory. It contains `config.toml` and your memory in the `data` folder.

**Windows**

```powershell
Set-Location -LiteralPath "$env:LOCALAPPDATA\zam-server-0.0.51-windows-x64-cpu"
.\zam-server.exe serve --config config.toml
```

**Linux**

```bash
cd "$HOME/zam-server-0.0.51-linux-x64-cpu" && ./zam-server serve --config config.toml
```

Next, [connect a client](#connect-to-a-zeroaimemory-server). Semantic search also needs an embedding model. See the [server setup guide](#install-the-server).

### Install the agent

Copy the entire block for your OS. It downloads [ZeroAgent 0.0.28](https://github.com/ogoun/ZeroAgent/releases/tag/v0.0.28), checks SHA-256, adds `bfg` to your user `PATH` and prints `bfg 0.0.28`. These commands are for a fresh installation under a regular user account. If you already have another version, check `Get-Command bfg` or `command -v bfg` first.

For an additional [signature check](https://github.com/ogoun/ZeroAgent/blob/v0.0.28/docs/en/release.md), omit `bfg --version` from the block and run it after verification.

<details>
<summary><strong>Windows x64 · PowerShell 5.1 or later</strong></summary>

You need `curl.exe`. The command works immediately in this window. Restart the terminal app for other windows to pick up the new path.

```powershell
& {
  $ErrorActionPreference = 'Stop'
  $pkg = 'ZeroAgent-0.0.28-windows-x86_64'
  $url = 'https://github.com/ogoun/ZeroAgent/releases/download/v0.0.28'
  $root = Join-Path $env:LOCALAPPDATA 'Programs'
  $bin = Join-Path $root $pkg
  $zip = Join-Path $env:TEMP "$pkg.zip"
  if (Test-Path -LiteralPath $bin) { throw 'Already installed' }
  curl.exe -fL --retry 2 "$url/$pkg.zip" -o $zip
  if ($LASTEXITCODE -ne 0) { throw 'Download failed' }
  if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne '657e797a84b8f01a11a3bc86cbe35f551eb109443b77c70018116b95500c9140') { throw 'SHA256' }
  Expand-Archive -LiteralPath $zip -DestinationPath $root
  $old = [Environment]::GetEnvironmentVariable('Path', 'User')
  if ($bin -notin ($old -split ';')) {
    [Environment]::SetEnvironmentVariable('Path', "$bin;$old", 'User')
  }
  $env:Path = "$bin;$env:Path"
  bfg --version
}
```

</details>

<details>
<summary><strong>Linux x86-64 · Bash, including Debian 12 and 13</strong></summary>

You need `curl`, `tar`, `gzip` and `coreutils`. On minimal Debian or Ubuntu, run `sudo apt-get update && sudo apt-get install -y ca-certificates curl tar gzip coreutils`. This block installs `bfg` in `~/.local/bin` and adds that directory to `~/.bashrc`.

```bash
export PATH="$HOME/.local/bin:$PATH"
(
  set -eu
  pkg=ZeroAgent-0.0.28-linux-x86_64
  url=https://github.com/ogoun/ZeroAgent/releases/download/v0.0.28
  mkdir -p "$HOME/.local/opt"
  cd "$HOME/.local/opt"
  dist="$HOME/.local/bin/versions/0.0.28"
  if [ -e "$HOME/.local/bin/bfg" ] || [ -L "$HOME/.local/bin/bfg" ] || [ -e "$dist" ]; then
    echo 'Already installed' >&2
    exit 1
  fi
  curl -fL --retry 2 "$url/$pkg.tar.gz" -o "$pkg.tar.gz"
  echo "959a80602c8c61949942d41c39e8c402bf5eb6cd485c02aaf92052cf6246c649  $pkg.tar.gz" | sha256sum -c -
  mkdir -p "$HOME/.local/bin/versions"
  mkdir -m 755 "$dist"
  tar -xzf "$pkg.tar.gz" --strip-components=1 -C "$dist"
  install -m755 "$dist/bfg" "$HOME/.local/bin/bfg"
  line='export PATH="$HOME/.local/bin:$PATH"'
  touch "$HOME/.bashrc"
  grep -qxF "$line" "$HOME/.bashrc" 2>/dev/null || echo "$line" >> "$HOME/.bashrc"
  bfg --version
)
```

</details>

Keep the installation folder on Windows and `~/.local/bin/versions/0.0.28` on Linux. They contain signed Operator updates for both operating systems.

**First run.** Open a terminal in your project folder. By default the agent uses a running llama.cpp server at `http://127.0.0.1:8080`. Chat requires a model that supports tool calls. You can set up nodes and memory before starting a model.

```sh
bfg ui
```

Leave this terminal open. Follow the link it prints and enter the one-time code. For a terminal session, run `bfg` instead of `bfg ui`. Review the project instructions before trusting the folder. Try asking “Read the README and tell me how to run the tests.”

### Update from the browser

Starting with **0.0.3**, run `bfg ui` and sign in from the computer that started it. When a newer stable release is available, select **↑ Update to** next to **Ready to work**. You can keep working during the download. If a task or approval is pending, the update waits. Select the waiting button to cancel the restart. Send or remove attachments and close remote terminals first.

ZeroAgent verifies both signed Operator packages, keeps the previous executable in `versions/<version>/previous` beside `bfg`, and restarts on the same address. Your project, conversation and text drafts return in the tab. Paused jobs stay paused. If the new UI fails to start, ZeroAgent tries the previous executable. The separate relay updates independently.

The owner’s browser checks GitHub when opened and hourly while visible. The check sends no project, prompts or model credentials. Set `ZA_NO_UPDATE_CHECK=1` before launch to disable it. [Update and recovery details](https://github.com/ogoun/ZeroAgent/blob/v0.0.28/docs/en/release.md).

<details>
<summary><strong>Upgrade from 0.0.1 or 0.0.2</strong></summary>

Let work finish, close the running agent instances and keep the profile. On Windows run the installation block above. It prepends the new folder to your user PATH. Verify the path with `Get-Command bfg`. For an existing Linux installation in `~/.local/bin`, use this block in place of the first installation. It saves the previous binary in `versions/0.0.28/previous`.

```bash
(
  set -eu
  bin="$HOME/.local/bin"
  test -f "$bin/bfg" && test ! -L "$bin/bfg" || exit 1
  case "$("$bin/bfg" --version)" in
    "bfg 0.0.1"|"bfg 0.0.2") ;;
    *) echo 'Check the installed version' >&2; exit 1 ;;
  esac
  pkg=ZeroAgent-0.0.28-linux-x86_64.tar.gz
  dist="$bin/versions/0.0.28"
  mkdir -p "$bin/versions"
  mkdir -m 755 "$dist"
  curl -fL --retry 2 "https://github.com/ogoun/ZeroAgent/releases/download/v0.0.28/$pkg" -o "$dist/$pkg"
  echo "959a80602c8c61949942d41c39e8c402bf5eb6cd485c02aaf92052cf6246c649  $dist/$pkg" | sha256sum -c -
  tar -xzf "$dist/$pkg" --strip-components=1 -C "$dist"
  test "$("$dist/bfg" --version)" = "bfg 0.0.28"
  install -Dm755 "$bin/bfg" "$dist/previous/bfg"
  install -m755 "$dist/bfg" "$dist/next"
  mv -T "$dist/next" "$bin/bfg"
  "$bin/bfg" --version
)
```

</details>

### Install the Operator

**Install via SSH in the current build.** Open **Settings → Nodes → Install via SSH**. On small screens with an existing node, select **Add node** first. Enter the node IP (default port 22), username and password or an Ed25519 OpenSSH key. You can edit the suggested alias. The first step retrieves the host key without sending credentials. Compare it with `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub` on Debian or `ssh-keygen -lf "$env:ProgramData\ssh\ssh_host_ed25519_key.pub"` in PowerShell on the node. Choose **Trust and install** within five minutes. The agent remembers the host key for that IP and port and blocks changed keys. It does not store passwords or private keys.

`bfg`, `bfg ui` and `bfg daemon` start the Operator listener on `0.0.0.0:7744` by default. This includes all IPv4 interfaces. The web UI stays local. If the port is busy, check **Settings → Nodes** and choose a free address. Stopping the listener in the UI lasts until restart. Set `ZA_OPERATOR_LISTEN` to `off` or a specific `IP:port` before starting the agent to override the default. The node connects back to the local IP selected by the SSH route. Restrict inbound TCP access to the node in your firewall. The installer needs SSH and SFTP with a shared home directory. It selects a compatible executable, verifies the transfer and registers the node. Windows builds that include the Linux x86-64 binary can install on Debian x86-64. An existing installation directory will not be overwritten.

SSH installation configures startup at boot under the SSH account. On Linux, a new installation as `root` uses a system service with root privileges, even on appliances without a user session. Standard accounts use a systemd user service and need permission to enable lingering. Existing user services keep their original scope. Windows requires permission to create a Task Scheduler boot task. It runs with limited privileges and stores no password. The installer checks the OS registration and waits for the node to check in after SSH closes. Try [a one-time request in chat](https://github.com/ogoun/ZeroAgent/blob/v0.0.20/README.md#one-node-from-chat). Grant [job permissions](https://github.com/ogoun/ZeroAgent/blob/v0.0.20/README.md#group-tasks-and-local-commands) on the node. Groups need separate project access.

Run `~/ZeroAgent-Operator/bfg operator autostart status` on Linux or `.\ZeroAgent-Operator\bfg.exe operator autostart status` from your home directory in PowerShell. Look for `enabled`. For details, run `systemctl status zeroagent-operator.service` for the system service or `systemctl --user status zeroagent-operator.service` for a user service. On Windows check the task named `ZeroAgent Operator` followed by the user SID.

Replace `status` with `enable` on a previously registered node with the updated executable, or `disable` to remove boot startup. `operator stop` stops the current process. `operator forget NAME` also removes the startup entry. Linux lingering stays enabled because other user services can rely on it. Extra permissions from a manual session do not carry over to the next boot.

**Manual installation with an invitation**

**On the node**, follow [Install the agent](#install-the-agent) for the node's OS up to and including the version check. The same `bfg` binary contains the Operator. You can skip the UI, model and memory token on the node. For example, with a Windows agent and a Debian node, run only the Linux installation block on Debian.

**On the agent machine**, replace `192.168.1.10` in all examples with the agent's IP address reachable from the node. Allow inbound TCP on port `7744` only from the node's address. If the agent is already listening on this port, skip the next command. Otherwise, start a standalone listener in one terminal and leave it running.

```sh
bfg operator serve --listen 192.168.1.10:7744
```

In `bfg ui`, check the listening address under **Settings → Nodes**. In a second terminal on the agent machine, use the same account to issue an invitation with a unique node name.

```sh
bfg operator invite node-1
```

**On the node**, run the block for your OS and paste the single line of invitation text at the hidden prompt. It works once and expires in ten minutes. Use a secure channel and keep the invitation out of chat and command history.

**Windows · PowerShell**

```powershell
& {
  $ticket = Read-Host 'bfg invite' -AsSecureString
  [Net.NetworkCredential]::new('', $ticket).Password | bfg operator join --agent 192.168.1.10:7744 --autostart
}
```

**Linux · Bash**

```bash
(
  IFS= read -rs -p 'bfg invite > ' ticket
  echo
  printf '%s\n' "$ticket" | bfg operator join --agent 192.168.1.10:7744 --autostart
)
```

On the node, `--autostart` sets up startup at boot and starts the Operator immediately. Linux requires systemd. On Windows the account must be able to create a boot task. Check both settings on the node. Each should report `enabled`.

```sh
bfg operator autostart status
bfg operator updates status
```

**On the agent machine**, run `bfg operator list`. Look for the last response time beside `node-1`. Check the version under **Nodes**. If you started a standalone `operator serve`, use the same address after restarting it. Once connected, the Operator downloads signed updates while idle. For group jobs, grant a trusted project access to the nodes.

To run in the foreground, omit `--autostart` on first registration and run `bfg operator run` on the node. For an existing registration, use `bfg operator autostart enable` to start at boot. To disconnect, stop the worker, run `bfg operator revoke node-1` on the agent machine and `bfg operator forget node-1` on the node.

#### Update the Operator

Update the agent first. **Settings → Nodes** shows the version and update mode for each node. If the version is missing, replace `bfg` once under the original account and restart the service. On Debian after SSH installation, run `systemctl --user restart zeroagent-operator.service`. Keep the same profile and executable path. No new `join` is needed.

Starting with 0.0.2, signed updates are enabled by default for both SSH and manual installations, regardless of the directory name. A previous opt-out remains in effect. An update replaces the running Operator's `bfg` file, so keep a separate copy if other applications need a fixed version. On 0.0.1, a manual installation outside `ZeroAgent-Operator` may need a one-time opt-in. Run these commands on the node from the directory containing the Operator. On Windows use `.\bfg.exe` in place of `./bfg`.

```sh
./bfg operator updates status
# To opt back in, run ./bfg operator updates enable
# To opt out, run ./bfg operator updates disable
```

Self-update runs during ordinary `operator run` on x86-64 Linux and Windows. One-shot, read-only, explicit permission and custom recipe modes skip replacement. An idle Operator requests an update only when the agent runs a newer version. The agent distributes its own release. Both sides check the publisher signature, OS, version, size and SHA-256. The Operator tests startup, leaves a `bfg.previous-*` backup and restarts with its existing profile. If verification fails it keeps running and retries in a minute.

Keep the **entire signed package** on the agent machine. A paired package includes `release.json`, `release.json.sig` and an `operator-updates/` directory for the other OS. Run the included `bfg` in place or use the [standalone updater](https://github.com/ogoun/ZeroAgent/blob/v0.0.20/docs/en/release.md), which keeps these files in `versions/<version>/` beside the active command. Start `bfg ui` and check each node's reported version after it reconnects. A green connection indicator alone confirms only connectivity.

For a manual distribution, put the signed release for each target in `ZA_HOME/operator-updates/linux-x86_64/` or `ZA_HOME/operator-updates/windows-x86_64/`. The agent checks that location first, then its installed version and the unpacked package. Nodes need no GitHub access. The update requires a strictly higher version and a valid publisher signature.

#### Protect service maintenance

Update the controller first, then the worker. In **Nodes**, choose a node or select several, open **Maintenance protection** and enable it. Finish pending jobs and cancel recurring changes first. Existing registrations keep their previous policy until you enable protection. It also applies in automatic approval mode. With protection on, only built-in observations and recovery plans are allowed. A worker without plan support stays available for observations. Check `maintenance` (worker support) and `maintenance_required` (controller policy) in inventory.

Before downtime, test a consistent backup and its restore on an isolated copy. For one exact node, the agent submits one `operator_task` with action `command`, the change script and a `maintenance` object. Review the entire plan together.

1. `precheck` checks the baseline, backup and recovery prerequisites without making changes (120 seconds).
2. The worker saves the recovery plan locally before running `command` (900 seconds). The change must exit maintenance mode itself.
3. `verify` checks the target version, service, data and user access (120 seconds).
4. On failure the worker runs `rollback` (300 seconds) and checks `restored` (120 seconds) up to three times. Recovery must be safe to repeat and safe before any change. After a crash the next worker startup checks the baseline first and recovers offline, without replaying the change.

Exit 0 means the target checks passed. Code 70 means the change never started. Code 71 means the previous state was verified. Code 72 requires immediate intervention. The warning persists until a later plan verifies the node. A pending receipt does not establish success. Check the batch before scheduling more work.

Each script runs independently. Use explicit error handling, meaningful nonzero exit codes and a check for maintenance mode being off on both paths. A worker checks exit codes and cannot assess backup contents or script correctness. Keep scripts below the timeouts, including package manager locks. Each script can use up to 4096 bytes and the serialized command up to 12 KiB. Never put secrets in the plan. Verify OS restart settings after upgrades. Older startup registrations may need to be recreated for automatic restart after failure. Manual workers need a restart after a crash. Keep independent monitoring, recovery access and tested backups for host or storage failure.

### Connect to a ZeroAIMemory server

Use the server root URL, such as `http://127.0.0.1:7700` on the same machine or `https://memory.example.org` for a remote server. Omit `/api/v1` when entering the URL in `bfg`. If your server is running, go straight to token creation. Basic memory access works without installing the separate `zam` client.

**If you have SSH access to the server**, you can open a tunnel from the agent machine. Replace `user@server` with your login and server name. Keep this window open and use `http://127.0.0.1:7700` on the agent machine.

```sh
ssh -N -L 127.0.0.1:7700:127.0.0.1:7700 user@server
```

**1. Issue a token.** Sign in to your ZeroAIMemory account and open **Account → My tokens → Issue token**. Name it `bfg`. Check the owner’s name and ID before issuing or copying the token. `all` covers only the projects available to that account. Choose `ro` to read an existing project or `rw` to create a solution or write entries. Restrict access to the projects you need if they already exist. Save the token in a password manager. Keep it out of chat and project files.

<details>
<summary><strong>Without a browser · issue a token in the terminal</strong></summary>

This option grants `rw` across all projects your account can access. Run it once in a private terminal with output logging disabled. For a remote server, replace `http://127.0.0.1:7700` with its trusted HTTPS URL, keeping the API path in the command. Enter your login and password. Save the printed token in a password manager.

**Windows · PowerShell**

```powershell
& {
  $ErrorActionPreference = 'Stop'
  $api = 'http://127.0.0.1:7700/api/v1/auth'
  $login = Read-Host 'Login'
  $pw = Read-Host 'Password' -AsSecureString
  $body = @{login=$login; password=[Net.NetworkCredential]::new('', $pw).Password} | ConvertTo-Json
  $opts = @{Method='Post'; ContentType='application/json'; MaximumRedirection=0}
  $session = Invoke-RestMethod "$api/login" @opts -SessionVariable jar -Body ([Text.Encoding]::UTF8.GetBytes($body))
  $opts.WebSession = $jar
  $opts.Headers = @{'x-csrf-token'=$session.csrf}
  try {
    (Invoke-RestMethod "$api/tokens" @opts -Body '{"name":"bfg","access":"rw"}').plaintext
  } finally { Invoke-RestMethod "$api/logout" @opts | Out-Null }
}
```

**Linux · Bash and Python 3**

```bash
python3 -c '
import getpass, http.cookiejar, json, urllib.request as req
api = "http://127.0.0.1:7700/api/v1/auth/"
client = req.build_opener(req.HTTPCookieProcessor(http.cookiejar.CookieJar()))
headers = {"Content-Type": "application/json"}
def post(path, data):
    request = req.Request(api + path, json.dumps(data).encode(), headers)
    return client.open(request, timeout=15).read()
session = post("login", {"login": input("Login > "), "password": getpass.getpass()})
headers["x-csrf-token"] = json.loads(session)["csrf"]
try:
    print(json.loads(post("tokens", {"name":"bfg", "access":"rw"}))["plaintext"])
finally:
    post("logout", {})
'
```

</details>

**2. Connect the current folder.** Choose either the browser or the terminal.

**In the browser**, start `bfg ui` in the project folder. Open **Project → Connect ZeroAgentMemory → Connect server**. Fill in the address and token, test the connection and save it. Select the existing solution or **Create here using the folder name**. Review the directory, confirm trust and select **Read only** or **Full access**. Change access later under **Project → ZeroAgentMemory settings**.

**In the terminal**, run one block in the project folder. Enter the token at the hidden prompt. It will be available to this `bfg` process until it exits.

**Windows · PowerShell**

```powershell
& {
  $previous = $env:ZA_MEMORY_TOKEN
  $token = Read-Host 'ZeroAIMemory token' -AsSecureString
  $env:ZA_MEMORY_TOKEN = [Net.NetworkCredential]::new('', $token).Password
  try { bfg } finally { $env:ZA_MEMORY_TOKEN = $previous }
}
```

**Linux · Bash**

```bash
(
  IFS= read -rs -p 'ZeroAIMemory token > ' token
  echo
  ZA_MEMORY_TOKEN="$token" bfg
)
```

Enter each command separately in the `bfg` session. Answer `y` to a `[y/N]` prompt only after reviewing the address, folder and permissions.

| Action | Command in bfg |
| --- | --- |
| Set the address on first connection | `/memory setup`, then the server root URL |
| Review the project instructions and confirm trust | `/trust` |
| Choose **one** binding | Use `/memory init` for a new solution or `/memory bind ID` for an existing one, replacing `ID` with the solution UUID. Skip this step if `.zeroaimemory/solution.toml` already exists |
| Select access for this session | `/memory read` for search and retrieval or `/memory full` for writes and session snapshots |
| Check the result | `/memory status` |

**3. Verify access.** In either interface, `/memory status` should show `token accepted`, `trust true`, the solution ID and an active mode. If you see `off` or `unchecked`, check trust, binding and access mode. Confirm access again after restarting. To test with a model, ask the agent to find a known project note and return its link.

### Remove or restore a project

Open **⋯** beside a project and select **Delete project…**. Check the identifier, enter the project name and choose **Move to trash**. Project owners can also do this in **My solutions**. Administrators use **Solutions**. Agent tokens cannot move or restore projects.

The project leaves the tree and search results. Members and agents lose access. The server keeps the data until you restore the project in **Project trash**. Restoration keeps the same project ID and restores previous member access. Files on disk, local histories and copies already downloaded stay where they are. In bfg, **×** only removes the project from that profile's list.

## How the pieces fit together

- **`zam-server`** hosts the browser interface, REST API, user databases, file attachments and search. Full-text search works without model inference. An embedding model and Qdrant add semantic retrieval.
- **`zam`** is the client on the agent machine. It connects projects, runs hooks, offers MCP tools and gives you access to the same records from the terminal.
- **A solution** identifies one project across machines and working copies. Its GUID lives in `.zeroaimemory/solution.toml`. Keeping this file when cloning a project preserves the binding. Access still depends on the authenticated user and token.
- **Knowledge** is personal memory shared across your projects. **Rules** holds instructions. **Human** holds private notes. Team proposals and shared solutions have separate access controls.

## Install the server

For a first installation, open [Connect to a ZeroAIMemory server](#connect-to-a-zeroaimemory-server) and expand **Need a server?** The Windows and Linux commands download and verify the CPU package before extraction. Other builds are available on [GitHub Releases](https://github.com/ogoun/ZeroAIMemory/releases). Windows x64 packages include the MSVC runtime. The Linux x64 server requires glibc 2.35 or later.

| Package | Contents |
| --- | --- |
| `zam-server-<version>-<os>-x64-cpu` | Server, web interface, Qdrant and CLI. Start here for CPU search. |
| `zam-server-<version>-<os>-x64-gpu` | Server bundle with NVIDIA CUDA support and CPU fallback |
| `zam-<version>-<os>-x64` | Client for a separate agent machine |
| `zam-models-…` and `zam-cuda-…` | Optional offline downloads for model weights or runtime libraries |

From the installation directory, run `./zam-server models fetch --config config.toml` for semantic search models and `./zam-server doctor --config config.toml` to check the installation. Use `./zam-server service install` for a persistent Windows service or systemd unit. See the [installation guide](docs/en/install.md) for permissions, reverse proxy configuration, offline packages and recovery.

### Language and theme

The web interface defaults to English and follows your system theme. Select **EN** or **РУ** before or after signing in. Choose English or Russian and **System**, **Light** or **Dark**. The theme previews immediately. Escape cancels the preview and **Apply** saves it for this browser origin. Save drafts before changing languages because the page reloads. `zam` and `zam-server` help, the `zam status` summary and the default language for `zam init` and `zam guide` are English. For Russian, set `ZAM_LANG=ru` in the shell, for example `$env:ZAM_LANG='ru'` in PowerShell. `--lang en` or `--lang ru` overrides the language for the generated instructions. Browser preferences are separate.

On phones, tap **☰** to open the tree and select a note. For notes with three or more headings, tap **Contents** to jump to a section. In portrait view it stays at the top as you scroll. Search results scroll above the on-screen keyboard.

## Search memory

Select a project name to see its tasks, recent conversations and decisions. The arrow expands the tree. From the project page you can create a note, open search or connect an agent. The **ZeroAgent (bfg)** guide explains project access and how to verify the connection.

Use **Ctrl+K** for quick navigation. In **Search**, choose **Find entry** for links only or **Ask a question** for an answer when a local model is available. Choose **This project** or **All memory** and clear **Human** to exclude that section from a global search. Reopening search in the same tab checks the results against your current access without asking the model again.

Choose **Search** at the top of the tree to ask about all your projects and sections,
including Human, Knowledge, Rules and accessible Team materials. Use the first item
inside a project to limit results to that project. Enter submits, Shift+Enter inserts
a line break and Esc closes the dialog. Each question is searched independently.

For a possible typo, the dialog can suggest a revised query using words from at
least two of the returned sources. Select it to edit the draft. Only you can
submit the new query. The original results stay visible.

Search uses the agent's prompt retrieval path. It returns up to 12 sources. Open any
link to check the original. In **Ask a question**, if a local model is available, the dialog also
shows a Markdown answer based on the excerpts. When the model is unavailable the
links still work. This dialog does not grant agents access to Human.

Scheduled reflection reviews notes and rules. Nightly cleanup separately proposes
changes to insights (including gotchas and failures) and terms. It finds exact
duplicates even without embeddings. Review a proposed merge or removal of repeated
sentences in **Proposals**. Inspect the sources and triggers before applying it.
Journal changes require approval. Tasks, questions and reports remain searchable records.

## Connect an agent

Open the agent connection page in the web interface. Choose an agent, issue a dedicated token with the access it needs and install the client using the generated instructions. Keep tokens out of the project, chat and shared terminal logs.

| Agent | `zam init --agent` | Project instructions | MCP configuration |
| --- | --- | --- | --- |
| Claude Code | `claude` | `CLAUDE.md` | `.mcp.json` |
| Codex | `codex` | `AGENTS.md` | `.codex/config.toml` |
| Kimi Code | `kimi` | `AGENTS.md` | `.kimi-code/mcp.json` |

Run the generated `zam init` command in the project root. For example, with a token already configured for the server or supplied to the session through `ZAM_TOKEN`, connect Codex to a local server.

```sh
zam init --url http://127.0.0.1:7700 --agent codex
zam status
zam guide
```

Review the proposed project changes. Initialization registers or binds a solution, sets up agent instructions, MCP and hooks, and can migrate and disable built-in agent memory. Review `zam init --help` for opt-outs. Kimi hooks are user-wide. For clients without hooks, use `--no-hooks` and configure the client according to its MCP instructions.

Credentials saved by `zam init --token` are stored in `~/.zeroaimemory/config.toml`. The project binding is separate. Use `--url-to home` for a machine-local server URL. To connect an existing project, select its existing solution before generating the command. Use the migration option on the connection page to generate a task for reviewing and importing previous notes, session history, documentation and Git decisions. Check duplicates and sensitive data before importing.

### ZeroAgent

Run `bfg ui` in the project and enter the code printed by the terminal. Open the memory settings with `/memory setup`. Supply the root server URL and a dedicated token in the masked field. Choose the project access level and connect. Checking reachability alone does not grant project access.

Keep a valid `.zeroaimemory/solution.toml`. If the project already exists on the server, choose it in the UI or use `/memory bind ID` in a trusted folder. Use `/memory init` for a new solution. Confirm the result with `/memory status`. Choose `/memory` for hints, `/memory read` for retrieval or `/memory full` for authorized writes and snapshots. In the terminal, pass the token through `ZA_MEMORY_TOKEN`.

### ZeroAgent work history

Open your project and select **Work in progress**. Expand a conversation to see its snapshots, then select **Conversation and actions** to read the saved steps. A link opens the session in a separate tab. While visible, the journal checks for changes every ten seconds. You can also select **Refresh**. When available, the preview shows the latest action and reply. Open a task’s waiting indicator to review the saved session. Answer in the corresponding ZeroAgent conversation. The view covers up to 500 recent sessions in the project. Older clients may only provide a snapshot. An open session can also indicate a disconnected client.

To record steps, use a version of bfg with journal support, a trusted project, `/memory full`, write access and session logging. The agent stores masked messages and action summaries. Raw tool output stays on the original device. On that device, type **Continue** to resume a compatible paused run. From another device you can review saved steps. Verify outstanding Operator jobs before making changes.

## Work with memory

Use search to locate records, then open the ones relevant to the task. Long notes support summaries, outlines and focused retrieval. Session recall can avoid returning unchanged content. Inspect the sources and revision before recording a decision.

```sh
zam search "bad interpreter" --mode chunks
zam read "Build/Windows" --section "Dependencies"
zam log insight --kind gotcha --title "Use LF for shell scripts" --trigger "file_glob:**/*.sh" < note.md
zam task new --title "Update CI" --next "Check the workflow" < plan.md
zam code sync
zam code status
```

| Need | Where to look |
| --- | --- |
| Find a decision, failure or experiment | Search notes and insights. Check evidence, linked files, status and revisions. |
| Resume a project | Review open tasks, blockers, next steps, questions, ideas and the last session snapshot. |
| Understand a code change | Sync the code map. Inspect symbols, references and impact. Verify any knowledge linked to changed files. |
| Share findings | Publish a report with relative links or propose an entry to team memory. Review who can read the destination. |
| Keep credentials separate | Use Vault with scoped tokens. Back up the master key separately from the data. |
| Review changes | Compare revisions, restore a previous version, check the change journal and compare releases. |

The browser also supports document previews, attachments, OCR jobs, Markdown editing, diagrams, imports and exports. Availability of search and recognition features depends on your installed components.

### Memory checks and self-reflection

Nightly checks use probes to test whether expected records can be retrieved. Review verdicts, missed probes and token usage. A successful retrieval check alone cannot establish that a model's answer is correct.

To enable periodic review for a note you own, open its self-reflection settings. Choose the interval and review mode. Enabling review queues the first run. Accepted changes create a new revision. The history lets you inspect and restore earlier text.

| Mode | How changes are reviewed |
| --- | --- |
| Agent | Assign a token with write access. Run `bfg reflect` for one item or `bfg reflect --watch` to keep processing. |
| Local model with agent review | The local model makes two to five passes. The reviewer sees the original and the plan, then accepts or rejects each item. Select a reviewer with `bfg reflect --watch --model NAME`. |
| Local model | The server runs up to five passes and applies validated edits automatically. Enable internal work and configure a local or LAN model for the task. |

Review can shorten repetitions, reorganize a note and clarify details from quoted evidence. Automated checks cannot guarantee that the meaning survives. Each local pass receives a single note up to 48 KiB and its previous draft. Attachments and Human notes are excluded. Changing the source invalidates the old draft.

### Authorize a specific Human note

Start `bfg human`, verify the local model and session, then open the assignment action on a Human note. Choose one to eight note revisions totaling at most 128 KiB. Specify the task, exclusions and destination in Knowledge or the bound project. Review who can read the resulting note. A project destination requires a trusted, bound directory.

Approve a single transfer and enter the issued number in the waiting terminal within ten minutes. Only the selected text revisions are transferred. Originals and attachments remain in Human.

### Proxy and usage

The optional memory proxy listens on loopback, normally port 7811. It routes supported agent requests and can report usage by model, project, day and session. Inspect the existing provider configuration before enabling it. Enable one agent explicitly, for example `zam proxy enable codex`. Use `zam proxy status` to check routing, `zam proxy restart` to drain and restart, or `zam proxy disable codex` to restore direct routing. Stopping the process alone allows a later hook to start it again.

To measure savings, compare complete runs on equivalent tasks, including retries, tools, cached input and answer quality. Retrieval and model work can add cost. Check session records and provider accounting before drawing conclusions.

## Maintenance

- Run `zam status` for the active account and solution. Use `zam update` to match a client to its server.
- Run `zam-server doctor` to check the data directory. Inspect the report before using repair options.
- Use `zam-server backup` for an online backup. Keep the Vault master key separate. Test restoration on an isolated instance. Stop the destination server before `zam-server restore`.
- For service installations check updates in the web administration panel. Use `zam-server update check` and `zam-server update status` for diagnostics. Back up before upgrading. Database rollback to pre-migration copies can lose later writes.

## Reference

[Installation and operation](docs/en/install.md) · [CLI, MCP and REST](docs/en/cli-reference.md) · [API compatibility](docs/en/api-compat.md) · [Context schema](docs/context-v2.schema.json) · [Features](docs/en/features.md) · [Architecture](docs/en/architecture.md) · [Build and test](docs/en/development.md)

## License and third-party components

ZeroAIMemory is released under the [MIT license](LICENSE). Packaged third-party software has its own licenses. See [license files](deploy/licenses/) and `LICENSES/` in the distribution for notices and source links, including the EPL-2.0 ELK graph layout component, tree-sitter grammars and platform runtimes.

The optional NVIDIA packages are subject to the [CUDA and cuDNN terms](deploy/licenses/nvidia/). The `bge-m3` and `bge-reranker-v2-m3` models are distributed under MIT and Apache-2.0 respectively. **`jina-reranker-v2` is for noncommercial use only under CC-BY-NC-4.0.** It is excluded from model archives and requires explicit acceptance with `--accept-nc-license`. For commercial CPU deployments, set `ml.rerank_model_cpu = "bge-reranker-v2-m3"`.
