//! Colours and syntax checks for everything that is not Java. The checks only
//! report what is certainly wrong, as they know less than a full parser.

use std::{collections::HashSet, ops::Range, sync::LazyLock};

use featherite_java::syntax::{Span, SyntaxError, Token};
use regex::Regex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Yaml,
    Json,
    Toml,
    Properties,
    Xml,
    Kotlin,
    Groovy,
    Shell,
    Markdown,
    JavaScript,
    Css,
    Python,
    Sql,
    /// C, C++, C#, Go, Rust and others that look alike.
    Curly,
    Lua,
    Ini,
    Batch,
    Snbt,
    McFunction,
    Docker,
    Log,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Analysis {
    /// In order, and never on top of each other.
    pub spans: Vec<Span>,
    pub errors: Vec<SyntaxError>,
}

impl Analysis {
    fn span(&mut self, range: Range<usize>, token: Token) {
        if !range.is_empty() {
            self.spans.push(Span { range, token });
        }
    }

    fn error(&mut self, range: Range<usize>, message: impl Into<String>) {
        self.errors.push(SyntaxError { range, message: message.into() });
    }
}

impl Language {
    pub fn for_file(name: &str) -> Option<Self> {
        let extension = name.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
        Some(match extension.as_str() {
            "yml" | "yaml" => Self::Yaml,
            "json" | "mcmeta" => Self::Json,
            "toml" => Self::Toml,
            "properties" => Self::Properties,
            "xml" | "pom" | "iml" | "html" | "svg" => Self::Xml,
            "kts" | "kt" => Self::Kotlin,
            "gradle" | "groovy" => Self::Groovy,
            "sh" | "bash" => Self::Shell,
            "md" => Self::Markdown,
            "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "json5" | "jsonc" => Self::JavaScript,
            "css" | "scss" | "less" => Self::Css,
            "py" | "pyi" | "rb" => Self::Python,
            "sql" => Self::Sql,
            "c" | "h" | "cpp" | "hpp" | "cc" | "cs" | "go" | "rs" | "swift" | "scala" | "dart" | "php" | "glsl" | "vsh"
            | "fsh" | "proto" => Self::Curly,
            "lua" | "luau" => Self::Lua,
            "ini" | "cfg" | "conf" | "editorconfig" | "desktop" | "service" => Self::Ini,
            "bat" | "cmd" | "ps1" => Self::Batch,
            "snbt" => Self::Snbt,
            "mcfunction" => Self::McFunction,
            "lang" => Self::Properties,
            "xsd" | "xsl" | "fxml" | "htm" | "xhtml" | "plist" => Self::Xml,
            "zsh" | "fish" => Self::Shell,
            "log" => Self::Log,
            _ if matches!(name, "Dockerfile" | "Containerfile" | "Makefile") => Self::Docker,
            _ if matches!(name, ".gitattributes" | ".dockerignore" | ".zshrc" | ".bashrc" | ".profile") => Self::Shell,
            _ if matches!(name, "gradlew" | ".gitignore" | ".env") => Self::Shell,
            _ => return None,
        })
    }

    /// What goes before and after a line to make it a comment.
    pub fn comment_marks(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Yaml | Self::Toml | Self::Properties | Self::Shell | Self::Python | Self::Docker | Self::McFunction => Some(("#", "")),
            Self::Ini => Some((";", "")),
            Self::JavaScript | Self::Curly => Some(("//", "")),
            Self::Sql | Self::Lua => Some(("--", "")),
            Self::Batch => Some(("rem", "")),
            Self::Css => Some(("/*", "*/")),
            Self::Snbt | Self::Log => None,
            Self::Kotlin | Self::Groovy => Some(("//", "")),
            Self::Xml | Self::Markdown => Some(("<!--", "-->")),
            // JSON has no comments.
            Self::Json => None,
        }
    }

    /// Text for people, which can run from right to left as a whole.
    pub fn is_prose(self) -> bool {
        matches!(self, Self::Markdown)
    }

    pub fn analyze(self, text: &str) -> Analysis {
        let mut out = Analysis::default();
        match self {
            Self::Yaml => yaml(text, &mut out),
            Self::Properties => properties(text, &mut out),
            Self::Xml => xml(text, &mut out),
            Self::Markdown => markdown(text, &mut out),
            Self::Json => {
                code(text, &JSON, &mut out);
                json_error(text, &mut out);
            }
            Self::Toml => code(text, &TOML, &mut out),
            Self::Kotlin => code(text, &KOTLIN, &mut out),
            Self::Groovy => code(text, &GROOVY, &mut out),
            Self::Shell => code(text, &SHELL, &mut out),
            Self::JavaScript => code(text, &JAVASCRIPT, &mut out),
            Self::Css => code(text, &CSS, &mut out),
            Self::Python => code(text, &PYTHON, &mut out),
            Self::Sql => code(text, &SQL, &mut out),
            Self::Curly => code(text, &CURLY, &mut out),
            Self::Lua => code(text, &LUA, &mut out),
            Self::Ini => code(text, &INI, &mut out),
            Self::Batch => code(text, &BATCH, &mut out),
            Self::Snbt => code(text, &SNBT, &mut out),
            Self::McFunction => code(text, &MCFUNCTION, &mut out),
            Self::Docker => code(text, &DOCKER, &mut out),
            Self::Log => log(text, &mut out),
        }
        out
    }
}

