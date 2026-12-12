//! What is due: the "Due (n)" button in the map header, the list it opens,
//! and the schedule note in the detail panel. The scheduling itself is
//! `nella_core::schedule`; this module only keeps its result for the open
//! map (`OpenMap::cards`) and shows it.

use std::collections::{HashMap, HashSet};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::*;
use nella_core::Uuid;
use nella_core::card::{self, Card as FollowUp};
use nella_core::model::{Millis, now_millis};
use nella_core::schedule::{ConceptSchedule, Status, concepts};
use nella_core::skill_tree::{State, passed_concepts, pulled_in};

use super::{Editor, OpenMap, report};

/// The reviewable concepts of the open map with where each stands. Cards are
/// taken from the cache; until it is filled every concept shows as new.
pub(super) fn schedule_of(open: &OpenMap) -> Vec<ConceptSchedule> {
    match &open.cards {
        Some(cards) => concepts(&open.graph, cards),
        None => concepts(&open.graph, &HashMap::new()),
    }
}

/// The titles of the prerequisites that hold concept `node` back, as
/// "Vectors, Matrices"; `None` if it is open.
pub(super) fn blockers(open: &OpenMap, node: Uuid) -> Option<String> {
    let standings = open.standings();
    let standing = standings.get(&node)?;
    if standing.state == State::Open {
        return None;
    }
    Some(titles(open, &standing.blocked_by))
}

/// The titles of the prerequisites that lock concept `node`, as "Vectors,
/// Matrices"; `None` unless it is locked. An at-risk concept is left out: it
/// blocks nothing and a review of it asks no question.
fn locked_by(open: &OpenMap, node: Uuid) -> Option<String> {
    let state = open.standings().get(&node)?.state;
    if state == State::Locked {
        blockers(open, node)
    } else {
        None
    }
}

