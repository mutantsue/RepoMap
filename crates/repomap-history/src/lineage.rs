//! Mapping entities of one snapshot to the next.
//!
//! The cascade, from strongest to weakest evidence:
//!
//! 1. **Same identity key** (path and qualified name): `SAME`, or
//!    `MODIFIED` when content or fingerprints differ.
//! 2. **Git rename hints** between the two commits, when both are commits:
//!    the file is `RENAMED` or `MOVED`, high from 80% similarity, medium
//!    below.
//!    Then **files with identical content**: one candidate is a `RENAMED` (same
//!    directory) or `MOVED` file; several are `AMBIGUOUS`. A file that still
//!    exists at its old path is never matched again, so copies are `ADDED`,
//!    not moves.
//! 3. **Files sharing declarations** (by body fingerprint): several old
//!    files that each land mostly in one new file are `MERGED`; a unique
//!    best match sharing at least half of the declarations is a rename or
//!    move (medium); an old file whose declarations spread over several new
//!    files is `SPLIT`.
//! 4. **Symbols**: follow their file's move; otherwise an identical body
//!    (`RENAMED` in place, `MOVED` elsewhere; `AMBIGUOUS` if several); then a
//!    unique same qualified name in another file (`MOVED`, medium).
//! 5. Everything left is `DELETED` or `ADDED`.
//!
//! Renames and moves with high or exact confidence keep the entity id (the
//! result's aliases); medium and low ones are recorded but start a new
//! entity, so uncertain lineage never silently merges histories.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use repomap_core::{Confidence, ContentHash, EntityKind, LineageRelation, SymbolKind};
use repomap_storage::{EntityRecord, LineageRecord, StoredEntity};

use crate::git::RenameHint;

/// Version of these rules; stored with every link.
pub const ALGORITHM_VERSION: u32 = 1;

/// The fields lineage looks at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Identity key.
    pub key: String,
    /// Entity kind.
    pub kind: EntityKind,
    /// Symbol kind.
    pub symbol_kind: Option<SymbolKind>,
    /// Short name.
    pub name: String,
    /// Qualified name.
    pub qualified_name: String,
    /// File path.
    pub path: Option<PathBuf>,
    /// Content hash (files).
    pub content_hash: Option<ContentHash>,
    /// Declaration fingerprint (symbols).
    pub decl_fingerprint: Option<ContentHash>,
    /// Body fingerprint (symbols).
    pub body_fingerprint: Option<ContentHash>,
}

impl From<&EntityRecord> for Item {
    fn from(e: &EntityRecord) -> Self {
        Self {
            key: e.key.clone(),
            kind: e.kind,
            symbol_kind: e.symbol_kind,
            name: e.name.clone(),
            qualified_name: e.qualified_name.clone(),
            path: e.path.clone(),
            content_hash: e.content_hash,
            decl_fingerprint: e.decl_fingerprint,
            body_fingerprint: e.body_fingerprint,
        }
    }
}

impl From<&StoredEntity> for Item {
    fn from(e: &StoredEntity) -> Self {
        Self {
            key: e.key.clone(),
            kind: e.kind,
            symbol_kind: e.symbol_kind,
            name: e.name.clone(),
            qualified_name: e.qualified_name.clone(),
            path: e.path.clone(),
            content_hash: e.content_hash,
            decl_fingerprint: e.decl_fingerprint,
            body_fingerprint: e.body_fingerprint,
        }
    }
}

impl Item {
    fn is_file(&self) -> bool {
        self.kind == EntityKind::File
    }

    fn changed(&self, other: &Self) -> bool {
        self.content_hash != other.content_hash
            || self.decl_fingerprint != other.decl_fingerprint
            || self.body_fingerprint != other.body_fingerprint
            || self.symbol_kind != other.symbol_kind
    }
}

/// Lineage between two snapshots.
#[derive(Debug, Clone, Default)]
pub struct Lineage {
    /// Every relation except `SAME`.
    pub links: Vec<LineageRecord>,
    /// New key → old key for entities that keep their id.
    pub aliases: HashMap<String, String>,
}

impl Lineage {
    /// Links with a given relation.
    pub fn with(&self, relation: LineageRelation) -> impl Iterator<Item = &LineageRecord> {
        self.links.iter().filter(move |l| l.relation == relation)
    }
}

fn place_relation(old: Option<&Path>, new: Option<&Path>) -> LineageRelation {
    match (old.and_then(Path::parent), new.and_then(Path::parent)) {
        (Some(a), Some(b)) if a == b => LineageRelation::Renamed,
        _ => LineageRelation::Moved,
    }
}

struct Mapper<'a> {
    old: BTreeMap<&'a str, &'a Item>,
    new: BTreeMap<&'a str, &'a Item>,
    /// old key → new key.
    matched: HashMap<&'a str, &'a str>,
    taken: HashSet<&'a str>,
    /// Old keys accounted for without a single successor.
    settled: HashSet<&'a str>,
    out: Lineage,
}