/// Lines with the byte offset where they start, without line breaks.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut start = 0;
    text.split_inclusive('\n').map(move |line| {
        let at = start;
        start += line.len();
        (at, line.trim_end_matches(['\n', '\r']))
    })
}

// ---------------------------------------------------------------- code

struct Rules {
    line_comment: &'static str,
    block_comment: bool,
    triple_quotes: bool,
    keywords: &'static [&'static str],
    /// `"key": value`
    string_keys: bool,
    /// `key = value` and `[section]`
    line_keys: bool,
    /// Brackets have to match.
    brackets: bool,
    /// `key: value` without quotes
    colon_keys: bool,
    /// Keywords can be written in capital letters as well.
    any_case: bool,
}

const JSON: Rules = Rules {
    line_comment: "",
    block_comment: false,
    triple_quotes: false,
    keywords: &["true", "false", "null"],
    string_keys: true,
    line_keys: false,
    brackets: false,
    colon_keys: false,
    any_case: false,
};

const TOML: Rules = Rules {
    line_comment: "#",
    triple_quotes: true,
    keywords: &["true", "false"],
    string_keys: false,
    line_keys: true,
    brackets: true,
    ..JSON
};

const KOTLIN: Rules = Rules {
    line_comment: "//",
    block_comment: true,
    triple_quotes: true,
    keywords: &[
        "as", "break", "by", "class", "continue", "do", "else", "false", "for", "fun", "if", "import",
        "in", "interface", "is", "null", "object", "override", "package", "private", "public",
        "return", "super", "this", "throw", "true", "try", "typealias", "val", "var", "when", "while",
    ],
    string_keys: false,
    line_keys: false,
    brackets: true,
    ..JSON
};

const GROOVY: Rules = Rules {
    keywords: &[
        "as", "assert", "break", "case", "catch", "class", "continue", "def", "default", "do",
        "else", "enum", "extends", "false", "final", "finally", "for", "if", "implements", "import",
        "in", "instanceof", "interface", "new", "null", "package", "private", "protected", "public",
        "return", "static", "super", "switch", "this", "throw", "true", "try", "void", "while",
    ],
    // A `/` can start a pattern, in which brackets mean something else.
    brackets: false,
    ..KOTLIN
};

const SHELL: Rules = Rules {
    line_comment: "#",
    block_comment: false,
    triple_quotes: false,
    keywords: &[
        "case", "cd", "do", "done", "echo", "elif", "else", "esac", "exec", "exit", "export", "fi",
        "for", "function", "if", "in", "local", "return", "set", "shift", "then", "while",
    ],
    brackets: false,
    ..KOTLIN
};

const JAVASCRIPT: Rules = Rules {
    triple_quotes: false,
    keywords: &[
        "as", "async", "await", "break", "case", "catch", "class", "const", "continue", "default", "delete", "do",
        "else", "enum", "export", "extends", "false", "finally", "for", "from", "function", "if", "implements",
        "import", "in", "instanceof", "interface", "let", "new", "null", "of", "private", "public", "readonly",
        "return", "static", "super", "switch", "this", "throw", "true", "try", "type", "typeof", "undefined", "var",
        "void", "while", "yield",
    ],
    ..GROOVY
};

const CSS: Rules = Rules { line_comment: "", keywords: &["important"], colon_keys: true, triple_quotes: false, ..GROOVY };

const PYTHON: Rules = Rules {
    triple_quotes: true,
    keywords: &[
        "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
        "elif", "else", "end", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda",
        "module", "nil", "not", "or", "pass", "raise", "require", "return", "self", "try", "while", "with", "yield",
    ],
    ..SHELL
};

const SQL: Rules = Rules {
    line_comment: "--",
    any_case: true,
    keywords: &[
        "add", "all", "alter", "and", "as", "asc", "begin", "between", "by", "case", "column", "commit", "constraint",
        "create", "default", "delete", "desc", "distinct", "drop", "else", "end", "exists", "foreign", "from", "group",
        "having", "if", "in", "index", "inner", "insert", "into", "is", "join", "key", "left", "like", "limit", "not",
        "null", "on", "or", "order", "outer", "primary", "references", "right", "select", "set", "table", "then",
        "union", "unique", "update", "values", "view", "when", "where", "with",
    ],
    triple_quotes: false,
    ..GROOVY
};

const CURLY: Rules = Rules {
    keywords: &[
        "as", "async", "await", "bool", "break", "case", "catch", "char", "class", "const", "continue", "default",
        "defer", "do", "double", "else", "enum", "extern", "false", "float", "fn", "for", "foreach", "func", "go",
        "goto", "if", "impl", "import", "in", "int", "interface", "let", "long", "loop", "match", "mod", "move", "mut",
        "namespace", "new", "nil", "null", "nullptr", "package", "private", "protected", "pub", "public", "range",
        "return", "self", "short", "signed", "sizeof", "static", "struct", "switch", "template", "this", "throw",
        "trait", "true", "try", "type", "typedef", "union", "unsafe", "unsigned", "use", "using", "var", "virtual",
        "void", "where", "while",
    ],
    triple_quotes: false,
    ..GROOVY
};

const LUA: Rules = Rules {
    line_comment: "--",
    block_comment: false,
    keywords: &[
        "and", "break", "continue", "do", "else", "elseif", "end", "export", "false", "for", "function", "if", "in",
        "local", "nil", "not", "or", "repeat", "return", "self", "then", "true", "type", "until", "while",
    ],
    triple_quotes: false,
    ..GROOVY
};

