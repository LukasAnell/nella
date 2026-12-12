<!-- markdownlint-disable MD013 -->

# nella

A desktop study app built on the Feynman technique: explain concepts from memory, grade yourself against a checklist, and track what you know as a skill tree.

**Status:** early. The concept-map editor, reviews with spaced repetition (FSRS), and the skill-tree rules work.

## Features

- **Concept map:** concepts joined by prerequisite links, with auto-layout, undo/redo and color labels.
- **Reviews:** explain a concept from memory, reveal its key points, mark each one, and let FSRS schedule the next review. A study session goes through everything that is due in a row.
- **Skill tree:** a concept stays locked until its prerequisites are passed, and failed reviews pull weak prerequisites back in.
- **Stats:** streaks, a reviews-per-day calendar, a due forecast, and the key points you miss most.
- **AI help (optional):** Gemini can write a concept's reference and key points, and suggest marks for your answer.
- **Import and export:** JSON (lossless backup), CSV and Markdown outlines.

## Download

Builds for Linux (x86_64), Windows (x86_64) and macOS (Apple silicon) are on the [Releases page](https://github.com/LukasAnell/nella/releases). Unpack the archive and run `nella`.

They are early previews. Only the Linux build has been run by the author, and the Windows and macOS builds are unsigned, so SmartScreen and Gatekeeper will warn. On Linux you need the Wayland or X11, Vulkan and fontconfig libraries.

To get a launcher entry on Linux, put `nella` on your `PATH` and copy the desktop file and icon from `crates/app/assets`:

```sh
install -Dm644 crates/app/assets/nella.desktop ~/.local/share/applications/nella.desktop
install -Dm644 crates/app/assets/icon.png ~/.local/share/icons/hicolor/256x256/apps/nella.png
```

Your maps live in a SQLite file and your settings in a JSON file:

| OS      | Maps                                  | Settings                              |
| ------- | ------------------------------------- | ------------------------------------- |
| Linux   | `~/.local/share/nella/nella.db`       | `~/.config/nella/settings.json`       |
| Windows | `%APPDATA%\nella`                     | `%APPDATA%\nella`                     |
| macOS   | `~/Library/Application Support/nella` | `~/Library/Application Support/nella` |

## Build and run

Enter the Nix dev shell (`direnv allow` or `nix develop`), then:

```sh
cargo run -p nella-app
```

## Using nella

### The map

A map is a set of concepts. A link points from a prerequisite to the concept that needs it, and cycles are not allowed. A dashed **related** link joins two concepts that are easy to mix up and never locks anything.

| Action      | How                                                           |
| ----------- | ------------------------------------------------------------- |
| Add concept | Double-click empty canvas                                     |
| Rename      | Double-click a concept                                        |
| Link        | Drag from the dot beside a concept, or Alt+drag from anywhere |
| Related     | Alt+Shift+drag from anywhere on a concept                     |
| Link (menu) | Select two concepts, then **Link** in the header              |
| Color       | Select concepts, then **Color** in the header                 |
| Select      | Click; Ctrl+click or Ctrl+drag for several (Cmd on a Mac)     |
| Move        | Drag a concept or the selection                               |
| Pan / zoom  | Drag empty canvas / mouse wheel                               |
| Fit view    | **Fit** in the header (the whole map, up to 100 %)            |
| Delete      | Delete or Backspace, or right-click                           |
| Undo / redo | Ctrl+Z / Ctrl+Shift+Z or Ctrl+Y                               |
| Select all  | Ctrl+A                                                        |

Shortcuts work when the canvas has focus.
**Auto-layout** and **Export** are in the header; **New map**, **Import…** and **Settings…** are in the sidebar.
**Auto-layout** opens a menu of arrangements: top to bottom, bottom to top, left to right, tree, outline, radial (compact, in wide ovals, or spread out in circles with one ring per layer), columns by color label, by state (open, locked, at risk) or by due status (due, new, waiting; one entry for each), connected groups (each group of linked concepts, by prerequisite or related links, laid out on its own and packed in rows, the biggest first), a spiral and a compact grid.
Most put prerequisites first (an outline only puts a concept after the one it hangs under), and one Undo puts the concepts back.
With two or more concepts selected, the button reads **Auto-layout selection** and arranges only those, considering only the links between them; they keep the top-left corner of the box they were in, and the view stays where it is (they may land on other concepts if the new arrangement is bigger).
When you zoom out below 40 %, concept titles are hidden so a big map stays smooth.

### Concepts

Select a concept to open its panel. Write a **reference** (a short explanation) and its **key points** (the checklist a review is graded against). Changes save as you type.

The reference is shown as Markdown with LaTeX math: `$x^2$` inline and `$$…$$` on its own lines. Write `\$` for a literal dollar sign. **Lock reference** protects a finished reference from edits and from Generate.

### Generate and Grade with AI

Both use Google's Gemini and need your own API key and model name, entered under **Settings…** (or set `GEMINI_API_KEY` and `NELLA_GEMINI_MODEL`). The key is stored in plain text in `settings.json`, readable only by your user account.

- **Generate** writes a reference and key points. It sends the concept's title, the map's name and its prerequisites' titles.
- **Grade with AI** (during a review) suggests marks for your answer. It sends your answer, the reference, the key points, the concept's title and the map's name. Its marks are tagged **AI** until you change them, and can be wrong.

Nothing is sent unless you press the button. On Google's free tier, Google may use what you send.

### Reviews

Press **Review** in a concept's panel, or **Due (n)** in the header to see what is due.

1. **Explain** the concept from memory in the answer box.
2. **Reveal** the reference and key points, and mark each: ✓ covered it, ~ partly, ✗ missed it, ⚠ said something wrong.
3. **Rate** it Again, Hard, Good or Easy. nella suggests a rating from your marks, and you can change it.

nella schedules the next review with FSRS and shows when each concept is due. **History** lists a concept's past reviews. The title of a reviewed concept fades on the map as your chance of recalling it falls.

**Study (n)** in the header goes through everything that is due in a row, so you don't reopen the list after every review.
`n` is how many items a session would take now.
The order is: concepts that are due (most overdue first), prerequisites pulled in by a failed review, due follow-up cards, then a few concepts you have never reviewed (10 by default; see Settings).
Locked concepts are left out. After each saved review or answer the next one opens, and the queue is worked out again, so a failed review can pull a prerequisite in at once.
**Skip** leaves the item on screen out of this session (it stays due), and **Stop session** ends it.
Either way, what you already saved is kept.
When the queue is empty or you stop, a dialog shows how many reviews you did, how they were rated, how many follow-up cards you answered, and how long it took.

**Stats** in the header shows numbers for the open map: how many concepts are new, due, locked or at risk, your ratings and time spent, your streak, a calendar of reviews per day, and how many concepts come due over the next 14 days.
It also lists the key points you miss most often, the concepts you mix up most often, and how often you rate a review differently from what your marks suggest.
Reviews imported from Anki are left out of the key-point and rating lists, because their marks are made up from the rating.

### The skill tree

A concept is **locked** until its prerequisites have been passed (their newest review was not Again). Locking is a warning, never a barrier: **Review anyway** goes on. A passed concept whose prerequisite is no longer passed is marked **At risk**.

A review with a ✗ or ⚠ pulls in the prerequisite you are least likely to recall. A ⚠ mark also makes a **follow-up card**, where you note what was wrong, and optionally which concept you mixed it up with. Due cards appear in **Due (n)**, and two ✓ answers a day apart clear one.

### Settings

- **Links:** straight, curved or boxy, and which sides of a concept they use.
- **Theme:** Follow the system, Light, Dark, Night Market or Tsukimi.
- **Retention:** how likely you want to be to remember a concept when it comes due (70 to 97 percent, default 90).
- **Review timer:** an optional countdown above the answer box.
- **New concepts per study session:** how many concepts you have never reviewed a study session takes (0 to 200, default 10; 0 means none).
- **Allow pasting into review answers:** off by default, so answers come from memory.
- **Performance overlay:** off by default. A box in the top right corner of the map with the frame time, how many concepts and links are drawn out of the total, the zoom, and the database file with its schema step. It updates only while the map is redrawing (panning, zooming, dragging).

## Import and export

| Format           | Import | Export | Notes                                  |
| ---------------- | ------ | ------ | -------------------------------------- |
| JSON             | yes    | yes    | Lossless, with reviews; use for backup |
| CSV              | yes    | yes    | `title,requires,notes`                 |
| Markdown outline | yes    | no     | Nested items are prerequisites         |

Each import becomes a new map. A JSON file whose map is already in nella is imported as a copy without its history. CSV and Markdown carry no reviews.

CSV has one row per concept, and `requires` lists prerequisite titles separated by `;`. Titles must be unique.

**Reviews as CSV** (in the Export menu) writes `<map>-reviews.csv` for a spreadsheet or pandas: one row per review, oldest first, with the concept, the start and finish time (UTC), the seconds between them, the rating, the rating the marks suggested, and how many key points were marked covered, partial, missed and wrong. It can't be imported. Reviews imported from Anki have marks made up from the rating: the `replayed` column is `true` for them (and for reviews where nothing was typed), so filter on it before looking at marks.

```csv
title,requires,notes
Matrices,,
Determinants,Matrices,
Eigenvalues,Determinants,
```

In a Markdown outline each list item is a concept, and items nested under it are its prerequisites.

```markdown
- Eigenvalues
    - Determinants
        - Matrices
```

## License

[AGPL-3.0-or-later](LICENSE)
