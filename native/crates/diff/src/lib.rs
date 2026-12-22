use std::{fmt, ops::Range, sync::Arc};

mod highlight;
mod lexical;
mod patch;
pub use highlight::{Highlights, Syntax};
pub use patch::{PatchError, PatchPlan};

pub const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_LINES: usize = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Context,
    Added,
    Removed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LineId {
    pub file: usize,
    pub hunk: usize,
    pub line: usize,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub kind: Kind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub no_newline: bool,
    bytes: Range<usize>,
}

#[derive(Clone, Copy, Debug)]
struct Span {
    start: u32,
    count: u32,
}

impl Span {
    fn before(self) -> u32 {
        self.start - u32::from(self.count > 0)
    }
}

#[derive(Clone, Debug)]
pub struct Hunk {
    header: Range<usize>,
    old: Span,
    new: Span,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug)]
pub struct File {
    pub binary: bool,
    pub hunks: Vec<Hunk>,
    header: Vec<Range<usize>>,
}

#[derive(Clone, Debug)]
pub struct Document {
    raw: Arc<[u8]>,
    pub files: Vec<File>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    Malformed,
    TooLarge,
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Malformed => "Git returned an incomplete or unsupported patch.",
            Self::TooLarge => "This diff exceeds the preview limit.",
        })
    }
}

impl std::error::Error for ParseError {}

#[derive(Clone, Debug)]
pub enum Row {
    Metadata {
        file: usize,
        entry: usize,
    },
    Hunk {
        file: usize,
        hunk: usize,
    },
    Lines {
        left: Option<LineId>,
        right: Option<LineId>,
    },
    /// A hunk as Git prints it with Desktop's three lines of context, cut from the wider
    /// hunk the diff was read with. `hidden` unchanged lines before it are folded away;
    /// `header` is its `@@ -old +new @@` span, absent for the fold after the last hunk.
    Section {
        first: LineId,
        hidden: usize,
        header: Option<SectionHeader>,
    },
}

/// The line spans of a [`Row::Section`]: start and count on each side, as in `@@ -a,b +c,d @@`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionHeader {
    pub old: (u32, u32),
    pub new: (u32, u32),
}

impl fmt::Display for SectionHeader {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "@@ -{},{} +{},{} @@",
            self.old.0, self.old.1, self.new.0, self.new.1
        )
    }
}

/// Desktop's context: lines kept around each change when the diff is not expanded.
const CONTEXT: usize = 3;

