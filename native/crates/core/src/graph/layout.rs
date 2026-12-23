use super::{GraphStore, GraphTips, GraphView};
use crate::ObjectId;
use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    sync::Arc,
};

const NONE: u32 = u32::MAX;
/// How many rows share one stored set of columns.
const BLOCK: usize = 256;
/// Line colours. The first belongs to the default branch.
const COLORS: u8 = 8;

/// One branch's line, from where it starts to where it joins another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphLine {
    /// Tells lines of one layout apart.
    pub id: u32,
    pub color: u8,
    pub origin: LineOrigin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineOrigin {
    /// Starts at a branch, by full reference name (`HEAD` when detached).
    Branch(Arc<str>),
    /// Starts at the merge in this row; its branch no longer exists or is not shown.
    Merge(usize),
}

impl GraphLine {
    pub fn branch(&self) -> Option<&str> {
        match &self.origin {
            LineOrigin::Branch(name) => Some(name),
            LineOrigin::Merge(_) => None,
        }
    }
}

const ENTERS: u8 = 1;
const LEAVES: u8 = 2;
const MERGE: u8 = 4;
const CUT: u8 = 8;

#[derive(Clone)]
struct Row {
    time: i64,
    column: u32,
    flags: u8,
    /// Set when lines start, join or are merged here; most rows only continue one.
    change: Option<Box<Change>>,
}

#[derive(Clone, Default)]
struct Change {
    /// The commit's own line, when it starts here.
    own: Option<Arc<GraphLine>>,
    /// Columns whose line ends at this commit.
    joins: Vec<u32>,
    /// Columns of the merged parents, with the line when it starts here.
    merges: Vec<(u32, Option<Arc<GraphLine>>)>,
}

#[derive(Clone, Default)]
struct Block {
    ids: Vec<u8>,
    rows: Vec<Row>,
    /// The lines entering the block's first row.
    lanes: Vec<(u32, Arc<GraphLine>)>,
}

/// A finished picture of the graph's first rows. Cloning and sharing it is cheap.
#[derive(Clone, Default)]
pub struct GraphLayout {
    blocks: Vec<Arc<Block>>,
    rows: usize,
    width: usize,
    columns: usize,
}

/// What one row draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphRow {
    pub column: u32,
    pub line: Arc<GraphLine>,
    pub merge: bool,
    /// The commit's line comes from the row above.
    pub enters: bool,
    /// The commit's line goes on below.
    pub leaves: bool,
    /// A parent is above: Git listed it first. Only until the final order is known.
    pub cut: bool,
    /// Lines passing by.
    pub through: Vec<(u32, Arc<GraphLine>)>,
    /// Lines that end here: branches that split off at this commit.
    pub joins: Vec<(u32, Arc<GraphLine>)>,
    /// Lines of the merged parents, and whether each starts here.
    pub merges: Vec<(u32, Arc<GraphLine>, bool)>,
}

impl GraphRow {
    /// The rightmost column in use.
    pub fn last_column(&self) -> u32 {
        self.through
            .iter()
            .chain(&self.joins)
            .map(|(column, _)| *column)
            .chain(self.merges.iter().map(|(column, _, _)| *column))
            .fold(self.column, u32::max)
    }
}

impl GraphLayout {
    pub fn len(&self) -> usize {
        self.rows
    }

    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    /// How many columns the widest row needs.
    pub fn columns(&self) -> usize {
        self.columns
    }

    fn at(&self, row: usize) -> Option<(&Block, usize)> {
        (row < self.rows).then(|| (&*self.blocks[row / BLOCK], row % BLOCK))
    }

    pub fn id(&self, row: usize) -> Option<ObjectId> {
        self.at(row)
            .map(|(block, row)| ObjectId::from_raw(&block.ids[row * self.width..][..self.width]))
    }

    pub fn time(&self, row: usize) -> Option<i64> {
        self.at(row).map(|(block, row)| block.rows[row].time)
    }

    pub fn is_merge(&self, row: usize) -> bool {
        self.at(row)
            .is_some_and(|(block, row)| block.rows[row].flags & MERGE != 0)
    }

