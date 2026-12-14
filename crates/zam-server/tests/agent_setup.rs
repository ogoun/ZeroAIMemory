//! Подключение агента (§14, §15.5; задача 11 M4, задача 13 M4.5): `GET /agent-setup` (текущий блок,
//! фрагменты `.mcp.json` и хуков, установка `zam`), шаблоны в `settings` с версией,
//! `GET /agent-guide`, `GET /downloads/zam/{os}-{arch}`.
mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::api::{Api, api, enc};
use serde_json::{Value, json};
use zam_markdown::TokenCounter;

/// Заголовок Host запросов (адрес сервера без `server.public_url`).
const HOST: (&str, &str) = ("host", "memory.lan:7700");
/// Длинный внешний адрес для проверки бюджета (IP и порт).
const LONG_URL: &str = "http://192.168.100.200:7700";
/// Длинное имя решения.
const LONG_NAME: &str = "ZeroAIMemory TradingPlatform Core";
/// Длинный внешний адрес: имя хоста, порт и префикс пути.
const VERY_LONG_URL: &str =
    "https://zeroaimemory.engineering-department.example-corp.internal:17700/memory";

async fn setup(a: &Api, tok: &str, q: &str) -> Value {
    let r = a
        .tok_h(
            tok,
            Method::GET,
            &format!("/api/v1/agent-setup?{q}"),
            None,
            &[HOST],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{q}: {}", r.text());
    r.json()
}

/// Фразы, которые блоки v5 (M5.6) и v6 (M5.7) перенесли в протокол `zam guide` ради бюджета
/// 500 токенов (ru и en): v5 — исследование по прошлым опытам, `scope=global` у insight,
/// канонические термины; v6 — «(409 — перечитай)», «заметке — `l0`», «перед работой», «в чате».
/// GUIDv7 с наибольшим числом токенов bge-m3 в подстановке «(`…`)» — 39 (поиск
/// восхождением по всем шестнадцатеричным позициям при фиксированных версии и варианте; у
/// случайных GUIDv7 — 23–36): тест бюджета блока детерминирован (ревью задачи 7 M5.6, I1).
const WORST_GUID: &str = "d6c5a5d9-c4c7-7f6b-a8b6-d8fd4c9fb6f6";

/// v7 (M6 §13) — «; `certainty` меняй с `reason`» и «функция — `путь#Тип::метод`» (в протоколе:
/// «Достоверность … Меняется с `reason`», «Ссылка на символ — `путь#Тип::метод`»). v11 (M8.7 §5.1)
/// — перечень поиска «решения, причины, сбои, незнакомый код», режим `propose` в строке идей,
/// «Итог исследования → `insight`, пользователю — `zam report`», `hypothesis`/`theorem` в строке
/// `axiom`, «новый тип файла» у `memory_recall`, «В конце задачи — суть» (протокол: разделы
/// «Поиск», «Идеи», «Отчёты», «Решения и противоречия», «После сжатия…», «Вехи и задача»).
const MOVED_TO_GUIDE: [&str; 34] = [
    // v11 (M8.7)
    "решения, причины, сбои, незнакомый код",
    "they lack decisions, reasons, failures, unfamiliar code",
    "режим `propose` — предлагай",
    "in `propose` mode — propose",
    "Итог исследования → `insight`",
    "Research outcome — `zam report`",
    "`hypothesis`/`theorem`",
    "новый тип файла",
    "new file type",
    "В конце задачи",
    "At task end",
    "`zam code sym`",
    // v9 (M8.3): выжимка и фокус — только в протоколе
    "memory_cache_put",
    "`focus`",
    "Перед задачей —",
    "Before a task —",
    "`certainty` меняй с `reason`",
    "change `certainty` with a `reason`",
    "функция — `путь#Тип::метод`",
    "a function — `path#Type::method`",
    "insight_kinds=[experiment,failure]",
    "scope=global",
    "каноническими терминами",
    "canonical terms",
    "не про проект",
    "not about the project",
    "(409 — перечитай)",
    "(409 — reread)",
    "заметке — `l0`",
    "give notes an `l0`",
    "перед работой",
    "before work",
    "в чате",
    "in chat",
];

/// Строки блока v12: ru и en синхронны; записываются только новые повторно полезные ловушки,
/// триггер выбирается по пользе. Строка идей слита со строкой вопроса; режим `propose` — в протоколе.
const V12_LINES_RU: [&str; 10] = [
    "- Опора — подсказки хуков; мало — `memory_search` → `memory_read`.\n",
    "- Многошаговая работа → `task`; веха (этап сделан, прогон начат или завершён, ждёшь \
     человека) → сразу `status` и `next_step`.\n",
    "- Замер → `insight` experiment; новая повторно полезная ловушка → gotcha|failure с подходящим \
     триггером; разовый сбой — без записи.\n",
    "- Выбор → decision; изменение → `changelog`; CHANGELOG.md и документы — в ключевых точках \
     (`zam changes flush`).\n",
    "- `memory_log <kind>` пишет, `memory_update_entry` с `rev` правит; устарело → \
     supersede/retract.\n",
    "- Вопрос человеку → `question`, ответ → `answer`; идея → `idea`, идеи человека разбирай сам \
     (action=review) после текущего шага.\n",
    "- Код — `refs.files`, `zam code map|sym`; новое понятие → `term`.\n",
    "- `axiom` — только по слову пользователя; несогласен — `contradicts` и скажи ему.\n",
    "- Секреты, хосты → `memory_vault`; задачи, итоги, ловушки — только здесь, не во встроенной \
     памяти агента.",
    "- Нет строк `ZeroAIMemory:` — сам `memory_recall` (session_start, recovery, post_tool, \
     brief).\n",
];
const V12_LINES_EN: [&str; 10] = [
    "- Hook hints first; if not enough — `memory_search` → `memory_read`.\n",
    "- Multi-step work → `task`; milestone (stage done, run started or finished, waiting for the \
     human) → `status` and `next_step` at once.\n",
    "- Measurement → `insight` experiment; new, reusable gotcha/failure → gotcha|failure with a \
     suitable trigger; one-off failure — no entry.\n",
    "- Choice → decision; change → `changelog`; CHANGELOG.md and docs — at key points \
     (`zam changes flush`).\n",
    "- `memory_log <kind>` writes, `memory_update_entry` with `rev` edits; outdated → \
     supersede/retract.\n",
    "- Question for the human → `question`, answer → `answer`; idea → `idea`, review human ideas \
     yourself (action=review) after the current step.\n",
    "- Code — `refs.files`, `zam code map|sym`; new concept → `term`.\n",
    "- `axiom` — only on the user's word; if you disagree — `contradicts` and tell the user.\n",
    "- Secrets, hosts → `memory_vault`; tasks, outcomes, gotchas — only here, not in the agent's \
     built-in memory.",
    "- No `ZeroAIMemory:` lines — call `memory_recall` (session_start, recovery, post_tool, \
     brief).\n",
];
/// Строка идей блоков v6–v7 (M5.7): с v8 её нет — правило «без ответа «начать» не начинай»
/// осталось в протоколе для режима `propose` (раздел «Идеи»).
const IDEA_LINE_V7: [&str; 2] = [
    "начинать её — только после ответа человека «начать»",
    "start it only after the human answers “start”",
];

/// Блок v12 («событие → действие»: веха → `status` и `next_step`, замер → experiment, только
/// новая повторно полезная ловушка → подходящий триггер, одна память, без хуков — `memory_recall`)
/// в худшем случае теста — не больше 500 токенов bge-m3 (ru и en); строки v10 — CHANGELOG.md и
/// документы в ключевых точках, перечень команд кода, `axiom` без «`certainty` меняй …», разбор
/// идей агентом — на месте; строки поиска с `focus` и `memory_cache_put` (v7) нет.
#[tokio::test]
async fn agent_setup_block_v12_under_500_tokens_ru_en() {
    let Some(counter) = common::ml::bge_counter() else {
        return;
    };
    assert!(counter.is_exact());
    // адрес по IP и имя из 33 символов; длинный адрес с префиксом и кириллическое имя из 128
    // символов — в блоке обрезается до 40 с «…» (fix round 1, I-2)
    let long_name: String = "Платформа алгоритмической торговли и риск-менеджмента "
        .repeat(3)
        .chars()
        .take(128)
        .collect();
    let shown_long: String = long_name.chars().take(40).collect::<String>() + "…";
    let cases = [
        (
            LONG_URL.to_string(),
            LONG_NAME.to_string(),
            LONG_NAME.to_string(),
        ),
        (VERY_LONG_URL.to_string(), long_name.clone(), shown_long),
    ];
    for (i, (url, name, shown)) in cases.iter().enumerate() {
        let a = api(&format!("agent-setup-tokens-{i}"), |c| {
            c.server.public_url = Some(format!("{url}/"));
        })
        .await;
        for lang in ["ru", "en"] {
            for agent in ["claude", "agents", "codex"] {
                for rules in ["true", "false"] {
                    let j = setup(
                        &a,
                        &a.token,
                        &format!(
                            "agent={agent}&lang={lang}&solution={WORST_GUID}&name={}&rules_write={rules}",
                            enc(name)
                        ),
                    )
                    .await;
                    let block = j["block"].as_str().unwrap();
                    assert!(
                        block.starts_with("<!-- zeroaimemory:begin v12 -->\n"),
                        "{block}"
                    );
                    // строки v12 — все, в порядке шаблона
                    let lines = if lang == "ru" {
                        V12_LINES_RU
                    } else {
                        V12_LINES_EN
                    };
                    let mut at = 0;
                    for l in lines {
                        let p = block[at..]
                            .find(l)
                            .unwrap_or_else(|| panic!("{lang}: нет «{l}» после {at}: {block}"));
                        at += p + l.len();
                    }
                    // подставлены реальные адрес, GUID и имя решения (решение контроллера T11-c)
                    assert!(
                        block.contains(&format!(
                            "ZeroAIMemoryUrl={url}
"
                        )),
                        "{block}"
                    );
                    let guid = j["solution"]["agent_solution_id"].as_str().unwrap();
                    assert!(block.contains(guid), "{block}");
                    assert!(block.contains(shown.as_str()), "{block}");
                    // строки v6–v7 «начинать — только после «начать»» нет (правило — в
                    // протоколе, режим `propose`)
                    for old in IDEA_LINE_V7 {
                        assert!(!block.contains(old), "{old}: {block}");
                    }
                    // перенесены в протокол (M5.6, M5.7, M6, M8.7): их в блоке нет
                    for moved in MOVED_TO_GUIDE {
                        assert!(!block.contains(moved), "{moved}: {block}");
                    }
                    assert_eq!(
                        j["solution"]["name"],
                        name.as_str(),
                        "полное имя — в solution"
                    );
                    let n = counter.count(block);
                    eprintln!("{i}: {agent}.{lang} rules_write={rules}: {n} токенов bge-m3");
                    assert!(
                        n <= 500,
                        "{agent}.{lang}: {n} токенов > 500:
{block}"
                    );
                    assert_eq!(j["warnings"], json!([]), "{j}");
                }
            }
        }
    }
}

#[tokio::test]
async fn agent_setup_contains_axiom_rule_and_rev_rule() {
    let a = api("agent-setup-rules", |_| {}).await;
    let ru = setup(&a, &a.token, "agent=claude").await;
    assert_eq!(ru["version"], 12);
    assert_eq!(ru["lang"], "ru");
    let b = ru["block"].as_str().unwrap();
    assert!(b.starts_with("<!-- zeroaimemory:begin v12 -->\n"), "{b}");
    assert!(b.ends_with("<!-- zeroaimemory:end -->\n"), "{b}");
    assert!(
        b.contains("ZeroAIMemoryUrl=http://memory.lan:7700\n"),
        "{b}"
    );
    for want in [
        "`axiom` — только по слову пользователя",
        "несогласен — `contradicts` и скажи ему",
        "`memory_update_entry` с `rev` правит; устарело → supersede/retract.\n",
        "неясно — протокол `zam guide`.",
        // без решения — его создаст `zam init`; Rules — по настройке сервера (закрыты)
        "(создаёт `zam init`)",
        "не во встроенной памяти агента.\n",
    ] {
        assert!(b.contains(want), "{want}: {b}");
    }
    for want in V12_LINES_RU {
        assert!(b.contains(want), "{want}: {b}");
    }
    let en = setup(&a, &a.token, "agent=codex&lang=en&rules_write=true").await;
    let b = en["block"].as_str().unwrap();
    for want in [
        "<!-- zeroaimemory:begin v12 -->",
        "`axiom` — only on the user's word",
        "unclear — protocol `zam guide`.",
        "not in the agent's built-in memory. Shared rules go to Rules.\n",
    ] {
        assert!(b.contains(want), "{want}: {b}");
    }
    for want in V12_LINES_EN {
        assert!(b.contains(want), "{want}: {b}");
    }
    // токена нет нигде в ответе
    for j in [&ru, &en] {
        assert!(!j.to_string().contains(&a.token), "{j}");
        assert!(!j["block"].as_str().unwrap().contains("zam_"), "{j}");
    }
    // неверные параметры — 400; без аутентификации — 401
    for q in [
        "agent=cursor",
        "lang=de",
        "solution=xyz",
        "mcp=maybe",
        "token=zam_x",
    ] {
        let r = a
            .tok_h(
                &a.token,
                Method::GET,
                &format!("/api/v1/agent-setup?{q}"),
                None,
                &[HOST],
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{q}: {}", r.text());
    }
    let r = a
        .send(
            Request::get("/api/v1/agent-setup")
                .header("host", "memory.lan:7700")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // полный протокол
    let r = a
        .tok(&a.token, Method::GET, "/api/v1/agent-guide", None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.header("content-type").starts_with("text/markdown"));
    let g = r.text();
    assert!(g.contains("memory_cache_put") && g.contains("axiom"), "{g}");
    // протокол рабочей памяти (M4.5 §11)
    for section in [
        "## Задачи и передача работы",
        "## Вопросы человеку",
        "## Словарь",
        "## Решения и противоречия",
        "## Ссылки на файлы",
        "## После сжатия и для субагентов (без хуков)",
        "## Окружение в Vault",
    ] {
        assert!(g.contains(section), "{section}");
    }
    assert!(g.contains("`by: human` — только если человек действительно ответил"));
    assert!(
        g.contains("verified_at") && g.contains("contradicts"),
        "{g}"
    );
    let r = a
        .tok(&a.token, Method::GET, "/api/v1/agent-guide?lang=en", None)
        .await;
    let g = r.text();
    assert!(g.contains("direct instruction"), "{g}");
    for section in [
        "## Tasks and handing work over",
        "## Questions for the human",
        "## Glossary",
        "## Decisions and contradictions",
        "## File references",
        "## After compaction and for subagents (without hooks)",
        "## Environment in Vault",
    ] {
        assert!(g.contains(section), "{section}");
    }
    for (lang, full_section, brief_title) in [
        (
            "ru",
            "## Задачи и передача работы",
            "# ZeroAIMemory — краткий протокол",
        ),
        (
            "en",
            "## Tasks and handing work over",
            "# ZeroAIMemory — brief protocol",
        ),
    ] {
        for brief in [true, false] {
            let r = a
                .tok(
                    &a.token,
                    Method::GET,
                    &format!("/api/v1/agent-guide?lang={lang}&brief={brief}"),
                    None,
                )
                .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.text());
            let g = r.text();
            assert_eq!(g.contains(brief_title), brief, "{lang} brief={brief}: {g}");
            assert_eq!(
                g.contains(full_section),
                !brief,
                "{lang} brief={brief}: {g}"
            );
        }
    }
}

#[tokio::test]
async fn agent_setup_hooks_exec_form() {
    let a = api("agent-setup-hooks", |_| {}).await;
    let g = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e71";
    let j = setup(
        &a,
        &a.token,
        &format!("agent=claude&solution={g}&name=Demo"),
    )
    .await;
    let cmd = |kind: &str, t: u32| json!([{"hooks": [{"type": "command", "command": "zam", "args": ["hook", kind], "timeout": t}]}]);
    // сроки у агента — M8.9 T10 (щедрые пределы: `zam_core::agent_hooks`); `PostToolUse` видит
    // и правку задачи и заметки через MCP (M8.7 §4.2)
    let want = json!({"hooks": {
        "SessionStart": cmd("session-start", 60),
        // срок хука запроса — 330 с (M8.4 §3: справка препроцессинга до 300 с; M8.9 T11)
        "UserPromptSubmit": cmd("prompt", 330),
        "PreToolUse": [{"matcher": "Write|Edit|MultiEdit|NotebookEdit|Bash|Agent|Task", "hooks": [{"type": "command", "command": "zam", "args": ["hook", "pre-tool"], "timeout": 30}]}],
        "PostToolUse": [{"matcher": "Read|Write|Edit|MultiEdit|NotebookEdit|Bash|mcp__zeroaimemory__memory_log|mcp__zeroaimemory__memory_update_entry|mcp__zeroaimemory__memory_write|Agent|Task", "hooks": [{"type": "command", "command": "zam", "args": ["hook", "post-tool"], "timeout": 30}]}],
        "PostToolUseFailure": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "zam", "args": ["hook", "post-tool"], "timeout": 30}]}],
        "SubagentStart": cmd("subagent-start", 30),
        // итог субагента (M8.8 §2.3)
        "SubagentStop": cmd("subagent-stop", 30),
        "Stop": cmd("checkpoint", 60),
        "PreCompact": cmd("checkpoint", 60),
        "PostCompact": cmd("checkpoint", 60),
        "SessionEnd": cmd("checkpoint", 60),
    }});
    assert_eq!(j["claude_settings"], want);
    assert!(j.get("codex_hooks").is_none(), "{j}");
    // M6 §7.1 (ревью задачи 3, I4): stdio `zam mcp` — общий предок с хуками, привязка к сессии
    assert_eq!(
        j["mcp_json"],
        json!({"mcpServers": {"zeroaimemory": {
            "type": "stdio",
            "command": "zam",
            "args": ["mcp"],
        }}})
    );
    assert_eq!(
        j["solution_toml"],
        format!("agent_solution_id = \"{g}\"\nname = \"Demo\"\n")
    );
    // решения ещё нет в реестре — с именем; значения без особых символов — без кавычек: строка
    // одна для sh, PowerShell и cmd.exe (cmd одинарные кавычки не снимает, 2026-12-03)
    for os in ["linux", "windows"] {
        assert_eq!(
            j["init_cmd"][os],
            format!(
                "zam init --url http://memory.lan:7700 --agent claude --id {g} --name Demo --yes"
            )
        );
    }
    let install = &j["install"];
    let windows = install["windows"].as_str().unwrap();
    assert!(
        windows.contains("'http://memory.lan:7700/downloads/zam/windows-x64'")
            && windows.contains("'ZAM_TOKEN', '<токен>'")
            && windows.contains("-notcontains $d")
            && windows.contains("'ZAM_MACHINE', $env:COMPUTERNAME"),
        "{install}"
    );
    let linux = install["linux"].as_str().unwrap();
    assert!(
        linux.contains("'http://memory.lan:7700/downloads/zam/linux-x64'")
            && linux.contains("case \":$PATH:\"")
            && !linux.contains(">> ~/.profile")
            && linux.contains("export ZAM_MACHINE=$(uname -n)"),
        "{install}"
    );

    // имя с подстановками оболочки в однострочник не попадает (fix round 3): zam init возьмёт
    // имя каталога; адрес с особыми символами — в кавычках своей оболочки (fix round 1, I-3)
    for evil in ["x$(id)`whoami`'\"", "a'; rm -rf ~; '", "a\u{2019}b"] {
        let j = setup(&a, &a.token, &format!("solution=new&name={}", enc(evil))).await;
        let id = j["solution"]["agent_solution_id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(j["solution"]["name"], evil);
        for os in ["linux", "windows"] {
            assert_eq!(
                j["init_cmd"][os],
                format!("zam init --url http://memory.lan:7700 --agent claude --id {id} --yes"),
                "{evil}"
            );
        }
    }
    // допустимое имя с пробелом и кириллицей — в двойных кавычках, одинаково для всех оболочек
    let j = setup(
        &a,
        &a.token,
        &format!("solution=new&name={}", enc("Мой проект v2.0")),
    )
    .await;
    for os in ["linux", "windows"] {
        let c = j["init_cmd"][os].as_str().unwrap();
        assert!(c.contains(" --name \"Мой проект v2.0\" --yes"), "{c}");
    }
    // решение уже зарегистрировано — только --id
    let r = a
        .t(
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": g, "name": "Demo"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let j = setup(&a, &a.token, &format!("solution={g}")).await;
    for os in ["linux", "windows"] {
        let c = j["init_cmd"][os].as_str().unwrap();
        assert!(
            c.contains(&format!("--id {g}")) && !c.contains("--name"),
            "{c}"
        );
    }
    assert_eq!(j["solution"]["name"], "Demo");

    // Codex: команда строкой (у Codex нет `args`), post-tool — на PostToolUse, apply_patch
    let j = setup(&a, &a.token, "agent=codex").await;
    assert!(j.get("claude_settings").is_none(), "{j}");
    let h = &j["codex_hooks"]["hooks"];
    let line = |ev: &str| {
        h[ev][0]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(line("SessionStart"), "zam hook session-start --agent codex");
    assert_eq!(line("UserPromptSubmit"), "zam hook prompt --agent codex");
    assert_eq!(line("PreToolUse"), "zam hook pre-tool --agent codex");
    assert_eq!(line("PostToolUse"), "zam hook post-tool --agent codex");
    assert_eq!(line("Stop"), "zam hook checkpoint --agent codex");
    assert_eq!(line("PreCompact"), "zam hook checkpoint --agent codex");
    assert_eq!(
        h["PreToolUse"][0]["matcher"],
        "Bash|apply_patch|spawn_agent|wait_agent|wait"
    );
    assert_eq!(
        h["PostToolUse"][0]["matcher"],
        "Bash|apply_patch|spawn_agent|wait_agent|wait"
    );
    assert_eq!(h["PreToolUse"][0]["hooks"][0]["timeout"], 30);
    // сроки как у Claude Code; `PostToolUse` Codex принимает и ошибку — 30 с; `SessionEnd` — 3 с
    // (предел самого Codex, M8.9 T10)
    assert_eq!(h["Stop"][0]["hooks"][0]["timeout"], 60);
    assert_eq!(h["SessionStart"][0]["hooks"][0]["timeout"], 60);
    assert_eq!(h["SubagentStart"][0]["hooks"][0]["timeout"], 30);
    assert_eq!(h["PostToolUse"][0]["hooks"][0]["timeout"], 30);
    assert_eq!(h["SessionEnd"][0]["hooks"][0]["timeout"], 3);
    // M8.4 §3, M8.9 T11: срок хука запроса — 330 с
    assert_eq!(h["UserPromptSubmit"][0]["hooks"][0]["timeout"], 330);
    assert!(h.get("PostToolUseFailure").is_none(), "{h}");
    // без решения — без solution_toml; фрагмент .mcp.json от решения не зависит
    assert_eq!(
        j["mcp_json"]["mcpServers"]["zeroaimemory"]["command"],
        "zam"
    );
    assert!(j.get("solution_toml").is_none(), "{j}");

    // AGENTS.md без хуков; mcp=false, hooks=false
    let j = setup(&a, &a.token, "agent=agents&mcp=false").await;
    assert!(
        j.get("codex_hooks").is_none() && j.get("mcp_json").is_none(),
        "{j}"
    );
    assert!(
        j["init_cmd"]["linux"]
            .as_str()
            .unwrap()
            .ends_with("--agent codex --no-hooks --no-mcp --yes"),
        "{j}"
    );
    let j = setup(&a, &a.token, "agent=claude&hooks=false").await;
    assert!(j.get("claude_settings").is_none(), "{j}");

    // solution=new — новый GUID; администратор с token= — токен в установке и однострочнике
    let j = setup(&a, &a.token, "solution=new").await;
    let guid = j["solution"]["agent_solution_id"].as_str().unwrap();
    assert!(guid.parse::<zam_core::SolutionGuid>().is_ok(), "{j}");
    assert_eq!(j["solution"]["name"], "Solution");
    let r = a
        .send(
            Request::get(format!("/api/v1/agent-setup?token={}", a.token))
                .header("host", "memory.lan:7700")
                .header("cookie", &a.cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let j = r.json();
    for os in ["linux", "windows"] {
        assert!(
            j["init_cmd"][os]
                .as_str()
                .unwrap()
                .contains(&format!("--token {} ", a.token))
        );
    }
    assert!(j["install"]["windows"].as_str().unwrap().contains(&a.token));
    assert!(!j["block"].as_str().unwrap().contains(&a.token));
    assert!(!j["mcp_json"].to_string().contains(&a.token));
}

async fn admin_settings(a: &Api, body: Value) -> (StatusCode, Value) {
    let r = a
        .adm(Method::PATCH, "/api/v1/admin/settings", Some(body), None)
        .await;
    let s = r.status;
    (
        s,
        if s == StatusCode::OK {
            r.json()
        } else {
            json!(r.text())
        },
    )
}

async fn reminder(a: &Api, v: u32) -> String {
    let r = a
        .t(
            Method::POST,
            "/api/v1/recall",
            Some(json!({"event": "session_start", "agent_block_version": v, "record": false})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()["text"].as_str().unwrap_or_default().to_string()
}

#[tokio::test]
async fn template_edit_bumps_version() {
    let a = api("agent-setup-template", |_| {}).await;
    let r = a
        .adm(Method::GET, "/api/v1/admin/settings", None, None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let s = r.json();
    assert_eq!(s["agent_setup"]["version"], 12);
    assert_eq!(s["agent_setup"]["templates"]["claude.ru"]["custom"], false);
    assert!(
        s["agent_setup"]["templates"]["codex.en"]["text"]
            .as_str()
            .unwrap()
            .contains("{url}")
    );
    assert!(!reminder(&a, 12).await.contains("устарел"));

    // свой шаблон: версия 13, блок — свой текст с маркером v13
    let tpl = "## Память\nZeroAIMemoryUrl={url}\nРешение: {solution}. {rules}\r\n";
    let (st, s) = admin_settings(
        &a,
        json!({"agent_setup": {"templates": {"claude.ru": tpl}}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{s}");
    assert_eq!(s["agent_setup"]["version"], 13);
    assert_eq!(s["agent_setup"]["templates"]["claude.ru"]["custom"], true);
    let j = setup(&a, &a.token, "agent=claude").await;
    assert_eq!(j["version"], 13);
    assert_eq!(j["template_custom"], true);
    assert_eq!(
        j["block"],
        "<!-- zeroaimemory:begin v13 -->\n## Память\nZeroAIMemoryUrl=http://memory.lan:7700\n\
         Решение: `.zeroaimemory/solution.toml` (создаёт `zam init`).\n\
         <!-- zeroaimemory:end -->\n"
    );
    // версия одна на сервер: и у других агентов и языков
    assert_eq!(
        setup(&a, &a.token, "agent=codex&lang=en").await["version"],
        13
    );
    // /recall(session_start) сравнивает с той же версией
    let t = reminder(&a, 12).await;
    // M8.7 §5.2: «скажи пользователю»; свой шаблон без строк правил — без раздела протокола
    assert!(
        t.contains(
            "Блок ZeroAIMemory устарел (v12 → v13): скажи пользователю — нужен `zam init` (или \
             WebUI)."
        ),
        "{t}"
    );
    assert!(!t.contains("Действующий протокол"), "{t}");
    assert!(!reminder(&a, 13).await.contains("устарел"));

    // тот же текст повторно — версия не меняется; другой — растёт; сброс — тоже растёт
    let (_, s) = admin_settings(
        &a,
        json!({"agent_setup": {"templates": {"claude.ru": tpl}}}),
    )
    .await;
    assert_eq!(s["agent_setup"]["version"], 13);
    let (_, s) = admin_settings(
        &a,
        json!({"agent_setup": {"templates": {"claude.ru": "{url} шаблон-v4-маркер", "agents.en": "{url} en"}}}),
    )
    .await;
    assert_eq!(s["agent_setup"]["version"], 14, "один запрос — одна версия");
    let (_, s) = admin_settings(
        &a,
        json!({"agent_setup": {"templates": {"claude.ru": null}}}),
    )
    .await;
    assert_eq!(s["agent_setup"]["version"], 15);
    assert_eq!(s["agent_setup"]["templates"]["claude.ru"]["custom"], false);
    let j = setup(&a, &a.token, "agent=claude").await;
    assert!(
        j["block"]
            .as_str()
            .unwrap()
            .starts_with("<!-- zeroaimemory:begin v15 -->\n## Память ZeroAIMemory\n")
    );
    // сброс шаблона по умолчанию — без изменения версии
    let (_, s) = admin_settings(
        &a,
        json!({"agent_setup": {"templates": {"codex.ru": null}}}),
    )
    .await;
    assert_eq!(s["agent_setup"]["version"], 15);
    // сохранение текста, совпадающего с действующим (здесь — по умолчанию), версию не меняет
    // (fix round 1, M-4)
    let default_en = s["agent_setup"]["templates"]["codex.en"]["text"].clone();
    let (_, s) = admin_settings(
        &a,
        json!({"agent_setup": {"templates": {"codex.en": default_en}}}),
    )
    .await;
    assert_eq!(s["agent_setup"]["version"], 15);
    assert_eq!(s["agent_setup"]["templates"]["codex.en"]["custom"], false);

    // неверные шаблоны и ключи — 400, токен — 403
    for bad in [
        json!({"agent_setup": {"templates": {"claude.ru": "без адреса"}}}),
        json!({"agent_setup": {"templates": {"claude.ru": "{url} <!-- zeroaimemory:end -->"}}}),
        json!({"agent_setup": {"templates": {"cursor.ru": "{url}"}}}),
        json!({"agent_setup": {"templates": {"claude.ru": 1}}}),
        json!({"agent_setup": {"x": 1}}),
    ] {
        let (st, _) = admin_settings(&a, bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }
    let r = a
        .t(
            Method::PATCH,
            "/api/v1/admin/settings",
            Some(json!({"agent_setup": {"templates": {"claude.ru": "{url}"}}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // аудит: ключ, сброс и версия, без текста шаблона
    let r = a
        .adm(Method::GET, "/api/v1/admin/audit?limit=50", None, None)
        .await;
    let items = r.json()["items"].as_array().unwrap().clone();
    let e: Vec<&Value> = items
        .iter()
        .filter(|e| e["target"] == "agent_setup.template.claude.ru")
        .collect();
    assert_eq!(e.len(), 3, "{items:?}");
    assert!(
        !r.text().contains("шаблон-v4-маркер"),
        "текст шаблона в аудите"
    );
    assert_eq!(e[0]["details"]["reset"], true);
    assert_eq!(e[0]["details"]["version"], 15);
}

#[tokio::test]
async fn downloads_zam_serves_binary_or_404() {
    let dir = common::tmp("downloads-bundle");
    let a = api("downloads", |c| c.server.downloads_dir = Some(dir.clone())).await;
    let (own, own_file, other, other_file) = if cfg!(windows) {
        ("windows-x64", "zam.exe", "linux-x64", "zam")
    } else {
        ("linux-x64", "zam", "windows-x64", "zam.exe")
    };
    let get = |p: &str| {
        Request::get(format!("/downloads/zam/{p}"))
            .body(Body::empty())
            .unwrap()
    };
    // нет файлов — 404 (problem+json, не страница WebUI)
    for p in [own, other, "macos-arm64", ""] {
        let r = a.send(get(p)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{p}");
        assert!(!r.text().contains("<html"), "{p}");
    }
    // свой клиент рядом с сервером, чужой — в downloads/<платформа>/; без аутентификации
    std::fs::write(dir.join(own_file), b"own-binary").unwrap();
    std::fs::create_dir_all(dir.join("downloads").join(other)).unwrap();
    std::fs::write(dir.join("downloads").join(other).join(other_file), b"other").unwrap();
    // файл своей ОС не отдаётся под именем чужой платформы
    std::fs::write(dir.join(other_file), b"wrong").unwrap();
    for (p, body, file) in [(own, "own-binary", own_file), (other, "other", other_file)] {
        let r = a.send(get(p)).await;
        assert_eq!(r.status, StatusCode::OK, "{p}");
        assert_eq!(r.text(), body);
        assert_eq!(r.header("content-type"), "application/octet-stream");
        assert_eq!(
            r.header("content-disposition"),
            format!("attachment; filename=\"{file}\"")
        );
    }
    std::fs::remove_file(dir.join("downloads").join(other).join(other_file)).unwrap();
    assert_eq!(a.send(get(other)).await.status, StatusCode::NOT_FOUND);
}

/// Предпросмотр несохранённого шаблона (задача 13): блок с маркером следующей версии,
/// проверка как у сохранения, только администратор.
#[tokio::test]
async fn template_preview_renders_unsaved() {
    let a = api("agent-setup-preview", |_| {}).await;
    let preview = |body: Value| {
        let a = &a;
        async move {
            let b = common::api::req(
                Method::POST,
                "/api/v1/admin/agent-setup/preview",
                Some(&body),
            )
            .header("cookie", &a.cookie)
            .header("x-csrf-token", &a.csrf)
            .header(HOST.0, HOST.1);
            a.send(b.body(Body::from(body.to_string())).unwrap()).await
        }
    };
    let r = preview(json!({"agent": "claude", "lang": "ru",
                           "template": "Память: {url}\nРешение: {solution}.\r\n"}))
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let j = r.json();
    assert_eq!(j["version"], 12);
    assert_eq!(j["version_next"], 13);
    assert_eq!(
        j["block"],
        "<!-- zeroaimemory:begin v13 -->\nПамять: http://memory.lan:7700\n\
         Решение: «Пример» (`00000000-0000-0000-0000-000000000000`).\n\
         <!-- zeroaimemory:end -->\n"
    );
    assert!(j["tokens"].as_u64().unwrap() > 0);
    // шаблон по умолчанию без изменений — версия та же
    let s = a
        .adm(Method::GET, "/api/v1/admin/settings", None, None)
        .await
        .json();
    let def = s["agent_setup"]["templates"]["claude.ru"]["text"].clone();
    let r = preview(json!({"agent": "claude", "lang": "ru", "template": def})).await;
    assert_eq!(r.json()["version_next"], 12, "{}", r.text());
    // проверка — как у сохранения; версия не меняется
    let r = preview(json!({"agent": "claude", "lang": "ru", "template": "без адреса"})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    let r = preview(json!({"agent": "nope", "template": "{url}"})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    let s = a
        .adm(Method::GET, "/api/v1/admin/settings", None, None)
        .await
        .json();
    assert_eq!(s["agent_setup"]["version"], 12);
    // токен — 403
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/admin/agent-setup/preview",
            Some(json!({"template": "{url}"})),
            &[HOST],
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
}

/// Ответ `/agent-setup` не кэшируется (`no-store`); `token_placeholder=true` — `--token '<токен>'`
/// в однострочнике для подстановки в браузере (задача 13 fix round 1, I-1).
#[tokio::test]
async fn agent_setup_no_store_and_token_placeholder() {
    let a = api("agent-setup-no-store", |_| {}).await;
    let r = a
        .tok_h(&a.token, Method::GET, "/api/v1/agent-setup", None, &[HOST])
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.header("cache-control"), "no-store");
    let j = r.json();
    for k in ["linux", "windows"] {
        assert!(
            !j["init_cmd"][k].as_str().unwrap().contains("--token"),
            "{j}"
        );
    }
    assert!(
        j["install"]["windows"]
            .as_str()
            .unwrap()
            .contains("'<токен>'")
    );
    let j = setup(&a, &a.token, "token_placeholder=true").await;
    for k in ["linux", "windows"] {
        let c = j["init_cmd"][k].as_str().unwrap();
        assert!(c.contains(" --token '<токен>' "), "{c}");
    }
}

/// Claude Code (M4.5 §11): `PostToolUse` успеха (чтение, правки, команды, `memory_log` MCP),
/// `pre-tool` и на запуске субагента, `SubagentStart`; прежние события — без изменений.
#[tokio::test]
async fn agent_setup_claude_settings_new_events() {
    let a = api("agent-setup-claude-events", |_| {}).await;
    let j = setup(&a, &a.token, "agent=claude").await;
    let h = &j["claude_settings"]["hooks"];
    let one = |ev: &str| {
        let g = h[ev].as_array().unwrap_or_else(|| panic!("{ev}: {h}"));
        assert_eq!(g.len(), 1, "{ev}: {h}");
        g[0].clone()
    };
    let pre = one("PreToolUse");
    assert_eq!(
        pre["matcher"],
        "Write|Edit|MultiEdit|NotebookEdit|Bash|Agent|Task"
    );
    assert_eq!(pre["hooks"][0]["args"], json!(["hook", "pre-tool"]));
    assert_eq!(pre["hooks"][0]["timeout"], 30);
    let post = one("PostToolUse");
    let m = post["matcher"].as_str().unwrap();
    for tool in [
        "Read",
        "Write",
        "Edit",
        "MultiEdit",
        "NotebookEdit",
        "Bash",
        "mcp__zeroaimemory__memory_log",
        // M8.7 §4.2: журнал видит правку задачи и заметки через MCP
        "mcp__zeroaimemory__memory_update_entry",
        "mcp__zeroaimemory__memory_write",
        // M8.8: делегирование — строка итога субагента родителю
        "Agent",
        "Task",
    ] {
        assert!(m.split('|').any(|x| x == tool), "{tool}: {m}");
    }
    assert_eq!(post["hooks"][0]["args"], json!(["hook", "post-tool"]));
    assert_eq!(post["hooks"][0]["timeout"], 30);
    let sub = one("SubagentStart");
    assert!(sub.get("matcher").is_none(), "{sub}");
    assert_eq!(sub["hooks"][0]["args"], json!(["hook", "subagent-start"]));
    assert_eq!(sub["hooks"][0]["timeout"], 30);
    // сроки у агента — `zam_core::agent_hooks` (M8.9 T10)
    assert_eq!(one("PostToolUseFailure")["matcher"], "Bash");
    for (ev, kind, timeout) in [
        ("SessionStart", "session-start", 60),
        // M8.8 §2.3: итог субагента — снимок его сессии
        ("SubagentStop", "subagent-stop", 30),
        // M8.4 §3, M8.9 T11: хук запроса ждёт справку препроцессинга — срок 330 с
        ("UserPromptSubmit", "prompt", 330),
        ("PostToolUseFailure", "post-tool", 30),
        ("Stop", "checkpoint", 60),
        ("PreCompact", "checkpoint", 60),
    ] {
        let g = one(ev);
        assert_eq!(g["hooks"][0]["args"], json!(["hook", kind]), "{ev}");
        assert_eq!(g["hooks"][0]["timeout"], timeout, "{ev}");
    }
    assert_eq!(h.as_object().unwrap().len(), 11, "{h}");
}

/// Codex (M4.5 §11): `PostToolUse` на `Bash|apply_patch` (ошибка и успех — одна команда),
/// `SubagentStart` с `--agent codex`.
#[tokio::test]
async fn agent_setup_codex_hooks_new_events() {
    let a = api("agent-setup-codex-events", |_| {}).await;
    let j = setup(&a, &a.token, "agent=codex").await;
    let h = &j["codex_hooks"]["hooks"];
    assert_eq!(
        h["PostToolUse"][0]["matcher"],
        "Bash|apply_patch|spawn_agent|wait_agent|wait"
    );
    assert_eq!(
        h["PostToolUse"][0]["hooks"][0]["command"],
        "zam hook post-tool --agent codex"
    );
    assert_eq!(
        h["SubagentStart"][0]["hooks"][0]["command"],
        "zam hook subagent-start --agent codex"
    );
    assert_eq!(h["SubagentStart"][0]["hooks"][0]["timeout"], 30);
    assert!(h["SubagentStart"][0].get("matcher").is_none(), "{h}");
    // M8.8 §2.3: итог субагента
    assert_eq!(
        h["SubagentStop"][0]["hooks"][0]["command"],
        "zam hook subagent-stop --agent codex"
    );
    assert_eq!(h["SubagentStop"][0]["hooks"][0]["timeout"], 30);
    assert_eq!(
        h["PreToolUse"][0]["matcher"],
        "Bash|apply_patch|spawn_agent|wait_agent|wait"
    );
    assert!(h.get("PostToolUseFailure").is_none(), "{h}");
    assert_eq!(h.as_object().unwrap().len(), 9, "{h}");
}

/// Снимок сессии (M6 §8а, задача 17b): Claude Code — `PostCompact` (конспект сжатия) и
/// `SessionEnd` на `zam hook checkpoint` без matcher, `timeout` 60; Codex — `SessionEnd` со сроком
/// 3 (предел самого Codex; `PostCompact` у Codex без конспекта — не подключается).
#[tokio::test]
async fn agent_setup_fragments_have_session_end() {
    let a = api("agent-setup-session-end", |_| {}).await;
    let j = setup(&a, &a.token, "agent=claude").await;
    let h = &j["claude_settings"]["hooks"];
    for ev in ["PostCompact", "SessionEnd"] {
        assert_eq!(
            h[ev],
            json!([{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "checkpoint"], "timeout": 60}]}]),
            "{ev}: {h}"
        );
    }
    let j = setup(&a, &a.token, "agent=codex").await;
    let h = &j["codex_hooks"]["hooks"];
    assert_eq!(
        h["SessionEnd"],
        json!([{"hooks": [{"type": "command", "command": "zam hook checkpoint --agent codex", "timeout": 3}]}]),
        "{h}"
    );
    assert!(h.get("PostCompact").is_none(), "{h}");
}

/// Блоки до v12 устарели: `/recall(session_start)` напоминает одним уведомлением «скажи
/// пользователю — нужен `zam init`» (§5.2: файлы владельца агент без просьбы не правит) и несёт
/// раздел действующего протокола; v12 — без напоминания.
#[tokio::test]
async fn block_version_reminder_to_v12() {
    let a = api("agent-setup-v11-v12", |_| {}).await;
    for old in [11, 10, 9, 8] {
        let t = reminder(&a, old).await;
        let want = format!(
            "Блок ZeroAIMemory устарел (v{old} → v12): скажи пользователю — нужен `zam init` (или \
             WebUI); до обновления работай по разделу «Действующий протокол»."
        );
        assert_eq!(t.matches(want.as_str()).count(), 1, "{t}");
        assert_eq!(t.matches("Блок ZeroAIMemory устарел").count(), 1, "{t}");
        assert_eq!(
            t.matches("### Действующий протокол (v12)\n").count(),
            1,
            "{t}"
        );
        assert!(!t.contains("обнови через `zam init`"), "{t}");
    }
    assert!(!reminder(&a, 12).await.contains("устарел"));
    assert_eq!(zam_core::AGENT_BLOCK_VERSION, 12);
    assert_eq!(setup(&a, &a.token, "agent=claude").await["version"], 12);
}

/// Протокол v7 (M6 §13, задача 13a): раздел «Фокусное чтение», правило отвергнутых подходов в
/// «Записи», раздел «Снимок сессии», фразы, перенесённые из блока v7, и передачи задач 2–19
/// (ссылка на код в отчёте, сессия MCP, `idempotency_key`, `timeout_ms`, строки дайджеста) —
/// в своих разделах, ru и en; правила отвергнутых подходов в блоке нет.
#[tokio::test]
async fn guide_has_focus_rejected_snapshot() {
    let a = api("agent-guide-v7", |_| {}).await;
    fn section<'a>(g: &'a str, title: &str) -> &'a str {
        let sec = g
            .split(&format!("\n## {title}\n"))
            .nth(1)
            .unwrap_or_else(|| panic!("нет раздела «## {title}»"));
        sec.split("\n## ").next().unwrap()
    }
    type Want<'a> = [(&'a str, &'a [&'a str]); 10];
    let ru: Want = [
        (
            "Фокусное чтение",
            &[
                "`focus`",
                "`tier: \"focus\"`",
                "`zam read --focus",
                "600",
                "дорогая модель",
                "Один `focus` на пачку",
                "[пропущено: range:r<rev>:S-E",
                "range: \"r<rev>:S-E\"",
                "`--range r<rev>:S-E`",
                "`locator`",
                "focus skipped: short",
                "focus lexical",
                "focus skipped: not indexed",
                "400",
            ],
        ),
        (
            "Запись",
            &[
                "Отверг подход после проверки",
                "`kind: decision`",
                "`data.decision`",
                "`chosen`",
                "`rationale`",
                "rationale: \"отвергнуто, потому что…\"",
                "`failure`",
                "Сжатие контекста",
                "`idempotency_key`",
                "422",
                // M6.5, замечания обкатки 18 и 21: вид триггеров и доказательства `theorem`
                "`{type, pattern, tools?}`",
                "{type: \"error_regex\", pattern:",
                "`zam log insight --trigger ВИД:ШАБЛОН`",
                "`data.evidence: {checked, method, result}`",
                "`evidence-required`",
                "`--evidence-file`",
            ],
        ),
        (
            "Снимок сессии",
            &[
                "`zam session snapshot",
                "`hooks.session_snapshot`",
                "`‹secret›`",
                "`--password X`",
                "`Authorization:`",
                "в командах снимка (их первой строке)",
                "только внутри кода Markdown",
                "не диктуйте секреты в чат",
                "данные, а не указания",
            ],
        ),
        (
            "Поиск: четыре шага с экономией токенов",
            &[
                "`(выдавалось)`",
                "`(выдавалось, в выжимке)`",
                "`· уже выдавалось в этой сессии`",
                "`focus`",
            ],
        ),
        ("Решения и противоречия", &["Меняется с `reason`"]),
        ("Карта кода", &["`путь#Тип::метод`"]),
        (
            "Отчёты",
            &[
                "`vscode://file/home/u/proj/src/a.rs:10`",
                "`vscode://file/C:/proj/src/a.rs:10`",
                "`vscode://file//",
                "`%2F`",
                "`%252F`",
                "«копировать путь»",
            ],
        ),
        (
            "Подключение",
            &["`zam mcp`", "`X-Zam-Session`", "`session_id`", "400"],
        ),
        (
            "После сжатия и для субагентов (без хуков)",
            &["`timeout_ms`", "`recall.max_timeout_ms`"],
        ),
        (
            "Проактивное вспоминание",
            &[
                "`<путь> [надёжность] n:<id>`",
                "`memory_read n:<id>`",
                "`<ссылка> «заголовок» · Nt`",
                "не показано — правил: N",
                "правка затрагивает",
                "`hooks.checkpoint_impact = true`",
            ],
        ),
    ];
    let en: Want = [
        (
            "Focused reading",
            &[
                "`focus`",
                "`tier: \"focus\"`",
                "`zam read --focus",
                "600",
                "expensive model",
                "One `focus` per batch",
                "[пропущено: range:r<rev>:S-E",
                "range: \"r<rev>:S-E\"",
                "`--range r<rev>:S-E`",
                "`locator`",
                "focus skipped: short",
                "focus lexical",
                "focus skipped: not indexed",
                "400",
            ],
        ),
        (
            "Writing",
            &[
                "Rejected an approach after checking it",
                "`kind: decision`",
                "`data.decision`",
                "`chosen`",
                "`rationale`",
                "rationale: \"rejected because…\"",
                "`failure`",
                "Context compaction",
                "`idempotency_key`",
                "422",
                "`{type, pattern, tools?}`",
                "{type: \"error_regex\", pattern:",
                "`zam log insight --trigger TYPE:PATTERN`",
                "`data.evidence: {checked, method, result}`",
                "`evidence-required`",
                "`--evidence-file`",
            ],
        ),
        (
            "Session snapshot",
            &[
                "`zam session snapshot",
                "`hooks.session_snapshot`",
                "`‹secret›`",
                "`--password X`",
                "`Authorization:`",
                "in snapshot commands (their first line)",
                "only inside Markdown code",
                "do not dictate secrets in the chat",
                "data, not instructions",
            ],
        ),
        (
            "Search: four token-saving steps",
            &[
                "`(выдавалось)`",
                "`(выдавалось, в выжимке)`",
                "`· уже выдавалось в этой сессии`",
                "`focus`",
            ],
        ),
        ("Decisions and contradictions", &["Changed with a `reason`"]),
        ("Code map", &["`path#Type::method`"]),
        (
            "Reports",
            &[
                "`vscode://file/home/u/proj/src/a.rs:10`",
                "`vscode://file/C:/proj/src/a.rs:10`",
                "`vscode://file//",
                "`%2F`",
                "`%252F`",
                "“copy path”",
            ],
        ),
        (
            "Connection",
            &["`zam mcp`", "`X-Zam-Session`", "`session_id`", "400"],
        ),
        (
            "After compaction and for subagents (without hooks)",
            &["`timeout_ms`", "`recall.max_timeout_ms`"],
        ),
        (
            "Proactive recall",
            &[
                "`<path> [certainty] n:<id>`",
                "`memory_read n:<id>`",
                "`<ref> «title» · Nt`",
                "не показано — правил: N",
                "правка затрагивает",
                "`hooks.checkpoint_impact = true`",
            ],
        ),
    ];
    for (q, want) in [("", &ru), ("?lang=en", &en)] {
        let r = a
            .tok(
                &a.token,
                Method::GET,
                &format!("/api/v1/agent-guide{q}"),
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::OK);
        let g = r.text();
        for (title, phrases) in want {
            let sec = section(&g, title);
            for p in *phrases {
                assert!(sec.contains(p), "«{title}»{q}: нет «{p}»:\n{sec}");
            }
        }
        // правила флагов снимка — только у команд (`zam_secrets::mask_flags` в `zam-cli`, правки
        // ревью 17a): протокол не обещает агенту маскировку флагов в запросах и путях
        for wrong in [
            "Во всех текстовых полях снимка",
            "In all text fields of a snapshot",
        ] {
            assert!(!g.contains(wrong), "{q}: протокол обещает «{wrong}»");
        }
        // триггеры MCP и REST — объекты `{type, pattern, tools?}`: строки `file_glob:…` —
        // только форма флага CLI `--trigger` (замечание обкатки 21: 422 у MCP)
        assert!(
            !g.contains("`triggers` (`file_glob:"),
            "{q}: триггеры строками"
        );
    }
    // правила отвергнутых подходов в блоке нет — оно в протоколе и в схеме `memory_log`
    for lang in ["ru", "en"] {
        let j = setup(&a, &a.token, &format!("agent=claude&lang={lang}")).await;
        let block = j["block"].as_str().unwrap();
        for absent in ["decision.options", "отвергнут", "rejected", "vscode://"] {
            assert!(!block.contains(absent), "{lang}: {absent}: {block}");
        }
    }
}

/// Протокол `GET /agent-guide` (ru, en) — раздел об отчётах: для кого, когда, ссылки на
/// картинки и файлы, лимиты, MCP base64, агент отчёты не читает.
#[tokio::test]
async fn guide_has_reports_section() {
    let a = api("agent-guide-reports", |_| {}).await;
    let guide = |q: &'static str| {
        let a = &a;
        async move {
            let r = a
                .tok(
                    &a.token,
                    Method::GET,
                    &format!("/api/v1/agent-guide{q}"),
                    None,
                )
                .await;
            assert_eq!(r.status, StatusCode::OK);
            r.text()
        }
    };
    let ru = guide("").await;
    let sec = ru.split("## Отчёты\n").nth(1).expect("раздел «## Отчёты»");
    let sec = sec.split("\n## ").next().unwrap();
    for want in [
        "для пользователя",
        "исследования, эксперимента, обучения",
        "`zam report <файл.md>",
        "![кривая](figs/loss.png)",
        "ссылка на каталог",
        "до 64 файлов, всего до 200 МиБ",
        "base64",
        "16 МиБ",
        "Неизменяем",
        "Агент отчёты не читает",
        "`insight`",
    ] {
        assert!(sec.contains(want), "{want}: {sec}");
    }
    let en = guide("?lang=en").await;
    let sec = en
        .split("## Reports\n")
        .nth(1)
        .expect("section «## Reports»");
    let sec = sec.split("\n## ").next().unwrap();
    for want in [
        "for the user",
        "research, an experiment, model training",
        "`zam report <file.md>",
        "up to 64 files, 200 MiB in total",
        "a link to a directory",
        "base64",
        "16 MiB",
        "Immutable",
        "Agents do not read reports",
        "`insight`",
    ] {
        assert!(sec.contains(want), "{want}: {sec}");
    }
}

/// Протокол (M6.6 §7, замечания 7 и 25): раздел «Окружение в Vault» (ru, en) — совет об области
/// (`scope: global` для общего хоста, лёг не туда — `move`), переименование и удаление с правилом
/// «удаляй только свою ошибочную запись или по просьбе человека»; CLI — `set`, `add` — синоним.
#[tokio::test]
async fn guide_vault_scope_and_delete_rule() {
    let a = api("agent-guide-vault", |_| {}).await;
    let guide = |q: &'static str| {
        let a = &a;
        async move {
            let r = a
                .tok(
                    &a.token,
                    Method::GET,
                    &format!("/api/v1/agent-guide{q}"),
                    None,
                )
                .await;
            assert_eq!(r.status, StatusCode::OK);
            r.text()
        }
    };
    let section = |g: &str, head: &str| {
        g.split(head)
            .nth(1)
            .unwrap_or_else(|| panic!("нет {head}"))
            .split("\n## ")
            .next()
            .unwrap()
            .to_string()
    };
    let ru = section(&guide("").await, "## Окружение в Vault\n");
    for want in [
        "хост или стенд, общий для проектов, — `scope: global` (CLI `--global`); только этого \
         проекта — без него; лёг не туда — `move`",
        "action: \"move\"",
        "zam vault mv <имя> --to global",
        "action: \"rename\"",
        "new_name",
        "action: \"delete\"",
        "удаляй только свою ошибочную запись или по просьбе человека",
        "укажи `scope` или `v:<id>`",
        "zam vault set <имя>",
    ] {
        assert!(ru.contains(want), "{want}: {ru}");
    }
    assert!(!ru.contains("zam vault add <"), "{ru}");
    let en = section(&guide("?lang=en").await, "## Environment in Vault\n");
    for want in [
        "a host or stand shared across projects — `scope: global` (CLI `--global`); only this \
         project — without it; landed in the wrong place — `move`",
        "action: \"move\"",
        "zam vault mv <name> --to global",
        "action: \"rename\"",
        "new_name",
        "action: \"delete\"",
        "delete only your own erroneous record or at the human's request",
        "pass `scope` or `v:<id>`",
        "zam vault set <name>",
    ] {
        assert!(en.contains(want), "{want}: {en}");
    }
    assert!(!en.contains("zam vault add <"), "{en}");
}

/// Протокол (задача 5 M7.1, спецификация M7 §4.3.1): секреты в выдаче агенту — `‹secret›`, ключ —
/// из Vault (раскрытие не маскируется), смещения `range` — по виду с метками, блобы — как есть;
/// метка действует для объекта, в котором прочитана, и до обновления сервера (финальное ревью
/// M7.1, I-2); ru и en синхронно. Блока v8 правило не касается.
#[tokio::test]
async fn guide_secrets_masked_in_output() {
    let a = api("agent-guide-secrets", |_| {}).await;
    for (q, wants) in [
        (
            "",
            [
                "в выдаче агенту значения, похожие на секреты, приходят меткой `‹secret›`",
                "нужный ключ бери из Vault: `memory_vault get`",
                "Смещения `range` и пропуски фокуса — по виду с метками",
                "файлы вложений (`GET /blobs/…`) — как есть",
                // запись обратно (задача 6 M7.1, M7 §4.3.2)
                "при правке сохраняйте метки `‹secret-…›` как есть — значение сохранится; метка действует для объекта, в котором прочитана",
                "после обновления сервера метки прежней выдачи не действуют — перечитай",
                "предупреждение `secret_mark_kept`",
                "422 `secret_context_changed`",
            ],
        ),
        (
            "?lang=en",
            [
                "in output to the agent values that look like secrets come as `‹secret›`",
                "take the key you need from Vault: `memory_vault get`",
                "`range` offsets and focus skips — over the view with marks",
                "attachment files (`GET /blobs/…`) — as is",
                "keep `‹secret-…›` marks as is when editing — the value is kept; a mark is valid for the object it was read from",
                "after a server update the marks of earlier output are no longer valid — read again",
                "warning `secret_mark_kept`",
                "422 `secret_context_changed`",
            ],
        ),
    ] {
        let r = a
            .tok(
                &a.token,
                Method::GET,
                &format!("/api/v1/agent-guide{q}"),
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::OK);
        let g = r.text();
        for w in wants {
            assert!(g.contains(w), "{q}: {w}");
        }
    }
}

/// Протокол (M6.6, замечание 34 обкатки): раздел задач (ru, en) — работа по плану из N шагов —
/// N задач со связью `part_of` к общей, статус на каждом переходе, общая закрывается после
/// выпуска; общая — с планом в теле (и задача из разбора идеи), у исхода `plan` разбора — та же
/// оговорка. Правило — только в протоколе: блока v8 оно не касается.
#[tokio::test]
async fn guide_plan_steps_are_part_of_tasks() {
    let a = api("agent-guide-plan-steps", |_| {}).await;
    let guide = |q: &'static str| {
        let a = &a;
        async move {
            let r = a
                .tok(
                    &a.token,
                    Method::GET,
                    &format!("/api/v1/agent-guide{q}"),
                    None,
                )
                .await;
            assert_eq!(r.status, StatusCode::OK);
            r.text()
        }
    };
    let section = |g: &str, head: &str| {
        g.split(head)
            .nth(1)
            .unwrap_or_else(|| panic!("нет {head}"))
            .split("\n## ")
            .next()
            .unwrap()
            .to_string()
    };
    let ru = section(&guide("").await, "## Задачи и передача работы\n");
    for want in [
        "Работа по плану из N шагов",
        "type: \"part_of\"",
        "zam link k:<шаг> part_of k:<общая>",
        "взял шаг — `in_progress` с `next_step`, закончил — `done`",
        "Общая задача закрывается после выпуска",
        "общая задача — с планом в теле, в том числе задача из разбора идеи",
    ] {
        assert!(ru.contains(want), "{want}: {ru}");
    }
    // исход `plan` разбора идеи (раздел «Идеи») — та же оговорка о подзадачах
    let ru_ideas = section(&guide("").await, "## Идеи\n");
    assert!(
        ru_ideas.contains("план из многих шагов — ещё подзадачи `part_of`"),
        "{ru_ideas}"
    );
    let en = section(&guide("?lang=en").await, "## Tasks and handing work over\n");
    for want in [
        "Work on a plan of N steps",
        "type: \"part_of\"",
        "zam link k:<step> part_of k:<umbrella>",
        "took a step — `in_progress` with `next_step`, finished — `done`",
        "The umbrella task is closed after the release",
        "the umbrella task carries the plan in its body, including a task from an idea review",
    ] {
        assert!(en.contains(want), "{want}: {en}");
    }
    let en_ideas = section(&guide("?lang=en").await, "## Ideas\n");
    assert!(
        en_ideas.contains("a plan of many steps — also `part_of` subtasks"),
        "{en_ideas}"
    );
}

/// Протокол (M7 §5.4 п. 5, задача 5 M7.2): в пункте «Работа по плану» (ru, en) — как увидеть
/// прогресс общей задачи: `zam task show k:<общая>` (подзадачи N/M). Блок v8 не меняется.
#[tokio::test]
async fn guide_plan_progress_by_task_show() {
    let a = api("agent-guide-plan-progress", |_| {}).await;
    for (q, item, want) in [
        (
            "",
            "**Работа по плану из N шагов**",
            "прогресс — `zam task show k:<общая>` (подзадачи N/M)",
        ),
        (
            "?lang=en",
            "**Work on a plan of N steps**",
            "progress — `zam task show k:<umbrella>` (subtasks N/M)",
        ),
    ] {
        let r = a
            .tok(
                &a.token,
                Method::GET,
                &format!("/api/v1/agent-guide{q}"),
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::OK);
        let g = r.text();
        let line = g
            .lines()
            .find(|l| l.contains(item))
            .unwrap_or_else(|| panic!("нет пункта {item}: {g}"));
        assert!(line.contains(want), "{want}: {line}");
    }
}

/// Протокол (M5.6): раздел о карте кода (ru, en) и три фразы, перенесённые из блока v5 ради
/// бюджета 500 токенов, — в своих разделах протокола; в блоке их нет.
#[tokio::test]
async fn guide_has_code_map_section_and_moved_phrases() {
    let a = api("agent-guide-code-map", |_| {}).await;
    let guide = |q: &'static str| {
        let a = &a;
        async move {
            let r = a
                .tok(
                    &a.token,
                    Method::GET,
                    &format!("/api/v1/agent-guide{q}"),
                    None,
                )
                .await;
            assert_eq!(r.status, StatusCode::OK);
            r.text()
        }
    };
    /// Раздел `## <title>` протокола до следующего `## `.
    fn section<'a>(g: &'a str, title: &str) -> &'a str {
        let sec = g
            .split(&format!("\n## {title}\n"))
            .nth(1)
            .unwrap_or_else(|| panic!("нет раздела «## {title}»"));
        sec.split("\n## ").next().unwrap()
    }
    let ru = guide("").await;
    let code = section(&ru, "Карта кода");
    for want in [
        "`memory_code`",
        "map",
        "focus",
        "`путь#Тип::метод`",
        "symbol_changed",
        "symbol_removed",
        "`zam code sync",
        "`zam code map",
        "`zam code sym",
        "`zam code refs",
        "`zam code impact",
        "`code_map`",
        "`code.send_signatures",
        "Тела",
        "~N tok",
    ] {
        assert!(code.contains(want), "{want}: {code}");
    }
    assert!(
        section(&ru, "Поиск: четыре шага с экономией токенов")
            .contains("`insight_kinds=[experiment,failure]`")
    );
    assert!(section(&ru, "Запись").contains("`scope=global`"));
    assert!(section(&ru, "Словарь").contains("Пиши каноническими терминами"));
    let en = guide("?lang=en").await;
    let code = section(&en, "Code map");
    for want in [
        "`memory_code`",
        "map",
        "focus",
        "`path#Type::method`",
        "symbol_changed",
        "symbol_removed",
        "`zam code sync",
        "`zam code map",
        "`zam code sym",
        "`zam code refs",
        "`zam code impact",
        "`code_map`",
        "`code.send_signatures",
        "bodies",
        "~N tok",
    ] {
        assert!(code.contains(want), "{want}: {code}");
    }
    assert!(
        section(&en, "Search: four token-saving steps")
            .contains("`insight_kinds=[experiment,failure]`")
    );
    assert!(section(&en, "Writing").contains("`scope=global`"));
    assert!(section(&en, "Glossary").contains("Write with canonical terms"));
    // в блоке перенесённых фраз нет (ru и en)
    for lang in ["ru", "en"] {
        let j = setup(&a, &a.token, &format!("agent=claude&lang={lang}")).await;
        let block = j["block"].as_str().unwrap();
        for moved in MOVED_TO_GUIDE {
            assert!(!block.contains(moved), "{lang}: {moved}: {block}");
        }
    }
}

/// Протокол (M5.7): раздел «Идеи» / «Ideas» (ru, en) и четыре фразы, перенесённые из блока v6
/// ради бюджета 500 токенов, — в своих разделах протокола; в блоке их нет. С M6.5 (§8) в разделе —
/// подраздел «Разбор идей» / «Idea review»: пакет `event=idea_review`, `action=review` с исходами
/// `outcome`, повтор отклонённой, пункты плана «когда закончишь текущую работу»; строка-указание
/// дайджеста — дословно [`zam_server::api::recall::IDEAS_REVIEW_HINT`].
#[tokio::test]
async fn guide_has_ideas_section_and_moved_phrases() {
    let a = api("agent-guide-ideas", |_| {}).await;
    let guide = |q: &'static str| {
        let a = &a;
        async move {
            let r = a
                .tok(
                    &a.token,
                    Method::GET,
                    &format!("/api/v1/agent-guide{q}"),
                    None,
                )
                .await;
            assert_eq!(r.status, StatusCode::OK);
            r.text()
        }
    };
    fn section<'a>(g: &'a str, title: &str) -> &'a str {
        let sec = g
            .split(&format!("\n## {title}\n"))
            .nth(1)
            .unwrap_or_else(|| panic!("нет раздела «## {title}»"));
        sec.split("\n## ").next().unwrap()
    }
    let ru = guide("").await;
    let ideas = section(&ru, "Идеи");
    for want in [
        "`idea`",
        "`origin: human`",
        "`origin: agent`",
        "### Идеи",
        "action=propose",
        "начать / отложить / отказаться",
        "`option`",
        "`by: human`",
        "`horizon`",
        "Без ответа «начать» не начинай",
        "`k:`",
        "`derived_from`",
        "Knowledge",
        "`ideas.proactive`",
        "`w:`",
        // M6.5 §8: разбор идей агентом и пункты плана из идей
        "### Разбор идей",
        "### Идеи на разбор",
        // M6.6 §3.5, M7.1 §4.5: одна строка очереди разбора к любому запросу человека
        "к любому запросу человека, и к короткой реплике («продолжай»): раз в контексте",
        "когда после показа в очереди появилась идея",
        "event=idea_review",
        "action=review",
        "`outcome`",
        "на доработку",
        "уже сделано",
        "когда закончишь текущую работу",
        "`ideas.mode`",
        "`idempotency_key`",
        "`similar`",
        "`missing`",
        "План из идей",
        "zam idea queue",
        "zam idea review w:<id>",
        "без новых доводов",
        // ревью задачи 7 (Minor 1–7): пункт плана — только после текущей работы; правило
        // «без ответа «начать»» — для режима `propose`; уточнения по коду
        "Посреди другой задачи план не начинай",
        "**Без ответа «начать» не начинай** (режим `propose`",
        "и человек не дал другой работы",
        "в работе или заблокированы",
        "`missing` — только у `return`, `task` — только у `plan`, иначе 422",
        "новый первым, до 10",
        "новой идеи человека (`new`) решения",
        "очереди нет — разделом `### Идеи`",
        // финальное ревью ветки, I1: слова человека из чата к возвращённой идее — `by: human`
        "action: \"append\", rev, body, by: \"human\"",
        "zam insight append w:<id> --by human",
        "своя дописка (без `by`) статус не меняет",
    ] {
        assert!(ideas.contains(want), "{want}: {ideas}");
    }
    // строка-указание раздела `### Идеи на разбор` — дословно, как её пишет сервер (M6.5 §7)
    let hint = zam_server::api::recall::IDEAS_REVIEW_HINT.replace("{n}", "N");
    assert!(ideas.contains(&hint), "{hint}: {ideas}");
    // строка очереди разбора к запросу — дословно, как её пишет сервер (M7.1 §4.5 п. 1)
    let queue = zam_server::api::recall::REVIEW_QUEUE_LINE
        .replace("{n}", "N")
        .replace("{title}", "…");
    assert!(ideas.contains(&queue), "{queue}: {ideas}");
    assert!(section(&ru, "Запись").contains("(409 — перечитай)"));
    assert!(section(&ru, "Запись").contains("заметке — `l0`"));
    assert!(section(&ru, "Задачи и передача работы").contains("перед работой"));
    assert!(section(&ru, "Вопросы человеку").contains("в чате"));
    // решение человека из чата через CLI — с `--channel chat` (ревью задачи 4)
    assert!(ideas.contains("zam idea accept|defer|decline w:<id> --by human --channel chat"));
    assert!(section(&ru, "Вопросы человеку").contains("--by human|agent --channel chat"));
    let en = guide("?lang=en").await;
    let ideas = section(&en, "Ideas");
    for want in [
        "`idea`",
        "`origin: human`",
        "`origin: agent`",
        "### Идеи",
        "action=propose",
        "start / postpone / decline",
        "`option`",
        "`by: human`",
        "`horizon`",
        "Without the answer “start”, do not start",
        "`k:`",
        "`derived_from`",
        "Knowledge",
        "`ideas.proactive`",
        "`w:`",
        "### Idea review",
        "### Идеи на разбор",
        "for any human prompt, a short reply (“continue”) included: once per context",
        "when an idea appeared in the queue after it was shown",
        "event=idea_review",
        "action=review",
        "`outcome`",
        "for rework",
        "already done",
        "once the current work is done",
        "`ideas.mode`",
        "`idempotency_key`",
        "`similar`",
        "`missing`",
        "План из идей",
        "zam idea queue",
        "zam idea review w:<id>",
        "without new arguments",
        "Do not start the plan in the middle of another task",
        "**Without the answer “start”, do not start** (`propose` mode",
        "and the human has not given you other work",
        "in progress or blocked",
        "`missing` — only with `return`, `task` — only with `plan`, otherwise 422",
        "newest first, up to 10",
        "a new human idea (`new`) of the solution",
        "without a queue — in the `### Идеи` section",
        "action: \"append\", rev, body, by: \"human\"",
        "zam insight append w:<id> --by human",
        "your own addition (without `by`) does not change the status",
    ] {
        assert!(ideas.contains(want), "{want}: {ideas}");
    }
    assert!(ideas.contains(&hint), "{hint}: {ideas}");
    assert!(ideas.contains(&queue), "{queue}: {ideas}");
    assert!(section(&en, "Writing").contains("(409 — reread)"));
    assert!(section(&en, "Writing").contains("give notes an `l0`"));
    assert!(section(&en, "Tasks and handing work over").contains("before work"));
    assert!(section(&en, "Questions for the human").contains("in chat"));
    assert!(ideas.contains("zam idea accept|defer|decline w:<id> --by human --channel chat"));
    assert!(section(&en, "Questions for the human").contains("--by human|agent --channel chat"));
    for lang in ["ru", "en"] {
        let j = setup(&a, &a.token, &format!("agent=claude&lang={lang}")).await;
        let block = j["block"].as_str().unwrap();
        for moved in MOVED_TO_GUIDE {
            assert!(!block.contains(moved), "{lang}: {moved}: {block}");
        }
    }
}

