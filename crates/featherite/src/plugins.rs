//! Plugins for Featherite. A plugin is one JSON file with templates, rules
//! for files and additions to Gradle builds. It holds no code, so it can't do
//! anything that this file does not allow.

use std::{
    collections::{BTreeMap, HashMap},
    env, fs, io,
    path::{Component, Path, PathBuf},
    process::Command,
};

use featherite_java::{syntax::SyntaxError, templates::Snippet};
use regex::Regex;
use serde::Deserialize;
use sha2::{Digest, Sha256};

const MAX_SIZE: usize = 2 * 1024 * 1024;
/// Plugins that come with the app, so they work without a connection.
const BUNDLED: &[(&str, &str)] = &[
    ("minecraft", include_str!("../../../plugins/minecraft/plugin.json")),
    ("testing", include_str!("../../../plugins/testing/plugin.json")),
    ("spring", include_str!("../../../plugins/spring/plugin.json")),
    ("lombok", include_str!("../../../plugins/lombok/plugin.json")),
    ("database", include_str!("../../../plugins/database/plugin.json")),
    ("json", include_str!("../../../plugins/json/plugin.json")),
    ("logging", include_str!("../../../plugins/logging/plugin.json")),
    ("github", include_str!("../../../plugins/github/plugin.json")),
    ("docker", include_str!("../../../plugins/docker/plugin.json")),
    ("javafx", include_str!("../../../plugins/javafx/plugin.json")),
    ("discord", include_str!("../../../plugins/discord/plugin.json")),
    ("quality", include_str!("../../../plugins/quality/plugin.json")),
    ("benchmarks", include_str!("../../../plugins/benchmarks/plugin.json")),
    ("tools", include_str!("../../../plugins/tools/plugin.json")),
];
const INDEX: &str = include_str!("../../../plugins/index.json");

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Plugin {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    /// What it is about, for the list.
    #[serde(default = "other_group")]
    pub category: String,
    #[serde(default)]
    pub icon: String,
    /// More than the description, in Markdown.
    #[serde(default)]
    pub about: String,
    /// Java code with short names.
    #[serde(default)]
    pub snippets: Vec<PluginSnippet>,
    /// Kinds of files that can be created.
    #[serde(default)]
    pub new_files: Vec<FileKind>,
    #[serde(default)]
    pub templates: Vec<Template>,
    #[serde(default)]
    pub schemas: Vec<Schema>,
    #[serde(default)]
    pub gradle: Vec<GradleAddition>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct PluginSnippet {
    pub label: String,
    pub about: String,
    /// `|` is where the cursor goes.
    pub code: String,
    #[serde(default)]
    pub imports: Vec<String>,
    /// Belongs into a class, and not into a method.
    #[serde(default)]
    pub member: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct FileKind {
    pub id: String,
    pub name: String,
    pub about: String,
    #[serde(default)]
    pub icon: String,
    /// Where it always belongs, such as `.github/workflows/build.yml`. Java
    /// files have none, and go where the user wants them.
    #[serde(default)]
    pub path: Option<String>,
    /// Can hold `{{name}}` and `{{package}}`, which is a whole line.
    pub content: String,
}

/// A value that the user enters.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Field {
    pub id: String,
    pub label: String,
    pub default: String,
    pub pattern: String,
    pub hint: String,
    /// Offered as a list instead of a text field.
    #[serde(default)]
    pub choices: Vec<String>,
}

/// A part of a project that can be left out.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub about: String,
    #[serde(default)]
    pub default: bool,
    /// Another one that has to be on as well.
    #[serde(default)]
    pub needs: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Template {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default = "other_group")]
    pub group: String,
    #[serde(default)]
    pub icon: String,
    pub fields: Vec<Field>,
    #[serde(default)]
    pub options: Vec<Choice>,
    /// Path and content. Both can hold `{{field}}`, and the content also
    /// `{{#option}}...{{/option}}`, or with `^` for when it is off.
    pub files: BTreeMap<String, String>,
    /// Files that are only written with an option.
    #[serde(default)]
    pub when: BTreeMap<String, String>,
}

fn other_group() -> String {
    "Other".into()
}