const INI: Rules = Rules { line_comment: ";", triple_quotes: false, brackets: false, ..TOML };

const BATCH: Rules = Rules {
    line_comment: "::",
    any_case: true,
    keywords: &[
        "call", "cd", "cls", "copy", "del", "do", "echo", "else", "endlocal", "exist", "exit", "for", "foreach",
        "function", "goto", "if", "in", "mkdir", "move", "not", "param", "pause", "rem", "return", "set", "setlocal",
        "start", "title",
    ],
    ..SHELL
};

const SNBT: Rules = Rules { line_comment: "#", colon_keys: true, string_keys: true, ..JSON };

const MCFUNCTION: Rules = Rules {
    keywords: &[
        "advancement", "attribute", "bossbar", "clear", "clone", "damage", "data", "effect", "enchant", "execute",
        "experience", "fill", "function", "gamemode", "gamerule", "give", "if", "item", "kill", "loot", "particle",
        "playsound", "return", "ride", "run", "say", "schedule", "scoreboard", "setblock", "spawnpoint", "store",
        "summon", "tag", "team", "tellraw", "time", "title", "tp", "unless", "weather", "xp",
    ],
    ..SHELL
};

const DOCKER: Rules = Rules {
    keywords: &[
        "ADD", "ARG", "AS", "CMD", "COPY", "ENTRYPOINT", "ENV", "EXPOSE", "FROM", "HEALTHCHECK", "LABEL", "RUN",
        "SHELL", "USER", "VOLUME", "WORKDIR", "else", "endif", "ifeq", "ifneq", "include",
    ],
    ..SHELL
};

