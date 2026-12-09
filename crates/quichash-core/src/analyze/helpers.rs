use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use super::report::{DuplicateGroup, EntryWithSize};
use crate::database::DatabaseFormat;
use crate::hash::HashMode;
use crate::manifest::Manifest;

/// One analysis entry per file, using the file's primary digest: the first in
/// canonical algorithm order. Sizes are known only for hashdeep databases.
pub(crate) fn entries_with_sizes(
    manifest: &Manifest,
    format: DatabaseFormat,
) -> HashMap<PathBuf, EntryWithSize> {
    manifest
        .entries
        .iter()
        .filter_map(|entry| {
            let digest = entry.digests.iter().min_by_key(|digest| digest.algorithm)?;
            Some((
                entry.relative_path.clone(),
                EntryWithSize {
                    hash: digest.to_hex(),
                    algorithm: digest.algorithm.canonical_name().to_owned(),
                    fast_mode: entry.mode == HashMode::Sampled,
                    file_size: (format == DatabaseFormat::Hashdeep).then_some(entry.size),
                },
            ))
        })
        .collect()
}

type PathEntry<'a> = (&'a PathBuf, &'a EntryWithSize);

/// Find duplicate files: the same digest from the same algorithm and mode
/// under different paths.
pub(crate) fn find_duplicates(entries: &HashMap<PathBuf, EntryWithSize>) -> Vec<DuplicateGroup> {
    // Group paths by digest, algorithm, and mode
    let mut groups: BTreeMap<(&str, &str, bool), Vec<PathEntry<'_>>> = BTreeMap::new();
    for (path, entry) in entries {
        groups
            .entry((&entry.hash, &entry.algorithm, entry.fast_mode))
            .or_default()
            .push((path, entry));
    }

    // Filter to only groups with duplicates
    let mut duplicates: Vec<DuplicateGroup> = groups
        .into_iter()
        .filter(|(_, items)| items.len() > 1)
        .map(|((hash, _, _), mut items)| {
            items.sort_by(|a, b| a.0.cmp(b.0));
            let count = items.len();
            let file_size = items.first().and_then(|(_, e)| e.file_size);
            let wasted_space = file_size.map(|s| s.saturating_mul(count as u64 - 1));

            DuplicateGroup {
                hash: hash.to_owned(),
                paths: items.into_iter().map(|(p, _)| p.clone()).collect(),
                count,
                file_size,
                wasted_space,
            }
        })
        .collect();

    // Sort by wasted space (descending) then by hash
    duplicates.sort_by(|a, b| {
        b.wasted_space
            .cmp(&a.wasted_space)
            .then_with(|| a.hash.cmp(&b.hash))
            .then_with(|| a.paths.cmp(&b.paths))
    });

    duplicates
}