    /// The row showing a commit.
    pub fn find(&self, id: &ObjectId) -> Option<usize> {
        let raw = id.raw();
        let id = &raw[..self.width];
        self.blocks.iter().enumerate().find_map(|(index, block)| {
            block
                .ids
                .chunks_exact(self.width)
                .position(|candidate| candidate == id)
                .map(|row| index * BLOCK + row)
        })
    }

    /// The lines of some rows, worked out from the nearest stored columns.
    pub fn lines(&self, rows: Range<usize>) -> Vec<GraphRow> {
        let rows = rows.start..rows.end.min(self.rows);
        let mut lines = Vec::with_capacity(rows.len());
        if rows.is_empty() {
            return lines;
        }
        let blocks = rows.start / BLOCK..rows.end.div_ceil(BLOCK);
        for (index, block) in blocks.clone().zip(&self.blocks[blocks]) {
            let mut lanes: BTreeMap<u32, Arc<GraphLine>> = block.lanes.iter().cloned().collect();
            for (offset, row) in block.rows.iter().enumerate() {
                let position = index * BLOCK + offset;
                if position >= rows.end {
                    break;
                }
                let line = row.apply(&mut lanes, rows.contains(&position));
                lines.extend(line);
            }
        }
        lines
    }
}

impl Row {
    /// Moves the lines past this row, and describes the row when it is wanted.
    fn apply(&self, lanes: &mut BTreeMap<u32, Arc<GraphLine>>, wanted: bool) -> Option<GraphRow> {
        let change = self.change.as_deref();
        if let Some(line) = change.and_then(|change| change.own.as_ref()) {
            lanes.insert(self.column, line.clone());
        }
        let line = lanes.get(&self.column)?.clone();
        let mut joins = Vec::new();
        for column in change.map_or(&[][..], |change| &change.joins) {
            if let Some(line) = lanes.remove(column) {
                joins.push((*column, line));
            }
        }
        let through = if wanted {
            lanes
                .iter()
                .filter(|(column, _)| **column != self.column)
                .map(|(column, line)| (*column, line.clone()))
                .collect()
        } else {
            Vec::new()
        };
        if self.flags & LEAVES == 0 {
            lanes.remove(&self.column);
        }
        let mut merges = Vec::new();
        for (column, line) in change.map_or(&[][..], |change| &change.merges) {
            if let Some(line) = line {
                lanes.insert(*column, line.clone());
            }
            if let Some(merged) = lanes.get(column) {
                merges.push((*column, merged.clone(), line.is_some()));
            }
        }
        wanted.then_some(GraphRow {
            column: self.column,
            line,
            merge: self.flags & MERGE != 0,
            enters: self.flags & ENTERS != 0,
            leaves: self.flags & LEAVES != 0,
            cut: self.flags & CUT != 0,
            through,
            joins,
            merges,
        })
    }
}

/// Shown, because a branch in view reaches it.
const WANTED: u8 = 1;
/// Its place in the order has come.
const PASSED: u8 = 2;
const DRAWN: u8 = 4;
/// The default or current branch contains it.
const CONTAINED: u8 = 8;

struct Lane {
    line: Arc<GraphLine>,
    /// False for a column kept free for a branch whose tip has not come yet.
    drawn: bool,
}

/// Gives commits their columns, one after another, so the graph can grow while it is read.
pub struct GraphLayouter {
    hide_merged: bool,
    tips: HashMap<u32, (Arc<str>, bool)>,
    marks: Vec<u8>,
    /// The commit each column's line is going to; `NONE` for a free column.
    targets: Vec<u32>,
    lanes: Vec<Option<Lane>>,
    blocks: Vec<Arc<Block>>,
    open: Block,
    lines: u32,
    /// How many commits of the store's order are laid out.
    taken: usize,
    width: usize,
    columns: usize,
}

