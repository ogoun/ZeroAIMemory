//! `zam check` — ночная проверка памяти (M7.3 §6.5 п. 7): `status` (последний вердикт, пробы,
//! выключатели), `report [--json]` (вердикт, метрики к медиане базы, тренд, строка всех провалов
//! прогона по советам и видам проб — M8.10 §8, проваленные пробы с советами), `run [--no-wait]`
//! (ручной прогон `POST /check/run`, ожидание конца). Время — UTC.
//! Сервер без признака `memory_check` (`/health.features`) — код 1 с подсказкой обновить
//! `zam-server`.
//!
//! Набор проб (M7.4 §7.6 п. 3): `probes list [--kind] [--status]` (`GET /check/probes`), `probes add
//! "<вопрос>" --target <ссылка>… [--space]` (`POST /check/probes`, печатает `x:<id>`), `probes
//! retire x:<id> --reason "…"` (`DELETE /check/probes/{id}`; снимает только человек — агентскому
//! токену 403 с подсказкой [`RETIRE_HUMAN`]). `add` и `retire` у сервера без признака
//! `check_probes_manage` (0.0.16-m7.3: 405 и 404) — код 1 с подсказкой обновить `zam-server`.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Ctx, emit, emit_json, old_server};
use crate::client::{CliError, read_json};

/// Признак сервера (`/health.features`).
pub const FEATURE: &str = "memory_check";
/// Текст для старого сервера.
pub const OLD_SERVER: &str = "сервер не поддерживает проверку памяти (/check): обновите zam-server";
/// Признак ручных проб и снятия (`POST`, `DELETE /check/probes`; M7.4).
pub const FEATURE_PROBES: &str = "check_probes_manage";
/// Текст для сервера без ручных проб.
pub const OLD_SERVER_PROBES: &str = "сервер не поддерживает ручные пробы (POST и DELETE \
     /check/probes): обновите zam-server до 0.0.17-m7.4 или новее";
/// Отказ снятия пробы агентским токеном (403): агент не прячет регрессию (решение 109).
pub const RETIRE_HUMAN: &str = "снимает человек: WebUI «Проверка памяти» — агентский токен пробу \
     не снимает; ошибочную пробу опишите человеку";
/// Ожидание конца ручного прогона (предел `check_max_min` — до 240 мин).
const RUN_WAIT: Duration = Duration::from_secs(4 * 60 * 60 + 60);
/// Опрос прогона.
const POLL: Duration = Duration::from_secs(2);
/// Сколько ждать, пока прогон появится на сервере (строку пишет запуск после шагов старта
/// раннера): дольше — запуск упал до записи.
const RECORD_WAIT: Duration = Duration::from_secs(120);

fn status_json(ctx: &Ctx) -> Result<Value, CliError> {
    ctx.client
        .get("/check/status", &[])
        .and_then(read_json)
        .map_err(|e| old_server(ctx, e, &[404], FEATURE, OLD_SERVER))
}

/// Доля как процент с одним знаком (`—` — нет значения).
fn pct(v: &Value) -> String {
    v.as_f64()
        .map_or_else(|| "—".into(), |x| format!("{:.1} %", x * 100.0))
}

fn ms(v: &Value) -> String {
    v.as_f64()
        .map_or_else(|| "—".into(), |x| format!("{x:.0} мс"))
}

/// Время хранилища (`…T…Z`) — как у агента: UTC `ГГГГ-ММ-ДД ЧЧ:ММ`.
fn when(v: &Value) -> String {
    v.as_str().map_or_else(
        || "—".into(),
        |s| zam_core::time::agent_ts(s).unwrap_or_else(|| s.into()),
    )
}

/// Счётчики `{вид: N}` строкой «probe 12, cache 3» (пусто — «—»).
fn counts(v: &Value) -> String {
    let parts: Vec<String> = v
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, n)| format!("{k} {n}"))
        .collect();
    if parts.is_empty() {
        "—".into()
    } else {
        parts.join(", ")
    }
}

