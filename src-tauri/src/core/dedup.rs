//! Duplicate & conflict flagging (قوانین تکراری‌ها).
//!
//! Port of the Python app's rules R1–R3 (see its `docs/architecture.md`
//! §4.3). Everything here is **flag-only**: these functions report groups
//! for the UI to explain; nothing is deleted, merged, or overwritten.
//!
//! - R1 — exact duplicate: same `sha256`
//! - R2 — version conflict: same normalized name, different `sha256`
//! - R3 — same content under different names (subset of R1, called out
//!   separately because the UI explains it differently)

use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileIssue {
    pub duplicate_ids: Vec<i64>,
    pub conflict_ids: Vec<i64>,
    pub same_content_different_name: bool,
}

/// Compute per-file flags from `(id, sha256, name_norm)` rows.
/// `name_norm` must already be a match key (see `normalize::match_key`).
pub fn compute_issues(rows: &[(i64, String, String)]) -> HashMap<i64, FileIssue> {
    let mut by_hash: HashMap<&str, Vec<i64>> = HashMap::new();
    let mut by_name: HashMap<&str, Vec<(i64, &str)>> = HashMap::new();
    for (id, sha, name_norm) in rows {
        by_hash.entry(sha.as_str()).or_default().push(*id);
        by_name
            .entry(name_norm.as_str())
            .or_default()
            .push((*id, sha.as_str()));
    }
    let name_of: HashMap<i64, &str> = rows.iter().map(|(id, _, n)| (*id, n.as_str())).collect();

    let mut out = HashMap::new();
    for (id, sha, name_norm) in rows {
        let duplicate_ids: Vec<i64> = by_hash
            .get(sha.as_str())
            .map(|ids| ids.iter().copied().filter(|other| other != id).collect())
            .unwrap_or_default();
        let conflict_ids: Vec<i64> = by_name
            .get(name_norm.as_str())
            .map(|entries| {
                entries
                    .iter()
                    .filter(|(other, other_sha)| other != id && other_sha != &sha.as_str())
                    .map(|(other, _)| *other)
                    .collect()
            })
            .unwrap_or_default();
        let same_content_different_name = duplicate_ids
            .iter()
            .any(|other| name_of.get(other).copied() != Some(name_norm.as_str()));
        out.insert(
            *id,
            FileIssue {
                duplicate_ids,
                conflict_ids,
                same_content_different_name,
            },
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i64, sha: &str, name: &str) -> (i64, String, String) {
        (id, sha.to_string(), name.to_string())
    }

    #[test]
    fn exact_duplicates_flag_each_other() {
        let rows = vec![row(1, "aa", "کاربرگ"), row(2, "aa", "کاربرگ"), row(3, "bb", "جزوه")];
        let issues = compute_issues(&rows);
        assert_eq!(issues[&1].duplicate_ids, vec![2]);
        assert_eq!(issues[&2].duplicate_ids, vec![1]);
        assert!(issues[&1].conflict_ids.is_empty());
        assert!(issues[&3].duplicate_ids.is_empty());
        assert!(!issues[&1].same_content_different_name);
    }

    #[test]
    fn same_content_different_name_is_called_out() {
        let rows = vec![row(1, "aa", "کاربرگ علوم"), row(2, "aa", "کاربرگ")];
        let issues = compute_issues(&rows);
        assert!(issues[&1].same_content_different_name);
        assert!(issues[&2].same_content_different_name);
    }

    #[test]
    fn same_name_different_content_is_a_conflict() {
        let rows = vec![row(1, "aa", "نمونه سوال ریاضی"), row(2, "bb", "نمونه سوال ریاضی")];
        let issues = compute_issues(&rows);
        assert_eq!(issues[&1].conflict_ids, vec![2]);
        assert_eq!(issues[&2].conflict_ids, vec![1]);
        assert!(issues[&1].duplicate_ids.is_empty());
    }
}
