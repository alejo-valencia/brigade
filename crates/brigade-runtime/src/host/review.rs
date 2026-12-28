use super::{
    flow::{self, reviewer},
    Host,
};
use anyhow::{ensure, Context, Result};
use brigade_core::{
    config::{Driver, QaPolicy},
    git,
    store::{QaOutcome, Rejection, Relation, State},
};
use serde_json::Value;
use std::sync::{Arc, Mutex, MutexGuard};

/// Record a verdict only if the QA checkout still has the exact files of the commit it judges.
pub(super) fn verdict(
    shared: &Arc<Mutex<Host>>,
    h: MutexGuard<Host>,
    id: i64,
    source: Option<i64>,
    commit: Option<String>,
    outcome: QaOutcome,
    evidence: &str,
) -> Result<Value> {
    let result = (|| {
        let qa = h.db.task(id)?;
        ensure!(
            qa.state == State::Running && reviewer(&h.cfg.agents[&qa.agent].role),
            "only a running, independent QA task may record a verdict"
        );
        let named = h.db.link(id)?.filter(|l| l.relation == Relation::Verifies);
        let source = source
            .or(named.map(|l| l.task))
            .context("name the developer task that you checked in source_task")?;
        let commit = commit
            .or_else(|| qa.base.clone())
            .context("missing the commit of this QA checkout")?;
        let dev = h.db.verdict_target(&qa, source, &commit)?;
        // The harness reports commands, so a pass without any test is visible.
        let recorded = h.cfg.agents[&qa.agent].driver == Driver::Copilot;
        ensure!(
            outcome != QaOutcome::Pass || !recorded || !h.db.commands(id)?.is_empty(),
            "run at least one test before you record a pass"
        );
        let repo = qa.repo.as_ref().context("QA requires a repository")?;
        let target = h.ws.root.join(&h.cfg.repos[repo].path);
        let (checkout, store) = (h.ws.tree(repo, id), h.ws.review_store(source));
        let earlier = h.db.earlier_base(source, &commit)?;
        drop(h);
        let change = super::change(&dev, &store)?;
        let (moved, base) = (flow::earlier(&store, &commit), earlier.unwrap_or_default());
        let tested = if dev.state == State::Merged && change.sha == commit {
            git::Tested::Published(&target)
        } else if change.sha == commit {
            git::Tested::Submitted(change)
        } else {
            git::Tested::Submitted(git::Change {
                store: &moved,
                base: &base,
                sha: &commit,
                ..change
            })
        };
        git::verify_unchanged(tested, &commit, &checkout)
            .context("the tested files are not the submitted files")?;
        let mut h = shared.lock().expect("host lock");
        ensure!(
            h.db.task(id)?.state == State::Running,
            "run ended before the verdict was recorded"
        );
        let record = h.db.qa_verdict(&qa, source, &commit, outcome, evidence)?;
        let dev = h.db.task(source)?;
        let first = dev.repo.as_ref().map(|r| h.cfg.repos[r].qa) == Some(QaPolicy::BeforeMerge);
        if first && outcome == QaOutcome::Fail {
            if dev.state == State::Submitted {
                h.reject(
                    &dev,
                    Rejection::Qa,
                    &format!("{} (task {id}): {evidence}", qa.agent),
                )?;
            } else {
                // Another reviewer was faster. Its correction must also solve this problem.
                h.db.message(id, &dev.agent, evidence)?;
            }
        }
        Ok(record)
    })();
    if let Err(e) = &result {
        let h = shared.lock().expect("host lock");
        h.db.event(id, "tool.rejected", &format!("{e:#}"))?;
    }
    result
}
