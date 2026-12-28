use brigade_core::{
    config::{Profile, Role},
    selection::assess,
};

struct Rating {
    total: usize,
    low: Vec<String>,
    high: Vec<String>,
}
fn rate(set: &str) -> Rating {
    let level = |s: &str| -> Profile { serde_json::from_value(s.into()).unwrap() };
    let mut r = Rating {
        total: 0,
        low: Vec::new(),
        high: Vec::new(),
    };
    for line in set.lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let f: Vec<_> = line.split('\t').collect();
        let role: Role = serde_json::from_value(f[0].into()).unwrap();
        let (expected, (actual, why)) = (level(f[2]), assess(&role, f[3], f[1]));
        r.total += 1;
        if actual != expected {
            let note = format!("{actual:?} instead of {expected:?}: {} ({why})", f[3]);
            if actual < expected {
                &mut r.low
            } else {
                &mut r.high
            }
            .push(note);
        }
    }
    println!(
        "{} briefs, {} too low, {} too high\n{:#?}\n{:#?}",
        r.total,
        r.low.len(),
        r.high.len(),
        r.low,
        r.high
    );
    r
}

/// The rules are only a safety net: a planner also states the difficulty. They must rarely rate
/// known kinds of risky work too low, because that gives the work to a weak model.
#[test]
fn known_risks_are_rarely_rated_too_low() {
    let r = rate(include_str!("data/briefs.tsv"));
    assert!(r.total >= 60);
    assert!(r.low.len() * 20 <= r.total && r.high.len() * 10 <= r.total);
}

/// Wording that was never used to tune the rules. Word lists cannot understand a brief, so this
/// only guards against a rule change that makes new wording clearly worse.
#[test]
fn new_wording_does_not_get_worse() {
    let r = rate(include_str!("data/heldout.tsv"));
    assert!(r.low.len() * 4 <= r.total && r.high.len() * 10 <= r.total);
}
