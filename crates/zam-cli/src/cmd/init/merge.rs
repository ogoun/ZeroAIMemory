//! Слияние файлов проекта для `zam init` (§14.1): блок между маркерами в CLAUDE.md/AGENTS.md,
//! хуки в `.claude/settings.json` / `.codex/hooks.json`, сервер в `.mcp.json`, строки
//! `.zeroaimemory/.gitignore` и `info/exclude`, строка адреса сервера (вырезать из блока,
//! записать в `CLAUDE.local.md` — M6.6 §10.1). Всё чистые функции над текстом: повторный запуск
//! даёт тот же результат (идемпотентность), чужое содержимое не меняется.
use zam_core::agent_hooks::{self, HookAgent, TimeoutNeed};

use super::ojson::{J, Spanned};
use crate::locate::{URL_KEY, md_setting};

const BEGIN: &str = "<!-- zeroaimemory:begin";
const END: &str = "<!-- zeroaimemory:end";
/// Метка порядка байтов UTF-8 в начале файла (Блокнот Windows и др.).
pub const BOM: &str = "\u{feff}";
/// Имя сервера ZeroAIMemory в `.mcp.json`.
pub const MCP_NAME: &str = "zeroaimemory";

/// Вставляет или заменяет блок (`block` — с маркерами и `\n` в конце). Текст вне блока
/// сохраняется байт в байт; у файла с CRLF блок пишется с CRLF. Нет файла — только блок; нет
/// блока — он дописывается в конец через пустую строку. Начало без конца — ошибка.
pub fn upsert_block(existing: Option<&str>, block: &str) -> Result<String, String> {
    // BOM снимается на время правки и возвращается (fix round 1, I-1)
    if let Some(rest) = existing.and_then(|t| t.strip_prefix(BOM)) {
        return Ok(format!("{BOM}{}", upsert_block(Some(rest), block)?));
    }
    let Some(text) = existing.filter(|t| !t.is_empty()) else {
        return Ok(block.to_string());
    };
    let crlf = text.contains("\r\n");
    let block = if crlf {
        block.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        block.to_string()
    };
    let Some((b, end)) = block_span(text)? else {
        let nl = if crlf { "\r\n" } else { "\n" };
        let mut out = text.to_string();
        if !out.ends_with('\n') {
            out.push_str(nl);
        }
        out.push_str(nl);
        out.push_str(&block);
        return Ok(out);
    };
    Ok(format!("{}{block}{}", &text[..b], &text[end..]))
}

/// Байты блока в тексте: от начала строки маркера начала до конца строки маркера конца
/// (с переводом строки). Нет блока — `None`; начало без конца — ошибка.
fn block_span(text: &str) -> Result<Option<(usize, usize)>, String> {
    // начала строк
    let mut starts = vec![0usize];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    starts.retain(|&i| i < text.len());
    let line_at = |i: usize| {
        let end = text[i..].find('\n').map_or(text.len(), |n| i + n + 1);
        (&text[i..end], end)
    };
    let begin = starts
        .iter()
        .copied()
        .find(|&i| line_at(i).0.trim_start().starts_with(BEGIN));
    let Some(b) = begin else {
        return Ok(None);
    };
    let end = starts
        .iter()
        .copied()
        .filter(|&i| i > b)
        .find(|&i| line_at(i).0.trim_start().starts_with(END))
        .map(|i| line_at(i).1)
        .ok_or_else(|| "начало блока ZeroAIMemory без <!-- zeroaimemory:end -->".to_string())?;
    Ok(Some((b, end)))
}

/// Текст без блока ZeroAIMemory (`--block-to local`, перенос блока из `CLAUDE.md`, M7.6 §9.5
/// п. 1): остальной текст — байт в байт, BOM и CRLF сохраняются; пустая строка, через которую
/// [`upsert_block`] дописал блок в конец файла, уходит вместе с ним. Блока нет — `None`, начало
/// без конца — ошибка.
pub fn remove_block(text: &str) -> Result<Option<String>, String> {
    let (bom, body) = match text.strip_prefix(BOM) {
        Some(rest) => (BOM, rest),
        None => ("", text),
    };
    let Some((b, e)) = block_span(body)? else {
        return Ok(None);
    };
    let (mut before, after) = (&body[..b], &body[e..]);
    if after.is_empty() {
        for blank in ["\r\n\r\n", "\n\n"] {
            if before.ends_with(blank) {
                before = &before[..before.len() - blank.len() / 2];
                break;
            }
        }
    }
    Ok(Some(format!("{bom}{before}{after}")))
}

/// Блок ZeroAIMemory в тексте файла (с маркерами; BOM в начале файла пропускается, как у
/// [`upsert_block`]); нет блока — `None`, начало без конца — ошибка.
pub fn find_block(text: &str) -> Result<Option<&str>, String> {
    let text = text.strip_prefix(BOM).unwrap_or(text);
    Ok(block_span(text)?.map(|(b, e)| &text[b..e]))
}

/// Вырезает из блока строки адреса сервера (ключ `ZeroAIMemoryUrl` — по правилу
/// [`md_setting`], как их находит `zam`): блок без них (остальное байт в байт) и непустые
/// значения вырезанных строк (M6.6 §10.1).
pub fn cut_url_lines(block: &str) -> (String, Vec<String>) {
    let mut urls = Vec::new();
    let rest = block
        .split_inclusive('\n')
        .filter(|l| match md_setting(l) {
            Some((URL_KEY, v)) => {
                if !v.is_empty() {
                    urls.push(v.to_string());
                }
                false
            }
            _ => true,
        })
        .collect();
    (rest, urls)
}

/// Значения строк адреса в тексте файла (`CLAUDE.local.md`; BOM в начале пропускается).
pub fn url_values(text: &str) -> Vec<String> {
    cut_url_lines(text.strip_prefix(BOM).unwrap_or(text)).1
}

/// Текст файла без строк адреса; BOM и прочий текст сохраняются байт в байт.
pub fn without_url_lines(text: &str) -> String {
    let (bom, body) = match text.strip_prefix(BOM) {
        Some(rest) => (BOM, rest),
        None => ("", text),
    };
    format!("{bom}{}", cut_url_lines(body).0)
}

/// Текст файла без строк адреса (переход `--url-to local` → `home|block`), как
/// [`without_url_lines`]; кроме строк адреса и пробелов в файле ничего нет — `None` (файл
/// удалить).
pub fn drop_url_lines(text: &str) -> Option<String> {
    let rest = without_url_lines(text);
    (!rest.strip_prefix(BOM).unwrap_or(&rest).trim().is_empty()).then_some(rest)
}