/// Top-level keys of a YAML file.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Schema {
    pub files: Vec<String>,
    pub keys: Vec<SchemaKey>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct SchemaKey {
    pub name: String,
    pub about: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub values: Vec<String>,
    /// The value names a class of the project.
    #[serde(default)]
    pub java_class: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct GradleAddition {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Offered if the build script contains one of these, or always.
    #[serde(default)]
    pub only_if: Vec<String>,
    /// And does not contain this yet.
    pub missing: String,
    pub kotlin: GradleText,
    pub groovy: GradleText,
    #[serde(default)]
    pub fields: Vec<Field>,
    /// Task to offer afterwards.
    #[serde(default)]
    pub run: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct GradleText {
    /// Line for the `plugins` block.
    #[serde(default)]
    pub plugin: String,
    /// Lines for the `dependencies` block.
    #[serde(default)]
    pub dependencies: Vec<String>,
    /// Goes to the end of the script.
    #[serde(default)]
    pub end: String,
}

/// A plugin in the marketplace.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Offer {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    #[serde(default = "other_group")]
    pub category: String,
    #[serde(default)]
    pub icon: String,
    /// Where to get it. Missing for plugins that come with the app.
    pub url: Option<String>,
    pub sha256: Option<String>,
}

#[derive(Deserialize)]
struct Index {
    plugins: Vec<Offer>,
}

pub type Values = HashMap<String, String>;

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

impl Plugin {
    fn parse(text: &str) -> Result<Self, String> {
        let plugin: Self = serde_json::from_str(text).map_err(|e| format!("The plugin is damaged: {e}"))?;
        if !valid_id(&plugin.id) {
            return Err("The plugin has no valid id".into());
        }
        let fields = plugin.templates.iter().flat_map(|t| &t.fields);
        let fields = fields.chain(plugin.gradle.iter().flat_map(|g| &g.fields));
        for field in fields {
            Regex::new(&field.pattern).map_err(|e| format!("Field {} is damaged: {e}", field.id))?;
        }
        Ok(plugin)
    }
}

/// Templates that are always there, and those of the installed plugins.
pub fn templates(store: &Store) -> Vec<Template> {
    let own = Plugin::parse(include_str!("../assets/java-templates.json"));
    let own = own.map(|p| p.templates).unwrap_or_default();
    // Bundled plugins are only data, so their projects are offered at once.
    let missing = BUNDLED.iter().filter(|(id, _)| store.plugins.iter().all(|p| p.id != *id));
    let bundled = missing.filter_map(|(_, text)| Plugin::parse(text).ok());
    let others = store.plugins.iter().cloned().chain(bundled).flat_map(|p| p.templates);
    // Kinds of the same group stay together, no matter who brings them.
    let mut groups: Vec<Vec<Template>> = Vec::new();
    for template in own.into_iter().chain(others) {
        match groups.iter_mut().find(|g| g[0].group == template.group) {
            Some(group) => group.push(template),
            None => groups.push(vec![template]),
        }
    }
    groups.concat()
}

/// The files that a template would write, in order.
pub fn files_of(template: &Template, values: &Values) -> Vec<String> {
    let wanted = template.files.keys().filter(|p| template.when.get(*p).is_none_or(|o| is_on(values, o)));
    let mut all: Vec<String> = wanted.map(|p| fill(p, values)).collect();
    if template.files.keys().any(|f| f.starts_with("build.gradle")) {
        all.push("gradlew".into());
    }
    all.sort();
    all
}

/// What the marketplace offers.
pub fn offers() -> Vec<Offer> {
    serde_json::from_str::<Index>(INDEX).map(|i| i.plugins).unwrap_or_default()
}

/// The installed plugins, kept as one file each.
pub struct Store {
    folder: PathBuf,
    pub plugins: Vec<Plugin>,
}

impl Store {
    pub fn open() -> Self {
        let data = env::var_os("XDG_DATA_HOME").map(PathBuf::from);
        let data = data.or_else(|| Some(env::home_dir()?.join(".local/share")));
        Self::at(data.unwrap_or_else(env::temp_dir).join("featherite/plugins"))
    }

    pub fn at(folder: PathBuf) -> Self {
        let mut plugins = Vec::new();
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "json") {
                let text = fs::read_to_string(&path).map_err(|e| e.to_string());
                match text.and_then(|t| Plugin::parse(&t)) {
                    Ok(plugin) => plugins.push(plugin),
                    Err(e) => featherite_control::log::write("warn", &format!("Plugin skipped: {e}")),
                }
            }
        }
        plugins.sort_by(|a, b| a.name.cmp(&b.name));
        Self { folder, plugins }
    }

    pub fn has(&self, id: &str) -> bool {
        self.plugins.iter().any(|p| p.id == id)
    }

    /// Adds a plugin, or replaces it with another version.
    pub fn add(&mut self, text: &str) -> Result<(), String> {
        let plugin = Plugin::parse(text)?;
        let failed = |e: io::Error| format!("Can't save the plugin: {e}");
        fs::create_dir_all(&self.folder).map_err(failed)?;
        fs::write(self.folder.join(format!("{}.json", plugin.id)), text).map_err(failed)?;
        self.plugins.retain(|p| p.id != plugin.id);
        self.plugins.push(plugin);
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        if !valid_id(id) {
            return Err("There is no such plugin".into());
        }
        fs::remove_file(self.folder.join(format!("{id}.json"))).map_err(|e| format!("Can't remove the plugin: {e}"))?;
        self.plugins.retain(|p| p.id != id);
        Ok(())
    }

    pub fn schema(&self, file: &str) -> Option<&Schema> {
        self.plugins.iter().flat_map(|p| &p.schemas).find(|s| s.files.iter().any(|f| f == file))
    }

    /// Additions that make sense for this build script.
    pub fn additions(&self, script: &str) -> Vec<&GradleAddition> {
        let all = self.plugins.iter().flat_map(|p| &p.gradle);
        all.filter(|a| !script.contains(&a.missing) && (a.only_if.is_empty() || a.only_if.iter().any(|t| script.contains(t)))).collect()
    }

    pub fn new_files(&self) -> Vec<FileKind> {
        self.plugins.iter().flat_map(|p| p.new_files.iter().cloned()).collect()
    }

    pub fn snippets(&self) -> Vec<Snippet> {
        let all = self.plugins.iter().flat_map(|p| p.snippets.iter().cloned());
        all.map(|s| Snippet { label: s.label, about: s.about, code: s.code, imports: s.imports, member: s.member }).collect()
    }
}

