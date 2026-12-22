//! A lexical fallback for the languages in Desktop's highlighter list
//! (`app/src/highlighter/index.ts`) that have no tree-sitter grammar here: comments, strings,
//! numbers and keywords, with block comments carried across lines.

use super::Syntax;
use std::ops::Range;

/// How one language family spells comments, strings and keywords.
pub(crate) struct Lexicon {
    line_comments: &'static [&'static str],
    block_comments: &'static [(&'static str, &'static str)],
    quotes: &'static [u8],
    keywords: &'static [&'static str],
    /// SQL-like languages match keywords in any case.
    case_insensitive: bool,
    /// Markup colours tag names and only quotes inside tags.
    markup: bool,
    /// Markdown colours heading lines as keywords.
    headings: bool,
}

const C_KEYWORDS: &[&str] = &[
    "abstract",
    "as",
    "async",
    "await",
    "bool",
    "boolean",
    "break",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "def",
    "default",
    "defer",
    "delete",
    "do",
    "double",
    "else",
    "enum",
    "export",
    "extends",
    "extern",
    "false",
    "final",
    "float",
    "fn",
    "for",
    "from",
    "fun",
    "func",
    "function",
    "go",
    "goto",
    "if",
    "implements",
    "import",
    "in",
    "include",
    "init",
    "instanceof",
    "int",
    "interface",
    "internal",
    "is",
    "let",
    "long",
    "namespace",
    "new",
    "nil",
    "null",
    "nullptr",
    "object",
    "of",
    "override",
    "package",
    "private",
    "protected",
    "public",
    "readonly",
    "return",
    "sealed",
    "self",
    "short",
    "signed",
    "sizeof",
    "static",
    "string",
    "struct",
    "super",
    "switch",
    "template",
    "this",
    "throw",
    "throws",
    "true",
    "try",
    "type",
    "typedef",
    "typename",
    "typeof",
    "undefined",
    "union",
    "unsigned",
    "using",
    "val",
    "var",
    "virtual",
    "void",
    "volatile",
    "when",
    "where",
    "while",
    "yield",
];

const HASH_KEYWORDS: &[&str] = &[
    "alias",
    "and",
    "as",
    "assert",
    "begin",
    "break",
    "case",
    "class",
    "def",
    "defmodule",
    "defp",
    "del",
    "do",
    "done",
    "elif",
    "else",
    "elsif",
    "end",
    "esac",
    "except",
    "export",
    "false",
    "fi",
    "finally",
    "for",
    "from",
    "function",
    "global",
    "if",
    "import",
    "in",
    "lambda",
    "local",
    "module",
    "next",
    "nil",
    "none",
    "None",
    "not",
    "or",
    "param",
    "pass",
    "raise",
    "require",
    "rescue",
    "return",
    "self",
    "then",
    "true",
    "True",
    "False",
    "try",
    "unless",
    "until",
    "while",
    "with",
    "yield",
];

const SQL_KEYWORDS: &[&str] = &[
    "add",
    "all",
    "alter",
    "and",
    "as",
    "asc",
    "begin",
    "between",
    "by",
    "case",
    "create",
    "delete",
    "desc",
    "distinct",
    "drop",
    "else",
    "end",
    "exists",
    "from",
    "group",
    "having",
    "in",
    "index",
    "inner",
    "insert",
    "into",
    "is",
    "join",
    "key",
    "left",
    "like",
    "limit",
    "not",
    "null",
    "on",
    "or",
    "order",
    "outer",
    "primary",
    "references",
    "right",
    "select",
    "set",
    "table",
    "then",
    "union",
    "unique",
    "update",
    "values",
    "view",
    "when",
    "where",
];

const LUA_KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local",
    "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

const LISP_KEYWORDS: &[&str] = &[
    "def", "defmacro", "define", "defn", "defn-", "do", "fn", "if", "lambda", "let", "loop", "ns",
    "quote", "recur", "when",
];

