//! Eval общей памяти команды (спецификация §13.2): три базы, сетка `w_team × share`,
//! неинфериорность проекта, затенение и задержки поиска/подсказок.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::corpus::{Corpus, EVAL_SOLUTION, Kind, Lang, load_insights};
use super::run::{self, RunSpec, Session, hits_of};
use super::{EvalArgs, Paths};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct TeamQuery {
    id: String,
    text: String,
    lang: Lang,
    expect: Vec<String>,
    kind: Kind,
    group: Group,
    split: Part,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Group {
    Project,
    Team,
    Personal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Part {
    Dev,
    Holdout,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryFile {
    query: Vec<TeamQuery>,
}

#[derive(Debug, Clone, Serialize)]
struct QueryResult {
    id: String,
    group: Group,
    lang: Lang,
    kind: Kind,
    recall5: f64,
    ndcg10: f64,
    ms: f64,
    timings: SearchTimings,
    hits: Vec<String>,
    duplicates: usize,
}

#[derive(Debug, Clone, Serialize)]
struct GroupMetric {
    queries: usize,
    recall5: f64,
    ndcg10: f64,
}

#[derive(Debug, Clone, Serialize)]
struct Metrics {
    w_team: f64,
    share: f64,
    groups: BTreeMap<Group, GroupMetric>,
    project_delta: f64,
    project_delta_lower95: f64,
    duplicates: usize,
    queries: Vec<QueryResult>,
}

impl Metrics {
    fn mean_ndcg(&self) -> f64 {
        mean(self.groups.values().map(|g| g.ndcg10))
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
struct Latency {
    search_with_p95: f64,
    search_without_p95: f64,
    prompt_with_p95: f64,
    prompt_without_p95: f64,
    search_ratio: f64,
    prompt_ratio: f64,
    team_only_p95: f64,
    search_server_with: SearchTimings,
    search_server_without: SearchTimings,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
struct SearchTimings {
    cache_ms: f64,
    fts_ms: f64,
    fts_team_ms: Option<f64>,
    fts_other_ms: Option<f64>,
    fuse_ms: f64,
    expand_ms: f64,
    pending_ms: f64,
    total_ms: f64,
}

#[derive(Serialize)]
struct Report {
    date: String,
    model: Option<String>,
    dev: Vec<Metrics>,
    chosen: Point,
    holdout: Metrics,
    latency: Latency,
    passed: bool,
}

#[derive(Debug, Clone, Copy, Serialize)]
struct Point {
    w_team: f64,
    share: f64,
}

const POINTS: [Point; 9] = [
    Point {
        w_team: 0.9,
        share: 0.10,
    },
    Point {
        w_team: 0.9,
        share: 0.15,
    },
    Point {
        w_team: 0.9,
        share: 0.20,
    },
    Point {
        w_team: 1.0,
        share: 0.10,
    },
    Point {
        w_team: 1.0,
        share: 0.15,
    },
    Point {
        w_team: 1.0,
        share: 0.20,
    },
    Point {
        w_team: 1.1,
        share: 0.10,
    },
    Point {
        w_team: 1.1,
        share: 0.15,
    },
    Point {
        w_team: 1.1,
        share: 0.20,
    },
];
const DEFAULT: Point = Point {
    w_team: 1.0,
    share: 0.15,
};

fn mean(values: impl Iterator<Item = f64>) -> f64 {
    let values: Vec<f64> = values.collect();
    if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    }
}

fn percentile95(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    if values.is_empty() {
        return 0.0;
    }
    let index = ((values.len() - 1) as f64 * 0.95).round() as usize;
    values[index]
}

fn percentile95_present(values: Vec<Option<f64>>) -> Option<f64> {
    let values: Vec<f64> = values.into_iter().flatten().collect();
    (!values.is_empty()).then(|| percentile95(values))
}

fn load(path: &Path, corpus: &Corpus) -> Result<Vec<TeamQuery>> {
    let text = fs::read_to_string(path).with_context(|| format!("чтение {}", path.display()))?;
    let file: QueryFile = toml::from_str(&text)?;
    let mut ids = BTreeSet::new();
    let insight_keys: BTreeSet<&str> = corpus.insights.iter().map(|i| i.key.as_str()).collect();
    for q in &file.query {
        if q.expect.is_empty() || !ids.insert(q.id.clone()) {
            bail!("{}: пустой expect или повтор id", q.id);
        }
        for target in &q.expect {
            let exists = if let Some(key) = target.strip_prefix("insight:") {
                insight_keys.contains(key)
            } else {
                corpus.notes.contains_key(target)
            };
            if !exists {
                bail!("{}: нет цели {target} в корпусе", q.id);
            }
        }
    }
    for part in [Part::Dev, Part::Holdout] {
        for group in [Group::Project, Group::Team, Group::Personal] {
            if !file
                .query
                .iter()
                .any(|q| q.split == part && q.group == group)
            {
                bail!("набор {path:?}: нет {part:?}/{group:?}");
            }
        }
    }
    Ok(file.query)
}

fn query_once(session: &Session, q: &TeamQuery, include_team: bool) -> Result<QueryResult> {
    let started = Instant::now();
    let (status, value) = session.api(
        "/api/v1/search",
        Some(&json!({
            "query": q.text,
            "mode": "notes",
            "top_k": 10,
            "scope": {"solution": EVAL_SOLUTION, "include_team": include_team}
        })),
    )?;
    if status != 200 {
        bail!("search {}: HTTP {status}: {value}", q.id);
    }
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut hits = hits_of(&value, session.entry_keys(), session.term_keys());
    for hit in &mut hits {
        if let Some(path) = hit.path.strip_prefix("team/") {
            hit.path = path.to_string();
        }
    }
    let names: Vec<String> = hits.iter().map(|h| h.path.clone()).collect();
    let expected: BTreeSet<&str> = q.expect.iter().map(String::as_str).collect();
    let relevant: BTreeSet<&str> = names
        .iter()
        .take(5)
        .map(String::as_str)
        .filter(|path| expected.contains(path))
        .collect();
    let recall5 = relevant.len() as f64 / expected.len() as f64;
    let dcg = names
        .iter()
        .take(10)
        .enumerate()
        .filter(|(_, path)| expected.contains(path.as_str()))
        .map(|(i, _)| 1.0 / ((i + 2) as f64).log2())
        .sum::<f64>();
    let ideal = (0..expected.len().min(10))
        .map(|i| 1.0 / ((i + 2) as f64).log2())
        .sum::<f64>();
    let mut seen = BTreeSet::new();
    let duplicates = names
        .iter()
        .filter(|path| !seen.insert((*path).clone()))
        .count();
    Ok(QueryResult {
        id: q.id.clone(),
        group: q.group,
        lang: q.lang,
        kind: q.kind,
        recall5,
        ndcg10: if ideal == 0.0 { 0.0 } else { dcg / ideal },
        ms,
        timings: serde_json::from_value(value["timings"].clone())?,
        hits: names,
        duplicates,
    })
}

fn team_only_ms(session: &Session, q: &TeamQuery) -> Result<f64> {
    let started = Instant::now();
    let (status, value) = session.api(
        "/api/v1/search",
        Some(&json!({
            "query": q.text,
            "mode": "notes",
            "top_k": 10,
            "scope": {"solution": EVAL_SOLUTION, "team_only": true}
        })),
    )?;
    if status != 200 {
        bail!("search team-only {}: HTTP {status}: {value}", q.id);
    }
    Ok(started.elapsed().as_secs_f64() * 1000.0)
}

fn paired_lower95(deltas: &[f64]) -> f64 {
    if deltas.is_empty() {
        return 0.0;
    }
    let mut samples = Vec::with_capacity(4000);
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    for _ in 0..4000 {
        let mut sum = 0.0;
        for _ in 0..deltas.len() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            sum += deltas[state as usize % deltas.len()];
        }
        samples.push(sum / deltas.len() as f64);
    }
    samples.sort_by(f64::total_cmp);
    samples[(samples.len() as f64 * 0.05).floor() as usize]
}

fn evaluate(session: &Session, queries: &[&TeamQuery], point: Point) -> Result<Metrics> {
    let mut results = Vec::new();
    let mut deltas = Vec::new();
    for q in queries {
        let with = query_once(session, q, true)?;
        if q.group == Group::Project {
            let without = query_once(session, q, false)?;
            deltas.push(with.recall5 - without.recall5);
        }
        results.push(with);
    }
    let mut groups = BTreeMap::new();
    for group in [Group::Project, Group::Team, Group::Personal] {
        let rows: Vec<&QueryResult> = results.iter().filter(|r| r.group == group).collect();
        groups.insert(
            group,
            GroupMetric {
                queries: rows.len(),
                recall5: mean(rows.iter().map(|r| r.recall5)),
                ndcg10: mean(rows.iter().map(|r| r.ndcg10)),
            },
        );
    }
    Ok(Metrics {
        w_team: point.w_team,
        share: point.share,
        groups,
        project_delta: mean(deltas.iter().copied()),
        project_delta_lower95: paired_lower95(&deltas),
        duplicates: results.iter().map(|r| r.duplicates).sum(),
        queries: results,
    })
}

fn spec(a: &EvalArgs, point: Point) -> Result<RunSpec> {
    let mut sets = vec![
        ("search.w_team".into(), point.w_team.to_string()),
        ("team.share".into(), point.share.to_string()),
    ];
    sets.extend(run::parse_sets(&a.sets)?);
    Ok(RunSpec {
        name: format!("team-{}", a.model.as_deref().unwrap_or("fts")),
        model: a.model.clone(),
        device: a.device,
        reranker: a.reranker.clone(),
        sets,
        keep_cuda_path: a.keep_cuda_path,
        ctrl_break: false,
    })
}

fn server_latency(rows: &[QueryResult]) -> SearchTimings {
    SearchTimings {
        cache_ms: percentile95(rows.iter().map(|r| r.timings.cache_ms).collect()),
        fts_ms: percentile95(rows.iter().map(|r| r.timings.fts_ms).collect()),
        fts_team_ms: percentile95_present(rows.iter().map(|r| r.timings.fts_team_ms).collect()),
        fts_other_ms: percentile95_present(rows.iter().map(|r| r.timings.fts_other_ms).collect()),
        fuse_ms: percentile95(rows.iter().map(|r| r.timings.fuse_ms).collect()),
        expand_ms: percentile95(rows.iter().map(|r| r.timings.expand_ms).collect()),
        pending_ms: percentile95(rows.iter().map(|r| r.timings.pending_ms).collect()),
        total_ms: percentile95(rows.iter().map(|r| r.timings.total_ms).collect()),
    }
}

fn latency(session: &Session, queries: &[&TeamQuery]) -> Result<Latency> {
    let mut search_with = Vec::new();
    let mut search_without = Vec::new();
    let mut search_runs_with = Vec::new();
    let mut search_runs_without = Vec::new();
    let mut prompt_with = Vec::new();
    let mut prompt_without = Vec::new();
    for (at, q) in queries.iter().enumerate() {
        let order = if at % 2 == 0 {
            [true, false]
        } else {
            [false, true]
        };
        for include in order {
            query_once(session, q, include)?;
        }
        for include in order {
            let (status, value) = session.api(
                "/api/v1/recall",
                Some(&json!({
                    "event": "prompt",
                    "prompt": q.text,
                    "scope": {"solution": EVAL_SOLUTION, "include_team": include}
                })),
            )?;
            if status != 200 {
                bail!("recall(prompt) {}: HTTP {status}: {value}", q.id);
            }
        }
    }
    for rep in 0..30 {
        let order = if rep % 2 == 0 {
            [true, false]
        } else {
            [false, true]
        };
        for q in queries {
            for include in order {
                let run = query_once(session, q, include)?;
                if include {
                    search_with.push(run.ms);
                    search_runs_with.push(run);
                } else {
                    search_without.push(run.ms);
                    search_runs_without.push(run);
                }
            }
            for include in order {
                let started = Instant::now();
                let (status, value) = session.api(
                    "/api/v1/recall",
                    Some(&json!({
                        "event": "prompt",
                        "prompt": q.text,
                        "scope": {"solution": EVAL_SOLUTION, "include_team": include}
                    })),
                )?;
                if status != 200 {
                    bail!("recall(prompt) {}: HTTP {status}: {value}", q.id);
                }
                let times = if include {
                    &mut prompt_with
                } else {
                    &mut prompt_without
                };
                times.push(started.elapsed().as_secs_f64() * 1000.0);
            }
        }
    }
    let mut team_only = Vec::new();
    for _ in 0..30 {
        for q in queries {
            team_only.push(team_only_ms(session, q)?);
        }
    }
    let search_with_p95 = percentile95(search_with);
    let search_without_p95 = percentile95(search_without);
    let prompt_with_p95 = percentile95(prompt_with);
    let prompt_without_p95 = percentile95(prompt_without);
    Ok(Latency {
        search_with_p95,
        search_without_p95,
        prompt_with_p95,
        prompt_without_p95,
        search_ratio: search_with_p95 / search_without_p95.max(0.001),
        prompt_ratio: prompt_with_p95 / prompt_without_p95.max(0.001),
        team_only_p95: percentile95(team_only),
        search_server_with: server_latency(&search_runs_with),
        search_server_without: server_latency(&search_runs_without),
    })
}

pub fn run(a: &EvalArgs, p: &Paths) -> Result<()> {
    let mut corpus = Corpus::load(&p.corpus)?;
    corpus.insights = load_insights(&p.insights)?;
    let query_path = if a.queries.is_none() {
        p.repo.join("eval").join("team-queries.toml")
    } else {
        p.queries.clone()
    };
    let queries = load(&query_path, &corpus)?;
    let dev: Vec<&TeamQuery> = queries.iter().filter(|q| q.split == Part::Dev).collect();
    let holdout: Vec<&TeamQuery> = queries
        .iter()
        .filter(|q| q.split == Part::Holdout)
        .collect();
    let targets: BTreeSet<String> = queries
        .iter()
        .filter(|q| q.group == Group::Team)
        .flat_map(|q| q.expect.iter().cloned())
        .collect();
    let server = run::build_server(&p.repo, a.server_bin.as_deref())?;
    let mut dev_metrics = Vec::new();
    for (index, point) in POINTS.iter().copied().enumerate() {
        let fresh = !a.reuse && index == 0;
        let mut session = Session::start(p, &spec(a, point)?, &server, fresh)?;
        if fresh {
            session.load_corpus(&corpus)?;
            if a.model.is_some() {
                session.wait_indexed()?;
            }
            session.split_team(&targets)?;
            if a.model.is_some() {
                session.wait_indexed()?;
            }
        }
        let metrics = evaluate(&session, &dev, point)?;
        println!(
            "team w={:.1} share={:.2}: nDCG {:.4}, Δпроект {:+.4} (нижняя {:+.4}), дубли {}",
            point.w_team,
            point.share,
            metrics.mean_ndcg(),
            metrics.project_delta,
            metrics.project_delta_lower95,
            metrics.duplicates
        );
        dev_metrics.push(metrics);
        session.stop()?;
    }
    let default = dev_metrics
        .iter()
        .find(|m| m.w_team == DEFAULT.w_team && m.share == DEFAULT.share)
        .context("сетка не содержит умолчание")?;
    let best = dev_metrics
        .iter()
        .filter(|m| m.project_delta_lower95 >= -0.02 && m.duplicates == 0)
        .max_by(|x, y| x.mean_ndcg().total_cmp(&y.mean_ndcg()))
        .context("ни одна точка сетки не прошла ограничения")?;
    let chosen = if best.mean_ndcg() > default.mean_ndcg() {
        Point {
            w_team: best.w_team,
            share: best.share,
        }
    } else {
        DEFAULT
    };

    let session = Session::start(p, &spec(a, chosen)?, &server, false)?;
    let holdout_metrics = evaluate(&session, &holdout, chosen)?;
    let latency = latency(&session, &holdout)?;
    session.stop()?;
    let passed = holdout_metrics.project_delta_lower95 >= -0.02
        && holdout_metrics.duplicates == 0
        && latency.search_ratio <= 1.10
        && latency.prompt_ratio <= 1.10;
    let report = Report {
        date: jiff::Timestamp::now().strftime("%Y-%m-%d").to_string(),
        model: a.model.clone(),
        dev: dev_metrics,
        chosen,
        holdout: holdout_metrics,
        latency,
        passed,
    };
    fs::create_dir_all(&p.results)?;
    let label = a.label.as_deref().unwrap_or("team");
    let stem = format!("{}-{label}", report.date);
    let json_path = p.results.join(format!("{stem}.json"));
    let md_path = p.results.join(format!("{stem}.md"));
    fs::write(&json_path, serde_json::to_vec_pretty(&report)?)?;
    let markdown = format!(
        "# Eval Team {}\n\n- модель: {}\n- выбрано: w_team={:.1}, share={:.2}\n- holdout: Δпроект {:+.4}, нижняя 95 % {:+.4}; дубли {}\n- p95 search: {:.1} / {:.1} мс (×{:.3})\n- p95 prompt: {:.1} / {:.1} мс (×{:.3})\n- вердикт: {}\n",
        report.date,
        report.model.as_deref().unwrap_or("fts"),
        chosen.w_team,
        chosen.share,
        report.holdout.project_delta,
        report.holdout.project_delta_lower95,
        report.holdout.duplicates,
        report.latency.search_with_p95,
        report.latency.search_without_p95,
        report.latency.search_ratio,
        report.latency.prompt_with_p95,
        report.latency.prompt_without_p95,
        report.latency.prompt_ratio,
        if passed { "PASS" } else { "FAIL" },
    );
    fs::write(&md_path, markdown)?;
    println!("Отчёты: {} и {}", json_path.display(), md_path.display());
    if !passed {
        bail!("Team eval не прошёл приёмочные ограничения §13.2");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_interval_is_deterministic() {
        let values = [0.0, -0.1, 0.1, 0.0];
        assert_eq!(paired_lower95(&values), paired_lower95(&values));
        assert!(paired_lower95(&values) <= 0.0);
    }

    #[test]
    fn p95_uses_nearest_rank() {
        assert_eq!(percentile95((1..=20).map(f64::from).collect()), 19.0);
        assert_eq!(
            percentile95_present(vec![None, Some(2.0), Some(1.0)]),
            Some(2.0)
        );
        assert_eq!(percentile95_present(vec![None]), None);
    }
}