/// The titles of concepts `ids`, as "Vectors, Matrices".
fn titles(open: &OpenMap, ids: &[Uuid]) -> String {
    ids.iter()
        .filter_map(|id| open.graph.node(*id))
        .map(|n| n.title.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The skill-tree line for the detail panel: why a concept is locked or at
/// risk. `None` if it is open.
fn lock_note(open: &OpenMap, node: Uuid) -> Option<String> {
    let standings = open.standings();
    let state = standings.get(&node)?.state;
    let names = blockers(open, node)?;
    Some(match state {
        State::Open => return None,
        State::Locked => format!("Locked: pass {names} first."),
        State::AtRisk => format!("At risk: {names} was failed or has not been passed."),
    })
}

/// A length of time for people: "5 min", "3 h", "4 days".
pub(super) fn span(millis: Millis) -> String {
    let minutes = millis / 60_000;
    if minutes < 1 {
        "under a minute".to_string()
    } else if minutes < 60 {
        format!("{minutes} min")
    } else if minutes < 48 * 60 {
        format!("{} h", minutes / 60)
    } else {
        format!("{} days", minutes / (24 * 60))
    }
}

/// The panel line for a concept with follow-up cards still to clear: how
/// many, and when the next is due. `None` if there are none.
fn shaky_note(open: &OpenMap, node: Uuid) -> Option<String> {
    let mut next: Option<Millis> = None;
    let mut count = 0;
    for card in open
        .follow_ups
        .iter()
        .filter(|c| c.node_id == node && !c.cleared)
    {
        count += 1;
        next = Some(next.map_or(card.due, |due| due.min(card.due)));
    }
    let due = next?;
    let now = now_millis();
    let when = if now >= due {
        "one is due now".to_string()
    } else {
        format!("the next is due in {}", span(due - now))
    };
    Some(format!(
        "Shaky: {count} follow-up card{} to clear, {when}.",
        if count == 1 { "" } else { "s" }
    ))
}

/// What the Due list shows for a follow-up card: your note, or that there
/// was none.
fn follow_up_note(card: &FollowUp) -> String {
    match &card.note {
        Some(note) => format!("you wrote “{note}”"),
        None => "marked ⚠, no note".to_string(),
    }
}

impl Editor {
    /// Keeps the schedule of the open map up to date: `OpenMap::cards` (the
    /// card of every reviewed concept, worked out from the saved reviews),
    /// `passed`, `pulled` and `follow_ups`. Called on every render, like
    /// `sync_detail`, and does nothing when they are current. Opening a map
    /// (a new `OpenMap`) or a new retention has it work everything out; a
    /// saved review redoes that concept's card only (`OpenMap::reviewed`);
    /// a saved card answer (`refresh`) or a change of concepts or links
    /// (`OpenMap::structure`, including a concept deleted or restored) redoes
    /// the rest but not the cards.
    pub(super) fn sync_cards(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let structure = open.graph.structure();
        let up_to_date = open.cards.is_some()
            && open.structure == structure
            && open.reviewed.is_empty()
            && !open.refresh;
        if up_to_date {
            return;
        }
        // The saved reviews are kept from the last time, or read now. The
        // cards depend on the reviews and the retention only, so they are
        // kept too, except those of the concepts reviewed since; a new
        // retention has emptied them. The rest (`passed`, `pulled`,
        // `follow_ups`) is cheap, and also depends on the links.
        let reviews = match open.reviews.take() {
            Some(reviews) => Ok(reviews),
            None => self
                .store
                .reviews_for_map(open.graph.map().id)
                .map_err(|e| e.to_string()),
        };
        let reviewed = std::mem::take(&mut open.reviewed);
        let kept = open.cards.take();
        let worked_out = reviews.and_then(|reviews| {
            let cards = match kept {
                Some(mut cards) => {
                    for id in &reviewed {
                        let own: Vec<_> = reviews
                            .iter()
                            .filter(|r| r.node_id == *id)
                            .cloned()
                            .collect();
                        match self.scheduler.card(&own).map_err(|e| e.to_string())? {
                            Some(card) => cards.insert(*id, card),
                            None => cards.remove(id),
                        };
                    }
                    cards
                }
                None => self.scheduler.cards(&reviews).map_err(|e| e.to_string())?,
            };
            let passed = passed_concepts(&reviews);
            let pulled =
                pulled_in(&open.graph, &reviews, &self.scheduler).map_err(|e| e.to_string())?;
            let answers = self
                .store
                .card_answers_for_map(open.graph.map().id)
                .map_err(|e| e.to_string())?;
            let follow_ups = card::cards(&open.graph, &reviews, &answers);
            Ok((reviews, cards, passed, pulled, follow_ups))
        });
        // On a failure the cache is still filled (empty), so the error is
        // shown once, not on every frame.
        match worked_out {
            Ok((reviews, cards, passed, pulled, follow_ups)) => {
                open.reviews = Some(reviews);
                open.cards = Some(cards);
                open.passed = passed;
                open.passed_version += 1;
                open.pulled = pulled;
                open.follow_ups = follow_ups;
            }
            Err(e) => {
                report(
                    window,
                    cx,
                    format!("Couldn't work out the review schedule: {e}"),
                );
                open.reviews = None;
                open.cards = Some(HashMap::new());
                open.passed = HashSet::new();
                open.passed_version += 1;
                open.pulled = HashMap::new();
                open.follow_ups = Vec::new();
            }
        }
        open.structure = structure;
        open.refresh = false;
    }

    /// The map header's "Due (n)" button: how many concepts are due, and a
    /// click opens the list.
    pub(super) fn due_button(&self, open: &OpenMap, cx: &mut Context<Self>) -> Button {
        let now = now_millis();
        let schedule = schedule_of(open);
        // Due on their own, or pulled in by a failed review of a dependent.
        let due = schedule
            .iter()
            .filter(|c| {
                c.status(now) == Status::Due
                    || (c.status(now) == Status::Waiting && open.pulled.contains_key(&c.node_id))
            })
            .count();
        let follow_ups = open.follow_ups.iter().filter(|c| c.is_due(now)).count();
        Button::new("due")
            .ghost()
            .label(format!("Due ({})", due + follow_ups))
            .tooltip("Concepts and follow-up cards due, and concepts not reviewed yet")
            .disabled(schedule.is_empty() && open.follow_ups.is_empty())
            .on_click(cx.listener(|this, _, window, cx| this.due_dialog(window, cx)))
    }

    /// The schedule of one concept as lines for the detail panel; `None`
    /// while the cache is being filled.
    pub(super) fn schedule_note(&self, open: &OpenMap, node: Uuid) -> Option<Vec<String>> {
        let mut lines = self.review_note(open, node)?;
        if let Some(line) = lock_note(open, node) {
            lines.push(line);
        }
        if let Some(line) = shaky_note(open, node) {
            lines.push(line);
        }
        if let Some(dependents) = open.pulled.get(&node) {
            lines.push(format!(
                "Pulled in: a failed review of {} may trace back to this concept.",
                titles(open, dependents)
            ));
        }
        Some(lines)
    }

    /// The review part of [`schedule_note`](Self::schedule_note).
    fn review_note(&self, open: &OpenMap, node: Uuid) -> Option<Vec<String>> {
        let cards = open.cards.as_ref()?;
        let Some(card) = cards.get(&node) else {
            return Some(vec!["Not reviewed yet.".to_string()]);
        };
        let now = now_millis();
        let times = if card.reviews == 1 {
            "once".to_string()
        } else {
            format!("{} times", card.reviews)
        };
        let when = if now >= card.due {
            format!("Due now (since {} ago)", span(now - card.due))
        } else {
            format!("Due in {}", span(card.due - now))
        };
        Some(vec![
            format!(
                "Reviewed {times}, last {} ago.",
                span(now - card.last_review)
            ),
            format!(
                "{when} · recall about {:.0}%",
                self.scheduler.recall(card, now) * 100.
            ),
        ])
    }

    /// The list of concepts that are due (most overdue first) and ones never
    /// reviewed, each with a button that starts its review.
    fn due_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let now = now_millis();
        let mut due: Vec<(Uuid, String, Millis)> = Vec::new();
        let mut new: Vec<(Uuid, String)> = Vec::new();
        let mut pulled: Vec<(Uuid, String, String)> = Vec::new();
        for concept in schedule_of(open) {
            let title = open
                .graph
                .node(concept.node_id)
                .map(|n| n.title.clone())
                .unwrap_or_default();
            match (concept.status(now), concept.card) {
                (Status::Due, Some(card)) => due.push((concept.node_id, title, now - card.due)),
                (Status::New, _) => new.push((concept.node_id, title)),
                (Status::Waiting, _) => {
                    if let Some(dependents) = open.pulled.get(&concept.node_id) {
                        let note = format!("after a failed review of {}", titles(open, dependents));
                        pulled.push((concept.node_id, title, note));
                    }
                }
                _ => {}
            }
        }
        due.sort_by_key(|&(_, _, overdue)| std::cmp::Reverse(overdue));

        // Follow-up cards that are due, most overdue first: (review, key
        // point, concept title, what to show, how overdue).
        let mut follow: Vec<(Uuid, Uuid, String, String, Millis)> = open
            .follow_ups
            .iter()
            .filter(|c| c.is_due(now))
            .map(|c| {
                let title = open
                    .graph
                    .node(c.node_id)
                    .map(|n| n.title.clone())
                    .unwrap_or_default();
                (
                    c.review_id,
                    c.key_point_id,
                    title,
                    follow_up_note(c),
                    now - c.due,
                )
            })
            .collect();
        follow.sort_by_key(|&(.., overdue)| std::cmp::Reverse(overdue));

        // Why a concept in the list is locked, by concept ID. The follow-up
        // cards are not about the concept as a whole, so they get none.
        let locks: HashMap<Uuid, String> = due
            .iter()
            .map(|(id, ..)| *id)
            .chain(pulled.iter().map(|(id, ..)| *id))
            .chain(new.iter().map(|(id, _)| *id))
            .filter_map(|id| locked_by(open, id).map(|names| (id, names)))
            .collect();

        let editor = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let muted = cx.theme().muted_foreground;
            let heading = move |text: &'static str| div().text_sm().text_color(muted).child(text);
            let row = |ix: usize, id: Uuid, title: &str, note: String| {
                let note = match locks.get(&id) {
                    Some(names) => format!("{note} · locked: pass {names} first"),
                    None => note,
                };
                let editor = editor.clone();
                h_flex()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .child(
                        v_flex()
                            .flex_1()
                            .child(SharedString::from(title.to_string()))
                            .child(div().text_sm().text_color(muted).child(note)),
                    )
                    .child(
                        Button::new(("start-review", ix))
                            .small()
                            .primary()
                            .label("Review")
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                // After the dialog has gone, so the answer
                                // field keeps the focus it asks for.
                                let editor = editor.clone();
                                window.defer(cx, move |window, cx| {
                                    editor
                                        .update(cx, |this, cx| this.begin_review(id, window, cx))
                                        .ok();
                                });
                            }),
                    )
            };

            let mut list = v_flex().gap_2();
            list = list.child(heading("Due"));
            if due.is_empty() {
                list = list.child(div().child("Nothing is due."));
            }
            for (i, (id, title, overdue)) in due.iter().enumerate() {
                let note = if *overdue < 60_000 {
                    "due now".to_string()
                } else {
                    format!("due {} ago", span(*overdue))
                };
                list = list.child(row(i, *id, title, note));
            }
            if !follow.is_empty() {
                list = list.child(heading("Follow-up cards for ⚠ marks"));
            }
            for (i, (review_id, key_point, title, note, overdue)) in follow.iter().enumerate() {
                let (review_id, key_point) = (*review_id, *key_point);
                let editor = editor.clone();
                let when = if *overdue < 60_000 {
                    "due now".to_string()
                } else {
                    format!("due {} ago", span(*overdue))
                };
                list = list.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .child(
                            v_flex()
                                .flex_1()
                                .child(SharedString::from(title.clone()))
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(muted)
                                        .child(SharedString::from(format!("{note} · {when}"))),
                                ),
                        )
                        .child(
                            Button::new(("answer-card", i))
                                .small()
                                .primary()
                                .label("Answer")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    // After the dialog has gone, so the answer
                                    // field keeps the focus it asks for.
                                    let editor = editor.clone();
                                    window.defer(cx, move |window, cx| {
                                        editor
                                            .update(cx, |this, cx| {
                                                this.begin_card_review(
                                                    review_id, key_point, window, cx,
                                                )
                                            })
                                            .ok();
                                    });
                                }),
                        ),
                );
            }
            if !pulled.is_empty() {
                list = list.child(heading("Pulled in by a failed review"));
            }
            for (i, (id, title, note)) in pulled.iter().enumerate() {
                list = list.child(row(due.len() + i, *id, title, note.clone()));
            }
            if !new.is_empty() {
                list = list.child(heading("Not reviewed yet"));
            }
            for (i, (id, title)) in new.iter().enumerate() {
                let ix = due.len() + pulled.len() + i;
                list = list.child(row(ix, *id, title, "never reviewed".to_string()));
            }

            dialog
                .title("Reviews")
                .child(
                    div()
                        .id("due-list")
                        .max_h(px(360.))
                        .overflow_y_scroll()
                        .child(list),
                )
                .footer(
                    DialogFooter::new().child(
                        Button::new("close-due")
                            .label("Close")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
                )
        });
    }
}