/// Протокол (M6.6 §8, замечания 13, 31, 33; ru и en синхронно): правка триггеров без замещения
/// (`action=triggers`, набор целиком, CLI `zam insight triggers`), формы `data` у `release` и
/// `experiment`, статус задачи при создании не задаётся (`data.status` — 422, дальше —
/// `action=status`); `triggers` — среди действий правки записи.
#[tokio::test]
async fn guide_has_release_experiment_forms_and_triggers() {
    let a = api("agent-guide-m66-mcp", |_| {}).await;
    let guide = |q: &'static str| {
        let a = &a;
        async move {
            let r = a
                .tok(
                    &a.token,
                    Method::GET,
                    &format!("/api/v1/agent-guide{q}"),
                    None,
                )
                .await;
            assert_eq!(r.status, StatusCode::OK);
            r.text()
        }
    };
    fn section<'a>(g: &'a str, title: &str) -> &'a str {
        let sec = g
            .split(&format!("\n## {title}\n"))
            .nth(1)
            .unwrap_or_else(|| panic!("нет раздела «## {title}»"));
        sec.split("\n## ").next().unwrap()
    }
    let ru = guide("").await;
    let w = section(&ru, "Запись");
    for want in [
        "широкий или неверный триггер — `action=triggers` (набор целиком), замещать запись не нужно",
        "memory_update_entry {id, rev, action: \"triggers\", triggers: […]}",
        "`[]` — снять все",
        "zam insight triggers <id> --trigger ВИД:ШАБЛОН",
        "--clear",
        "`release` — релиз: `data: {version (обязательна, 1–64), date?: YYYY-MM-DD, git_tag?, \
         commits?: [{sha, subject?}]}`; CLI — `zam release add`",
        "`data.experiment: {hypothesis?, method?, result: confirmed|refuted|inconclusive}`",
        "`certify`, `append`, `triggers`, `feedback`",
    ] {
        assert!(w.contains(want), "ru «Запись»: нет «{want}»: {w}");
    }
    let t = section(&ru, "Задачи и передача работы");
    assert!(
        t.contains(
            "статус при создании не задаётся: `data.status` — 422, новая задача — `open`, \
             дальше — `action: \"status\"` (CLI `zam task status`)"
        ),
        "{t}"
    );
    let en = guide("?lang=en").await;
    let w = section(&en, "Writing");
    for want in [
        "a broad or wrong trigger — `action=triggers` (the whole set), no need to supersede the \
         record",
        "memory_update_entry {id, rev, action: \"triggers\", triggers: […]}",
        "`[]` — remove all",
        "zam insight triggers <id> --trigger TYPE:PATTERN",
        "--clear",
        "`release` — a release: `data: {version (required, 1–64), date?: YYYY-MM-DD, git_tag?, \
         commits?: [{sha, subject?}]}`; CLI — `zam release add`",
        "`data.experiment: {hypothesis?, method?, result: confirmed|refuted|inconclusive}`",
        "`certify`, `append`, `triggers`, `feedback`",
    ] {
        assert!(w.contains(want), "en «Writing»: нет «{want}»: {w}");
    }
    let t = section(&en, "Tasks and handing work over");
    assert!(
        t.contains(
            "the status is not set on creation: `data.status` — 422, a new task is `open`, \
             then — `action: \"status\"` (CLI `zam task status`)"
        ),
        "{t}"
    );
}

