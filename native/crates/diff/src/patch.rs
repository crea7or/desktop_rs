use super::{Document, Kind, Line, LineId};
use std::{collections::BTreeSet, fmt, io::Write};

pub struct PatchPlan {
    pub forward: Vec<u8>,
    pub reverse: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatchError {
    Unsupported,
    InvalidSelection,
    EndOfFile,
}

impl fmt::Display for PatchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Unsupported => {
                "Line selection requires a regular text modification at the same path."
            }
            Self::InvalidSelection => "The selected lines do not belong to this diff.",
            Self::EndOfFile => "Include the complete change at the end of the file.",
        })
    }
}

impl Document {
    pub fn supports_lines(&self) -> bool {
        let [file] = self.files.as_slice() else {
            return false;
        };
        let path = |marker: &[u8], prefix: u8| {
            file.header.iter().find_map(|range| {
                let name = self.raw[range.clone()].strip_prefix(marker)?;
                let name = name.strip_prefix(b"\"").unwrap_or(name);
                name.strip_prefix(&[prefix, b'/'])
            })
        };
        let old = path(b"--- ", b'a');
        let new = path(b"+++ ", b'b');
        !file.binary
            && !file.hunks.is_empty()
            && old.is_some()
            && old == new
            && file.header.iter().any(|range| {
                let row = &self.raw[range.clone()];
                row.starts_with(b"index ")
                    && (row.ends_with(b" 100644") || row.ends_with(b" 100755"))
            })
            && file.header.iter().all(|range| {
                let row = &self.raw[range.clone()];
                row.starts_with(b"diff --git ")
                    || row.starts_with(b"index ")
                    || row.starts_with(b"--- ")
                    || row.starts_with(b"+++ ")
            })
    }

    pub fn selected_patch(
        &self,
        selected: &BTreeSet<LineId>,
    ) -> Result<Option<PatchPlan>, PatchError> {
        if !self.supports_lines() {
            return Err(PatchError::Unsupported);
        }
        if selected
            .iter()
            .any(|id| self.line(*id).is_none_or(|line| line.kind == Kind::Context))
        {
            return Err(PatchError::InvalidSelection);
        }
        if selected.is_empty() {
            return Ok(None);
        }
        let file = &self.files[0];
        let mut forward = Vec::new();
        let mut reverse = Vec::new();
        for range in &file.header {
            let row = &self.raw[range.clone()];
            if row.starts_with(b"index ") {
                continue;
            }
            forward.extend_from_slice(row);
            forward.push(b'\n');
        }
        reverse.extend_from_slice(&forward);
        let mut delta = 0_i64;
        let mut old_eof = false;
        let mut new_eof = false;
        for (hunk, data) in file.hunks.iter().enumerate() {
            if !data.lines.iter().enumerate().any(|(line, _)| {
                selected.contains(&LineId {
                    file: 0,
                    hunk,
                    line,
                })
            }) {
                continue;
            }
            let mut projected = Vec::new();
            for (line, entry) in data.lines.iter().enumerate() {
                let included = selected.contains(&LineId {
                    file: 0,
                    hunk,
                    line,
                });
                match (entry.kind, included) {
                    (Kind::Added, false) => (),
                    (Kind::Removed, false) => projected.push((Kind::Context, entry)),
                    (kind, _) => projected.push((kind, entry)),
                }
            }
            let old_count = projected
                .iter()
                .filter(|(kind, _)| *kind != Kind::Added)
                .count() as i64;
            let new_count = projected
                .iter()
                .filter(|(kind, _)| *kind != Kind::Removed)
                .count() as i64;
            let old_before = i64::from(data.old.before());
            let new_before = old_before + delta;
            let old_start = old_before + i64::from(old_count != 0);
            let new_start = new_before + i64::from(new_count != 0);
            if old_start < 0 || new_start < 0 {
                return Err(PatchError::InvalidSelection);
            }
            writeln!(
                &mut forward,
                "@@ -{old_start},{old_count} +{new_start},{new_count} @@"
            )
            .unwrap();
            writeln!(
                &mut reverse,
                "@@ -{new_start},{new_count} +{old_start},{old_count} @@"
            )
            .unwrap();
            for (kind, line) in projected {
                if kind != Kind::Added {
                    if old_eof {
                        return Err(PatchError::EndOfFile);
                    }
                    old_eof = line.no_newline;
                }
                if kind != Kind::Removed {
                    if new_eof {
                        return Err(PatchError::EndOfFile);
                    }
                    new_eof = line.no_newline;
                }
                self.write_line(&mut forward, kind, line);
                let inverse = match kind {
                    Kind::Context => Kind::Context,
                    Kind::Removed => Kind::Added,
                    Kind::Added => Kind::Removed,
                };
                self.write_line(&mut reverse, inverse, line);
            }
            delta += new_count - old_count;
        }
        Ok(Some(PatchPlan { forward, reverse }))
    }