/// Warnings and errors stand out, and the time at the start does not.
fn log(text: &str, out: &mut Analysis) {
    for (start, line) in lines(text) {
        let head = line.find("]: ").map_or(0, |i| i + 2);
        let whole = start..start + line.len();
        let has = |words: &[&str]| words.iter().any(|w| line.contains(w));
        if has(&["ERROR", "FATAL", "SEVERE", "Exception", "Caused by:"]) {
            out.span(whole, Token::Keyword);
        } else if has(&["WARN"]) {
            out.span(whole, Token::Annotation);
        } else if line.starts_with(['\t', ' ']) && line.trim_start().starts_with("at ") {
            out.span(whole, Token::Comment);
        } else {
            out.span(start..start + head, Token::Comment);
        }
    }
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

fn code(text: &str, rules: &Rules, out: &mut Analysis) {
    let b = text.as_bytes();
    let mut open: Vec<(u8, usize)> = Vec::new();
    let mut i = 0;
    let mut line_start = true;
    while i < b.len() {
        let c = b[i];
        let rest = &text[i..];
        if c == b'\n' {
            line_start = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let first = std::mem::replace(&mut line_start, false);
        let spaced = i == 0 || b[i - 1].is_ascii_whitespace();
        // In a shell, `$#` and `a#b` are no comments.
        let comment = !rules.line_comment.is_empty()
            && rest.starts_with(rules.line_comment)
            && (rules.line_comment != "#" || spaced);
        if comment {
            let end = i + rest.find('\n').unwrap_or(rest.len());
            out.span(i..end, Token::Comment);
            i = end;
        } else if rules.block_comment && rest.starts_with("/*") {
            let end = rest.find("*/").map(|e| i + e + 2);
            if end.is_none() {
                out.error(i..i + 2, "This comment is never closed");
            }
            let end = end.unwrap_or(text.len());
            out.span(i..end, Token::Comment);
            i = end;
        } else if c == b'"' || c == b'\'' {
            let end = string_end(text, i, rules.triple_quotes);
            let key = rules.string_keys && text[end..].trim_start().starts_with(':');
            out.span(i..end, if key { Token::Field } else { Token::String });
            i = end;
        } else if first && rules.line_keys && c == b'[' {
            let end = i + rest.find('\n').unwrap_or(rest.len());
            let header = text[i..end].trim_end();
            let length = header.find('#').unwrap_or(header.len());
            let section = header[..length].trim_end();
            if !section.ends_with(']') {
                out.error(i..i + section.len(), "']' is missing");
            }
            out.span(i..i + section.len(), Token::Method);
            i += section.len().max(1);
        } else if c.is_ascii_digit() {
            let end = i + rest.bytes().take_while(|c| is_word(*c) || *c == b'.').count();
            out.span(i..end, Token::Number);
            i = end;
        } else if c == b'@' && rest[1..].starts_with(|c: char| c.is_alphabetic()) {
            let end = i + 1 + rest[1..].bytes().take_while(|c| is_word(*c)).count();
            out.span(i..end, Token::Annotation);
            i = end;
        } else if is_word(c) {
            let dash = rules.line_keys || rules.colon_keys;
            let length = rest.bytes().take_while(|c| is_word(*c) || dash && matches!(*c, b'-' | b'.'));
            let end = i + length.count();
            let after = text[end..].trim_start_matches(' ');
            let word = &text[i..end];
            let keyword = match rules.any_case {
                true => rules.keywords.contains(&word.to_ascii_lowercase().as_str()),
                false => rules.keywords.contains(&word),
            };
            if rules.line_keys && first && after.starts_with('=') || rules.colon_keys && after.starts_with(':') {
                out.span(i..end, Token::Field);
            } else if keyword {
                out.span(i..end, Token::Keyword);
            } else if !rules.string_keys && after.starts_with(['(', '{']) && !rules.line_keys {
                out.span(i..end, Token::Method);
            }
            i = end;
        } else {
            if rules.brackets {
                match c {
                    b'(' | b'[' | b'{' => open.push((c, i)),
                    b')' | b']' | b'}' => {
                        let wanted = match c {
                            b')' => b'(',
                            b']' => b'[',
                            _ => b'{',
                        };
                        if open.last().is_some_and(|(o, _)| *o == wanted) {
                            open.pop();
                        } else {
                            out.error(i..i + 1, format!("'{}' has no matching '{}'", c as char, wanted as char));
                            return;
                        }
                    }
                    _ => {}
                }
            }
            i += 1;
        }
    }
    for (bracket, at) in open {
        out.error(at..at + 1, format!("'{}' is never closed", bracket as char));
    }
}

/// End of the string that starts at `start`. Plain ones end with the line.
fn string_end(text: &str, start: usize, triple: bool) -> usize {
    let quote = &text[start..start + 1];
    let fence = quote.repeat(3);
    if triple && text[start..].starts_with(&fence) {
        return text[start + 3..].find(&fence).map_or(text.len(), |e| start + 3 + e + 3);
    }
    let mut escaped = false;
    for (i, c) in text[start + 1..].char_indices() {
        let at = start + 1 + i;
        match c {
            '\n' => return at,
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            _ if text[at..].starts_with(quote) => return at + 1,
            _ => {}
        }
    }
    text.len()
}

fn json_error(text: &str, out: &mut Analysis) {
    if text.trim().is_empty() {
        return;
    }
    let Err(e) = serde_json::from_str::<serde::de::IgnoredAny>(text) else { return };
    let line = lines(text).nth(e.line().saturating_sub(1));
    let (start, content) = line.unwrap_or((text.len(), ""));
    let mut at = start + e.column().saturating_sub(1).min(content.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let message = e.to_string();
    let message = message.split(" at line").next().unwrap_or(&message).to_owned();
    let next = text[at..].chars().next();
    let too_many = matches!(next, Some('}' | ']')) && text[..at].trim_end().ends_with(',');
    let message = if too_many { "There is a comma too many".to_owned() } else { message };
    let end = next.filter(|c| *c != '\n').map_or(at, |c| at + c.len_utf8());
    out.error(at..end, message);
}

// ---------------------------------------------------------------- properties

fn properties(text: &str, out: &mut Analysis) {
    let mut continued = false;
    for (start, line) in lines(text) {
        let content = line.trim_start();
        let at = start + line.len() - content.len();
        let end = start + line.len();
        if continued {
            out.span(at..end, Token::String);
        } else if content.starts_with(['#', '!']) {
            out.span(at..end, Token::Comment);
            continue;
        } else if let Some(split) = content.find(['=', ':']) {
            out.span(at..at + content[..split].trim_end().len(), Token::Field);
            let value = content[split + 1..].trim_start();
            out.span(end - value.len()..end, scalar(value));
        }
        continued = content.ends_with('\\') && !content.ends_with("\\\\");
    }
}

/// Colour of a value that has no quotes.
fn scalar(value: &str) -> Token {
    let value = value.trim();
    let words = ["true", "false", "null", "yes", "no", "on", "off", "~"];
    if words.iter().any(|w| value.eq_ignore_ascii_case(w)) {
        Token::Keyword
    } else if value.parse::<f64>().is_ok() && value.contains(|c: char| c.is_ascii_digit()) {
        Token::Number
    } else {
        Token::String
    }
}

// ---------------------------------------------------------------- YAML

static KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^(?:"(?:[^"\\]|\\.)*"|'(?:[^']|'')*'|[^\s#\[\]{},&*!|>'"%@`-][^#\n]*?|-[^\s#][^#\n]*?)\s*:(?:\s|$)"#)
        .expect("the pattern is valid")
});
static NO_SPACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][\w-]*:[A-Za-z0-9]").expect("the pattern is valid"));

struct Level {
    indent: usize,
    keys: HashSet<String>,
}

/// In YAML the keys stand out and text without quotes stays plain, as most of
/// a file is text. None for plain.
fn yaml_scalar(value: &str) -> Option<Token> {
    (scalar(value) != Token::String).then_some(Token::Number)
}

fn yaml(text: &str, out: &mut Analysis) {
    let mut levels: Vec<Level> = Vec::new();
    // Inside `|` and `>`, and how far the line that started it is indented.
    let mut block: Option<usize> = None;
    // Inside a quoted text or brackets that go over several lines.
    let mut open: Option<(char, usize)> = None;
    // The last key already has a value, so nothing can be nested below it.
    let mut has_value = false;
    for (start, line) in lines(text) {
        let content = line.trim_start_matches(' ');
        let mut indent = line.len() - content.len();
        if let Some((end_char, _)) = open {
            let end = value_end(line, 0, end_char);
            let to = end.unwrap_or(line.len());
            if matches!(end_char, '"' | '\'') {
                out.span(start..start + to, Token::String);
            }
            if end.is_some() {
                open = None;
            }
            continue;
        }
        if content.trim().is_empty() {
            continue;
        }
        if let Some(outer) = block {
            if indent > outer {
                out.span(start + indent..start + line.len(), Token::String);
                continue;
            }
            block = None;
        }
        if content.starts_with('#') {
            out.span(start + indent..start + line.len(), Token::Comment);
            continue;
        }
        if content.starts_with('\t') {
            out.error(start + indent..start + indent + 1, "YAML does not allow tabs for indentation");
            return;
        }
        if content.starts_with("---") || content.starts_with("...") || content.starts_with('%') {
            out.span(start..start + line.len(), Token::Comment);
            levels.clear();
            has_value = false;
            continue;
        }
        // `- - key: value` nests, and every `-` starts a new item.
        let mut rest = content;
        while rest == "-" || rest.starts_with("- ") {
            levels.retain(|l| l.indent <= indent);
            let next = rest[1..].trim_start_matches(' ');
            indent += rest.len() - next.len();
            rest = next;
            has_value = false;
            // The keys of the item before don't count for this one.
            levels.retain(|l| l.indent < indent);
            if rest.is_empty() {
                break;
            }
        }
        let at = start + indent;
        let Some(found) = KEY.find(rest) else {
            if NO_SPACE.is_match(rest) && indent == line.len() - content.len() {
                let colon = at + rest.find(':').unwrap_or(0);
                out.error(colon..colon + 1, "A space is missing after ':'");
            }
            value(text, start + line.len(), at, rest, indent, out, &mut block, &mut open);
            continue;
        };
        let key_text = found.as_str().trim_end().trim_end_matches(':').trim_end();
        out.span(at..at + key_text.len(), Token::Keyword);

        let deeper = levels.last().is_none_or(|l| l.indent < indent);
        if deeper {
            if has_value && !levels.is_empty() {
                out.error(at..at + key_text.len(), "This line is indented too far: the key above already has a value");
            }
            levels.push(Level { indent, keys: HashSet::new() });
        } else {
            while levels.last().is_some_and(|l| l.indent > indent) {
                levels.pop();
            }
            if levels.last().is_none_or(|l| l.indent != indent) {
                out.error(at..at + key_text.len(), "The indentation does not match any line above");
                levels.push(Level { indent, keys: HashSet::new() });
            }
        }
        if let Some(level) = levels.last_mut() {
            let name = key_text.trim_matches(['"', '\'']).to_owned();
            if name != "<<" && !level.keys.insert(name) {
                out.error(at..at + key_text.len(), format!("The key '{key_text}' is used twice"));
            }
        }
        let after = &rest[found.end()..];
        let skipped = after.len() - after.trim_start().len();
        let value_at = at + found.end() + skipped;
        let after = after.trim_start();
        has_value = !after.is_empty() && !after.starts_with(['#', '&', '!']);
        value(text, start + line.len(), value_at, after, indent, out, &mut block, &mut open);
    }
    if let Some((c, at)) = open {
        let what = match c {
            '"' | '\'' => "This text is never closed",
            _ => "This bracket is never closed",
        };
        out.error(at..at + 1, what);
    }
}

/// End of a value that is closed by `end`, as an offset in `line`.
fn value_end(line: &str, from: usize, end: char) -> Option<usize> {
    let mut chars = line[from..].char_indices().peekable();
    let (mut depth, mut quote) = (1, None);
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' if end == '"' || quote == Some('"') => {
                chars.next();
            }
            _ if quote.is_some() => {
                if quote == Some(c) {
                    quote = None;
                }
            }
            '\'' if end == '\'' && chars.peek().is_some_and(|n| n.1 == '\'') => {
                chars.next();
            }
            _ if c == end => {
                depth -= 1;
                if depth == 0 {
                    return Some(from + i + c.len_utf8());
                }
            }
            '"' | '\'' if matches!(end, ']' | '}') => quote = Some(c),
            '[' if end == ']' => depth += 1,
            '{' if end == '}' => depth += 1,
            _ => {}
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn value(
    text: &str,
    line_end: usize,
    at: usize,
    value: &str,
    indent: usize,
    out: &mut Analysis,
    block: &mut Option<usize>,
    open: &mut Option<(char, usize)>,
) {
    let comment = |from: usize, out: &mut Analysis| {
        let rest = &text[from..line_end];
        let hash = rest.find(" #").map(|h| h + 1).or(rest.starts_with('#').then_some(0));
        if let Some(hash) = hash {
            out.span(from + hash..line_end, Token::Comment);
        }
        from + hash.unwrap_or(rest.len())
    };
    match value.chars().next() {
        None => {}
        Some('#') => out.span(at..line_end, Token::Comment),
        Some('|' | '>') => *block = Some(indent),
        Some(c @ ('"' | '\'')) => match value_end(value, 1, c) {
            Some(end) => {
                out.span(at..at + end, Token::String);
                let after = text[at + end..line_end].trim();
                if !after.is_empty() && !after.starts_with('#') {
                    out.error(at + end..line_end, "Nothing can follow after the closing quote");
                }
                comment(at + end, out);
            }
            None => {
                out.span(at..line_end, Token::String);
                *open = Some((c, at));
            }
        },
        Some(c @ ('[' | '{')) => {
            let close = if c == '[' { ']' } else { '}' };
            match value_end(value, 1, close) {
                Some(end) => {
                    flow(text, at + 1..at + end - 1, out);
                    comment(at + end, out);
                }
                None => *open = Some((close, at)),
            }
        }
        Some('&' | '*' | '!') => {
            let end = at + value.find(' ').unwrap_or(value.len());
            out.span(at..end, Token::Annotation);
        }
        Some(c @ ('@' | '`' | '%')) => {
            let end = at + value.trim_end().len();
            out.error(at..end, format!("A value that starts with '{c}' needs quotes around it"));
        }
        Some(_) => {
            let before = out.spans.len();
            let end = comment(at, out);
            let plain = text[at..end].trim_end();
            if let Some(token) = yaml_scalar(plain) {
                out.spans.insert(before, Span { range: at..at + plain.len(), token });
            }
        }
    }
}

