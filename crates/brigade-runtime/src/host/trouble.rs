//! Runs that cannot continue for a reason outside the work: sign-in, rate limits, wrong models.
use super::{hook, Host};
use anyhow::Result;
use brigade_core::store::State;
use serde_json::json;
use std::time::{Duration, Instant};

/// How often one task starts again by itself after a provider problem.
const RESTARTS: usize = 3;

/// What a live run looks like when nothing moves.
#[derive(Default)]
pub(super) struct Idle {
    since: Option<Instant>,
    /// The last provider error that the harness reported.
    error: Option<(String, Instant)>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trouble {
    SignIn,
    RateLimit,
    Model,
    Other,
}
fn classify(text: &str) -> Trouble {
    let text = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if has(&[
        "is not available",
        "is not supported for model",
        "model_not_supported",
        "model not found",
        "unknown model",
    ]) {
        Trouble::Model
    } else if has(&[
        "rate limit",
        "rate_limit",
        "too many requests",
        "429",
        "quota",
        "limit exceeded",
    ]) {
        Trouble::RateLimit
    } else if has(&[
        "401",
        "unauthorized",
        "not signed in",
        "copilot login",
        "authentication",
        "bad credentials",
        "token expired",
    ]) {
        Trouble::SignIn
    } else {
        Trouble::Other
    }
}
impl Host {
    /// The harness reported an error of its provider. It may still retry by itself.
    pub(super) fn provider_error(&mut self, id: i64, message: &str) -> Result<()> {
        let idle = self.idle.entry(id).or_default();
        if idle.error.as_ref().is_none_or(|(last, _)| last != message) {
            self.db.event(id, "provider.error", message)?;
        }
        idle.error = Some((message.into(), Instant::now()));
        Ok(())
    }
    /// Look at a live Copilot screen one time each second.
    pub(super) fn watch(&mut self, id: i64, screen: &str) -> Result<()> {
        let attached = self.sessions[&id].attached();
        let asking = hook::asks(screen);
        if self.attention.get(&id).is_some_and(|a| a.over(asking)) {
            self.attention.remove(&id);
        } else if asking && !attached && !self.attention.contains_key(&id) {
            let text = "answer the question in its terminal".to_owned();
            self.attention.insert(id, hook::Attention::question(text));
        }
        let ready = self.ready.contains(&id);
        let started = self.sessions[&id].since;
        let idle = self.idle.entry(id).or_default();
        if asking || attached || screen.contains("ctrl+c interrupt") {
            idle.since = None;
            return Ok(());
        }
        let quiet = idle.since.get_or_insert_with(Instant::now).elapsed();
        let failed = idle.error.is_some() && quiet > Duration::from_secs(4);
        // A session that never reached Brigade has a start problem, such as a wrong model name.
        let stuck = !ready
            && quiet > Duration::from_secs(15)
            && started.elapsed() > Duration::from_secs(25);
        if (failed || stuck) && self.db.task(id)?.state == State::Running {
            let reported = idle.error.take().map(|(message, _)| message);
            let shown = || {
                let words = ["error", "failed", "not available", "not supported", "login"];
                let mut lines = screen.lines().map(str::trim);
                let line = lines.find(|l| words.iter().any(|w| l.to_lowercase().contains(w)));
                line.unwrap_or("the session did not start its work")
                    .to_owned()
            };
            let message = reported.unwrap_or_else(shown);
            self.give_up(id, &message)?;
        }
        Ok(())
    }
    /// Stop a run that cannot continue, and decide when its task and its model may start again.
    pub(super) fn give_up(&mut self, id: i64, message: &str) -> Result<()> {
        let model = self.db.run_route(id)?.model;
        let trouble = classify(message);
        let pause = |minutes: u64, why: &str| {
            (
                Instant::now() + Duration::from_secs(60 * minutes),
                why.to_owned(),
            )
        };
        let block = match trouble {
            Trouble::SignIn => {
                self.paused = true;
                self.alert = Some(
                    "Copilot is not signed in. Run `copilot login`, then `brigade resume`.".into(),
                );
                None
            }
            Trouble::RateLimit => Some(pause(10, "rate limited by the provider")),
            Trouble::Model => Some(pause(24 * 60, "refused by the provider")),
            Trouble::Other => Some(pause(2, "failing at the provider")),
        };
        if let Some(block) = block {
            self.blocked.insert(model.clone(), block);
        }
        let again = self.db.restarts(id)? < RESTARTS;
        let detail =
            json!({"model":model,"problem":format!("{trouble:?}"),"message":message,"again":again});
        self.db.event(id, "provider.failed", &detail.to_string())?;
        self.stop_run(id, &format!("the provider stopped this run: {message}"))?;
        if again {
            self.restart.insert(id);
        }
        Ok(())
    }
    /// Why each blocked model cannot start now.
    pub(super) fn unavailable(&self) -> std::collections::BTreeMap<String, String> {
        let now = Instant::now();
        let active = self.blocked.iter().filter(|(_, (until, _))| *until > now);
        active
            .map(|(model, (until, why))| {
                let minutes = (*until - now).as_secs() / 60 + 1;
                (model.clone(), format!("{why}; next try in {minutes} min"))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_messages_lead_to_the_right_reaction() {
        for (text, expected) in [
            ("Model \"x\" is not available.", Trouble::Model),
            (
                "Reasoning effort \"max\" is not supported for model \"y\".",
                Trouble::Model,
            ),
            (
                "{\"message\":\"scripted 429 Too Many Requests\"}",
                Trouble::RateLimit,
            ),
            ("You have exceeded your rate limit", Trouble::RateLimit),
            ("401 Unauthorized", Trouble::SignIn),
            ("500 Internal Server Error", Trouble::Other),
            ("connection reset", Trouble::Other),
        ] {
            assert_eq!(classify(text), expected, "{text}");
        }
    }
}
