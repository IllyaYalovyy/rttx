//! Saved places and commands.
//!
//! A place is a directory to jump to; a command is a piece of shell text
//! with optional `{{name}}` placeholders that the user fills in before it is
//! sent to a pane. Both can be limited to hosts carrying certain tags. The
//! library is the TOML document `library.toml`.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::hosts::Host;
use crate::store::{self, StoreError, Unknown};

/// A directory the user visits often.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// Identifier of the entry.
    #[serde(default = "Uuid::now_v7")]
    pub id: Uuid,
    /// Name shown in the list.
    pub name: String,
    /// The directory, as the user would type it; may start with `~`.
    pub path: String,
    /// Tags of the hosts the place exists on; empty means every host.
    #[serde(default)]
    pub host_tags: Vec<String>,
    /// What the file says about the place that this build does not know.
    #[serde(flatten)]
    pub unknown: Unknown,
}

impl Place {
    /// A place offered on every host.
    pub fn new(name: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            id: Uuid::now_v7(),
            name: name.into(),
            path: path.into(),
            host_tags: Vec::new(),
            unknown: Unknown::default(),
        }
    }

    /// The text that makes a shell change to the place, ending with the
    /// Enter key.
    pub fn cd_command(&self) -> String {
        format!("cd -- {}\r", shell_quote(&self.path))
    }
}

/// What happens when a command is chosen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunMode {
    /// Type the command into the focused pane and press Enter.
    #[default]
    Run,
    /// Type the command into the focused pane and leave it for editing.
    Insert,
    /// Open a new pane and run the command there.
    RunInNewPane,
    /// A way this build does not know, as the file names it. The command
    /// is run as with [`RunMode::Run`], and the name is kept.
    #[serde(untagged)]
    Other(String),
}

/// A value the user supplies when running a command.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parameter {
    /// The placeholder name, as written between `{{` and `}}`.
    pub name: String,
    /// What the value means, shown next to the input field.
    #[serde(default)]
    pub description: String,
    /// Value offered initially.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// Values to choose from; empty means free text.
    #[serde(default)]
    pub choices: Vec<String>,
    /// What the file says about the value that this build does not know.
    #[serde(flatten)]
    pub unknown: Unknown,
}

impl Parameter {
    /// A parameter that is known only by its name.
    pub fn bare(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }
}

/// A saved piece of shell text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    /// Identifier of the entry.
    #[serde(default = "Uuid::now_v7")]
    pub id: Uuid,
    /// Name shown in the list.
    pub title: String,
    /// The shell text; `{{name}}` marks a value to fill in.
    pub body: String,
    /// What the command does.
    #[serde(default)]
    pub description: String,
    /// What happens when the command is chosen.
    #[serde(default)]
    pub run_mode: RunMode,
    /// Tags of the hosts the command applies to; empty means every host.
    #[serde(default)]
    pub host_tags: Vec<String>,
    /// Free-form labels for grouping and searching.
    #[serde(default)]
    pub labels: Vec<String>,
    /// Descriptions of the placeholders in `body`.
    #[serde(default)]
    pub parameters: Vec<Parameter>,
    /// Keys typed after the leader key to choose the command, such as `g s`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    /// What the file says about the command that this build does not know.
    #[serde(flatten)]
    pub unknown: Unknown,
}

