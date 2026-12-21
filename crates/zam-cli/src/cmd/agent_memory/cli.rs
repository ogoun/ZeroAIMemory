//! Команды `zam agent-memory` (M8.7 §7.2):
//! - `import [--agent <a>] [--dry-run] [--include-similar] [--min-score <порог>] [--json]` —
//!   перенос записей встроенной памяти агентов проекта в решение (тип `user` — в Knowledge) с
//!   проверкой дублей и похожих на сервере ([`super::import`]); память агентов не выключается
//!   (это делает `zam init`). Возможные дубли не пишутся — человек видит кандидатов
//!   (`--include-similar` — писать всё равно); это не ошибка. Ошибки записи — в итоге с причиной
//!   и код выхода первой из них (как у `zam log insight`); `--dry-run` — план без записи (сервер
//!   проверяет похожие и в нём).
//! - `status [--agent <a>] [--json]` — без сервера: у каждого используемого в проекте агента
//!   каталог памяти, число записей и перенесённых (по реестру), состояние (выключена, включена с
//!   ключом выключения, нельзя выключить по проекту — совет).
use serde_json::{Value, json};

use super::super::{Ctx, emit_json, home_dir, hook, solution_guid};
use super::import::{self, Registry};
use super::{Env, State, survey};
use crate::cli_help::russian;
use crate::client::CliError;
use crate::cmd::copy;
use crate::target::Loc;

/// Окружение адаптеров для текущего каталога: корень проекта — как у хуков.
pub fn env_here() -> Env {
    let cwd = std::env::current_dir().unwrap_or_default();
    let home = home_dir();
    let root = hook::project_root(&cwd, &home);
    Env::from_process(root, home)
}

/// `zam agent-memory import`.
pub fn import(ctx: &Ctx, agent: Option<&str>, opts: import::Options) -> Result<(), CliError> {
    if let Some(s) = opts.min_score
        && !(s.is_finite() && (0.5..=1.0).contains(&s))
    {
        return Err(CliError::input(copy(
            "--min-score must be between 0.5 and 1",
            "--min-score: от 0.5 до 1",
        )));
    }
    let dry_run = opts.dry_run;
    let guid = solution_guid(ctx, None)?;
    let env = env_here();
    let found = survey(&env, &[], agent);
    let any = found.iter().any(|f| f.store.is_some());
    if any && !dry_run {
        let own = ctx.solution.as_ref().is_some_and(|s| s.id == guid);
        ctx.ensure_solution(&Loc::Path {
            space: guid.clone(),
            path: String::new(),
            own_solution: own,
        })?;
    }
    let run = import::run(&env, &found, ctx, &guid, opts).map_err(CliError::config)?;
    let res = &run.agents;
    if ctx.json {
        emit_json(&json!({
            "dry_run": dry_run,
            "similar_check": run.check.as_str(),
            "agents": res.iter().map(import::json_of).collect::<Vec<_>>(),
        }))?;
    } else if res.is_empty() {
        let who = agent
            .and_then(super::by_id)
            .map_or(copy("agents", "агентов").to_string(), |a| {
                a.title().to_string()
            });
        out_line!(
            russian(),
            "No built-in memory found for {who} in this project.",
            "Встроенная память {who} для этого проекта не найдена."
        );
    } else {
        for r in res {
            for l in import::lines(r, dry_run) {
                println!("{l}");
            }
        }
        if let Some(l) = run.check.line() {
            println!("{l}");
        }
    }
    let errors: Vec<&(String, String, u8)> = res.iter().flat_map(|r| &r.errors).collect();
    match errors.first() {
        Some((_, _, code)) => Err(CliError::new(
            *code,
            localized!(
                russian(),
                "Import stopped after {} errors. Fix them and run zam agent-memory import again. Imported entries will be skipped.",
                "перенос не завершён: ошибок {} — исправьте причину и повторите zam agent-memory \
                 import (перенесённое не повторится)",
                errors.len()
            ),
        )),
        None => Ok(()),
    }
}

/// Строка о памяти агента для `zam agent-memory status`.
fn status_line(env: &Env, reg: Option<&Registry>, f: &super::Found) -> (String, Value) {
    let a = f.adapter;
    let state = a.status(env);
    let mut mem = json!(null);
    let memory = match &f.store {
        Some(s) => {
            let read = a.read(env, s);
            let done = reg.map_or(0, |r| {
                read.items
                    .iter()
                    .filter(|i| r.get(&import::hash(&i.raw)).is_some())
                    .count()
            });
            mem = json!({
                "dir": env.show(&s.dir),
                "items": read.items.len(),
                "transferred": done,
                "skipped": read.skipped.len(),
            });
            localized!(
                russian(),
                "memory in {}, {} entries, {} imported. ",
                "память {} — записей {}, перенесено {}; ",
                env.show(&s.dir),
                read.items.len(),
                done
            )
        }
        None => String::new(),
    };
    let v = json!({
        "agent": a.id(),
        "state": state.code(),
        "text": state.line(),
        "memory": mem,
    });
    (
        format!("{}: {memory}{}", a.title(), state.status_line(russian())),
        v,
    )
}

/// `zam agent-memory status`.
pub fn status(agent: Option<&str>, as_json: bool) -> Result<(), CliError> {
    let env = env_here();
    let reg = Registry::load(&env.root);
    if let Err(e) = &reg {
        err_line!(russian(), "Warning: {e}", "предупреждение: {e}");
    }
    let rows: Vec<(String, Value)> = survey(&env, &[], agent)
        .iter()
        .filter(|f| f.used)
        .map(|f| status_line(&env, reg.as_ref().ok(), f))
        .collect();
    if as_json {
        return emit_json(&json!({
            "agents": rows.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>(),
        }));
    }
    if rows.is_empty() {
        out_line!(
            russian(),
            "No agents with built-in memory found in this project.",
            "Агентов со встроенной памятью в этом проекте не найдено."
        );
    }
    for (l, _) in rows {
        println!("{l}");
    }
    Ok(())
}

/// Используемые в проекте агенты для `zam status` — одним обходом адаптеров ([`survey`] читает и
/// домашние хранилища памяти агентов): `id` адаптеров (блок инструкции сверяется у каждого) и
/// состояния их встроенной памяти (без заглушек).
pub fn project_agents(env: &Env) -> (Vec<&'static str>, Vec<(&'static str, State)>) {
    let used: Vec<_> = survey(env, &[], None)
        .into_iter()
        .filter(|f| f.used)
        .collect();
    let ids = used.iter().map(|f| f.adapter.id()).collect();
    let states = used
        .iter()
        .map(|f| (f.adapter.title(), f.adapter.status(env)))
        .filter(|(_, s)| !matches!(s, State::Absent(_)))
        .collect();
    (ids, states)
}