const ML_KEYWORDS: &[&str] = &[
    "and", "begin", "do", "done", "else", "end", "false", "fun", "function", "if", "in", "let",
    "match", "member", "module", "mutable", "of", "open", "rec", "then", "true", "type", "val",
    "when", "with",
];

const VB_KEYWORDS: &[&str] = &[
    "As", "Boolean", "ByVal", "Class", "Dim", "Else", "End", "False", "For", "Function", "If",
    "Imports", "Integer", "Module", "New", "Next", "Nothing", "Private", "Public", "Return",
    "String", "Sub", "Then", "True",
];

const fn lexicon(
    line_comments: &'static [&'static str],
    block_comments: &'static [(&'static str, &'static str)],
    quotes: &'static [u8],
    keywords: &'static [&'static str],
) -> Lexicon {
    Lexicon {
        line_comments,
        block_comments,
        quotes,
        keywords,
        case_insensitive: false,
        markup: false,
        headings: false,
    }
}

static C_LIKE: Lexicon = lexicon(&["//"], &[("/*", "*/")], b"\"'`", C_KEYWORDS);
static CSS: Lexicon = lexicon(&[], &[("/*", "*/")], b"\"'", &["important"]);
static SCSS: Lexicon = lexicon(
    &["//"],
    &[("/*", "*/")],
    b"\"'",
    &[
        "import", "mixin", "include", "extend", "if", "else", "each", "return", "function",
    ],
);
static HASH: Lexicon = lexicon(&["#"], &[], b"\"'`", HASH_KEYWORDS);
static POWERSHELL: Lexicon = lexicon(&["#"], &[("<#", "#>")], b"\"'", HASH_KEYWORDS);
static CONFIG: Lexicon = lexicon(
    &["#", ";"],
    &[],
    b"\"'",
    &["true", "false", "yes", "no", "on", "off", "null"],
);
static YAML: Lexicon = lexicon(&["#"], &[], b"\"'", &["true", "false", "yes", "no", "null"]);
static SQL: Lexicon = Lexicon {
    case_insensitive: true,
    ..lexicon(&["--"], &[("/*", "*/")], b"'\"", SQL_KEYWORDS)
};
static LUA: Lexicon = lexicon(&["--"], &[("--[[", "]]")], b"\"'", LUA_KEYWORDS);
static LISP: Lexicon = lexicon(&[";"], &[], b"\"", LISP_KEYWORDS);
static ML: Lexicon = lexicon(&["//"], &[("(*", "*)")], b"\"", ML_KEYWORDS);
static PASCAL: Lexicon = Lexicon {
    case_insensitive: true,
    ..lexicon(
        &["//"],
        &[("{", "}"), ("(*", "*)")],
        b"'",
        &[
            "begin",
            "end",
            "procedure",
            "function",
            "var",
            "if",
            "then",
            "else",
            "while",
            "do",
            "for",
            "to",
            "program",
            "unit",
            "uses",
            "type",
            "const",
            "record",
        ],
    )
};
static VB: Lexicon = lexicon(&["'"], &[], b"\"", VB_KEYWORDS);
static FORTRAN: Lexicon = Lexicon {
    case_insensitive: true,
    ..lexicon(
        &["!"],
        &[],
        b"\"'",
        &[
            "program",
            "end",
            "subroutine",
            "function",
            "integer",
            "real",
            "do",
            "if",
            "then",
            "else",
            "call",
            "return",
            "module",
            "use",
            "implicit",
            "none",
        ],
    )
};
static PERCENT: Lexicon = lexicon(&["%"], &[], b"", &[]);
static MARKUP: Lexicon = Lexicon {
    markup: true,
    ..lexicon(&[], &[("<!--", "-->")], b"\"'", &[])
};
static MARKDOWN: Lexicon = Lexicon {
    headings: true,
    ..lexicon(&[], &[("<!--", "-->")], b"`", &[])
};

