//! Import and export through the system's file dialogs: the sidebar's
//! "Import…" button and the graph header's "Export" menu. The file formats
//! themselves are in `nella_core::exchange`.

use std::path::{Path, PathBuf};

use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use nella_core::exchange::json;
use nella_core::model::MapGraph;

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
    /// saving it as is would take over the other map's records.
    fn import_path(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let file = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let imported = std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|text| read_map(path, &text));
        let mut graph = match imported {
            Ok(graph) => graph,
            Err(e) => {
                report(window, cx, format!("Couldn't import {file}: {e}."));
                return;
            }
        };
        match self.store.uses_any_id(&graph) {
            Ok(false) => {}
            Ok(true) => {
                graph = graph.duplicate(format!("{} (copy)", graph.map().name));
                report(
                    window,
                    cx,
                    Notification::info(format!(
                        "This map is already in nella, so it was imported as a copy: \"{}\".",
                        graph.map().name
                    )),
                );
            }
            Err(e) => {
                report(window, cx, format!("Couldn't import {file}: {e}"));
                return;
            }
        }
        if let Err(e) = self.store.save_map(&graph) {
            report(window, cx, format!("Couldn't save the imported map: {e}"));
            return;
        }
        self.open = Some(OpenMap::new(graph));
        self.load_list(window, cx);
        cx.notify();
    }

    /// Asks where to save the open map as a nella JSON file, then writes it.
    /// The file holds the map as it was when the dialog opened.
    pub(super) fn export_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(window, cx);
        let Some(open) = &self.open else {
            return;
        };
        let text = json::export(&open.graph);
        let name = format!("{}.json", file_stem(&open.graph.map().name));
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

/// A file's text as a map, read by the file's extension.
fn read_map(path: &Path, text: &str) -> Result<MapGraph, String> {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase);
    match extension.as_deref() {
        Some("json") => json::import(text).map_err(|e| e.to_string()),
        _ => Err("nella can import .json files".to_string()),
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
