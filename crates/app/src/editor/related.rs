//! Related links offered after a review: when a ⚠ mark says it was mixed up
//! with another concept and the two aren't linked yet, a dialog asks whether
//! to link them as related. The ⚠ pick itself is in `review.rs`; the link
//! is made through `History`, so one undo takes it back. The follow-up card
//! (`follow_up.rs`) offers the same link again.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use nella_core::Uuid;

use super::{Editor, report};

impl Editor {
    /// Asks whether to link concept `from` as related to each of `others`
    /// (the concepts a saved review's ⚠ marks were mixed up with). Leaves
    /// out concepts that are gone or already linked to `from`, and asks
    /// nothing if none are left.
    pub(super) fn offer_related(
        &mut self,
        from: Uuid,
        others: Vec<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &self.open else {
            return;
        };
        let Some(name) = open.graph.node(from).map(|n| n.title.clone()) else {
            return;
        };
        let mut seen = std::collections::HashSet::new();
        let others: Vec<Uuid> = others
            .into_iter()
            .filter(|&other| seen.insert(other))
            .filter(|&other| {
                open.graph.node(other).is_some()
                    && !open.graph.edges().iter().any(|e| e.joins(from, other))
            })
            .collect();
        let titles: Vec<String> = others
            .iter()
            .filter_map(|&other| open.graph.node(other))
            .map(|n| format!("“{}”", n.title))
            .collect();
        if others.is_empty() {
            return;
        }
        let message = format!(
            "In this review you said you mixed up “{name}” with {}. Link {} as related? \
             A related link is drawn dashed and never locks anything.",
            titles.join(", "),
            if titles.len() == 1 { "them" } else { "each" },
        );
        let editor = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let editor = editor.clone();
            let others = others.clone();
            dialog
                .title("Link as related?")
                .child(div().child(message.clone()))
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("skip-related")
                                .label("Not now")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("link-related")
                                .primary()
                                .label("Link as related")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let others = others.clone();
                                    editor
                                        .update(cx, |this, cx| {
                                            this.link_related(from, others, window, cx)
                                        })
                                        .ok();
                                }),
                        ),
                )
        });
    }

    /// Links `from` as related to each of `others`, as one undo step, and
    /// saves. A pair that can't be linked any more (a concept deleted, a
    /// link made meanwhile) is skipped.
    pub(super) fn link_related(
        &mut self,
        from: Uuid,
        others: Vec<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        let added = open.history.batch(&mut open.graph, |history, graph| {
            others
                .iter()
                .filter(|&&other| history.add_related(graph, from, other).is_ok())
                .count()
        });
        if added == 0 {
            report(window, cx, "Those concepts are already linked.");
            return;
        }
        self.save_open(window, cx);
        report(
            window,
            cx,
            Notification::success(if added == 1 {
                "Linked as related.".to_string()
            } else {
                format!("Linked {added} concepts as related.")
            }),
        );
        cx.notify();
    }
}