/// What a plugin of the marketplace holds, if it came with the app.
pub fn bundled(id: &str) -> Option<Plugin> {
    let found = BUNDLED.iter().find(|(known, _)| *known == id)?;
    Plugin::parse(found.1).ok()
}

/// Gets the text of a plugin. Blocks while downloading.
pub fn fetch(offer: &Offer) -> Result<String, String> {
    let (Some(url), Some(wanted)) = (&offer.url, &offer.sha256) else {
        let bundled = BUNDLED.iter().find(|(id, _)| *id == offer.id);
        return bundled.map(|(_, text)| (*text).to_owned()).ok_or_else(|| "This plugin has no download".into());
    };
    if !url.starts_with("https://") {
        return Err("The plugin is not offered over a secure connection".into());
    }
    let output = Command::new("curl")
        .args(["--silent", "--show-error", "--fail", "--location", "--max-time", "60"])
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args(["--max-filesize", &MAX_SIZE.to_string(), "--", url])
        .output()
        .map_err(|e| format!("curl is needed for downloads: {e}"))?;
    if !output.status.success() {
        return Err(format!("The download failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    verify(&output.stdout, wanted)?;
    String::from_utf8(output.stdout).map_err(|_| "The plugin is damaged".into())
}

fn verify(bytes: &[u8], wanted: &str) -> Result<(), String> {
    let found: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    if bytes.len() > MAX_SIZE || !found.eq_ignore_ascii_case(wanted) {
        return Err("The download is not the file the marketplace lists, so it was thrown away".into());
    }
    Ok(())
}

/// What is wrong with a value, if something is.
pub fn check_value(field: &Field, value: &str) -> Option<String> {
    let fits = Regex::new(&field.pattern).is_ok_and(|r| r.is_match(value));
    (!fits).then(|| field.hint.clone())
}

pub fn defaults(fields: &[Field]) -> Values {
    fields.iter().map(|f| (f.id.clone(), f.default.clone())).collect()
}

/// What a template starts with.
pub fn start_values(template: &Template) -> Values {
    let mut values = defaults(&template.fields);
    for option in &template.options {
        values.insert(option.id.clone(), option.default.to_string());
    }
    values
}

pub fn is_on(values: &Values, option: &str) -> bool {
    values.get(option).is_some_and(|v| v == "true")
}

/// Also switches what it needs on, and off what can't be without it.
pub fn set_option(template: &Template, values: &mut Values, id: &str, on: bool) {
    values.insert(id.to_owned(), on.to_string());
    for option in &template.options {
        if on && option.id == id {
            if let Some(needed) = option.needs.as_ref().filter(|n| !is_on(values, n)) {
                set_option(template, values, needed, true);
            }
        }
        if !on && option.needs.as_deref() == Some(id) && is_on(values, &option.id) {
            set_option(template, values, &option.id, false);
        }
    }
}

/// Keeps or removes what is between `start` and `end`.
fn section(text: &str, start: &str, end: &str, keep: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, inside, after)) =
        rest.split_once(start).and_then(|(before, r)| r.split_once(end).map(|(i, a)| (before, i, a)))
    {
        out.push_str(before);
        if keep {
            out.push_str(inside);
        }
        rest = after;
    }
    out + rest
}

fn fill(text: &str, values: &Values) -> String {
    let mut out = text.to_owned();
    for (id, value) in values {
        let end = format!("{{{{/{id}}}}}");
        out = section(&out, &format!("{{{{#{id}}}}}"), &end, value == "true");
        out = section(&out, &format!("{{{{^{id}}}}}"), &end, value != "true");
        out = out.replace(&format!("{{{{{id}_lower}}}}"), &value.to_lowercase());
        out = out.replace(&format!("{{{{{id}}}}}"), value);
        out = out.replace(&format!("{{{{{id}_path}}}}"), &value.replace('.', "/"));
    }
    out
}

fn checked(fields: &[Field], values: &Values) -> Result<(), String> {
    for field in fields {
        let value = values.get(&field.id).map_or("", String::as_str);
        if let Some(hint) = check_value(field, value) {
            return Err(format!("{}: {hint}", field.label));
        }
    }
    Ok(())
}

/// Writes a new project into a folder that must not exist or be empty.
pub fn create(template: &Template, values: &Values, folder: &Path) -> Result<(), String> {
    checked(&template.fields, values)?;
    if fs::read_dir(folder).is_ok_and(|mut f| f.next().is_some()) {
        return Err("This folder already has files in it".into());
    }
    let mut files = Vec::new();
    for (path, content) in &template.files {
        if template.when.get(path).is_some_and(|option| !is_on(values, option)) {
            continue;
        }
        let path = PathBuf::from(fill(path, values));
        // A plugin may only write into the new project.
        if !path.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err("The template wants to write outside of the project".into());
        }
        files.push((folder.join(path), fill(content, values)));
    }
    let gradle = template.files.keys().any(|f| f.starts_with("build.gradle"));
    for (path, content) in files {
        let write = || -> io::Result<()> {
            fs::create_dir_all(path.parent().unwrap_or(folder))?;
            fs::write(&path, content)
        };
        write().map_err(|e| format!("Can't write {}: {e}", path.display()))?;
    }
    if gradle {
        featherite_build::wrapper::add(folder).map_err(|e| format!("Can't add the Gradle wrapper: {e}"))?;
    }
    Ok(())
}

