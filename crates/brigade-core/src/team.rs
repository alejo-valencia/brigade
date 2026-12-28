//! Changes to the team: suggested by the master, or made by the operator with a command.
use crate::config::{label, Agent, MergeTrigger, Role, Settings, Workspace};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub role: Role,
    pub repo: String,
    /// The default is the name of the repository.
    #[serde(default)]
    pub team: Option<String>,
    /// For a reviewer: judge only changes that touch these paths.
    #[serde(default)]
    pub paths: Vec<String>,
    /// More agents to talk to. The master and the own team are always included.
    #[serde(default)]
    pub contacts: Vec<String>,
    /// Name of an instruction file.
    #[serde(default)]
    pub instructions: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TeamChange {
    /// Agents to add or replace.
    pub agents: BTreeMap<String, Member>,
    pub remove: Vec<String>,
    /// Rules that start a planner after a merge in another repository.
    pub rules: BTreeMap<String, MergeTrigger>,
    pub remove_rules: Vec<String>,
    /// Markdown for `.brigade/roles`, by file name without `.md`.
    pub instructions: BTreeMap<String, String>,
}

impl Settings {
    /// The configuration after a team change. The caller validates and saves it.
    pub fn with_team(&self, change: &TeamChange) -> Result<Self> {
        let mut next = self.clone();
        let master = self.agents.get("master").context("missing master")?;
        for id in &change.remove {
            ensure!(id != "master", "a workspace needs its master");
            ensure!(next.agents.remove(id).is_some(), "no agent {id:?}");
            next.permissions.remove(id);
        }
        for rule in &change.remove_rules {
            ensure!(next.on_merge.remove(rule).is_some(), "no rule {rule:?}");
        }
        for (id, m) in &change.agents {
            ensure!(m.role != Role::Master, "a workspace has one master");
            let old = self.agents.get(id);
            next.agents.insert(
                id.clone(),
                Agent {
                    team: m.team.clone().unwrap_or_else(|| m.repo.clone()),
                    role: m.role.clone(),
                    repo: Some(m.repo.clone()),
                    driver: old.unwrap_or(master).driver.clone(),
                    contacts: m.contacts.clone(),
                    paths: m.paths.clone(),
                    instructions: m.instructions.clone(),
                },
            );
        }
        next.on_merge.extend(change.rules.clone());
        // Keep every contact list complete: the master, the own team, and explicit contacts.
        let teams: Vec<_> = next
            .agents
            .iter()
            .map(|(id, a)| (id.clone(), a.team.clone()))
            .collect();
        for (id, agent) in &mut next.agents {
            let mut contacts: BTreeSet<String> = agent.contacts.drain(..).collect();
            contacts.retain(|c| teams.iter().any(|(known, _)| known == c));
            if id == "master" || change.agents.contains_key(id) {
                contacts.insert("master".into());
            }
            let team = &agent.team;
            let mates = teams.iter().filter(|(_, t)| id == "master" || t == team);
            let changed = |other: &String| {
                change.agents.contains_key(id) || change.agents.contains_key(other)
            };
            contacts.extend(mates.map(|(id, _)| id.clone()).filter(changed));
            contacts.remove(id);
            agent.contacts = contacts.into_iter().collect();
        }
        Ok(next)
    }
}
impl TeamChange {
    /// People and agents write "ios-dev.md" for the instructions named "ios-dev".
    pub fn normalized(mut self) -> Self {
        let plain = |name: &str| name.strip_suffix(".md").unwrap_or(name).to_owned();
        for member in self.agents.values_mut() {
            member.instructions = member.instructions.as_deref().map(plain);
        }
        self.instructions = self
            .instructions
            .into_iter()
            .map(|(name, text)| (plain(&name), text))
            .collect();
        self
    }
    /// Check a suggestion without saving anything.
    pub fn check(&self, ws: &Workspace, current: &Settings) -> Result<()> {
        let mut next = current.with_team(self)?;
        for agent in next.agents.values_mut() {
            // Instruction files are written when the operator accepts the change.
            if agent
                .instructions
                .as_ref()
                .is_some_and(|name| self.instructions.contains_key(name))
            {
                agent.instructions = None;
            }
        }
        for name in self.instructions.keys() {
            ensure!(
                label(name),
                "invalid instruction name {name:?}; use letters, digits, - and _"
            );
        }
        ensure!(
            self.instructions
                .values()
                .all(|t| !t.trim().is_empty() && t.len() <= 16 * 1024),
            "instructions must be 1 byte to 16 KiB"
        );
        next.validate(ws)
    }
    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
            && self.remove.is_empty()
            && self.rules.is_empty()
            && self.remove_rules.is_empty()
            && self.instructions.is_empty()
    }
}
