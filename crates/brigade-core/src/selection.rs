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
    /// Reasoning levels that the model supports. Brigade chooses one from the difficulty.
    #[serde(default)]
    pub efforts: Vec<String>,
}
/// How Brigade weighs credits against quality when more than one model can do the work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    /// The cheapest model that is strong enough, by its cost for each success.
    #[default]
    Balanced,
    BestQuality,
    /// New development work starts one level lower. Rejected work gets the full level.
    LowestCost,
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
    (role_profile(role), BASELINE)
}
const BASELINE: &str = "role baseline; no stronger task signal";

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Outcomes {
    pub passes: u32,
    pub failures: u32,
}

/// The credits of one finished run by an agent with the same role.
#[derive(Clone, Debug)]
pub struct Past {
    pub same_agent: bool,
    pub model: String,
    pub difficulty: Profile,
    pub aic: f64,
}

#[derive(Debug, Serialize)]
pub struct Comparison {
    model: String,
    capability: Profile,
    estimated_aic: f64,
    /// Where the estimate comes from.
    basis: String,
    history: Outcomes,
    adjusted_aic: f64,
    effort: Option<String>,
    excluded: Option<String>,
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
    pub reason: String,
    pub route: Option<Route>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strategy: Option<Strategy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calibration: Option<WorkloadEstimate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_estimated_aic: Option<f64>,
    pub candidates: Vec<Comparison>,
}

impl Decision {
    /// A profile that names its model. `unavailable` tells why the model cannot start now.
    pub fn fixed(profile: Profile, route: Route, unavailable: Option<&String>) -> Self {
        Self {
            mode: "profile",
            difficulty: profile,
            profile,
            reason: match unavailable {
                Some(why) => format!("{} is {why}", route.model),
                None => "configured profile route".into(),
            },
            route: unavailable.is_none().then_some(route),
            strategy: None,
            calibration: None,
            max_estimated_aic: None,
            candidates: Vec::new(),
        }
    }
}

/// Everything that a choice depends on.
pub struct Ask<'a> {
    pub agent: &'a str,
    pub role: &'a Role,
    pub template: &'a Route,
    /// What the planner states, or the default of the role.
    pub profile: Profile,
    pub assessment: (Profile, &'static str),
    pub strategy: Strategy,
    /// 0 for new work, then the number of the correction.
    pub attempt: usize,
    pub history: &'a BTreeMap<String, Outcomes>,
    pub past: &'a [Past],
    /// Models that a provider refuses now, with the reason.
    pub unavailable: &'a BTreeMap<String, String>,
    /// The largest share of the normal context window that this agent needed before.
    pub context_need: Option<f64>,
}
impl Ask<'_> {
    /// The level that a model must have, and why.
    pub fn difficulty(&self) -> (Profile, String) {
        let (signal, why) = self.assessment;
        let stated = self.profile.max(signal);
        if self.attempt >= 2 {
            return (
                Profile::Deep,
                "the second correction gets the strongest level".into(),
            );
        }
        let first = *self.role == Role::Developer && self.attempt == 0;
        if self.strategy == Strategy::LowestCost && first {
            let lower = match self.profile {
                Profile::Deep => Profile::Balanced,
                Profile::Balanced | Profile::Fast => Profile::Fast,
            };
            // Words that name a risk still count. The default of the role does not.
            let floor = if why == BASELINE {
                Profile::Fast
            } else {
                signal
            };
            let level = lower.max(floor);
            if level < stated {
                return (
                    level,
                    "lowest_cost starts one level lower; a rejection raises it".into(),
                );
            }
        }
        if self.profile > signal {
            (stated, "the stated difficulty sets the level".into())
        } else {
            (stated, why.into())
        }
    }
}
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
fn effort(m: &Model, difficulty: Profile, ask: &Ask<'_>) -> Option<String> {
    let level = match difficulty {
        Profile::Fast => 0,
        Profile::Balanced => 1,
        Profile::Deep => 2,
    } + usize::from(ask.strategy == Strategy::BestQuality)
        + usize::from(ask.attempt >= 2);
    let level = if ask.strategy == Strategy::LowestCost {
        usize::saturating_sub(level, 1)
    } else {
        level
    };
    let supported = |e: &&&str| m.efforts.iter().any(|s| s == **e);
    let lower = EFFORTS[..=level.min(4)].iter().rev().find(supported);
    lower
        .or_else(|| EFFORTS.iter().find(supported))
        .map(|e| (*e).to_owned())
}
fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    match values.len() {
        0 => None,
        n if n % 2 == 1 => Some(values[middle]),
        _ => Some((values[middle - 1] + values[middle]) / 2.0),
    }
}
/// Credits for one run. Measured runs come first, because prices do not follow tokens exactly.
fn estimate(policy: &Policy, id: &str, difficulty: Profile, ask: &Ask<'_>) -> (f64, String) {
    let calibration = policy.workload_estimates.get(ask.agent);
    let (input, output) = match (calibration, difficulty) {
        (Some(w), _) => (w.tokens.input, w.tokens.output),
        // Medians of measured runs on small and medium projects.
        (None, Profile::Fast) => (90_000, 1_000),
        (None, Profile::Balanced) => (150_000, 2_000),
        (None, Profile::Deep) => (135_000, 2_000),
    };
    let priced = |m: &Model| {
        (f64::from(input) * m.input_aic_per_million + f64::from(output) * m.output_aic_per_million)
            / 1_000_000.0
    };
    let measured = |model: &str, own: bool| {
        let runs = ask
            .past
            .iter()
            .filter(|p| p.model == model && p.difficulty == difficulty && (p.same_agent || !own));
        let values: Vec<_> = runs.map(|p| p.aic).collect();
        let count = values.len();
        median(values).map(|aic| (aic, count))
    };
    for (own, who) in [(true, "this agent"), (false, "this role")] {
        if let Some((aic, n)) = measured(id, own) {
            return (aic, format!("median of {n} finished run(s) of {who}"));
        }
    }
    let price = priced(&policy.models[id]);
    if calibration.is_none() {
        let known = policy.models.iter().filter(|(other, _)| *other != id);
        for (other, m) in known {
            if let Some((aic, n)) = measured(other, false).filter(|_| priced(m) > 0.0) {
                let scaled = aic * price / priced(m);
                return (
                    scaled,
                    format!("scaled from {n} finished run(s) with {other}"),
                );
            }
        }
    }
    let basis = calibration.map_or("default token estimate", |_| "configured workload estimate");
    (price, basis.into())
}

