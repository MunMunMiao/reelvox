use std::ops::Range;

const SCORE_CONTINUE_MATCH: f32 = 1.0;
const SCORE_SPACE_WORD_JUMP: f32 = 0.9;
const SCORE_NON_SPACE_WORD_JUMP: f32 = 0.8;
const SCORE_CHARACTER_JUMP: f32 = 0.17;
const SCORE_GAP_DECAY: f32 = 0.99;
const PENALTY_CASE_MISMATCH: f32 = 0.9999;
const PENALTY_SKIPPED: f32 = 0.999;
const KEYWORD_WEIGHT: f32 = 0.9;

/// Scored fuzzy match against a command palette item, with sorted UTF-8 byte highlight ranges
/// in `label`.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandMatch {
    /// Normalized match quality in `[0.0, 1.0]`.
    pub score: f32,
    /// Merged UTF-8 byte ranges in `label` (`empty` on empty query or keyword-only match).
    pub matched_ranges: Vec<Range<usize>>,
}

#[derive(Clone, Copy)]
enum MemoCell {
    Unvisited,
    NoMatch,
    Match { score: f32, chosen_ti: usize },
}

struct TargetChar {
    byte_start: usize,
    byte_end: usize,
    orig: char,
    lower: char,
}

/// Scores `query` against `label` and `keywords` using `cmdk`'s memoized subsequence,
/// word-boundary, and camelCase algorithm (`[0.0, 1.0]`).
///
/// Empty queries return `Some(CommandMatch { score: 1.0, matched_ranges: vec![] })`.
pub fn fuzzy_score(query: &str, label: &str, keywords: &[&str]) -> Option<CommandMatch> {
    let query = query.trim();
    if query.is_empty() {
        return Some(CommandMatch {
            score: 1.0,
            matched_ranges: Vec::new(),
        });
    }

    let query_chars: Vec<(char, char)> = query
        .chars()
        .map(|ch| (ch, ch.to_lowercase().next().unwrap_or(ch)))
        .collect();

    let label_match = score_target(&query_chars, label);
    let mut best_kw_score: Option<f32> = None;
    for &kw in keywords {
        if let Some(kw_match) = score_target(&query_chars, kw) {
            let weighted = kw_match.score * KEYWORD_WEIGHT;
            best_kw_score = Some(best_kw_score.map_or(weighted, |cur| cur.max(weighted)));
        }
    }

    match (label_match, best_kw_score) {
        (Some(lbl), Some(kw_score)) if kw_score > lbl.score => Some(CommandMatch {
            score: kw_score.clamp(0.0, 1.0),
            matched_ranges: Vec::new(),
        }),
        (Some(lbl), _) => Some(lbl),
        (None, Some(kw_score)) => Some(CommandMatch {
            score: kw_score.clamp(0.0, 1.0),
            matched_ranges: Vec::new(),
        }),
        (None, None) => None,
    }
}

fn is_non_space_delimiter(ch: char) -> bool {
    matches!(
        ch,
        '/' | '_' | '+' | '=' | '#' | '@' | '-' | '[' | '(' | '{' | '&' | '.' | ':' | '\\'
    )
}

