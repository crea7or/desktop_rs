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
    Fold {
        first: LineId,
        count: usize,
    },
}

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
            for (hunk, data) in change.hunks.iter().enumerate() {
                rows.push(Row::Hunk { file, hunk });
                let make = |line| LineId { file, hunk, line };
                let mut index = 0;
                while index < data.lines.len() {
                    let start = index;
                    let context = data.lines[start].kind == Kind::Context;
                    while index < data.lines.len()
                        && (data.lines[index].kind == Kind::Context) == context
                    {
                        index += 1;
                    }
                    let context_row = |line| Row::Lines {
                        left: Some(make(line)),
                        right: Some(make(line)),
                    };
                    if context {
                        if !expand && index - start > 8 {
                            rows.extend((start..start + 3).map(context_row));
                            rows.push(Row::Fold {
                                first: make(start + 3),
                                count: index - start - 6,
                            });
                            rows.extend((index - 3..index).map(context_row));
                        } else {
                            rows.extend((start..index).map(context_row));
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
        }
        rows
    }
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