impl Command {
    /// A command that runs `body` in the focused pane on every host.
    pub fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            id: Uuid::now_v7(),
            title: title.into(),
            body: body.into(),
            description: String::new(),
            run_mode: RunMode::Run,
            host_tags: Vec::new(),
            labels: Vec::new(),
            parameters: Vec::new(),
            shortcut: None,
            unknown: Unknown::default(),
        }
    }

    /// The values the user has to supply: one entry per placeholder in the
    /// body, in order of appearance. A placeholder described in
    /// `parameters` yields that description, any other a bare parameter.
    pub fn missing_parameters(&self) -> Vec<Parameter> {
        placeholders(&self.body)
            .into_iter()
            .map(|name| {
                self.parameters
                    .iter()
                    .find(|parameter| parameter.name == name)
                    .cloned()
                    .unwrap_or_else(|| Parameter::bare(name))
            })
            .collect()
    }

    /// The text to send to the pane for this command.
    ///
    /// Placeholders are replaced by `values`, falling back to the default
    /// of the declared parameter. Line breaks at the end of the body are
    /// dropped; unless the mode is [`RunMode::Insert`], a carriage return
    /// (the Enter key) is appended so the shell runs the text. Line breaks
    /// inside a multi-line body are sent as they are.
    ///
    /// # Errors
    ///
    /// Returns [`ExpandError`] when a placeholder has neither a value nor a
    /// default.
    pub fn text_to_send(&self, values: &BTreeMap<String, String>) -> Result<String, ExpandError> {
        let mut merged: BTreeMap<String, String> = self
            .parameters
            .iter()
            .filter_map(|parameter| Some((parameter.name.clone(), parameter.default.clone()?)))
            .collect();
        merged.extend(
            values
                .iter()
                .map(|(name, value)| (name.clone(), value.clone())),
        );

        let mut text = expand(self.body.trim_end_matches(['\r', '\n']), &merged)?;
        if self.run_mode != RunMode::Insert {
            text.push('\r');
        }
        Ok(text)
    }
}

/// A placeholder for which no value was given.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("no value for {{{{{0}}}}}")]
pub struct ExpandError(pub String);

/// Quotes `text` so a POSIX shell reads it as one word with that value.
///
/// Words made only of letters, digits and `_@%+=:,./-` are returned as they
/// are, except that a leading `=` is quoted because zsh expands it. Anything
/// else is wrapped in single quotes. A leading `~` or `~/` stays outside the
/// quotes so the shell still expands it to the home directory:
/// `~/my dir` becomes `~/'my dir'`.
pub fn shell_quote(text: &str) -> String {
    if text == "~" {
        return text.to_owned();
    }
    if let Some(rest) = text.strip_prefix("~/") {
        let quoted = if rest.is_empty() {
            String::new()
        } else {
            quote_word(rest)
        };
        return format!("~/{quoted}");
    }
    quote_word(text)
}

fn quote_word(text: &str) -> String {
    let is_plain = |ch: char| ch.is_ascii_alphanumeric() || "_@%+=:,./-".contains(ch);
    if !text.is_empty() && !text.starts_with('=') && text.chars().all(is_plain) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// The names of the placeholders in `body`, each once, in order of first
/// appearance.
///
/// A placeholder is `{{name}}`, optionally with spaces or tabs around the
/// name; a name starts with a letter or underscore and continues with
/// letters, digits and underscores. Anything else between braces is ordinary
/// text.
pub fn placeholders(body: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut position = 0;
    while let Some(placeholder) = next_placeholder(body, position) {
        if !names.iter().any(|name| name == placeholder.name) {
            names.push(placeholder.name.to_owned());
        }
        position = placeholder.end;
    }
    names
}

/// Replaces every placeholder in `body` with its value.
///
/// Values are inserted verbatim, without quoting: the body is shell text
/// and its author decides where quotes belong. Inserted values are not
/// scanned for placeholders again.
///
/// # Errors
///
/// Returns [`ExpandError`] naming the first placeholder missing from
/// `values`.
pub fn expand(body: &str, values: &BTreeMap<String, String>) -> Result<String, ExpandError> {
    let mut text = String::with_capacity(body.len());
    let mut position = 0;
    while let Some(placeholder) = next_placeholder(body, position) {
        let value = values
            .get(placeholder.name)
            .ok_or_else(|| ExpandError(placeholder.name.to_owned()))?;
        text.push_str(&body[position..placeholder.start]);
        text.push_str(value);
        position = placeholder.end;
    }
    text.push_str(&body[position..]);
    Ok(text)
}

/// A `{{name}}` occurrence: the byte range it covers and its name.
struct Placeholder<'a> {
    start: usize,
    end: usize,
    name: &'a str,
}

