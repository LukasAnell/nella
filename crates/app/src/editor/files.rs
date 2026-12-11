//! Import and export through the system's file dialogs: the sidebar's
//! "Import…" button and the graph header's "Export" menu. The file formats
//! themselves are in `nella_core::exchange`.

use std::path::{Path, PathBuf};

use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use nella_core::card::CardAnswer;
use nella_core::exchange::{csv, json, outline, reviews};
use nella_core::model::MapGraph;
use nella_core::review::Review;

use super::{Editor, OpenMap, report};

impl Editor {
    /// Asks for a file and imports it as a new map.
    pub(super) fn import_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(window, cx);
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let picked = picked.await;
            this.update_in(cx, |this, window, cx| match picked {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.first() {
                        this.import_path(path, window, cx);
                    }
                }
                Ok(Err(e)) => report(window, cx, format!("Couldn't open the file picker: {e}")),
                // Cancelled.
                Ok(Ok(None)) | Err(_) => {}
            })
            .ok();
        })
        .detach();
    }

    /// Reads `path` as a new map (format by file extension), saves it and
    /// opens it. A map sharing any ID with the database (e.g. the backup of
    /// a map that still exists) comes in as a copy with new IDs, since
    /// saving it as is would take over the other map's records. A JSON file's
    /// review history is restored with the map, but not into a copy (a copy
    /// starts fresh).
    fn import_path(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let file = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let imported = std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|text| read_map(path, &text));
        let (mut graph, mut reviews, mut answers) = match imported {
            Ok(imported) => imported,
            Err(e) => {
                report(window, cx, format!("Couldn't import {file}: {e}."));
                return;
            }
        };
        let taken = self
            .store
            .uses_any_id(&graph)
            .and_then(|map| Ok(map || self.store.uses_any_review_id(&reviews)?))
            .and_then(|taken| Ok(taken || self.store.uses_any_card_answer_id(&answers)?));
        match taken {
            Ok(false) => {}
            Ok(true) => {
                graph = graph.duplicate(format!("{} (copy)", graph.map().name));
                let note = if reviews.is_empty() {
                    ""
                } else {
                    ", without its review history"
                };
                reviews.clear();
                answers.clear();
                report(
                    window,
                    cx,
                    Notification::info(format!(
                        "This map is already in nella, so it was imported as a copy{note}: \"{}\".",
                        graph.map().name
                    )),
                );
            }
            Err(e) => {
                report(window, cx, format!("Couldn't import {file}: {e}"));
                return;
            }
        }
        if let Err(e) = self.store.import_map(&graph, &reviews, &answers) {
            report(window, cx, format!("Couldn't save the imported map: {e}"));
            return;
        }
        if !reviews.is_empty() {
            report(
                window,
                cx,
                Notification::success(format!(
                    "Imported \"{}\" with {} saved review{}.",
                    graph.map().name,
                    reviews.len(),
                    if reviews.len() == 1 { "" } else { "s" }
                )),
            );
        }
        self.open = Some(OpenMap::new(graph));
        self.load_list(window, cx);
        cx.notify();
    }

    /// Asks where to save the open map in `format`, then writes it. The file
    /// holds the map as it was when the dialog opened. A map CSV can't hold
    /// (see `csv::ExportError`) is reported before the dialog opens.
    pub(super) fn export_open(
        &mut self,
        format: ExportFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_rename(window, cx);
        let Some(open) = &self.open else {
            return;
        };
        let (text, suffix) = match format {
            ExportFormat::Json => {
                // The review history goes into the file with the map.
                let reviews = match self.store.reviews_for_map(open.graph.map().id) {
                    Ok(reviews) => reviews,
                    Err(e) => {
                        report(window, cx, format!("Couldn't read the reviews: {e}"));
                        return;
                    }
                };
                let answers = match self.store.card_answers_for_map(open.graph.map().id) {
                    Ok(answers) => answers,
                    Err(e) => {
                        report(window, cx, format!("Couldn't read the card answers: {e}"));
                        return;
                    }
                };
                (
                    Ok(json::export_with_history(&open.graph, &reviews, &answers)),
                    ".json",
                )
            }
            ExportFormat::Csv => (csv::export(&open.graph), ".csv"),
            ExportFormat::Reviews => {
                let done = match self.store.reviews_for_map(open.graph.map().id) {
                    Ok(done) => done,
                    Err(e) => {
                        report(window, cx, format!("Couldn't read the reviews: {e}"));
                        return;
                    }
                };
                (Ok(reviews::export(&open.graph, &done)), "-reviews.csv")
            }
        };
        let text = match text {
            Ok(text) => text,
            Err(e) => {
                report(window, cx, format!("Couldn't export as CSV: {e}."));
                return;
            }
        };
        let name = format!("{}{suffix}", file_stem(&open.graph.map().name));
        let dir = dirs::document_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let picked = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let picked = picked.await;
            this.update_in(cx, |_, window, cx| match picked {
                Ok(Ok(Some(path))) => match std::fs::write(&path, &text) {
                    Ok(()) => report(
                        window,
                        cx,
                        Notification::success(format!("Exported to {}", path.display())),
                    ),
                    Err(e) => report(
                        window,
                        cx,
                        format!("Couldn't write {}: {e}", path.display()),
                    ),
                },
                Ok(Err(e)) => report(window, cx, format!("Couldn't open the file picker: {e}")),
                // Cancelled.
                Ok(Ok(None)) | Err(_) => {}
            })
            .ok();
        })
        .detach();
    }
}

/// The formats of the graph header's "Export" menu.
#[derive(Clone, Copy)]
pub(super) enum ExportFormat {
    /// nella's own, lossless.
    Json,
    /// `title,requires,notes`, for spreadsheets.
    Csv,
    /// One row per review, for analysis; can't be imported.
    Reviews,
}

/// A file's text as a map, its review history and its card answers, read by
/// the file's extension. JSON keeps the map's name, its reviews and answers;
/// other formats name the map after the file and have neither.
fn read_map(path: &Path, text: &str) -> Result<(MapGraph, Vec<Review>, Vec<CardAnswer>), String> {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase);
    let name = path.file_stem().map_or_else(
        || "Imported map".to_string(),
        |s| s.to_string_lossy().into_owned(),
    );
    match extension.as_deref() {
        Some("json") => json::import_with_history(text).map_err(|e| e.to_string()),
        Some("csv") => csv::import(text, name)
            .map(|graph| (graph, Vec::new(), Vec::new()))
            .map_err(|e| e.to_string()),
        Some("md" | "markdown") => outline::import(text, name)
            .map(|graph| (graph, Vec::new(), Vec::new()))
            .map_err(|e| e.to_string()),
        _ => Err("nella can import .json, .csv and .md (Markdown outline) files".to_string()),
    }
}

/// A file name (without extension) for a map: its name, with characters
/// that file systems refuse replaced by "-".
fn file_stem(name: &str) -> String {
    let stem: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '-'
            } else {
                c
            }
        })
        .collect();
    let stem = stem.trim().trim_matches('.');
    if stem.is_empty() {
        "map".to_string()
    } else {
        stem.to_string()
    }
}
