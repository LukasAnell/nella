# nella

A desktop study app built on the Feynman technique: explain concepts from memory and track what you know as a skill tree.

**Status:** early. The graph editor for building concept maps works, and so do reviews with spaced-repetition scheduling and the skill-tree rules (locking concepts, failure propagation, follow-up cards for misconceptions).

## Download

Ready-made builds for Linux (x86_64), Windows (x86_64) and macOS (Apple silicon) are on the [Releases page](https://github.com/LukasAnell/nella/releases).
Unpack the archive and run the program inside (`nella`, or `nella-app` in 0.1.0).
They are early previews: only the Linux build has been run by the author, and the Windows and macOS builds are unsigned, so Windows SmartScreen and macOS Gatekeeper will warn.
On Linux, the Wayland or X11, Vulkan and fontconfig libraries must be installed.

Your maps are kept in a SQLite file and your settings in a JSON file.
On Linux they are `~/.local/share/nella/nella.db` and `~/.config/nella/settings.json`; Windows and macOS use their usual app-data folders (`%APPDATA%\nella`, `~/Library/Application Support/nella`).

## Build and run

Enter the Nix dev shell (`direnv allow` or `nix develop`), then:

```sh
cargo run -p nella-app
```

Maps are saved automatically to `~/.local/share/nella/nella.db`.

## Usage

A map is a set of concepts joined by links.
A link points from a prerequisite to the concept that needs it; cycles are not allowed.
A **related** link (dashed, no arrow) joins two concepts that are easy to mix up; it never locks anything.
Drag from the grey dot onto the other concept (it shows on the side of the concept your pointer is nearer to), or hold Alt and Shift and drag from anywhere on a concept.
You can drop a link anywhere on the other concept.
Two concepts have at most one link between them, of either kind.
To link two concepts without dragging, select both and choose **Link** in the header: it offers each direction, or a related link.
**Color** in the header gives the selected concepts a color label, a small band on the left edge of the concept.

| Action      | How                                                |
| ----------- | -------------------------------------------------- |
| Add concept | Double-click empty canvas                          |
| Rename      | Double-click a concept                             |
| Link        | Drag from the dot under a concept onto another, or hold Alt and drag from anywhere on a concept |
| Select      | Click; Ctrl+click or Ctrl+drag to select several (Cmd on a Mac) |
| Move        | Drag a concept or the selection                    |
| Pan / zoom  | Drag empty canvas / mouse wheel                    |
| Delete      | Delete or Backspace, or right-click                |
| Undo / redo | Ctrl+Z / Ctrl+Shift+Z or Ctrl+Y                    |
| Select all  | Ctrl+A                                             |

Shortcuts work when the canvas has focus.
The header has buttons for **Link**, **Color**, **Auto-layout** and **Export**; the sidebar has **New map**, **Import…** and, at the bottom, **Settings…**.

Under **Settings…**, **Links** picks how a prerequisite link is drawn: **Straight**, **Curved** or **Boxy** (right angles), and which sides of a concept it may use: the nearest of any, top and bottom only, left and right only, or always out of the bottom and into the top.

Also under **Settings…**, **Theme** picks how nella looks: plain **Light** or **Dark**, **Follow the system** (light or dark with your desktop's setting), or one of two palettes, **Night Market** and **Tsukimi**.
It is applied when you save.

Select one concept and a panel opens on the right.
There you write the concept's **reference** (a short explanation) and its **key points** (the checklist a review will be graded against). Changes are saved as you type, and the header's **Undo** / **Redo** cover them.
Inside a panel field, Ctrl+Z undoes only that field's typing.
Enter in a key point moves to the next one, or adds one after the last (Shift+Enter breaks the line), and the arrow buttons next to a key point move it up or down.

The reference is shown in a review as Markdown, with math in LaTeX: `$x^2$` inside a line and `$$…$$` on its own lines are drawn as formulas, and a formula that doesn't parse stays as text.
Write `\$` for a literal dollar sign: without it, `it costs $5 and $10` turns the text between the two `$` into a formula.

**Generate** asks Google's Gemini to write the reference and key points.
It needs your own API key and a model name, which you enter under **Settings…** in the sidebar.
nella keeps them in plain text in `~/.config/nella/settings.json`, in a file only your user account can read, and not in the maps database.
A field left empty in Settings falls back to the environment variable `GEMINI_API_KEY` or `NELLA_GEMINI_MODEL`.
Generate sends the concept's title, the map's name and the titles of the concept's prerequisites to Google, and nothing else.
On Google's free tier, Google may use what you send.
If the concept already has a reference or key points, nella asks before replacing them, and one **Undo** brings the old text back until you open another map.
While it runs, the button reads **Cancel generating**: cancelling leaves the concept as it was and ignores the answer (the request itself still finishes in the background, for at most 90 seconds).

**Lock reference**, next to the reference heading, protects a reference you are happy with.
While it is locked, the reference and key points can be selected and copied but not changed, and Generate and the key-point buttons are off.
Unlock it with the same button; **Undo** and **Redo** cover locking too.
The lock is saved with the map and kept by JSON export and import, including an import that is saved as a copy.

## Reviews

A concept with key points can be reviewed.
Select it and press **Review** in the panel, or press **Due (n)** in the map header to see what is due and start from there.
A review has three steps:

1. **Explain** the concept from memory in the answer box. Only its name is shown. **I don't know where to start** skips to step 2 and counts as a fail.
2. **Reveal** the reference and key points, and mark each key point: ✓ covered it, ~ partly, ✗ missed it, ⚠ said something wrong.
3. **Rate** the review as Again, Hard, Good or Easy. nella suggests one from your marks: any ✗ or ⚠ gives Again, otherwise any ~ gives Hard, otherwise Good. Change it if you like, then **Save review**.

**Grade with AI** (step 2, optional) asks Gemini to mark the key points for you, using the same key and model as Generate.
It sends your typed answer, the reference and the key points to Google (and the concept's title and the map's name), and nothing else, and only when you press the button.
It marks the key points you haven't marked yet; its marks are tagged **AI** until you press one yourself, and a ⚠ comes with its note on what was wrong.
Nothing is saved until you press **Save review**, so check every mark. It is a suggestion from a model, and it can be wrong.
On Google's free tier, Google may use what you send.

Each saved review is kept with your answer and marks.
**History** in the panel lists the past reviews of the concept, newest first, with each rating, answer and mark.
nella schedules the next review of the concept with the FSRS algorithm, aiming at remembering it 90% of the time (you can change that under **Settings…**), and never sooner than a day after the last one.
The panel shows when the concept is due and about how likely you are to recall it now.
On the map the title of a reviewed concept grows fainter as that chance falls: it is a little fainter when the concept comes due, and faintest at about 80% or less.
The title is drawn in full while you point at the concept or have it selected; concepts you have not reviewed, and locked ones, never fade.

A link from a prerequisite to a concept means the concept requires it.
A concept is **locked** until each of its prerequisites has been passed, which means its newest review was not rated Again.
A locked concept is drawn with a dashed border and grey title, and the panel says what to pass first.
Pressing **Review** on it asks first; **Review anyway** goes on, so the lock is a warning and never stops you.
A concept you passed earlier, whose prerequisite is not passed now, gets a warning-colored border and an "At risk" note in the panel.
A prerequisite without key points never locks anything.
When a review has a ✗ or ⚠ mark, nella pulls in the one prerequisite you are least likely to recall, if it was not reviewed in the last few hours.
It counts in **Due (n)** and is listed under "Pulled in by a failed review" until you review it.
A Hard review pulls nothing in.
When you mark a key point ⚠, a line appears under it where you can write what you said that was wrong.
That makes a **follow-up card** for the key point.
If you mixed it up with another concept, pick that concept under the note ("Mixed up with…").
After you save the review, nella offers to link the two as **related** concepts (unless they are already linked).
The follow-up card of such a mark asks how the two concepts differ instead, and after the reveal lists the other concept's key points (and offers the related link again if they are still not linked).
A day later it shows in **Due (n)** under "Follow-up cards for ⚠ marks".
**Answer** shows your note; you explain from memory why it was wrong, see the key point, and grade yourself ✓ or ✗.
A card is cleared after two ✓ answers in a row, at least a day apart; a ✗ starts the count over.
Marking the same key point ⚠ again in a later review replaces its card.
Follow-up cards don't change whether a concept is passed or locked.
The JSON export carries the notes, the concepts picked under "Mixed up with…" and the card answers as well as the review history, so a backup restores them.
A JSON file whose map is already in nella is imported as a copy with no history.
Reviews of concepts that have been deleted are not exported.
CSV and Markdown carry no reviews.
Deleting a map deletes its reviews.

Under **Settings…**, **Allow pasting into review answers** is off by default, so the answer has to come from memory.
**Review timer** sets a countdown above the answer box; at zero it says "Time's up" and nothing else happens.
**Retention** (70 to 97 percent, 90 if empty) is the chance of remembering a concept that its reviews are scheduled for; a higher value means more frequent reviews.
Changing it moves every due date and loses no review.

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