/// The first placeholder starting at or after byte `from`.
fn next_placeholder(body: &str, from: usize) -> Option<Placeholder<'_>> {
    let mut search = from;
    loop {
        let start = search + body.get(search..)?.find("{{")?;
        let inner = &body[start + 2..];
        if let Some((name, length)) = placeholder_tail(inner) {
            return Some(Placeholder {
                start,
                end: start + 2 + length,
                name,
            });
        }
        // Not a placeholder; in `{{{name}}` one may start at the next brace.
        search = start + 1;
    }
}

/// Parses `name}}` with optional blanks around the name; returns the name
/// and the number of bytes consumed.
fn placeholder_tail(text: &str) -> Option<(&str, usize)> {
    let blank = [' ', '\t'];
    let after_blanks = text.trim_start_matches(blank);
    let name_length = after_blanks
        .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .unwrap_or(after_blanks.len());
    let (name, rest) = after_blanks.split_at(name_length);
    if name.is_empty() || name.starts_with(|ch: char| ch.is_ascii_digit()) {
        return None;
    }
    let rest = rest.trim_start_matches(blank).strip_prefix("}}")?;
    Some((name, text.len() - rest.len()))
}

/// Whether an item with these host tags is offered on `host`.
///
/// An item without tags belongs to every host; otherwise it needs at least
/// one tag in common with the host. Tags are compared without regard to
/// ASCII case.
pub fn matches_host(tags_of_item: &[String], host: &Host) -> bool {
    tags_of_item.is_empty()
        || tags_of_item.iter().any(|tag| {
            host.tags
                .iter()
                .any(|host_tag| host_tag.eq_ignore_ascii_case(tag))
        })
}

/// The saved places and commands.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Library {
    /// The places in display order.
    #[serde(default)]
    pub places: Vec<Place>,
    /// The commands in display order.
    #[serde(default)]
    pub commands: Vec<Command>,
    /// What the file holds besides that this build does not know.
    #[serde(flatten)]
    pub unknown: Unknown,
}