impl Document {
    pub fn parse(bytes: Vec<u8>) -> Result<Self, ParseError> {
        if bytes.len() > MAX_BYTES {
            return Err(ParseError::TooLarge);
        }
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            return Err(ParseError::Malformed);
        }
        let mut offset = 0;
        let mut input = bytes
            .split_inclusive(|byte| *byte == b'\n')
            .map(|line| {
                let range = offset..offset + line.len() - 1;
                offset += line.len();
                (range, &line[..line.len() - 1])
            })
            .peekable();
        let mut files = Vec::new();
        let mut total_lines = 0;
        while let Some((range, bytes)) = input.next() {
            if bytes.starts_with(b"* Unmerged path ") {
                continue;
            }
            if !bytes.starts_with(b"diff --git ") {
                return Err(ParseError::Malformed);
            }
            let mut file = File {
                binary: false,
                hunks: Vec::new(),
                header: vec![range],
            };
            while let Some((_, line)) = input.peek() {
                if line.starts_with(b"diff --git ") || line.starts_with(b"* Unmerged path ") {
                    break;
                }
                let (range, line) = input.next().ok_or(ParseError::Malformed)?;
                if line.starts_with(b"@@ ") {
                    let mut hunk = parse_hunk(range, line)?;
                    let mut old = 0;
                    let mut new = 0;
                    while old < hunk.old.count || new < hunk.new.count {
                        let (range, content) = input.next().ok_or(ParseError::Malformed)?;
                        let (prefix, _) = content.split_first().ok_or(ParseError::Malformed)?;
                        let kind = match prefix {
                            b' ' => Kind::Context,
                            b'+' => Kind::Added,
                            b'-' => Kind::Removed,
                            _ => return Err(ParseError::Malformed),
                        };
                        let left = if kind != Kind::Added {
                            if old >= hunk.old.count {
                                return Err(ParseError::Malformed);
                            }
                            let pos = hunk
                                .old
                                .start
                                .checked_add(old)
                                .ok_or(ParseError::Malformed)?;
                            old += 1;
                            Some(pos)
                        } else {
                            None
                        };
                        let right = if kind != Kind::Removed {
                            if new >= hunk.new.count {
                                return Err(ParseError::Malformed);
                            }
                            let pos = hunk
                                .new
                                .start
                                .checked_add(new)
                                .ok_or(ParseError::Malformed)?;
                            new += 1;
                            Some(pos)
                        } else {
                            None
                        };
                        let no_newline = input
                            .next_if(|(_, marker)| *marker == b"\\ No newline at end of file")
                            .is_some();
                        hunk.lines.push(Line {
                            kind,
                            old: left,
                            new: right,
                            no_newline,
                            bytes: range.start + 1..range.end,
                        });
                        total_lines += 1;
                        if total_lines > MAX_LINES {
                            return Err(ParseError::TooLarge);
                        }
                    }
                    if hunk.lines.is_empty() {
                        return Err(ParseError::Malformed);
                    }
                    file.hunks.push(hunk);
                } else if file.hunks.is_empty() && known_metadata(line) {
                    file.binary |= line.starts_with(b"Binary files ");
                    file.header.push(range);
                } else {
                    return Err(ParseError::Malformed);
                }
            }
            files.push(file);
        }
        for file in &files {
            let headers = || file.header.iter().map(|range| &bytes[range.clone()]);
            if !file.hunks.is_empty()
                && (file.binary
                    || !headers().any(|line| line.starts_with(b"--- "))
                    || !headers().any(|line| line.starts_with(b"+++ ")))
            {
                return Err(ParseError::Malformed);
            }
            let mut old_end = 0;
            let mut new_end = 0;
            for hunk in &file.hunks {
                if hunk.old.before() < old_end || hunk.new.before() < new_end {
                    return Err(ParseError::Malformed);
                }
                old_end = hunk
                    .old
                    .before()
                    .checked_add(hunk.old.count)
                    .ok_or(ParseError::Malformed)?;
                new_end = hunk
                    .new
                    .before()
                    .checked_add(hunk.new.count)
                    .ok_or(ParseError::Malformed)?;
            }
        }
        Ok(Self {
            raw: bytes.into(),
            files,
        })
    }

    pub fn raw(&self) -> &[u8] {
        &self.raw
    }

    pub fn line(&self, id: LineId) -> Option<&Line> {
        self.files
            .get(id.file)?
            .hunks
            .get(id.hunk)?
            .lines
            .get(id.line)
    }

    pub fn content(&self, line: &Line) -> &[u8] {
        &self.raw[line.bytes.clone()]
    }

    pub fn metadata(&self, file: usize, entry: usize) -> &[u8] {
        &self.raw[self.files[file].header[entry].clone()]
    }

    pub fn hunk_title(&self, file: usize, hunk: usize) -> &[u8] {
        &self.raw[self.files[file].hunks[hunk].header.clone()]
    }

    pub fn changed_lines(&self) -> impl Iterator<Item = LineId> + '_ {
        self.files.iter().enumerate().flat_map(|(file, change)| {
            change
                .hunks
                .iter()
                .enumerate()
                .flat_map(move |(hunk, data)| {
                    data.lines
                        .iter()
                        .enumerate()
                        .filter_map(move |(line, entry)| {
                            (entry.kind != Kind::Context).then_some(LineId { file, hunk, line })
                        })
                })
        })
    }

    /// Desktop's intra-line highlight: in each run of removed lines followed by added
    /// lines of the same count, the n-th removed and n-th added line are paired, and the
    /// bytes between their common prefix and common suffix are the changed part
    /// (`app/src/ui/diff/side-by-side-diff.tsx`, `changed-range.ts`). Lines of
    /// `MAX_INNER_LINE` bytes or more are left out, as Desktop does.
    pub fn inner_changes(&self) -> std::collections::HashMap<LineId, Range<usize>> {
        let mut changes = std::collections::HashMap::new();
        for (file, change) in self.files.iter().enumerate() {
            for (hunk, data) in change.hunks.iter().enumerate() {
                let mut index = 0;
                while index < data.lines.len() {
                    if data.lines[index].kind == Kind::Context {
                        index += 1;
                        continue;
                    }
                    let start = index;
                    while index < data.lines.len() && data.lines[index].kind != Kind::Context {
                        index += 1;
                    }
                    let make = |line| LineId { file, hunk, line };
                    let (removed, added): (Vec<_>, Vec<_>) =
                        (start..index).partition(|line| data.lines[*line].kind == Kind::Removed);
                    if removed.len() != added.len() {
                        continue;
                    }
                    for (old, new) in removed.into_iter().zip(added) {
                        let before = self.content(&data.lines[old]);
                        let after = self.content(&data.lines[new]);
                        if before.len() >= MAX_INNER_LINE || after.len() >= MAX_INNER_LINE {
                            continue;
                        }
                        let (left, right) = relative_changes(before, after);
                        changes.insert(make(old), left);
                        changes.insert(make(new), right);
                    }
                }
            }
        }
        changes
    }

    pub fn rows(&self, split: bool, expand: bool, hide_whitespace: bool) -> Vec<Row> {
        let mut rows = Vec::new();
        for (file, change) in self.files.iter().enumerate() {
            for (entry, range) in change.header.iter().enumerate() {
                let text = &self.raw[range.clone()];
                // Desktop shows neither the `diff --git` line nor the index and path
                // headers; mode, rename and binary notes stay.
                if !text.starts_with(b"diff --git ")
                    && !text.starts_with(b"index ")
                    && !text.starts_with(b"--- ")
                    && !text.starts_with(b"+++ ")
                {
                    rows.push(Row::Metadata { file, entry });
                }
            }
            let mut pending: Option<(LineId, usize)> = None;
            for (hunk, data) in change.hunks.iter().enumerate() {
                let make = |line| LineId { file, hunk, line };
                // Collapsed, a line shows when a change is within CONTEXT lines of it, as
                // Git's `--unified=3` would print it; each run of shown lines is a section.
                let visible = if expand {
                    vec![true; data.lines.len()]
                } else {
                    let mut visible = vec![false; data.lines.len()];
                    for (line, entry) in data.lines.iter().enumerate() {
                        if entry.kind != Kind::Context {
                            let end = (line + CONTEXT + 1).min(data.lines.len());
                            visible[line.saturating_sub(CONTEXT)..end].fill(true);
                        }
                    }
                    visible
                };
                if expand {
                    rows.push(Row::Hunk { file, hunk });
                }
                let section =
                    |rows: &mut Vec<Row>, line: usize, pending: &mut Option<(LineId, usize)>| {
                        let end = (line..data.lines.len())
                            .find(|index| !visible[*index])
                            .unwrap_or(data.lines.len());
                        let lines = &data.lines[line..end];
                        let count =
                            |kind| lines.iter().filter(|entry| entry.kind != kind).count() as u32;
                        let (old, new) = if line == 0 {
                            (data.old.start, data.new.start)
                        } else {
                            (
                                lines[0].old.unwrap_or_default(),
                                lines[0].new.unwrap_or_default(),
                            )
                        };
                        let (first, hidden) = pending.take().unwrap_or((make(line), 0));
                        rows.push(Row::Section {
                            first,
                            hidden,
                            header: Some(SectionHeader {
                                old: (old, count(Kind::Added)),
                                new: (new, count(Kind::Removed)),
                            }),
                        });
                    };
                let mut index = 0;
                while index < data.lines.len() {
                    let start = index;
                    let context = data.lines[start].kind == Kind::Context;
                    while index < data.lines.len()
                        && (data.lines[index].kind == Kind::Context) == context
                    {
                        index += 1;
                    }
                    if !expand && start == 0 && visible[0] {
                        section(&mut rows, 0, &mut pending);
                    }
                    if context {
                        for line in start..index {
                            if expand || visible[line] {
                                if !expand && line > 0 && !visible[line - 1] {
                                    section(&mut rows, line, &mut pending);
                                }
                                rows.push(Row::Lines {
                                    left: Some(make(line)),
                                    right: Some(make(line)),
                                });
                            } else {
                                let (_, hidden) = pending.get_or_insert((make(line), 0));
                                *hidden += 1;
                            }
                        }
                        continue;
                    }
                    let mut removed = Vec::new();
                    let mut added = Vec::new();
                    for (line, entry) in data.lines.iter().enumerate().take(index).skip(start) {
                        match entry.kind {
                            Kind::Removed => removed.push(make(line)),
                            Kind::Added => added.push(make(line)),
                            Kind::Context => unreachable!(),
                        }
                    }
                    let hidden = |position: usize| {
                        if !hide_whitespace {
                            return false;
                        }
                        let (Some(left), Some(right)) =
                            (removed.get(position), added.get(position))
                        else {
                            return false;
                        };
                        let content = |id| {
                            self.line(id)
                                .map(|line| (self.content(line), line.no_newline))
                        };
                        match (content(*left), content(*right)) {
                            (Some((a, end_a)), Some((b, end_b))) if end_a == end_b => a
                                .iter()
                                .filter(|byte| !byte.is_ascii_whitespace())
                                .eq(b.iter().filter(|byte| !byte.is_ascii_whitespace())),
                            _ => false,
                        }
                    };
                    if split {
                        for pair in 0..removed.len().max(added.len()) {
                            if !hidden(pair) {
                                rows.push(Row::Lines {
                                    left: removed.get(pair).copied(),
                                    right: added.get(pair).copied(),
                                });
                            }
                        }
                    } else {
                        for (pair, id) in removed.iter().enumerate() {
                            if !hidden(pair) {
                                rows.push(Row::Lines {
                                    left: Some(*id),
                                    right: None,
                                });
                            }
                        }
                        for (pair, id) in added.iter().enumerate() {
                            if !hidden(pair) {
                                rows.push(Row::Lines {
                                    left: None,
                                    right: Some(*id),
                                });
                            }
                        }
                    }
                }
            }
            if let Some((first, hidden)) = pending.take() {
                rows.push(Row::Section {
                    first,
                    hidden,
                    header: None,
                });
            }
        }
        rows
    }
}