/// Adds lines at the end of a block. None if there is no such block.
fn into_block(script: &str, block: &str, lines: &[String]) -> Option<String> {
    let start = Regex::new(&format!(r"(?m)^{block}\s*\{{[ \t]*\n")).ok()?.find(script)?.end();
    // An empty block ends right there.
    let at = if script[start..].starts_with('}') { start } else { start + script[start..].find("\n}")? + 1 };
    let new: String = lines.iter().map(|l| format!("    {l}\n")).collect();
    Some(format!("{}{new}{}", &script[..at], &script[at..]))
}

/// The build script with an addition. Refuses scripts it doesn't understand.
pub fn add_to_gradle(script: &str, kotlin: bool, addition: &GradleAddition, values: &Values) -> Result<String, String> {
    checked(&addition.fields, values)?;
    if script.contains(&addition.missing) {
        return Err("The build script has this already".into());
    }
    let text = if kotlin { &addition.kotlin } else { &addition.groovy };
    let mut out = script.to_owned();
    if !text.plugin.is_empty() {
        out = into_block(&out, "plugins", &[fill(&text.plugin, values)]).ok_or("The build script has no plugins block that could be extended")?;
    }
    if !text.dependencies.is_empty() {
        let lines: Vec<String> = text.dependencies.iter().map(|d| fill(d, values)).collect();
        out = match into_block(&out, "dependencies", &lines) {
            Some(new) => new,
            None if Regex::new(r"(?m)^dependencies\s*\{").is_ok_and(|r| r.is_match(&out)) => return Err("The dependencies block can't be extended".into()),
            None => format!("{}\n\ndependencies {{\n    {}\n}}\n", out.trim_end(), lines.join("\n    ")),
        };
    }
    if !text.end.is_empty() {
        out = format!("{}\n\n{}\n", out.trim_end(), fill(&text.end, values));
    }
    Ok(out)
}