impl Library {
    /// Loads `library.toml`; a missing file yields an empty library.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the file cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self, StoreError> {
        store::load_toml(path)
    }

    /// Saves the library as `library.toml`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the file cannot be written.
    pub fn save(&self, path: &Path) -> Result<(), StoreError> {
        store::save_toml(path, self)
    }

    /// The places offered on `host`, in display order.
    pub fn places_for(&self, host: &Host) -> Vec<&Place> {
        self.places
            .iter()
            .filter(|place| matches_host(&place.host_tags, host))
            .collect()
    }

    /// The commands offered on `host` that match `query`.
    ///
    /// Every whitespace-separated word of the query must occur, ignoring
    /// case, in the command's title, description, labels or body. Commands
    /// with more of the words in their title come first; otherwise the
    /// display order is kept. An empty query matches every command.
    pub fn search(&self, query: &str, host: &Host) -> Vec<&Command> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let mut found: Vec<(usize, &Command)> = self
            .commands
            .iter()
            .filter(|command| matches_host(&command.host_tags, host))
            .filter_map(|command| {
                let title = command.title.to_lowercase();
                let rest = [
                    command.description.as_str(),
                    command.body.as_str(),
                    &command.labels.join("\n"),
                ]
                .join("\n")
                .to_lowercase();
                let in_title = words.iter().filter(|word| title.contains(*word)).count();
                words
                    .iter()
                    .all(|word| title.contains(word) || rest.contains(word))
                    .then_some((in_title, command))
            })
            .collect();
        found.sort_by_key(|(in_title, _)| Reverse(*in_title));
        found.into_iter().map(|(_, command)| command).collect()
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn host_with_tags(tags: &[&str]) -> Host {
        Host {
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            ..Host::local()
        }
    }

    fn tags(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| (*tag).to_owned()).collect()
    }

    fn titles(commands: &[&Command]) -> Vec<String> {
        commands
            .iter()
            .map(|command| command.title.clone())
            .collect()
    }

    #[test]
    fn shell_quoting_leaves_plain_words_alone_and_quotes_the_rest() {
        let cases = [
            ("plain", "plain"),
            ("/usr/local/bin", "/usr/local/bin"),
            (
                "user@host:path/file-1.2_x,y+z%",
                "user@host:path/file-1.2_x,y+z%",
            ),
            ("key=value", "key=value"),
            ("", "''"),
            ("my dir", "'my dir'"),
            ("it's", "'it'\\''s'"),
            ("'", "''\\'''"),
            ("$HOME", "'$HOME'"),
            ("a;b", "'a;b'"),
            ("a\nb", "'a\nb'"),
            ("*", "'*'"),
            ("=ls", "'=ls'"),
            ("naïve", "'naïve'"),
            ("-rf", "-rf"),
        ];
        for (input, expected) in cases {
            assert_eq!(shell_quote(input), expected, "{input:?}");
        }
    }

    #[test]
    fn shell_quoting_keeps_a_home_prefix_expandable() {
        let cases = [
            ("~", "~"),
            ("~/", "~/"),
            ("~/src/rttx", "~/src/rttx"),
            ("~/my dir", "~/'my dir'"),
            ("~/it's here", "~/'it'\\''s here'"),
            ("~bob/src", "'~bob/src'"),
            ("a~", "'a~'"),
            ("~~", "'~~'"),
        ];
        for (input, expected) in cases {
            assert_eq!(shell_quote(input), expected, "{input:?}");
        }
    }

    #[test]
    fn a_place_becomes_a_cd_command() {
        assert_eq!(Place::new("src", "~/src").cd_command(), "cd -- ~/src\r");
        assert_eq!(
            Place::new("docs", "/srv/My Documents").cd_command(),
            "cd -- '/srv/My Documents'\r"
        );
        assert_eq!(Place::new("odd", "-dash").cd_command(), "cd -- -dash\r");
    }

    #[test]
    fn placeholders_are_found_once_each_in_order() {
        let cases: [(&str, &[&str]); 12] = [
            ("echo hi", &[]),
            ("ssh {{host}}", &["host"]),
            ("{{ a }} {{b}} {{\ta\t}}", &["a", "b"]),
            ("{{_x1}}{{Y}}", &["_x1", "Y"]),
            ("{{1x}} {{}} {{ }} {{a b}} {{a-b}}", &[]),
            ("{{a}", &[]),
            ("{a}} {{ a", &[]),
            ("{{{a}}}", &["a"]),
            ("awk '{ print $1 }' {{file}}", &["file"]),
            ("{{ä}} {{ok}}", &["ok"]),
            ("{{a}}{{a}}{{a}}", &["a"]),
            ("{{{{a}}", &["a"]),
        ];
        for (body, expected) in cases {
            assert_eq!(placeholders(body), expected, "{body:?}");
        }
    }

    #[test]
    fn expanding_replaces_every_occurrence_verbatim() {
        let filled = values(&[("host", "db 1"), ("n", "{{host}}")]);
        let cases = [
            ("ssh {{host}}", "ssh db 1"),
            ("{{host}}/{{ host }}", "db 1/db 1"),
            ("no placeholders {here}", "no placeholders {here}"),
            ("{{n}}", "{{host}}"),
            ("{{{host}}}", "{db 1}"),
            ("ünï {{host}} çödé", "ünï db 1 çödé"),
            ("", ""),
        ];
        for (body, expected) in cases {
            assert_eq!(expand(body, &filled).unwrap(), expected, "{body:?}");
        }
    }

    #[test]
    fn expanding_names_the_placeholder_without_a_value() {
        let error = expand("{{a}} {{b}} {{c}}", &values(&[("a", "1")])).unwrap_err();
        assert_eq!(error, ExpandError("b".to_owned()));
        assert_eq!(error.to_string(), "no value for {{b}}");
    }

    #[test]
    fn missing_parameters_use_declarations_where_they_exist() {
        let declared = Parameter {
            name: "env".to_owned(),
            description: "Target environment".to_owned(),
            default: Some("staging".to_owned()),
            choices: vec!["staging".to_owned(), "prod".to_owned()],
            unknown: Unknown::default(),
        };
        let unused = Parameter::bare("unused");
        let command = Command {
            parameters: vec![unused, declared.clone()],
            ..Command::new("Deploy", "deploy {{service}} --env {{env}} # {{service}}")
        };
        assert_eq!(
            command.missing_parameters(),
            vec![Parameter::bare("service"), declared]
        );
        assert_eq!(Command::new("ls", "ls -la").missing_parameters(), vec![]);
    }

    #[test]
    fn a_run_command_ends_with_enter() {
        let command = Command::new("Status", "git status");
        assert_eq!(command.text_to_send(&values(&[])).unwrap(), "git status\r");

        let in_new_pane = Command {
            run_mode: RunMode::RunInNewPane,
            ..Command::new("Top", "htop")
        };
        assert_eq!(in_new_pane.text_to_send(&values(&[])).unwrap(), "htop\r");
    }

    #[test]
    fn an_inserted_command_is_left_for_editing() {
        let command = Command {
            run_mode: RunMode::Insert,
            ..Command::new("Commit", "git commit -m '{{message}}'\n")
        };
        assert_eq!(
            command
                .text_to_send(&values(&[("message", "wip")]))
                .unwrap(),
            "git commit -m 'wip'"
        );
    }

    #[test]
    fn a_multi_line_body_is_sent_as_is_with_one_final_enter() {
        let command = Command::new("Build", "cd build\nmake -j{{jobs}}\n\n");
        assert_eq!(
            command.text_to_send(&values(&[("jobs", "8")])).unwrap(),
            "cd build\nmake -j8\r"
        );
    }

    #[test]
    fn declared_defaults_fill_in_for_values_not_given() {
        let command = Command {
            parameters: vec![Parameter {
                default: Some("staging".to_owned()),
                ..Parameter::bare("env")
            }],
            ..Command::new("Deploy", "deploy {{service}} {{env}}")
        };
        assert_eq!(
            command
                .text_to_send(&values(&[("service", "api")]))
                .unwrap(),
            "deploy api staging\r"
        );
        assert_eq!(
            command
                .text_to_send(&values(&[("service", "api"), ("env", "prod")]))
                .unwrap(),
            "deploy api prod\r"
        );
        assert_eq!(
            command.text_to_send(&values(&[])),
            Err(ExpandError("service".to_owned()))
        );
    }

    #[test]
    fn items_without_tags_match_every_host() {
        assert!(matches_host(&[], &host_with_tags(&[])));
        assert!(matches_host(&[], &host_with_tags(&["prod"])));
    }

    #[test]
    fn tagged_items_need_a_tag_in_common_with_the_host() {
        let item = tags(&["prod", "db"]);
        assert!(matches_host(&item, &host_with_tags(&["db"])));
        assert!(matches_host(&item, &host_with_tags(&["web", "PROD"])));
        assert!(!matches_host(&item, &host_with_tags(&["web"])));
        assert!(!matches_host(&item, &host_with_tags(&[])));
    }

    fn sample_library() -> Library {
        Library {
            places: vec![
                Place::new("Home", "~"),
                Place {
                    host_tags: tags(&["prod"]),
                    ..Place::new("Logs", "/var/log")
                },
            ],
            commands: vec![
                Command {
                    description: "Show the deploy log".to_owned(),
                    ..Command::new("Tail log", "tail -f /var/log/app.log")
                },
                Command {
                    labels: tags(&["git", "daily"]),
                    ..Command::new("Status", "git status")
                },
                Command {
                    host_tags: tags(&["prod"]),
                    ..Command::new("Deploy", "make deploy")
                },
                Command::new("Git log", "git log --oneline"),
            ],
            unknown: Unknown::default(),
        }
    }

    #[test]
    fn an_empty_query_lists_the_commands_of_the_host() {
        let library = sample_library();
        assert_eq!(
            titles(&library.search("", &host_with_tags(&[]))),
            ["Tail log", "Status", "Git log"]
        );
        assert_eq!(
            titles(&library.search("  ", &host_with_tags(&["prod"]))),
            ["Tail log", "Status", "Deploy", "Git log"]
        );
    }

    #[test]
    fn search_looks_at_title_description_labels_and_body() {
        let library = sample_library();
        let host = host_with_tags(&["prod"]);
        let cases: [(&str, &[&str]); 7] = [
            ("STATUS", &["Status"]),
            ("daily", &["Status"]),
            ("oneline", &["Git log"]),
            ("show", &["Tail log"]),
            ("make", &["Deploy"]),
            ("nothing-like-this", &[]),
            ("git   status", &["Status"]),
        ];
        for (query, expected) in cases {
            assert_eq!(titles(&library.search(query, &host)), expected, "{query:?}");
        }
    }

    #[test]
    fn title_matches_rank_before_other_matches() {
        let library = sample_library();
        let host = host_with_tags(&["prod"]);
        // "deploy" is in the description of "Tail log" and the title of
        // "Deploy"; "log" is in two titles and "git" in one of them.
        assert_eq!(
            titles(&library.search("deploy", &host)),
            ["Deploy", "Tail log"]
        );
        assert_eq!(titles(&library.search("git log", &host)), ["Git log"]);
        assert_eq!(
            titles(&library.search("log", &host)),
            ["Tail log", "Git log"]
        );
        assert_eq!(titles(&library.search("git", &host)), ["Git log", "Status"]);
    }

    #[test]
    fn search_skips_commands_of_other_hosts() {
        let library = sample_library();
        assert_eq!(
            titles(&library.search("deploy", &host_with_tags(&[]))),
            ["Tail log"]
        );
    }

    #[test]
    fn places_are_filtered_by_host() {
        let library = sample_library();
        let names = |host: &Host| -> Vec<String> {
            library
                .places_for(host)
                .iter()
                .map(|place| place.name.clone())
                .collect()
        };
        assert_eq!(names(&host_with_tags(&[])), ["Home"]);
        assert_eq!(names(&host_with_tags(&["prod"])), ["Home", "Logs"]);
    }

    #[test]
    fn the_library_round_trips_through_toml() {
        let mut library = sample_library();
        library.commands[0].shortcut = Some("t l".to_owned());
        library.commands[1].run_mode = RunMode::Insert;
        library.commands[2].run_mode = RunMode::RunInNewPane;
        library.commands[2].parameters = vec![
            Parameter::bare("service"),
            Parameter {
                name: "env".to_owned(),
                description: "Where to".to_owned(),
                default: Some("staging".to_owned()),
                choices: tags(&["staging", "prod"]),
                unknown: Unknown::default(),
            },
        ];
        library.commands[3].body = "line one\nline 'two' \"quoted\" \\ back\n".to_owned();

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.toml");
        library.save(&path).unwrap();
        assert_eq!(Library::load(&path).unwrap(), library);
    }

    #[test]
    fn a_hand_written_library_needs_only_the_essentials() {
        let text = r#"
            [[places]]
            name = "Projects"
            path = "~/Projects"

            [[commands]]
            title = "Disk usage"
            body = "du -sh {{dir}}"
            run_mode = "run-in-new-pane"

            [[commands.parameters]]
            name = "dir"
        "#;
        let library: Library = toml::from_str(text).unwrap();
        assert_eq!(library.places[0].path, "~/Projects");
        assert_eq!(library.places[0].host_tags, Vec::<String>::new());
        let command = &library.commands[0];
        assert_eq!(command.run_mode, RunMode::RunInNewPane);
        assert_eq!(command.shortcut, None);
        assert_eq!(command.parameters, vec![Parameter::bare("dir")]);
        assert!(!command.id.is_nil());
    }

    /// `library.toml` as the first build wrote it. This text is never
    /// changed: every later build has to read it as this one does.
    const KEPT: &str = r#"[[places]]
