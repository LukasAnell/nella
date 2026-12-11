//! Reviews: explain a concept from memory, reveal its reference, mark each
//! key point, pick a rating and save. The records, the suggested rating and
//! the storage are in `nella_core` (`review`, `Store::add_review`); this
//! module only holds what is on screen.
//!
//! The screen replaces the graph while it is open. It works on a copy of the
//! concept taken at the start, so what you grade is what you were shown even
//! if the concept changes meanwhile (a Generate answer arriving, say).

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use std::time::{Duration, Instant};

use gpui_kit::*;
use nella_core::Uuid;
use nella_core::model::{Millis, Node, now_millis};
use nella_core::review::{Mark, Rating, Review, suggest_rating};
use nella_core::skill_tree::State;

use crate::math;

mod grade;

use super::due::blockers;
use super::{Editor, Selection, report};

/// A review in progress. Dropped with the map when another one is opened.
pub(super) struct Reviewing {
    /// The concept as it was when the review started.
    node: Node,
    started: Millis,
    stage: Stage,
    /// What you type; read-only after the reveal.
    answer: Entity<TextareaState>,
    /// One per key point of `node`; `None` until you mark it.
    marks: Vec<Option<Mark>>,
    /// One field per key point of `node` for what was wrong; shown, and
    /// saved, only while that key point is marked ⚠.
    notes: Vec<Entity<InputState>>,
    /// Per key point: the other concept a ⚠ mark was mixed up with, if you
    /// picked one. Kept, like the note, only while that key point is ⚠.
    confused: Vec<Option<Uuid>>,
    /// Per key point: its mark came from the AI and you haven't changed it.
    ai_marked: Vec<bool>,
    /// The "Grade with AI" request while it runs. Dropping it ignores the
    /// answer; it goes with the review.
    grading: Option<Task<()>>,
    /// The rating you picked; `None` means take the suggestion.
    rating: Option<Rating>,
    /// "I don't know where to start" was pressed.
    gave_up: bool,
    /// When the timer runs out; `None` if there is no timer (Settings).
    deadline: Option<Instant>,
    /// Redraws the screen while the timer counts down. Dropped (and so
    /// stopped) with the review.
    _ticker: Option<Task<()>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Only the concept's name is shown.
    Explain,
    /// The reference and the checklist are shown; marking and rating.
    Reveal,
}

impl Reviewing {
    /// All marks given, or `None` if one is still missing.
    fn all_marks(&self) -> Option<Vec<Mark>> {
        self.marks.iter().copied().collect()
    }

    /// What the marks suggest, once every key point is marked.
    fn suggested(&self) -> Option<Rating> {
        suggest_rating(&self.all_marks()?)
    }

    /// The rating that will be saved: Again after giving up, otherwise your
    /// pick, otherwise the suggestion.
    fn rating(&self) -> Option<Rating> {
        if self.gave_up {
            Some(Rating::Again)
        } else {
            self.rating.or_else(|| self.suggested())
        }
    }
}

pub(super) fn rating_name(rating: Rating) -> &'static str {
    match rating {
        Rating::Again => "Again",
        Rating::Hard => "Hard",
        Rating::Good => "Good",
        Rating::Easy => "Easy",
    }
}

/// The four marks with their button label and tooltip.
pub(super) const MARKS: [(Mark, &str, &str); 4] = [
    (Mark::Covered, "✓", "Covered it"),
    (Mark::Partial, "~", "Partly, or vaguely"),
    (Mark::Missed, "✗", "Missed it"),
    (Mark::Wrong, "⚠", "Said something wrong"),
];

const RATINGS: [Rating; 4] = [Rating::Again, Rating::Hard, Rating::Good, Rating::Easy];

/// Width limit of the text column, in pixels.
const COLUMN_WIDTH: f32 = 720.;

