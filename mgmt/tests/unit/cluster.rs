use super::*;

/// Each entry of OWN is a route: one that was renamed would be refused on a secondary without anyone noticing.
#[test]
fn what_a_secondary_may_change_exists() {
    let all = crate::openapi::tests::routed_paths();
    for own in OWN {
        let there = match own.ends_with('/') {
            true => all.iter().any(|p| p.starts_with(own)),
            false => all.contains(*own),
        };
        assert!(there, "{own} is no route");
    }
}
