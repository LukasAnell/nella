//! The detail panel: a column right of the canvas that shows the selected
//! concept's reference and key points and lets you edit them. The data and
//! its undo steps are in `nella_core` (`MapGraph`, `History`); this module
//! only keeps the text fields in step with them.

use std::collections::HashMap;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use nella_core::Uuid;

use super::{Editor, OpenMap};

/// Width of the panel, in pixels.
const PANEL_WIDTH: f32 = 320.;

/// The text fields of the panel, for one concept. Rebuilt when another
/// concept is selected; kept while its key points change (see
/// [`Editor::sync_detail`]).
pub(super) struct Detail {
    pub(super) node: Uuid,
    reference: Entity<TextareaState>,
    /// One field per key point, in the concept's order.
    points: Vec<PointField>,
}

struct PointField {
    id: Uuid,
    field: Entity<TextareaState>,
}

impl Editor {
    /// Brings the panel in line with the open map and the selection. Called
    /// on every render, so every way the selection or the map can change
    /// (clicks, delete, undo, opening another map) is covered in one place.
    ///
    /// - Exactly one concept selected: the panel shows it. Its fields are
    ///   kept while it stays selected; a key point that was added gets a
    ///   field, a removed one loses it, and a field whose text differs from
    ///   the map (after an undo) is overwritten.
    /// - Anything else: no panel.
    pub(super) fn sync_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let target = match (open.selected.nodes.len(), open.selected.link) {
            (1, None) => open.selected.nodes.iter().next().copied(),
            _ => None,
        };
        let Some(node) = target.and_then(|id| open.graph.node(id)) else {
            if open.detail.take().is_some() {
                open.history.seal();
            }
            return;
        };
        let (id, reference) = (node.id, node.reference.clone());
        let points: Vec<(Uuid, String)> = node
            .key_points
            .iter()
            .map(|k| (k.id, k.text.clone()))
            .collect();

        if open.detail.as_ref().is_none_or(|d| d.node != id) {
            // Another concept: what was typed so far is a finished step.
            open.history.seal();
            open.detail = Some(Detail {
                node: id,
                reference: new_field(
                    id,
                    None,
                    &reference,
                    (4, 12),
                    "A short explanation…",
                    window,
                    cx,
                ),
                points: Vec::new(),
            });
        }
        let Some(detail) = &mut open.detail else {
            return;
        };

