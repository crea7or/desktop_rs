//! The branch graph: which commits exist and how they connect ([`GraphStore`]), the columns and
//! lines they are drawn with ([`GraphLayout`]), and the run that reads them in parts
//! ([`run_graph`]). Nothing here knows about Git's command line or the interface.

mod layout;
mod run;
mod store;
#[cfg(test)]
mod tests;

pub use layout::{GraphLayout, GraphLayouter, GraphLine, GraphRow, LineOrigin};
pub use run::*;
pub use store::GraphStore;

use crate::{ObjectFormat, ObjectId};

/// An object id as bytes, zero-padded for SHA-1.
pub type RawId = [u8; 32];

impl ObjectFormat {
    /// How many bytes an id has.
    pub fn width(self) -> usize {
        match self {
            Self::Sha1 => 20,
            Self::Sha256 => 32,
        }
    }
}

impl ObjectId {
    pub fn raw(&self) -> RawId {
        parse_raw(self.as_str().as_bytes()).unwrap_or_default()
    }

    /// The id for `bytes`, whose length must be the format's.
    pub fn from_raw(bytes: &[u8]) -> Self {
        use std::fmt::Write as _;
        let mut text = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            let _ = write!(text, "{byte:02x}");
        }
        Self::from_hex(text)
    }
}

/// Reads a full hexadecimal id.
pub fn parse_raw(text: &[u8]) -> Option<RawId> {
    let digit = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
    if !matches!(text.len(), 40 | 64) {
        return None;
    }
    let mut id = RawId::default();
    for (byte, pair) in id.iter_mut().zip(text.as_chunks::<2>().0) {
        *byte = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(id)
}

/// Commits as Git lists them: their dates and the ids of each commit and its parents.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GraphPart {
    /// Commit date in Unix seconds and the number of parents.
    commits: Vec<(i64, u32)>,
    /// Each commit's id followed by its parents'.
    ids: Vec<RawId>,
}

impl GraphPart {
    pub fn push(&mut self, time: i64, id: RawId, parents: impl IntoIterator<Item = RawId>) {
        self.ids.push(id);
        let first = self.ids.len();
        self.ids.extend(parents);
        self.commits.push((time, (self.ids.len() - first) as u32));
    }

    pub fn len(&self) -> usize {
        self.commits.len()
    }

    pub fn is_empty(&self) -> bool {
        self.commits.is_empty()
    }

    pub fn commits(&self) -> impl Iterator<Item = (i64, &RawId, &[RawId])> {
        let mut rest = self.ids.as_slice();
        self.commits.iter().map(move |&(time, parents)| {
            let (commit, tail) = rest.split_at(1 + parents as usize);
            rest = tail;
            (time, &commit[0], &commit[1..])
        })
    }
}

/// Which branches the graph starts from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GraphScope {
    CurrentAndDefault,
    #[default]
    Local,
    All,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GraphView {
    pub scope: GraphScope,
    /// Follows first parents only, and leaves out branches the default or current branch
    /// already contains.
    pub hide_merged: bool,
}

/// The branches at one moment. Every read of a run starts from these ids, so a branch that moves
/// meanwhile cannot mix two states.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphTips {
    pub format: ObjectFormat,
    pub head: Option<ObjectId>,
    /// The checked-out branch's full reference name; `None` when HEAD is detached.
    pub branch: Option<String>,
    /// The default branch's full reference name.
    pub default: Option<String>,
    /// Local and remote branches by full reference name, local ones first.
    pub branches: Vec<(String, ObjectId)>,
    /// Identifies what can change a commit's parents: the shallow boundary and replace refs.
    pub boundary: Vec<u8>,
}

impl GraphTips {
    /// The branches in `scope`: the default first, then the current one, then the others.
    pub fn selected(&self, scope: GraphScope) -> Vec<(&str, &ObjectId)> {
        let named = |name: &Option<String>| {
            let name = name.as_deref()?;
            self.branches
                .iter()
                .find(|(branch, _)| branch == name)
                .map(|(branch, id)| (branch.as_str(), id))
        };
        let default = named(&self.default);
        let current = named(&self.branch).or(self.head.as_ref().map(|id| ("HEAD", id)));
        let mut selected: Vec<_> = default.into_iter().chain(current).collect();
        selected.extend(
            self.branches
                .iter()
                .filter(|(name, _)| match scope {
                    GraphScope::CurrentAndDefault => false,
                    GraphScope::Local => name.starts_with("refs/heads/"),
                    GraphScope::All => true,
                })
                .map(|(name, id)| (name.as_str(), id)),
        );
        let mut names = std::collections::HashSet::new();
        selected.retain(|(name, _)| names.insert(*name));
        selected
    }

    /// Every commit a branch or HEAD points at.
    fn roots(&self) -> impl Iterator<Item = RawId> {
        self.branches
            .iter()
            .map(|(_, id)| id)
            .chain(&self.head)
            .map(ObjectId::raw)
    }
}