/// Вердикт одной строкой.
fn verdict_line(v: &Value) -> String {
    let kind = v["kind"].as_str().unwrap_or("—");
    let mut s = match kind {
        "baseline" => format!(
            "baseline: база копится ({}/{})",
            v["base_n"].as_u64().unwrap_or(0),
            v["base_of"].as_u64().unwrap_or(5)
        ),
        "ok" => "ok: ухудшения нет".into(),
        "regression" => {
            let flags: Vec<&str> = v["flags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| f["name"].as_str())
                .collect();
            format!("regression: ухудшение поиска ({})", flags.join(", "))
        }
        "changed" => format!(
            "changed: сменился отпечаток ({}: {} → {}) — база начинается заново",
            v["changed"]["what"].as_str().unwrap_or("?"),
            v["changed"]["from"],
            v["changed"]["to"]
        ),
        "degraded" => "degraded: поиск без векторов".into(),
        other => other.to_string(),
    };
    if v["after_update"] == true {
        s.push_str(&format!(
            " · после обновления до {}",
            v["after_update_version"].as_str().unwrap_or("?")
        ));
    }
    if v["few"] == true {
        s.push_str(" · мало проб test");
    }
    s
}

/// Советы провала — словами строки провалов, в её порядке (M8.10 §8; как `FAIL_ADVICE_TEXT`
/// WebUI).
const FAIL_ADVICE: [(&str, &str); 4] = [
    ("term", "нет слов спрашивающего"),
    ("ranking", "ниже предела"),
    ("neighbor", "соседняя запись"),
    ("prompt_threshold", "подсказки к постороннему"),
];
/// Виды проб — словами строки провалов, в её порядке (как `PROBE_KIND_TEXT` WebUI).
const FAIL_KINDS: [(&str, &str); 4] = [
    ("probe", "вопросы исполнителя"),
    ("cache", "из кэша выжимок"),
    ("manual", "ручные"),
    ("negative", "посторонние"),
];

/// Строка всех провалов прогона (`fail_counts` статуса, M8.10 §8): «провалов: 27 (в отчёте 20) —
/// нет слов спрашивающего 12, …; по видам: вопросы исполнителя 20, …»; «в отчёте» — только если
/// в списке провалов (`shown`) их меньше; известные коды — словами в постоянном порядке,
/// неизвестные — кодом как есть, по алфавиту, после них; нулей нет. Поля нет (старый сервер или
/// прогон до M8.10) — `None`, строки нет.
fn fail_counts_line(fc: &Value, shown: usize) -> Option<String> {
    let total = fc["total"].as_u64()?;
    let mut by_advice: BTreeMap<&str, u64> = BTreeMap::new();
    let mut by_kind: BTreeMap<&str, u64> = BTreeMap::new();
    for (kind, codes) in fc["by_kind"].as_object().into_iter().flatten() {
        for (code, n) in codes.as_object().into_iter().flatten() {
            let n = n.as_u64().unwrap_or(0);
            if n > 0 {
                *by_advice.entry(code.as_str()).or_default() += n;
                *by_kind.entry(kind.as_str()).or_default() += n;
            }
        }
    }
    let mut s = format!("провалов: {total}");
    if u64::try_from(shown).is_ok_and(|n| n < total) {
        s.push_str(&format!(" (в отчёте {shown})"));
    }
    let advice = count_words(&by_advice, &FAIL_ADVICE);
    if !advice.is_empty() {
        s.push_str(&format!(" — {advice}"));
    }
    let kinds = count_words(&by_kind, &FAIL_KINDS);
    if !kinds.is_empty() {
        s.push_str(&format!("; по видам: {kinds}"));
    }
    Some(s)
}

/// Счётчики строкой «слово N, …»: коды `known` — их словами и в их порядке, прочие — кодом как
/// есть, по алфавиту, после них.
fn count_words(counts: &BTreeMap<&str, u64>, known: &[(&str, &str)]) -> String {
    let mut parts: Vec<String> = known
        .iter()
        .filter_map(|(code, word)| counts.get(code).map(|n| format!("{word} {n}")))
        .collect();
    parts.extend(
        counts
            .iter()
            .filter(|(code, _)| !known.iter().any(|(k, _)| k == *code))
            .map(|(code, n)| format!("{code} {n}")),
    );
    parts.join(", ")
}

/// `zam check status`.
pub fn status(ctx: &Ctx) -> Result<(), CliError> {
    let v = status_json(ctx)?;
    if ctx.json {
        return emit_json(&v);
    }
    let mut s = String::new();
    let last = &v["last"];
    if last.is_null() {
        s.push_str("прогонов проверки ещё не было\n");
    } else {
        s.push_str(&format!(
            "последний прогон {} ({}, {}): {}\n",
            when(&last["started_at"]),
            last["trigger"].as_str().unwrap_or("?"),
            last["status"].as_str().unwrap_or("?"),
            if last["verdict"].is_null() {
                "без вердикта".into()
            } else {
                verdict_line(&last["verdict"])
            }
        ));
    }
    if let Some(r) = v["running"]["run"].as_str() {
        s.push_str(&format!("идёт прогон {r}\n"));
    }
    let p = &v["probes"];
    s.push_str(&format!(
        "пробы: активных {} (виды: {}; части: {})\n",
        p["active"],
        counts(&p["by_kind"]),
        counts(&p["by_split"])
    ));
    s.push_str(&format!(
        "ночная проверка: сервер {}, пользователь {}\n",
        v["check"]["server"].as_str().unwrap_or("?"),
        v["check"]["user"].as_str().unwrap_or("?")
    ));
    emit(s.as_bytes())
}

/// `zam check report [--json]`.
pub fn report(ctx: &Ctx) -> Result<(), CliError> {
    let v = status_json(ctx)?;
    if ctx.json {
        return emit_json(&v);
    }
    let last = &v["last"];
    if last.is_null() {
        return emit("прогонов проверки ещё не было\n".as_bytes());
    }
    let mut s = format!(
        "прогон {} · {} · {}\nвердикт: {}\n",
        last["run"].as_str().unwrap_or("?"),
        when(&last["started_at"]),
        last["status"].as_str().unwrap_or("?"),
        if last["verdict"].is_null() {
            "нет (прогон не закончен в пределе или пропущен)".into()
        } else {
            verdict_line(&last["verdict"])
        }
    );
    let m = &last["metrics"];
    let base = &last["compared_with"];
    s.push_str("метрики (test · медиана базы):\n");
    for (name, cur, med) in [
        ("hit_search", &m["test"]["hit_search"], &base["hit_search"]),
        ("hit_prompt", &m["test"]["hit_prompt"], &base["hit_prompt"]),
        (
            "negatives_shown",
            &m["negatives_shown"],
            &base["negatives_shown"],
        ),
        (
            "negatives_search_shown",
            &m["negatives_search_shown"],
            &Value::Null,
        ),
    ] {
        s.push_str(&format!("  {name}: {} · {}\n", pct(cur), pct(med)));
    }
    s.push_str(&format!(
        "  p95 поиска: {} · {}\n  mrr10 {} · none {} · beyond {} · hard {}\n",
        ms(&m["search_p95_ms"]),
        ms(&base["p95"]),
        m["test"]["mrr10"]
            .as_f64()
            .map_or_else(|| "—".into(), |x| format!("{x:.2}")),
        pct(&m["test"]["none"]),
        pct(&m["test"]["beyond"]),
        pct(&m["test"]["hard"]),
    ));
    let trend = v["trend"].as_array().cloned().unwrap_or_default();
    if !trend.is_empty() {
        s.push_str("тренд (новые первыми):\n");
        for t in trend.iter().take(10) {
            s.push_str(&format!(
                "  {} {} {} hit {} prompt {} p95 {}\n",
                t["date"].as_str().unwrap_or("?"),
                t["trigger"].as_str().unwrap_or("?"),
                t["verdict"]
                    .as_str()
                    .unwrap_or(t["status"].as_str().unwrap_or("?")),
                pct(&t["hit_search"]),
                pct(&t["hit_prompt"]),
                ms(&t["p95"]),
            ));
        }
    }
    let failing = v["failing"].as_array().cloned().unwrap_or_default();
    if let Some(line) = fail_counts_line(&v["fail_counts"], failing.len()) {
        s.push_str(&line);
        s.push('\n');
    }
    if !failing.is_empty() {
        s.push_str("проваленные пробы:\n");
        for f in &failing {
            s.push_str(&format!(
                "  {} «{}» → {}: {}\n",
                f["probe"].as_str().unwrap_or("?"),
                f["question"].as_str().unwrap_or(""),
                f["target"].as_str().unwrap_or("—"),
                f["advice_text"].as_str().unwrap_or(""),
            ));
            for hint in f["hints"].as_array().into_iter().flatten() {
                s.push_str(&format!(
                    "    {} · {}",
                    hint["id"].as_str().unwrap_or("—"),
                    hint["reason"].as_str().unwrap_or("—")
                ));
                if let Some(e) = hint["evidence"].as_object() {
                    for k in ["score", "cosine", "vector_rrf", "bm25", "alias", "trigram"] {
                        if let Some(x) = e.get(k).and_then(Value::as_f64) {
                            s.push_str(&format!(" {k}={x:.5}"));
                        }
                    }
                }
                s.push('\n');
            }
        }
    }
    let advice = v["advice"].as_array().cloned().unwrap_or_default();
    if !advice.is_empty() {
        s.push_str("что чинить:\n");
        for a in &advice {
            s.push_str(&format!("  - {}\n", a["text"].as_str().unwrap_or("")));
        }
    }
    emit(s.as_bytes())
}

/// Строка пробы: `x:<id> вид/часть статус «вопрос» → цели` (снятая — с причиной).
fn probe_line(p: &Value) -> String {
    let targets: Vec<&str> = p["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t["ref"].as_str())
        .collect();
    let mut s = format!(
        "{} {}/{} {} «{}»",
        p["id"].as_str().unwrap_or("?"),
        p["kind"].as_str().unwrap_or("?"),
        p["split"].as_str().unwrap_or("?"),
        p["status"].as_str().unwrap_or("?"),
        p["question"].as_str().unwrap_or(""),
    );
    if !targets.is_empty() {
        s.push_str(&format!(" → {}", targets.join(", ")));
    }
    if let Some(r) = p["retired_reason"].as_str() {
        s.push_str(&format!(" (снята: {r})"));
    }
    s.push('\n');
    s
}

/// `zam check probes list [--kind] [--status]`.
pub fn probes_list(ctx: &Ctx, kind: Option<&str>, status: Option<&str>) -> Result<(), CliError> {
    let mut q: Vec<(&str, &str)> = Vec::new();
    q.extend(kind.map(|k| ("kind", k)));
    q.extend(status.map(|s| ("status", s)));
    let v = ctx
        .client
        .get("/check/probes", &q)
        .and_then(read_json)
        .map_err(|e| old_server(ctx, e, &[404], FEATURE, OLD_SERVER))?;
    if ctx.json {
        return emit_json(&v);
    }
    let items = v["items"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        return emit("проб нет\n".as_bytes());
    }
    let s: String = items.iter().map(probe_line).collect();
    emit(s.as_bytes())
}

/// `zam check probes add "<вопрос>" --target <ссылка>… [--space]`: печатает `x:<id>`.
pub fn probes_add(
    ctx: &Ctx,
    question: &str,
    targets: &[String],
    space: Option<&str>,
) -> Result<(), CliError> {
    let mut body = json!({"question": question, "targets": targets});
    if let Some(s) = space {
        body["space"] = json!(s);
    }
    let v = ctx
        .client
        .post_json("/check/probes", &body)
        .and_then(read_json)
        .map_err(|e| old_server(ctx, e, &[404, 405], FEATURE_PROBES, OLD_SERVER_PROBES))?;
    if ctx.json {
        return emit_json(&v);
    }
    emit(format!("{}\n", v["id"].as_str().unwrap_or("?")).as_bytes())
}

/// `zam check probes retire x:<id> --reason "…"`: снимает только человек — агентскому токену
/// сервер отвечает 403 ([`RETIRE_HUMAN`]).
pub fn probes_retire(ctx: &Ctx, id: &str, reason: &str) -> Result<(), CliError> {
    let id = id.trim();
    ctx.client
        .delete_json(&format!("/check/probes/{id}"), &json!({"reason": reason}))
        .map_err(|e| {
            let e = old_server(ctx, e, &[404, 405], FEATURE_PROBES, OLD_SERVER_PROBES);
            if e.http_status() == Some(403) {
                CliError::with_problem(e.code, format!("{RETIRE_HUMAN} (HTTP 403)"), e.problem)
            } else {
                e
            }
        })?;
    if ctx.json {
        return emit_json(&json!({"id": id, "status": "retired"}));
    }
    emit(format!("проба {id} снята\n").as_bytes())
}

/// `zam check run [--no-wait]`: ручной прогон; без `--no-wait` — ждёт его конца.
pub fn run(ctx: &Ctx, wait: bool) -> Result<(), CliError> {
    let v = ctx
        .client
        .post_json("/check/run", &json!({}))
        .and_then(read_json)
        .map_err(|e| old_server(ctx, e, &[404, 405], FEATURE, OLD_SERVER))?;
    let run = v["run"].as_str().unwrap_or_default().to_string();
    if !wait {
        if ctx.json {
            return emit_json(&v);
        }
        return emit(format!("прогон {run} начат: zam check report — итог\n").as_bytes());
    }
    let t0 = Instant::now();
    let path = format!("/check/runs/{run}");
    let done = loop {
        std::thread::sleep(POLL);
        match ctx.client.get(&path, &[]).and_then(read_json) {
            Ok(r) if r["status"] != "running" => break r,
            Ok(_) => {}
            // прогон ещё не записан (ждёт шагов старта сервера); так долго — запуск упал
            Err(e) if e.http_status() == Some(404) => {
                if t0.elapsed() > RECORD_WAIT {
                    return Err(CliError::config(format!(
                        "прогон {run} не появился на сервере за {} мин: запуск не удался — \
                         zam check status, журнал сервера",
                        RECORD_WAIT.as_secs() / 60
                    )));
                }
            }
            Err(e) => return Err(e),
        }
        if t0.elapsed() > RUN_WAIT {
            return Err(CliError::config(format!(
                "прогон {run} не закончился за {} мин: zam check report — позже",
                RUN_WAIT.as_secs() / 60
            )));
        }
    };
    if ctx.json {
        return emit_json(&done);
    }
    let verdict = if done["verdict"].is_null() {
        "без вердикта".to_string()
    } else {
        verdict_line(&done["verdict"])
    };
    emit(
        format!(
            "прогон {run}: {} — {verdict}; подробно — zam check report\n",
            done["status"].as_str().unwrap_or("?")
        )
        .as_bytes(),
    )
}