        set_text(&detail.reference, &reference, window, cx);
        let mut old: HashMap<Uuid, PointField> =
            detail.points.drain(..).map(|p| (p.id, p)).collect();
        for (point, text) in points {
            let kept = old.remove(&point);
            let field = match kept {
                Some(p) => {
                    set_text(&p.field, &text, window, cx);
                    p
                }
                None => PointField {
                    id: point,
                    field: new_field(
                        id,
                        Some(point),
                        &text,
                        (1, 4),
                        "A point to remember…",
                        window,
                        cx,
                    ),
                },
            };
            detail.points.push(field);
        }
    }

    /// New text in the reference field.
    fn edit_reference(
        &mut self,
        node: Uuid,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        if open.graph.node(node).is_some_and(|n| n.reference != text) {
            open.history.set_reference(&mut open.graph, node, text);
            self.save_open(window, cx);
            cx.notify();
        }
    }

    /// New text in a key point's field.
    fn edit_key_point(
        &mut self,
        node: Uuid,
        point: Uuid,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        let changed = open
            .graph
            .node(node)
            .and_then(|n| n.key_points.iter().find(|k| k.id == point))
            .is_some_and(|k| k.text != text);
        if changed {
            open.history
                .set_key_point(&mut open.graph, node, point, text);
            self.save_open(window, cx);
            cx.notify();
        }
    }

    /// Adds an empty key point to the concept in the panel and puts the
    /// cursor in its field. Typing in it joins this undo step.
    fn add_key_point(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(node) = open.detail.as_ref().map(|d| d.node) else {
            return;
        };
        if open
            .history
            .add_key_point(&mut open.graph, node, "")
            .is_none()
        {
            return;
        }
        self.save_open(window, cx);
        // Make the field now, so it can take the cursor.
        self.sync_detail(window, cx);
        let newest = self
            .open
            .as_ref()
            .and_then(|o| o.detail.as_ref())
            .and_then(|d| d.points.last())
            .map(|p| p.field.clone());
        if let Some(field) = newest {
            field.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    /// Enter in the key point `point`: the cursor goes to the next point, or,
    /// from the last one, to a new point. An empty last point doesn't start
    /// another empty one.
    fn next_key_point(
        &mut self,
        point: Uuid,
        empty: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = self
            .open
            .as_ref()
            .and_then(|o| o.detail.as_ref())
            .and_then(|d| {
                let at = d.points.iter().position(|p| p.id == point)?;
                Some(d.points.get(at + 1).map(|p| p.field.clone()))
            });
        match next {
            Some(Some(field)) => field.update(cx, |state, cx| state.focus(window, cx)),
            Some(None) if !empty => self.add_key_point(window, cx),
            _ => {}
        }
    }

    /// Moves a key point one place up (`up`) or down, as one undo step.
    fn move_key_point(
        &mut self,
        point: Uuid,
        up: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(node) = open.detail.as_ref().map(|d| d.node) else {
            return;
        };
        let Some(at) = open
            .graph
            .node(node)
            .and_then(|n| n.key_points.iter().position(|k| k.id == point))
        else {
            return;
        };
        let to = if up { at.saturating_sub(1) } else { at + 1 };
        if open
            .history
            .move_key_point(&mut open.graph, node, point, to)
        {
            self.save_open(window, cx);
            cx.notify();
        }
    }

    fn remove_key_point(&mut self, point: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(node) = open.detail.as_ref().map(|d| d.node) else {
            return;
        };
        if open.history.remove_key_point(&mut open.graph, node, point) {
            // Typing in the next field is not part of this step.
            open.history.seal();
            self.save_open(window, cx);
            cx.notify();
        }
    }

    /// Locks or unlocks the reference of the concept in the panel, as one
    /// undo step. Not while a generation runs.
    fn set_reference_locked(&mut self, locked: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(node) = open.detail.as_ref().map(|d| d.node) else {
            return;
        };
        if open.generating.is_some() {
            return;
        }
        if open
            .history
            .set_reference_locked(&mut open.graph, node, locked)
        {
            self.save_open(window, cx);
            cx.notify();
        }
    }

    /// The panel for the selected concept, if there is one (see
    /// [`sync_detail`](Self::sync_detail)).
    pub(super) fn detail_panel(
        &self,
        open: &OpenMap,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let detail = open.detail.as_ref()?;
        let node = open.graph.node(detail.node)?;
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let heading = move |text: &'static str| div().text_sm().text_color(muted).child(text);
        // One request at a time; the fields of the concept being generated
        // are read-only until its answer replaces them.
        let busy = open.generating.is_some();
        let generating = open
            .generating
            .as_ref()
            .is_some_and(|g| g.node == detail.node);
        // A locked reference can be selected and copied, not changed.
        let locked = node.reference_locked;
        let frozen = generating || locked;
        // When it is due and how well it is remembered.
        let schedule = self.schedule_note(open, detail.node);
        // The schedule cache holds a card for every concept that has reviews.
        let reviewed = open
            .cards
            .as_ref()
            .is_some_and(|cards| cards.contains_key(&detail.node));

        let last = detail.points.len().saturating_sub(1);
        let points = detail.points.iter().enumerate().map(|(i, p)| {
            let id = p.id;
            h_flex()
                .gap_1()
                .items_start()
                .child(
                    div().flex_1().child(
                        Textarea::new(&p.field)
                            .disabled(generating)
                            .readonly(locked),
                    ),
                )
                .child(
                    v_flex()
                        .child(
                            h_flex()
                                .child(
                                    Button::new(("up-key-point", i))
                                        .ghost()
                                        .small()
                                        .label("↑")
                                        .tooltip("Move up")
                                        .disabled(frozen || i == 0)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.move_key_point(id, true, window, cx)
                                        })),
                                )
                                .child(
                                    Button::new(("down-key-point", i))
                                        .ghost()
                                        .small()
                                        .label("↓")
                                        .tooltip("Move down")
                                        .disabled(frozen || i == last)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.move_key_point(id, false, window, cx)
                                        })),
                                ),
                        )
                        .child(
                            Button::new(("remove-key-point", i))
                                .ghost()
                                .small()
                                .label("✕")
                                .disabled(frozen)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.remove_key_point(id, window, cx)
                                })),
                        ),
                )
        });

        Some(
            v_flex()
                .id("concept-detail")
                .w(px(PANEL_WIDTH))
                .h_full()
                .flex_shrink_0()
                .overflow_y_scroll()
                .border_l_1()
                .border_color(border)
                .p_3()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .justify_between()
                        .items_start()
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(SharedString::from(node.title.clone())),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    Button::new("history")
                                        .ghost()
                                        .small()
                                        .label("History")
                                        .tooltip(
                                            "Past reviews of this concept: answers, marks, ratings",
                                        )
                                        .disabled(!reviewed)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.show_history(window, cx)
                                        })),
                                )
                                .child(
                                    Button::new("review")
                                        .small()
                                        .label("Review")
                                        .tooltip(if detail.points.is_empty() {
                                            "Add key points first: a review is graded against them"
                                        } else {
                                            "Explain this concept from memory and grade yourself"
                                        })
                                        .disabled(detail.points.is_empty())
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.start_review(window, cx)
                                        })),
                                ),
                        ),
                )
                .children(schedule.into_iter().flatten().map(|line| {
                    div()
                        .text_sm()
                        .text_color(muted)
                        .child(SharedString::from(line))
                }))
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(heading("Reference"))
                        .child(
                            Button::new("lock-reference")
                                .ghost()
                                .small()
                                .label(if locked {
                                    "Unlock reference"
                                } else {
                                    "Lock reference"
                                })
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_reference_locked(!locked, window, cx)
                                })),
                        ),
                )
                .child(
                    Textarea::new(&detail.reference)
                        .disabled(generating)
                        .readonly(locked),
                )
                .child(heading("Key points"))
                .children(points)
                .children(detail.points.is_empty().then(|| heading("None yet.")))
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new("add-key-point")
                                .ghost()
                                .small()
                                .label("Add key point")
                                .disabled(frozen)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.add_key_point(window, cx)
                                })),
                        )
                        .child(
                            Button::new("generate")
                                .ghost()
                                .small()
                                .label(if generating {
                                    "Cancel generating"
                                } else {
                                    "Generate"
                                })
                                // While this concept generates, the button
                                // cancels (even if redo locked it meanwhile).
                                .disabled(!generating && (busy || locked))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if generating {
                                        this.cancel_generate(window, cx)
                                    } else {
                                        this.generate(window, cx)
                                    }
                                })),
                        ),
                )
                .children(
                    locked.then(|| heading("Locked: unlock the reference to edit or generate.")),
                ),
        )
    }
}

