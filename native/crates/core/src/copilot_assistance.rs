use crate::{AssistedCommitMessage, OperationStepReview, assisted::message};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, ops::Range};

pub const MAX_CONFLICT_BYTES: usize = 48 * 1024;
pub const MAX_CONFLICT_FILES: usize = 16;
pub const MAX_CONFLICT_BATCH_BYTES: usize = 192 * 1024;
const MAX_REPLY_BYTES: usize = 256 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageReply {
    title: String,
    description: String,
}

pub fn parse_commit_suggestion(reply: &[u8]) -> Result<AssistedCommitMessage, String> {
    let reply: MessageReply = decode(reply)?;
    message(reply.title, Some(reply.description)).map_err(|error| error.to_string())
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum DeletedSide {
    Ours,
    Theirs,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictPrompt {
    pub snapshot_id: String,
    pub hunks: Vec<ConflictHunk>,
    pub deleted_side: Option<DeletedSide>,
    pub remaining_text: Option<String>,
}

#[derive(Serialize)]
pub struct ConflictHunk {
    pub id: usize,
    pub ours: String,
    pub base: Option<String>,
    pub theirs: String,
}

pub struct CapturedConflict {
    pub review: OperationStepReview,
    pub recursive_pull: Option<Vec<u8>>,
    pub contents: String,
    pub prompt: ConflictPrompt,
    ranges: Vec<Range<usize>>,
}

pub struct ConflictSuggestion {
    pub review: OperationStepReview,
    pub recursive_pull: Option<Vec<u8>>,
    pub before: String,
    pub resolution: ConflictResolution,
    pub reasoning: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ConflictResolution {
    Text(String),
    Keep,
    Delete,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ConflictReply {
    snapshot_id: String,
    reasoning: String,
    action: ConflictAction,
    hunks: Vec<HunkReply>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConflictBatchReply {
    resolutions: Vec<ConflictReply>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HunkReply {
    id: usize,
    text: String,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum ConflictAction {
    Resolve,
    Keep,
    Delete,
    Unresolved,
}

impl CapturedConflict {
    pub fn new(
        review: OperationStepReview,
        snapshot_id: String,
        contents: String,
        deleted_side: Option<DeletedSide>,
        recursive_pull: Option<Vec<u8>>,
    ) -> Result<Self, String> {
        if contents.len() > MAX_CONFLICT_BYTES || !text_only(&contents) {
            return Err("This conflict is too large or has unsupported text encoding.".into());
        }
        let mut prompt = ConflictPrompt {
            snapshot_id,
            hunks: Vec::new(),
            deleted_side,
            remaining_text: None,
        };
        let mut ranges = Vec::new();
        if deleted_side.is_some() {
            prompt.remaining_text = Some(contents.clone());
        } else {
            let mut offset = 0;
            let mut start = None;
            let mut ours = String::new();
            let mut base = None::<String>;
            let mut theirs = None::<String>;
            for line in contents.split_inclusive('\n') {
                match (marker(line), start, base.is_some(), theirs.is_some()) {
                    (Some(b'<'), None, _, _) => start = Some(offset),
                    (Some(b'|'), Some(_), false, false) => base = Some(String::new()),
                    (Some(b'='), Some(_), _, false) => theirs = Some(String::new()),
                    (Some(b'>'), Some(begin), _, true) => {
                        ranges.push(begin..offset + line.len());
                        prompt.hunks.push(ConflictHunk {
                            id: ranges.len(),
                            ours: std::mem::take(&mut ours),
                            base: base.take(),
                            theirs: theirs.take().expect("matched incoming section"),
                        });
                        start = None;
                    }
                    (None, Some(_), _, _) => {
                        theirs
                            .as_mut()
                            .or(base.as_mut())
                            .unwrap_or(&mut ours)
                            .push_str(line);
                    }
                    (None, None, _, _) => {}
                    _ => return Err(
                        "Conflict markers are unsupported or nested. Resolve this file manually."
                            .into(),
                    ),
                }
                offset += line.len();
            }
            if start.is_some() || ranges.is_empty() {
                return Err("This file has no complete conflict marker blocks to send.".into());
            }
        }
        Ok(Self {
            review,
            recursive_pull,
            contents,
            prompt,
            ranges,
        })
    }

    pub fn validate(self, reply: &[u8]) -> Result<ConflictSuggestion, String> {
        self.validate_reply(decode(reply)?)
    }

    fn validate_reply(self, reply: ConflictReply) -> Result<ConflictSuggestion, String> {
        if reply.snapshot_id != self.prompt.snapshot_id || !text_only(&reply.reasoning) {
            return Err("Copilot returned an invalid or stale conflict suggestion.".into());
        }
        let resolution = match (reply.action, self.prompt.deleted_side) {
            (ConflictAction::Unresolved, _) if reply.hunks.is_empty() => {
                return Err(
                    "Copilot left this file unresolved. You can resolve it manually.".into(),
                );
            }
            (ConflictAction::Keep, Some(_)) if reply.hunks.is_empty() => ConflictResolution::Keep,
            (ConflictAction::Delete, Some(_)) if reply.hunks.is_empty() => {
                ConflictResolution::Delete
            }
            (ConflictAction::Resolve, None) if reply.hunks.len() == self.ranges.len() => {
                let mut replacements = vec![None; self.ranges.len()];
                for hunk in reply.hunks {
                    let Some(slot) = hunk
                        .id
                        .checked_sub(1)
                        .and_then(|index| replacements.get_mut(index))
                    else {
                        return Err("Copilot returned an unknown conflict hunk.".into());
                    };
                    if slot.is_some()
                        || !text_only(&hunk.text)
                        || hunk.text.lines().any(|line| marker(line).is_some())
                    {
                        return Err("Copilot returned a repeated hunk or unmerged text.".into());
                    }
                    *slot = Some(hunk.text);
                }
                let mut result = String::new();
                let mut offset = 0;
                for (range, replacement) in self.ranges.iter().zip(replacements) {
                    let replacement = replacement.ok_or("Copilot omitted a conflict hunk.")?;
                    result.push_str(&self.contents[offset..range.start]);
                    let raw = &self.contents[range.clone()];
                    let newline = if raw
                        .split_inclusive('\n')
                        .next()
                        .is_some_and(|line| line.ends_with("\r\n"))
                    {
                        "\r\n"
                    } else {
                        "\n"
                    };
                    let normalized = replacement.replace("\r\n", "\n");
                    result.push_str(&normalized.replace('\n', newline));
                    if !normalized.is_empty() && !normalized.ends_with('\n') && raw.ends_with('\n')
                    {
                        result.push_str(newline);
                    }
                    offset = range.end;
                }
                result.push_str(&self.contents[offset..]);
                ConflictResolution::Text(result)
            }
            _ => {
                return Err(
                    "Copilot returned a resolution that does not match this conflict.".into(),
                );
            }
        };
        Ok(ConflictSuggestion {
            review: self.review,
            recursive_pull: self.recursive_pull,
            before: self.contents,
            resolution,
            reasoning: reply.reasoning,
        })
    }
}

/// Results follow capture order. Missing files stay unresolved and a response
/// with a duplicate or unknown file ID cannot be matched to any working file.
pub fn validate_conflict_batch(
    captures: Vec<CapturedConflict>,
    reply: &[u8],
) -> Result<Vec<Result<ConflictSuggestion, String>>, String> {
    let batch: ConflictBatchReply = decode(reply)?;
    let mut resolutions = HashMap::new();
    for resolution in batch.resolutions {
        let id = resolution.snapshot_id.clone();
        if !captures.iter().any(|file| file.prompt.snapshot_id == id)
            || resolutions.insert(id, resolution).is_some()
        {
            return Err("Copilot returned an unknown or repeated conflict file.".into());
        }
    }
    Ok(captures
        .into_iter()
        .map(|file| {
            let resolution = resolutions
                .remove(&file.prompt.snapshot_id)
                .ok_or("Copilot did not suggest a resolution for this file.")?;
            file.validate_reply(resolution)
        })
        .collect())
}

fn marker(line: &str) -> Option<u8> {
    let line = line.trim_end_matches(['\r', '\n']);
    let marker = *line.as_bytes().first()?;
    (matches!(marker, b'<' | b'|' | b'=' | b'>')
        && line
            .as_bytes()
            .iter()
            .take_while(|byte| **byte == marker)
            .count()
            >= 7
        && line
            .as_bytes()
            .iter()
            .copied()
            .find(|byte| *byte != marker)
            .is_none_or(|byte| byte == b' '))
    .then_some(marker)
}

fn text_only(value: &str) -> bool {
    !value
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\r' | '\n' | '\t'))
}

fn decode<T: serde::de::DeserializeOwned>(reply: &[u8]) -> Result<T, String> {
    if reply.len() > MAX_REPLY_BYTES {
        return Err("The Copilot suggestion exceeds the response limit.".into());
    }
    serde_json::from_slice(reply).map_err(|_| "Copilot returned a malformed suggestion.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_message_requires_only_a_valid_title_and_body() {
        let message =
            parse_commit_suggestion(br#"{"title":"Update selected text","description":"Details"}"#)
                .unwrap();
        assert_eq!(message.title, "Update selected text");
        assert_eq!(message.description.as_deref(), Some("Details"));
        for invalid in [
            br#"{"title":"bad\nheading","description":""}"#.as_slice(),
            br#"{"title":" ","description":""}"#,
            br#"{"title":"Rogue field","description":"","command":"git commit"}"#,
        ] {
            assert!(parse_commit_suggestion(invalid).is_err());
        }
    }
}
