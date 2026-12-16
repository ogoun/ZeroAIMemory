use super::*;
use crate::preprocess::keys::{Key, KeyKind};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Офлайн-подбор по трассам v2: ZAM_REPLAY_DIR, ZAM_REPLAY_RESULTS, ZAM_REPLAY_OUT;
/// сетка — W_PROMPT, W_SCORE=a,b,c,d, EXTRACT_TOP, SHOWN_MAX, SHOWN_NO_RERANK_MAX, STRONG_MAX, ATTN_MAX,
/// WHOLE_MAX, TAU, AGREE, MARGIN.
#[test]
#[ignore]
fn replay_v2_grid() {
    let dir = PathBuf::from(std::env::var("ZAM_REPLAY_DIR").expect("ZAM_REPLAY_DIR"));
    let results = PathBuf::from(std::env::var("ZAM_REPLAY_RESULTS").expect("ZAM_REPLAY_RESULTS"));
    let out = PathBuf::from(std::env::var("ZAM_REPLAY_OUT").expect("ZAM_REPLAY_OUT"));
    let expected: BTreeMap<String, Vec<String>> = serde_json::from_str::<Value>(
        &std::fs::read_to_string(results).expect("результаты иголок"),
    )
    .expect("JSON результатов")["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            (
                r["id"].as_str().unwrap_or_default().to_string(),
                r["expect_found"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect(),
            )
        })
        .collect();
    let number =
        |name: &str, default: f64| std::env::var(name).map_or(default, |v| v.parse().expect(name));
    let integer = |name: &str, default: usize| {
        std::env::var(name).map_or(default, |v| v.parse().expect(name))
    };
    let weights = std::env::var("W_SCORE").unwrap_or_else(|_| "0.35,0.35,0.15,0.15".into());
    let weights: Vec<f64> = weights
        .split(',')
        .map(|v| v.trim().parse().expect("W_SCORE"))
        .collect();
    assert_eq!(weights.len(), 4);
    let w_prompt = number("W_PROMPT", 2.0);
    let w_rerank = number("W_RERANK", 1.0);
    let extract_top = integer("EXTRACT_TOP", 40);
    let shown_max = integer("SHOWN_MAX", 4);
    let shown_no_rerank_max = integer("SHOWN_NO_RERANK_MAX", 18);
    let strong_max = integer("STRONG_MAX", 1);
    let attn_max = integer("ATTN_MAX", 1);
    let whole_max = integer("WHOLE_MAX", 0);
    let tau = number("TAU", rank::TAU);
    let agree_min = integer("AGREE", 2);
    let margin = number("MARGIN", rank::MARGIN);
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("каталог трасс")
        .map(|e| e.expect("trace").path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(".trace.json"))
        })
        .collect();
    paths.sort();
    let mut rows = Vec::new();
    let mut by_needle: BTreeMap<String, Vec<bool>> = BTreeMap::new();
    let mut deterministic: BTreeMap<String, Vec<bool>> = BTreeMap::new();
    let mut controls = BTreeMap::<String, usize>::new();
    for path in paths {
        let trace: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("trace"))
            .expect("JSON trace");
        let mut raw_cands = trace["candidates"].as_array().cloned().unwrap_or_default();
        raw_cands.sort_by_key(|c| c["n"].as_u64().unwrap_or(0));
        let cands: Vec<Evidence> = raw_cands
            .iter()
            .map(|c| {
                let id = c["id"].as_str().unwrap_or_default();
                let kind = match id.chars().next() {
                    Some('i') => "insight/gotcha",
                    Some('n') => "note",
                    Some('k') => "task",
                    Some('t') => "term",
                    _ => "changelog",
                };
                let mut e = Evidence::new(id, kind, c["title"].as_str().unwrap_or_default());
                e.text = Some(c["text"].as_str().unwrap_or_default().to_string());
                e.sources = c["sources"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                e
            })
            .collect();
        let keys = trace["keys"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|k| {
                let kind = match k["kind"].as_str().unwrap_or("word") {
                    "pair" => KeyKind::Pair,
                    "ident" => KeyKind::Ident,
                    "path" => KeyKind::Path,
                    "quoted" => KeyKind::Quoted,
                    _ => KeyKind::Word,
                };
                let text = k["text"].as_str().unwrap_or_default().to_string();
                let stems = if kind == KeyKind::Pair {
                    text.split(' ').map(str::to_string).collect()
                } else {
                    vec![zam_search::recall::norm_word(&text)]
                };
                Key {
                    text,
                    stems,
                    kind,
                    weight: k["weight"].as_f64().unwrap_or(0.0),
                    must: k["must"].as_bool().unwrap_or(false),
                }
            })
            .collect();
        let mut seed = Seed {
            cands,
            keys,
            ..Seed::default()
        };
        for list in trace["lists"].as_array().into_iter().flatten() {
            let name = match list["name"].as_str().unwrap_or_default() {
                "prompt" => "prompt",
                "keys" => "keys",
                "must" => "must",
                "ids" => "ids",
                "rerank" => "rerank",
                "round_keys" => "round_keys",
                "round_must" => "round_must",
                other => panic!("неизвестный список {other}"),
            };
            let weight = if name == "prompt" {
                w_prompt
            } else if name == "rerank" {
                w_rerank
            } else {
                list["weight"].as_f64().unwrap_or(1.0)
            };
            let ranks = list["ranks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .map(|n| n as usize - 1)
                .collect::<Vec<_>>();
            let evs = ranks
                .iter()
                .filter_map(|c| seed.cands.get(*c).cloned())
                .collect();
            seed.add_list(name, weight, evs);
        }
        let mut params = Profile::V2.params();
        params.score_weights = (weights[0], weights[1], weights[2], weights[3]);
        params.extract_top = extract_top;
        params.shown_max = shown_max;
        params.shown_no_rerank_max = shown_no_rerank_max;
        params.strong_max = strong_max;
        params.attn_max = attn_max;
        params.whole_max = whole_max;
        let has_rerank = seed.lists.iter().any(|(name, _, _)| *name == "rerank");
        let shown_limit = shown_limit(has_rerank, params);
        // Historical profiles used independent votes for the two lists.
        let mut selected = select(&seed, params, false);
        let confident = match (selected.ranked.first(), selected.ranked.get(1)) {
            (Some(first), second) => {
                first.best > 0.0
                    && seed
                        .keys
                        .iter()
                        .enumerate()
                        .filter(|(_, k)| k.must)
                        .all(|(i, _)| first.musts.contains(&i))
                    && second.is_none_or(|next| first.score >= margin * next.score)
            }
            _ => false,
        };
        selected.enough = if selected.features.cov1 < tau {
            Sufficiency::Miss
        } else if confident
            || (selected.features.agree >= agree_min
                && selected.features.must_found == selected.features.must_total)
        {
            Sufficiency::Good
        } else {
            Sufficiency::Weak
        };
        let failed = !matches!(
            trace["verdict"].as_str(),
            Some("selected" | "none_selected" | "not_asked")
        );
        let strong: Vec<usize> = selected
            .ranked
            .iter()
            .enumerate()
            .filter(|(i, r)| {
                *i == 0
                    || selected
                        .ranked
                        .first()
                        .is_some_and(|top| r.score >= rank::STRONG_SHARE * top.score)
            })
            .map(|(i, _)| i)
            .take(strong_max + usize::from(failed))
            .collect();
        let first_score = selected.ranked.first().map_or(0.0, |r| r.score);
        let semantic = semantic_candidate(&seed, &|_| true)
            .and_then(|cand| selected.ranked.iter().position(|r| r.cand == cand));
        let mut attention = Vec::new();
        if let Some(i) = semantic {
            attention.push(i);
        }
        for (i, r) in selected.ranked.iter().enumerate() {
            if attention.len() >= params.attn_max {
                break;
            }
            if attention_source(&seed.cands[r.cand])
                && r.score >= 0.4 * first_score
                && !attention.contains(&i)
            {
                attention.push(i);
            }
        }
        let id = path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .split('-')
            .next()
            .unwrap_or_default()
            .to_string();
        if let Some(want) = expected.get(&id) {
            let candidates: Vec<usize> = seed
                .cands
                .iter()
                .enumerate()
                .filter(|(_, e)| want.contains(&e.id))
                .map(|(i, _)| i)
                .collect();
            let ranks: Vec<usize> = selected
                .ranked
                .iter()
                .enumerate()
                .filter(|(_, r)| candidates.contains(&r.cand))
                .map(|(i, _)| i)
                .collect();
            let protected = ranks
                .iter()
                .any(|i| strong.contains(i) || attention.contains(i));
            let old_shown: Vec<usize> = trace["shown"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .map(|n| n as usize - 1)
                .collect();
            let choice_floor = 0.25 * selected.ranked.first().map_or(0.0, |r| r.score);
            let model_ranks: Vec<usize> = trace["model_chosen"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .filter_map(|n| {
                    old_shown
                        .get(usize::try_from(n).ok()?.checked_sub(1)?)
                        .copied()
                })
                .filter_map(|cand| selected.ranked.iter().position(|r| r.cand == cand))
                .filter(|i| *i < shown_limit)
                .filter(|i| selected.ranked[*i].score >= choice_floor)
                .collect();
            let mut kept = strong.clone();
            let mut added = 0;
            for i in model_ranks {
                if kept.contains(&i) {
                    continue;
                }
                if added == 2 {
                    break;
                }
                kept.push(i);
                added += 1;
            }
            if trace["verdict"].as_str() == Some("selected") {
                promote_model_addition(&seed, &selected.ranked, &mut kept);
            }
            let found = protected || ranks.iter().any(|i| kept.contains(i));
            by_needle.entry(id.clone()).or_default().push(found);
            deterministic.entry(id.clone()).or_default().push(protected);
            rows.push(json!({
                "id": id,
                "file": path.file_name().unwrap().to_string_lossy(),
                "label": selected.enough.as_str(),
                "candidate_ranks": candidates,
                "ranked": ranks,
                "selected": found,
                "strong_or_attention": protected,
                "model_kept": kept,
            }));
        } else {
            *controls
                .entry(selected.enough.as_str().to_string())
                .or_default() += 1;
            rows.push(json!({"id": id, "label": selected.enough.as_str()}));
        }
    }
    let report = json!({
        "config": {
            "w_prompt": w_prompt,
            "w_rerank": w_rerank,
            "score_weights": weights,
            "extract_top": extract_top,
            "shown_max": shown_max,
            "shown_no_rerank_max": shown_no_rerank_max,
            "strong_max": strong_max,
            "attn_max": attn_max,
            "whole_max": whole_max,
            "tau": tau,
            "agree": agree_min,
            "margin": margin,
        },
        "needles_all_reps": by_needle.iter().filter(|(_, v)| v.iter().all(|x| *x)).count(),
        "needles_deterministic": deterministic.iter().filter(|(_, v)| v.iter().all(|x| *x)).count(),
        "needles": by_needle.len(),
        "by_needle": by_needle,
        "deterministic": deterministic,
        "controls": controls,
        "rows": rows,
    });
    std::fs::write(&out, serde_json::to_vec_pretty(&report).unwrap()).expect("запись реплея");
    println!("{}", serde_json::to_string(&report["config"]).unwrap());
    println!(
        "иголки во всех повторах: {}/{}; детерминированно защищены: {}; контроль: {:?}",
        report["needles_all_reps"],
        report["needles"],
        report["needles_deterministic"],
        report["controls"]
    );
}
