use super::{Document, Kind, LineId};
use std::{
    collections::HashMap,
    ops::{ControlFlow, Range},
    time::{Duration, Instant},
};
use tree_sitter::{Language, ParseOptions, Parser};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syntax {
    Comment,
    String,
    Number,
    Keyword,
    Type,
}

type Spans = HashMap<LineId, Vec<(Range<usize>, Syntax)>>;

#[derive(Default)]
pub struct Highlights {
    old: Spans,
    new: Spans,
}

impl Highlights {
    pub fn spans(&self, id: LineId, new_side: bool) -> &[(Range<usize>, Syntax)] {
        let side = if new_side { &self.new } else { &self.old };
        side.get(&id).map_or(&[], Vec::as_slice)
    }
}

impl Document {
    pub fn highlights(&self, path: &[u8], cancelled: impl Fn() -> bool) -> Highlights {
        const MAX_SOURCE: usize = 384 * 1024;
        let extension = path.rsplit(|byte| *byte == b'.').next().unwrap_or_default();
        let grammar: Language = match extension {
            b"rs" => tree_sitter_rust::LANGUAGE.into(),
            b"ts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            b"tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
            b"json" => tree_sitter_json::LANGUAGE.into(),
            _ => {
                return match super::lexical::for_extension(extension) {
                    Some(lexicon) if self.raw().len() <= MAX_SOURCE => {
                        self.lexical_highlights(lexicon, cancelled)
                    }
                    _ => Highlights::default(),
                };
            }
        };
        if self.raw().len() > MAX_SOURCE {
            return Highlights::default();
        }
        let mut parser = Parser::new();
        if parser.set_language(&grammar).is_err() {
            return Highlights::default();
        }
        let deadline = Instant::now() + Duration::from_millis(100);
        let mut result = Highlights::default();
        for (file, patch) in self.files.iter().enumerate() {
            for (hunk, block) in patch.hunks.iter().enumerate() {
                for new_side in [false, true] {
                    if cancelled() || Instant::now() >= deadline {
                        return result;
                    }
                    let mut input = Vec::new();
                    let lines: Vec<_> = block
                        .lines
                        .iter()
                        .enumerate()
                        .filter_map(|(line, row)| {
                            if row.kind == if new_side { Kind::Removed } else { Kind::Added } {
                                return None;
                            }
                            let content = std::str::from_utf8(self.content(row)).ok()?;
                            input.extend_from_slice(content.as_bytes());
                            input.push(b'\n');
                            Some((LineId { file, hunk, line }, content))
                        })
                        .collect();
                    if lines.len()
                        != block
                            .lines
                            .iter()
                            .filter(|line| {
                                if new_side {
                                    line.new.is_some()
                                } else {
                                    line.old.is_some()
                                }
                            })
                            .count()
                    {
                        // Replacing invalid bytes before parsing would move the source offsets.
                        continue;
                    }
                    parser.reset();
                    let mut progress = |_: &tree_sitter::ParseState| {
                        if cancelled() || Instant::now() >= deadline {
                            ControlFlow::Break(())
                        } else {
                            ControlFlow::Continue(())
                        }
                    };
                    let options = ParseOptions::new().progress_callback(&mut progress);
                    let mut read = |offset: usize, _| input.get(offset..).unwrap_or_default();
                    let Some(tree) = parser.parse_with_options(&mut read, None, Some(options))
                    else {
                        return result;
                    };
                    let spans = if new_side {
                        &mut result.new
                    } else {
                        &mut result.old
                    };
                    let mut cursor = tree.walk();
                    loop {
                        let node = cursor.node();
                        if let Some(syntax) = classify(node.kind()) {
                            let start = node.start_position();
                            let end = node.end_position();
                            for row in start.row..=end.row.min(lines.len().saturating_sub(1)) {
                                let Some(&(id, content)) = lines.get(row) else {
                                    continue;
                                };
                                let lo = if row == start.row { start.column } else { 0 };
                                let hi = if row == end.row {
                                    end.column
                                } else {
                                    content.len()
                                };
                                if lo < hi
                                    && hi <= content.len()
                                    && boundary(content, lo)
                                    && boundary(content, hi)
                                {
                                    spans.entry(id).or_default().push((lo..hi, syntax));
                                }
                            }
                        } else if cursor.goto_first_child() {
                            continue;
                        }
                        while !cursor.goto_next_sibling() {
                            if !cursor.goto_parent() {
                                break;
                            }
                        }
                        if cursor.depth() == 0 {
                            break;
                        }
                        if cancelled() || Instant::now() >= deadline {
                            return result;
                        }
                    }
                }
            }
        }
        result
    }
}

impl Document {
    /// Highlights each side of each hunk line by line with a lexical fallback.
    fn lexical_highlights(
        &self,
        lexicon: &super::lexical::Lexicon,
        cancelled: impl Fn() -> bool,
    ) -> Highlights {
        let deadline = Instant::now() + Duration::from_millis(100);
        let mut result = Highlights::default();
        for (file, patch) in self.files.iter().enumerate() {
            for (hunk, block) in patch.hunks.iter().enumerate() {
                for new_side in [false, true] {
                    if cancelled() || Instant::now() >= deadline {
                        return result;
                    }
                    let spans = if new_side {
                        &mut result.new
                    } else {
                        &mut result.old
                    };
                    let mut state = super::lexical::LineState::default();
                    for (line, row) in block.lines.iter().enumerate() {
                        if row.kind == if new_side { Kind::Removed } else { Kind::Added } {
                            continue;
                        }
                        let Ok(content) = std::str::from_utf8(self.content(row)) else {
                            state = Default::default();
                            continue;
                        };
                        let found: Vec<_> = lexicon
                            .line(content, &mut state)
                            .into_iter()
                            .filter(|(range, _)| {
                                range.start < range.end
                                    && boundary(content, range.start)
                                    && boundary(content, range.end)
                            })
                            .collect();
                        if !found.is_empty() {
                            spans.insert(LineId { file, hunk, line }, found);
                        }
                    }
                }
            }
        }
        result
    }
}

fn boundary(content: &str, offset: usize) -> bool {
    offset == content.len()
        || content.is_ascii()
        || content
            .grapheme_indices(true)
            .any(|(start, _)| start == offset)
}

fn classify(kind: &str) -> Option<Syntax> {
    Some(match kind {
        "line_comment" | "block_comment" | "comment" => Syntax::Comment,
        "string" | "string_literal" | "raw_string_literal" | "char_literal" | "template_string" => {
            Syntax::String
        }
        "number" | "integer_literal" | "float_literal" => Syntax::Number,
        "type_identifier" | "primitive_type" | "predefined_type" => Syntax::Type,
        "fn" | "let" | "mut" | "const" | "pub" | "use" | "impl" | "struct" | "enum" | "mod"
        | "trait" | "type" | "match" | "if" | "else" | "for" | "while" | "async" | "await"
        | "interface" | "class" | "export" | "import" | "return" | "function" | "true"
        | "false" | "null" => Syntax::Keyword,
        _ => return None,
    })
}