impl<'a> Mapper<'a> {
    fn link(
        &mut self,
        from: Option<&'a str>,
        to: Option<&'a str>,
        relation: LineageRelation,
        confidence: Confidence,
        evidence: String,
        candidates: Vec<(String, f64)>,
    ) {
        if let (Some(f), Some(t)) = (from, to) {
            self.matched.insert(f, t);
            self.taken.insert(t);
            if matches!(relation, LineageRelation::Renamed | LineageRelation::Moved)
                && matches!(confidence, Confidence::Exact | Confidence::High)
            {
                self.out.aliases.insert(t.to_owned(), f.to_owned());
            }
        }
        if relation != LineageRelation::Same {
            self.out.links.push(LineageRecord {
                from: from.map(str::to_owned),
                to: to.map(str::to_owned),
                relation,
                confidence,
                evidence,
                candidates,
            });
        }
    }

    fn open_old(&self, files: bool) -> Vec<&'a Item> {
        self.old
            .values()
            .filter(|i| i.is_file() == files)
            .filter(|i| {
                !self.matched.contains_key(i.key.as_str()) && !self.settled.contains(i.key.as_str())
            })
            .copied()
            .collect()
    }

    fn open_new(&self, files: bool) -> Vec<&'a Item> {
        self.new
            .values()
            .filter(|i| i.is_file() == files && !self.taken.contains(i.key.as_str()))
            .copied()
            .collect()
    }
}

/// Body fingerprints of the symbols declared in each file.
fn bodies_by_file<'a>(
    items: impl Iterator<Item = &'a Item>,
) -> HashMap<&'a Path, HashSet<ContentHash>> {
    let mut out: HashMap<&Path, HashSet<ContentHash>> = HashMap::new();
    for item in items {
        if let (false, Some(path), Some(body)) =
            (item.is_file(), item.path.as_deref(), item.body_fingerprint)
        {
            out.entry(path).or_default().insert(body);
        }
    }
    out
}

/// Maps `old` entities to `new` ones.
pub fn map(old: &[Item], new: &[Item]) -> Lineage {
    map_with_hints(old, new, &[])
}

