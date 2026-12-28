use crate::config::{label, Profile, Role, Route};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub capability: Profile,
    pub input_aic_per_million: f64,
    pub output_aic_per_million: f64,
    #[serde(default)]
    pub long_context: bool,
    #[serde(default)]
    pub efforts: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub models: BTreeMap<String, Model>,
    pub max_estimated_aic: Option<f64>,
    #[serde(default)]
    pub workload_estimates: BTreeMap<String, WorkloadEstimate>,
}

impl Policy {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=64).contains(&self.models.len()),
            "a selector requires 1 to 64 named models"
        );
        let valid_cost = |n: f64| n.is_finite() && (0.0..=1_000_000.0).contains(&n);
        ensure!(
            self.max_estimated_aic.is_none_or(valid_cost),
            "invalid selector credit ceiling"
        );
        for (id, m) in &self.models {
            ensure!(
                !id.is_empty()
                    && id.len() <= 160
                    && !id.eq_ignore_ascii_case("auto")
                    && !id.starts_with('-')
                    && !id.chars().any(|c| c.is_control() || c.is_whitespace()),
                "selector requires a named model ID, not {id:?}"
            );
            ensure!(
                valid_cost(m.input_aic_per_million) && valid_cost(m.output_aic_per_million),
                "invalid credit rate for {id}"
            );
            ensure!(
                m.efforts
                    .iter()
                    .all(|e| matches!(e.as_str(), "low" | "medium" | "high" | "xhigh" | "max")),
                "invalid supported effort for {id}"
            );
        }
        for (agent, w) in &self.workload_estimates {
            ensure!(
                label(agent)
                    && (1..=1_000_000).contains(&w.samples)
                    && (1..=100_000_000).contains(&w.tokens.input)
                    && (1..=100_000_000).contains(&w.tokens.output)
                    && !w.source.trim().is_empty()
                    && w.source.len() <= 512,
                "invalid workload calibration for {agent}"
            );
        }
        Ok(())
    }
}

pub fn role_profile(role: &Role) -> Profile {
    match role {
        Role::Master | Role::Pm => Profile::Deep,
        // QA is the last guard before a merge, so it does not default to the weakest level.
        Role::Developer | Role::Qa => Profile::Balanced,
        Role::Security => Profile::Deep,
    }
}

/// Work where two actors, a crash or a retry can corrupt state.
const STATE: &[&str] = &[
    "atomic",
    "atomically",
    "atomicity",
    "concurrency",
    "concurrent",
    "concurrently",
    "conflict",
    "conflicts",
    "corrupt",
    "corruption",
    "crash",
    "crashes",
    "deadlock",
    "deadlocks",
    "distributed",
    "idempotency",
    "idempotent",
    "migrate",
    "migrates",
    "migrating",
    "migration",
    "offline",
    "race",
    "races",
    "racing",
    "recover",
    "recovery",
    "retries",
    "retry",
    "rollback",
    "schema",
    "serialize",
    "serializes",
    "serializing",
    "simultaneous",
    "simultaneously",
    "transaction",
    "transactions",
];
/// Work where a mistake exposes people, money or access.
const TRUST: &[&str] = &[
    "auth",
    "authentication",
    "authorization",
    "balance",
    "charge",
    "charges",
    "credential",
    "credentials",
    "csrf",
    "decrypt",
    "encrypt",
    "encryption",
    "exploit",
    "hash",
    "injection",
    "login",
    "password",
    "passwords",
    "payment",
    "payments",
    "permission",
    "permissions",
    "privacy",
    "private",
    "secret",
    "secrets",
    "security",
    "tenant",
    "token",
    "tokens",
    "vulnerability",
    "xss",
];
/// Words that describe appearance. They cancel a trust or state word such as "login button".
const LOOK: &[&str] = &[
    "button",
    "color",
    "colour",
    "icon",
    "label",
    "margin",
    "padding",
    "placeholder",
    "spacing",
    "tooltip",
    "wording",
];
const PHRASES: &[&[&str]] = &[
    &["same", "time"],
    &["at", "once"],
    &["roll", "back"],
    &["cross", "repo"],
    &["cross", "repository"],
    &["across", "repos"],
    &["across", "repositories"],
    &["wire", "format"],
    &["bad", "reply"],
    &["bad", "server", "reply"],
    &["lost", "reply"],
    &["lose", "data"],
    &["data", "loss"],
    &["another", "user"],
    &["another", "customer"],
    &["another", "tenant"],
    &["signed", "out"],
    &["cannot", "read"],
    &["app", "closes"],
];

