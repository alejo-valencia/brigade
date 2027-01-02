//! A ticket is a Markdown file. People and agents can write it by hand. The line `state:` at its
//! start says what happens with it, and Brigade writes this line.
use crate::project::Project;
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    /// Nobody starts it until the user wants it.
    #[default]
    Draft,
    Ready,
    Working,
    /// It needs an answer of the user.
    Asks,
    /// It continues by itself when something outside is ready.
    Waits,
    /// Its work is merged, and the publish command runs.
    Publishing,
    Done,
    Dropped,
}
const STATES: [(State, &str); 8] = [
    (State::Draft, "draft"),
    (State::Ready, "ready"),
    (State::Working, "working"),
    (State::Asks, "asks"),
    (State::Waits, "waits"),
    (State::Publishing, "publishing"),
    (State::Done, "done"),
    (State::Dropped, "dropped"),
];
impl State {
    pub fn name(self) -> &'static str {
        let mut states = STATES.iter();
        states.find(|s| s.0 == self).map_or("draft", |s| s.1)
    }
    pub fn open(self) -> bool {
        !matches!(self, Self::Done | Self::Dropped)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ticket {
    /// For example `014`.
    pub number: String,
    /// The rest of the file name.
    pub name: String,
    pub title: String,
    pub state: State,
    pub folder: String,
    /// It starts when these tickets are merged.
    pub after: Vec<String>,
    pub first: bool,
    /// Work in the folder itself, and not in a checkout.
    pub direct: bool,
    pub model: Option<String>,
    /// Everything below the settings.
    pub text: String,
    pub file: PathBuf,
}
/// The settings at the start of a file, and the text below them.
fn parts(file: &str) -> (&str, &str) {
    let text = file.trim_start();
    let inner = text.strip_prefix("---").and_then(|t| t.split_once("\n---"));
    inner.unwrap_or(("", text))
}
fn value<'a>(head: &'a str, key: &str) -> &'a str {
    let mut lines = head.lines().filter_map(|l| l.split_once(':'));
    let value = lines.find(|(k, _)| k.trim() == key).map_or("", |l| l.1);
    value.trim().trim_matches(['"', '\''])
}
/// `7`, `07` and `007` are the same ticket.
pub fn same(a: &str, b: &str) -> bool {
    match (a.parse::<u32>(), b.parse::<u32>()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}
pub fn numbers(list: &str) -> Vec<String> {
    let words = list.split(|c: char| !c.is_ascii_digit());
    let words = words.filter_map(|w| w.parse::<u32>().ok());
    words.map(|n| format!("{n:03}")).collect()
}
impl Ticket {
    /// A small mistake in a file must not hide a ticket.
    fn parse(file: &Path, text: &str) -> Self {
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        let (number, name) = stem.split_once('-').unwrap_or((&stem, ""));
        let (head, body) = parts(text);
        let yes = |key: &str| matches!(value(head, key), "yes" | "true");
        let some = |key: &str| Some(value(head, key).to_owned()).filter(|v| !v.is_empty());
        let state = value(head, "state");
        let state = STATES.iter().find(|s| s.1 == state);
        Self {
            number: number.into(),
            name: name.into(),
            title: some("title").unwrap_or_else(|| name.replace('-', " ")),
            state: state.map(|s| s.0).unwrap_or_default(),
            folder: some("folder").unwrap_or_else(|| ".".into()),
            after: numbers(value(head, "after")),
            first: yes("first"),
            direct: matches!(value(head, "checkout"), "no" | "false"),
            model: some("model"),
            text: body.trim().into(),
            file: file.into(),
        }
    }
    /// The text of the last part with this title.
    pub fn section(&self, title: &str) -> Option<&str> {
        let text = self.text.rsplit_once(&format!("## {title}\n"))?.1;
        Some(text.split("\n## ").next().unwrap_or(text).trim())
    }
    /// One line about what the work changed.
    pub fn result(&self) -> Option<&str> {
        let mut lines = self.section("Result")?.lines().map(str::trim);
        lines.find(|l| !l.is_empty())
    }
}
/// Change one line of the settings, and keep the rest of the file as it is.
fn with(file: &str, key: &str, new: &str) -> String {
    let (head, text) = parts(file);
    let mut found = false;
    let mut lines: Vec<String> = Vec::new();
    for line in head.lines().filter(|l| !l.trim().is_empty()) {
        if line.split_once(':').is_some_and(|(k, _)| k.trim() == key) {
            found = true;
            lines.push(format!("{key}: {new}"));
        } else {
            lines.push(line.into());
        }
    }
    if !found {
        lines.push(format!("{key}: {new}"));
    }
    let gap = if head.is_empty() { "\n\n" } else { "" };
    format!("---\n{}\n---{gap}{text}", lines.join("\n"))
}
/// A short name for files, branches and tabs.
fn slug(title: &str) -> String {
    let plain = |c: char| {
        let plain = c.is_ascii_alphanumeric();
        if plain {
            c.to_ascii_lowercase()
        } else {
            ' '
        }
    };
    let text: String = title.chars().map(plain).collect();
    let mut name = String::new();
    for word in text.split_whitespace() {
        let word = &word[..word.len().min(32)];
        if !name.is_empty() {
            if name.len() + word.len() > 32 {
                break;
            }
            name.push('-');
        }
        name.push_str(word);
    }
    if name.is_empty() {
        name.push_str("ticket");
    }
    name
}

/// What `brigade add` gets.
#[derive(Default)]
pub struct New {
    /// The first line is the title.
    pub text: String,
    pub folder: Option<String>,
    pub after: Vec<String>,
    pub first: bool,
    pub draft: bool,
    pub direct: bool,
    pub model: Option<String>,
}

impl Project {
    /// All tickets, in the order of their numbers.
    pub fn tickets(&self) -> Vec<Ticket> {
        let folder = fs::read_dir(self.dir.join("tickets")).into_iter().flatten();
        let files = folder.flatten().map(|f| f.path());
        let files = files.filter(|f| f.extension().is_some_and(|e| e == "md"));
        let tickets = files.filter_map(|f| Some(Ticket::parse(&f, &fs::read_to_string(&f).ok()?)));
        let mut tickets: Vec<_> = tickets.collect();
        tickets.sort_by_key(|t| (t.number.parse::<u32>().unwrap_or(u32::MAX), t.name.clone()));
        tickets
    }
    pub fn ticket(&self, number: &str) -> Result<Ticket> {
        let mut tickets = self.tickets().into_iter();
        let found = tickets.find(|t| same(&t.number, number));
        found.with_context(|| format!("there is no ticket {number}"))
    }
    pub fn add(&self, new: New) -> Result<Ticket> {
        let text = new.text.trim();
        let (title, request) = text.split_once('\n').unwrap_or((text, ""));
        let title = title.trim_start_matches('#').trim();
        ensure!(!title.is_empty(), "the ticket is empty");
        let settings = self.settings()?;
        let folders = settings.folders();
        let folder = match new.folder {
            Some(folder) => folder.trim_end_matches('/').to_owned(),
            None if folders.len() == 1 => folders[0].into(),
            None if folders.is_empty() => ".".into(),
            None => bail!(
                "say where the work is, with --in <folder>: {}",
                folders.join(", ")
            ),
        };
        ensure!(
            self.root.join(&folder).is_dir(),
            "there is no folder {folder:?} in {}",
            self.root.display()
        );
        let _guard = self.guard()?;
        let known = self.tickets();
        for number in &new.after {
            let found = known.iter().any(|t| same(&t.number, number));
            ensure!(found, "there is no ticket {number}");
        }
        let used = known.iter().filter_map(|t| t.number.parse::<u32>().ok());
        let number = format!("{:03}", used.max().unwrap_or(0) + 1);
        let state = if new.draft {
            State::Draft
        } else {
            State::Ready
        };
        let mut head = format!(
            "title: {title}\nstate: {}\nfolder: {folder}\n",
            state.name()
        );
        if !new.after.is_empty() {
            head.push_str(&format!("after: [{}]\n", new.after.join(", ")));
        }
        if new.first {
            head.push_str("first: yes\n");
        }
        if new.direct {
            head.push_str("checkout: no\n");
        }
        if let Some(model) = new.model {
            head.push_str(&format!("model: {model}\n"));
        }
        let folder = self.dir.join("tickets");
        fs::create_dir_all(&folder)?;
        let path = folder.join(format!("{number}-{}.md", slug(title)));
        let text = format!("---\n{head}---\n\n{}\n", request.trim());
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(text.as_bytes())?;
        self.record(&number, if new.draft { "draft" } else { "added" }, title)?;
        Ok(Ticket::parse(&path, &text))
    }
    /// Write a ticket in one step, so that nobody reads half of it. The caller has the guard.
    fn rewrite(&self, ticket: &Ticket, change: impl FnOnce(String) -> String) -> Result<()> {
        let text = change(fs::read_to_string(&ticket.file)?);
        let new = self.dir.join("run/ticket.new");
        fs::write(&new, text)?;
        Ok(fs::rename(new, &ticket.file)?)
    }
    /// The caller has the guard.
    pub fn set_state(&self, ticket: &Ticket, state: State) -> Result<()> {
        self.rewrite(ticket, |t| with(&t, "state", state.name()))
    }
    /// Add a part to the end of a ticket. The caller has the guard.
    pub fn append(&self, ticket: &Ticket, title: &str, text: &str) -> Result<()> {
        self.rewrite(ticket, |t| {
            format!("{}\n\n## {title}\n\n{}\n", t.trim_end(), text.trim())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_is_readable_also_with_small_mistakes() {
        let parse = |name: &str, text: &str| Ticket::parse(Path::new(name), text);
        let t = parse(
            "014-balance.md",
            "---\ntitle: Fix: the \"balance\" of May\nstate: working\nfolder: web\nafter: [3, 012]\nfirst: yes\ncheckout: no\n---\n\nThe request\nstate: done\n\n## Result\n\nOld.\n\n## Result\n\nMay is correct.\nMore.\n\n## Note\n\nx\n",
        );
        assert_eq!(t.title, "Fix: the \"balance\" of May");
        assert_eq!((t.state, t.folder.as_str()), (State::Working, "web"));
        assert_eq!(t.after, ["003", "012"]);
        assert!(t.first && t.direct);
        assert_eq!(t.result(), Some("May is correct."));
        let bare = parse("015-show-the-year.md", "Only text");
        assert_eq!(
            (bare.title.as_str(), bare.state, bare.text.as_str()),
            ("show the year", State::Draft, "Only text")
        );
        // A word of an older version is not a reason to start something.
        let old = parse("1-x.md", "---\nstate: building\n---");
        assert_eq!(old.state, State::Draft);
        assert!(same("7", "007") && !same("7", "070"));
    }

    #[test]
    fn a_new_state_changes_only_its_own_line() {
        let file = "---\ntitle: A: b\nstate: ready\nmine: kept\n---\n\nText\nstate: ready\n";
        let new = with(file, "state", "done");
        assert_eq!(new, file.replacen("ready", "done", 1));
        let t = Ticket::parse(Path::new("001-a.md"), &with("Only text", "state", "ready"));
        assert_eq!((t.state, t.text.as_str()), (State::Ready, "Only text"));
    }

    #[test]
    fn a_title_makes_a_short_file_name() {
        assert_eq!(slug("Día 3: fix `total`!"), "d-a-3-fix-total");
        assert_eq!(slug("¿?"), "ticket");
        let long = slug("A very long title that has many more words than a name needs");
        assert!(long.len() <= 33 && !long.ends_with('-'), "{long}");
    }
}
