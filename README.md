<p align="center">
  <img src="assets/feathertex-256.png" width="96" alt="FeatherTex logo" />
</p>

<h1 align="center">FeatherTex</h1>

<p align="center">
  Editor LaTeX desktop nativo, leggero e veloce scritto in <strong>Rust</strong> e <strong>Iced</strong>.<br/>
  Pensato per tesi, articoli scientifici e progetti multi-file.
</p>

<p align="center">
  <a href="https://github.com/framrt/FeatherTex/releases/latest"><strong>Scarica l'ultima release (.deb / Arch / Windows)</strong></a>
</p>

---

## Funzionalità principali

**Compilazione & Anteprima PDF**
- **Ricette pronte e personalizzabili**: `pdfLaTeX`, `LuaLaTeX`, `XeLaTeX`, `BibTeX`, `Biber`, `latexmk`, glossari e supporto `--shell-escape` e commenti magici (`% !TeX root`, `!TeX program`, `!BIB program`).
- **Compila isolato**: genera l'anteprima del singolo capitolo aperto ereditando automaticamente il preambolo del `main.tex`, senza uscire dal file su cui stai scrivendo né toccare l'intero progetto.
- **Output ordinato**: file generati suddivisi automaticamente in `output/` (`pdf/`, `log/`, `bibliografia/`, `synctex/`, `ausiliari/`, `diff/`) lasciando pulita la cartella dei sorgenti.
- **Visualizzatore integrato**: rendering nativo Poppler/Cairo (fallback `pdftocairo`/`pdftoppm`), precompilazione live `.fmt`, **SyncTeX** bidirezionale, **lente di ingrandimento** disattivabile ed esportazione PDF.

**Progetti multi-file & Scrittura**
- **Gestione progetto intelligente**: master fissabile (`Fissa Master`), associazione automatica dei file `.bib` al `main.tex` e apertura di nuovi file nella finestra già attiva.
- **Navigazione & Modifica**: pannello `Struttura` multi-file (`\input`, `\include`), ricerca con Regex su file o cartella (`Ctrl+F`/`Ctrl+H`), completamento di `\cite{...}`, `\ref{...}` e comandi LaTeX.

**Asset, Simboli & Qualità**
- **Media & Tabelle**: drag-and-drop immagini in `figures/`, generatore tabelle `booktabs`, importazione BibTeX da DOI o arXiv ID.
- **Simboli & Controlli**: palette simboli, lavagna a mano libera `Match`, conteggio parole (`texcount`), linter (`chktex`), ortografia `hunspell` (`IT`/`EN`) e `latexdiff`.
- **Desktop**: tema chiaro/scuro, impostazioni persistenti e aggiornamento automatico integrato da GitHub Releases.

---

## Installazione rapida

Scarica i pacchetti precompilati dalle [GitHub Releases](https://github.com/framrt/FeatherTex/releases/latest):

- **Debian / Ubuntu / Mint**: `sudo apt install ./feathertex_*.deb`
- **Arch Linux**: `cd packaging/arch && makepkg -si` *(pacchetti consigliati: `texlive-basic`, `texlive-latexrecommended`, `texlive-bibtexextra`, `biber`, `poppler-glib`, `cairo`, `hunspell`)*
- **Windows**: estrai `feathertex-*-windows-x86_64.zip` e avvia `feathertex.exe` *(richiede **MiKTeX** o **TeX Live** e **Poppler** nel `PATH`; al primo avvio, se compare SmartScreen clicca **Ulteriori informazioni → Esegui comunque**).*

**Compilazione da sorgente**
```bash
cargo build --release --locked
```
L'eseguibile viene generato in `target/release/feathertex`. Per provare subito l'editor è incluso un progetto di esempio in `demo/main.tex`.

---

## Scorciatoie principali

| Scorciatoia | Azione |
| :--- | :--- |
| `Ctrl+N` / `Ctrl+O` / `Ctrl+S` | Nuovo / Apri / Salva file |
| `Ctrl+B` | Compila progetto |
| `Ctrl+F` / `Ctrl+H` / `Ctrl+G` | Trova / Sostituisci / Vai alla riga |
| `Ctrl+/` · `Tab` / `Shift+Tab` | Commenta / Indenta blocco |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` | Zoom font editor |
| `Ctrl+Tab` / `Ctrl+W` | Cambia / Chiudi scheda |

---

## Licenza e Autore

Sviluppato da **[framrt](https://github.com/framrt)** · Rilasciato sotto licenza **GPL-3.0-or-later** ([LICENSE](LICENSE)).