impl Editor {
    /// The panel's "Review" button: starts a review of the concept in the
    /// panel.
    pub(super) fn start_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self
            .open
            .as_ref()
            .and_then(|o| o.detail.as_ref())
            .map(|d| d.node)
        else {
            return;
        };
        self.begin_review(node, window, cx);
    }

    /// Starts a review of concept `id`. If the concept is locked (a
    /// prerequisite isn't passed) it asks first: the lock is soft, so
    /// "Review anyway" goes on.
    pub(super) fn begin_review(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let held_back = self.open.as_ref().and_then(|open| {
            let locked = open
                .standings()
                .get(&id)
                .is_some_and(|s| s.state == State::Locked);
            if locked { blockers(open, id) } else { None }
        });
        let Some(names) = held_back else {
            self.begin_review_now(id, window, cx);
            return;
        };
        let editor = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let editor = editor.clone();
            dialog
                .title("This concept is locked")
                .child(div().child(format!(
                    "{names} hasn't been passed yet. You can review this concept anyway, but the prerequisite may be the better place to start."
                )))
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("cancel-locked-review")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("review-locked")
                                .primary()
                                .label("Review anyway")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    // After the dialog has gone, so the answer
                                    // field keeps the focus it asks for.
                                    let editor = editor.clone();
                                    window.defer(cx, move |window, cx| {
                                        editor
                                            .update(cx, |this, cx| {
                                                this.begin_review_now(id, window, cx)
                                            })
                                            .ok();
                                    });
                                }),
                        ),
                )
        });
    }

    /// Starts a review of concept `id` and selects it, so the graph comes
    /// back with it selected. Also used by study sessions (`study.rs`).
    pub(super) fn begin_review_now(
        &mut self,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let timer_minutes = self.settings.review_timer_minutes();
        let Some(open) = &mut self.open else {
            return;
        };
        if open.review.is_some() {
            return;
        }
        let Some(node) = open.graph.node(id).cloned() else {
            return;
        };
        if node.key_points.is_empty() {
            report(
                window,
                cx,
                "This concept has no key points to grade against. Add some, or use Generate, first.",
            );
            return;
        }
        let answer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(8, 20)
                .placeholder("Explain it from memory…")
        });
        answer.update(cx, |state, cx| state.focus(window, cx));
        let notes = node
            .key_points
            .iter()
            .map(|_| {
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("What did you say that was wrong? (optional)")
                })
            })
            .collect();
        open.selected = Selection::node(id);
        let deadline = timer_minutes
            .map(|minutes| Instant::now() + Duration::from_secs(u64::from(minutes) * 60));
        // Ask for a redraw twice a second while the countdown shows; it
        // stops when the time is up or the reveal comes.
        let ticker = deadline.map(|deadline| {
            cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    let going = this.update_in(cx, |this, _, cx| {
                        cx.notify();
                        this.timer_running(deadline)
                    });
                    if !going.unwrap_or(false) {
                        break;
                    }
                }
            })
        });
        open.review = Some(Reviewing {
            marks: vec![None; node.key_points.len()],
            notes,
            confused: vec![None; node.key_points.len()],
            ai_marked: vec![false; node.key_points.len()],
            grading: None,
            node,
            started: now_millis(),
            stage: Stage::Explain,
            answer,
            rating: None,
            gave_up: false,
            deadline,
            _ticker: ticker,
        });
        cx.notify();
    }

    /// The field an answer is typed into. Pasting is blocked unless Settings
    /// allow it: an answer is meant to come from memory. The hook swallows
    /// the paste (keyboard and menu). Also used by the follow-up cards.
    pub(super) fn answer_input(&self, state: &Entity<TextareaState>) -> Textarea {
        let answer_box = Textarea::new(state);
        if self.settings.allow_paste() {
            answer_box
        } else {
            answer_box.on_paste(|_, window, cx| {
                window.push_notification(
                    Notification::info(
                        "Pasting is turned off for review answers. You can allow it under \
                         Settings…",
                    ),
                    cx,
                );
                true
            })
        }
    }

    /// Whether the review screen still needs the countdown redrawn: it is
    /// still being explained and the time isn't up.
    fn timer_running(&self, deadline: Instant) -> bool {
        Instant::now() < deadline
            && self
                .open
                .as_ref()
                .and_then(|o| o.review.as_ref())
                .is_some_and(|r| r.stage == Stage::Explain)
    }

    /// "Show the reference": ends the explaining.
    fn reveal(&mut self, cx: &mut Context<Self>) {
        if let Some(review) = self.open.as_mut().and_then(|o| o.review.as_mut()) {
            review.stage = Stage::Reveal;
            cx.notify();
        }
    }

    /// "I don't know where to start": an honest fail. Every point counts as
    /// missed and the rating is Again; the reference is shown to study.
    fn give_up(&mut self, cx: &mut Context<Self>) {
        if let Some(review) = self.open.as_mut().and_then(|o| o.review.as_mut()) {
            review.gave_up = true;
            review.marks.fill(Some(Mark::Missed));
            review.stage = Stage::Reveal;
            cx.notify();
        }
    }

    fn set_mark(&mut self, point: usize, mark: Mark, cx: &mut Context<Self>) {
        if let Some(review) = self.open.as_mut().and_then(|o| o.review.as_mut())
            && !review.gave_up
            && let Some(slot) = review.marks.get_mut(point)
        {
            *slot = Some(mark);
            // Your pick, even if it is the AI's: no "AI" tag any more.
            review.ai_marked[point] = false;
            cx.notify();
        }
    }

    /// Picks (or, with `None`, clears) the concept the ⚠ mark on key point
    /// `point` was mixed up with.
    fn set_confused(&mut self, point: usize, other: Option<Uuid>, cx: &mut Context<Self>) {
        if let Some(review) = self.open.as_mut().and_then(|o| o.review.as_mut())
            && let Some(slot) = review.confused.get_mut(point)
        {
            *slot = other;
            cx.notify();
        }
    }

    fn set_rating(&mut self, rating: Rating, cx: &mut Context<Self>) {
        if let Some(review) = self.open.as_mut().and_then(|o| o.review.as_mut())
            && !review.gave_up
        {
            review.rating = Some(rating);
            cx.notify();
        }
    }

    /// Leaves the review screen without saving.
    pub(super) fn close_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.review = None;
        }
        self.canvas_focus.focus(window, cx);
        cx.notify();
    }

    /// "Cancel": asks first if there is anything to lose.
    fn cancel_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = self.open.as_ref().and_then(|o| o.review.as_ref()) else {
            return;
        };
        let nothing_to_lose =
            review.stage == Stage::Explain && review.answer.read(cx).value().trim().is_empty();
        if nothing_to_lose {
            self.close_review(window, cx);
            self.end_study(window, cx);
            return;
        }
        let editor = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let editor = editor.clone();
            alert
                .confirm()
                .title("Discard this review?")
                .description("Nothing is saved: your answer and marks are lost.")
                .ok_text("Discard")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    editor
                        .update(cx, |this, cx| {
                            this.close_review(window, cx);
                            // In a study session this stops the session.
                            this.end_study(window, cx);
                        })
                        .ok();
                    true
                })
        });
    }

    /// "Save review": stores the review and returns to the graph. Does
    /// nothing until every key point is marked and a rating is set.
    fn save_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = self.open.as_ref().and_then(|o| o.review.as_ref()) else {
            return;
        };
        let (Some(marks), Some(rating)) = (review.all_marks(), review.rating()) else {
            return;
        };
        let answer = review.answer.read(cx).value().to_string();
        // Only the notes of ⚠ marks are kept; the record drops the rest.
        let notes: Vec<Option<String>> = review
            .notes
            .iter()
            .map(|note| Some(note.read(cx).value().to_string()))
            .collect();
        let confused = review.confused.clone();
        let record = match Review::new(
            &review.node,
            review.started,
            answer,
            review.gave_up,
            &marks,
            rating,
        )
        .and_then(|record| record.with_notes(&notes))
        .and_then(|record| record.with_mixed_up_with(&confused))
        {
            Ok(record) => record,
            Err(e) => {
                report(window, cx, format!("Couldn't save the review: {e}."));
                return;
            }
        };
        if let Err(e) = self.store.add_review(&record) {
            report(window, cx, format!("Couldn't save the review: {e}"));
            return;
        }
        // The new review changes the schedule: `sync_cards` adds it to the
        // reviews it holds and redoes this concept's card.
        if let Some(open) = &mut self.open {
            if let Some(reviews) = &mut open.reviews {
                reviews.insert(0, record.clone());
            }
            open.reviewed.push(record.node_id);
        }
        let mixed_up_with: Vec<Uuid> = record
            .marks
            .iter()
            .filter_map(|m| m.mixed_up_with)
            .collect();
        self.close_review(window, cx);
        report(
            window,
            cx,
            Notification::success(format!("Review saved as {}.", rating_name(rating))),
        );
        // In a study session the next item opens first; the offer's dialog
        // comes last so it keeps the focus.
        self.study_after_review(rating, window, cx);
        self.offer_related(record.node_id, mixed_up_with, window, cx);
    }

    /// The review screen, in place of the graph.
    pub(super) fn review_pane(
        &self,
        review: &Reviewing,
        map_name: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let heading = move |text: &'static str| div().text_sm().text_color(muted).child(text);
        let title = SharedString::from(review.node.title.clone());
        let label = match self.study_progress() {
            Some(progress) => format!("Study · {map_name} · {progress}"),
            None => format!("Review · {map_name}"),
        };

        // The countdown, if there is a timer: muted while it runs, then red.
        let danger = theme.danger;
        let timer_line = review.deadline.map(|deadline| {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(danger)
                    .child("Time's up")
            } else {
                let secs = left.as_secs_f64().ceil() as u64;
                div().text_color(muted).child(format!(
                    "Time left {:02}:{:02}",
                    secs / 60,
                    secs % 60
                ))
            }
        });
        let answer_box = self.answer_input(&review.answer);

        let body =
            match review.stage {
                Stage::Explain => v_flex()
                    .gap_3()
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(
                        SharedString::from(format!("Explain “{}” from memory", review.node.title)),
                    ))
                    .child(heading(
                        "The reference, your sources and your past attempts are hidden.",
                    ))
                    .children(timer_line)
                    .child(answer_box)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("reveal")
                                    .primary()
                                    .label("Show the reference")
                                    .on_click(cx.listener(|this, _, _, cx| this.reveal(cx))),
                            )
                            .child(
                                Button::new("give-up")
                                    .ghost()
                                    .label("I don't know where to start")
                                    .on_click(cx.listener(|this, _, _, cx| this.give_up(cx))),
                            ),
                    ),
                Stage::Reveal => self.reveal_body(review, muted, cx),
            };

        v_flex()
            .size_full()
            .child(
                h_flex()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().text_sm().text_color(muted).child(label))
                    .child(div().flex_1())
                    .children(if review.stage == Stage::Explain {
                        self.skip_button(cx)
                    } else {
                        None
                    })
                    .child(
                        Button::new("cancel-review")
                            .ghost()
                            .label(if self.studying() {
                                "Stop session"
                            } else {
                                "Cancel"
                            })
                            .on_click(
                                cx.listener(|this, _, window, cx| this.cancel_review(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .id("review-body")
                    .flex_1()
                    .w_full()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(COLUMN_WIDTH))
                            .mx_auto()
                            .p_4()
                            .child(body),
                    ),
            )
    }

    /// The part after the reveal: your answer, the reference, the checklist
    /// with its marks, and the rating.
    fn reveal_body(&self, review: &Reviewing, muted: Hsla, cx: &mut Context<Self>) -> Div {
        let heading = move |text: &'static str| div().text_sm().text_color(muted).child(text);
        let answer = review.answer.read(cx).value();

        // The other concepts of the map, by title, for "Mixed up with…".
        let mut others: Vec<(Uuid, SharedString)> = self
            .open
            .as_ref()
            .map(|open| {
                open.graph
                    .nodes()
                    .iter()
                    .filter(|n| n.id != review.node.id)
                    .map(|n| (n.id, SharedString::from(n.title.replace(['\r', '\n'], " "))))
                    .collect()
            })
            .unwrap_or_default();
        others.sort_by_key(|(_, title)| title.to_lowercase());
        let editor = cx.entity().downgrade();
        // Built before `points`, whose closures keep `cx` borrowed.
        let grade_row = self.grade_row(review, muted, cx);

        let points = review.node.key_points.iter().enumerate().map(|(i, point)| {
            let marked = review.marks[i];
            let buttons = h_flex().gap_1().children(MARKS.iter().enumerate().map(
                |(j, &(mark, label, tip))| {
                    let button = Button::new(("mark", i * MARKS.len() + j))
                        .small()
                        .label(label)
                        .tooltip(tip)
                        .disabled(review.gave_up)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_mark(i, mark, cx)));
                    if marked == Some(mark) {
                        button.primary()
                    } else {
                        button.outline()
                    }
                },
            ));
            // A ⚠ mark asks what was wrong, in a line of its own; the
            // follow-up card quotes it.
            let note = (marked == Some(Mark::Wrong)).then(|| Input::new(&review.notes[i]).small());
            // ...and, optionally, which concept it was confused with: a
            // related link can be suggested from that after saving.
            let picker = (marked == Some(Mark::Wrong)).then(|| {
                let chosen = review.confused[i];
                let label = match others.iter().find(|(id, _)| Some(*id) == chosen) {
                    Some((_, title)) => format!("Mixed up with: {title}"),
                    None => "Mixed up with another concept? (optional)".to_string(),
                };
                let menu_others = others.clone();
                let menu_editor = editor.clone();
                Button::new(("mixed-up", i))
                    .small()
                    .outline()
                    .label(label)
                    .dropdown_menu(move |menu, _, _| {
                        let none = {
                            let editor = menu_editor.clone();
                            PopupMenuItem::new("Not another concept")
                                .checked(chosen.is_none())
                                .on_click(move |_, _, cx| {
                                    editor
                                        .update(cx, |this, cx| this.set_confused(i, None, cx))
                                        .ok();
                                })
                        };
                        let mut menu = menu.scrollable(true).max_h(px(320.)).item(none);
                        for (id, title) in &menu_others {
                            let (id, editor) = (*id, menu_editor.clone());
                            menu = menu.item(
                                PopupMenuItem::new(title.clone())
                                    .checked(chosen == Some(id))
                                    .on_click(move |_, _, cx| {
                                        editor
                                            .update(cx, |this, cx| {
                                                this.set_confused(i, Some(id), cx)
                                            })
                                            .ok();
                                    }),
                            );
                        }
                        menu
                    })
            });
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .items_start()
                        .justify_between()
                        .child(div().flex_1().child(SharedString::from(point.text.clone())))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .children(
                                    review.ai_marked[i]
                                        .then(|| div().text_xs().text_color(muted).child("AI")),
                                )
                                .child(buttons),
                        ),
                )
                .children(note)
                .children(picker)
        });

        let suggestion = match (review.gave_up, review.suggested()) {
            (true, _) => "You gave up, so this is saved as Again.".to_string(),
            (false, Some(rating)) => format!("Suggested from your marks: {}.", rating_name(rating)),
            (false, None) => "Mark every key point to get a suggested rating.".to_string(),
        };
        let chosen = review.rating();
        let ratings = h_flex().gap_1().children(RATINGS.iter().map(|&rating| {
            let button = Button::new(("rating", rating.number() as usize))
                .label(rating_name(rating))
                .disabled(review.gave_up)
                .on_click(cx.listener(move |this, _, _, cx| this.set_rating(rating, cx)));
            if chosen == Some(rating) {
                button.primary()
            } else {
                button.outline()
            }
        }));

        v_flex()
            .gap_3()
            .child(heading("Your answer"))
            .child(if answer.trim().is_empty() {
                div().text_color(muted).child("(nothing written)")
            } else {
                div().child(Textarea::new(&review.answer).readonly(true))
            })
            .child(heading("Reference"))
            .child(if review.node.reference.trim().is_empty() {
                div()
                    .child("(no reference text, only the key points below)")
                    .into_any_element()
            } else {
                // Markdown, with `$…$` and `$$…$$` drawn as formulas.
                TextView::markdown(
                    "review-reference",
                    SharedString::from(review.node.reference.clone()),
                )
                .markdown_extensions(math::extensions(&self.math))
                .selectable(true)
                .into_any_element()
            })
            .children(grade_row)
            .child(heading(if review.gave_up {
                "Key points"
            } else {
                "Key points: mark each one"
            }))
            .child(v_flex().gap_2().children(points))
            .child(heading("Rating"))
            .child(div().text_sm().text_color(muted).child(suggestion))
            .child(ratings)
            .child(
                h_flex().child(
                    Button::new("save-review")
                        .primary()
                        .label("Save review")
                        .disabled(chosen.is_none() || review.all_marks().is_none())
                        .on_click(cx.listener(|this, _, window, cx| this.save_review(window, cx))),
                ),
            )
    }
}