/// The fallback lexicon for a file extension from Desktop's list, if any.
pub(crate) fn for_extension(extension: &[u8]) -> Option<&'static Lexicon> {
    let extension = std::str::from_utf8(extension).ok()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "c" | "cc" | "cpp" | "cxx" | "h" | "hh" | "hpp" | "hxx" | "ino" | "m" | "java" | "kt"
        | "cs" | "cake" | "go" | "swift" | "dart" | "scala" | "sc" | "js" | "jsx" | "mjs"
        | "cjs" | "cjsx" | "mjsx" | "cts" | "mts" | "ctsx" | "mtsx" | "php" | "zig" | "proto"
        | "hx" | "soy" | "styl" | "pig" | "oz" | "sieve" | "pug" | "slim" => &C_LIKE,
        "css" => &CSS,
        "scss" | "less" => &SCSS,
        "py" | "pyi" | "vpy" | "rb" | "sh" | "pl" | "r" | "cmake" | "ex" | "exs" | "jl" | "cr"
        | "coffee" | "pp" | "rq" | "rpm" | "haml" => &HASH,
        "ps1" => &POWERSHELL,
        "toml" | "ini" | "editorconfig" | "properties" | "gitignore" | "gitattributes" => &CONFIG,
        "yaml" | "yml" | "sls" => &YAML,
        "sql" | "cql" => &SQL,
        "lua" | "luau" => &LUA,
        "clj" | "cljs" | "cljc" | "edn" | "scm" | "ss" => &LISP,
        "ml" | "fs" | "fsi" | "fsx" => &ML,
        "pas" => &PASCAL,
        "vb" => &VB,
        "f" | "f90" => &FORTRAN,
        "tex" => &PERCENT,
        "html" | "htm" | "xml" | "svg" | "xaml" | "xsd" | "csproj" | "vbproj" | "vcxproj"
        | "fsproj" | "props" | "targets" | "resx" | "aspx" | "cshtml" | "jsp" | "vue"
        | "svelte" | "astro" => &MARKUP,
        "md" | "markdown" | "mdx" | "rst" => &MARKDOWN,
        _ => return None,
    })
}

/// State carried from one line to the next: the open block comment, if any.
#[derive(Clone, Copy, Default)]
pub(crate) struct LineState {
    block: Option<usize>,
}