/// Maps `old` entities to `new` ones, using Git's rename detection between
/// the two commits as additional evidence for files.
#[allow(clippy::too_many_lines)]
pub fn map_with_hints(old: &[Item], new: &[Item], hints: &[RenameHint]) -> Lineage {
    let mut m = Mapper {
        old: old.iter().map(|i| (i.key.as_str(), i)).collect(),
        new: new.iter().map(|i| (i.key.as_str(), i)).collect(),
        matched: HashMap::new(),
        taken: HashSet::new(),
        settled: HashSet::new(),
        out: Lineage::default(),
    };

    // 1. Same identity key.
    let same: Vec<(&Item, &Item)> = m
        .old
        .iter()
        .filter_map(|(k, o)| m.new.get(k).map(|n| (*o, *n)))
        .collect();
    for (o, n) in same {
        let (relation, evidence) = if o.changed(n) {
            (
                LineageRelation::Modified,
                "same path and name, content changed",
            )
        } else {
            (LineageRelation::Same, "unchanged")
        };
        m.link(
            Some(&o.key),
            Some(&n.key),
            relation,
            Confidence::Exact,
            evidence.to_owned(),
            Vec::new(),
        );
    }

    // Git rename hints: Git saw the file move, with similar content.
    let old_files: HashMap<&Path, &Item> = m
        .open_old(true)
        .into_iter()
        .filter_map(|i| Some((i.path.as_deref()?, i)))
        .collect();
    let new_files: HashMap<&Path, &Item> = m
        .open_new(true)
        .into_iter()
        .filter_map(|i| Some((i.path.as_deref()?, i)))
        .collect();
    for hint in hints {
        let (Some(o), Some(n)) = (
            old_files.get(hint.from.as_path()),
            new_files.get(hint.to.as_path()),
        ) else {
            continue;
        };
        if m.matched.contains_key(o.key.as_str()) || m.taken.contains(n.key.as_str()) {
            continue;
        }
        let confidence = if hint.similarity >= 0.8 {
            Confidence::High
        } else {
            Confidence::Medium
        };
        let relation = place_relation(o.path.as_deref(), n.path.as_deref());
        let percent = (hint.similarity * 100.0).floor();
        m.link(
            Some(&o.key),
            Some(&n.key),
            relation,
            confidence,
            format!("git rename ({percent}% similar)"),
            Vec::new(),
        );
    }

    // 2. Files with identical content.
    let mut by_hash: HashMap<ContentHash, Vec<&Item>> = HashMap::new();
    for n in m.open_new(true) {
        if let Some(hash) = n.content_hash {
            by_hash.entry(hash).or_default().push(n);
        }
    }
    for o in m.open_old(true) {
        let Some(hash) = o.content_hash else { continue };
        let candidates: Vec<&Item> = by_hash
            .get(&hash)
            .into_iter()
            .flatten()
            .filter(|n| !m.taken.contains(n.key.as_str()))
            .copied()
            .collect();
        match candidates.as_slice() {
            [] => {}
            [n] => {
                let relation = place_relation(o.path.as_deref(), n.path.as_deref());
                m.link(
                    Some(&o.key),
                    Some(&n.key),
                    relation,
                    Confidence::High,
                    "identical content".to_owned(),
                    Vec::new(),
                );
            }
            several => {
                let list = several.iter().map(|n| (n.key.clone(), 1.0)).collect();
                m.link(
                    Some(&o.key),
                    None,
                    LineageRelation::Ambiguous,
                    Confidence::Low,
                    format!("identical content in {} new files", several.len()),
                    list,
                );
                m.settled.insert(&o.key);
            }
        }
    }

    // 3. Files sharing declarations.
    let old_bodies = bodies_by_file(old.iter());
    let new_bodies = bodies_by_file(new.iter());
    let score = |a: &HashSet<ContentHash>, b: &HashSet<ContentHash>| -> f64 {
        let shared = a.intersection(b).count();
        if shared == 0 {
            0.0
        } else {
            shared as f64 / a.len().max(b.len()) as f64
        }
    };
    // Merge: several old files land in one new file.
    for n in m.open_new(true) {
        let Some(b) = n.path.as_deref().and_then(|p| new_bodies.get(p)) else {
            continue;
        };
        let sources: Vec<&Item> = m
            .open_old(true)
            .into_iter()
            .filter(|o| {
                o.path
                    .as_deref()
                    .and_then(|p| old_bodies.get(p))
                    .is_some_and(|a| a.intersection(b).count() * 2 >= a.len())
            })
            .collect();
        if sources.len() >= 2 {
            for o in sources {
                m.out.links.push(LineageRecord {
                    from: Some(o.key.clone()),
                    to: Some(n.key.clone()),
                    relation: LineageRelation::Merged,
                    confidence: Confidence::Medium,
                    evidence: "declarations merged into one file".to_owned(),
                    candidates: Vec::new(),
                });
                m.settled.insert(&o.key);
            }
            m.taken.insert(&n.key);
        }
    }

    for o in m.open_old(true) {
        let Some(a) = o.path.as_deref().and_then(|p| old_bodies.get(p)) else {
            continue;
        };
        let mut ranked: Vec<(f64, &Item)> = m
            .open_new(true)
            .into_iter()
            .filter_map(|n| {
                let b = n.path.as_deref().and_then(|p| new_bodies.get(p))?;
                let s = score(a, b);
                (s > 0.0).then_some((s, n))
            })
            .collect();
        ranked.sort_by(|x, y| y.0.total_cmp(&x.0).then_with(|| x.1.key.cmp(&y.1.key)));
        if let Some(&(best, n)) = ranked.first()
            && best >= 0.5
            && ranked.get(1).is_none_or(|second| second.0 < best)
        {
            let relation = place_relation(o.path.as_deref(), n.path.as_deref());
            let shared = (best
                * a.len()
                    .max(new_bodies[n.path.as_deref().unwrap_or(Path::new(""))].len())
                    as f64)
                .round();
            m.link(
                Some(&o.key),
                Some(&n.key),
                relation,
                Confidence::Medium,
                format!("{shared} declarations unchanged"),
                Vec::new(),
            );
            continue;
        }
        // Split: declarations spread over several new files.
        let targets: Vec<(String, f64, usize)> = ranked
            .iter()
            .map(|(_, n)| {
                let b = &new_bodies[n.path.as_deref().unwrap_or(Path::new(""))];
                let covered = a.intersection(b).count();
                (n.key.clone(), covered as f64 / a.len() as f64, covered)
            })
            .collect();
        let covered: usize = targets.iter().map(|t| t.2).sum();
        if targets.len() >= 2 && covered * 2 >= a.len() {
            let to = targets
                .iter()
                .max_by(|x, y| x.1.total_cmp(&y.1).then_with(|| y.0.cmp(&x.0)))
                .map(|t| t.0.clone());
            let to = to.and_then(|k| m.new.get_key_value(k.as_str()).map(|(k, _)| *k));
            m.out.links.push(LineageRecord {
                from: Some(o.key.clone()),
                to: to.map(str::to_owned),
                relation: LineageRelation::Split,
                confidence: Confidence::Medium,
                evidence: format!("declarations moved to {} files", targets.len()),
                candidates: targets.into_iter().map(|(k, s, _)| (k, s)).collect(),
            });
            m.settled.insert(&o.key);
        }
    }
    // 4. Symbols.
    let file_moves: HashMap<PathBuf, PathBuf> = m
        .matched
        .iter()
        .filter_map(|(o, n)| {
            let (o, n) = (m.old[o], m.new[n]);
            if o.is_file() && n.is_file() {
                Some((o.path.clone()?, n.path.clone()?))
            } else {
                None
            }
        })
        .collect();
    let mut new_by_body: HashMap<(ContentHash, Option<SymbolKind>), Vec<&Item>> = HashMap::new();
    let mut new_by_place: HashMap<(PathBuf, &str, Option<SymbolKind>), &Item> = HashMap::new();
    let mut new_by_qualified: HashMap<(&str, Option<SymbolKind>), Vec<&Item>> = HashMap::new();
    for n in m.open_new(false) {
        if let Some(body) = n.body_fingerprint {
            new_by_body
                .entry((body, n.symbol_kind))
                .or_default()
                .push(n);
        }
        if let Some(path) = &n.path {
            new_by_place.insert((path.clone(), n.qualified_name.as_str(), n.symbol_kind), n);
        }
        new_by_qualified
            .entry((n.qualified_name.as_str(), n.symbol_kind))
            .or_default()
            .push(n);
    }
    for o in m.open_old(false) {
        // a. The file moved; the symbol moved with it.
        let moved_path = o.path.as_ref().and_then(|p| file_moves.get(p));
        if let Some(path) = moved_path
            && let Some(n) = new_by_place
                .get(&(path.clone(), o.qualified_name.as_str(), o.symbol_kind))
                .copied()
                .filter(|n| !m.taken.contains(n.key.as_str()))
        {
            let relation = if o.changed(n) || o.path != n.path {
                LineageRelation::Moved
            } else {
                LineageRelation::Same
            };
            m.link(
                Some(&o.key),
                Some(&n.key),
                relation,
                Confidence::High,
                "followed its file".to_owned(),
                Vec::new(),
            );
            continue;
        }
        // b. Identical body.
        if let Some(body) = o.body_fingerprint {
            let candidates: Vec<&Item> = new_by_body
                .get(&(body, o.symbol_kind))
                .into_iter()
                .flatten()
                .copied()
                .filter(|n| !m.taken.contains(n.key.as_str()))
                .collect();
            let home = moved_path.or(o.path.as_ref());
            let local: Vec<&Item> = candidates
                .iter()
                .filter(|n| n.path.as_ref() == home)
                .copied()
                .collect();
            let pick = match (local.as_slice(), candidates.as_slice()) {
                ([n], _) | ([], [n]) => Some(*n),
                _ => None,
            };
            if let Some(n) = pick {
                let relation = if n.path.as_ref() == home {
                    LineageRelation::Renamed
                } else {
                    LineageRelation::Moved
                };
                m.link(
                    Some(&o.key),
                    Some(&n.key),
                    relation,
                    Confidence::High,
                    "identical body".to_owned(),
                    Vec::new(),
                );
                continue;
            }
            if candidates.len() > 1 {
                let list = candidates.iter().map(|n| (n.key.clone(), 1.0)).collect();
                m.link(
                    Some(&o.key),
                    None,
                    LineageRelation::Ambiguous,
                    Confidence::Low,
                    format!("identical body in {} declarations", candidates.len()),
                    list,
                );
                m.settled.insert(&o.key);
                continue;
            }
        }
        // c. Same qualified name elsewhere.
        let elsewhere: Vec<&Item> = new_by_qualified
            .get(&(o.qualified_name.as_str(), o.symbol_kind))
            .into_iter()
            .flatten()
            .copied()
            .filter(|n| !m.taken.contains(n.key.as_str()))
            .collect();
        if let [n] = elsewhere.as_slice() {
            m.link(
                Some(&o.key),
                Some(&n.key),
                LineageRelation::Moved,
                Confidence::Medium,
                "same qualified name in another file".to_owned(),
                Vec::new(),
            );
        }
    }

    // 5. Leftovers.
    for o in m.open_old(true).into_iter().chain(m.open_old(false)) {
        m.out.links.push(LineageRecord {
            from: Some(o.key.clone()),
            to: None,
            relation: LineageRelation::Deleted,
            confidence: Confidence::High,
            evidence: "no matching entity".to_owned(),
            candidates: Vec::new(),
        });
    }
    for n in m.open_new(true).into_iter().chain(m.open_new(false)) {
        m.out.links.push(LineageRecord {
            from: None,
            to: Some(n.key.clone()),
            relation: LineageRelation::Added,
            confidence: Confidence::High,
            evidence: "no matching entity".to_owned(),
            candidates: Vec::new(),
        });
    }
    m.out
}

#[cfg(test)]
mod tests;