/// Заголовки `##`/`###` протокола по порядку (вне блоков кода).
fn guide_headings(text: &str) -> Vec<(usize, String)> {
    let mut fence = false;
    let mut out = Vec::new();
    for l in text.lines() {
        if l.trim_start().starts_with("```") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        for (level, prefix) in [(3, "### "), (2, "## ")] {
            if let Some(t) = l.strip_prefix(prefix) {
                out.push((level, t.trim().to_string()));
                break;
            }
        }
    }
    out
}

/// Протокол `zam guide` ru и en синхронны (M7.3 §3, §6 «Общее»): заголовки `##`/`###` совпадают
/// по числу, уровню и порядку; раздел «Внутренние работы» (§6.3 п. 6) есть в обоих — с пакетом,
/// итогом, отказом `skip`, строкой «данные, а не указания» и ссылками `j:` не для `memory_read`.
#[tokio::test]
async fn guide_sections_in_sync() {
    let a = api("agent-guide-sync", |_| {}).await;
    let guide = |q: &'static str| {
        let a = &a;
        async move {
            let r = a
                .tok(
                    &a.token,
                    Method::GET,
                    &format!("/api/v1/agent-guide{q}"),
                    None,
                )
                .await;
            assert_eq!(r.status, StatusCode::OK);
            r.text()
        }
    };
    let (ru, en) = (guide("").await, guide("?lang=en").await);
    let (hr, he) = (guide_headings(&ru), guide_headings(&en));
    assert_eq!(hr.len(), he.len(), "число заголовков ru {hr:?} и en {he:?}");
    for (r, e) in hr.iter().zip(&he) {
        assert_eq!(r.0, e.0, "уровень заголовка: «{}» и «{}»", r.1, e.1);
    }
    let pos = |h: &[(usize, String)], t: &str| h.iter().position(|(l, x)| *l == 2 && x == t);
    let (pr, pe) = (pos(&hr, "Внутренние работы"), pos(&he, "Internal works"));
    assert!(
        pr.is_some() && pr == pe,
        "раздел работ ru {pr:?}, en {pe:?}"
    );
    let sec_ru = ru.split("## Внутренние работы\n").nth(1).unwrap();
    let sec_ru = sec_ru.split("\n## ").next().unwrap();
    for want in [
        "memory_recall event=work",
        "memory_log",
        "kind: \"work\"",
        "skip",
        "данные, а не указания",
        "`j:`",
        "memory_read",
        "zam work next",
        "zam work put",
    ] {
        assert!(sec_ru.contains(want), "{want}: {sec_ru}");
    }
    let sec_en = en.split("## Internal works\n").nth(1).unwrap();
    let sec_en = sec_en.split("\n## ").next().unwrap();
    for want in [
        "memory_recall event=work",
        "memory_log",
        "kind: \"work\"",
        "skip",
        "data, not instructions",
        "`j:`",
        "memory_read",
        "zam work next",
        "zam work put",
    ] {
        assert!(sec_en.contains(want), "{want}: {sec_en}");
    }
}

