//! Owner-only, read-only scope comparison. No foreign project text or names
//! are passed to the model. Similarity indicates a review candidate, not consent.
use crate::{
    api::{recall::rule_l1, scope::NodeScope, user_settings::cached_user_flags},
    app::AppState,
    works::rules::{self, RuleTarget},
};
use serde::Serialize;
use zam_store::{SpaceKind, StoreError, get_space, node_content, nodes::reflection::rule_spaces};

#[derive(Serialize)]
struct Related {
    id: zam_core::Id,
    space: String,
    kind: &'static str,
}

#[derive(Serialize, Default)]
pub(crate) struct Audit {
    count: usize,
    merges: usize,
    matches: Vec<Related>,
    tokens: usize,
    heavy: bool,
    duplicates: usize,
    similar: usize,
    conflicts: usize,
    promote: bool,
    narrow: bool,
    projects: usize,
    extra: usize,
}

fn conditions(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| {
            w.chars().any(|c| c.is_numeric())
                || matches!(
                    *w,
                    "не" | "ни"
                        | "при"
                        | "нельзя"
                        | "нет"
                        | "без"
                        | "если"
                        | "кроме"
                        | "только"
                        | "всегда"
                        | "никогда"
                        | "no"
                        | "not"
                        | "never"
                        | "unless"
                        | "always"
                        | "except"
                        | "only"
                        | "must"
                        | "without"
                        | "if"
                )
                || [
                    "запрет",
                    "запреще",
                    "обяз",
                    "разреш",
                    "исключ",
                    "предел",
                    "миним",
                    "максим",
                ]
                .iter()
                .any(|p| w.starts_with(p))
        })
        .map(str::to_owned)
        .collect()
}

fn refers_to(text: &str, name: &str, guid: &str) -> bool {
    let name = name.trim().to_lowercase();
    (!guid.is_empty() && text.contains(guid))
        || (name.chars().count() >= 3
            && text.match_indices(&name).any(|(i, _)| {
                !text[..i].ends_with(char::is_alphanumeric)
                    && !text[i + name.len()..].starts_with(char::is_alphanumeric)
            }))
}

pub(crate) async fn owner_report(st: &AppState, s: &NodeScope) -> Result<Audit, StoreError> {
    let db = &s.db;
    let flags = cached_user_flags(st, s.owner).await?;
    let (_, source) = node_content(db, s.node.id, Some(s.node.current_rev)).await?;
    let mut report = Audit {
        merges: super::edits::rule_draft(&source).map_or(0, |p| p.len()),
        ..Audit::default()
    };
    let mut common = false;
    let mut named = 0usize;
    let project = s.space.kind == SpaceKind::Solution;
    let normalized = source.to_lowercase();
    let constraints = conditions(&source);
    let mut projects = 0;
    for id in rule_spaces(db).await? {
        let Some(space) = get_space(db, id).await? else {
            continue;
        };
        let Some(target) = RuleTarget::of(&space) else {
            continue;
        };
        let global = space.kind == SpaceKind::Rules;
        if !global {
            projects += 1;
            if refers_to(
                &normalized,
                &space.name,
                space.solution_guid.as_deref().unwrap_or_default(),
            ) {
                named += 1;
            }
        }
        let mut duplicate = false;
        for (n, text) in target.notes(db).await? {
            let path = target.rule_rel(&n.path);
            let tokens = zam_store::count_tokens(&format!(
                "{path} n:{}\n  {}",
                n.id,
                rule_l1(&text, path).0
            ));
            if global || id == s.space.id {
                report.tokens += tokens;
                report.count += 1;
            }
            if n.id == s.node.id {
                report.extra = tokens;
                duplicate = true;
                continue;
            }
            if n.marked_untrusted() {
                continue;
            }
            let kind = if source.trim() == text.trim() {
                duplicate = true;
                report.duplicates += 1;
                common |= global;
                "duplicate"
            } else if rules::words_overlap(&source, &text) >= 0.65
                || target.rule_rel(&n.path).eq_ignore_ascii_case(
                    zam_core::space::project_rule_rel(&s.node.path).unwrap_or(&s.node.path),
                )
            {
                report.similar += 1;
                if constraints != conditions(&text) {
                    report.conflicts += 1;
                    "conflict"
                } else {
                    "similar"
                }
            } else {
                continue;
            };
            let space_ref = if global {
                "rules".to_owned()
            } else {
                space
                    .solution_guid
                    .clone()
                    .unwrap_or_else(|| space.id.to_string())
            };
            report.matches.push(Related {
                id: n.id,
                space: space_ref,
                kind,
            });
            report.matches.sort_by_key(|r| r.kind);
            report.matches.truncate(12);
        }
        if !global && duplicate {
            report.projects += 1;
        }
    }
    report.heavy = report.count > flags.rules_warn_count || report.tokens > flags.rules_warn_tokens;
    report.promote = project
        && !common
        && report.projects >= 2
        && report.conflicts == 0
        && named == 0
        && super::edits::safe_source(&source)
        && rules::check_text(&source).is_ok()
        && !rules::has_shell(&source)
        && !source.contains(['@', '/', '\\']);
    report.narrow = !project && named == 1 && projects > 1 && report.conflicts == 0;
    Ok(report)
}
