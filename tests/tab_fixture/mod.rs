#![allow(
    dead_code,
    reason = "Each test binary uses only some of these helpers."
)]
use swarm::view::tabs::{TabGroup, TabStrip};

pub fn strip(open: &[&str]) -> TabStrip {
    TabStrip {
        open: open.iter().map(|s| (*s).into()).collect(),
        groups: Vec::new(),
    }
}
pub fn group(id: &str, members: &[&str]) -> TabGroup {
    TabGroup {
        id: id.into(),
        name: id.into(),
        color: "blue".into(),
        members: members.iter().map(|s| (*s).into()).collect(),
        folded: false,
    }
}