/// Desktop's `MaxIntraLineDiffStringLength`.
const MAX_INNER_LINE: usize = 1024;

/// The changed part of two lines: what remains of each after their common prefix and
/// then their common suffix, as Desktop's `relativeChanges`. Ranges end on UTF-8
/// character boundaries.
pub fn relative_changes(before: &[u8], after: &[u8]) -> (Range<usize>, Range<usize>) {
    let mut prefix = before.iter().zip(after).take_while(|(a, b)| a == b).count();
    while prefix > 0 && (continuation(before, prefix) || continuation(after, prefix)) {
        prefix -= 1;
    }
    let room = (before.len() - prefix).min(after.len() - prefix);
    let mut suffix = before
        .iter()
        .rev()
        .zip(after.iter().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    while suffix > 0
        && (continuation(before, before.len() - suffix)
            || continuation(after, after.len() - suffix))
    {
        suffix -= 1;
    }
    (prefix..before.len() - suffix, prefix..after.len() - suffix)
}

/// Whether `at` falls inside a UTF-8 character: on a continuation byte.
fn continuation(bytes: &[u8], at: usize) -> bool {
    bytes.get(at).is_some_and(|byte| byte & 0xC0 == 0x80)
}

fn known_metadata(line: &[u8]) -> bool {
    [
        b"index ".as_slice(),
        b"old mode ",
        b"new mode ",
        b"new file mode ",
        b"deleted file mode ",
        b"similarity index ",
        b"dissimilarity index ",
        b"rename from ",
        b"rename to ",
        b"copy from ",
        b"copy to ",
        b"--- ",
        b"+++ ",
        b"Binary files ",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
}

fn parse_hunk(header: Range<usize>, line: &[u8]) -> Result<Hunk, ParseError> {
    let body = line.strip_prefix(b"@@ ").ok_or(ParseError::Malformed)?;
    let mut fields = body.splitn(4, |byte| *byte == b' ');
    let old = parse_span(fields.next(), b'-')?;
    let new = parse_span(fields.next(), b'+')?;
    if fields.next() != Some(b"@@".as_slice()) {
        return Err(ParseError::Malformed);
    }
    Ok(Hunk {
        header,
        old,
        new,
        lines: Vec::new(),
    })
}

fn parse_span(field: Option<&[u8]>, prefix: u8) -> Result<Span, ParseError> {
    let text = field
        .and_then(|value| value.strip_prefix(&[prefix]))
        .and_then(|value| std::str::from_utf8(value).ok())
        .ok_or(ParseError::Malformed)?;
    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
    let number = |value: &str| {
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
            Err(ParseError::Malformed)
        } else {
            value.parse::<u32>().map_err(|_| ParseError::Malformed)
        }
    };
    let span = Span {
        start: number(start)?,
        count: number(count)?,
    };
    if span.count > 0 && span.start == 0 {
        return Err(ParseError::Malformed);
    }
    Ok(span)
}

#[cfg(test)]
mod tests {
    #[test]
    fn collapsed_rows_cut_wide_hunks_into_desktops_three_line_sections() {
        let mut patch = b"diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,21 +1,21 @@\n".to_vec();
        for line in 1..=21 {
            match line {
                11 => patch.extend_from_slice(b"-old\n+new\n"),
                _ => patch.extend_from_slice(format!(" {line}\n").as_bytes()),
            }
        }
        let document = Document::parse(patch).unwrap();
        let rows = document.rows(false, false, false);
        let sections = rows
            .iter()
            .filter_map(|row| match row {
                Row::Section { hidden, header, .. } => {
                    Some((*hidden, header.map(|h| h.to_string())))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(sections, [(7, Some("@@ -8,7 +8,7 @@".into())), (7, None)]);
        // Three context lines, the change, three context lines, between the sections.
        assert_eq!(rows.len(), 1 + 3 + 2 + 3 + 1);
        // Expanded: Git's own hunk and every line.
        let rows = document.rows(false, true, false);
        assert!(matches!(rows[0], Row::Hunk { .. }));
        assert_eq!(rows.len(), 1 + 20 + 2);
    }

    #[test]
    fn relative_changes_trim_the_common_prefix_and_suffix() {
        let (before, after) =
            relative_changes(br#""dugite": "^3.3.3","#, br#""dugite": "^3.3.4","#);
        assert_eq!((before, after), (16..17, 16..17));
        // Only an insertion: the removed side is empty.
        assert_eq!(relative_changes(b"abc", b"abXc"), (2..2, 2..3));
        assert_eq!(relative_changes(b"same", b"same"), (4..4, 4..4));
        // The suffix does not overlap the prefix.
        assert_eq!(relative_changes(b"aa", b"aaa"), (2..2, 2..3));
        // Ranges stay on character boundaries: é and è share their first byte.
        let (before, after) = relative_changes("café".as_bytes(), "cafè".as_bytes());
        assert_eq!((before, after), (3..5, 3..5));
    }

    #[test]
    fn inner_changes_pair_lines_only_in_runs_of_equal_size() {
        let document = Document::parse(
            b"diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,4 +1,3 @@\n-one 1\n+one 2\n context\n-two\n-three\n+four\n".to_vec(),
        )
        .unwrap();
        let changes = document.inner_changes();
        let id = |line| LineId {
            file: 0,
            hunk: 0,
            line,
        };
        assert_eq!(changes.get(&id(0)), Some(&(4..5)));
        assert_eq!(changes.get(&id(1)), Some(&(4..5)));
        // Two removed lines against one added line: no pairing.
        assert!(!changes.contains_key(&id(3)) && !changes.contains_key(&id(5)));
    }

    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn preserves_terminators_and_refuses_truncated_hunks() {
        let bytes = b"diff --git a/code.rs b/code.rs\nindex 11..22 100644\n--- a/code.rs\n+++ b/code.rs\n@@ -1,2 +1,2 @@\n fn main() {}\r\n-let old = 1;\n\\ No newline at end of file\n+let next = 2;\n\\ No newline at end of file\n";
        let doc = Document::parse(bytes.to_vec()).unwrap();
        let selection = doc.changed_lines().collect::<BTreeSet<_>>();
        let rows = doc.rows(true, false, false);
        assert!(
            rows.iter()
                .any(|row| matches!(row, Row::Lines { left: Some(a), right: Some(b) } if a != b))
        );
        let patch = doc.selected_patch(&selection).unwrap().unwrap();
        assert!(patch.forward.windows(2).any(|bytes| bytes == b"\r\n"));
        assert!(
            patch
                .forward
                .ends_with(b"+let next = 2;\n\\ No newline at end of file\n")
        );
        let highlights = doc.highlights(b"code.rs", || false);
        assert!(
            selection
                .iter()
                .any(|id| !highlights.spans(*id, false).is_empty())
        );
        let cut = bytes
            .windows(b"+let next".len())
            .position(|part| part == b"+let next")
            .unwrap();
        assert!(matches!(
            Document::parse(bytes[..cut].to_vec()),
            Err(ParseError::Malformed)
        ));
    }

    #[test]
    fn recomputes_later_offsets_from_the_selected_subset() {
        let bytes = b"diff --git a/x b/x\nindex 11..22 100644\n--- a/x\n+++ b/x\n@@ -1,1 +1,2 @@\n first\n+added\n@@ -8,1 +9,1 @@\n-before\n+after\n";
        let doc = Document::parse(bytes.to_vec()).unwrap();
        let selected = doc
            .changed_lines()
            .filter(|id| doc.content(doc.line(*id).unwrap()) != b"after")
            .collect();
        let plan = doc.selected_patch(&selected).unwrap().unwrap();
        assert!(
            String::from_utf8(plan.forward)
                .unwrap()
                .contains("@@ -8,1 +8,0 @@\n-before")
        );
        assert!(
            String::from_utf8(plan.reverse)
                .unwrap()
                .contains("@@ -8,0 +8,1 @@\n+before")
        );
    }
}