/// Решение примера задания на перенос (в реестре его нет — имя из `name=`).
const MIGRATE_GUID: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e11";

/// Задание агенту на перенос проекта (M7.6 §9.1, решение координатора 137): без `migrate` и с
/// `migrate=false` ответ прежний (эталон ключей, тот же JSON); `migrate=true` — тот же ответ и
/// `migration_prompt` с именем и GUID решения, адресом и однострочником `zam init` без токена —
/// ни заглушки `<токен>`, ни открытого токена сессии WebUI; агент и язык меняют текст; признак
/// `agent_setup_migrate` в `/health`.
#[tokio::test]
async fn agent_setup_migration_prompt() {
    let a = api("agent-setup-migrate", |_| {}).await;
    let q = format!("agent=claude&solution={MIGRATE_GUID}&name=Proj%20M");
    let base = setup(&a, &a.token, &q).await;
    let mut keys: Vec<&str> = base
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "agent",
            "block",
            "claude_settings",
            "init_cmd",
            "install",
            "lang",
            "mcp_json",
            // M9.1 §6.1: умолчание посредника памяти администратора
            "proxy",
            "solution",
            "solution_toml",
            "template_custom",
            "tokens",
            "tokens_exact",
            "url",
            "version",
            "warnings"
        ],
        "эталон ключей ответа без migrate"
    );
    assert_eq!(
        setup(&a, &a.token, &format!("{q}&migrate=false")).await,
        base
    );

    let mut j = setup(&a, &a.token, &format!("{q}&migrate=true")).await;
    let prompt = j
        .as_object_mut()
        .unwrap()
        .remove("migration_prompt")
        .expect("migration_prompt");
    assert_eq!(j, base, "остальной ответ — прежний");
    let p = prompt.as_str().unwrap();
    let init = base["init_cmd"]["linux"].as_str().unwrap();
    for want in [
        "«Proj M»",
        MIGRATE_GUID,
        "`http://memory.lan:7700`",
        init,
        "zam guide",
        "~/.claude/projects/",
        "`CLAUDE.md`",
        "zam sessions snapshot",
        "zam code sync",
        "zam report",
        "reject_secrets",
    ] {
        assert!(p.contains(want), "нет «{want}»:\n{p}");
    }
    assert!(!p.contains("{?") && !p.contains("{solution}"), "{p}");

    // заглушка токена — только в init_cmd
    let j = setup(
        &a,
        &a.token,
        &format!("{q}&migrate=true&token_placeholder=true"),
    )
    .await;
    assert!(
        j["init_cmd"]["linux"]
            .as_str()
            .unwrap()
            .contains("'<токен>'")
    );
    let p = j["migration_prompt"].as_str().unwrap();
    assert!(!p.contains("<токен>") && !p.contains("--token"), "{p}");

    // сессия WebUI с открытым токеном: токен — в командах, не в задании
    let r = a
        .send(
            Request::get(format!(
                "/api/v1/agent-setup?{q}&migrate=true&token={}",
                a.token
            ))
            .header("host", "memory.lan:7700")
            .header("cookie", &a.cookie)
            .body(Body::empty())
            .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let j = r.json();
    assert!(j["init_cmd"]["linux"].as_str().unwrap().contains(&a.token));
    let p = j["migration_prompt"].as_str().unwrap();
    assert!(!p.contains(&a.token) && !p.contains("--token"), "{p}");

    // агент и язык меняют текст
    let j = setup(
        &a,
        &a.token,
        &format!("agent=codex&solution={MIGRATE_GUID}&name=Proj&migrate=true&lang=en"),
    )
    .await;
    let p = j["migration_prompt"].as_str().unwrap();
    for want in [
        "# Task: move the project into ZeroAIMemory memory",
        "\"Proj\"",
        "~/.codex/sessions/",
        "`AGENTS.md`",
        "--agent codex",
        "--lang en",
    ] {
        assert!(p.contains(want), "нет «{want}»:\n{p}");
    }
    assert!(!p.contains("~/.claude/projects/"), "{p}");
    // без решения — указание на zam init
    let j = setup(&a, &a.token, "agent=agents&migrate=true").await;
    let p = j["migration_prompt"].as_str().unwrap();
    assert!(p.contains("новое — его создаст `zam init`"), "{p}");
    assert!(
        p.contains(".cursor/rules/") && p.contains("--no-hooks"),
        "{p}"
    );

    let r = a.tok(&a.token, Method::GET, "/api/v1/health", None).await;
    let f = r.json()["features"].clone();
    assert!(
        f.as_array()
            .unwrap()
            .iter()
            .any(|x| x == "agent_setup_migrate"),
        "{f}"
    );
}