impl Schema {
    /// Missing keys, unknown keys and wrong values. `has_class` knows the
    /// classes of the project, or is None while they are not loaded.
    pub fn check(&self, text: &str, has_class: Option<&dyn Fn(&str) -> bool>) -> Vec<SyntaxError> {
        let mut out = Vec::new();
        let mut seen: Vec<&str> = Vec::new();
        let mut at = 0;
        for line in text.split_inclusive('\n') {
            let start = at;
            at += line.len();
            let Some((key, value)) = line.split_once(':') else { continue };
            if key.is_empty() || key.starts_with([' ', '\t', '#', '-']) {
                continue;
            }
            let name = key.trim().trim_matches(['"', '\'']);
            seen.push(name);
            let Some(known) = self.keys.iter().find(|k| k.name == name) else {
                let near = self.keys.iter().find(|k| close(&k.name, name));
                let message = near.map_or_else(
                    || format!("'{name}' is not a known key of this file"),
                    |k| format!("'{name}' is not a known key. Did you mean '{}'?", k.name),
                );
                out.push(SyntaxError { range: start..start + key.len(), message });
                continue;
            };
            let value = value.split(" #").next().unwrap_or_default().trim();
            let plain = value.trim_matches(['"', '\'']);
            let value_at = start + key.len() + 1 + line[key.len() + 1..].find(value).unwrap_or(0);
            let range = value_at..value_at + value.len();
            // `${version}` is filled in by the build.
            if plain.is_empty() || plain.contains(['$', '@']) {
                continue;
            }
            if !known.values.is_empty() && !known.values.iter().any(|v| v.eq_ignore_ascii_case(plain)) {
                let message = format!("This has to be one of: {}", known.values.join(", "));
                out.push(SyntaxError { range, message });
            } else if known.java_class && has_class.is_some_and(|has| !has(&plain.replace('.', "/"))) {
                out.push(SyntaxError { range, message: format!("There is no class {plain} in this project") });
            }
        }
        for key in self.keys.iter().filter(|k| k.required && !seen.contains(&k.name.as_str())) {
            let end = text.find('\n').unwrap_or(text.len());
            out.push(SyntaxError { range: 0..end, message: format!("'{}' is missing: {}", key.name, key.about) });
        }
        out
    }
}

