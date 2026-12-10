//! Generate: asks the AI to write the selected concept's reference and key
//! points. The call blocks for up to 90 s, so it runs on a background task;
//! the answer is applied to the map as one undo step. The provider, its
//! requests and its errors are in `nella_ai`.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::*;
use nella_ai::{AiError, GeminiProvider, Provider as _, Request, Response};
use nella_core::Uuid;
use nella_core::model::MapGraph;

use super::{Editor, report};

/// A generation in progress for one concept. Dropped (and so its answer
/// ignored) with the map when another one is opened.
pub(super) struct Generating {
    pub(super) node: Uuid,
    _task: Task<()>,
}

impl Editor {
    /// The panel's "Generate" button. A concept that already has a reference
    /// or key points is only overwritten after a confirmation.
    pub(super) fn generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let Some(node) = open.detail.as_ref().map(|d| d.node) else {
            return;
        };
        if open.generating.is_some() {
            return;
        }
        // The panel disables the button for a locked reference; `History`
        // would refuse the answer anyway.
        if open.graph.node(node).is_none_or(|n| n.reference_locked) {
            return;
        }
        let has_content = open
            .graph
            .node(node)
            .is_some_and(|n| !n.reference.trim().is_empty() || !n.key_points.is_empty());
        if !has_content {
            self.start_generate(node, window, cx);
            return;
        }
        let editor = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let editor = editor.clone();
            alert
                .confirm()
                .title("Replace the reference?")
                .description(
                    "The reference and key points will be replaced by newly generated ones. \
                     Undo brings the old ones back until you open another map.",
                )
                .ok_text("Replace")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    editor
                        .update(cx, |this, cx| this.start_generate(node, window, cx))
                        .ok();
                    true
                })
        });
    }

    /// Starts the request for `node` on a background thread; `apply_generated`
    /// takes the answer from there.
    fn start_generate(&mut self, node: Uuid, window: &mut Window, cx: &mut Context<Self>) {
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
        if open.generating.is_some() || open.graph.node(node).is_none_or(|n| n.reference_locked) {
            return;
        }
        let Some(request) = request_for(&open.graph, node) else {
            return;
        };
        // What was typed so far is a finished step.
        open.history.seal();

        let provider = GeminiProvider::new(Some(key), model);
        let answer = cx.background_spawn(async move { provider.generate(&request) });
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = answer.await;
            this.update_in(cx, |this, window, cx| {
                this.apply_generated(node, result, window, cx)
            })
            .ok();
        });
        open.generating = Some(Generating { node, _task: task });
        cx.notify();
    }

    /// The panel's "Cancel" button while a request runs. Dropping the task
    /// means its answer is never applied. The request itself can't be
    /// interrupted: it finishes on its background thread (at most 90 s) and
    /// its answer is thrown away. The concept stays as it was.
    pub(super) fn cancel_generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        if open.generating.take().is_some() {
            report(window, cx, "Generating cancelled.");
            cx.notify();
        }
    }

    /// Replaces the concept's reference and key points with the answer as
    /// one undo step and saves. A failure only shows a message and leaves the
    /// concept as it was; so does a concept that was deleted meanwhile, or
    /// whose reference was locked meanwhile (redo can lock it).
    fn apply_generated(
        &mut self,
        node: Uuid,
        result: Result<Response, AiError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        open.generating = None;
        cx.notify();
        let answer = match result {
            Ok(answer) => answer,
            Err(e) => {
                report(window, cx, format!("Couldn't generate a reference: {e}."));
                return;
            }
        };
        match open.graph.node(node) {
            None => return,
            Some(n) if n.reference_locked => {
                report(
                    window,
                    cx,
                    "The reference was locked while generating, so the answer was discarded."
                        .to_string(),
                );
                return;
            }
            Some(_) => {}
        }
        open.history.batch(&mut open.graph, |history, graph| {
            history.set_reference(graph, node, answer.reference);
            let old: Vec<Uuid> = graph
                .node(node)
                .map(|n| n.key_points.iter().map(|k| k.id).collect())
                .unwrap_or_default();
            for point in old {
                history.remove_key_point(graph, node, point);
            }
            for text in answer.key_points {
                history.add_key_point(graph, node, text);
            }
        });
        // Typing after this starts a new step.
        open.history.seal();
        self.save_open(window, cx);
    }
}

/// What the AI is asked about concept `node`: its title, the map's name and
/// the titles of its direct prerequisites. No sources yet.
fn request_for(graph: &MapGraph, node: Uuid) -> Option<Request> {
    let concept = graph.node(node)?.title.clone();
    let prerequisites = graph
        .edges()
        .iter()
        .filter(|e| e.to_node == node)
        .filter_map(|e| graph.node(e.from_node))
        .map(|n| n.title.clone())
        .collect();
    Some(Request {
        concept,
        map: graph.map().name.clone(),
        prerequisites,
        sources: Vec::new(),
    })
}