/// The parts of `[a, 1, "b"]`.
fn flow(text: &str, range: Range<usize>, out: &mut Analysis) {
    let mut at = range.start;
    while at < range.end {
        let rest = &text[at..range.end];
        let c = rest.chars().next().unwrap_or(' ');
        if matches!(c, '"' | '\'') {
            let end = value_end(rest, 1, c).map_or(range.end, |e| at + e);
            out.span(at..end, Token::String);
            at = end;
        } else if c.is_whitespace() || ",[]{}:".contains(c) {
            at += c.len_utf8();
        } else {
            let length = rest.find([',', ']', '}', '[', '{']).unwrap_or(rest.len());
            let part = &rest[..length];
            let (length, token) = match part.find(": ") {
                Some(colon) => (colon, Some(Token::Keyword)),
                None => (part.trim_end().len(), yaml_scalar(part)),
            };
            if let Some(token) = token {
                out.span(at..at + length.max(1), token);
            }
            at += length.max(1);
        }
    }
}

// ---------------------------------------------------------------- XML

fn xml(text: &str, out: &mut Analysis) {
    const NO_END: [&str; 9] = ["br", "hr", "img", "input", "link", "meta", "source", "col", "area"];
    let mut open: Vec<(&str, Range<usize>)> = Vec::new();
    let mut at = 0;
    while let Some(found) = text[at..].find('<') {
        let start = at + found;
        let rest = &text[start..];
        let fenced = [("<!--", "-->", Token::Comment), ("<![CDATA[", "]]>", Token::String), ("<?", "?>", Token::Annotation)];
        if let Some((_, close, token)) = fenced.iter().find(|f| rest.starts_with(f.0)) {
            let end = rest.find(close).map(|e| start + e + close.len());
            if end.is_none() {
                out.error(start..start + 2, format!("'{close}' is missing"));
            }
            at = end.unwrap_or(text.len());
            out.span(start..at, *token);
            continue;
        }
        let closing = rest.starts_with("</");
        let name_at = start + if closing { 2 } else { 1 };
        let name_len = text[name_at..]
            .find(|c: char| !(c.is_alphanumeric() || "-_.:!".contains(c)))
            .unwrap_or(text.len() - name_at);
        let name = &text[name_at..name_at + name_len];
        if name.is_empty() {
            out.error(start..start + 1, "'<' has to be written as '&lt;' in text");
            return;
        }
        out.span(start..name_at + name_len, Token::Keyword);
        let mut i = name_at + name_len;
        let mut ended = false;
        while i < text.len() {
            let c = text[i..].chars().next().unwrap_or(' ');
            if c == '"' || c == '\'' {
                let end = text[i + 1..].find(c).map_or(text.len(), |e| i + 1 + e + 1);
                out.span(i..end, Token::String);
                i = end;
            } else if c == '>' {
                let single = text[..i].ends_with('/');
                let from = if single { i - 1 } else { i };
                out.span(from..i + 1, Token::Keyword);
                i += 1;
                ended = true;
                if closing {
                    match open.pop() {
                        Some((expected, _)) if expected == name => {}
                        Some((expected, _)) => {
                            out.error(name_at..name_at + name_len, format!("</{expected}> is expected here"));
                            return;
                        }
                        None => {
                            out.error(name_at..name_at + name_len, format!("<{name}> was never opened"));
                            return;
                        }
                    }
                } else if !single && !name.starts_with('!') && !NO_END.contains(&name) {
                    open.push((name, name_at..name_at + name_len));
                }
                break;
            } else if c.is_alphabetic() {
                let len = text[i..].find(['=', ' ', '>', '/', '\n', '\t']).unwrap_or(text.len() - i);
                out.span(i..i + len.max(1), Token::Field);
                i += len.max(1);
            } else {
                i += c.len_utf8();
            }
        }
        if !ended {
            out.error(start..name_at + name_len, "'>' is missing");
            return;
        }
        at = i;
    }
    for (name, range) in open {
        out.error(range, format!("<{name}> is never closed"));
    }
}

