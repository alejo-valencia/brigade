//! Tickets are files that the agents write. Brigade only shows the open ones in the list.
use crate::team::Team;
use std::{fs, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub number: String,
    pub title: String,
    pub state: String,
    pub agent: String,
}
impl Ticket {
    /// Agents write these files by hand, so a small mistake must not hide a ticket.
    pub fn parse(file: &str, text: &str) -> Self {
        let head = text.trim_start().strip_prefix("---").unwrap_or_default();
        let head = head.split("\n---").next().unwrap_or_default();
        let find = |key: &str| {
            let mut lines = head.lines().filter_map(|l| l.split_once(':'));
            let value = lines.find(|(k, _)| k.trim() == key).map_or("", |l| l.1);
            value.trim().trim_matches(['"', '\'']).to_owned()
        };
        let (number, rest) = file.split_once('-').unwrap_or((file, file));
        let or = |value: String, other: String| if value.is_empty() { other } else { value };
        Self {
            number: number.into(),
            title: or(find("title"), rest.replace('-', " ")),
            state: or(find("state"), "no state".into()),
            agent: find("agent"),
        }
    }
    fn open(&self) -> bool {
        !matches!(self.state.as_str(), "done" | "dropped")
    }
    /// For example `014 building, dev-2`.
    pub fn head(&self) -> String {
        let comma = if self.agent.is_empty() { "" } else { ", " };
        format!("{} {}{comma}{}", self.number, self.state, self.agent)
    }
}
impl Team {
    fn ticket_files(&self) -> Vec<PathBuf> {
        let folder = fs::read_dir(self.dir.join("tickets")).into_iter().flatten();
        let mut files: Vec<_> = folder.flatten().map(|f| f.path()).collect();
        files.retain(|f| f.extension().is_some_and(|e| e == "md"));
        files.sort();
        files
    }
    pub fn ticket_file(&self, number: &str) -> Option<PathBuf> {
        let mut files = self.ticket_files().into_iter();
        files.find(|f| {
            let name = f.file_stem().unwrap_or_default().to_string_lossy();
            name.split_once('-').map_or(&*name, |(n, _)| n) == number
        })
    }
    /// The open tickets in `.brigade/tickets`, in the order of their file names.
    pub fn tickets(&self) -> Vec<Ticket> {
        let files = self.ticket_files();
        let tickets = files.iter().filter_map(|f| {
            let name = f.file_stem()?.to_string_lossy();
            Some(Ticket::parse(&name, &fs::read_to_string(f).ok()?))
        });
        tickets.filter(Ticket::open).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_is_readable_also_with_small_mistakes() {
        let t = Ticket::parse(
            "014-balance",
            "---\ntitle: Fix: the \"balance\" of May\nstate: building\nagent: dev-2\n---\nstate: done\n",
        );
        assert_eq!(t.title, "Fix: the \"balance\" of May");
        assert_eq!(t.head(), "014 building, dev-2");
        assert!(t.open());
        let bare = Ticket::parse("015-show-the-year", "Only text");
        assert_eq!(
            (bare.title.as_str(), bare.head().as_str()),
            ("show the year", "015 no state")
        );
        assert!(!Ticket::parse("016-x", "---\nstate: done\n---").open());
    }
}
