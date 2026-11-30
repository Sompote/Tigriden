# Tigriden — A Fast, Tiny End-to-End Research Workbench

![Version](https://img.shields.io/badge/version-0.2.3-e8912d) ![License](https://img.shields.io/badge/license-MIT-blue) ![Platform](https://img.shields.io/badge/platform-macOS%20%7C%20Windows-lightgrey)

**From the coding agent that runs your experiments to the scientific paper you submit — one window for the whole thing.** An agentic coding workbench (per-folder terminals, a live file panel, change tracking with one-click rollback, a lightweight editor) with a document viewer bolted to the same window: your `.tex` shown as the page it compiles to, your PDFs as real pages, and the figures and data your code just produced next to both.

Run `claude`, `codex`, `gemini` — any terminal agent — each in its own folder, side by side, and watch what they do: the file panel updates as they write, the Changes panel lists every file they touched and reverts any of it, and the viewer renders whatever they produced — code, a chart, a CSV, a manuscript.

Written in pure Rust. No Electron, no TeX installation, and no webview under the UI — the panes rasterize themselves. The only web engine is the system WebKit view the HTML *Rendered* mode parks over the viewer, and nothing else uses it. **~10 MB binary, ~40 MB RAM**, and a paper opens the moment you click it.

![Tigriden with paperIEE.tex typeset in the viewer — a two-column journal page with figures and captions — the manuscript folder in the file panel on the left, and Claude Code running in the terminal below](assets/screenshot.png)

*Above: the whole loop in one window — the manuscript folder in the panel on the left, `paperIEE.tex` set on the two-column page its `\documentclass` produces (page 12, figures, captions and justified columns, straight from the source with no LaTeX run), and the agent that wrote it running underneath, one preset click away.*

## The research loop, end to end

One folder, one window, the whole cycle — the agent never leaves the terminal, and you never leave the app to look at what came out:

| Stage | What you do | What Tigriden gives you |
|-------|-------------|-------------------------|
| **1. Code** | `claude` / `codex` / `gemini` in the project folder writes and runs the experiment | A real terminal per folder, extra tabs for `pytest`, `git` or a second agent, and a file panel that updates as files appear |
| **2. Check** | Read what the run produced before trusting it | `results.csv` as an aligned table, `loss.png` or a vector PDF plot as an image, the agent's Markdown notes typeset on a page |
| **3. Keep or undo** | Decide what survives the run | The Changes panel lists every file touched, diffs each one, and reverts a file — or the whole run — with git or with invisible snapshots when there is no repo |
| **4. Write** | Ask the agent to draft or revise the manuscript in the same folder | `paper.tex` opens **typeset** on the page your `\documentclass` produces: two-column IEEE, single-column arXiv, equations, tables, figures — no compile |
| **5. Iterate** | Reread, re-prompt, discard what missed | The typeset page re-renders the instant the agent saves; rollback is one right-click |
| **6. Submit** | Build the real artifact | `latexmk` in a second terminal tab, then open the produced `paper.pdf` in the same viewer — pages, text selection, side-by-side with the source |

Nothing in steps 2–5 costs a LaTeX run or a second application.

## Why

**Agentic coding** means running several agents in several folders and checking in on them. A full IDE is overkill for that; a bare terminal multiplexer gives you no file browser, no diff, no editor. Tigriden is the minimal middle: **one session per folder — agent, files, editor and change tracking together.**

**Writing with an agent** has the same shape, plus a document. Today that means three apps — a terminal for the agent, Overleaf or a PDF viewer to see what the text actually looks like, and Finder to move figures around — and every look at the page costs a full LaTeX compile. Tigriden puts the typeset page in the same window: the paper size, margins and column grid your `\documentclass` asks for, rendered by a built-in typesetter, so it appears instantly and works on a machine with no TeX distribution. Compile when you are ready to submit, not to read a paragraph.

## For agentic coding

- **One-click agents** — preset buttons type the agent command into the terminal for you (`claude`, `codex`, `gemini`, `opencode`, or your own, fully configurable).
- **A real terminal** — VTE-compliant ([alacritty_terminal](https://crates.io/crates/alacritty_terminal) + a real PTY), so `vim`, `top` and the Claude Code TUI just work: bracketed paste, truecolor, mouse selection, right-click Copy / Paste / Select All, and a wheel that scrolls inside full-screen apps as well as through history (Shift+PgUp/PgDn/Home/End/↑/↓ page the scrollback). Drop a file from Finder on the terminal and its shell-quoted path is typed in, ready to attach to a prompt. **Marks stay on the letters they belong to** *(0.1.9)* — a cell's zero-width vowels, tones and accents are drawn as the one stack they are, so `สวัสดีครับ` keeps its Thai vowels and tone marks instead of thinning to bare consonants. **Ctrl and ⌘ work on a non-Latin layout** *(0.2.0)* — on a Thai keyboard Ctrl+O typed Ctrl+ญ, which matches no shortcut and encodes no control byte, so `^O` never reached `nano` and the app's own ⌘ keys went dead. A combo is now resolved through the key's position on a Latin layout, the way macOS resolves its own shortcuts; plain typing, Dvorak, AZERTY, arrows and F-keys are untouched. **Typing keeps up with a streaming agent** *(0.2.1)* — a program writes its output in as many chunks as it likes, and the reader armed a repaint as soon as the last one had been drawn. Each repaint redraws the whole pane, so a fast writer outran the frame budget and left the main thread no room for keys: the terminal stopped echoing what was typed. Paints are now capped to one per frame interval, 60 per second by default and 15 or 30 in Settings.
- **Multiple terminals per folder** — `+` spawns extra shells in the same workspace, so an agent can run while you use a second tab for git, tests, or another agent.
- **Every file the agent touched, and an undo** *(0.1.1)* — **File ▸ Show Changes Panel** lists modified/added/deleted files within ~1 s of a write, with a syntax-highlighted diff per file. **Discard Changes…** reverts one file, **↺** reverts the whole run, both behind a confirmation. Git folders compare against the last commit; folders without git get invisible shadow snapshots, so a scratch project or a manuscript folder is just as safe. **Snapshots skip bulk data** *(0.2.0)* — a directory over 200 MB or a single file over 5 MB stays out, both sizes settable in Settings, so a training set or a PDF corpus does not end up copied into the snapshot store.
- **Several projects at once** — one session per folder with its own shell, tree and open file; switching is instant. **File ▸ New Window** runs independent windows in parallel, and named `[[teams]]` give each window its own agent buttons. **Windows no longer stall each other** *(0.2.0)* — they share one event loop, so closing a terminal, opening a PDF, scanning fonts or watching a folder with git now happens off it. **Lean mode** *(0.2.1)* is one switch for the case where several of those windows stream at once: it sets 15 fps, 2k scrollback, no Changes panel and no file watching. The frame cap alone accounts for most of that: in a single 12 s run of streaming output it measured 1.83 s of CPU against 3.48 s at 60 fps. Each of the four stays adjustable on its own.
- **A file panel that manages files** *(0.1.6)* — gitignore-aware and live as the agent works. Drag files in from Finder, Cut/Copy/Paste through the system pasteboard in both directions, Delete to the Trash behind a confirmation, rename/duplicate/reveal from the keyboard or the context menu. **The watch is optional** *(0.2.1)* — turn it off and a build or a training run churning thousands of files through the folder costs nothing. Nothing then refreshes by itself: the tree and the Changes panel update when you next act on them, and an open document stops re-rendering when the agent saves it.
- **Built-in editor** — syntax highlighting for 40+ languages ([cosmic-text](https://crates.io/crates/cosmic-text) + syntect), Cmd+S to save. When the agent rewrites the file you have open, it reloads automatically (or asks, if you have unsaved edits).
- **Settings, themes, persistence** *(0.1.2)* — **File ▸ Settings… (⌘,)**: six themes, accent color, **a font and a text size for the editor and for the terminal, each picked on its own** *(0.1.8)*, scrollback, **the terminal's refresh rate, file watching and the Lean switch** *(0.2.1)*, **the snapshot size limits** *(0.2.0)*, applied live to every window. The pickers list the monospaced families your machine really has, and a configured family it does not have is swapped for one it does — never for the platform's proportional interface font. A native menu bar (Add Folder ⌘O, New Terminal ⌘T, Open Recent, New Window ▸ team, Save ⌘S, Close ⌘W) routes to whichever pane has focus, and folders, layout and the recent list come back on relaunch.
- **Small on purpose** — no Electron, no webview under the UI, no C regex libraries; a Slint shell with both panes rasterized straight to pixel buffers, which is where the ~10 MB binary and the instant startup come from.

## For writing and revising

- **LaTeX on the page, not in a text dump** *(0.1.7)* — the viewer reads `\documentclass` (and `geometry`) and sets the file on that page: letter or A4, the class's margins, **two columns for the journal classes** (IEEEtran, ACM/SIG, RevTeX, `[twocolumn]`). It is **paginated** — numbered sheets, paragraphs continuing into the next column, headings kept with their text, `figure*`/`table*` spanning both columns at a page top, and a float that will not fit moving to the top of the next column while the text flows past it.
- **The parts a paper is made of** — `\maketitle` front matter (spanning title block, `\thanks` as the affiliation footnote, raised `\textsuperscript` markers, Abstract and Index Terms), the class's own section numbering (1.1 or I, A, 1), `\cite` printed as **the number its `\bibitem` will carry**, captions labelled "Figure 1:" or "Fig. 1." as the class does, cross-references resolved to numbers even when they point forward.
- **Real math, with TeX's metrics** *(0.1.8)* — display equations get box layout: stacked fractions, radicals with an overline, `\sum`/`\int` carrying their limits, matrices and `cases`, every row of an `align` numbered on its own. `\left(…\right)` fences are sized to the ink they enclose, by TeX's delimiter factor, so nesting them keeps one paren size instead of growing a size a level; scripts, roots and accents measure against ink the same way, and atom spacing sets operators, relations and punctuation apart as TeX does. Inline math is set inline, with true raised and lowered scripts (V_S, x², R^{d_model}) instead of spelled-out `_S`.
- **Figures and tables of real manuscripts** — `\graphicspath` searched, vector **PDF** plots rasterized, pictures scaled by the `minipage` they sit in; `tabular`/`tabularx`/`longtable` set booktabs style. Preamble noise, package options and unknown commands never leak onto the page.
- **PDFs as actual pages** — the compiled paper, a reference you are citing, a datasheet. **Select and copy text straight off the page**, with two-column papers copying one column at a time instead of zig-zagging across the gutter.
- **Markdown on the same white page**, with the same typeset math — for notes, READMEs and agent-written summaries.
- **HTML two ways** *(0.2.0)* — **Rendered** is a real WebKit view over the pane (macOS; elsewhere the file opens in Reader), so a site looks and behaves as it does in Safari: stylesheets apply, scripts run, the page you are building is the page you see. **Reader** sets the same file as a typeset document on the white sheet — headings, lists, tables, `<pre>` blocks and local `<img>` figures, entities decoded, script and style left out — which is what an agent's HTML report wants. The header chip cycles Rendered / Reader / Source.
- **Everything else in the folder** — images (png/jpg/gif/webp/bmp/tiff) and CSV/TSV as an aligned table, so a plot or a results file the agent just wrote is one click away.
- **Fast, because nothing compiles** — no `pdflatex` run to see a change; PDF pages rasterize and images decode on background threads with the next page prefetched, so scrolling and zooming never stall. Cmd+= / Cmd+- / Cmd+0 zoom, and the LaTeX page re-typesets at the new size.

<details>
<summary><b>Everything the LaTeX view understands</b> (the long list)</summary>

Paper and margins from `\documentclass` options and `geometry`; one or two columns; pagination with page numbers, column breaks inside paragraphs, keep-with-next headings, `[H]`-pinned versus floating figures and tables. `\maketitle` title blocks, `\thanks` footnotes, `\textsuperscript`, `abstract` and `IEEEkeywords` labels (bold run-in for journals, centered over an inset block for articles). Section numbering per class, `\setcounter{secnumdepth}`, `\parindent`/`\parskip` paragraph shape, `center`/`flushleft`/`\centering`, `\LARGE` down to `\scriptsize` — each scoped to its group. `equation`/`align`/`gather`, `\[…\]`, `$$…$$` and starred forms, each `align` row numbered on its own; a display too wide for its column is set a size smaller. Variables italic, operators and `min`/`tanh`/`log` upright, `\mathbb`/`\mathcal` letters, fences and radicals sized to the ink they enclose. `\ref`/`\eqref`/`\autoref`/`\Cref` resolved by a two-pass parse; `\cite` numbered from `\bibitem`; `\captionsetup{labelformat=empty}` respected. `\includegraphics` with `\graphicspath`, `width=…\linewidth` and `minipage` scaling, including vector PDF figures. `tabular`, `tabularx`, `longtable` and `array` in booktabs style; itemize/enumerate/description; verbatim/lstlisting/minted on a code panel; `quote` and article abstracts inset from both margins; `\href`/`\url` as links. Unknown commands, package options (`[leftmargin=…]`, `[htbp]`, natbib's `[][]`) and the whole preamble stay off the page.

</details>

## Quick install

No Rust needed: download a prebuilt build from the [releases page](https://github.com/Sompote/Tigriden/releases).

### Windows

1. Download **`tigriden-0.2.3-windows-x86_64.zip`** from the [0.2.3 release](https://github.com/Sompote/Tigriden/releases/tag/v0.2.3) (64-bit Windows 10 or 11).
2. Unzip it anywhere, e.g. `C:\Tools\Tigriden\`. There is no installer: the zip holds a single `tigriden.exe`.
3. Run `tigriden.exe`. The binary isn't code-signed, so the first launch may show **"Windows protected your PC"**. Click **More info → Run anyway**.
4. **File ▸ Add Folder** opens a project. Its terminal starts in that folder.

What to expect on Windows:

- **The shell is `cmd.exe`**, or whatever `%COMSPEC%` names. Agent CLIs such as `claude`, `codex` or `gemini` must be on the `PATH` that cmd.exe sees. To use PowerShell, type `powershell` (or `pwsh`) in the terminal, or add it to a preset.
- **Shortcuts use Ctrl** where macOS uses ⌘: Ctrl+O Add Folder, Ctrl+T New Terminal, Ctrl+S Save, Ctrl+W Close Terminal, Ctrl+Shift+W Close Folder. They apply when the file panel or the editor has focus.
- **In the terminal, Ctrl keys belong to the program**, as in Windows Terminal:

  | Key | With the terminal focused |
  |-----|---------------------------|
  | Ctrl+C | Copies the selection if there is one; otherwise interrupts the running program (Claude Code included) |
  | Ctrl+V | Pastes |
  | Ctrl+W, O, T, S, A, X | Go to the shell or agent: Ctrl+W deletes a word, Ctrl+A goes to the line start, and so on |

  To run one of those menu commands while the terminal has focus, pick it from the menu, or click the file panel first.
- **Settings and state** live in `%APPDATA%\tigriden\` (`config.toml` and `state.toml`). Clicking the config path at the bottom of **File ▸ Settings** shows the file in Explorer.
- **The file panel uses Explorer and the Recycle Bin.** Reveal and Open go through Explorer, Delete sends files to the Recycle Bin, and a file dropped on the terminal is typed in double quotes.
- **A mapped network drive works** (`Z:\project`). A folder opened only by its `\\server\share` path does not, because cmd.exe refuses a UNC working directory and starts in `C:\Windows`. Map the share to a drive letter first.
- **HTML opens in Reader**, because *Rendered* HTML needs macOS WKWebView.

**Tested on Windows 10** (0.2.3), by driving the real app on a Windows machine:

- **Terminal:** starts in the opened folder, including one with a space in its name; runs commands; shows Thai; opens and switches tabs; scrolls back through history; right-click Copy and Select All.
- **Viewer:** LaTeX typeset on its class's page (title, abstract, numbered equations, citations), Markdown with math, PDF pages, images, CSV tables, and HTML in Reader.
- **Editor:** opens code with syntax highlighting.
- **File panel:** updates live as files change, and creates files and folders.
- **Changes panel:** tracks a git folder and a folder without git.
- **Dropping a file on the terminal:** types its path in double quotes.

0.2.3 fixed what that pass found: the sidebar icons were drawn as empty boxes, and Ctrl+C could not stop a program. Earlier fixes apply on Windows too:
- A configured font Windows lacks (Menlo, say) falls back to a monospaced family such as Cascadia Mono, not Segoe UI (0.1.8).
- Thai uses Leelawadee UI, which stacks vowels and tone marks correctly (0.1.9).
- Ctrl combos on a non-Latin keyboard layout resolve by key position (0.2.0).

Terminal teardown uses `Child::kill` rather than Unix process-group signals.

### macOS

0.2.2 and 0.2.3 shipped for Windows only, so the latest macOS build is [0.2.1](https://github.com/Sompote/Tigriden/releases/tag/v0.2.1):

1. Download **`Tigriden-0.2.1-macos-universal.app.zip`** (one download for both Apple Silicon and Intel).
2. Unzip and drag **Tigriden.app** into **/Applications**.
3. First launch only: the app isn't notarized, so **right-click → Open → Open**, or run:

   ```sh
   xattr -d com.apple.quarantine /Applications/Tigriden.app
   ```

Prefer a bare binary? The 0.2.1 release also ships `tigriden-0.2.1-macos-arm64.tar.gz` (Apple Silicon) and `tigriden-0.2.1-macos-x86_64.tar.gz` (Intel). Untar either one and run `./tigriden`. To get the 0.2.2 and 0.2.3 changes on a Mac, build from source.

<details>
<summary><b>Build from source</b> (stable Rust required)</summary>

```sh
git clone https://github.com/Sompote/Tigriden.git
cd Tigriden
cargo build --release
./target/release/tigriden        # or ./bundle/make-app.sh for dist/Tigriden.app
```

On Windows, run `target\release\tigriden.exe`. The build needs the MSVC toolchain (Visual Studio Build Tools with "Desktop development with C++"). A release build uses full LTO, so it takes several minutes, longer the first time while dependencies compile.

macOS and Windows are both built and tested. Linux is untested, but the stack is cross-platform.
</details>

## Usage

### Supervise a coding agent

1. Click **+ Add folder** and pick a project directory — a login shell opens there.
2. Click a preset button (e.g. **claude**) to launch the agent, or type any command.
3. Watch the file panel update as the agent works; click any file to read or edit it.
4. Click **+** in the terminal tab strip for more shells in the same folder (each tab is its own shell; ✕ on hover closes one).
5. Add more folders to run more agents in parallel; switch by clicking a session in the sidebar. The ✕ on a session header removes the folder (its shells stop; the folder stays in Recent).
6. Click **⟳** (bottom of the sidebar) to reopen any previously added folder without the file dialog.

### Revise a paper with an agent

1. **+ Add folder** → pick the manuscript folder (the one with `paper.tex` and `figures/`). A login shell opens there.
2. **File ▸ Show Changes Panel**, so every file the agent touches is listed and revertible before it types a word.
3. Click **claude** (or type any agent command) and ask for what you want: *"tighten Section 3 to 400 words"*, *"make the notation consistent with Table 2"*, *"add a limitations paragraph"*.
4. Click `paper.tex` in the panel — it opens **typeset**, on the page your class produces, so you can read the revision as a reader will see it. No compile, no `latexmk` watch.
5. Not convinced? Right-click the file in **Changes ▸ Discard Changes…** to put it back, or **↺** to revert the whole run, then ask again.
6. Ready to submit? Run `latexmk` (or your build) in a second terminal tab with **+**, and open the resulting `paper.pdf` in the same viewer to check the real thing.

Everything else works the same way: drop new figures in from Finder, click a `.csv` the agent generated to read it as a table, open a reference PDF and copy a quotation straight off the page.

### Track & roll back what the agent changes

1. **File ▸ Show Changes Panel** — a **Changes (N)** section appears under each folder in the sidebar (off by default; it always starts off on launch).
2. Tracking mode is chosen automatically per folder:
   - **Git folders** compare against the last commit — commit in the terminal to accept work and reset the list to zero.
   - **Folders without git** get an invisible **shadow snapshot** taken the moment you enable the panel (stored under `~/Library/Application Support/tigriden/snapshots/`; no `.git` appears in your project). Re-enabling the panel re-snapshots "now".
3. As the agent works, changed files appear within ~1 s as `M` (modified) / `A` (added) / `D` (deleted) rows — the count is files, not edits.
4. **Click a row** to see the accumulated diff against the baseline; the **File** chip jumps to the editable file.
5. Don't like a change? **Right-click the row ▸ Discard Changes…** restores that file to the baseline (new files are deleted, deleted files come back). The **↺** button on the Changes header — or right-click ▸ **Discard All Changes…** — reverts the whole run. Both ask for confirmation first.

Detection is watcher-driven (no polling): bursts of writes are coalesced for 250 ms, `git status` runs on a background thread, and nothing at all runs while the panel is off or the agent is idle.

### Keys

| Context  | Keys |
|----------|------|
| Terminal | everything a terminal expects: Ctrl+C/Z/D/R…, arrows, F1–F12, TUIs; drag to select (double-click = word), Cmd+C copies, Cmd+V pastes (bracketed), **right-click for Copy / Paste / Select All**; wheel scrolls history — and scrolls **inside full-screen apps** (Claude Code, vim, less) too — Shift+PgUp/PgDn pages it, Shift+Home/End jump to the ends, Shift+↑/↓ go line by line |
| File panel | ↑/↓ walk the rows, ←/→ collapse / expand (or step to the parent), Return opens, F2 or ⌘R renames, ⌘D duplicates, ⌘X / ⌘C / ⌘V cut, copy and paste files through the system pasteboard, Delete or ⌘⌫ moves to the Trash (after a confirmation); right-click for the full menu |
| Editor   | typing, arrows / Home / End / PgUp / PgDn (+Shift selects, +Alt jumps words), Cmd+A / C / X / V, Cmd+S saves, right-click for Copy / Paste / Select All |
| Viewer   | wheel scrolls, right-edge scrollbar drags or click-jumps, PgUp/PgDn page, Home/End jump to the ends, ↑/↓ step; drag to select text — including on PDF pages (double-click = word), Cmd+A selects all, Cmd+C / Cmd+X copy, Esc clears, right-click for the menu; Cmd+C with nothing selected copies a whole PDF; on images, PDFs and the LaTeX page: Cmd+= / Cmd+- zoom, Cmd+0 resets, Ctrl/Cmd+wheel zooms, and a zoomed view pans horizontally |

## Configuration

Most of it is editable in **File ▸ Settings… (⌘,)**, where the editor and the
terminal take their own font and their own size; the file is
`~/Library/Application Support/tigriden/config.toml`, created on first run:

```toml
# Theme: classic-|minimal-|vivid- × -dark|-light ("dark"/"light" still work).
theme = "classic-dark"
accent = ""                 # "" = theme accent, or "#rrggbb"
font_family = "Menlo"       # editor, viewer + code blocks
term_font_family = "Menlo"  # terminal, on its own ("" = follow font_family)
font_size = 13.0            # editor + viewer (8-28)
term_font_size = 13.0       # terminal, sized on its own (8-28)
ui_font_size = 13.0         # sidebar, tabs, dialogs (10-18)
scrollback = 10000
term_fps = 60               # ceiling on terminal paints per second (10-120)
watch_files = true          # recursive watch on each open folder
show_changes = false        # start new windows with the Changes panel on

[[presets]]
label = "claude"
command = "claude"
send_enter = true

[[presets]]
label = "codex"
command = "codex"

[[presets]]
label = "gemini"
command = "gemini"

[[presets]]
label = "opencode"
command = "opencode"

# Optional: named preset groups for File ▸ New Window ▸ <team>.
[[teams]]
name = "reviewers"
[[teams.presets]]
label = "claude-review"
command = "claude /review"
send_enter = true
```

Both families are checked against the font database at startup: one this machine
does not have is replaced by the first installed fallback for the platform
(Menlo on macOS, Cascadia Mono on Windows, DejaVu Sans Mono elsewhere) and
written back, so what the file says and what you see agree. A config from before
0.1.8 has no `term_font_family` and keeps one family for both until you pick a
terminal font.

Presets and teams are file-only — the Settings dialog links to config.toml for those. Saving from Settings rewrites the whole file, so comments you add by hand are not preserved.

When a release adds an agent button, a config still holding an older build's stock list picks it up once, recorded as `presets_version`. Add or remove a single preset and the list becomes yours: later releases leave it alone.

Runtime state (restored folders, split position) lives next to it in `state.toml`; shadow snapshots for the Changes panel live in `snapshots/`.

### Snapshot size limits *(0.2.0)*

A folder without its own git repository is tracked by a hidden snapshot repo
under `~/Library/Application Support/tigriden/snapshots/`. Two limits keep that
store from growing past the projects it tracks, both in **Settings ▸ Changes
panel** and in `config.toml`:

```toml
snapshot_file_mb = 5     # a file this big or bigger is not snapshotted
snapshot_dir_mb  = 200   # a directory subtree this big is excluded whole
```

`0` on either means no limit. The directory rule is the one that matters: the
mass in a research folder is rarely one huge file, it is thousands of medium
ones. A folder of 4602 harvested PDFs averaging 1.7 MB snapshots to 100 MB at
these values, and a 7638-image training set to 39 MB, while a 415 MB book
folder keeps 128 MB and every source file in it. Excluded files are not listed
in the Changes panel and cannot be rolled back from it.

Limits apply when a baseline is taken. Turn the Changes panel off and on again
to re-take one for the folders already open.

### Lean mode *(0.2.1)*

Four settings decide what a window costs while an agent streams output into it,
and the **Lean mode** switch in Settings ▸ Terminal moves all four at once:

```toml
term_fps     = 15     # terminal paints per second (default 60, range 10-120)
scrollback   = 2000   # lines of history per terminal (default 10000)
show_changes = false  # no Changes panel, so no git work per write
watch_files  = false  # no recursive watch on open folders
```

The frame cap is a ceiling, not a target. The terminal paints when a program
writes to it, and the cap only decides how many of those writes get a paint of
their own, so it costs nothing while a program writes more slowly than the cap.
Over 12 s of streaming output, 60 fps cost 3.48 s of CPU, 30 fps cost 3.30 s and
15 fps cost 1.83 s. That is one run per setting with no repeats, so the ordering
is reliable and the individual figures are not. The lean value is 15 rather than
30 because 30 was measured to buy almost nothing. A cap only saves work once it
sits below the rate at which the program damages the grid, and that rate was near
30/s here, so the 60 fps cap never bound and the 30 fps cap barely did. Settings
offers 15, 30 and 60; `config.toml` takes anything from 10 to 120.

The switch is derived from the four values rather than stored, so it reads On only
while all four are lean and goes out as soon as one is moved back. Turning it off
restores the defaults, not whatever the values were before. Every one of the four
stays adjustable on its own, and a change to file watching applies to folders
already open without reopening them. Turning the watch off stops anything
refreshing by itself: the file tree and the Changes panel update when you next
act on them, and an open document stops re-rendering when it changes on disk.

## Architecture

Slint provides only the chrome (sidebar, layout, splitter). The two hard parts are custom-rendered pixel panes on the CPU:

| Pane | Engine | Rendering |
|------|--------|-----------|
| Terminal | headless `alacritty_terminal` grid fed by `portable-pty` | glyphs rasterized per cell via cosmic-text's swash cache |
| Editor | cosmic-text `SyntaxEditor` (syntect highlighting) | draws itself into the same pixel-buffer canvas |

The file viewer paints into the same kind of pixel buffer: Markdown/CSV/LaTeX layout via cosmic-text, PDF pages rasterized by [hayro](https://crates.io/crates/hayro), and images decoded/resampled by the [image](https://crates.io/crates/image) crate — both on per-document worker threads, so the UI thread never waits on them. LaTeX runs through a built-in parser in `src/tex.rs`, which turns math into a tree that `src/mathlayout.rs` measures and positions as boxes — no TeX install needed. The page itself is a second pass: `src/tex.rs` reads the class options into a page geometry (paper, margins, columns), and the viewer packs the blocks into that grid column by column and sheet by sheet, splitting a paragraph at a line boundary when it runs off the bottom and holding full-width floats over to the top of the next page. Because the type size is derived from the page width, resizing the pane re-typesets the document rather than reflowing it, while a zoom step magnifies the page already typeset: every derived length comes off the page scale unrounded, so the proportions, line breaks and pagination hold at any zoom. Markdown shares both: it renders on the same white sheet and sends its `$…$` bodies through that same parser and box layout, so a formula looks the same whichever file it came from. Only the pages in (or next to) the viewport are kept in memory, requests coalesce so a zoom gesture renders just the final size, and a nearest-neighbor preview covers the gap until each full-quality bitmap arrives.

Because the panes paint themselves, a theme is one definition in `src/theme.rs` feeding three consumers: the Slint `Theme` global (chrome), the ANSI 0-15 palette (terminal, shared with the PTY threads for OSC color queries), and a syntect theme name (editor).

Only the PTY reader threads and the viewer's rasterizer/decoder workers run in the background; rendering and editing happen on the UI thread with coalesced, throttled repaints. Two things keep that affordable while a terminal streams. Terminal paints are capped to one per frame interval, so a program that writes in a hundred chunks pays for one frame rather than a hundred, and a pane that is not on screen is not painted at all. And each pane reuses its own frames: `SharedPixelBuffer::new` writes every pixel, and the `fill` that follows overwrites all of it, so a fresh buffer per paint costs a full pane of stores for nothing. `src/paint.rs` keeps the last two handles a pane handed out, which leaves the older frame unshared and free to draw into again; without it, `make_mut_slice` copies the whole pane on every paint. The terminal, the editor and the viewer all draw through it.

`src/mac.rs` holds the AppKit calls neither Slint nor winit exposes: the pasteboard's *file list* (so the panel's ⌘C/⌘V interoperate with Finder) and the pointer location during an external drag, since winit's drop events carry a path but no coordinates.

`vendor/cosmic-text/` is a verbatim copy of cosmic-text 0.19 with one change: its syntect dependency uses the pure-Rust `fancy-regex` engine instead of the oniguruma C library (smaller binary, no C build dependency).

### Debug builds

`cargo build --features framedump`, then run with `TIGRIDEN_DUMP=/tmp/frames` to dump both panes as PNGs. `TIGRIDEN_CONFIG_DIR=dir` points the run at its own config, state and snapshot folder, so a scripted run never touches your real settings. `TIGRIDEN_TEST_INPUT='claude\r'`, `TIGRIDEN_TEST_OPEN=path`, `TIGRIDEN_TEST_SETTINGS='style=vivid,font-size-step=2'`, `TIGRIDEN_TEST_CHANGES=1` (reports the Changes panel's tracking mode and contents around a write), `TIGRIDEN_TEST_CTXMENU=1` (runs the right-click menu's Copy and Select All against the terminal and reports what reached the clipboard), `TIGRIDEN_TEST_SCROLLBACK=up|down` (wheels the terminal and reports the mode, history size and resulting screen — the way to tell scrollback from alternate-screen scrolling) and `TIGRIDEN_TEST_WHEEL_UI=1` (dispatches a real scroll event through Slint's hit-testing, to prove wheel input still reaches the terminal) script the first session for headless testing. For the typeset LaTeX page there is a faster loop that needs no window: `TEX_DUMP=paper.tex TEX_DUMP_OUT=/tmp/tex TEX_DUMP_PAGES=3 TEX_DUMP_FROM=0 cargo test tex_sheet_dump -- --nocapture` writes one PNG per page.

## Changelog

- **0.2.3** — **Windows: icons that draw, and Ctrl+C that stops a program.**

  **Ctrl+C reaches the terminal.** Off macOS the menu shortcuts are Ctrl+letter, and Windows' native menu takes Ctrl+C, W, O, T, S, A and X before the terminal sees them. Ctrl+C ran Copy and could not interrupt a program, Claude Code included, and Ctrl+W closed the terminal tab instead of deleting a word. While the terminal has focus, those keys now go to the program. Ctrl+C copies when text is selected and interrupts otherwise, as in Windows Terminal, and Ctrl+V still pastes. Clicking the menu item still runs the command.

  **Icons instead of empty boxes.** Windows' interface font has no ▸ ▾ ✕ ↺ ⟳ glyphs, so the folder arrows, close buttons, the discard-all arrow, the Recent button and the settings dropdown arrow showed as empty boxes. They are now drawn as vector shapes, the same on every platform.

- **0.2.2** — **Windows works where it looked broken, and a big write no longer freezes the window.**

  **The terminal starts in the folder you opened.** On Windows `canonicalize` returns a verbatim path (`\\?\C:\work\proj`), and cmd.exe does not accept that as a working directory, so every terminal started in `C:\Windows`. The session root now drops the prefix. A folder on a mapped network drive (`Z:\proj`) keeps its drive letter instead of becoming the `\\server\share` path cmd.exe also refuses.

  **The file panel's Windows actions do something.** Reveal and Open called the macOS `open` command and now go through Explorer. Delete moved files into a plain `~\.Trash` folder and now sends them to the Recycle Bin. A file dropped on the terminal was typed in POSIX single quotes, which cmd.exe does not understand, and is now double-quoted. A new name containing `\` is refused, as `/` already was.

  **A dataset write no longer freezes every window.** Each of the hundreds of thousands of watcher events such a write raises queued its own event-loop closure. The watcher now gathers paths into a set on its own thread with one delivery queued at a time, and past 4096 paths the batch becomes a full rescan.

  **Fewer leftovers over a long run.** Helper processes and shells that exit on their own are reaped on a thread instead of staying zombies until Tigriden quits, and the allocator is asked once a minute to return freed pages to the system.

  **Closing a terminal is its own button.** The close button used to appear inside a tab chip on hover, right beside the label, so a click meant to switch terminals often closed one. Tabs now only switch, and a separate button after `+` closes the active terminal when the session has more than one.

- **0.2.1** — **What a window costs while an agent streams into it.**

  **The terminal stopped echoing what was typed.** A program writes its output in as many chunks as it cares to write, and the PTY reader arms a repaint as soon as the last one has been drawn. Every repaint redraws the whole pane, and the paint used to run the moment it was queued, so a program writing in a hundred chunks bought close to a hundred full-pane frames. That outran the frame budget and left the main thread no room to handle key events. Paints are now capped to one per frame interval. The pending flag stays set while the wait runs, so the reader queues nothing further, and the timer paints whatever the terminal holds when it fires. The flag is cleared before the paint rather than after, so output arriving during a paint arms the next frame instead of being dropped. A terminal that is not the visible one drops its pending frame as soon as the flag is read, rather than waiting out a frame interval to find it has nothing to draw.

  **A paint no longer allocates a pane.** `SharedPixelBuffer::new` writes every pixel one at a time, and the `Canvas::fill` that opens each paint overwrites all of it, so a fresh buffer per frame cost a full pane of stores for nothing. Reusing the newest frame does not work either, because the pane still holds it and `make_mut_slice` then copies the whole pane to make it unique. `src/paint.rs` now keeps the last two handles a pane handed out, which leaves the frame from two paints ago unshared and free to draw into again. The terminal renderer, the editor and the viewer all take their frames from it.

  **Four settings, one switch.** The frame cap is a setting, because the right value depends on how many windows are streaming at once. Settings ▸ Terminal offers 15, 30 and 60 fps, and `config.toml` takes 10 to 120 as `term_fps`. Over 12 s of streaming output, 60 fps cost 3.48 s of CPU, 30 fps cost 3.30 s and 15 fps cost 1.83 s, one run per setting with no repeats, so the ordering is reliable and the individual figures are not. Dropping to 30 buys almost nothing, because a cap only saves work once it sits below the rate at which the program damages the grid. That rate was near 30/s here, so the 60 fps cap never bound and the 30 fps cap barely did. **Watch files** is the second new setting. Off stops the recursive watch on open folders, so a build or a training run that churns thousands of files no longer wakes the window. Nothing then refreshes by itself: the file tree and the Changes panel update when you next act on them, and an open document stops re-rendering when it changes on disk. The setting applies to folders already open, without reopening them. **Lean mode** sets the frame cap to 15, the scrollback to 2000, the Changes panel off and file watching off, for the case of several windows running agents side by side. It is derived from those four values rather than stored, so it cannot disagree with them: it reads On only while all four are lean, and goes out as soon as one is moved back on its own. Turning it off restores the defaults rather than the values it replaced.

- **0.2.0** — **HTML in the viewer, a window that stays responsive, and a snapshot store that stays small.**

  **A snapshot no longer copies the data it sits next to.** The store had reached 17 GB across 40 folders. Two folders held 13 of it. Nothing capped, packed or deleted anything, ever.

  A per-file cap does not fix that on its own. The mass is never in the giants. One folder carried 4602 harvested PDFs averaging 1.7 MB, a literature corpus. Another held 7638 JPGs averaging 0.65 MB, a training set. Both sit under any per-file cap worth setting. A 5 MB cap caught 3.0 GB of the first folder and 1.6 GB of the second, and left the rest.

  What marks those files is the directory they sit in. A manuscript folder does not hold 4600 PDFs. A subtree of 200 MB or more is now excluded whole, at the shallowest point over the line, and a single file of 5 MB or more is excluded wherever it sits. The root is never excluded, so a big folder still tracks its own small files. Measured against the real folders: 8.1 GB becomes 100 MB, 6.5 GB becomes 39 MB, and a 415 MB book folder keeps 128 MB with every source file in it.

  **Both sizes are settings.** Settings ▸ Changes panel takes folders at 100 MB, 200 MB, 500 MB, 2 GB or no limit, and files at 1, 5, 20, 100 MB or no limit. `config.toml` calls them `snapshot_file_mb` and `snapshot_dir_mb`. The git workers run on their own threads, so the values cross as two atomics rather than through the thread-local config.

  An exclude only holds back a file git is not already tracking. A file that grew past the cap since the last baseline is dropped from the index too, which the next commit records as a deletion. The file itself is untouched. Baselines also run `git gc` now: one repo held 5499 loose objects and 6.91 GiB with nothing in a pack, because git's default threshold is 6700 and no baseline ever asked. And a folder whose every file is excluded commits an empty baseline. Without a commit there was no baseline, so every refresh walked the whole tree again trying to take one.

  **HTML opens as a document, two ways.** *Reader* sets an `.html` file on the same white sheet Markdown and LaTeX use. It gives you headings, justified paragraphs, blockquotes, lists, tables as real grids, `<pre>` kept as a code block and a local `<img>` as a figure. `<sup>` and `<sub>` reuse the math painter's script tags. HTML 4 entities are decoded, and the bodies of `<script>` and `<style>` are dropped. `src/html.rs` is a small tokenizer, not the HTML5 tree algorithm. It does close what real pages leave open: `<p>` at the next block, `<li>` at the next item, `<td>` and `<tr>` at the next cell and row. That suits an agent's report. It does not suit a site, whose content the page often builds at load time. A project's `index.html` arrives as empty containers that `data.js` fills in. So *Rendered* is a real **WKWebView** parked over the pane. It loads the file with `loadFileURL:allowingReadAccess`, so the page's own stylesheets, scripts and images resolve beside it. This is a browser view. A page can reach the network exactly as it would in Safari. The header chip cycles Rendered / Reader / Source. The view stands down for another tab, the editor or a dialog.

  **⌘ and Ctrl combos resolve through a Latin layout.** On a Thai layout, Ctrl+O typed Ctrl+ญ. No shortcut matched that and no control byte encoded it. So `^O` never reached `nano`, and every ⌘ key in the app went dead. The physical key is now read from the winit event, which still knows its position. Its US-layout character is substituted only when Ctrl or ⌘ is held and the typed character is a single non-ASCII one. Plain Thai typing, Dvorak and AZERTY letters, arrows and F-keys pass through untouched.

  **Six waits came off the shared event loop.** Every window runs on one Slint event loop, so anything that blocks it freezes them all. Two windows made that plain: work started in one stopped the other. Terminal teardown called `Child::kill`, which signals the shell alone and sleeps up to 250 ms before escalating, then `Child::wait`. A shell wedged on its way out held `wait4` for over two minutes in testing. Teardown now signals the shell's process group and the tty's foreground group, then hands the child to a thread that escalates and reaps. Two windows on one folder shared its snapshot repository, and each re-took the baseline. That discarded changes the first window still offered to roll back. An existing baseline is now left alone, and `has_baseline` asks git for a commit rather than trusting the `HEAD` file. Git ran a thread per 250 ms batch of file system events. An agent writing files left a full-tree `git status` running every quarter second. Each session now has one thread with a coalescing queue and a per-folder lock. Font scanning built a `FontSystem` per window; one is shared now. Opening a PDF parsed it on the event loop, and Cmd+C on a PDF ran the text extraction there too. That extraction took 11.8 s on a 1.3 MB paper in a debug build. The worker opens the document and extracts its text when the file opens, so the copy is a field read. **That extraction no longer runs through `pdf_extract`, which killed the app.** It panics on a Type 3 font whose `/Widths` the page omits, which is what matplotlib figures in LaTeX papers embed, and release builds abort on panic, so a worker thread took the window down with it. Both the page text and the whole document's text now come from the same hayro walk the selection layer already used, and the crate is gone.

  **A PDF at certain pane widths pinned two cores.** The viewer asked its worker for a page at width W and checked the returned bitmap for exactly W pixels. hayro sizes its pixmap as `floor(page_w * (W / page_w))`, and in f32 that comes out one pixel short at about one pane width in sixteen on a Letter or A4 page. At such a width the viewer asked again on every frame, forever: one core rasterizing, one repainting, and memory past 2 GB after a night. A second window has a different pane width, which is how it showed up as a two-window problem. The rasterizer now states the pixel width outright, and the page cache is keyed on the width that was requested rather than the width that came back.

- **0.1.9** — **Thai in the terminal, marks and all.** A Thai syllable is one grid cell holding a consonant plus zero-width vowels and tone marks: alacritty stacks those marks onto the cell rather than giving them columns of their own, and the renderer only ever read the cell's base character. Every mark was dropped on the way to the screen, so `สวัสดีครับ ที่นี่` arrived as `สวสดครบ ทน` — consonants standing, vowels and tones gone, which is the same thing as being unable to type Thai. A cell's whole stack is now shaped as **one cluster**, which is also what puts each mark over the right part of the letter instead of beside it; a cell carrying nothing but a mark draws instead of being skipped as blank, and a syllable under the block cursor keeps its marks rather than dropping to a bare consonant. Every mark a terminal stores this way travels the same path — Lao vowels and tones, Hebrew niqqud, Arabic harakat, a combining accent on a Vietnamese or Greek letter — and an emoji written with a variation selector now gets its emoji form. Copying always carried the marks — only the drawing was losing them.

- **0.1.8** — **Display math set the way TeX sets it.** `\left(…\right)` delimiters were scaled to the body's *line box*, which carries leading no glyph reaches into, so every fence came out oversized and each nesting level multiplied the last — `LN(ReLU(Wf + b))` in four different paren sizes. Fences are now measured against the body's **ink** either side of the math axis and grown by TeX's delimiter factor, whose slack is exactly what stops the cascade. Scripts, roots and accents measure the same way, so a superscript sits on the base it belongs to and a radical over a fraction stays a radical. Atom spacing grew a left and a right side: punctuation takes its space on the right only, and a named operator is followed by the thin space that the `\!` of `\LN\!\left(` is written to cancel. **`align` keeps every row** — the math parser stopped at `\\` and the block-level code never split there, so all but the first row vanished; each row is now its own numbered equation, breaks nested in a `matrix` are left alone, and a `\label` binds to the row carrying it. Plus `\mathbb` and `\mathcal` letters, a real minus sign, spacing accents in place of combining marks that shape to nothing, a second script level for inline math (`R^{d_{model}}` no longer reads as R^d_(model)), and a wide equation nudged clear of its own number.

  **The terminal gets a font of its own.** Settings now has an **Editor font** and a **Terminal font**, each picked separately — a grid of cells and a page of prose do not want the same face. Both lists are built from the families the font database really holds, and both names are checked at startup: a family this machine lacks is swapped for the first installed fallback and written back to `config.toml`. That is the Windows fix — cosmic-text answers a family it cannot find with the platform's *interface* font, so a config carried from a Mac drew the terminal in proportional Segoe UI. The picker also opens **inline in the dialog** instead of in a popup, which was placed from its unscrolled position and could open outside the window once the dialog had been scrolled, swallowing the click. A config written before the split keeps one family for both until you choose a terminal font, and a settings change that only touches the terminal no longer re-typesets the open document.

- **0.1.7** — **LaTeX is set on the page its class asks for.** The viewer reads `\documentclass` (and a `geometry` call) and lays the document out on that page — letter or A4, the class's margins, **two columns for the journal classes** (IEEEtran, ACM/SIG, RevTeX, `[twocolumn]`) — then **paginates** it: numbered sheets, paragraphs continuing into the next column, headings kept with their text, full-width `figure*`/`table*` at the top of a page, and any float that will not fit moving to the top of the next column while the text flows past it (`[H]` stays pinned). The type size follows the page, so a paper reads at page size rather than editor size, and Cmd+= / Cmd+- **magnify that page** — same line breaks, same sheets, figures growing with the text, the way zooming a PDF does. Front matter comes out as `\maketitle` sets it — spanning title block, `\thanks` as the affiliation footnote, raised `\textsuperscript` markers, `Abstract`/`Index Terms` labels — sections carry the class's own numbering (1.1 or I, A, 1, or none under `secnumdepth`), `\cite` prints the number its `\bibitem` will carry, and captions are labelled the way the class labels them. **Inline math is finally inline**: real raised and lowered scripts (V_S, km s⁻¹) instead of spelled-out `_S`; a display too wide for its column is set a size smaller. `\graphicspath` figures resolve (vector PDF plots included) and scale with the `minipage` around them, `tabularx` joins `tabular` as a booktabs-style table, `center`/`\centering` and the `\LARGE`…`\scriptsize` sizes apply — and stop at the end of their group, which is what kept leaking a table's `\scriptsize` into the rest of a paper.
- **0.1.6** — the left panel becomes a **file manager**. **Drag files in from Finder** and they are copied into the folder you drop on, with the target row highlighted as you drag (winit hands over the dropped paths but no coordinates, so the pointer is read from AppKit and hit-tested against the row list); drop on the terminal instead and you still get the shell-quoted path. **Cut / Copy / Paste use the system pasteboard**, so files move both directions between Tigriden and Finder — Cut+Paste moves, Copy+Paste copies, and a name clash takes a `" 2"` suffix rather than overwriting. **Delete / ⌘⌫ moves to the Trash** behind a confirmation, which the context menu's *Move to Trash* now asks for too. Rows carry a selection and the keyboard drives it: ↑/↓ walk and scroll into view, ←/→ collapse, expand or step to the parent, Return opens, F2 or ⌘R renames, ⌘D duplicates. **Markdown is set on the same white page as LaTeX** — serif, justified columns, paper margins — and its **math is typeset, not dumped**: `$…$` and `$$…$$` go through the same box layout a .tex file gets, so fractions stack, `\sum`/`\int` carry their limits, and `\tag{1}` is set flush right as the equation number (`math` code fences work too). The **terminal has its own text size**, split from the editor and viewer; a config written before the split keeps one size for both until you move it.
- **0.1.5** — copying text, everywhere it was missing. **Select text in the viewer**: drag across Markdown paragraphs, code blocks, CSV tables and the glyphs of rendered PDF pages, double-click for a word, Cmd+A for all, Esc to clear, Cmd+C / Cmd+X to copy. PDF selection builds a real text layer from the same content stream the renderer draws, so highlights sit on the glyphs — on cropped and rotated pages too — and **two-column papers copy one column at a time** instead of zig-zagging across the gutter; Cmd+C with nothing selected still copies the whole document. **Right-click** the terminal, editor or viewer for **Copy / Paste / Select All** — Copy greys out with nothing selected, Paste is hidden on read-only views, and the right-click no longer clears the selection you just made. The **mouse wheel now scrolls inside full-screen apps**: TUIs run on the alternate screen, which keeps no scrollback of its own, so the wheel did nothing at all in Claude Code, vim or less; apps that asked for mouse reporting now get real wheel events at the pointer's cell, and the rest get arrow keys, xterm's alternate-scroll behaviour. Plus an **opencode** preset button, which configs still carrying the stock three take on once.
- **0.1.4** — viewer performance and polish: PDFs rasterize and images decode on background threads (scrolling and zooming no longer stall the UI), pages prefetch ahead of the scroll, wheel repaints are throttled; a scrollbar on the right of the viewer (draggable thumb, click-to-jump) plus PageUp/PageDown, Home/End and ↑/↓ keys; ⌘ detection for wheel zoom and shortcuts now reads the modifier state straight from the OS; scrollback limit changes apply to already-running terminals.
- **0.1.3** — viewer zoom for images and PDFs (Cmd+=/-/0, Ctrl/Cmd+wheel, header magnifier buttons, panning), PDFs rendered as actual pages, Markdown tables drawn as real grids, terminal scrollback keys (Shift+PageUp/PageDown/Home/End/↑/↓).
- **0.1.2** — Settings UI (⌘,): 6 themes, accent colors, fonts and sizes, scrollback, all applied live to every window.
- **0.1.1** — file change tracking with per-file/all rollback (git or invisible shadow snapshots), multiple windows with per-window agent teams.
- **0.1.0** — first release: per-folder sessions with terminal, file tree, editor, viewers, presets.

## Roadmap / known limitations (v1)

The LaTeX view is a fast reader's approximation of the page, not a TeX engine — for the final artifact, compile:

- Line breaking is TeX-like but not TeX: no hyphenation and no paragraph-wide optimum, so line breaks and page breaks differ from the compiled PDF.
- Side-by-side `minipage` panels stack vertically, each at its declared width.
- Macros you `\newcommand` are not expanded; `\input`/`\include` files are not pulled in (open them directly).
- A journal's affiliation footnote is set under the byline rather than at the foot of the first column.

Elsewhere:

- [ ] Editor undo
- [ ] Mouse reporting to TUIs
- [ ] IME / dead-key composition
- [ ] Editor tabs (currently one open file per session)
- [x] PDF page rendering *(done in 0.1.3)*
- [x] LaTeX typeset on the class's own page *(done in 0.1.7)*
- [x] Windows testing *(done in 0.2.3)*
- [ ] Linux testing

## License

MIT