impl Lexicon {
    /// The highlighted ranges of one line, given the state the previous line left.
    pub(crate) fn line(&self, line: &str, state: &mut LineState) -> Vec<(Range<usize>, Syntax)> {
        let bytes = line.as_bytes();
        let mut spans = Vec::new();
        let mut at = 0;
        let mut in_tag = false;
        if self.headings && state.block.is_none() && line.trim_start().starts_with('#') {
            return vec![(0..line.len(), Syntax::Keyword)];
        }
        while at < bytes.len() {
            if let Some(block) = state.block {
                let end = self.block_comments[block].1;
                let stop = line[at..]
                    .find(end)
                    .map_or(bytes.len(), |found| at + found + end.len());
                if stop == bytes.len() && !line[at..].contains(end) {
                    spans.push((at..bytes.len(), Syntax::Comment));
                    return spans;
                }
                spans.push((at..stop, Syntax::Comment));
                state.block = None;
                at = stop;
                continue;
            }
            let rest = &line[at..];
            if let Some(block) = self
                .block_comments
                .iter()
                .position(|(start, _)| rest.starts_with(start))
            {
                state.block = Some(block);
                let start = at;
                at += self.block_comments[block].0.len();
                let end = self.block_comments[block].1;
                if let Some(found) = line[at..].find(end) {
                    at += found + end.len();
                    state.block = None;
                    spans.push((start..at, Syntax::Comment));
                } else {
                    spans.push((start..bytes.len(), Syntax::Comment));
                    return spans;
                }
                continue;
            }
            if !in_tag
                && self
                    .line_comments
                    .iter()
                    .any(|prefix| rest.starts_with(prefix))
            {
                spans.push((at..bytes.len(), Syntax::Comment));
                return spans;
            }
            let byte = bytes[at];
            if self.markup && byte == b'<' {
                in_tag = true;
                let mut name = at + 1;
                if bytes.get(name) == Some(&b'/') {
                    name += 1;
                }
                let end = word_end(bytes, name, true);
                if end > name {
                    spans.push((name..end, Syntax::Keyword));
                }
                at = end.max(at + 1);
                continue;
            }
            if self.markup && byte == b'>' {
                in_tag = false;
                at += 1;
                continue;
            }
            if self.quotes.contains(&byte) && (!self.markup || in_tag) {
                let start = at;
                at += 1;
                while at < bytes.len() && bytes[at] != byte {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at = (at + 1).min(bytes.len());
                spans.push((start..at, Syntax::String));
                continue;
            }
            let after_word = at > 0 && is_word(bytes[at - 1]);
            if byte.is_ascii_digit() && !after_word && !self.markup && !self.headings {
                let start = at;
                while at < bytes.len()
                    && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'.' || bytes[at] == b'_')
                {
                    at += 1;
                }
                spans.push((start..at, Syntax::Number));
                continue;
            }
            if (byte.is_ascii_alphabetic() || byte == b'_') && !after_word {
                let start = at;
                at = word_end(bytes, at, false);
                let word = &line[start..at];
                let keyword = if self.case_insensitive {
                    self.keywords
                        .iter()
                        .any(|keyword| keyword.eq_ignore_ascii_case(word))
                } else {
                    self.keywords.contains(&word)
                };
                if keyword && !self.markup {
                    spans.push((start..at, Syntax::Keyword));
                }
                continue;
            }
            // Advance by a whole character so ranges stay on character boundaries.
            at += line[at..].chars().next().map_or(1, char::len_utf8);
        }
        spans
    }
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn word_end(bytes: &[u8], mut at: usize, markup: bool) -> usize {
    while at < bytes.len()
        && (is_word(bytes[at]) || (markup && matches!(bytes[at], b'-' | b':' | b'.')))
    {
        at += 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(lexicon: &Lexicon, lines: &[&str]) -> Vec<Vec<(String, Syntax)>> {
        let mut state = LineState::default();
        lines
            .iter()
            .map(|line| {
                lexicon
                    .line(line, &mut state)
                    .into_iter()
                    .map(|(range, syntax)| (line[range].to_owned(), syntax))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn c_like_comments_strings_numbers_and_keywords() {
        let lexicon = for_extension(b"js").unwrap();
        assert_eq!(
            kinds(
                lexicon,
                &["const x = 42 // done", "/* open", "still */ return 'a\\'b'"]
            ),
            vec![
                vec![
                    ("const".into(), Syntax::Keyword),
                    ("42".into(), Syntax::Number),
                    ("// done".into(), Syntax::Comment),
                ],
                vec![("/* open".into(), Syntax::Comment)],
                vec![
                    ("still */".into(), Syntax::Comment),
                    ("return".into(), Syntax::Keyword),
                    ("'a\\'b'".into(), Syntax::String),
                ],
            ]
        );
    }

    #[test]
    fn markup_colours_tags_and_attribute_strings_only() {
        let lexicon = for_extension(b"html").unwrap();
        assert_eq!(
            kinds(lexicon, &["<a href=\"x\">don't</a> <!-- note -->"]),
            vec![vec![
                ("a".into(), Syntax::Keyword),
                ("\"x\"".into(), Syntax::String),
                ("a".into(), Syntax::Keyword),
                ("<!-- note -->".into(), Syntax::Comment),
            ]]
        );
    }

    #[test]
    fn sql_keywords_ignore_case_and_identifiers_with_digits_are_not_numbers() {
        let lexicon = for_extension(b"SQL").unwrap();
        assert_eq!(
            kinds(lexicon, &["Select t1 FROM x -- all"]),
            vec![vec![
                ("Select".into(), Syntax::Keyword),
                ("FROM".into(), Syntax::Keyword),
                ("-- all".into(), Syntax::Comment),
            ]]
        );
        assert!(for_extension(b"unknown").is_none());
    }
}
