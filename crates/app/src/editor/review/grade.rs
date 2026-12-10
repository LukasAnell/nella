//! "Grade with AI" on the reveal screen: sends your answer, the reference and
//! the key points to the AI and pre-fills the marks (and the ⚠ notes) for the
//! key points you haven't marked yet. Nothing is saved from here: you check
//! or change every mark, then save the review as usual. The provider and its
//! types are in `nella_ai`.
//!
//! The call blocks for up to 90 s, so it runs on a background task that
//! belongs to the `Reviewing` (dropping the review ignores the answer).

use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::*;
use nella_ai::{AiError, GeminiProvider, Grade, GradeRequest, Provider as _, Verdict};
use nella_core::review::Mark;

use super::{Reviewing, Stage};
use crate::editor::{Editor, report};

impl Editor {
    /// The "Grade with AI" button. Does nothing unless the reference is
    /// shown, the answer isn't empty and no request is running.
    pub(super) fn start_grade(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(key), Some(model)) = (self.gemini_api_key(), self.gemini_model()) else {
            report(
                window,
                cx,
                "Enter your Gemini API key and model name under Settings… (bottom of the maps \
                 list) first.",
            );
            return;
        };
        let Some(open) = &mut self.open else {
            return;
        };
        let map = open.graph.map().name.clone();
        let Some(review) = &mut open.review else {
            return;
        };
        if review.stage != Stage::Reveal || review.gave_up || review.grading.is_some() {
            return;
        }
        let answer = review.answer.read(cx).value().to_string();
        if answer.trim().is_empty() {
            return;
        }
        let request = GradeRequest {
            concept: review.node.title.clone(),
            map,
            reference: review.node.reference.clone(),
            key_points: review
                .node
                .key_points
                .iter()
                .map(|point| point.text.clone())
                .collect(),
            answer,
        };

        let provider = GeminiProvider::new(Some(key), model);
        let graded = cx.background_spawn(async move { provider.grade(&request) });
        review.grading = Some(cx.spawn_in(window, async move |this, cx| {
            let result = graded.await;
            this.update_in(cx, |this, window, cx| this.apply_grade(result, window, cx))
                .ok();
        }));
        cx.notify();
    }

    /// "Cancel grading": the answer is ignored when it arrives (the request
    /// itself ends on its own, at most 90 s).
    pub(super) fn cancel_grade(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = self.open.as_mut().and_then(|o| o.review.as_mut()) else {
            return;
        };
        if review.grading.take().is_some() {
            report(window, cx, "Grading cancelled.");
            cx.notify();
        }
    }

    /// Puts the AI's marks on the key points that are still unmarked. A
    /// failure, or a grade that doesn't match the key points, only shows a
    /// message and changes nothing.
    fn apply_grade(
        &mut self,
        result: Result<Grade, AiError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(review) = self.open.as_mut().and_then(|o| o.review.as_mut()) else {
            return;
        };
        review.grading = None;
        cx.notify();
        let grade = match result {
            Ok(grade) => grade,
            Err(e) => {
                report(window, cx, format!("Couldn't grade the answer: {e}."));
                return;
            }
        };
        // The provider checks this too; a wrong count can't be matched up.
        if grade.points.len() != review.marks.len() {
            report(
                window,
                cx,
                format!(
                    "The AI graded {} key points, but there are {}. Nothing was changed.",
                    grade.points.len(),
                    review.marks.len()
                ),
            );
            return;
        }
        if review.gave_up {
            return;
        }
        let mut filled = 0;
        for (i, point) in grade.points.iter().enumerate() {
            if review.marks[i].is_some() {
                continue;
            }
            review.marks[i] = Some(mark_for(point.verdict));
            review.ai_marked[i] = true;
            filled += 1;
            // Its note goes in the ⚠ field, unless that already has text.
            if let Some(note) = &point.note
                && review.notes[i].read(cx).value().is_empty()
            {
                let note = note.clone();
                review.notes[i].update(cx, |field, cx| field.set_value(note, window, cx));
            }
        }
        let total = review.marks.len();
        report(
            window,
            cx,
            if filled == 0 {
                "Every key point was already marked, so nothing changed.".to_string()
            } else {
                format!(
                    "The AI marked {filled} of {total} key points. Check each one before saving."
                )
            },
        );
    }

    /// The button and its one-line explanation, above the checklist. `None`
    /// after "I don't know where to start": there is nothing to grade.
    pub(super) fn grade_row(
        &self,
        review: &Reviewing,
        muted: Hsla,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if review.gave_up {
            return None;
        }
        let answered = !review.answer.read(cx).value().trim().is_empty();
        let grading = review.grading.is_some();
        let button = if grading {
            Button::new("cancel-grade")
                .outline()
                .label("Cancel grading")
                .on_click(cx.listener(|this, _, window, cx| this.cancel_grade(window, cx)))
        } else {
            Button::new("grade-ai")
                .outline()
                .label("Grade with AI")
                .disabled(!answered)
                .on_click(cx.listener(|this, _, window, cx| this.start_grade(window, cx)))
        };
        let hint = if grading {
            "Grading… this can take a little while."
        } else if !answered {
            "Write an answer first: there is nothing to grade."
        } else {
            "Sends your answer, the reference and the key points to Gemini, and marks the key \
             points you haven't marked yet. Marks tagged AI are its suggestion; you decide."
        };
        Some(
            v_flex()
                .gap_1()
                .child(h_flex().child(button))
                .child(div().text_sm().text_color(muted).child(hint)),
        )
    }
}

fn mark_for(verdict: Verdict) -> Mark {
    match verdict {
        Verdict::Covered => Mark::Covered,
        Verdict::Partly => Mark::Partial,
        Verdict::Missed => Mark::Missed,
        Verdict::Wrong => Mark::Wrong,
    }
}

#[cfg(test)]
mod tests {
    // Not `use super::*`: that would bring in gpui's own `test` macro (through
    // `gpui_kit::*`), which then takes the place of `#[test]`.
    use super::mark_for;
    use nella_ai::Verdict;
    use nella_core::review::Mark;

    #[test]
    fn verdicts_map_onto_the_matching_marks() {
        assert_eq!(mark_for(Verdict::Covered), Mark::Covered);
        assert_eq!(mark_for(Verdict::Partly), Mark::Partial);
        assert_eq!(mark_for(Verdict::Missed), Mark::Missed);
        assert_eq!(mark_for(Verdict::Wrong), Mark::Wrong);
    }
}