/// One letter more, less, different, or another case.
fn close(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.to_lowercase().chars().collect(), b.to_lowercase().chars().collect());
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
    same + tail + 1 >= a.len().max(b.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minecraft() -> Plugin {
        Plugin::parse(BUNDLED[0].1).unwrap()
    }

    fn temp(name: &str) -> PathBuf {
        env::temp_dir().join(format!("featherite-plugins-{name}-{}", std::process::id()))
    }

    #[test]
    fn bundled_plugins_match_the_marketplace() {
        let offers = offers();
        assert_eq!(offers.len(), BUNDLED.len());
        for (id, text) in BUNDLED {
            let plugin = Plugin::parse(text).unwrap();
            let offer = offers.iter().find(|o| o.id == *id).unwrap();
            assert_eq!((&plugin.id, &plugin.version), (&offer.id, &offer.version));
            assert_eq!(fetch(offer).unwrap(), *text);
        }
    }

    #[test]
    fn plugins_are_installed_and_removed() {
        let folder = temp("store");
        let mut store = Store::at(folder.clone());
        assert!(!store.has("minecraft"));
        store.add(BUNDLED[0].1).unwrap();
        assert!(Store::at(folder.clone()).has("minecraft"), "still there after a restart");
        assert!(store.add("{}").is_err());
        assert!(store.add(&BUNDLED[0].1.replace("\"id\": \"minecraft\"", "\"id\": \"../x\"")).is_err());
        assert!(store.remove("../minecraft").is_err());
        store.remove("minecraft").unwrap();
        assert!(Store::at(folder.clone()).plugins.is_empty());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn downloads_have_to_be_secure_and_unchanged() {
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(verify(b"abc", hash).is_ok());
        assert!(verify(b"abd", hash).is_err());
        let offer = Offer { url: Some("http://x/y".into()), sha256: Some(hash.into()), ..offers().remove(0) };
        assert!(fetch(&offer).unwrap_err().contains("secure"));
    }

    #[test]
    fn a_paper_project_is_created() {
        let folder = temp("create");
        let template = &minecraft().templates[0];
        let mut values = defaults(&template.fields);
        values.insert("name".into(), "Warps".into());
        values.insert("package".into(), "dev.sample.warps".into());
        create(template, &values, &folder).unwrap();
        let read = |f: &str| fs::read_to_string(folder.join(f)).unwrap();
        assert!(read("src/main/java/dev/sample/warps/Warps.java").contains("class Warps extends JavaPlugin"));
        assert!(read("src/main/resources/plugin.yml").contains("main: dev.sample.warps.Warps\n"));
        assert!(read("build.gradle.kts").contains("run-paper"));
        for file in ["build.gradle.kts", "settings.gradle.kts", "src/main/resources/plugin.yml"] {
            assert!(!read(file).contains("{{"), "{file} has an empty spot");
        }
        assert!(folder.join("gradle/wrapper/gradle-wrapper.jar").is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(folder.join("gradlew")).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111, "gradlew can be started");
        }
        assert!(create(template, &values, &folder).unwrap_err().contains("already has files"));
        values.insert("name".into(), "../x".into());
        assert!(create(template, &values, &temp("other")).is_err());
        fs::remove_dir_all(folder).unwrap();
    }

    /// Adds everything that a plugin can add to a project, and compiles it.
    #[test]
    #[ignore = "needs a connection and a JDK in JAVA_HOME"]
    fn everything_from_plugins_really_builds() {
        let wanted = env::var("FEATHERITE_TEMPLATES").unwrap_or_default();
        let empty = Store { folder: PathBuf::new(), plugins: Vec::new() };
        for (id, text) in BUNDLED.iter().filter(|(id, _)| wanted.is_empty() || wanted.split(',').any(|w| w == *id)) {
            let plugin = Plugin::parse(text).unwrap();
            let base = match *id {
                "minecraft" => "paper",
                "spring" => "spring",
                _ => "application",
            };
            let template = templates(&empty).into_iter().find(|t| t.id == base).unwrap();
            let folder = temp(&format!("added-{id}"));
            create(&template, &start_values(&template), &folder).unwrap();
            let script = folder.join("build.gradle.kts");
            let mut build = fs::read_to_string(&script).unwrap();
            for add in plugin.gradle.iter().filter(|a| !build.contains(&a.missing)).cloned().collect::<Vec<_>>() {
                build = add_to_gradle(&build, true, &add, &defaults(&add.fields)).unwrap();
            }
            fs::write(&script, build).unwrap();
            for (i, kind) in plugin.new_files.iter().enumerate() {
                let set = match *id {
                    "testing" => "test",
                    "benchmarks" => "jmh",
                    _ => "main",
                };
                let sources = folder.join(format!("src/{set}/java/made"));
                crate::new_file::create_from(&folder, &sources, kind, &format!("Made{i}")).unwrap();
            }
            let mut gradle = Command::new("./gradlew");
            gradle.args(["--no-daemon", "--console=plain", "assemble", "testClasses"]);
            if *id == "benchmarks" {
                gradle.arg("jmhClasses");
            }
            let output = gradle.current_dir(&folder).output().unwrap();
            assert!(output.status.success(), "{id}: {}", String::from_utf8_lossy(&output.stderr));
            println!("{id} builds");
            fs::remove_dir_all(folder).unwrap();
        }
    }

    #[test]
    fn plugins_say_what_they_hold() {
        for (id, text) in BUNDLED {
            let plugin = Plugin::parse(text).unwrap();
            let something = plugin.snippets.len() + plugin.new_files.len() + plugin.gradle.len() + plugin.templates.len();
            assert!(something > 1 && !plugin.about.is_empty() && plugin.category != "Other", "{id}");
            for s in &plugin.snippets {
                assert_eq!(s.code.matches('|').count(), 1, "{id}: {}", s.label);
            }
            for k in &plugin.new_files {
                assert!(k.path.is_some() || k.content.starts_with("{{package}}"), "{id}: {}", k.id);
            }
            for a in &plugin.gradle {
                for (kotlin, script) in [(true, "plugins {\n    java\n}\n"), (false, "plugins {\n    id 'java'\n}\n\ndependencies {\n}\n")] {
                    let new = add_to_gradle(script, kotlin, a, &defaults(&a.fields)).unwrap();
                    assert!(new.contains(&a.missing), "{id}: {} is offered again", a.id);
                    assert_eq!(new.matches('{').count(), new.matches('}').count(), "{new}");
                    assert_eq!(new.matches("\ndependencies {").count(), usize::from(!kotlin || !a.kotlin.dependencies.is_empty()), "{new}");
                }
            }
        }
    }

    /// Builds a new project with real Gradle, which downloads the Paper API.
    #[test]
    #[ignore = "needs a connection and a JDK in JAVA_HOME"]
    fn a_new_project_really_builds() {
        // With the usual options, and with all of them the other way round.
        let wanted = env::var("FEATHERITE_TEMPLATES").unwrap_or_default();
        let store = Store { folder: PathBuf::new(), plugins: vec![minecraft()] };
        for template in templates(&store).into_iter().filter(|t| wanted.is_empty() || wanted.split(',').any(|w| w == t.id)) {
            let usual = start_values(&template);
            let mut other = usual.clone();
            for option in &template.options {
                set_option(&template, &mut other, &option.id, !option.default || option.id == "web");
            }
            let runs = if usual == other { vec![usual] } else { vec![usual, other] };
            for (i, values) in runs.into_iter().enumerate() {
                let folder = temp(&format!("build-{}-{i}", template.id));
                create(&template, &values, &folder).unwrap();
                let output = Command::new("./gradlew")
                    .args(["--no-daemon", "--console=plain", "build"])
                    .current_dir(&folder)
                    .output()
                    .unwrap();
                let errors = String::from_utf8_lossy(&output.stderr);
                assert!(output.status.success(), "{} {i}: {errors}", template.id);
                assert!(fs::read_dir(folder.join("build/libs")).unwrap().next().is_some());
                println!("{} {i} builds", template.id);
                fs::remove_dir_all(folder).unwrap();
            }
        }
    }

    #[test]
    fn every_kind_of_project_is_complete() {
        let store = Store { folder: PathBuf::new(), plugins: Vec::new() };
        let all = templates(&store);
        let ids: Vec<&str> = all.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["application", "library", "cli", "desktop", "javafx", "spring", "javalin", "discord", "paper", "velocity"]);
        for template in &all {
            for on in [true, false] {
                let mut values = start_values(template);
                template.options.iter().for_each(|o| set_option(template, &mut values, &o.id, on));
                let folder = temp(&format!("{}-{on}", template.id));
                create(template, &values, &folder).unwrap();
                for file in files_of(template, &values) {
                    assert!(folder.join(&file).is_file(), "{file} was promised");
                }
                assert!(folder.join("gradlew").is_file());
                for file in crate::search::walk(&folder).filter(|f| f.extension().is_some_and(|e| e != "jar")) {
                    let text = fs::read_to_string(&file).unwrap();
                    assert!(!text.contains("{{"), "{} in {}", file.display(), template.id);
                }
                fs::remove_dir_all(folder).unwrap();
            }
            for path in template.when.keys() {
                assert!(template.files.contains_key(path), "{path}");
            }
        }
    }

    #[test]
    fn options_bring_what_they_need() {
        let all = templates(&Store { folder: PathBuf::new(), plugins: Vec::new() });
        let spring = all.iter().find(|t| t.id == "spring").unwrap();
        let mut values = start_values(spring);
        set_option(spring, &mut values, "web", false);
        set_option(spring, &mut values, "thymeleaf", true);
        assert!(is_on(&values, "web"), "pages need the web server");
        set_option(spring, &mut values, "web", false);
        assert!(!is_on(&values, "thymeleaf"));
        assert_eq!(fill("a{{#web}}b{{/web}}{{^web}}c{{/web}}d", &values), "acd");
    }

    #[test]
    fn templates_can_not_write_elsewhere() {
        let mut template = minecraft().templates.remove(0);
        template.files.insert("../evil".into(), String::new());
        let folder = temp("evil");
        assert!(create(&template, &defaults(&template.fields), &folder).unwrap_err().contains("outside"));
        assert!(!folder.exists(), "nothing was written at all");
    }

    #[test]
    fn a_test_server_is_added_to_builds() {
        let plugin = minecraft();
        let add = &plugin.gradle[0];
        let kotlin = "plugins {\n    java\n}\n\ndependencies {\n    compileOnly(\"io.papermc.paper:paper-api:1\")\n}\n";
        let store = Store { folder: PathBuf::new(), plugins: vec![plugin.clone()] };
        assert_eq!(store.additions(kotlin).len(), 1);
        assert!(store.additions("plugins {\n    java\n}\n").is_empty(), "no Minecraft project");
        let out = add_to_gradle(kotlin, true, add, &defaults(&add.fields)).unwrap();
        assert!(out.starts_with("plugins {\n    java\n    id(\"xyz.jpenilla.run-paper\") version \"3.2.0\"\n}\n"), "{out}");
        assert!(out.ends_with("tasks.runServer {\n    minecraftVersion(\"26.4.1\")\n}\n"), "{out}");
        assert!(store.additions(&out).is_empty(), "only once");
        assert!(add_to_gradle(&out, true, add, &defaults(&add.fields)).is_err());
        assert!(add_to_gradle("apply plugin: 'java'", false, add, &defaults(&add.fields)).is_err());
    }

    #[test]
    fn plugin_yml_is_checked() {
        let plugin = minecraft();
        let schema = &plugin.schemas[0];
        let errors = |text: &str| -> Vec<String> {
            let has = |c: &str| c == "a/B";
            schema.check(text, Some(&has)).into_iter().map(|e| e.message).collect()
        };
        let good = "name: X\nversion: ${version}\nmain: a.B\napi-version: '1.21'\ncommands:\n  home:\n    usage: x\nload: STARTUP # early\n";
        assert!(errors(good).is_empty(), "{:?}", errors(good));
        let bad = errors("name: X\nversion: 1\nmain: a.C\nload: LATER\ncomands:\n  x: 1\n");
        assert_eq!(bad.len(), 3, "{bad:?}");
        assert!(bad[0].contains("no class a.C") && bad[1].contains("STARTUP") && bad[2].contains("'commands'"));
        assert!(errors("name: X\n").iter().any(|e| e.starts_with("'main' is missing")));
        assert!(schema.check("name: X\nversion: 1\nmain: a.C\n", None).is_empty(), "classes are not known yet");
    }
}