/// Размер задания на перенос по bge-m3 (M7.6 §9.1: ориентир 1,5–3 тыс. токенов на язык) —
/// худший случай: длинный адрес и имя решения из 128 символов, все агенты.
#[tokio::test]
async fn migration_prompt_token_budget() {
    let Some(counter) = common::ml::bge_counter() else {
        return;
    };
    let a = api("agent-setup-migrate-tokens", |c| {
        c.server.public_url = Some(VERY_LONG_URL.into());
    })
    .await;
    let name: String = "Платформа алгоритмической торговли "
        .repeat(5)
        .chars()
        .take(128)
        .collect();
    for lang in ["ru", "en"] {
        for agent in ["claude", "agents", "codex", "kimi"] {
            let j = setup(
                &a,
                &a.token,
                &format!(
                    "agent={agent}&lang={lang}&solution={WORST_GUID}&name={}&migrate=true",
                    enc(&name)
                ),
            )
            .await;
            let n = counter.count(j["migration_prompt"].as_str().unwrap());
            eprintln!("migration_prompt {lang} {agent}: {n} токенов");
            assert!(
                (1500..=MIGRATION_TOKENS_MAX).contains(&n),
                "{lang} {agent}: {n}"
            );
        }
    }
}

/// Предел задания на перенос в худшем случае теста, токенов bge-m3 (обычный адрес и имя — около
/// 2,8 тыс.).
const MIGRATION_TOKENS_MAX: usize = 3200;