pub fn select(policy: &Policy, ask: &Ask<'_>) -> Decision {
    let (difficulty, reason) = ask.difficulty();
    // A long context costs more, so it needs evidence or an explicit setting.
    let long = ask.template.context.as_deref() == Some("long_context")
        || ask.context_need.is_some_and(|share| share >= 0.7);
    let mut candidates: Vec<_> = policy
        .models
        .iter()
        .map(|(id, m)| {
            let (estimated, basis) = estimate(policy, id, difficulty, ask);
            let h = ask.history.get(id).copied().unwrap_or_default();
            // Two prior passes and one prior failure prevent one outcome dominating a cold start.
            let adjusted =
                estimated * f64::from(h.passes + h.failures + 3) / f64::from(h.passes + 2);
            let fixed = ask.template.effort.as_ref();
            let excluded = if m.capability < difficulty {
                Some("below required capability".into())
            } else if let Some(why) = ask.unavailable.get(id) {
                Some(why.clone())
            } else if long && !m.long_context {
                Some("long context not supported".into())
            } else if fixed.is_some_and(|e| !m.efforts.contains(e)) {
                Some("requested effort not supported".into())
            } else if policy.max_estimated_aic.is_some_and(|max| estimated > max) {
                Some("above estimated credit ceiling".into())
            } else if h.passes + h.failures >= 3 && h.passes * 3 < h.passes + h.failures {
                Some("fewer than one in three comparable outcomes passed".into())
            } else {
                None
            };
            Comparison {
                model: id.clone(),
                capability: m.capability,
                estimated_aic: estimated,
                basis,
                history: h,
                adjusted_aic: adjusted,
                effort: fixed.cloned().or_else(|| effort(m, difficulty, ask)),
                excluded,
            }
        })
        .collect();
    let rate = |c: &Comparison| {
        f64::from(c.history.passes + 2) / f64::from(c.history.passes + c.history.failures + 3)
    };
    let quality = ask.strategy == Strategy::BestQuality;
    candidates.sort_by(|a, b| {
        let better = (b.capability, rate(b));
        let order = better
            .0
            .cmp(&a.capability)
            .then(better.1.total_cmp(&rate(a)));
        a.excluded
            .is_some()
            .cmp(&b.excluded.is_some())
            .then(if quality {
                order
            } else {
                std::cmp::Ordering::Equal
            })
            .then_with(|| a.adjusted_aic.total_cmp(&b.adjusted_aic))
            .then_with(|| b.capability.cmp(&a.capability))
            .then_with(|| a.model.cmp(&b.model))
    });
    let route = candidates
        .first()
        .filter(|c| c.excluded.is_none())
        .map(|c| Route {
            model: c.model.clone(),
            effort: c.effort.clone(),
            context: if long {
                Some("long_context".into())
            } else {
                ask.template.context.clone()
            },
        });
    Decision {
        mode: "adaptive",
        profile: ask.profile,
        difficulty,
        reason,
        route,
        strategy: Some(ask.strategy),
        calibration: policy.workload_estimates.get(ask.agent).cloned(),
        max_estimated_aic: policy.max_estimated_aic,
        candidates,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    static AUTO: Route = Route {
        model: String::new(),
        effort: None,
        context: None,
    };
    static NONE: BTreeMap<String, String> = BTreeMap::new();
    static NEW: BTreeMap<String, Outcomes> = BTreeMap::new();
    fn ask<'a>(template: &'a Route, role: &'a Role, profile: Profile) -> Ask<'a> {
        Ask {
            agent: "web-dev",
            role,
            template,
            profile,
            assessment: assess(role, "Add a page", "src"),
            strategy: Strategy::Balanced,
            attempt: 0,
            history: &NEW,
            past: &[],
            unavailable: &NONE,
            context_need: None,
        }
    }
    fn two_models() -> Policy {
        serde_json::from_value(json!({"models":{
            "small":{"capability":"balanced","input_aic_per_million":50,"output_aic_per_million":200,"efforts":["low","medium","high"]},
            "large":{"capability":"deep","input_aic_per_million":200,"output_aic_per_million":800,"long_context":true,"efforts":["low","medium","high","xhigh"]}
        }})).unwrap()
    }
    fn chosen(a: &Ask<'_>) -> (String, Option<String>, Option<String>) {
        let route = select(&two_models(), a).route.unwrap();
        (route.model, route.effort, route.context)
    }

    #[test]
    fn strategies_and_corrections_change_the_model_and_the_effort() {
        let dev = Role::Developer;
        let pick = |strategy, profile, attempt| {
            let a = Ask {
                strategy,
                attempt,
                ..ask(&AUTO, &dev, profile)
            };
            let (model, effort, _) = chosen(&a);
            (model, effort.unwrap())
        };
        let is = |m: &str, e: &str| (m.to_owned(), e.to_owned());
        use Strategy::*;
        assert_eq!(pick(Balanced, Profile::Balanced, 0), is("small", "medium"));
        assert_eq!(pick(Balanced, Profile::Deep, 0), is("large", "high"));
        assert_eq!(pick(BestQuality, Profile::Balanced, 0), is("large", "high"));
        assert_eq!(pick(LowestCost, Profile::Deep, 0), is("small", "low"));
        // The first correction gets the stated level, and the second one the strongest.
        assert_eq!(pick(LowestCost, Profile::Deep, 1), is("large", "medium"));
        assert_eq!(pick(Balanced, Profile::Balanced, 2), is("large", "xhigh"));
        // Words that name a risk, and every reviewer, keep their level.
        let risky = Ask {
            strategy: LowestCost,
            assessment: assess(&dev, "Encrypt the stored tokens", "src"),
            ..ask(&AUTO, &dev, Profile::Balanced)
        };
        assert_eq!(chosen(&risky).0, "large");
        let qa = Ask {
            strategy: LowestCost,
            ..ask(&AUTO, &Role::Qa, Profile::Deep)
        };
        assert_eq!(chosen(&qa).0, "large");
    }

    #[test]
    fn measured_credits_replace_the_price_estimate() {
        let run = |same_agent, model: &str, aic| Past {
            same_agent,
            model: model.into(),
            difficulty: Profile::Balanced,
            aic,
        };
        let past = [
            run(false, "small", 30.0),
            run(true, "small", 12.0),
            run(true, "small", 14.0),
            run(true, "small", 90.0),
        ];
        let a = Ask {
            past: &past,
            ..ask(&AUTO, &Role::Developer, Profile::Balanced)
        };
        let d = select(&two_models(), &a);
        let of = |id: &str| d.candidates.iter().find(|c| c.model == id).unwrap();
        assert_eq!(of("small").estimated_aic, 14.0);
        assert!(of("small")
            .basis
            .contains("3 finished run(s) of this agent"));
        // The other model has the same work at four times the price.
        assert_eq!(of("large").estimated_aic, 88.0);
        assert!(
            of("large").basis.contains("scaled from 4"),
            "{}",
            of("large").basis
        );
    }

    #[test]
    fn a_long_context_needs_evidence_and_a_refused_model_is_skipped() {
        let dev = Role::Developer;
        let a = |need| Ask {
            context_need: need,
            ..ask(&AUTO, &dev, Profile::Balanced)
        };
        assert_eq!(
            chosen(&a(Some(0.3))),
            ("small".into(), Some("medium".into()), None)
        );
        let long = Some("long_context".to_owned());
        assert_eq!(
            chosen(&a(Some(0.8))),
            ("large".into(), Some("medium".into()), long)
        );
        let refused = BTreeMap::from([("small".to_owned(), "rate limited".to_owned())]);
        let b = Ask {
            unavailable: &refused,
            ..ask(&AUTO, &dev, Profile::Balanced)
        };
        assert_eq!(chosen(&b).0, "large");
    }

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
            &Ask {
                assessment: assess(&Role::Qa, "Verify crash recovery", "."),
                history: &history,
                ..ask(&template, &Role::Qa, Profile::Fast)
            },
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
        assert_eq!(d.candidates[0].estimated_aic, 1.37);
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
            &Ask {
                agent: "backend-qa",
                assessment: assess(&Role::Qa, "Race two writers", "src"),
                ..ask(&AUTO, &Role::Qa, Profile::Fast)
            },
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
