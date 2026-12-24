use crate::Error;
use desktop_core::{
    Change, ChangeKind, Commit, GitPath, ObjectFormat, ObjectId, Reference, Status,
};

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn one_line<'a>(bytes: &'a [u8], context: &'static str) -> Result<&'a [u8], Error> {
    bytes
        .strip_suffix(b"\n")
        .filter(|value| !value.is_empty())
        .ok_or(Error::Malformed(context))
}

fn records<'a>(
    bytes: &'a [u8],
    context: &'static str,
) -> Result<impl Iterator<Item = &'a [u8]>, Error> {
    let body = if bytes.is_empty() {
        bytes
    } else {
        bytes.strip_suffix(b"\0").ok_or(Error::Malformed(context))?
    };
    Ok(body
        .split(|byte| *byte == 0)
        .take(if bytes.is_empty() { 0 } else { usize::MAX }))
}

fn object(bytes: &[u8], format: ObjectFormat, context: &'static str) -> Result<ObjectId, Error> {
    ObjectId::parse(bytes, format).ok_or(Error::Malformed(context))
}

fn path(bytes: &[u8], context: &'static str) -> Result<GitPath, Error> {
    if bytes.is_empty() {
        return Err(Error::Malformed(context));
    }
    Ok(GitPath::new(bytes.to_vec()))
}

pub fn status<'a>(
    mut fields: impl Iterator<Item = &'a [u8]>,
    format: ObjectFormat,
) -> Result<Status, Error> {
    let mut branch = None;
    let mut head = None;
    let mut upstream = None;
    let mut divergence = None;
    let mut changes = Vec::new();
    let mut saw_head = false;
    let mut saw_branch = false;
    while let Some(record) = fields.next() {
        if let Some(header) = record.strip_prefix(b"# ") {
            if let Some(value) = header.strip_prefix(b"branch.oid ") {
                saw_head = true;
                head = (value != b"(initial)")
                    .then(|| object(value, format, "status HEAD"))
                    .transpose()?;
            } else if let Some(value) = header.strip_prefix(b"branch.head ") {
                saw_branch = true;
                branch = (value != b"(detached)").then(|| text(value));
            } else if let Some(value) = header.strip_prefix(b"branch.upstream ") {
                upstream = Some(text(value));
            } else if let Some(value) = header.strip_prefix(b"branch.ab ") {
                let separator = value
                    .iter()
                    .position(|byte| *byte == b' ')
                    .ok_or(Error::Malformed("status divergence"))?;
                let (ahead, behind) = (&value[..separator], &value[separator + 1..]);
                let count = |value: &[u8], sign| -> Result<u64, Error> {
                    value
                        .strip_prefix(&[sign])
                        .and_then(|digits| std::str::from_utf8(digits).ok())
                        .and_then(|digits| digits.parse().ok())
                        .ok_or(Error::Malformed("status divergence"))
                };
                divergence = Some((count(ahead, b'+')?, count(behind, b'-')?));
            }
            continue;
        }
        if let Some(name) = record.strip_prefix(b"? ") {
            changes.push(Change {
                path: path(name, "status path")?,
                original: None,
                kind: ChangeKind::Untracked,
                index: b'.',
                worktree: b'?',
                submodule: None,
            });
            continue;
        }
        if record.starts_with(b"! ") {
            continue;
        }
        let (kind, count) = match record.first() {
            Some(b'1') => (ChangeKind::Tracked, 9),
            Some(b'2') => (ChangeKind::Renamed, 10),
            Some(b'u') => (ChangeKind::Conflicted, 11),
            _ => return Err(Error::Malformed("status")),
        };
        let columns: Vec<_> = record.splitn(count, |byte| *byte == b' ').collect();
        if columns.len() != count || columns[0].len() != 1 {
            return Err(Error::Malformed("status"));
        }
        let [index, worktree] = columns[1] else {
            return Err(Error::Malformed("status action"));
        };
        if ![*index, *worktree]
            .into_iter()
            .all(|action| b".MTADRCU".contains(&action))
        {
            return Err(Error::Malformed("status action"));
        }
        let submodule = match columns[2] {
            b"N..." => None,
            [b'S', commit, modified, untracked]
                if b".C".contains(commit)
                    && b".M".contains(modified)
                    && b".U".contains(untracked) =>
            {
                Some([b'S', *commit, *modified, *untracked])
            }
            _ => return Err(Error::Malformed("status submodule")),
        };
        let original = if kind == ChangeKind::Renamed {
            Some(path(
                fields.next().ok_or(Error::Malformed("rename source"))?,
                "rename source",
            )?)
        } else {
            None
        };
        changes.push(Change {
            path: path(columns[count - 1], "status path")?,
            original,
            kind,
            index: *index,
            worktree: *worktree,
            submodule,
        });
    }
    if !saw_head || !saw_branch {
        return Err(Error::Malformed("status branch headers"));
    }
    // Desktop's order ignores case.
    changes.sort_by_cached_key(|change| {
        let path = change.path.bytes();
        (String::from_utf8_lossy(path).to_lowercase(), path.to_vec())
    });
    Ok(Status {
        branch,
        head,
        upstream,
        divergence,
        changes,
    })
}

