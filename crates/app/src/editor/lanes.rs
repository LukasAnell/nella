//! Which lane each concept goes in for the Auto-layout menu's "By …" entries.
//! The lanes themselves are `nella_core::layout`'s `Arrangement::ByGroup`
//! (one column per group number, in increasing order); this module only works
//! out a group number for each concept.

use std::collections::HashMap;

use nella_core::model::{Millis, Tint};
use nella_core::schedule::Status;
use nella_core::skill_tree::State;

use super::OpenMap;
use super::due::schedule_of;

/// What the lanes are made from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LaneKey {
    /// The color label, in the order of the Color menu; no label last.
    Color,
    /// Open, locked, at risk.
    State,
    /// Due now, new, waiting, and last the concepts with no key points (they
    /// are never scheduled).
    Due,
}

impl LaneKey {
    /// The group number of every concept of the open map, in map order. `now`
    /// tells what is due.
    pub(super) fn groups(self, open: &OpenMap, now: Millis) -> Vec<usize> {
        let nodes = open.graph.nodes().iter();
        match self {
            Self::Color => nodes.map(|n| color_group(n.color)).collect(),
            Self::State => {
                let standings = open.standings();
                nodes
                    .map(|n| state_group(standings.get(&n.id).map(|s| s.state)))
                    .collect()
            }
            Self::Due => {
                let status: HashMap<_, _> = schedule_of(open)
                    .into_iter()
                    .map(|c| (c.node_id, c.status(now)))
                    .collect();
                nodes
                    .map(|n| due_group(status.get(&n.id).copied()))
                    .collect()
            }
        }
    }
}

/// The lane of a color label: the order of the Color menu, none last.
fn color_group(color: Option<Tint>) -> usize {
    color.map_or(Tint::ALL.len(), |tint| tint as usize)
}

/// The lane of a concept's state. A concept the standings don't list is open,
/// as on the map before the reviews are read.
fn state_group(state: Option<State>) -> usize {
    match state.unwrap_or(State::Open) {
        State::Open => 0,
        State::Locked => 1,
        State::AtRisk => 2,
    }
}

/// The lane of a concept's schedule status; `None` is a concept that has no
/// key points.
fn due_group(status: Option<Status>) -> usize {
    match status {
        Some(Status::Due) => 0,
        Some(Status::New) => 1,
        Some(Status::Waiting) => 2,
        None => 3,
    }
}

#[cfg(test)]
mod tests {
    use nella_core::model::Tint;
    use nella_core::schedule::Status;
    use nella_core::skill_tree::State;

    use super::{color_group, due_group, state_group};

    #[test]
    fn color_lanes_follow_the_color_menu_and_no_label_is_last() {
        let lanes: Vec<usize> = Tint::ALL.iter().map(|&t| color_group(Some(t))).collect();
        assert!(lanes.windows(2).all(|w| w[0] < w[1]));
        assert!(lanes.iter().all(|&g| g < color_group(None)));
    }

    #[test]
    fn state_lanes_are_open_then_locked_then_at_risk() {
        assert!(state_group(Some(State::Open)) < state_group(Some(State::Locked)));
        assert!(state_group(Some(State::Locked)) < state_group(Some(State::AtRisk)));
        // Before the reviews are read the standings are empty: all open.
        assert_eq!(state_group(None), state_group(Some(State::Open)));
    }

    #[test]
    fn due_lanes_are_due_then_new_then_waiting_then_unscheduled() {
        let lanes = [
            due_group(Some(Status::Due)),
            due_group(Some(Status::New)),
            due_group(Some(Status::Waiting)),
            due_group(None),
        ];
        assert!(lanes.windows(2).all(|w| w[0] < w[1]));
    }
}