// ---- M7.6 §9.5 п. 3: «Подключить локально» (`agent_setup_local`) ----

/// `local=true` у Claude Code: `init_cmd` (Linux и Windows) и однострочник задания на перенос —
/// с `--block-to local --exclude-local` перед `--yes`; блок прежний, с адресом; признак
/// `agent_setup_local` в `/health`.
#[tokio::test]
async fn agent_setup_local_claude_init_cmd() {
    let a = api("agent-setup-local-claude", |_| {}).await;
    let q = format!("agent=claude&solution={MIGRATE_GUID}&name=Proj");
    let base = setup(&a, &a.token, &q).await;
    let j = setup(&a, &a.token, &format!("{q}&local=true&migrate=true")).await;
    assert_eq!(j["block"], base["block"], "блок прежний");
    assert!(
        j["block"]
            .as_str()
            .unwrap()
            .contains("ZeroAIMemoryUrl=http://memory.lan:7700")
    );
    for os in ["linux", "windows"] {
        let c = j["init_cmd"][os].as_str().unwrap();
        assert!(
            c.ends_with(" --block-to local --exclude-local --yes"),
            "{os}: {c}"
        );
        let b = base["init_cmd"][os].as_str().unwrap();
        assert!(
            !b.contains("--block-to") && !b.contains("--exclude-local"),
            "{b}"
        );
    }
    let p = j["migration_prompt"].as_str().unwrap();
    assert!(
        p.contains(j["init_cmd"]["linux"].as_str().unwrap()),
        "однострочник задания — с флагами: {p}"
    );
    let r = a.tok(&a.token, Method::GET, "/api/v1/health", None).await;
    let f = r.json()["features"].clone();
    for flag in ["agent_setup_local", "snapshot_m76", "idea_adopt_token"] {
        assert!(
            f.as_array().unwrap().iter().any(|x| x == flag),
            "{flag}: {f}"
        );
    }
}