impl GraphLayouter {
    pub fn new(store: &mut GraphStore, tips: &GraphTips, view: GraphView) -> Self {
        let mut layouter = Self {
            hide_merged: view.hide_merged,
            tips: HashMap::new(),
            marks: Vec::new(),
            targets: Vec::new(),
            lanes: Vec::new(),
            blocks: Vec::new(),
            open: Block::default(),
            lines: 0,
            taken: 0,
            columns: 0,
            width: store.format().width(),
        };
        let mut first = Vec::new();
        for (name, id) in tips.selected(view.scope) {
            let number = store.name(&id.raw());
            let main = tips.default.as_deref() == Some(name)
                || tips.branch.as_deref() == Some(name)
                || name == "HEAD";
            layouter
                .tips
                .entry(number)
                .and_modify(|tip| tip.1 |= main)
                .or_insert_with(|| (name.into(), main));
            if main && !first.contains(&number) {
                first.push(number);
            }
        }
        // The default branch takes the first column and the current one the next, wherever
        // their tips turn up.
        for number in first {
            let is_default =
                tips.default.as_deref() == layouter.tips.get(&number).map(|(name, _)| &**name);
            let mut line = layouter.line(store, number, layouter.targets.len(), 0);
            if is_default {
                line.color = 0;
            }
            let line = Arc::new(line);
            layouter.targets.push(number);
            layouter.lanes.push(Some(Lane { line, drawn: false }));
        }
        layouter
    }

    /// Lays out the commits added to the store since the last call.
    pub fn extend(&mut self, store: &GraphStore) {
        self.extend_by(store, usize::MAX);
    }

    /// Lays out up to `commits` more. Returns whether there are others.
    pub fn extend_by(&mut self, store: &GraphStore, commits: usize) -> bool {
        self.marks.resize(store.numbers(), 0);
        let end = self.taken.saturating_add(commits);
        while self.taken < end
            && let Some(&commit) = store.order().get(self.taken)
        {
            self.taken += 1;
            let mark = self.marks[commit as usize] | PASSED;
            self.marks[commit as usize] = mark;
            if let Some((_, main)) = self.tips.get(&commit) {
                if *main {
                    self.marks[commit as usize] |= WANTED | CONTAINED;
                } else if !self.hide_merged || mark & CONTAINED == 0 {
                    self.marks[commit as usize] |= WANTED;
                }
            }
            if self.marks[commit as usize] & CONTAINED != 0 {
                for &parent in store.parents(commit) {
                    self.marks[parent as usize] |= CONTAINED;
                }
            }
            // A commit listed before its first child waits for that child.
            let mut ready = vec![commit];
            while let Some(commit) = ready.pop() {
                if self.marks[commit as usize] & (WANTED | PASSED | DRAWN) != WANTED | PASSED {
                    continue;
                }
                self.draw(store, commit);
                for &parent in self.followed(store, commit).iter().rev() {
                    self.marks[parent as usize] |= WANTED;
                    ready.push(parent);
                }
            }
        }
        self.taken < store.len()
    }

    pub fn snapshot(&self) -> GraphLayout {
        let mut blocks = self.blocks.clone();
        if !self.open.rows.is_empty() {
            blocks.push(Arc::new(self.open.clone()));
        }
        GraphLayout {
            rows: self.rows(),
            blocks,
            width: self.width,
            columns: self.columns,
        }
    }

    fn rows(&self) -> usize {
        self.blocks.len() * BLOCK + self.open.rows.len()
    }

