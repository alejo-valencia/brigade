use super::Host;
use anyhow::{ensure, Context, Result};
use brigade_core::{
    config::Role,
    git,
    store::{QaOutcome, State},
};
use serde_json::Value;
use std::sync::{Arc, Mutex, MutexGuard};

/// Record a verdict only if the QA checkout still has the exact files of the commit it judges.
pub(super) fn verdict(
    shared: &Arc<Mutex<Host>>,
    h: MutexGuard<Host>,
    id: i64,
    source: i64,
    commit: &str,
    outcome: QaOutcome,
    evidence: &str,
) -> Result<Value> {
    let result = (|| {
        let qa = h.db.task(id)?;
        ensure!(
            qa.state == State::Running && h.cfg.agents[&qa.agent].role == Role::Qa,
            "only a running, independent QA task may record a verdict"
        );
        h.db.verdict_target(&qa, source, commit)?;
        let repo = qa.repo.as_ref().context("QA requires a repository")?;
        let target = h.ws.root.join(&h.cfg.repos[repo].path);
        let checkout = h.ws.tree(repo, id);
        drop(h);
        git::verify_unchanged(&target, commit, &checkout)
            .context("the tested files are not the submitted files")?;
        let mut h = shared.lock().expect("host lock");
        ensure!(
            h.db.task(id)?.state == State::Running,
            "run ended before the verdict was recorded"
        );
        h.db.qa_verdict(&qa, source, commit, outcome, evidence)
    })();
    if let Err(e) = &result {
        let h = shared.lock().expect("host lock");
        h.db.event(id, "tool.rejected", &format!("{e:#}"))?;
    }
    result
}
