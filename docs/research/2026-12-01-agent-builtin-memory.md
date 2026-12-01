# Встроенная память агентов кодирования: где лежит, как выключить, как перенести

Дата: 2026-12-01. Для M8.7 §7: `zam init` выключает встроенную память агента и переносит её
записи в ZeroAIMemory (`q:01M8RMPP75EF1BPRD08MSCA8QJ` → вариант А, распространено владельцем на
все агенты).

Источники — документация, changelog и исходники на GitHub (ссылки в таблице). «Не найдено»
значит, что в источниках этого не нашли. Это не доказательство, что функции нет.

## Сводка

| Агент (версия) | Память | Где | Выключить по проекту | Глобально | Перенос |
|---|---|---|---|---|---|
| Claude Code 2.1.333 | auto memory, вкл. | `~/.claude/projects/<slug>/memory/*.md` + индекс `MEMORY.md`; `CLAUDE_CONFIG_DIR`, `autoMemoryDirectory` | `autoMemoryEnabled: false` в `.claude/settings.local.json` | то же в `~/.claude/settings.json`; `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` | md с frontmatter `name`, `description`, `metadata.type` |
| Codex CLI rust-v0.172.0 | Memories, `[features] memories`, по умолчанию выкл. | одна на машину: `$CODEX_HOME/memories/` (v1) или `memories_v2/`; md под git + SQLite; в записях строки `cwd:`, `git_branch:` | `.codex/config.toml`: `[features] memories = false`, `[memories] generate_memories = false`, `use_memories = false`; действует только в доверенном проекте | те же ключи в `~/.codex/config.toml` | md, отбор по `cwd:` |
| Kimi Code 2.8.1 | не найдено | — | — | — | — |
| Qwen Code v0.29.1 | Managed Auto-Memory и Auto-Dream, **вкл.** (с v0.15.0) | `~/.qwen/projects/<sanitizeCwd>/memory/` (индекс `MEMORY.md`, md с frontmatter, `pinned/`); `~/.qwen/memories/` — межпроектная; `QWEN_CODE_MEMORY_BASE_DIR`, `QWEN_CODE_MEMORY_LOCAL=1` → `<проект>/.qwen/memory` | `.qwen/settings.json`: `memory.enableManagedAutoMemory = false`, `memory.enableManagedAutoDream = false` | то же в `~/.qwen/settings.json` | md |
| Gemini CLI v0.71.1 | явная (модель правит md) всегда; Auto Memory — выкл. | `~/.gemini/GEMINI.md`, `~/.gemini/tmp/<slug>/memory/MEMORY.md` (slug — реестр `~/.gemini/projects.json`) | `.gemini/settings.json`: `experimental.autoMemory = false`; запись в приватный `MEMORY.md` ключом не выключается | то же в `~/.gemini/settings.json` | md |
| Cursor | в IDE убрана (2.1.x, ноябрь 2025); в облачных Automations — инструмент Memories | облако | выключать нечего | — | «Export memories» (старые версии) |
| GitHub Copilot | Copilot Memory, облако; Pro/Pro+ — вкл. с 2026-03-04 | GitHub (факты репозитория, предпочтения); VS Code — локальные `/memories/`, опц. `.github/copilot-memories.jsonl` | только интерфейс: Repository Settings → Copilot → Memory | `~/.copilot/settings.json` `"memory": false`, `/memory off` | API нет |
| Google Antigravity | Knowledge Items | `~/.gemini/antigravity/knowledge/` (по стороннему описанию) | ключ не найден | не найден | не подтверждено |
| OpenCode v2.4.3 | `experimental.home_memory`, в релизах выкл. | `~/.local/share/opencode/files/memory/[projects/<имя>/]` | `opencode.json`: `experimental.home_memory = false` | `~/.config/opencode/opencode.json` или `OPENCODE_FLAGS=-home_memory` | md |

Устройство пути по агентам:
- **Claude Code:** slug — путь проекта, где каждый символ вне `[A-Za-z0-9]` заменён на `-`.
  Например, `H:\Documents\GitHub\ZeroAIMemory` → `H--Documents-GitHub-ZeroAIMemory`.
- **Qwen Code:** `sanitizeCwd` — абсолютный путь, на Windows в нижнем регистре, символы вне
  `[a-zA-Z0-9]` → `-`.
- **Gemini CLI:** slug — имя каталога в нижнем регистре, символы вне `[a-z0-9]` → `-`, при
  совпадении — `-N`, ведётся в реестре.

## Решения для `zam init` (M8.7 §7)

**Адаптер есть, если** у агента бывает память на диске или есть ключ выключения:
- **Claude Code и Qwen Code** — перенос и выключение по проекту;
- **Codex** — выключение по проекту и перенос записей, у которых `cwd:` внутри проекта;
- **OpenCode** — выключение по проекту, перенос из `memory/projects/<имя проекта>/`;
- **Gemini CLI** — выключение Auto Memory по проекту и перенос приватного `MEMORY.md`. Запись в
  этот файл выключить нельзя — `zam init` и `zam status` говорят об этом.

**Адаптер-заглушка без действий** — у Kimi Code, Cursor, Antigravity:
- у Kimi Code и Cursor (IDE) памяти нет;
- у Antigravity нет ключа и подтверждённого формата.

**Только совет человеку** — у Copilot. Память в облаке, ключа в файлах проекта нет. Совет:
«Repository Settings → Copilot → Memory» и `~/.copilot/settings.json` `"memory": false`.

**Глобально `zam init` ничего не выключает.** Если по проекту нельзя — в выводе называется ключ.

**Где действует адаптер.** Агент считается используемым в проекте, если выполнено одно из
условий:
- `zam init` ставит ему хуки;
- в проекте есть его каталог настроек: `.claude/`, `.codex/`, `.qwen/`, `.gemini/` или
  `opencode.json`;
- у агента есть память этого проекта.

Чужим агентам `zam init` файлы не создаёт.

## Ссылки

- Claude Code: https://code.claude.com/docs/en/memory.md#enable-or-disable-auto-memory
- Codex: https://github.com/openai/codex/blob/main/codex-rs/memories/write/src/storage.rs ,
  https://github.com/openai/codex/blob/main/codex-rs/config/src/types.rs ,
  https://learn.chatgpt.com/docs/config-file/config-reference
- Kimi Code: https://www.kimi.com/code/docs/en/kimi-code-cli/changelog
- Qwen Code: https://github.com/QwenLM/qwen-code/blob/main/docs/users/features/memory.md ,
  https://github.com/QwenLM/qwen-code/blob/main/packages/core/src/memory/paths.ts
- Gemini CLI: https://github.com/google-gemini/gemini-cli/blob/main/docs/cli/auto-memory.md ,
  https://github.com/google-gemini/gemini-cli/blob/main/packages/core/src/config/storage.ts
- Cursor: https://forum.cursor.com/t/are-my-memories-gone/144057
- Copilot: https://docs.github.com/en/copilot/concepts/agents/copilot-memory ,
  https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference
- Antigravity: https://antigravity.google/docs/agent-settings.md
- OpenCode: https://github.com/anomalyco/opencode/blob/v2.4.3/packages/core/src/plugin/home-memory.ts