/// A text field for the reference (`point` is `None`) or for one key point
/// of concept `node`. Typing in it edits the map through `Editor`.
fn new_field(
    node: Uuid,
    point: Option<Uuid>,
    text: &str,
    rows: (usize, usize),
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> Entity<TextareaState> {
    let text = text.to_string();
    let field = cx.new(|cx| {
        let state = TextareaState::new(window, cx)
            .auto_grow(rows.0, rows.1)
            .placeholder(placeholder)
            .default_value(text);
        // Enter in a key point goes on to the next one, or starts one after
        // the last (Shift+Enter still breaks the line); in the reference it
        // stays a line break.
        if point.is_some() {
            state.submit_on_enter(true)
        } else {
            state
        }
    });
    cx.subscribe_in(
        &field,
        window,
        move |this, field, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                let text = field.read(cx).value().to_string();
                match point {
                    None => this.edit_reference(node, text, window, cx),
                    Some(point) => this.edit_key_point(node, point, text, window, cx),
                }
            }
            InputEvent::PressEnter { shift: false, .. } => {
                if let Some(point) = point {
                    let empty = field.read(cx).value().trim().is_empty();
                    this.next_key_point(point, empty, window, cx);
                }
            }
            _ => {}
        },
    )
    .detach();
    field
}

/// Replaces the field's text if it differs. Doesn't send a change event, so
/// this never edits the map.
fn set_text(
    field: &Entity<TextareaState>,
    text: &str,
    window: &mut Window,
    cx: &mut Context<Editor>,
) {
    let current = field.read(cx).value();
    if &*current != text {
        let text = text.to_string();
        field.update(cx, |state, cx| state.set_value(text, window, cx));
    }
}