pub fn refs(bytes: &[u8], format: ObjectFormat) -> Result<Vec<Reference>, Error> {
    let mut refs = Vec::new();
    if bytes.is_empty() {
        return Ok(refs);
    }
    let tail = bytes.strip_suffix(b"\n").ok_or(Error::Malformed("ref"))?;
    let mut fields = records(tail, "ref")?;
    while let Some(name) = fields.next() {
        let name = name.strip_prefix(b"\n").unwrap_or(name);
        if !name.starts_with(b"refs/") {
            return Err(Error::Malformed("ref name"));
        }
        let oid = fields.next().ok_or(Error::Malformed("ref"))?;
        let upstream = fields.next().ok_or(Error::Malformed("ref"))?;
        let worktree = fields.next().ok_or(Error::Malformed("ref"))?;
        let symbolic = fields.next().ok_or(Error::Malformed("ref"))?;
        let kind = fields.next().ok_or(Error::Malformed("ref"))?;
        let peeled_kind = fields.next().ok_or(Error::Malformed("ref"))?;
        let peeled = fields.next().ok_or(Error::Malformed("ref"))?;
        let committed_at = fields.next().ok_or(Error::Malformed("ref"))?;
        let tag_commit = if name.starts_with(b"refs/tags/") {
            match (kind, peeled_kind) {
                (b"commit", _) => Some(object(oid, format, "tag commit")?),
                (b"tag", b"commit") => Some(object(peeled, format, "tag commit")?),
                _ => None,
            }
        } else {
            None
        };
        refs.push(Reference {
            name: text(name),
            object: object(oid, format, "ref object")?,
            upstream: (!upstream.is_empty()).then(|| text(upstream)),
            worktree: (!worktree.is_empty()).then(|| GitPath::new(worktree.to_vec())),
            symbolic_target: (!symbolic.is_empty()).then(|| text(symbolic)),
            tag_commit,
            committed_at: std::str::from_utf8(committed_at)
                .ok()
                .and_then(|seconds| seconds.parse().ok()),
        });
    }
    Ok(refs)
}

pub fn commits<'a>(
    mut fields: impl Iterator<Item = &'a [u8]>,
    format: ObjectFormat,
) -> Result<Vec<Commit>, Error> {
    let mut history = Vec::new();
    while let Some(id) = fields.next() {
        let [
            Some(parents),
            Some(author),
            Some(author_email),
            Some(authored_at),
            Some(committer),
            Some(committer_email),
            Some(committed_at),
            Some(summary),
            Some(body),
            Some(trailers),
        ] = std::array::from_fn(|_| fields.next())
        else {
            return Err(Error::Malformed("history"));
        };
        let parents = parents
            .split(|byte| *byte == b' ')
            .filter(|part| !part.is_empty())
            .map(|part| object(part, format, "history parent"))
            .collect::<Result<Vec<_>, _>>()?;
        history.push(Commit {
            id: object(id, format, "history object")?,
            parents,
            author: text(author),
            author_email: text(author_email),
            authored_at: text(authored_at),
            committer: text(committer),
            committer_email: text(committer_email),
            committed_at: text(committed_at),
            summary: text(summary),
            body: text(body),
            trailers: text(trailers)
                .lines()
                .filter_map(|line| line.split_once(": "))
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .collect(),
        });
    }
    Ok(history)
}

/// Parses `diff-tree --raw --numstat -z` (or `--name-status`): the changed paths, and the lines added
/// and deleted in text files (binary files count none, as in Desktop).
pub fn commit_paths<'a>(
    mut fields: impl Iterator<Item = &'a [u8]>,
) -> Result<(Vec<Change>, (u64, u64)), Error> {
    let mut changes = Vec::new();
    let mut lines = (0, 0);
    while let Some(action) = fields.next() {
        if action.contains(&b'\t') {
            let mut counts = action.splitn(3, |byte| *byte == b'\t');
            let mut count = || {
                let field = counts
                    .next()
                    .ok_or(Error::Malformed("commit line counts"))?;
                if field == b"-" {
                    return Ok(0);
                }
                std::str::from_utf8(field)
                    .ok()
                    .and_then(|field| field.parse::<u64>().ok())
                    .ok_or(Error::Malformed("commit line counts"))
            };
            lines.0 += count()?;
            lines.1 += count()?;
            continue;
        }
        // A raw record (`:old-mode new-mode old new M`) ends in the status letter.
        let action = match action {
            [b':', .., status] => std::slice::from_ref(status),
            action => action,
        };
        let [action] = action else {
            return Err(Error::Malformed("commit path action"));
        };
        if !b"AMDT".contains(action) {
            return Err(Error::Malformed("commit path action"));
        }
        let name = fields.next().ok_or(Error::Malformed("commit path"))?;
        changes.push(Change {
            path: path(name, "commit path")?,
            original: None,
            kind: ChangeKind::Tracked,
            index: b'.',
            worktree: *action,
            submodule: None,
        });
    }
    Ok((changes, lines))
}
