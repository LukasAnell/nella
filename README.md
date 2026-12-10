# nella

A desktop study app built on the Feynman technique: explain concepts from memory and track what you know as a skill tree.

**Status:** early. The graph editor for building concept maps works; reviews and spaced repetition are planned.

## Build and run

Enter the Nix dev shell (`direnv allow` or `nix develop`), then:

```sh
cargo run -p nella-app
```

Maps are saved automatically to `~/.local/share/nella/nella.db`.

## Usage

A map is a set of concepts joined by links.
A link points from a prerequisite to the concept that needs it; cycles are not allowed.

| Action      | How                                                |
| ----------- | -------------------------------------------------- |
| Add concept | Double-click empty canvas                          |
| Rename      | Double-click a concept                             |
| Link        | Drag from the dot under a concept onto another     |
| Select      | Click; Shift+click or Shift+drag to select several |
| Move        | Drag a concept or the selection                    |
| Pan / zoom  | Drag empty canvas / mouse wheel                    |
| Delete      | Delete or Backspace, or right-click                |
| Undo / redo | Ctrl+Z / Ctrl+Shift+Z or Ctrl+Y                    |
| Select all  | Ctrl+A                                             |

Shortcuts work when the canvas has focus.
The header has buttons for **Auto-layout** and **Export**; the sidebar has **New map**, **Import…** and, at the bottom, **Settings…**.

Select one concept and a panel opens on the right.
There you write the concept's **reference** (a short explanation) and its **key points** (the checklist a review will be graded against). Changes are saved as you type, and the header's **Undo** / **Redo** cover them.
Inside a panel field, Ctrl+Z undoes only that field's typing.

**Generate** asks Google's Gemini to write the reference and key points.
It needs your own API key and a model name, which you enter under **Settings…** in the sidebar.
nella keeps them in plain text in `~/.config/nella/settings.json`, in a file only your user account can read, and not in the maps database.
A field left empty in Settings falls back to the environment variable `GEMINI_API_KEY` or `NELLA_GEMINI_MODEL`.
Generate sends the concept's title, the map's name and the titles of the concept's prerequisites to Google, and nothing else.
On Google's free tier, Google may use what you send.
If the concept already has a reference or key points, nella asks before replacing them, and one **Undo** brings the old text back until you open another map.

**Lock reference**, next to the reference heading, protects a reference you are happy with.
While it is locked, the reference and key points can be selected and copied but not changed, and Generate and the key-point buttons are off.
Unlock it with the same button; **Undo** and **Redo** cover locking too.
The lock is saved with the map and kept by JSON export, import and Duplicate.

## Import and export

| Format           | Import | Export | Notes                        |
| ---------------- | ------ | ------ | ---------------------------- |
| JSON             | yes    | yes    | Lossless; use for backup     |
| CSV              | yes    | yes    | `title,requires,notes`       |
| Markdown outline | yes    | no     | Nested items = prerequisites |

Each import becomes a new map.

**CSV:** one row per concept; `requires` lists prerequisite titles separated by `;`. Titles must be unique.

```csv
title,requires,notes
Matrices,,
Determinants,Matrices,
Eigenvalues,Determinants,
```

**Markdown:** each list item is a concept; items nested under it are its prerequisites. A repeated title is the same concept.

```markdown
- Eigenvalues
    - Determinants
        - Matrices
```

## License

[AGPL-3.0-or-later](LICENSE)