// ---------------------------------------------------------------- Markdown

fn markdown(text: &str, out: &mut Analysis) {
    let mut fenced = false;
    for (start, line) in lines(text) {
        let content = line.trim_start();
        let at = start + line.len() - content.len();
        let end = start + line.len();
        let heading = content.trim_start_matches('#');
        if content.starts_with("```") {
            fenced = !fenced;
            out.span(at..end, Token::Comment);
        } else if fenced {
            out.span(at..end, Token::String);
        } else if heading.len() < content.len() && (heading.is_empty() || heading.starts_with(' ')) {
            out.span(at..end, Token::Field);
        } else if content.starts_with('>') {
            out.span(at..end, Token::Comment);
        } else {
            markdown_line(text, at..end, out);
        }
    }
}

/// Code and links inside of a line. Everything else is plain text.
fn markdown_line(text: &str, line: Range<usize>, out: &mut Analysis) {
    let mut from = line.start;
    while let Some(found) = text[from..line.end].find(['`', '[']) {
        let open = from + found;
        from = open + 1;
        let rest = &text[from..line.end];
        if text[open..].starts_with('`') {
            let Some(close) = rest.find('`') else { continue };
            out.span(open..from + close + 1, Token::String);
            from += close + 1;
        } else if let Some(label) = rest.find(['[', ']']).filter(|l| rest[*l..].starts_with("](")) {
            let Some(close) = rest[label..].find(')') else { continue };
            out.span(from..from + label, Token::Method);
            out.span(from + label + 2..from + label + close, Token::Comment);
            from += label + close + 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(language: Language, text: &str) -> Analysis {
        let out = language.analyze(text);
        for pair in out.spans.windows(2) {
            assert!(pair[0].range.end <= pair[1].range.start, "{pair:?} overlap in {text:?}");
        }
        for span in &out.spans {
            assert!(text.get(span.range.clone()).is_some(), "{span:?}");
        }
        out
    }

    fn spans(language: Language, text: &str) -> Vec<(&str, Token)> {
        let out = check(language, text);
        out.spans.into_iter().map(|s| (&text[s.range], s.token)).collect()
    }

    fn errors(language: Language, text: &str) -> Vec<String> {
        check(language, text).errors.into_iter().map(|e| e.message).collect()
    }

    #[test]
    fn yaml_colours() {
        use Token::*;
        let text = "# note\nname: Greeter # why\nport: 25565\non: true\nmsg: \"a # b\"\nlist:\n  - one\n  - {a: 1}\ntext: |\n  any: thing\nend: [x, 2]\n";
        assert_eq!(
            spans(Language::Yaml, text),
            [
                ("# note", Comment),
                ("name", Keyword),
                ("# why", Comment),
                ("port", Keyword),
                ("25565", Number),
                ("on", Keyword),
                ("true", Number),
                ("msg", Keyword),
                ("\"a # b\"", String),
                ("list", Keyword),
                ("a", Keyword),
                ("1", Number),
                ("text", Keyword),
                ("any: thing", String),
                ("end", Keyword),
                ("2", Number),
            ]
        );
    }

    #[test]
    fn markdown_has_no_keyword_colour() {
        use Token::*;
        let text = "# Title\n- a `b` [docs](http://x)\n1. [![img](i.png)](l)\n> note\n```sh\nls\n```\n#tag [x] `\n";
        assert_eq!(
            spans(Language::Markdown, text),
            [
                ("# Title", Field),
                ("`b`", String),
                ("docs", Method),
                ("http://x", Comment),
                ("img", Method),
                ("i.png", Comment),
                ("> note", Comment),
                ("```sh", Comment),
                ("ls", String),
                ("```", Comment),
            ]
        );
    }

    #[test]
    fn common_languages_have_colours() {
        use Token::*;
        let has = |name: &str, text: &str, part: (&str, Token)| {
            let language = Language::for_file(name).unwrap_or_else(|| panic!("{name} is known"));
            assert!(spans(language, text).contains(&part), "{name}: {:?}", spans(language, text));
            assert!(errors(language, text).is_empty(), "{name}");
        };
        has("a.ts", "const x = f(1); // y", ("const", Keyword));
        has("a.css", "a { margin-top: 2px; /* x */ }", ("margin-top", Field));
        has("a.py", "def f(): # x", ("# x", Comment));
        has("a.sql", "SELECT a FROM b -- c", ("SELECT", Keyword));
        has("a.sql", "select 'x'", ("select", Keyword));
        has("a.rs", "fn f() { let x = 1; }", ("let", Keyword));
        has("a.lua", "local x = nil -- y", ("-- y", Comment));
        has("a.ini", "[main]\nkey = 1\n; note", ("; note", Comment));
        has("a.bat", "ECHO hi", ("ECHO", Keyword));
        has("a.snbt", "{pos: [1.5d], \"odd key\": 1b}", ("pos", Field));
        has("a.mcfunction", "execute as @a run say hi", ("execute", Keyword));
        has("Dockerfile", "FROM eclipse-temurin:25", ("FROM", Keyword));
        has("latest.log", "[12:00:00 WARN]: slow", ("[12:00:00 WARN]: slow", Annotation));
    }

    #[test]
    fn yaml_mistakes() {
        for (text, message) in [
            ("a:\n\tb: 1", "tabs"),
            ("a: 1\nb: 2\na: 3", "used twice"),
            ("a: \"open\nb: 1", "never closed"),
            ("a: [1, 2\nb: 1", "never closed"),
            ("a: %player%", "needs quotes"),
            ("a: @home", "needs quotes"),
            ("a:1\nb: 2", "space is missing"),
            ("a: 1\n  b: 2", "indented too far"),
            ("a:\n    b: 1\n  c: 2", "does not match"),
            ("a: 'x' y", "closing quote"),
        ] {
            let all = errors(Language::Yaml, text);
            assert!(all.len() == 1 && all[0].contains(message), "{text:?}: {all:?}");
        }
    }

    #[test]
    fn valid_yaml_is_left_alone() {
        for text in [
            "a:\n  - b: 1\n    c: 2\n  - b: 3\n    c: 4\n",
            "a:\n- b: 1\n- b: 2\nc: 3\n",
            "a: \"two\n  lines\"\nb: 1\n",
            "a: 'it''s'\nb: http://x.y/z#1\n",
            "a: >\n  text\n\n  more: text\nb: 1\n",
            "a: &x\n  b: 1\nc:\n  <<: *x\n  b: 2\n",
            "a: [\n  1,\n  2\n]\nb: 1\n",
            "---\na: 1\n---\na: 2\n",
            "time: 12:30\nkey with space: x\n'quoted': y\n-1: z\n",
            "- minecraft:stone\n- a:b\n",
            "a: one\n  two three\nb: 1\n",
            "a: {b: 1, c: [2, 3]}\n",
        ] {
            assert_eq!(errors(Language::Yaml, text), [""; 0], "{text:?}");
        }
    }

    #[test]
    fn json_keys_and_errors() {
        use Token::*;
        let text = "{\"a\": \"b\", \"c\": [1, true]}";
        let expected = [
            ("\"a\"", Field),
            ("\"b\"", String),
            ("\"c\"", Field),
            ("1", Number),
            ("true", Keyword),
        ];
        assert_eq!(spans(Language::Json, text), expected);
        assert!(errors(Language::Json, text).is_empty());
        assert!(errors(Language::Json, "").is_empty());
        assert_eq!(errors(Language::Json, "{\"a\": 1,}"), ["There is a comma too many"]);
        assert_eq!(errors(Language::Json, "{\"é\": ü}").len(), 1);
    }

    #[test]
    fn gradle_scripts() {
        let kotlin = "plugins { `java-library` }\nval x = \"a\" // note\nversion(\"1\")\n";
        assert!(errors(Language::Kotlin, kotlin).is_empty());
        let found = spans(Language::Kotlin, kotlin);
        assert!(found.contains(&("plugins", Token::Method)) && found.contains(&("val", Token::Keyword)));
        assert_eq!(errors(Language::Kotlin, "a { b("), ["'{' is never closed", "'(' is never closed"]);
        assert_eq!(errors(Language::Kotlin, "a )"), ["')' has no matching '('"]);
        assert!(errors(Language::Groovy, "def p = ~/a(b/\n").is_empty());
    }

    #[test]
    fn toml_properties_and_shell() {
        let toml = spans(Language::Toml, "[deps] # x\nmy-key = \"1\"\n");
        assert_eq!(toml[0], ("[deps]", Token::Method));
        assert_eq!(toml[2], ("my-key", Token::Field));
        assert_eq!(errors(Language::Toml, "[deps\na = 1").len(), 1);
        let p = spans(Language::Properties, "# c\norg.gradle.parallel=true\nmotd = A Server\n");
        assert_eq!(p[2], ("true", Token::Keyword));
        assert_eq!(p[4], ("A Server", Token::String));
        let sh = spans(Language::Shell, "if [ $# -gt 0 ]; then # c\n");
        assert_eq!(sh.last(), Some(&("# c", Token::Comment)));
    }

    #[test]
    fn xml_tags() {
        let good = "<?xml version=\"1.0\"?>\n<a x=\"1\"><!-- <b> --><c/>text</a>";
        assert!(errors(Language::Xml, good).is_empty());
        assert_eq!(errors(Language::Xml, "<a><b></a>"), ["</b> is expected here"]);
        assert_eq!(errors(Language::Xml, "<a>"), ["<a> is never closed"]);
        assert_eq!(errors(Language::Xml, "</a>"), ["<a> was never opened"]);
    }

    #[test]
    fn nothing_breaks_on_half_written_files() {
        let text = "a: \"é\n- {x: 'ü\n<b c=\"ß\n[sec\n/* ö\n```\n\"\\";
        for language in [
            Language::Yaml, Language::Json, Language::Toml, Language::Properties, Language::Xml,
            Language::Kotlin, Language::Groovy, Language::Shell, Language::Markdown, Language::JavaScript,
            Language::Css, Language::Python, Language::Sql, Language::Curly, Language::Lua, Language::Ini,
            Language::Batch, Language::Snbt, Language::McFunction, Language::Docker, Language::Log,
        ] {
            for (end, _) in text.char_indices() {
                check(language, &text[..end]);
                check(language, &text[end..]);
            }
        }
    }

    /// Prints every error in the files below FEATHERITE_FOLDER, to find false
    /// alarms by reading.
    #[test]
    #[ignore = "needs FEATHERITE_FOLDER"]
    fn lists_errors_in_real_files() {
        let root = std::env::var_os("FEATHERITE_FOLDER").expect("FEATHERITE_FOLDER is set");
        let (mut files, mut wrong) = (0, 0);
        for path in crate::search::walk(std::path::Path::new(&root)) {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let Some(language) = Language::for_file(&name) else { continue };
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            if text.len() > 2_000_000 {
                continue;
            }
            files += 1;
            if let Some(e) = check(language, &text).errors.first() {
                wrong += 1;
                let line = text[..e.range.start].matches('\n').count();
                let code = text.lines().nth(line).unwrap_or_default().trim();
                let code: String = code.chars().take(90).collect();
                println!("{language:?} {}:{} {} | {code}", path.display(), line + 1, e.message);
            }
        }
        println!("{wrong} of {files} files have errors");
    }
}