    /// A patch that takes the selected changes out of the working file. Its context is that
    /// file, which also holds the changes that are not selected.
    pub fn discard_patch(
        &self,
        selected: &BTreeSet<LineId>,
    ) -> Result<Option<Vec<u8>>, PatchError> {
        if !self.supports_lines() {
            return Err(PatchError::Unsupported);
        }
        if selected
            .iter()
            .any(|id| self.line(*id).is_none_or(|line| line.kind == Kind::Context))
        {
            return Err(PatchError::InvalidSelection);
        }
        if selected.is_empty() {
            return Ok(None);
        }
        let file = &self.files[0];
        let mut patch = Vec::new();
        for range in &file.header {
            let row = &self.raw[range.clone()];
            if !row.starts_with(b"index ") {
                patch.extend_from_slice(row);
                patch.push(b'\n');
            }
        }
        let mut delta = 0_i64;
        for (hunk, data) in file.hunks.iter().enumerate() {
            let mut rows = Vec::new();
            for (line, entry) in data.lines.iter().enumerate() {
                let included = selected.contains(&LineId {
                    file: 0,
                    hunk,
                    line,
                });
                match (entry.kind, included) {
                    (Kind::Removed, false) => (),
                    (Kind::Removed, true) => rows.push((Kind::Added, entry)),
                    (Kind::Added, true) => rows.push((Kind::Removed, entry)),
                    (Kind::Added, false) | (Kind::Context, _) => {
                        rows.push((Kind::Context, entry));
                    }
                }
            }
            if rows.iter().all(|(kind, _)| *kind == Kind::Context) {
                continue;
            }
            // Only the last line of either side can lack its line ending.
            for side in [Kind::Removed, Kind::Added] {
                let mut lines = rows
                    .iter()
                    .filter(|(kind, _)| *kind == Kind::Context || *kind == side)
                    .rev();
                lines.next();
                if lines.any(|(_, line)| line.no_newline) {
                    return Err(PatchError::EndOfFile);
                }
            }
            let count = |other| rows.iter().filter(|(kind, _)| *kind != other).count() as i64;
            let (before, after) = (count(Kind::Added), count(Kind::Removed));
            let start = i64::from(data.new.before());
            writeln!(
                &mut patch,
                "@@ -{},{before} +{},{after} @@",
                start + i64::from(before != 0),
                start + delta + i64::from(after != 0),
            )
            .unwrap();
            for (kind, line) in rows {
                self.write_line(&mut patch, kind, line);
            }
            delta += after - before;
        }
        Ok(Some(patch))
    }

    fn write_line(&self, output: &mut Vec<u8>, kind: Kind, line: &Line) {
        output.push(match kind {
            Kind::Added => b'+',
            Kind::Removed => b'-',
            Kind::Context => b' ',
        });
        output.extend_from_slice(self.content(line));
        output.push(b'\n');
        if line.no_newline {
            output.extend_from_slice(b"\\ No newline at end of file\n");
        }
    }
}