/// Экранирование для шаблона gitignore (`info/exclude`): `\`, `*`, `?`, `[`, `]` в пути
/// каталога иначе читаются как символы шаблона, и строка не совпала бы с путём.
pub fn gitignore_escape(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if matches!(c, '\\' | '*' | '?' | '[' | ']') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Текст `CLAUDE.local.md` со строкой `ZeroAIMemoryUrl=<url>`: прежние строки адреса (все — у
/// `zam` побеждает последняя) заменяются ею, нет ни одной — она дописывается в конец. Прочий
/// текст, BOM и CRLF файла сохраняются (M6.6 §10.1).
pub fn set_url_line(existing: Option<&str>, url: &str) -> String {
    let text = existing.unwrap_or("");
    let (bom, body) = match text.strip_prefix(BOM) {
        Some(rest) => (BOM, rest),
        None => ("", text),
    };
    let line = format!("{URL_KEY}={url}");
    let mut found = false;
    let mut out: String = body
        .split_inclusive('\n')
        .map(|l| match md_setting(l) {
            Some((URL_KEY, _)) => {
                found = true;
                let eol = &l[l.trim_end_matches(['\r', '\n']).len()..];
                format!("{line}{eol}")
            }
            _ => l.to_string(),
        })
        .collect();
    if !found {
        let nl = if body.contains("\r\n") { "\r\n" } else { "\n" };
        if !out.is_empty() && !out.ends_with('\n') {
            out.push_str(nl);
        }
        out.push_str(&line);
        out.push_str(nl);
    }
    format!("{bom}{out}")
}

/// Вид нашего обработчика: exec form `command` — `zam` и `args[0] == "hook"` (Claude Code) или
/// строка `zam hook …` (Codex; `zam.exe`, путь к `zam`, в кавычках — тоже) —
/// `zam_core::agent_hooks::handler_hook_kind`, одно распознавание со сверкой сроков и
/// автоподъёмом (M8.9, волна правок стыков, W7.8). Без вида — пустая строка; чужой — `None`.
fn hook_kind(handler: &J) -> Option<&str> {
    let cmd = handler.get("command").and_then(J::as_str)?;
    let args: Vec<&str> = match handler.get("args") {
        Some(J::Arr(a)) => a.iter().filter_map(J::as_str).collect(),
        _ => Vec::new(),
    };
    agent_hooks::handler_hook_kind(cmd, &args)
}

/// Обработчик хука — наш ([`hook_kind`]): exec form `zam` с `args[0] == "hook"` или строка `zam
/// hook …`.
pub fn is_ours(handler: &J) -> bool {
    hook_kind(handler).is_some()
}

/// Команда нашего обработчика (`zam hook <вид> …`): `args[1]` exec form или третье слово строки
/// команды; чужой обработчик или команда без вида — `None`.
pub fn our_kind(handler: &J) -> Option<&str> {
    hook_kind(handler).filter(|k| !k.is_empty())
}

/// Срок обработчика, с: положительное конечное число `timeout`; иначе `None`.
fn timeout_secs(handler: &J) -> Option<f64> {
    match handler.get("timeout") {
        Some(J::Num(n)) => n.as_f64().filter(|s| s.is_finite() && *s > 0.0),
        _ => None,
    }
}

/// Срок обработчика, мс ([`timeout_secs`]); нет или не число — `None` (как у сверки сроков
/// `hook::agent_timeout`: такая запись — по умолчанию агента).
fn timeout_ms(handler: &J) -> Option<u64> {
    timeout_secs(handler).map(|s| (s * 1000.0).round() as u64)
}

/// Наши обработчики настроек `root` и их действующий срок: `(событие, команда, срок, с)`. Запись
/// без `timeout` (или с негодным) — умолчание агента `agent` для события
/// (`HookAgent::entry_timeout`; M8.9, волна правок стыков, M4): иначе `zam init` опустил бы явным
/// «полом» запись, у которой умолчание агента больше (Claude Code `PreToolUse` без срока — 600 с,
/// а не 30). Умолчание неизвестно (событие вне таблицы умолчаний) — запись не учитывается.
fn our_timeouts(root: &J, agent: HookAgent) -> Vec<(String, String, J)> {
    let mut out = Vec::new();
    let Some(J::Obj(events)) = root.get("hooks") else {
        return out;
    };
    for (event, groups) in events {
        let J::Arr(groups) = groups else { continue };
        for g in groups {
            let Some(J::Arr(hs)) = g.get("hooks") else {
                continue;
            };
            for h in hs {
                let Some(kind) = our_kind(h) else { continue };
                let t = match (timeout_secs(h), h.get("timeout")) {
                    (Some(_), Some(t)) => Some(t.clone()),
                    _ => Some(agent.entry_timeout(event, None))
                        .filter(|e| e.known)
                        .and_then(|e| secs_num(e.ms)),
                };
                if let Some(t) = t {
                    out.push((event.clone(), kind.to_string(), t));
                }
            }
        }
    }
    out
}

/// Срок `ms` как число секунд JSON: целое — без дробной части (`600`), иначе дробное (`1.5`).
fn secs_num(ms: u64) -> Option<J> {
    if ms.is_multiple_of(1000) {
        Some(J::Num((ms / 1000).into()))
    } else {
        serde_json::Number::from_f64(ms as f64 / 1000.0).map(J::Num)
    }
}

/// Пол сроков наших хуков (M8.7, `zam init`): фрагмент сервера `ours`, у каждого нашего
/// обработчика которого (событие, команда `zam hook <вид>`) срок поднят до большего из срока
/// таблицы клиента ([`HookAgent::timeout_s`]) и срока нашего обработчика того же события и
/// команды в настройках `root` до слияния. Только вверх: больший срок фрагмента (новый сервер)
/// и больший срок пользователя в файле сохраняются **[решение исполнителя M8.7]**; чужие
/// обработчики и пары вне таблицы без прежнего срока — как во фрагменте. Повод: клиент новее
/// сервера со старым сервером писал агенту прежний короткий срок, и хук упирался в него.
///
/// Исключение — предел самого агента ([`HookAgent::max_timeout_s`]): `SessionEnd` у Codex
/// больше 3 с агент не выдерживает, и срок там опускается до предела, даже прежний 10 (M8.9
/// T10).
pub fn floor_timeouts(ours: &J, root: &J, agent: HookAgent) -> J {
    let kept = our_timeouts(root, agent);
    let mut out = ours.clone();
    for_ours(&mut out, |event, kind, h| {
        let user = kept
            .iter()
            .filter(|(e, k, _)| e == event && k == kind)
            .map(|(_, _, t)| t.clone());
        let floor = table_floor(agent, event, kind)
            .into_iter()
            .chain(user)
            .max_by(|a, b| num(a).total_cmp(&num(b)));
        if let Some(f) = floor {
            lift(h, agent, event, f);
        }
        // предел агента — единственный случай «вниз»
        let ms = agent.entry_timeout(event, timeout_ms(h)).ms;
        if let Some(TimeoutNeed::Lower(max)) = agent.timeout_need(event, kind, ms) {
            h.set("timeout", J::Num(max.into()));
        }
    });
    out
}

/// Срок нашей записи, поднятый автоподъёмом ([`raise_timeouts`], `kimi::raise_timeouts`):
/// событие, команда, срок до и после, с; `had` — у записи было поле `timeout` (иначе `from` —
/// умолчание агента).
#[derive(Debug, Clone, PartialEq)]
pub struct Raised {
    pub event: String,
    pub kind: String,
    pub from: f64,
    pub to: f64,
    pub had: bool,
}

impl Raised {
    /// Поднятый срок записи `kind` на событии `event` агента `agent`: явный `explicit_ms` или
    /// умолчание агента → `to`, с.
    pub fn new(
        agent: HookAgent,
        event: &str,
        kind: &str,
        explicit_ms: Option<u64>,
        to: u32,
    ) -> Raised {
        Raised {
            event: event.to_string(),
            kind: kind.to_string(),
            from: agent.entry_timeout(event, explicit_ms).ms as f64 / 1000.0,
            to: f64::from(to),
            had: explicit_ms.is_some(),
        }
    }
}

/// Автоподъём сроков (M8.9 T12, хук `session-start`; решение владельца i:01M91HMA2AEP9BN6EWT4EYEBCA)
/// в тексте настроек `old` (`.claude/settings.json`, `.codex/hooks.json`; с BOM или без): у
/// каждого нашего обработчика срок ниже «пола» таблицы клиента поднимается до «пола» —
/// правило `HookAgent::raise_to` (общее со строкой старых сроков и `zam init`): без фрагмента
/// сервера (старый сервер отдал бы старые сроки) и только вверх. Срок выше «пола» (в том числе
/// выше предела агента — Codex `SessionEnd` больше 3 с) остаётся, его опускает только `zam init`.
/// Обработчик без `timeout` — по умолчанию агента для события: ниже «пола» (Claude Code
/// `UserPromptSubmit` — 30 с) — `timeout` дописывается, не ниже (600 с) — не трогается.
///
/// Правка точечная (M8.9 T12, раунд правок 1, m2): меняется только число срока, отсутствующий
/// `timeout` вставляется последним членом объекта обработчика с разделителями его соседей; всё
/// прочее — байт в байт (встроенные массивы, `\uXXXX`, отступы, BOM, CRLF). Итог — новый текст и
/// поднятые сроки; поднимать нечего — `None`. Некорректный JSON — ошибка.
pub fn raise_timeouts(
    old: &str,
    agent: HookAgent,
) -> Result<Option<(String, Vec<Raised>)>, String> {
    let (bom, body) = match old.strip_prefix(BOM) {
        Some(rest) => (BOM, rest),
        None => ("", old),
    };
    let root = Spanned::parse(body).map_err(|e| format!("некорректный JSON ({e})"))?;
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut raised = Vec::new();
    let Some(events) = root.get("hooks") else {
        return Ok(None);
    };
    for ev in events.entries() {
        let event = ev.key.as_str();
        let handlers = ev
            .value
            .items()
            .iter()
            .filter_map(|g| g.get("hooks"))
            .flat_map(Spanned::items);
        for h in handlers {
            let Some(last) = h.members().last() else {
                continue;
            };
            let j = J::parse(&body[h.start..h.end])?;
            let Some(kind) = our_kind(&j) else { continue };
            let explicit = timeout_ms(&j);
            let Some(to) = agent.raise_to(event, kind, explicit) else {
                continue;
            };
            match h.members().iter().rev().find(|m| m.key == "timeout") {
                Some(m) => edits.push((m.value.start, m.value.end, to.to_string())),
                None => {
                    // разделитель — как между двумя последними членами; член один — запятая и
                    // пробелы после `{`
                    let ms = h.members();
                    let sep = match ms.len() {
                        1 => format!(",{}", &body[h.start + 1..last.key_start]),
                        n => body[ms[n - 2].value.end..last.key_start].to_string(),
                    };
                    let colon = &body[last.key_end..last.value.start];
                    let at = last.value.end;
                    edits.push((at, at, format!("{sep}\"timeout\"{colon}{to}")));
                }
            }
            raised.push(Raised::new(agent, event, kind, explicit, to));
        }
    }
    if raised.is_empty() {
        return Ok(None);
    }
    let mut text = body.to_string();
    edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    for (from, to, s) in edits {
        text.replace_range(from..to, &s);
    }
    Ok(Some((format!("{bom}{text}"), raised)))
}

/// Каждый наш обработчик (`zam hook <вид>`, [`our_kind`]) в `hooks` настроек `root`: событие,
/// вид и сам обработчик.
fn for_ours(root: &mut J, mut f: impl FnMut(&str, &str, &mut J)) {
    let Some(J::Obj(events)) = root.get_mut("hooks") else {
        return;
    };
    for (event, groups) in events.iter_mut() {
        let J::Arr(groups) = groups else { continue };
        for g in groups.iter_mut() {
            let Some(J::Arr(hs)) = g.get_mut("hooks") else {
                continue;
            };
            for h in hs.iter_mut() {
                if let Some(kind) = our_kind(h).map(str::to_string) {
                    f(event, &kind, h);
                }
            }
        }
    }
}

/// «Пол» срока нашего обработчика события `event` с командой `kind` — срок таблицы клиента
/// ([`HookAgent::timeout_s`]); пара вне таблицы — `None`.
fn table_floor(agent: HookAgent, event: &str, kind: &str) -> Option<J> {
    agent.timeout_s(event, kind).map(|t| J::Num(t.into()))
}

/// Только вверх (M8.7, `zam init`): срок обработчика `h` события `event` — явный `timeout` или
/// умолчание агента (`HookAgent::entry_timeout`, M8.9 T12) — ниже `floor`: ставится `floor`.
/// Срока нет и умолчание агента неизвестно — тоже `floor`; известное умолчание не ниже `floor`
/// (Claude Code — 600 с) не опускается явным сроком.
fn lift(h: &mut J, agent: HookAgent, event: &str, floor: J) {
    let t = agent.entry_timeout(event, timeout_ms(h));
    if !t.known || num(&floor) * 1000.0 > t.ms as f64 {
        h.set("timeout", floor);
    }
}

/// Число JSON как `f64` (не число — 0).
fn num(v: &J) -> f64 {
    match v {
        J::Num(n) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Сливает хуки `ours` (`{"hooks": {событие: [группы]}}`) в настройки агента `root`: наши
/// прежние обработчики удаляются (группа без оставшихся обработчиков — тоже, событие без
/// групп — тоже), новые группы дописываются в конец массива события. Чужие ключи, события,
/// группы и обработчики остаются на своих местах.
pub fn merge_hooks(root: &mut J, ours: &J) -> Result<(), String> {
    if !matches!(root, J::Obj(_)) {
        return Err("верхний уровень — не объект JSON".into());
    }
    let hooks = root.entry_obj("hooks").expect("объект");
    let J::Obj(events) = hooks else {
        return Err("поле hooks — не объект".into());
    };
    let mut touched: Vec<String> = Vec::new();
    for (event, groups) in events.iter_mut() {
        let J::Arr(groups) = groups else { continue };
        let before = groups.len();
        let mut removed = false;
        groups.retain_mut(|g| {
            let Some(J::Arr(hs)) = g.get_mut("hooks") else {
                return true;
            };
            let n = hs.len();
            hs.retain(|h| !is_ours(h));
            if hs.len() == n {
                return true;
            }
            removed = true;
            !hs.is_empty()
        });
        if removed || groups.len() != before {
            touched.push(event.clone());
        }
    }
    let J::Obj(new) = ours.get("hooks").ok_or("во фрагменте хуков нет hooks")?
    else {
        return Err("фрагмент хуков: hooks — не объект".into());
    };
    for (event, add) in new {
        let J::Arr(add) = add else { continue };
        match events.iter_mut().find(|(k, _)| k == event) {
            Some((_, J::Arr(groups))) => groups.extend(add.iter().cloned()),
            Some(_) => return Err(format!("hooks.{event} — не массив")),
            None => events.push((event.clone(), J::Arr(add.clone()))),
        }
    }
    events.retain(|(k, v)| !(touched.contains(k) && matches!(v, J::Arr(a) if a.is_empty())));
    Ok(())
}

/// Ставит сервер ZeroAIMemory из фрагмента `.mcp.json` в `root` (замена на месте или
/// добавление в конец `mcpServers`); другие серверы и ключи не трогаются.
pub fn merge_mcp(root: &mut J, fragment: &J) -> Result<(), String> {
    if !matches!(root, J::Obj(_)) {
        return Err("верхний уровень — не объект JSON".into());
    }
    let server = fragment
        .get("mcpServers")
        .and_then(|s| s.get(MCP_NAME))
        .ok_or("во фрагменте .mcp.json нет mcpServers.zeroaimemory")?
        .clone();
    let servers = root.entry_obj("mcpServers").expect("объект");
    if !matches!(servers, J::Obj(_)) {
        return Err("поле mcpServers — не объект".into());
    }
    servers.set(MCP_NAME, server);
    Ok(())
}

/// `.zeroaimemory/.gitignore`: дописывает недостающие `cache/`, `logs/` и реестр переноса
/// встроенной памяти агентов `agent-memory.json` (M8.7 §7.2: хэши файлов из домашнего каталога
/// этой машины — личное, как кэш **[решение исполнителя M8.7]**).
pub fn gitignore(existing: Option<&str>) -> String {
    append_lines(existing, &["cache/", "logs/", "agent-memory.json"])
}

/// Ошибка слияния файла настроек: текст не разбирается (файл не трогается) или правка не
/// применима к его содержимому.
#[derive(Debug, PartialEq)]
pub enum MergeError {
    Parse(String),
    Apply(String),
}

/// Новый текст JSON-файла настроек после правки `f` (порядок и прочие ключи — на месте, отступ
/// уровня — как в файле, [`json_indent`]): пустой файл или его нет — объект; BOM сохраняется при
/// `keep_bom`, CRLF — всегда (fix round 1, I-1). Общий для хуков `zam init`, выключения
/// встроенной памяти агентов (M8.7) и автоподъёма сроков хуков на старте сессии (M8.9 T12).
pub fn json_text(
    old: Option<&str>,
    keep_bom: bool,
    f: impl FnOnce(&mut J) -> Result<(), String>,
) -> Result<String, MergeError> {
    let (bom, body) = match old {
        Some(t) => match t.strip_prefix(BOM) {
            Some(rest) => (BOM, rest),
            None => ("", t),
        },
        None => ("", ""),
    };
    let mut j = if body.trim().is_empty() {
        J::Obj(Vec::new())
    } else {
        J::parse(body).map_err(MergeError::Parse)?
    };
    f(&mut j).map_err(MergeError::Apply)?;
    let mut text = j.pretty_with(json_indent(body).as_bytes());
    if body.contains("\r\n") {
        text = text.replace('\n', "\r\n");
    }
    Ok(format!("{}{text}", if keep_bom { bom } else { "" }))
}

/// Отступ уровня JSON-текста `body`: пробельный префикс первой строки с отступом (только пробелы,
/// до 8, или одна табуляция — так пишут редакторы и `JSON.stringify`); иначе (файла нет, текст в
/// одну строку, смешанный отступ) — 2 пробела, как пишет `zam init`.
pub fn json_indent(body: &str) -> &str {
    let lead = body
        .lines()
        .skip(1)
        .find(|l| !l.trim().is_empty())
        .map(|l| &l[..l.len() - l.trim_start().len()])
        .unwrap_or("");
    let spaces = !lead.is_empty() && lead.len() <= 8 && lead.bytes().all(|b| b == b' ');
    if spaces || lead == "\t" { lead } else { "  " }
}

/// BOM, тело и признак CRLF текста TOML-файла.
pub fn toml_split(old: &str) -> (&'static str, &str, bool) {
    let (bom, body) = match old.strip_prefix(BOM) {
        Some(rest) => (BOM, rest),
        None => ("", old),
    };
    (bom, body, body.contains("\r\n"))
}

/// Текст документа TOML с BOM и переводами строк прежнего файла.
pub fn toml_join(bom: &str, doc: &toml_edit::DocumentMut, crlf: bool) -> String {
    let mut text = doc.to_string();
    if crlf {
        text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    format!("{bom}{text}")
}

/// Разбор TOML файла: ошибка — без записи.
pub fn toml_parse(body: &str) -> Result<toml_edit::DocumentMut, String> {
    body.parse().map_err(|e| {
        format!("некорректный TOML ({e}) — исправьте файл, zam init его не перезаписывает")
    })
}

/// Дописывает в конец файла правил git (`.gitignore`, `info/exclude`) недостающие строки
/// `lines` (строка уже есть — без изменений).
pub fn append_lines(existing: Option<&str>, lines: &[&str]) -> String {
    let mut out = existing.unwrap_or("").to_string();
    for &line in lines {
        if !out
            .strip_prefix(BOM)
            .unwrap_or(&out)
            .lines()
            .any(|l| l.trim() == line)
        {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const B2: &str = "<!-- zeroaimemory:begin v2 -->\nновый\n<!-- zeroaimemory:end -->\n";

    #[test]
    fn block_replaced_in_place_text_kept() {
        let old = "# Проект\n\nтекст\n<!-- zeroaimemory:begin v1 -->\nZeroAIMemoryToken=zam_x\n<!-- zeroaimemory:end -->\nхвост\n";
        let out = upsert_block(Some(old), B2).unwrap();
        assert_eq!(out, format!("# Проект\n\nтекст\n{B2}хвост\n"));
        assert_eq!(upsert_block(Some(&out), B2).unwrap(), out);
    }

    /// M7.6 §9.5 п. 1: вырезание блока — обратная операция дописывания: текст, BOM и CRLF
    /// возвращаются байт в байт; блок посередине — только его строки; блока нет — `None`.
    #[test]
    fn block_removed_text_restored() {
        for own in ["a\n", "\u{feff}# П\r\n\r\nтекст\r\n", "a\n\n\nb\n"] {
            let with = upsert_block(Some(own), B2).unwrap();
            assert_eq!(
                remove_block(&with).unwrap().as_deref(),
                Some(own),
                "{own:?}"
            );
        }
        let mid = format!("x\n{B2}y\n");
        assert_eq!(remove_block(&mid).unwrap().as_deref(), Some("x\ny\n"));
        assert_eq!(remove_block(B2).unwrap().as_deref(), Some(""));
        assert_eq!(remove_block("нет блока\n").unwrap(), None);
        assert!(remove_block("<!-- zeroaimemory:begin v1 -->\nбез конца\n").is_err());
    }

    #[test]
    fn block_appended_or_created() {
        assert_eq!(upsert_block(None, B2).unwrap(), B2);
        assert_eq!(upsert_block(Some(""), B2).unwrap(), B2);
        assert_eq!(upsert_block(Some("a"), B2).unwrap(), format!("a\n\n{B2}"));
        let out = upsert_block(Some("a\n"), B2).unwrap();
        assert_eq!(out, format!("a\n\n{B2}"));
        assert_eq!(upsert_block(Some(&out), B2).unwrap(), out);
    }

    #[test]
    fn block_with_bom_first_line() {
        let old = "\u{feff}<!-- zeroaimemory:begin v1 -->\nZeroAIMemoryToken=zam_x\n<!-- zeroaimemory:end -->\nхвост\n";
        let out = upsert_block(Some(old), B2).unwrap();
        assert_eq!(out, format!("\u{feff}{B2}хвост\n"));
        assert_eq!(upsert_block(Some(&out), B2).unwrap(), out);
        let out = upsert_block(Some("\u{feff}текст\n"), B2).unwrap();
        assert_eq!(out, format!("\u{feff}текст\n\n{B2}"));
        assert_eq!(
            upsert_block(Some("\u{feff}"), B2).unwrap(),
            format!("\u{feff}{B2}")
        );
        assert_eq!(
            gitignore(Some("\u{feff}cache/\n")),
            "\u{feff}cache/\nlogs/\nagent-memory.json\n"
        );
    }

    #[test]
    fn block_crlf_and_eof_without_newline() {
        let old = "a\r\n<!-- zeroaimemory:begin v1 -->\r\nx\r\n<!-- zeroaimemory:end -->";
        let out = upsert_block(Some(old), B2).unwrap();
        assert_eq!(
            out,
            "a\r\n<!-- zeroaimemory:begin v2 -->\r\nновый\r\n<!-- zeroaimemory:end -->\r\n"
        );
        assert!(upsert_block(Some("<!-- zeroaimemory:begin v1 -->\nx\n"), B2).is_err());
    }

    fn ours() -> J {
        J::parse(r#"{"hooks": {
            "Stop": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "checkpoint"], "timeout": 2}]}],
            "PreToolUse": [{"matcher": "Write|Edit|Bash", "hooks": [{"type": "command", "command": "zam", "args": ["hook", "pre-tool"], "timeout": 1}]}]
        }}"#)
        .unwrap()
    }

    #[test]
    fn hooks_merge_keeps_foreign_and_is_idempotent() {
        let mut root = J::parse(r#"{"permissions": {"allow": ["Bash(ls)"]},
            "hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "lint"}]},
                                     {"matcher": "Edit", "hooks": [{"type": "command", "command": "zam", "args": ["hook", "pre-tool"]},
                                                                   {"type": "command", "command": "fmt"}]}],
                      "Stop": [{"hooks": [{"type": "command", "command": "zam hook checkpoint"}]}]},
            "model": "x"}"#)
        .unwrap();
        merge_hooks(&mut root, &ours()).unwrap();
        let once = root.pretty();
        merge_hooks(&mut root, &ours()).unwrap();
        assert_eq!(root.pretty(), once);
        let v: serde_json::Value = serde_json::from_str(&once).unwrap();
        let pre = v["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 3, "{once}");
        assert_eq!(pre[0]["hooks"][0]["command"], "lint");
        assert_eq!(
            pre[1]["hooks"].as_array().unwrap().len(),
            1,
            "чужой fmt остался"
        );
        assert_eq!(pre[1]["hooks"][0]["command"], "fmt");
        assert_eq!(pre[2]["hooks"][0]["args"][1], "pre-tool");
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 1, "{once}");
        // порядок ключей верхнего уровня сохранён
        let keys: Vec<&str> = once
            .lines()
            .filter(|l| l.starts_with("  \""))
            .map(|l| l.trim().split('"').nth(1).unwrap())
            .collect();
        assert_eq!(keys, ["permissions", "hooks", "model"]);
    }

    /// Фрагмент «старого сервера» (0.0.27: сетевые хуки — 2 с, без сети — 1 с) в виде `agent`.
    fn old_fragment(agent: HookAgent) -> J {
        let handler = |kind: &str, t: u32| match agent {
            HookAgent::Codex => {
                format!(
                    r#"{{"type": "command", "command": "zam hook {kind} --agent codex", "timeout": {t}}}"#
                )
            }
            _ => format!(
                r#"{{"type": "command", "command": "zam", "args": ["hook", "{kind}"], "timeout": {t}}}"#
            ),
        };
        let events: Vec<String> = agent
            .hooks()
            .iter()
            .map(|h| format!(r#""{}": [{{"hooks": [{}]}}]"#, h.event, handler(h.kind, 2)))
            .collect();
        J::parse(&format!(r#"{{"hooks": {{{}}}}}"#, events.join(", "))).unwrap()
    }

    /// Сроки наших обработчиков агента `agent`: событие → срок.
    fn timeouts(root: &J, agent: HookAgent) -> Vec<(String, f64)> {
        our_timeouts(root, agent)
            .into_iter()
            .map(|(e, _, t)| match t {
                J::Num(n) => (e, n.as_f64().unwrap()),
                _ => unreachable!(),
            })
            .collect()
    }

    /// Фрагмент старого сервера (2 с) после пола — сроки таблицы клиента у Claude Code и Codex (у
    /// Codex `PostToolUse` — 30 с: принимает и ошибку; `SessionEnd` — 3 с, предел агента); больший
    /// срок фрагмента (новый сервер) не трогается; повтор с тем же файлом — те же сроки.
    #[test]
    fn floor_raises_old_server_fragment_to_table() {
        for agent in [HookAgent::Claude, HookAgent::Codex] {
            let mut root = J::Obj(Vec::new());
            let f = floor_timeouts(&old_fragment(agent), &root, agent);
            merge_hooks(&mut root, &f).unwrap();
            let got = timeouts(&root, agent);
            assert_eq!(
                got.len(),
                agent.hooks().len(),
                "{agent:?}: {}",
                root.pretty()
            );
            for h in agent.hooks() {
                let t = got.iter().find(|(e, _)| e == h.event).unwrap().1;
                assert_eq!(t, f64::from(h.timeout_s), "{agent:?} {}", h.event);
            }
            if agent == HookAgent::Codex {
                assert!(got.contains(&("PostToolUse".to_string(), 30.0)), "{got:?}");
                assert!(got.contains(&("SessionEnd".to_string(), 3.0)), "{got:?}");
            }
            // повтор: пол по уже поднятому файлу ничего не меняет
            let once = root.pretty();
            let f = floor_timeouts(&old_fragment(agent), &root, agent);
            merge_hooks(&mut root, &f).unwrap();
            assert_eq!(root.pretty(), once);
        }
        // новый сервер со сроком больше таблицы — его срок
        let newer = J::parse(
            r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "session-start"], "timeout": 90}]}]}}"#,
        )
        .unwrap();
        let f = floor_timeouts(&newer, &J::Obj(Vec::new()), HookAgent::Claude);
        assert_eq!(f, newer);
    }

    /// M8.9 T10 (§8): прежние записи после `zam init` — Claude Code `pre-tool` 1 → 30,
    /// `session-start` 15 → 60, Codex `SessionEnd` 10 → 3 (предел агента — единственный случай
    /// «вниз»); запись выше пола не трогается.
    #[test]
    fn floor_t10_values() {
        let claude = J::parse(
            r#"{"hooks": {
                "PreToolUse": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "pre-tool"], "timeout": 1}]}],
                "SessionStart": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "session-start"], "timeout": 15}]}],
                "Stop": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "checkpoint"], "timeout": 90}]}]
            }}"#,
        )
        .unwrap();
        let f = floor_timeouts(&claude, &claude, HookAgent::Claude);
        let mut merged = claude.clone();
        merge_hooks(&mut merged, &f).unwrap();
        let got = timeouts(&merged, HookAgent::Claude);
        for (ev, t) in [("PreToolUse", 30.0), ("SessionStart", 60.0), ("Stop", 90.0)] {
            assert!(got.contains(&(ev.to_string(), t)), "{ev}: {got:?}");
        }
        let codex = J::parse(
            r#"{"hooks": {
                "SessionEnd": [{"hooks": [{"type": "command", "command": "zam hook checkpoint --agent codex", "timeout": 10}]}],
                "Stop": [{"hooks": [{"type": "command", "command": "zam hook checkpoint --agent codex", "timeout": 10}]}]
            }}"#,
        )
        .unwrap();
        let f = floor_timeouts(&codex, &codex, HookAgent::Codex);
        let mut merged = codex.clone();
        merge_hooks(&mut merged, &f).unwrap();
        let got = timeouts(&merged, HookAgent::Codex);
        assert!(got.contains(&("SessionEnd".to_string(), 3.0)), "{got:?}");
        assert!(got.contains(&("Stop".to_string(), 60.0)), "{got:?}");
    }

    /// M8.9, волна правок стыков, M4: прежняя наша запись без `timeout` действует по умолчанию
    /// агента — `zam init` не опускает её явным «полом»: Claude Code `PreToolUse` без срока (600 с)
    /// после фрагмента со сроком 2 — 600, а не 30; `UserPromptSubmit` без срока (30 с) — «пол»
    /// 330; `SessionEnd` без срока (1,5 с) — «пол» 60; Codex `SessionEnd` без срока (1 с) — 3.
    #[test]
    fn floor_counts_default_of_entry_without_timeout() {
        let claude = J::parse(
            r#"{"hooks": {
                "PreToolUse": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "pre-tool"]}]}],
                "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "prompt"]}]}],
                "SessionEnd": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "checkpoint"]}]}]
            }}"#,
        )
        .unwrap();
        assert!(
            timeouts(&claude, HookAgent::Claude).contains(&("SessionEnd".to_string(), 1.5)),
            "дробное умолчание — дробным числом"
        );
        let mut merged = claude.clone();
        let f = floor_timeouts(&old_fragment(HookAgent::Claude), &claude, HookAgent::Claude);
        merge_hooks(&mut merged, &f).unwrap();
        let got = timeouts(&merged, HookAgent::Claude);
        for (ev, t) in [
            ("PreToolUse", 600.0),
            ("UserPromptSubmit", 330.0),
            ("SessionEnd", 60.0),
        ] {
            assert!(got.contains(&(ev.to_string(), t)), "{ev}: {got:?}");
        }
        let codex = J::parse(
            r#"{"hooks": {"SessionEnd": [{"hooks": [{"type": "command", "command": "zam hook checkpoint --agent codex"}]}]}}"#,
        )
        .unwrap();
        let mut merged = codex.clone();
        let f = floor_timeouts(&old_fragment(HookAgent::Codex), &codex, HookAgent::Codex);
        merge_hooks(&mut merged, &f).unwrap();
        let got = timeouts(&merged, HookAgent::Codex);
        assert!(got.contains(&("SessionEnd".to_string(), 3.0)), "{got:?}");
    }

    /// Больший срок пользователя у нашего хука того же события сохраняется (и дробный — как
    /// записан); меньший — поднимается до таблицы; чужие обработчики (и во фрагменте) не меняются;
    /// пара вне таблицы и без прежнего срока — как во фрагменте; без `timeout` — срок таблицы.
    #[test]
    fn floor_keeps_greater_user_timeout_and_foreign() {
        let root = J::parse(
            r#"{"hooks": {
                "SessionStart": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "session-start"], "timeout": 75.5}]}],
                "Stop": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "checkpoint"], "timeout": 3}]}],
                "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "my-guard", "timeout": 300}]}]
            }}"#,
        )
        .unwrap();
        let frag = J::parse(
            r#"{"hooks": {
                "SessionStart": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "session-start"], "timeout": 2}]}],
                "Stop": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "checkpoint"], "timeout": 2}]}],
                "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "prompt"]},
                                                {"type": "command", "command": "lint", "timeout": 1}]}],
                "Notification": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "notify"], "timeout": 2}]}]
            }}"#,
        )
        .unwrap();
        let mut merged = root.clone();
        let f = floor_timeouts(&frag, &root, HookAgent::Claude);
        merge_hooks(&mut merged, &f).unwrap();
        let v: serde_json::Value = serde_json::from_str(&merged.pretty()).unwrap();
        let ours = |ev: &str| {
            v["hooks"][ev]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|g| g["hooks"].as_array().unwrap().clone())
                .find(|h| h["command"] == "zam")
                .unwrap()
        };
        assert_eq!(ours("SessionStart")["timeout"], 75.5, "{v}");
        assert_eq!(ours("Stop")["timeout"], 60, "{v}");
        assert_eq!(ours("UserPromptSubmit")["timeout"], 330, "{v}");
        assert_eq!(ours("Notification")["timeout"], 2, "{v}");
        // чужие: в файле и во фрагменте — как были
        let prompt = v["hooks"]["UserPromptSubmit"].as_array().unwrap();
        assert_eq!(prompt[0]["hooks"][0]["command"], "my-guard");
        assert_eq!(prompt[0]["hooks"][0]["timeout"], 300);
        let lint = prompt
            .iter()
            .flat_map(|g| g["hooks"].as_array().unwrap().clone())
            .find(|h| h["command"] == "lint")
            .unwrap();
        assert_eq!(lint["timeout"], 1, "{v}");
    }

    /// M8.9 T12: автоподъём — только наши обработчики со сроком ниже «пола» таблицы, только вверх
    /// (выше «пола» и выше предела агента — как есть); без `timeout` — по умолчанию агента
    /// (раунд правок 1, I3): Claude `UserPromptSubmit` (30 с) — `timeout` дописан, `PreCompact`
    /// (600 с) — не тронут; чужие — как есть; повтор ничего не поднимает. Правка точечная (m2):
    /// кроме чисел срока и дописанного члена — байт в байт (встроенный массив, `\u` в строке,
    /// отступ 4 пробела, CRLF, BOM).
    #[test]
    fn raise_timeouts_up_only() {
        let old = "\u{feff}{\"model\": \"x\\u00e9\", \"list\": [1,2,  3],\r\n    \"hooks\": {\r\n\
            \x20       \"SessionStart\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"zam\", \"args\": [\"hook\", \"session-start\"], \"timeout\": 15}]}],\r\n\
            \x20       \"Stop\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"zam\", \"args\": [\"hook\", \"checkpoint\"], \"timeout\": 75.5}]}],\r\n\
            \x20       \"PreCompact\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"zam\", \"args\": [\"hook\", \"checkpoint\"]}]}],\r\n\
            \x20       \"UserPromptSubmit\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"my-guard\", \"timeout\": 1},\r\n\
            \x20           {\r\n                \"type\": \"command\",\r\n                \"command\": \"zam\",\r\n                \"args\": [\"hook\", \"prompt\"]\r\n            }]}],\r\n\
            \x20       \"Notification\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"zam\", \"args\": [\"hook\", \"notify\"], \"timeout\": 1}]}]\r\n\
            \x20   }\r\n}\r\n";
        let (text, r) = raise_timeouts(old, HookAgent::Claude).unwrap().unwrap();
        let got: Vec<(&str, &str, f64, f64, bool)> = r
            .iter()
            .map(|x| (x.event.as_str(), x.kind.as_str(), x.from, x.to, x.had))
            .collect();
        assert_eq!(
            got,
            [
                ("SessionStart", "session-start", 15.0, 60.0, true),
                ("UserPromptSubmit", "prompt", 30.0, 330.0, false)
            ]
        );
        let want = old
            .replace(
                "\"session-start\"], \"timeout\": 15}",
                "\"session-start\"], \"timeout\": 60}",
            )
            .replace(
                "\"args\": [\"hook\", \"prompt\"]\r\n",
                "\"args\": [\"hook\", \"prompt\"],\r\n                \"timeout\": 330\r\n",
            );
        assert_eq!(text, want);
        assert!(raise_timeouts(&text, HookAgent::Claude).unwrap().is_none());
        // член один — запятая и пробелы после `{`
        let one =
            r#"{"hooks": {"UserPromptSubmit": [{"hooks": [{ "command":"zam hook prompt" }]}]}}"#;
        let (text, _) = raise_timeouts(one, HookAgent::Claude).unwrap().unwrap();
        assert_eq!(
            text,
            one.replace("prompt\" }", "prompt\", \"timeout\":330 }")
        );
        // Codex `SessionEnd`: выше предела агента — не опускается, ниже — до 3 с; без срока
        // (умолчание 1 с) — до 3 с
        let codex = |t: &str| {
            format!(
                r#"{{"hooks": {{"SessionEnd": [{{"hooks": [{{"type": "command", "command": "zam hook checkpoint --agent codex"{t}}}]}}]}}}}"#
            )
        };
        assert!(
            raise_timeouts(&codex(", \"timeout\": 10"), HookAgent::Codex)
                .unwrap()
                .is_none()
        );
        let (_, r) = raise_timeouts(&codex(", \"timeout\": 2"), HookAgent::Codex)
            .unwrap()
            .unwrap();
        assert_eq!((r[0].from, r[0].to), (2.0, 3.0));
        let (text, r) = raise_timeouts(&codex(""), HookAgent::Codex)
            .unwrap()
            .unwrap();
        assert_eq!((r[0].from, r[0].to, r[0].had), (1.0, 3.0, false));
        assert!(
            text.ends_with(r#" --agent codex", "timeout": 3}]}]}}"#),
            "{text}"
        );
        // битый JSON — ошибка
        assert!(raise_timeouts("{\"hooks\": ", HookAgent::Claude).is_err());
    }

    /// Отступ уровня JSON-файла сохраняется: 4 пробела и табуляция — как были; файла нет, одна
    /// строка или смешанный отступ — 2 пробела.
    #[test]
    fn json_text_keeps_indent() {
        assert_eq!(json_indent("{\n    \"a\": 1\n}\n"), "    ");
        assert_eq!(json_indent("{\r\n\t\"a\": 1\r\n}\r\n"), "\t");
        assert_eq!(json_indent("{\n\n  \"a\": 1\n}"), "  ");
        assert_eq!(json_indent("{\"a\": 1}"), "  ");
        assert_eq!(json_indent(""), "  ");
        assert_eq!(json_indent("{\n \t\"a\": 1\n}"), "  ");
        let set = |j: &mut J| {
            j.set("b", J::Bool(true));
            Ok(())
        };
        assert_eq!(
            json_text(Some("{\n    \"a\": [1]\n}\n"), true, set).unwrap(),
            "{\n    \"a\": [\n        1\n    ],\n    \"b\": true\n}\n"
        );
        assert_eq!(
            json_text(Some("\u{feff}{\r\n\t\"a\": 1\r\n}"), true, set).unwrap(),
            "\u{feff}{\r\n\t\"a\": 1,\r\n\t\"b\": true\r\n}\r\n"
        );
        assert_eq!(json_text(None, true, set).unwrap(), "{\n  \"b\": true\n}\n");
    }

    #[test]
    fn our_kind_forms() {
        for (s, want) in [
            (
                r#"{"command": "zam", "args": ["hook", "prompt"]}"#,
                Some("prompt"),
            ),
            (r#"{"command": "C:\\bin\\zam.exe", "args": ["hook"]}"#, None),
            (
                r#"{"command": "zam hook pre-tool --agent codex"}"#,
                Some("pre-tool"),
            ),
            (r#"{"command": "zam", "args": ["status", "x"]}"#, None),
            (r#"{"command": "echo zam hook prompt"}"#, None),
        ] {
            assert_eq!(our_kind(&J::parse(s).unwrap()), want, "{s}");
        }
    }

    #[test]
    fn ours_detection() {
        for (s, want) in [
            (r#"{"command": "zam", "args": ["hook", "prompt"]}"#, true),
            (r#"{"command": "C:\\bin\\zam.exe", "args": ["hook"]}"#, true),
            (r#"{"command": "zam hook pre-tool --agent codex"}"#, true),
            (r#"{"command": "/usr/local/bin/zam hook prompt"}"#, true),
            // W7.8: путь в кавычках с пробелами — как у сверки сроков хуком
            (
                r#"{"command": "\"C:\\Program Files\\zam\\zam.exe\" hook prompt"}"#,
                true,
            ),
            (r#"{"command": "zam.exe hook stop"}"#, true),
            (r#"{"command": "zam", "args": ["status"]}"#, false),
            (r#"{"command": "zamboni hook"}"#, false),
            (r#"{"command": "echo zam hook"}"#, false),
        ] {
            assert_eq!(is_ours(&J::parse(s).unwrap()), want, "{s}");
        }
    }

    #[test]
    fn mcp_merge_replaces_only_ours() {
        let frag =
            J::parse(r#"{"mcpServers": {"zeroaimemory": {"type": "http", "url": "u2"}}}"#).unwrap();
        let mut root = J::parse(
            r#"{"mcpServers": {"other": {"command": "x"}, "zeroaimemory": {"url": "u1"}}, "z": 1}"#,
        )
        .unwrap();
        merge_mcp(&mut root, &frag).unwrap();
        assert_eq!(
            serde_json::to_string(&root).unwrap(),
            r#"{"mcpServers":{"other":{"command":"x"},"zeroaimemory":{"type":"http","url":"u2"}},"z":1}"#
        );
        assert!(merge_mcp(&mut J::parse("[]").unwrap(), &frag).is_err());
    }

    #[test]
    fn gitignore_lines() {
        assert_eq!(gitignore(None), "cache/\nlogs/\nagent-memory.json\n");
        assert_eq!(
            gitignore(Some("x")),
            "x\ncache/\nlogs/\nagent-memory.json\n"
        );
        assert_eq!(
            gitignore(Some("logs/\ncache/\n")),
            "logs/\ncache/\nagent-memory.json\n"
        );
        assert_eq!(
            gitignore(Some("logs/\nagent-memory.json\ncache/\n")),
            "logs/\nagent-memory.json\ncache/\n"
        );
        assert_eq!(
            append_lines(Some("# свои\n"), &["/CLAUDE.local.md"]),
            "# свои\n/CLAUDE.local.md\n"
        );
        let once = append_lines(None, &["/CLAUDE.local.md"]);
        assert_eq!(append_lines(Some(&once), &["/CLAUDE.local.md"]), once);
    }

    /// M6.6 §10.1: строки адреса вырезаются из блока (ключ — как у `locate`: `- `, обратные
    /// кавычки, пробелы у `=`), остальное — байт в байт; повтор ничего не меняет.
    #[test]
    fn url_lines_cut_from_block() {
        let b = "<!-- zeroaimemory:begin v8 -->\n## Память\nZeroAIMemoryUrl=http://192.0.2.1:7700\n\
                 - `ZeroAIMemoryUrl = http://192.0.2.2`\nZeroAIMemoryUrlX=y\nZeroAIMemoryUrl=\n\
                 Решение: x.\n<!-- zeroaimemory:end -->\n";
        let (cut, urls) = cut_url_lines(b);
        assert_eq!(
            cut,
            "<!-- zeroaimemory:begin v8 -->\n## Память\nZeroAIMemoryUrlX=y\nРешение: x.\n\
             <!-- zeroaimemory:end -->\n"
        );
        assert_eq!(urls, ["http://192.0.2.1:7700", "http://192.0.2.2"]);
        assert_eq!(cut_url_lines(&cut), (cut.clone(), Vec::new()));
        // блок в тексте файла
        let text = format!("# Проект\r\n{b}хвост");
        assert_eq!(find_block(&text), Ok(Some(b)));
        // блок первой строкой файла с BOM
        assert_eq!(find_block(&format!("{BOM}{b}хвост")), Ok(Some(b)));
        assert_eq!(find_block("# только текст\n"), Ok(None));
        assert!(find_block("<!-- zeroaimemory:begin v1 -->\nx\n").is_err());
    }

    /// Строка адреса в `CLAUDE.local.md`: заменяет прежние (все), иначе дописывается в конец;
    /// BOM и CRLF файла сохраняются.
    #[test]
    fn url_line_set_in_local_file() {
        let u = "http://192.0.2.1:7700";
        let line = format!("ZeroAIMemoryUrl={u}");
        assert_eq!(set_url_line(None, u), format!("{line}\n"));
        assert_eq!(set_url_line(Some(""), u), format!("{line}\n"));
        assert_eq!(set_url_line(Some("a"), u), format!("a\n{line}\n"));
        let mine = set_url_line(Some("# мои\n"), u);
        assert_eq!(mine, format!("# мои\n{line}\n"));
        assert_eq!(set_url_line(Some(&mine), u), mine);
        assert_eq!(
            set_url_line(
                Some(
                    "\u{feff}a\r\nZeroAIMemoryUrl=http://198.51.100.1\r\nb\r\n- `ZeroAIMemoryUrl=`"
                ),
                u
            ),
            format!("\u{feff}a\r\n{line}\r\nb\r\n{line}")
        );
        assert_eq!(set_url_line(Some("a\r\n"), u), format!("a\r\n{line}\r\n"));
    }

    /// Переход с `--url-to local`: строки адреса уходят из `CLAUDE.local.md`, свой текст и BOM
    /// остаются; файл только со строкой адреса — удалить (`None`).
    #[test]
    fn url_lines_dropped_from_local_file() {
        let u = "http://192.0.2.1:7700";
        assert_eq!(url_values(&format!("\u{feff}ZeroAIMemoryUrl={u}\n")), [u]);
        assert!(url_values("# мои\n").is_empty());
        assert_eq!(drop_url_lines(&set_url_line(None, u)), None);
        assert_eq!(
            drop_url_lines(&format!("\u{feff}\n ZeroAIMemoryUrl={u}\r\n")),
            None
        );
        assert_eq!(
            drop_url_lines(&format!("\u{feff}# мои\r\nZeroAIMemoryUrl={u}\r\nхвост")),
            Some("\u{feff}# мои\r\nхвост".to_string())
        );
        // цель ссылки не удаляется — пишется текст без строк адреса, даже пустой
        assert_eq!(
            without_url_lines(&format!("\u{feff}\nZeroAIMemoryUrl={u}\n")),
            "\u{feff}\n"
        );
    }

    /// Префикс каталога в шаблоне `info/exclude`: символы шаблона gitignore экранируются.
    #[test]
    fn gitignore_prefix_escaped() {
        assert_eq!(gitignore_escape("sub/dir/"), "sub/dir/");
        assert_eq!(gitignore_escape("a[1] b/"), "a\\[1\\] b/");
        assert_eq!(gitignore_escape("x*y?/z\\"), "x\\*y\\?/z\\\\");
    }
}
