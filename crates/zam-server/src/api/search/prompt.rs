//! Evidence for automatic prompt hints only. Neither rank fusion nor Qdrant's
//! dense+sparse RRF is an absolute similarity. Reuse the query and the cached
//! vector for the exact revision, with no second inference or extra Qdrant call.
use super::{Packed, SearchTarget, VectorHit, merge::MergedChannels};
use serde_json::{Value, json};
use zam_search::recall::{CoverageQuery, CoverageRule, WordMatch, prompt_subject_words};

pub(super) async fn annotate(
    items: &mut [Value],
    packed: &[Packed],
    targets: &[SearchTarget],
    query_vec: Option<(&[f32], &str)>,
    query: &str,
    fts: &MergedChannels,
    vectors: Option<&[VectorHit]>,
) {
    let words: Vec<_> = prompt_subject_words(query)
        .into_iter()
        .filter(|s| s.chars().any(char::is_alphabetic))
        .collect();
    let cover = CoverageQuery::subject(
        &words,
        &CoverageRule {
            word_match: WordMatch::Stems,
            ..CoverageRule::M6
        },
        |_| false,
    );
    for (i, t) in targets.iter().enumerate() {
        let eligible = |p: &Packed| p.item.target == i && p.item.hit.entry.is_some();
        let dense = if let Some((_, model)) = query_vec {
            let ids = packed
                .iter()
                .filter(|p| eligible(p))
                .map(|p| {
                    let h = &p.item.hit;
                    (h.chunk_id.as_str(), h.rev)
                })
                .collect();
            zam_store::embeddings::chunk_vectors(&t.db, model, ids)
                .await
                .unwrap_or_default()
        } else {
            Default::default()
        };
        for (item, p) in items.iter_mut().zip(packed).filter(|(_, p)| eligible(p)) {
            let h = &p.item.hit;
            let id = &h.chunk_id;
            let raw = |channel: &[(usize, zam_store::FtsHit)]| {
                channel
                    .iter()
                    .find(|(target, hit)| *target == i && hit.chunk_id == *id)
                    .map(|(_, hit)| hit.raw_score)
            };
            let vector = vectors
                .unwrap_or_default()
                .iter()
                .find(|v| v.user_id == t.owner && v.chunk_id == *id)
                .map(|v| v.score);
            let cosine = query_vec.and_then(|(q, _)| {
                dense
                    .get(id)
                    .filter(|v| v.len() == q.len())
                    .map(|v| zam_index::rollup::cosine(q, v))
                    .filter(|s| s.is_finite())
            });
            let title = item["title"].as_str().unwrap_or_default();
            let text = format!("{title}\n{}", h.text);
            let matched = cover.covered(&text);
            let alias = raw(&fts.alias);
            item["evidence"] = json!({
                "score": item["score"], "vector_rrf":vector, "cosine":cosine,
                "bm25":raw(&fts.bm25),"trigram":raw(&fts.trigram),"alias":alias,
                "strict_alias":alias.is_some() && !fts.alias_relaxed,
                "matched":matched, "terms":cover.len(), "title_matches":cover.covered(title),
                "covered": cover.enough(&text),
            });
        }
    }
}
