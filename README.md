<p align="center">
  <img src="assets/feathertex-256.png" width="96" alt="FeatherTex logo" />
</p>

<h1 align="center">FeatherTex</h1>

<p align="center">
  Lightweight, native desktop LaTeX editor built with <strong>Rust</strong> and <strong>Iced</strong>.<br/>
  Designed for theses, scientific papers, and fast multi-file workflows.
</p>

<p align="center">
  <a href="https://github.com/framrt/FeatherTex/releases/latest"><strong>Download Latest Release (.deb / Arch / Windows)</strong></a>
</p>

<p align="center">
  <img src="assets/screenshots/editor-preview.png" alt="FeatherTex multi-file editor, project outline, and integrated PDF preview" width="920" />
</p>

---

## Key Features

**Compilation & PDF Preview**
- **Built-in & Custom Recipes**: `pdfLaTeX`, `LuaLaTeX`, `XeLaTeX`, `BibTeX`, `Biber`, `latexmk`, glossaries, custom `PATH` executables/compilers (e.g. `retex`, `xetex`, `tectonic`), `--shell-escape`, and magic comments (`% !TeX root`, `!TeX program`, `!BIB program`).
- **Isolated Chapter Preview**: Compile only the currently open chapter while inheriting the `main.tex` preamble automatically, without modifying your project structure.
- **Clean Output Folders**: Generated build artifacts are neatly organized inside `output/` (`pdf/`, `log/`, `bibliography/`, `synctex/`, `auxiliary/`, `diff/`), keeping your source folder clean.
- **Native PDF Viewer**: Fast Poppler/Cairo rendering (`pdftocairo`/`pdftoppm` fallback), live `.fmt` preamble precompilation, bidirectional **SyncTeX**, toggleable **PDF magnifier**, and one-click PDF export.

**Multi-File Projects & Editing**
- **Smart Project Linking**: Pin a master document (`Pin Master`), automatically link standalone `.bib` files to their sibling `main.tex`, and open files in the existing window via single-instance IPC.
- **Navigation & Autocomplete**: Multi-file `Outline` panel (`\input`, `\include`), Regex search & replace across files or folders (`Ctrl+F` / `Ctrl+H`), and context-aware autocomplete for `\cite{...}`, `\ref{...}`, and LaTeX commands.

**Assets, Symbols & Quality**
- **Media & Tables**: Drag-and-drop image insertion into `figures/`, visual `booktabs` table generator, and BibTeX import from DOI or arXiv ID.
- **Symbols & Diagnostics**: Symbol palette, freehand **`Match`** symbol recognizer, word count (`texcount`), linter (`chktex`), `hunspell` spellcheck (`EN` / `IT`, contraction-aware), and `latexdiff`.
- **Desktop Integration**: Light & dark themes, persistent preferences, and automatic in-app updates from GitHub Releases.

---

## Feature Showcase

**Dark Mode & Live PDF Magnifier** — Inspect dense equations, subscripts, and figures at `2.6x` without changing page zoom.
<p align="center">
  <img src="assets/screenshots/dark-magnifier.png" alt="Dark theme with PDF magnifier lens over a mathematical equation" width="880" />
</p>

**Handwritten Symbol Recognition (`Match`)** — Sketch mathematical symbols freehand and insert matching LaTeX commands in one click.
<p align="center">
  <img src="assets/screenshots/match-symbols.png" alt="Handwritten symbol recognition panel matching Sigma and summation commands" width="880" />
</p>

**Assets, Tables, BibTeX & Diff Tools** — Insert scaled figures, generate `booktabs` tables, fetch citations by DOI/arXiv, or compare revisions with `latexdiff`.
<p align="center">
  <img src="assets/screenshots/assets-panel.png" alt="Assets, table generator, DOI/arXiv BibTeX importer, and latexdiff sidebar" width="880" />
</p>

---

## Quick Install

Download prebuilt packages from [GitHub Releases](https://github.com/framrt/FeatherTex/releases/latest):

- **Debian / Ubuntu / Mint**: `sudo apt install ./feathertex_*.deb`
- **Arch Linux**: `cd packaging/arch && makepkg -si` *(recommended packages: `texlive-basic`, `texlive-latexrecommended`, `texlive-bibtexextra`, `biber`, `poppler-glib`, `cairo`, `hunspell`)*
- **Windows Installer (recommended)**: Download and run `feathertex-*-windows-x86_64-setup.exe` (installs FeatherTex, adds Start Menu shortcuts & `.tex` file associations, and lets you delete the downloaded installer afterwards). Or extract `feathertex-*-windows-x86_64.zip` and run `Install-FeatherTex.cmd` *(requires **MiKTeX** or **TeX Live** and **Poppler** on `PATH`; if SmartScreen prompts while unsigned, click **More info → Run anyway**).*

**Build from Source**
```bash
cargo build --release --locked
```
The compiled binary is placed at `target/release/feathertex`. A ready-to-compile multi-file sample project is included in `demo/main.tex`.

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+N` / `Ctrl+O` / `Ctrl+S` / `Ctrl+Shift+S` | New / Open / Save / Save As |
| `F5` / `Ctrl+B` | Compile project |
| `F6` / `Ctrl+Shift+B` | Compile isolated chapter |
| `Ctrl+F` / `Ctrl+H` / `Ctrl+G` · `F3` / `Shift+F3` | Find / Replace / Go to line · Find next / prev |
| `Ctrl+/` · `Tab` / `Shift+Tab` | Toggle comment / Indent block |
| `Ctrl+Space` | Trigger autocomplete suggestions |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` | Zoom editor font |
| `Ctrl+Tab` / `Ctrl+W` | Switch / Close tab |

---

## License & Author

Created by **[framrt](https://github.com/framrt)** · Licensed under **GPL-3.0-or-later** ([LICENSE](LICENSE)).
