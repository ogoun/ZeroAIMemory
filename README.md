# ZeroAIMemory

**English** · [Русский](README.ru.md) · [Documentation](docs/README.md)

[![CI](https://github.com/ogoun/ZeroAIMemory/actions/workflows/ci.yml/badge.svg)](https://github.com/ogoun/ZeroAIMemory/actions/workflows/ci.yml)

ZeroAIMemory is a self-hosted memory service for AI agents. It keeps decisions, tasks, project notes, code references and previous findings available across sessions. Agents retrieve what they need through tools and hooks. You can inspect and edit the same records in a browser.

**Early development.** The API and storage format may change before 1.0. See the [releases](https://github.com/ogoun/ZeroAIMemory/releases), [changelog](CHANGELOG.md) and [project status](docs/en/status.md). The default branch and published packages may differ.

[Install](#install-the-server) · [Connect](#connect-an-agent) · [ZeroAgent](#zeroagent) · [Use memory](#work-with-memory) · [Maintenance](#maintenance) · [Reference](#reference)

## How the pieces fit together

- **`zam-server`** hosts the browser interface, REST API, user databases, file attachments and search. Full-text search works without model inference. An embedding model and Qdrant add semantic retrieval.
- **`zam`** is the client on the agent machine. It connects projects, runs hooks, offers MCP tools and gives you access to the same records from the terminal.
- **A solution** identifies one project across machines and working copies. Its GUID lives in `.zeroaimemory/solution.toml`. Keeping this file when cloning a project preserves the binding. Access still depends on the authenticated user and token.
- **Knowledge** is personal memory shared across your projects. **Rules** holds instructions. **Human** holds private notes. Team proposals and shared solutions have separate access controls.

## Install the server

Download a matching archive from [GitHub Releases](https://github.com/ogoun/ZeroAIMemory/releases) and verify it against `SHA256SUMS`. Windows x64 packages include the MSVC runtime. The Linux x64 server requires glibc 2.35 or later.

| Package | Contents |
| --- | --- |
| `zam-server-<version>-<os>-x64-cpu` | Server, web interface, Qdrant and CLI. Start here for CPU search. |
| `zam-server-<version>-<os>-x64-gpu` | Server bundle with NVIDIA CUDA support and CPU fallback |
| `zam-<version>-<os>-x64` | Client for a separate agent machine |
| `zam-models-…` and `zam-cuda-…` | Optional offline downloads for model weights or runtime libraries |

1. Extract the package. Copy `config.example.toml` to `config.toml`. Review the data directory and listen address.
2. Run `zam-server hash-password` and enter the administrator password. Put the resulting hash in `password_hash` under `[admin]`. Restrict access to the configuration and data directory.
3. For semantic search, run `zam-server models fetch --config config.toml`. You can skip this for full-text search.
4. Start the server with `zam-server serve --config config.toml`. On the same machine, open [the local web interface](http://127.0.0.1:7700/). Use your configured URL if the host or port differs. Use HTTPS for remote connections.
5. Sign in as `admin` and create a personal user under administration. Run `zam-server doctor --config config.toml` to check storage, migrations, indexes, models and backups.

Use `zam-server service install` for a persistent Windows service or systemd unit. See the [installation guide](docs/en/install.md) for service permissions, reverse proxy configuration, offline packages and recovery.

### Language and theme

The web interface defaults to English and follows your system theme. Select **EN** or **РУ** before or after signing in. Choose English or Russian and **System**, **Light** or **Dark**. The theme previews immediately. Escape cancels the preview and **Apply** saves it for this browser origin. Save drafts before changing languages because the page reloads. `zam` and `zam-server` help, the `zam status` summary and the default language for `zam init` and `zam guide` are English. For Russian, set `ZAM_LANG=ru` in the shell, for example `$env:ZAM_LANG='ru'` in PowerShell. `--lang en` or `--lang ru` overrides the language for the generated instructions. Browser preferences are separate.

On phones, tap **☰** to open the tree and select a note. For notes with three or more headings, tap **Contents** to jump to a section. In portrait view it stays at the top as you scroll. Search results scroll above the on-screen keyboard.

## Search memory

Choose **Search** at the top of the tree to ask about all your projects and sections,
including Human, Knowledge, Rules and accessible Team materials. Use the first item
inside a project to limit results to that project. Enter submits, Shift+Enter inserts
a line break and Esc closes the dialog. Each question is searched independently.

Search uses the agent's prompt retrieval path. It returns up to 12 sources. Open any
link to check the original. If an eligible local model is available, the dialog also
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
