//! What the branch graph reads: tips, commits as Git finds them, and details by id.

use crate::{COMMIT_FORMAT, Error, Git, parse};
use desktop_core::{
    CancelToken, Commit, GraphPart, GraphTips, ObjectId, Worktree, default_branch, parse_raw,
};
use std::{
    ffi::OsString,
    thread,
    time::{Duration, Instant},
};

/// A part has this many commits, or what arrived in [`PART_TIME`].
const PART: usize = 2_000;
const PART_TIME: Duration = Duration::from_millis(100);
/// The first part is small, so rows appear at once.
const FIRST_PART: usize = 200;

impl Git {
    pub fn graph_tips(
        &self,
        worktree: &Worktree,
        cancel: &CancelToken,
    ) -> Result<GraphTips, Error> {
        let (refs, head, branch) = thread::scope(|scope| {
            let head = scope.spawn(|| {
                self.output(
                    &worktree.root,
                    "HEAD",
                    &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
                    cancel,
                )
            });
            let branch = scope.spawn(|| {
                self.output(
                    &worktree.root,
                    "current branch",
                    &["symbolic-ref", "--quiet", "HEAD"],
                    cancel,
                )
            });
            let refs = self.refs_under(
                worktree,
                &["refs/heads", "refs/remotes", "refs/replace"],
                cancel,
            );
            (
                refs,
                head.join().expect("the HEAD read panicked"),
                branch.join().expect("the branch read panicked"),
            )
        });
        let (refs, head, branch) = (refs?, head?, branch?);
        let head = if head.status.success() {
            let id = parse::one_line(&head.stdout, "HEAD")?;
            Some(ObjectId::parse(id, worktree.object_format).ok_or(Error::Malformed("HEAD"))?)
        } else {
            None
        };
        let branch = if branch.status.success() {
            Some(parse::text(parse::one_line(
                &branch.stdout,
                "current branch",
            )?))
        } else {
            None
        };
        // Both change which parents Git reports for a commit.
        let mut boundary = match std::fs::read(worktree.common_dir.join("shallow")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(_) => return Err(Error::Unavailable),
        };
        let mut branches = Vec::new();
        let default = default_branch(&refs);
        for reference in refs {
            if reference.name.starts_with("refs/replace/") {
                boundary.extend_from_slice(reference.name.as_bytes());
                boundary.extend_from_slice(reference.object.as_str().as_bytes());
            } else if reference.symbolic_target.is_none() {
                branches.push((reference.name, reference.object));
            }
        }
        Ok(GraphTips {
            format: worktree.object_format,
            head,
            branch,
            default,
            branches,
            boundary,
        })
    }

    /// See [`desktop_core::HistoryGraph::stream_graph`].
    pub fn stream_graph(
        &self,
        worktree: &Worktree,
        from: &[ObjectId],
        without: &[ObjectId],
        cancel: &CancelToken,
        send: &mut (dyn FnMut(GraphPart) -> bool + Send),
    ) -> Result<(), Error> {
        if from.is_empty() {
            return Ok(());
        }
        let mut input = String::new();
        for id in from {
            input.push_str(id.as_str());
            input.push('\n');
        }
        for id in without {
            input.push('^');
            input.push_str(id.as_str());
            input.push('\n');
        }
        let mut parts = Parts {
            send,
            line: Vec::new(),
            part: GraphPart::default(),
            size: FIRST_PART,
            started: Instant::now(),
            malformed: false,
            ended: false,
        };
        let output = self.execute(
            &worktree.root,
            "branch graph",
            // Git's default order: `--topo-order` prints nothing until it has walked everything.
            [
                "rev-list",
                "--timestamp",
                "--parents",
                "--ignore-missing",
                "--stdin",
            ]
            .map(OsString::from),
            Some(input.into_bytes()),
            |spec| {
                self.process
                    .run_streaming(spec, cancel, &mut |bytes| parts.receive(bytes))
            },
        )?;
        if parts.malformed {
            return Err(Error::Malformed("branch graph"));
        }
        if parts.ended {
            return Ok(());
        }
        if !output.status.success() {
            return Err(Error::Git("branch graph", output.status.code()));
        }
        if !parts.line.is_empty() {
            return Err(Error::Malformed("branch graph"));
        }
        if !parts.part.is_empty() {
            (parts.send)(parts.part);
        }
        Ok(())
    }

    /// See [`desktop_core::HistoryGraph::graph_commits`].
    pub fn graph_commits(
        &self,
        worktree: &Worktree,
        ids: &[ObjectId],
        cancel: &CancelToken,
    ) -> Result<Vec<Commit>, Error> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut input = String::new();
        for id in ids {
            input.push_str(id.as_str());
            input.push('\n');
        }
        let output = self.output_with_input(
            &worktree.root,
            "history",
            &[
                "log",
                "--no-walk=unsorted",
                "--no-decorate",
                "--no-show-signature",
                "--encoding=UTF-8",
                "-z",
                COMMIT_FORMAT,
                "--stdin",
            ],
            Some(input.into_bytes()),
            cancel,
        )?;
        if !output.status.success() {
            return Err(Error::Git("commit details", output.status.code()));
        }
        parse::commits(
            output
                .nul_records()
                .ok_or(Error::Malformed("commit details"))?,
            worktree.object_format,
        )
    }
}

/// Cuts Git's output into parts.
struct Parts<'a> {
    send: &'a mut (dyn FnMut(GraphPart) -> bool + Send),
    /// The start of a line whose end has not arrived.
    line: Vec<u8>,
    part: GraphPart,
    size: usize,
    started: Instant,
    malformed: bool,
    ended: bool,
}

impl Parts<'_> {
    fn receive(&mut self, mut bytes: &[u8]) -> bool {
        while let Some(end) = bytes.iter().position(|byte| *byte == b'\n') {
            let parsed = if self.line.is_empty() {
                add_line(&mut self.part, &bytes[..end])
            } else {
                self.line.extend_from_slice(&bytes[..end]);
                let parsed = add_line(&mut self.part, &self.line);
                self.line.clear();
                parsed
            };
            bytes = &bytes[end + 1..];
            if parsed.is_none() {
                self.malformed = true;
                return false;
            }
            if self.part.len() >= self.size && !self.flush() {
                return false;
            }
        }
        self.line.extend_from_slice(bytes);
        self.part.is_empty() || self.started.elapsed() < PART_TIME || self.flush()
    }

    fn flush(&mut self) -> bool {
        self.size = PART;
        self.ended = !(self.send)(std::mem::take(&mut self.part));
        self.started = Instant::now();
        !self.ended
    }
}

/// `<seconds> <id> <parent>…`
fn add_line(part: &mut GraphPart, line: &[u8]) -> Option<()> {
    let mut fields = line.split(|byte| *byte == b' ');
    let time = std::str::from_utf8(fields.next()?).ok()?.parse().ok()?;
    let id = parse_raw(fields.next()?)?;
    let parents = fields.map(parse_raw).collect::<Option<Vec<_>>>()?;
    part.push(time, id, parents);
    Some(())
}
