//! Spell check for comments, texts and names that are declared in a file.

use std::{borrow::Cow, fs, ops::Range, path::Path};

use tree_sitter::{Node, Tree};

use crate::{checks::Fix, source::children};

/// Words that programmers use and word lists don't have.
const EXTRA: &str = "
abstract admin ansi api apis args array arraylist async attr auth autocomplete backend blockquote
bool boolean bukkit bungee cache cached classpath cli cmd codec color colors concurrent config
configs const coords cooldown cooldowns ctx customizable daemon datapack datetime dedupe deprecated
deserialize dir dirs downsample durations enum enums env equals exe exec exp extends filename
filenames final finalize folia formatter getter getters gradle gui guis hashmap hostname href html
http https impl init inline instanceof int inventory ips iterable iterator jar java javac javadoc
jdbc jdk json jvm kotlin kyori lang lifecycle linux localhost localhost long lore lowercase lucky
mappings maven metadata minecraft minimessage mod mojang mutex mysql namespace namespaces nbt nether
nullable num npc npcs offline online opcode param params parser parsers paper particle permission
placeholder placeholders plugin plugins popup postgres precompute preload prefix prefixes println
programmatically proxied readme redis refactor regex repo repos runnable runtime schematic scoreboard
serializable serialize serialized serializer setter setters shutdown spigot sql sqlite src startup
stdin stdout stderr string subclass subcommand subcommands substring superclass supplier sync synced
tablist teleport teleports timestamp timestamps timezone todo tooltip tooltips tps traceback tuple
undo unban unbanned upsert webhook webhooks atomically activator aren comparator comparators
expiries fallback fallbacks payout payouts prev redstone sculk shulker shulkers stmt stmts timeout
timeouts tripwire unix unregister unregistered unmodifiable untrusted uppercase uri url urls username usernames
util utils uuid uuids validator varargs vararg vault velocity verbose warp warps whitelist whitelisted
wildcard wildcards xml yaml yml zip
";

/// Sorted words in one piece of memory, as there are a hundred thousand.
struct Words {
    text: String,
    /// Where each word ends.
    ends: Vec<u32>,
}

impl Words {
    fn new(mut words: Vec<Cow<str>>) -> Self {
        words.sort_unstable();
        words.dedup();
        let mut text = String::with_capacity(words.iter().map(|w| w.len()).sum());
        let ends = words.iter().map(|word| {
            text.push_str(word);
            text.len() as u32
        });
        Self { ends: ends.collect(), text }
    }

    fn get(&self, index: usize) -> &str {
        let start = index.checked_sub(1).map_or(0, |i| self.ends[i] as usize);
        &self.text[start..self.ends[index] as usize]
    }

    fn contains(&self, word: &str) -> bool {
        let (mut from, mut to) = (0, self.ends.len());
        while from < to {
            let middle = (from + to) / 2;
            match self.get(middle).cmp(word) {
                std::cmp::Ordering::Equal => return true,
                std::cmp::Ordering::Less => from = middle + 1,
                std::cmp::Ordering::Greater => to = middle,
            }
        }
        false
    }
}

pub struct Dictionary {
    words: Words,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Typo {
    pub range: Range<usize>,
    pub word: String,
    pub fixes: Vec<Fix>,
}

impl Dictionary {
    /// Reads plain word lists. None if there are none, as then every word
    /// would look wrong.
    pub fn load(lists: &[&Path]) -> Option<Self> {
        let texts: Vec<String> = lists.iter().filter_map(|p| fs::read_to_string(p).ok()).collect();
        let found = texts.iter().any(|t| t.lines().count() > 1_000);
        found.then(|| Self::new(texts.iter().flat_map(|t| t.lines())))
    }