fn score_target(query_chars: &[(char, char)], target: &str) -> Option<CommandMatch> {
    let target_chars: Vec<TargetChar> = target
        .char_indices()
        .map(|(byte_start, orig)| TargetChar {
            byte_start,
            byte_end: byte_start + orig.len_utf8(),
            orig,
            lower: orig.to_lowercase().next().unwrap_or(orig),
        })
        .collect();

    let t_len = target_chars.len();
    let q_len = query_chars.len();
    if q_len == 0 || q_len > t_len {
        return None;
    }

    let cols = q_len + 1;
    let mut memo = vec![MemoCell::Unvisited; (t_len + 1) * cols];

    fn solve(
        ti: usize,
        qi: usize,
        target: &[TargetChar],
        query: &[(char, char)],
        cols: usize,
        memo: &mut [MemoCell],
    ) -> Option<f32> {
        let t_len = target.len();
        let q_len = query.len();
        if qi == q_len {
            let tail = t_len.saturating_sub(ti) as i32;
            return Some(PENALTY_SKIPPED.powi(tail));
        }
        if t_len - ti < q_len - qi {
            return None;
        }
        let idx = ti * cols + qi;
        match memo[idx] {
            MemoCell::Unvisited => {}
            MemoCell::NoMatch => return None,
            MemoCell::Match { score, .. } => return Some(score),
        }

        let (q_orig, q_lower) = query[qi];
        let mut best: Option<(f32, usize)> = None;

        for k in ti..=(t_len - (q_len - qi)) {
            if target[k].lower != q_lower {
                continue;
            }
            let Some(rem_score) = solve(k + 1, qi + 1, target, query, cols, memo) else {
                continue;
            };
            let mut step = if k == ti && (qi > 0 || ti == 0) {
                SCORE_CONTINUE_MATCH
            } else {
                let prev = target[k - 1].orig;
                let cur = target[k].orig;
                let jump = if prev.is_whitespace() {
                    SCORE_SPACE_WORD_JUMP
                } else if is_non_space_delimiter(prev)
                    || (prev.is_lowercase() && cur.is_uppercase())
                {
                    SCORE_NON_SPACE_WORD_JUMP
                } else {
                    let gap = (k - ti) as i32;
                    SCORE_CHARACTER_JUMP * SCORE_GAP_DECAY.powi(gap)
                };
                let skipped = (k - ti) as i32;
                jump * PENALTY_SKIPPED.powi(skipped)
            };

            if target[k].orig != q_orig {
                step *= PENALTY_CASE_MISMATCH;
            }

            let total = step * rem_score;
            if best.is_none_or(|(b_score, _)| total > b_score) {
                best = Some((total, k));
            }
        }

        match best {
            Some((score, chosen_ti)) => {
                memo[idx] = MemoCell::Match { score, chosen_ti };
                Some(score)
            }
            None => {
                memo[idx] = MemoCell::NoMatch;
                None
            }
        }
    }

    let score = solve(0, 0, &target_chars, query_chars, cols, &mut memo)?;

    let mut matched_ranges: Vec<Range<usize>> = Vec::with_capacity(q_len);
    let mut ti = 0;
    for qi in 0..q_len {
        let MemoCell::Match { chosen_ti, .. } = memo[ti * cols + qi] else {
            break;
        };
        let byte_start = target_chars[chosen_ti].byte_start;
        let byte_end = target_chars[chosen_ti].byte_end;
        if let Some(last) = matched_ranges.last_mut()
            && last.end == byte_start
        {
            last.end = byte_end;
        } else {
            matched_ranges.push(byte_start..byte_end);
        }
        ti = chosen_ti + 1;
    }

    Some(CommandMatch {
        score: score.clamp(0.0, 1.0),
        matched_ranges,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_score_ranks_exact_prefix_word_jump_camelcase_cjk_and_keywords() {
        let empty = fuzzy_score("", "Play Track", &[]).unwrap();
        assert_eq!(empty.score, 1.0);
        assert!(empty.matched_ranges.is_empty());

        let exact = fuzzy_score("play", "play", &[]).unwrap();
        let exact_case = fuzzy_score("play", "Play", &[]).unwrap();
        let prefix = fuzzy_score("play", "Play Track", &[]).unwrap();
        let word_jump = fuzzy_score("track", "Play Track", &[]).unwrap();
        let camel = fuzzy_score("track", "playTrack", &[]).unwrap();
        let mid_word = fuzzy_score("rack", "Play Track", &[]).unwrap();

        assert_eq!(exact.score, 1.0);
        assert!(exact.score > exact_case.score);
        assert!(exact_case.score > prefix.score);
        assert!(word_jump.score > mid_word.score);
        assert!(camel.score > mid_word.score);
        assert_eq!(prefix.matched_ranges, vec![0..4]);
        assert_eq!(word_jump.matched_ranges, vec![5..10]);
        assert_eq!(camel.matched_ranges, vec![4..9]);

        // UTF-8 / CJK subsequence safety.
        let cjk = fuzzy_score("音频", "导出音频文件", &[]).unwrap();
        assert_eq!(cjk.matched_ranges, vec!["导出".len().."导出音频".len()]);
        assert_eq!(
            "导出音频文件"[cjk.matched_ranges[0].clone()].to_owned(),
            "音频"
        );

        // Keyword fallback weights at 0.9x and leaves label matched_ranges empty.
        let kw = fuzzy_score("eq", "Sound Shaping", &["equalizer"]).unwrap();
        assert!(kw.score <= 0.9 + 1e-6);
        assert!(kw.matched_ranges.is_empty());

        // Non-matching returns None.
        assert!(fuzzy_score("zzz", "Play Track", &["audio"]).is_none());
    }
}
