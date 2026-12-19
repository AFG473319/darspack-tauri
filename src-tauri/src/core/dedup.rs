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
///
/// One grouping pass builds the hash groups and the name groups;
/// per-group facts (whether a hash group spans more than one name,
/// the conflict list for each name+hash pair) are computed once
/// per group, not rescanned per row. The only per-row work left is
/// emitting that row's lists, in the same order as before: group
/// members in input order. A name group whose rows all share one
/// hash emits no conflicts at all, however large it is.
pub fn compute_issues(rows: &[(i64, String, String)]) -> HashMap<i64, FileIssue> {
    use std::collections::HashSet;
    let mut by_hash: HashMap<&str, Vec<i64>> = HashMap::new();
    let mut hash_names: HashMap<&str, HashSet<&str>> = HashMap::new();
    let mut by_name: HashMap<&str, Vec<(i64, &str)>> = HashMap::new();
    for (id, sha, name_norm) in rows {
        by_hash.entry(sha.as_str()).or_default().push(*id);
        hash_names
            .entry(sha.as_str())
            .or_default()
            .insert(name_norm.as_str());
        by_name
            .entry(name_norm.as_str())
            .or_default()
            .push((*id, sha.as_str()));
    }
    // Conflict list per (name, hash) pair, in input order: every
    // same-name row whose hash differs. Distinct hashes per name
    // are collected once, in first-appearance order.
    let mut conflicts_by_pair: HashMap<(&str, &str), Vec<i64>> = HashMap::new();
    for (name_norm, entries) in &by_name {
        let mut seen_hashes: Vec<&str> = Vec::new();
        for (_, sha) in entries {
            if !seen_hashes.contains(sha) {
                seen_hashes.push(*sha);
            }
        }
        if seen_hashes.len() < 2 {
            continue;
        }
        for sha in seen_hashes.iter().copied() {
            let conflicts: Vec<i64> = entries
                .iter()
                .filter(|(_, other_sha)| *other_sha != sha)
                .map(|(other, _)| *other)
                .collect();
            conflicts_by_pair.insert((*name_norm, sha), conflicts);
        }
    }

    let mut out = HashMap::new();
    for (id, sha, name_norm) in rows {
        let duplicate_ids: Vec<i64> = by_hash
            .get(sha.as_str())
            .map(|ids| ids.iter().copied().filter(|other| other != id).collect())
            .unwrap_or_default();
        let conflict_ids: Vec<i64> = conflicts_by_pair
            .get(&(name_norm.as_str(), sha.as_str()))
            .cloned()
            .unwrap_or_default();
        // A duplicate under a different name exists exactly when
        // the hash group spans more than one distinct name.
        let same_content_different_name = hash_names
            .get(sha.as_str())
            .map(|names| names.len() > 1)
            .unwrap_or(false);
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
        let rows = vec![
            row(1, "aa", "کاربرگ"),
            row(2, "aa", "کاربرگ"),
            row(3, "bb", "جزوه"),
        ];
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
    fn interleaved_conflicts_keep_input_order() {
        let rows = vec![
            row(1, "aa", "نام"),
            row(2, "bb", "نام"),
            row(3, "aa", "نام"),
            row(4, "cc", "نام"),
            row(5, "bb", "نام"),
            row(6, "aa", "نام دیگر"),
        ];
        let issues = compute_issues(&rows);
        assert_eq!(issues[&1].conflict_ids, vec![2, 4, 5]);
        assert_eq!(issues[&2].conflict_ids, vec![1, 3, 4]);
        assert_eq!(issues[&3].conflict_ids, vec![2, 4, 5]);
        assert_eq!(issues[&1].duplicate_ids, vec![3, 6]);
        assert_eq!(issues[&6].duplicate_ids, vec![1, 3]);
        assert!(issues[&1].same_content_different_name);
        assert!(issues[&6].same_content_different_name);
        assert!(!issues[&2].same_content_different_name);
        assert!(issues[&4].duplicate_ids.is_empty());
    }

    #[test]
    fn same_name_different_content_is_a_conflict() {
        let rows = vec![
            row(1, "aa", "نمونه سوال ریاضی"),
            row(2, "bb", "نمونه سوال ریاضی"),
        ];
        let issues = compute_issues(&rows);
        assert_eq!(issues[&1].conflict_ids, vec![2]);
        assert_eq!(issues[&2].conflict_ids, vec![1]);
        assert!(issues[&1].duplicate_ids.is_empty());
    }
}