/// Estimate the difficulty from the words of a brief. This is a floor and a safety net: the
/// planner also states a level, and the higher of the two applies.
pub fn assess(role: &Role, title: &str, scope: &str) -> (Profile, &'static str) {
    if role.plans() {
        return (
            Profile::Deep,
            "planning sets the direction for every other task",
        );
    }
    let words: Vec<_> = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let has = |terms: &[&str]| words.iter().any(|w| terms.contains(&w.as_str()));
    let markdown = scope.ends_with(".md");
    let editorial = has(&["typo", "typos", "spelling", "copyedit", "wording"]);
    if editorial
        || (markdown
            && has(&[
                "clarify",
                "correct",
                "document",
                "fix",
                "formatting",
                "update",
            ]))
    {
        return (Profile::Fast, "localized editorial work");
    }
    if !has(LOOK) {
        if has(TRUST) {
            return (Profile::Deep, "access, money or private data");
        }
        if has(STATE)
            || PHRASES
                .iter()
                .any(|p| words.windows(p.len()).any(|w| w == *p))
        {
            return (
                Profile::Deep,
                "coordination, migration, or state-integrity work",
            );
        }
    }
    (role_profile(role), "role baseline; no stronger task signal")
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Outcomes {
    pub passes: u32,
    pub failures: u32,
}

#[derive(Debug, Serialize)]
pub struct Comparison {
    model: String,
    capability: Profile,
    input_aic_per_million: f64,
    output_aic_per_million: f64,
    estimated_aic: f64,
    history: Outcomes,
    adjusted_aic: f64,
    excluded: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenEstimate {
    input: u32,
    output: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkloadEstimate {
    pub tokens: TokenEstimate,
    pub samples: u32,
    pub source: String,
}

#[derive(Debug, Serialize)]
pub struct Decision {
    pub mode: &'static str,
    pub profile: Profile,
    pub difficulty: Profile,
    pub reason: &'static str,
    pub route: Option<Route>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_tokens: Option<TokenEstimate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calibration: Option<WorkloadEstimate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_estimated_aic: Option<f64>,
    pub candidates: Vec<Comparison>,
}

impl Decision {
    pub fn fixed(profile: Profile, route: Route) -> Self {
        Self {
            mode: "profile",
            difficulty: profile,
            profile,
            reason: "configured profile route",
            route: Some(route),
            estimated_tokens: None,
            calibration: None,
            max_estimated_aic: None,
            candidates: Vec::new(),
        }
    }
}

pub fn select(
    policy: &Policy,
    template: &Route,
    profile: Profile,
    assessment: (Profile, &'static str),
    history: &BTreeMap<String, Outcomes>,
    agent: &str,
) -> Decision {
    let difficulty = profile.max(assessment.0);
    let calibration = policy.workload_estimates.get(agent);
    let (input, output) = if let Some(w) = calibration {
        (w.tokens.input, w.tokens.output)
    } else {
        match difficulty {
            Profile::Fast => (12_000, 1_000),
            Profile::Balanced => (40_000, 2_500),
            Profile::Deep => (100_000, 5_000),
        }
    };
    let mut candidates: Vec<_> = policy
        .models
        .iter()
        .map(|(id, m)| {
            let estimated = (f64::from(input) * m.input_aic_per_million
                + f64::from(output) * m.output_aic_per_million)
                / 1_000_000.0;
            let h = history.get(id).copied().unwrap_or_default();
            // Two prior passes and one prior failure prevent one outcome dominating a cold start.
            let adjusted =
                estimated * f64::from(h.passes + h.failures + 3) / f64::from(h.passes + 2);
            let excluded = if m.capability < difficulty {
                Some("below required capability")
            } else if template.context.as_deref() == Some("long_context") && !m.long_context {
                Some("long context not supported")
            } else if template
                .effort
                .as_ref()
                .is_some_and(|e| !m.efforts.contains(e))
            {
                Some("requested effort not supported")
            } else if policy.max_estimated_aic.is_some_and(|max| estimated > max) {
                Some("above estimated credit ceiling")
            } else if h.passes + h.failures >= 3 && h.passes * 3 < h.passes + h.failures {
                Some("fewer than one in three comparable outcomes passed")
            } else {
                None
            };
            Comparison {
                model: id.clone(),
                capability: m.capability,
                input_aic_per_million: m.input_aic_per_million,
                output_aic_per_million: m.output_aic_per_million,
                estimated_aic: estimated,
                history: h,
                adjusted_aic: adjusted,
                excluded,
            }
        })
        .collect();
    candidates.sort_by(|a, b| {
        a.excluded
            .is_some()
            .cmp(&b.excluded.is_some())
            .then_with(|| a.adjusted_aic.total_cmp(&b.adjusted_aic))
            .then_with(|| b.capability.cmp(&a.capability))
            .then_with(|| a.model.cmp(&b.model))
    });
    let route = candidates
        .first()
        .filter(|c| c.excluded.is_none())
        .map(|c| Route {
            model: c.model.clone(),
            ..template.clone()
        });
    Decision {
        mode: "adaptive",
        profile,
        difficulty,
        reason: if profile > assessment.0 {
            "requested profile sets the difficulty floor"
        } else {
            assessment.1
        },
        route,
        estimated_tokens: Some(TokenEstimate { input, output }),
        calibration: calibration.cloned(),
        max_estimated_aic: policy.max_estimated_aic,
        candidates,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn eligibility_precedes_price_even_for_a_free_model() {
        let model = |cap, rate, long, effort: &[&str]| {
            json!({"capability":cap,"input_aic_per_million":rate,
                        "output_aic_per_million":rate,"long_context":long,"efforts":effort})
        };
        let high = &["high"][..];
        let policy: Policy = serde_json::from_value(json!({"max_estimated_aic":2,"models":{
            "shallow":model("fast",0,true,high), "short":model("deep",0,false,high),
            "no-effort":model("deep",0,true,&[]), "expensive":model("deep",30,true,high),
            "unreliable":model("deep",0,true,high), "qualified":model("deep",10,true,high)
        }}))
        .unwrap();
        policy.validate().unwrap();
        let history = BTreeMap::from([(
            "unreliable".into(),
            Outcomes {
                passes: 0,
                failures: 3,
            },
        )]);
        let template = Route {
            model: "auto".into(),
            effort: Some("high".into()),
            context: Some("long_context".into()),
        };
        let d = select(
            &policy,
            &template,
            Profile::Fast,
            assess(&Role::Qa, "Verify crash recovery", "."),
            &history,
            "test-qa",
        );
        let selected = d.route.unwrap();
        assert_eq!(
            (
                selected.model.as_str(),
                selected.effort.as_deref(),
                selected.context.as_deref()
            ),
            ("qualified", Some("high"), Some("long_context"))
        );
        assert_eq!(d.difficulty, Profile::Deep);
        assert_eq!(d.candidates[0].estimated_aic, 1.05);
        assert!(d.candidates[1..].iter().all(|c| c.excluded.is_some()));
    }

    #[test]
    fn equivalent_concurrency_briefs_share_a_tier_and_use_measured_workload() {
        for phrase in [
            "Atomic update",
            "Update atomically",
            "Race distinct keys at one revision",
            "Serialize writers",
            "Test simultaneous requests",
        ] {
            assert_eq!(assess(&Role::Qa, phrase, "src").0, Profile::Deep);
        }
        let policy:Policy=serde_json::from_value(json!({"models":{"named":{"capability":"deep","input_aic_per_million":10,
            "output_aic_per_million":20}},"workload_estimates":{"backend-qa":{"tokens":{"input":90000,"output":5000},
            "samples":2,"source":"previous independent holds"}}})).unwrap();
        policy.validate().unwrap();
        let d = select(
            &policy,
            &Route {
                model: "auto".into(),
                context: None,
                effort: None,
            },
            Profile::Fast,
            assess(&Role::Qa, "Race two writers", "src"),
            &BTreeMap::new(),
            "backend-qa",
        );
        assert_eq!(d.candidates[0].estimated_aic, 1.0);
        assert_eq!(d.calibration.unwrap().samples, 2);
    }

    #[test]
    fn invalid_catalogs_do_not_delegate_or_assume_unknown_prices() {
        let mut policy: Policy = serde_json::from_value(json!({"models":{
            "auto":{"capability":"deep","input_aic_per_million":0,"output_aic_per_million":1}
        }}))
        .unwrap();
        assert!(policy.validate().is_err());
        let mut model = policy.models.remove("auto").unwrap();
        model.input_aic_per_million = -1.0;
        policy.models.insert("named".into(), model);
        assert!(policy.validate().is_err());
        assert!(serde_json::from_value::<Policy>(
            json!({"models":{"named":{"capability":"deep"}}})
        )
        .is_err());
    }
}