id = "01900000-0000-7000-8000-000000000001"
name = "Logs"
path = "/var/log"
host_tags = ["prod"]

[[commands]]
id = "01900000-0000-7000-8000-000000000002"
title = "Deploy"
body = "deploy {{service}} --to {{env}}"
description = "Ship it"
run_mode = "run-in-new-pane"
host_tags = ["prod"]
labels = ["ops"]
shortcut = "d p"

[[commands.parameters]]
name = "env"
description = "Where to"
default = "staging"
choices = [
    "staging",
    "prod",
]
"#;

    fn kept() -> Library {
        Library {
            places: vec![Place {
                id: "01900000-0000-7000-8000-000000000001".parse().unwrap(),
                name: "Logs".to_owned(),
                path: "/var/log".to_owned(),
                host_tags: tags(&["prod"]),
                unknown: Unknown::default(),
            }],
            commands: vec![Command {
                id: "01900000-0000-7000-8000-000000000002".parse().unwrap(),
                description: "Ship it".to_owned(),
                run_mode: RunMode::RunInNewPane,
                host_tags: tags(&["prod"]),
                labels: tags(&["ops"]),
                parameters: vec![Parameter {
                    name: "env".to_owned(),
                    description: "Where to".to_owned(),
                    default: Some("staging".to_owned()),
                    choices: tags(&["staging", "prod"]),
                    unknown: Unknown::default(),
                }],
                shortcut: Some("d p".to_owned()),
                ..Command::new("Deploy", "deploy {{service}} --to {{env}}")
            }],
            unknown: Unknown::default(),
        }
    }

    #[test]
    fn a_library_of_an_older_build_is_read() {
        assert_eq!(toml::from_str::<Library>(KEPT).unwrap(), kept());
        assert_eq!(toml::to_string_pretty(&kept()).unwrap(), KEPT);
    }

    #[test]
    fn nothing_of_a_library_of_a_newer_build_is_lost_when_it_is_saved() {
        let newer = KEPT
            .replace(
                "[[places]]",
                "format_note = \"written by a later rttx\"\n\n[sync]\nurl = \"https://example.org\"\n\n[[snippets]]\ntext = \"x\"\n\n[[places]]\nicon = \"folder\"",
            )
            .replace("run_mode = \"run-in-new-pane\"", "run_mode = \"run-in-new-tab\"\nconfirm = true")
            .replace("name = \"env\"", "name = \"env\"\nsecret = false")
            + "\n[commands.parameters.check]\npattern = \"^[a-z]+$\"\n\n[commands.schedule]\nevery = \"1h\"\n";
        let library: Library = store::testing::assert_toml_is_kept(&newer);

        // What this build knows is as it was.
        let mut known = library.clone();
        known.unknown = Unknown::default();
        known.places[0].unknown = Unknown::default();
        known.commands[0].unknown = Unknown::default();
        known.commands[0].parameters[0].unknown = Unknown::default();
        known.commands[0].run_mode = RunMode::RunInNewPane;
        assert_eq!(known, kept());
        // A way to run that this build does not know runs in the pane.
        assert_eq!(
            library.commands[0].run_mode,
            RunMode::Other("run-in-new-tab".to_owned())
        );
    }

    #[test]
    fn a_missing_library_file_is_an_empty_library() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            Library::load(&dir.path().join("library.toml")).unwrap(),
            Library::default()
        );
    }
}