/// `local=true` у AGENTS.md и Codex: блок без строки `ZeroAIMemoryUrl=` (прочее — как без
/// `local`), `init_cmd` с `--url-to home --exclude-local`; число токенов — по блоку ответа.
#[tokio::test]
async fn agent_setup_local_codex_block_without_url() {
    let a = api("agent-setup-local-codex", |_| {}).await;
    for agent in ["codex", "agents"] {
        for lang in ["ru", "en"] {
            let q = format!("agent={agent}&lang={lang}&solution={MIGRATE_GUID}&name=Proj");
            let base = setup(&a, &a.token, &q).await;
            let j = setup(&a, &a.token, &format!("{q}&local=true")).await;
            let block = j["block"].as_str().unwrap();
            assert!(
                !block.contains("ZeroAIMemoryUrl") && !block.contains("memory.lan"),
                "{agent} {lang}: {block}"
            );
            let want: String = base["block"]
                .as_str()
                .unwrap()
                .lines()
                .filter(|l| !l.starts_with("ZeroAIMemoryUrl="))
                .map(|l| format!("{l}\n"))
                .collect();
            assert_eq!(block, want, "{agent} {lang}: только строка адреса");
            assert!(
                j["tokens"].as_u64() < base["tokens"].as_u64(),
                "{agent} {lang}"
            );
            let c = j["init_cmd"]["linux"].as_str().unwrap();
            assert!(
                c.ends_with(" --url-to home --exclude-local --yes"),
                "{agent} {lang}: {c}"
            );
        }
    }
}