    fn new<'a>(words: impl Iterator<Item = &'a str>) -> Self {
        let words = words.map(|w| w.trim_end_matches("'s")).chain(EXTRA.split_whitespace());
        // Most are in small letters already and need no memory of their own.
        let small = |w: &'a str| match w.chars().any(char::is_uppercase) {
            true => Cow::Owned(w.to_lowercase()),
            false => Cow::Borrowed(w),
        };
        Self { words: Words::new(words.map(small).collect()) }
    }

    fn knows(&self, word: &str) -> bool {
        self.knows_form(word)
            || ["un", "re", "non", "pre", "sub", "multi"]
                .iter()
                .filter_map(|start| word.strip_prefix(start))
                .any(|rest| rest.len() > 3 && self.knows_form(rest))
    }

    /// Lists leave out many regular forms.
    fn knows_form(&self, word: &str) -> bool {
        let known = |w: &str| self.words.contains(w);
        known(word)
            || ["s", "es", "ed", "d", "ing", "er", "r", "ly", "able"]
                .iter()
                .filter_map(|end| word.strip_suffix(end))
                .any(|stem| stem.len() > 2 && (known(stem) || known(&format!("{stem}e"))))
    }

    /// Known words that are one slip away.
    fn suggestions(&self, word: &str) -> Vec<String> {
        let letters: Vec<char> = word.chars().collect();
        let mut out: Vec<String> = Vec::new();
        let mut add = |candidate: Vec<char>| {
            let candidate: String = candidate.into_iter().collect();
            if self.words.contains(&candidate) && !out.contains(&candidate) {
                out.push(candidate);
            }
        };
        for i in 0..letters.len().saturating_sub(1) {
            let mut swapped = letters.clone();
            swapped.swap(i, i + 1);
            add(swapped);
        }
        for i in 0..letters.len() {
            let mut shorter = letters.clone();
            shorter.remove(i);
            add(shorter);
        }
        for c in 'a'..='z' {
            for i in 0..=letters.len() {
                let mut longer = letters.clone();
                longer.insert(i, c);
                add(longer);
                if i < letters.len() {
                    let mut changed = letters.clone();
                    changed[i] = c;
                    add(changed);
                }
            }
        }
        out.truncate(3);
        out
    }

    pub fn check(&self, tree: &Tree, src: &str) -> Vec<Typo> {
        let mut out = Vec::new();
        self.visit(tree.root_node(), None, src, &mut out);
        out
    }

    fn visit(&self, node: Node, parent: Option<Node>, src: &str, out: &mut Vec<Typo>) {
        let checked = match node.kind() {
            "line_comment" | "block_comment" | "string_fragment" => true,
            "identifier" => parent.is_some_and(|p| {
                let declares = matches!(
                    p.kind(),
                    "variable_declarator" | "formal_parameter" | "method_declaration"
                        | "class_declaration" | "interface_declaration" | "enum_declaration"
                        | "record_declaration" | "enum_constant"
                );
                declares && p.child_by_field_name("name") == Some(node)
            }),
            "package_declaration" | "import_declaration" => return,
            _ => false,
        };
        if checked {
            let start = node.start_byte();
            let text = &src[node.byte_range()];
            for range in words(text) {
                let word = &text[range.clone()];
                let lower = word.to_lowercase();
                if !self.knows(&lower) {
                    let range = start + range.start..start + range.end;
                    let capital = word.starts_with(char::is_uppercase);
                    let fix = |s: String| {
                        let text = if capital { capitalize(&s) } else { s };
                        Fix { title: format!("Change to '{text}'"), range: range.clone(), text }
                    };
                    // Renaming a declaration alone would break its uses.
                    let fixes = if node.kind() == "identifier" {
                        Vec::new()
                    } else {
                        self.suggestions(&lower).into_iter().map(fix).collect()
                    };
                    out.push(Typo { range, word: word.to_owned(), fixes });
                }
            }
        }
        for child in children(node) {
            self.visit(child, Some(node), src, out);
        }
    }
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// Ranges of the English-looking words in a text. Splits camelCase, and
/// leaves out links, paths, keys, tags, colour codes and abbreviations.
fn words(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut offset = 0;
    for piece in text.split_inclusive(char::is_whitespace) {
        let start = offset;
        offset += piece.len();
        let inner = piece.trim_matches(|c: char| !c.is_alphanumeric());
        let technical = inner.contains(['/', '\\', '@', '<', '>', '%', '#', '_', '&', '=', ':', '{'])
            || inner.trim_end_matches('.').contains('.')
            || inner.contains(|c: char| c.is_ascii_digit());
        // Names with underscores are constants, whose parts are words.
        let constant = inner.contains('_')
            && inner.chars().all(|c| c.is_ascii_uppercase() || c == '_');
        if technical && !constant || piece.contains(['§', '%', '&']) {
            continue;
        }
        let mut word: Option<usize> = None;
        let mut previous = ' ';
        for (i, c) in piece.char_indices().chain([(piece.len(), ' ')]) {
            let hump = c.is_uppercase() && previous.is_lowercase();
            if (!c.is_ascii_alphabetic() || hump) && word.is_some() {
                let range = start + word.take().unwrap()..start + i;
                push(text, range, constant, &mut out);
            }
            // The start of "didn't" and "shouldn't" is not a word of its own.
            if c == '\'' && previous == 'n' && piece[i..].starts_with("'t") {
                out.pop();
            }
            if c.is_ascii_alphabetic() && word.is_none() {
                word = Some(i);
            }
            if !c.is_ascii() && c.is_alphabetic() {
                // Another language.
                return out;
            }
            previous = c;
        }
    }
    out
}

fn push(text: &str, range: Range<usize>, constant: bool, out: &mut Vec<Range<usize>>) {
    let word = &text[range.clone()];
    let rest_is_small = word.chars().skip(1).all(char::is_lowercase);
    if word.len() >= 4 && (rest_is_small || constant) {
        out.push(range);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::JavaParser;

    fn typos(src: &str) -> Vec<(String, Vec<String>)> {
        let list = "the player receives a reward when they return guest greet greeter message welcome count maximum";
        let dictionary = Dictionary::new(list.split(' '));
        let tree = JavaParser::default().parse(&ropey::Rope::from_str(src));
        let all = dictionary.check(&tree, src).into_iter();
        all.map(|t| (t.word, t.fixes.into_iter().map(|f| f.text).collect())).collect()
    }

    #[test]
    fn comments_texts_and_declared_names() {
        let src = "// The player recieves a reward\nclass Greeter { int guestCuont; void f() { String s = \"Welcom\"; } }";
        let found = typos(src);
        assert_eq!(found[0], ("recieves".into(), vec!["receives".into()]));
        assert_eq!(found[1], ("Cuont".into(), vec![]), "names have to be renamed instead");
        assert_eq!(found[2], ("Welcom".into(), vec!["Welcome".into()]));
        assert_eq!(found.len(), 3);
    }

    #[test]
    fn technical_texts_are_left_alone() {
        let src = "import xyzzy.Plugh;\n// https://exmaple.com/qwrt some.keyy.here <grene>hi</grene> 12abcd NPE\nclass Greeter { String a = \"&aplyer %plyer% §cplyer\"; int MAXIMUM_COUNT; }";
        assert_eq!(typos(src), []);
    }

    #[test]
    fn regular_forms_are_known() {
        assert!(typos("// greeted greeting greets messages uncounted returned, it shouldn't, didn't").is_empty());
    }

    #[test]
    fn nothing_is_checked_without_a_word_list() {
        assert!(Dictionary::load(&[Path::new("/no/such/list")]).is_none());
    }
}