    fn followed<'a>(&self, store: &'a GraphStore, commit: u32) -> &'a [u32] {
        let parents = store.parents(commit);
        &parents[..parents
            .len()
            .min(if self.hide_merged { 1 } else { usize::MAX })]
    }

    fn draw(&mut self, store: &GraphStore, commit: u32) {
        let row = self.rows();
        if self.open.rows.is_empty() {
            self.open.lanes = self
                .lanes
                .iter()
                .enumerate()
                .filter_map(|(column, lane)| {
                    let lane = lane.as_ref().filter(|lane| lane.drawn)?;
                    Some((column as u32, lane.line.clone()))
                })
                .collect();
        }
        self.marks[commit as usize] |= DRAWN;
        let mut change = Change::default();
        let mut flags = 0;
        let mut own = None;
        for column in 0..self.targets.len() {
            if self.targets[column] != commit {
                continue;
            }
            let drawn = self.lanes[column].as_ref().is_some_and(|lane| lane.drawn);
            if own.is_none() {
                own = Some(column);
                flags |= if drawn { ENTERS } else { 0 };
            } else {
                if drawn {
                    change.joins.push(column as u32);
                }
                self.free(column);
            }
        }
        let column = own.unwrap_or_else(|| self.allocate(store, commit, row));
        if let Some(lane) = self.lanes[column].as_mut()
            && !std::mem::replace(&mut lane.drawn, true)
        {
            change.own = Some(lane.line.clone());
        }
        let parents = self.followed(store, commit);
        flags |= if store.parents(commit).len() > 1 {
            MERGE
        } else {
            0
        };
        match parents.first() {
            Some(&parent) if self.marks[parent as usize] & DRAWN == 0 => {
                self.targets[column] = parent;
                flags |= LEAVES;
            }
            parent => {
                flags |= if parent.is_some() { CUT } else { 0 };
                self.free(column);
            }
        }
        for &parent in parents.iter().skip(1) {
            if self.marks[parent as usize] & DRAWN != 0 {
                flags |= CUT;
                continue;
            }
            let existing = self.targets.iter().position(|target| *target == parent);
            // The same commit given twice as a parent is already connected.
            if existing == Some(column) {
                continue;
            }
            let merged = existing.unwrap_or_else(|| self.allocate(store, parent, row));
            if let Some(lane) = self.lanes[merged].as_mut() {
                let starts = !std::mem::replace(&mut lane.drawn, true);
                change
                    .merges
                    .push((merged as u32, starts.then(|| lane.line.clone())));
            }
        }
        self.columns = self.columns.max(self.lanes.len());
        while self.lanes.last().is_some_and(Option::is_none) {
            self.lanes.pop();
            self.targets.pop();
        }
        self.open.ids.extend_from_slice(store.id(commit));
        self.open.rows.push(Row {
            time: store.time(commit),
            column: column as u32,
            flags,
            change: (change.own.is_some() || !change.joins.is_empty() || !change.merges.is_empty())
                .then(|| Box::new(change)),
        });
        if self.open.rows.len() == BLOCK {
            self.blocks.push(Arc::new(std::mem::take(&mut self.open)));
        }
    }

    fn free(&mut self, column: usize) {
        self.targets[column] = NONE;
        self.lanes[column] = None;
    }

    /// Takes the first free column for a line going to `commit`.
    fn allocate(&mut self, store: &GraphStore, commit: u32, row: usize) -> usize {
        let column = self
            .targets
            .iter()
            .position(|target| *target == NONE)
            .unwrap_or_else(|| {
                self.targets.push(NONE);
                self.lanes.push(None);
                self.targets.len() - 1
            });
        let line = self.line(store, commit, column, row);
        self.targets[column] = commit;
        self.lanes[column] = Some(Lane {
            line: Arc::new(line),
            drawn: false,
        });
        column
    }

    /// A line whose colour follows its branch name, or the commit it starts at, so it stays the
    /// same after a refresh. Colours of lines nearby are avoided.
    fn line(&mut self, store: &GraphStore, commit: u32, column: usize, row: usize) -> GraphLine {
        let (origin, seed) = match self.tips.get(&commit) {
            Some((name, _)) => (LineOrigin::Branch(name.clone()), name.as_bytes()),
            None => (LineOrigin::Merge(row), store.id(commit)),
        };
        let seed = seed.iter().fold(0xcbf2_9ce4_8422_2325, |hash: u64, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
        });
        // Three columns either way never hold all seven colours.
        let taken = |color: u8| {
            (column.saturating_sub(3)..=column + 3)
                .filter(|near| *near != column)
                .filter_map(|near| self.lanes.get(near)?.as_ref())
                .any(|lane| lane.line.color == color)
        };
        let others = COLORS - 1;
        let first = (seed % u64::from(others)) as u8;
        let color = (0..others)
            .map(|step| 1 + (first + step) % others)
            .find(|color| !taken(*color))
            .unwrap_or(1 + first);
        self.lines += 1;
        GraphLine {
            id: self.lines,
            color,
            origin,
        }
    }
}