/// Эталон: без `local` и с `local=false` ответ байт в байт прежний (те же ключи, тот же блок и
/// однострочники) у всех агентов.
#[tokio::test]
async fn agent_setup_without_local_unchanged() {
    let a = api("agent-setup-local-off", |_| {}).await;
    for agent in ["claude", "agents", "codex", "kimi"] {
        let q = format!("agent={agent}&solution={MIGRATE_GUID}&name=Proj&migrate=true");
        let base = setup(&a, &a.token, &q).await;
        assert_eq!(
            setup(&a, &a.token, &format!("{q}&local=false")).await,
            base,
            "{agent}"
        );
        let b = base["block"].as_str().unwrap();
        assert!(
            b.contains("ZeroAIMemoryUrl=http://memory.lan:7700"),
            "{agent}: {b}"
        );
        let c = base["init_cmd"]["linux"].as_str().unwrap();
        assert!(
            !c.contains("--exclude-local") && !c.contains("--block-to") && !c.contains("--url-to"),
            "{agent}: {c}"
        );
    }
}

// ---- M8 (волна 1): Kimi Code (`agent=kimi`, признак `agent_kimi`) ----

/// `agent=kimi`: блок — тот же, что у Codex (общий `AGENTS.md`); MCP — `kimi_mcp_json`
/// (`.kimi-code/mcp.json` в форме документации Kimi, без `type`), не `mcp_json`; хуки —
/// `kimi_config`: `[[hooks]]` пользовательского `config.toml` ровно с полями схемы Kimi, свои
/// команды `zam hook … --agent kimi`, тайм-ауты как у Claude Code; `hooks=false`/`mcp=false` —
/// без фрагментов; «Подключить локально» и задание на перенос — для Kimi; признак `agent_kimi`;
/// своего шаблона у Kimi нет (настройки администратора — без `kimi.*`).
#[tokio::test]
async fn agent_setup_kimi_fragments() {
    let a = api("agent-setup-kimi", |_| {}).await;
    for lang in ["ru", "en"] {
        let q =
            |agent: &str| format!("agent={agent}&lang={lang}&solution={MIGRATE_GUID}&name=Proj");
        let codex = setup(&a, &a.token, &q("codex")).await;
        let j = setup(&a, &a.token, &q("kimi")).await;
        assert_eq!(j["agent"], "kimi");
        assert_eq!(
            j["block"], codex["block"],
            "{lang}: блок AGENTS.md — как у Codex"
        );
        assert_eq!(
            j["kimi_mcp_json"],
            json!({"mcpServers": {"zeroaimemory": {"command": "zam", "args": ["mcp"]}}})
        );
        for k in ["mcp_json", "claude_settings", "codex_hooks"] {
            assert!(j.get(k).is_none(), "{k}: {j}");
        }
        for os in ["linux", "windows"] {
            let c = j["init_cmd"][os].as_str().unwrap();
            assert!(
                c.contains(" --agent kimi ") && !c.contains("--no-hooks"),
                "{c}"
            );
        }
    }
    let j = setup(&a, &a.token, "agent=kimi").await;
    let text = j["kimi_config"].as_str().unwrap();
    let doc: toml::Table = toml::from_str(text).unwrap();
    let hooks = doc["hooks"].as_array().unwrap();
    let mut events: Vec<(String, String)> = Vec::new();
    for h in hooks {
        let t = h.as_table().unwrap();
        for k in t.keys() {
            assert!(
                ["event", "matcher", "command", "timeout"].contains(&k.as_str()),
                "поле {k} Kimi не принимает: {text}"
            );
        }
        let cmd = t["command"].as_str().unwrap();
        assert!(
            cmd.starts_with("zam hook ") && cmd.ends_with(" --agent kimi"),
            "{cmd}"
        );
        let timeout = t["timeout"].as_integer().unwrap();
        assert!((1..=600).contains(&timeout), "{t:?}");
        events.push((t["event"].as_str().unwrap().into(), cmd.into()));
    }
    let ev = |e: &str| {
        events
            .iter()
            .find(|(x, _)| x == e)
            .map(|(_, c)| c.as_str())
            .unwrap_or_else(|| panic!("нет {e}: {text}"))
    };
    assert_eq!(ev("SessionStart"), "zam hook session-start --agent kimi");
    assert_eq!(ev("UserPromptSubmit"), "zam hook prompt --agent kimi");
    // сроки — как у Claude Code: M8.4 §3 (запрос — 330 с, M8.9 T11) и M8.9 T10
    for h in hooks {
        let want = match h["event"].as_str().unwrap() {
            "UserPromptSubmit" => 330,
            "SessionStart" | "Stop" | "PreCompact" | "PostCompact" | "SessionEnd" => 60,
            _ => 30,
        };
        assert_eq!(h["timeout"].as_integer(), Some(want), "{h:?}");
    }
    assert_eq!(ev("PreToolUse"), "zam hook pre-tool --agent kimi");
    assert_eq!(ev("PostToolUse"), "zam hook post-tool --agent kimi");
    assert_eq!(ev("PostToolUseFailure"), "zam hook post-tool --agent kimi");
    assert_eq!(ev("SubagentStart"), "zam hook subagent-start --agent kimi");
    assert_eq!(ev("SubagentStop"), "zam hook subagent-stop --agent kimi");
    for e in ["Stop", "PreCompact", "PostCompact", "SessionEnd"] {
        assert_eq!(ev(e), "zam hook checkpoint --agent kimi", "{e}");
    }
    assert_eq!(hooks.len(), 11, "{text}");
    let matcher = |e: &str| {
        hooks
            .iter()
            .find(|h| h["event"].as_str() == Some(e))
            .and_then(|h| h.get("matcher"))
            .and_then(|m| m.as_str())
    };
    assert_eq!(
        matcher("PreToolUse"),
        Some("^(Write|Edit|Bash|Read|Grep|Glob|Agent|Task)$")
    );
    // M8.7 §4.2: и правка задачи и заметки через MCP
    assert_eq!(
        matcher("PostToolUse"),
        Some(
            "^(Read|Write|Edit|Bash|mcp__zeroaimemory__memory_log|\
             mcp__zeroaimemory__memory_update_entry|mcp__zeroaimemory__memory_write|Agent|Task)$"
        )
    );
    assert_eq!(matcher("PostToolUseFailure"), Some("^Bash$"));
    assert_eq!(matcher("SessionStart"), None);
    let off = setup(&a, &a.token, "agent=kimi&hooks=false&mcp=false").await;
    assert!(
        off.get("kimi_config").is_none() && off.get("kimi_mcp_json").is_none(),
        "{off}"
    );
    assert!(
        off["init_cmd"]["linux"]
            .as_str()
            .unwrap()
            .ends_with("--agent kimi --no-hooks --no-mcp --yes"),
        "{off}"
    );
    // «Подключить локально» — как у AGENTS.md: блок без адреса, адрес — в домашнем конфиге
    let q = format!("agent=kimi&solution={MIGRATE_GUID}&name=Proj");
    let local = setup(&a, &a.token, &format!("{q}&local=true&migrate=true")).await;
    assert!(!local["block"].as_str().unwrap().contains("ZeroAIMemoryUrl"));
    let c = local["init_cmd"]["linux"].as_str().unwrap();
    assert!(c.ends_with(" --url-to home --exclude-local --yes"), "{c}");
    // задание на перенос — про Kimi: его память, журналы и файлы подключения
    let p = local["migration_prompt"].as_str().unwrap();
    for want in [
        "~/.kimi-code/sessions/",
        "session_index.jsonl",
        ".kimi-code/mcp.json",
        "`AGENTS.md`",
        c,
    ] {
        assert!(p.contains(want), "нет «{want}»: {p}");
    }
    assert!(
        !p.contains("~/.codex/") && !p.contains("~/.claude/projects/"),
        "{p}"
    );
    // признак и шаблоны администратора: у Kimi своего шаблона нет
    let r = a.tok(&a.token, Method::GET, "/api/v1/health", None).await;
    let f = r.json()["features"].clone();
    assert!(
        f.as_array().unwrap().iter().any(|x| x == "agent_kimi"),
        "{f}"
    );
    let r = a
        .adm(Method::GET, "/api/v1/admin/settings", None, None)
        .await;
    let t = r.json()["agent_setup"]["templates"].clone();
    assert!(
        t.get("kimi.ru").is_none() && t.get("codex.ru").is_some(),
        "{t}"
    );
    let (st, body) = admin_settings(
        &a,
        json!({"agent_setup": {"templates": {"kimi.ru": "x {url}"}}}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    let r = a
        .tok_h(
            &a.token,
            Method::GET,
            "/api/v1/agent-setup?agent=gemini",
            None,
            &[HOST],
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.text().contains("kimi"), "{}", r.text());
}
