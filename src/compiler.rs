use crate::recipes::{
    effective_recipe_with_magic, parse_magic_comments, resolve_root_path, CompileRecipe,
    RecipeStep,
};
use crate::symbols::MATH_LIBRARIES;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CliPdfRenderer {
    Pdftocairo,
    Pdftoppm,
}

static CLI_PDF_RENDERER: OnceLock<CliPdfRenderer> = OnceLock::new();
use tokio::process::Command;
use tokio::task::JoinSet;

#[derive(Debug, Clone)]
pub enum RenderedPageData {
    Png(Vec<u8>),
    Rgba {
        width: u32,
        height: u32,
        bytes: Vec<u8>,
    },
}

#[derive(Debug, Clone)]
pub struct RenderedPage {
    pub page_number: usize, // 1-based
    pub data: RenderedPageData,
}

#[derive(Debug, Clone, Copy)]
pub struct PdfSyncTarget {
    pub page: usize,  // 1-based
    pub v_ratio: f32, // 0.0 (top) .. 1.0 (bottom) on the page
}

#[derive(Debug, Clone)]
pub struct ReverseSyncResult {
    pub file_path: PathBuf,
    pub line: usize, // 1-based
}

#[derive(Debug, Clone)]
pub struct CompileDiagnostic {
    pub line: Option<usize>, // 1-based
    pub title: String,
    pub explanation: String,
    pub raw_excerpt: String,
}

#[derive(Debug, Clone)]
pub struct CompileResult {
    pub success: bool,
    pub pdf_path: Option<PathBuf>,
    pub total_pages: usize,
    pub page_aspect_ratio: f32,
    pub page_width_pts: f32,
    pub page_height_pts: f32,
    pub initial_pages: Vec<RenderedPage>,
    pub sync_target: Option<PdfSyncTarget>,
    pub diagnostics: Vec<CompileDiagnostic>,
    pub preview_note: Option<String>,
    pub log: String,
    pub elapsed_secs: f32,
}

pub(crate) fn hide_console_window(_cmd: &mut Command) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        _cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn hide_std_console_window(_cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    _cmd.creation_flags(CREATE_NO_WINDOW);
}

fn to_tex_slash_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn tex_env_search_paths(dirs: &[&Path]) -> String {
    #[cfg(windows)]
    const SEP: char = ';';
    #[cfg(not(windows))]
    const SEP: char = ':';

    let mut out = String::new();
    let mut seen = Vec::new();
    for &dir in dirs {
        let s = dir.to_string_lossy().into_owned();
        if s.is_empty() || seen.iter().any(|existing| existing == &s) {
            continue;
        }
        out.push_str(&s);
        out.push(SEP);
        seen.push(s);
    }
    out
}

fn tex_env_search_path(dir: &Path) -> String {
    tex_env_search_paths(&[dir])
}

/// Maps any compiler output filename to its categorized folder under `<project_dir>/output/`.
/// Uses `auxiliary` (instead of `aux`, which is a reserved device name on Windows).
fn output_category_subdir(file_name: &str) -> Option<&'static str> {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".synctex.gz") || lower.ends_with(".synctex") {
        return Some("synctex");
    }
    if lower.ends_with(".run.xml") || lower.ends_with(".bbl") || lower.ends_with(".bcf") {
        return Some("bibliography");
    }
    if lower.ends_with(".fdb_latexmk") {
        return Some("auxiliary");
    }
    let ext = Path::new(&lower).extension().and_then(|e| e.to_str())?;
    match ext {
        "pdf" => Some("pdf"),
        "log" | "blg" | "ilg" | "glg" => Some("log"),
        "aux" | "toc" | "out" | "lof" | "lot" | "nav" | "snm" | "vrb" | "idx" | "ind"
        | "glo" | "gls" | "ist" | "acn" | "acr" | "alg" | "fls" | "xdv" | "dvi" => {
            Some("auxiliary")
        }
        _ => None,
    }
}

/// Resolves `(project_root, synctex_dir)` from a PDF path.
/// When `pdf_path` is `<project>/output/pdf/<name>.pdf`, returns `(Some(<project>), Some(<project>/output/synctex))`.
fn pdf_project_and_synctex_dirs(pdf_path: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    if let Some(pdf_dir) = pdf_path.parent() {
        if pdf_dir.file_name().and_then(|n| n.to_str()) == Some("pdf") {
            if let Some(out_dir) = pdf_dir.parent() {
                if out_dir.file_name().and_then(|n| n.to_str()) == Some("output") {
                    if let Some(project_dir) = out_dir.parent() {
                        return (
                            Some(project_dir.to_path_buf()),
                            Some(out_dir.join("synctex")),
                        );
                    }
                }
            }
        }
        return (Some(pdf_dir.to_path_buf()), None);
    }
    (None, None)
}

/// Returns `(project_dir, is_diff_file)` so `output/diff/<stem>_diff.tex` compiles with
/// `project_dir` as its working root and places outputs in `<project_dir>/output/`.
fn detect_output_project_root(tex_parent: &Path) -> (PathBuf, bool) {
    if tex_parent.file_name().and_then(|n| n.to_str()) == Some("diff") {
        if let Some(out_dir) = tex_parent.parent() {
            if out_dir.file_name().and_then(|n| n.to_str()) == Some("output") {
                if let Some(proj) = out_dir.parent() {
                    return (proj.to_path_buf(), true);
                }
            }
        }
    }
    (tex_parent.to_path_buf(), false)
}

fn collect_files_recursive_sync(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            collect_files_recursive_sync(root, &p, out);
        } else if p.is_file() {
            if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_path_buf());
            }
        }
    }
}

fn replicate_project_subdirs_sync(project_root: &Path, cur: &Path, dest_root: &Path, depth: usize) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(cur) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || name == "output" || name == "target" {
            continue;
        }
        if let Ok(rel) = p.strip_prefix(project_root) {
            let _ = std::fs::create_dir_all(dest_root.join(rel));
        }
        replicate_project_subdirs_sync(project_root, &p, dest_root, depth + 1);
    }
}

/// Prepares an isolated flat staging directory for a compilation pass, seeding prior
/// auxiliary and bibliography state from `<output_dir>/auxiliary` and `<output_dir>/bibliography`.
fn prepare_stage_dir(project_dir: &Path, output_dir: &Path, stage_dir: &Path) -> std::io::Result<()> {
    if stage_dir.exists() {
        let _ = std::fs::remove_dir_all(stage_dir);
    }
    std::fs::create_dir_all(stage_dir)?;
    replicate_project_subdirs_sync(project_dir, project_dir, stage_dir, 0);

    for cat in ["auxiliary", "bibliography"] {
        let cat_dir = output_dir.join(cat);
        if !cat_dir.is_dir() {
            continue;
        }
        let mut rels = Vec::new();
        collect_files_recursive_sync(&cat_dir, &cat_dir, &mut rels);
        for rel in rels {
            let src = cat_dir.join(&rel);
            let dst = stage_dir.join(&rel);
            if let Some(p) = dst.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            let _ = std::fs::copy(&src, &dst);
        }
    }
    Ok(())
}

/// Distributes all compiler outputs from `stage_dir` into categorized folders under `output_dir`
/// (`pdf/`, `log/`, `bibliography/`, `synctex/`, `auxiliary/`) and removes matching generated
/// clutter left directly inside `project_dir`.
fn organize_stage_into_output_dirs(
    project_dir: &Path,
    stage_dir: &Path,
    output_dir: &Path,
    stem: &str,
) {
    let mut rels = Vec::new();
    collect_files_recursive_sync(stage_dir, stage_dir, &mut rels);

    for rel in &rels {
        let Some(fname) = rel.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(cat) = output_category_subdir(fname) else {
            continue;
        };
        let src = stage_dir.join(rel);
        let dst = if cat == "auxiliary" {
            output_dir.join(cat).join(rel)
        } else {
            output_dir.join(cat).join(fname)
        };
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = move_file_atomic_or_copy(&src, &dst);

        // Clean matching generated clutter from the user's project root (never touching .tex/.bib/images).
        let legacy_in_root = project_dir.join(rel);
        if legacy_in_root.is_file() {
            let _ = std::fs::remove_file(&legacy_in_root);
        }
    }

    for ext in CLEANABLE_AUX_EXTENSIONS {
        let old = project_dir.join(format!("{stem}.{ext}"));
        if old.is_file() {
            let _ = std::fs::remove_file(&old);
        }
    }
    let old_pdf = project_dir.join(format!("{stem}.pdf"));
    if old_pdf.is_file() && output_dir.join("pdf").join(format!("{stem}.pdf")).is_file() {
        let _ = std::fs::remove_file(&old_pdf);
    }
}

fn preamble_supports_fmt(preamble: &str) -> bool {
    for raw_line in preamble.lines() {
        let code = raw_line.split('%').next().unwrap_or("");
        let lower = code.to_ascii_lowercase();
        if lower.contains("tikz") || lower.contains("pgf") || lower.contains("{beamer}") {
            return false;
        }
    }
    true
}

/// Checks via a single `kpsewhich` call which LaTeX packages in `MATH_LIBRARIES`
/// are actually installed in the user's TeX Live distribution.
pub async fn detect_installed_packages() -> Option<HashSet<String>> {
    let sty_names: Vec<String> = MATH_LIBRARIES
        .iter()
        .map(|lib| format!("{}.sty", lib.package))
        .collect();

    let mut cmd = Command::new("kpsewhich");
    hide_console_window(&mut cmd);
    let output = cmd.args(&sty_names).output().await.ok()?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut installed = HashSet::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(stem) = Path::new(trimmed).file_stem().and_then(|s| s.to_str()) {
            installed.insert(stem.to_string());
        }
    }
    Some(installed)
}

/// Deterministic 64-bit FNV-1a hash used to fingerprint preambles and live buffers.
pub fn text_fingerprint(s: &str) -> u64 {
    fnv1a_64(s.as_bytes())
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Splits a LaTeX source into `(preamble, body_with_exact_line_numbers)` at `\begin{document}`.
/// Replacing the `N` preamble lines with `N` `%` comment lines ensures all compiler errors and
/// SyncTeX forward/reverse line numbers remain 100% identical to the original `.tex` file.
fn split_preamble_and_body(source: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = source.lines().collect();
    let mut begin_idx = None;
    for (idx, line) in lines.iter().enumerate() {
        let active = line.split('%').next().unwrap_or("");
        if active.contains("\\begin{document}") {
            begin_idx = Some(idx);
            break;
        }
    }
    let begin_idx = begin_idx?;
    if begin_idx == 0 {
        return None;
    }

    let preamble = lines[..begin_idx].join("\n");
    if !preamble.contains("\\documentclass")
        || preamble.contains("\\endofdump")
        || preamble.contains("\\write18")
    {
        return None;
    }

    let mut body = String::with_capacity(source.len());
    for _ in 0..begin_idx {
        body.push_str("%\n");
    }
    for line in &lines[begin_idx..] {
        body.push_str(line);
        body.push('\n');
    }
    Some((preamble, body))
}

/// Ensures a precompiled binary format `<cache_dir>/preamble_<hash>.fmt` exists for `preamble`.
/// Built once per unique preamble via `pdflatex -ini` (~0.8s), then reused across compiles.
/// Skipped for TikZ/PGF/Beamer preambles whose PGF driver/catcode setup cannot safely be frozen in `.fmt`.
async fn ensure_preamble_fmt(
    parent_dir: &Path,
    cache_dir: &Path,
    preamble: &str,
) -> Option<String> {
    if !preamble_supports_fmt(preamble) {
        return None;
    }

    let hash = fnv1a_64(preamble.as_bytes());
    let fmt_name = format!("preamble_{hash:016x}");
    let fmt_file = cache_dir.join(format!("{fmt_name}.fmt"));
    if fmt_file.exists() {
        return Some(fmt_name);
    }

    // Remove outdated preamble caches when the user modifies their preamble.
    if let Ok(mut entries) = tokio::fs::read_dir(cache_dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if s.starts_with("preamble_") && !s.starts_with(&fmt_name) {
                let _ = tokio::fs::remove_file(entry.path()).await;
            }
        }
    }

    let fmt_tex_name = format!("{fmt_name}.tex");
    let fmt_tex = cache_dir.join(&fmt_tex_name);
    let dump_src = format!("{preamble}\n\\dump\n");
    tokio::fs::write(&fmt_tex, dump_src).await.ok()?;

    let job_arg = format!("-jobname={fmt_name}");
    let mut cmd = Command::new("pdflatex");
    hide_console_window(&mut cmd);
    let out = cmd
        .current_dir(cache_dir)
        .kill_on_drop(true)
        .env("TEXINPUTS", tex_env_search_path(parent_dir))
        .args([
            "-ini",
            "-interaction=batchmode",
            &job_arg,
            "&pdflatex",
            &fmt_tex_name,
        ])
        .output()
        .await
        .ok()?;

    if out.status.success() && fmt_file.exists() {
        Some(fmt_name)
    } else {
        let _ = tokio::fs::remove_file(&fmt_file).await;
        None
    }
}

/// Asynchronously precompiles the document's preamble into the shadow live cache directory
/// right when a file is opened, so even the very first compile is accelerated.
pub async fn preload_preamble_fmt(tex_path: PathBuf, contents: String) {
    let Some(parent_dir) = tex_path.parent() else {
        return;
    };
    let Some((preamble, _)) = split_preamble_and_body(&contents) else {
        return;
    };
    if !preamble_supports_fmt(&preamble) {
        return;
    }
    let live_dir = live_dir_for(parent_dir);
    if tokio::fs::create_dir_all(&live_dir).await.is_err() {
        return;
    }
    let _ = ensure_preamble_fmt(parent_dir, &live_dir, &preamble).await;
}

const AUX_EXTENSIONS: &[&str] = &["aux", "toc", "out", "lof", "lot", "nav", "snm", "vrb"];

/// Returns a RAM-disk live build directory in `/dev/shm` when available (eliminating disk I/O
/// while typing), falling back to `<temp_dir>/feathertex_live_<hash>` otherwise so the
/// user's project directory stays clean like TeXstudio.
#[cfg(unix)]
fn current_uid() -> u32 {
    extern "C" {
        fn getuid() -> u32;
    }
    unsafe { getuid() }
}

fn live_dir_for(parent_dir: &Path) -> PathBuf {
    let canon = std::fs::canonicalize(parent_dir).unwrap_or_else(|_| parent_dir.to_path_buf());
    let hash = fnv1a_64(canon.to_string_lossy().as_bytes());
    #[cfg(unix)]
    let name = format!("feathertex_live_{}_{hash:016x}", current_uid());
    #[cfg(not(unix))]
    let name = format!("feathertex_live_{hash:016x}");

    let shm = Path::new("/dev/shm");
    if shm.is_dir() {
        shm.join(name)
    } else {
        std::env::temp_dir().join(name)
    }
}

/// Atomically moves `src` to `dst`, transparently falling back to copy + sibling-temp atomic
/// rename when crossing filesystems (e.g., `/dev/shm` tmpfs -> disk `.build/`).
fn move_file_atomic_or_copy(src: &Path, dst: &Path) -> std::io::Result<()> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let tmp = dst.with_file_name(format!(
        ".{}.promote_tmp",
        dst.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("feathertex")
    ));
    std::fs::copy(src, &tmp)?;
    std::fs::rename(&tmp, dst)?;
    let _ = std::fs::remove_file(src);
    Ok(())
}

/// Seeds `live_dir` with newer/missing `.aux`, `.toc`, `.bbl`, `.bcf`, etc. from `<project_dir>/output/`
/// so background compiles avoid redundant passes for existing cross-references and citations.
fn sync_aux_files_to_live(project_dir: &Path, live_dir: &Path, stem: &str) {
    replicate_project_subdirs_sync(project_dir, project_dir, live_dir, 0);
    let output_dir = project_dir.join("output");
    let copy_if_newer = |src: &Path, dst: &Path| {
        if !src.is_file() {
            return;
        }
        if let Some(p) = dst.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let should_copy = match (std::fs::metadata(src), std::fs::metadata(dst)) {
            (Ok(s_meta), Ok(d_meta)) => s_meta
                .modified()
                .ok()
                .zip(d_meta.modified().ok())
                .is_none_or(|(sm, dm)| sm > dm),
            (Ok(_), Err(_)) => true,
            _ => false,
        };
        if should_copy {
            let _ = std::fs::copy(src, dst);
        }
    };

    for ext in AUX_EXTENSIONS {
        let src = output_dir.join("auxiliary").join(format!("{stem}.{ext}"));
        copy_if_newer(&src, &live_dir.join(format!("{stem}.{ext}")));
    }
    let aux_dir = output_dir.join("auxiliary");
    if aux_dir.is_dir() {
        let mut rels = Vec::new();
        collect_files_recursive_sync(&aux_dir, &aux_dir, &mut rels);
        for rel in rels {
            if rel.extension().and_then(|e| e.to_str()) == Some("aux") {
                copy_if_newer(&aux_dir.join(&rel), &live_dir.join(&rel));
            }
        }
    }
    for ext in ["bbl", "bcf", "run.xml"] {
        let src = output_dir.join("bibliography").join(format!("{stem}.{ext}"));
        copy_if_newer(&src, &live_dir.join(format!("{stem}.{ext}")));
    }
}

async fn run_tex_engine_pass(
    engine: &str,
    work_dir: &Path,
    out_dir: &Path,
    search_dirs: &[&Path],
    tex_arg: &str,
    job_stem: Option<&str>,
    shell_escape: bool,
) -> Result<std::process::Output, String> {
    let out_arg = format!("-output-directory={}", to_tex_slash_path(out_dir));
    let mut cmd = Command::new(engine);
    hide_console_window(&mut cmd);
    cmd.current_dir(work_dir)
        .kill_on_drop(true)
        .env("TEXINPUTS", tex_env_search_paths(search_dirs))
        .args([
            "-synctex=-1",
            "-interaction=batchmode",
            "-file-line-error",
            &out_arg,
        ]);
    if let Some(stem) = job_stem {
        cmd.arg(format!("-jobname={stem}"));
    }
    if shell_escape {
        cmd.arg("-shell-escape");
    }
    cmd.arg(tex_arg).output().await.map_err(|e| {
        format!("Failed to start '{engine}' ({e}). Make sure it is installed and accessible in your PATH.")
    })
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Resolves a custom executable strictly from absolute `PATH` directories (ignoring `.` / CWD
/// entries) or accepts an explicit existing absolute executable path.
pub(crate) fn resolve_executable_in_path(program: &str) -> Result<PathBuf, String> {
    let prog = program.trim();
    if !crate::recipes::is_valid_custom_program(prog) {
        return Err(format!(
            "Invalid executable '{program}'. Use an executable name in PATH or an absolute path."
        ));
    }

    let p = Path::new(prog);
    if p.is_absolute() {
        if is_executable_file(p) {
            return Ok(p.to_path_buf());
        }
        return Err(format!("Executable '{prog}' does not exist or is not executable."));
    }

    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            if !dir.is_absolute() {
                continue;
            }
            #[cfg(windows)]
            {
                if p.extension().is_some() {
                    let cand = dir.join(prog);
                    if is_executable_file(&cand) {
                        return Ok(cand);
                    }
                } else {
                    for ext in [".exe", ".com", ".cmd", ".bat"] {
                        let cand = dir.join(format!("{prog}{ext}"));
                        if is_executable_file(&cand) {
                            return Ok(cand);
                        }
                    }
                }
            }
            #[cfg(not(windows))]
            {
                let cand = dir.join(prog);
                if is_executable_file(&cand) {
                    return Ok(cand);
                }
            }
        }
    }

    Err(format!(
        "Executable '{prog}' was not found in your PATH. Make sure it is installed and accessible."
    ))
}

fn expand_custom_arg_token(
    raw_tok: &str,
    tex_arg: &str,
    effective_stem: &str,
    out_slash: &str,
    dir_slash: &str,
    shell_escape: bool,
) -> (String, bool) {
    let mut out = String::with_capacity(raw_tok.len());
    let mut saw_file_or_stem = false;
    let mut i = 0;

    while i < raw_tok.len() {
        let rest = &raw_tok[i..];
        if let Some(after) = rest.strip_prefix("%basename") {
            let _ = after;
            out.push_str(effective_stem);
            saw_file_or_stem = true;
            i += "%basename".len();
        } else if rest.starts_with("%file") {
            out.push_str(tex_arg);
            saw_file_or_stem = true;
            i += "%file".len();
        } else if rest.starts_with("%stem") {
            out.push_str(effective_stem);
            saw_file_or_stem = true;
            i += "%stem".len();
        } else if rest.starts_with("%outdir") {
            out.push_str(out_slash);
            i += "%outdir".len();
        } else if rest.starts_with("%dir") {
            out.push_str(dir_slash);
            i += "%dir".len();
        } else if rest.starts_with("%shell_escape") {
            if shell_escape {
                out.push_str("-shell-escape");
            }
            i += "%shell_escape".len();
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    (out, saw_file_or_stem)
}

async fn run_custom_command_step(
    program: &str,
    args_template: &str,
    work_dir: &Path,
    out_dir: &Path,
    search_dirs: &[&Path],
    tex_arg: &str,
    source_stem: &str,
    job_stem: Option<&str>,
    shell_escape: bool,
) -> Result<std::process::Output, String> {
    let resolved_exe = resolve_executable_in_path(program)?;
    let resolved_str = resolved_exe.to_string_lossy().into_owned();
    let trimmed_args = args_template.trim();
    if trimmed_args.is_empty() {
        return run_tex_engine_pass(
            &resolved_str,
            work_dir,
            out_dir,
            search_dirs,
            tex_arg,
            job_stem,
            shell_escape,
        )
        .await;
    }

    let effective_stem = job_stem.unwrap_or(source_stem);
    let out_slash = to_tex_slash_path(out_dir);
    let dir_slash = to_tex_slash_path(work_dir);
    let mut saw_file_or_stem = false;
    let mut final_args = Vec::new();

    for raw_tok in crate::recipes::split_shell_args(trimmed_args) {
        if raw_tok == "%shell_escape" {
            if shell_escape {
                final_args.push("-shell-escape".to_string());
            }
            continue;
        }
        let (expanded, tok_has_file) = expand_custom_arg_token(
            &raw_tok,
            tex_arg,
            effective_stem,
            &out_slash,
            &dir_slash,
            shell_escape,
        );
        if tok_has_file {
            saw_file_or_stem = true;
        }
        if !expanded.is_empty() {
            final_args.push(expanded);
        }
    }

    if !saw_file_or_stem {
        final_args.push(tex_arg.to_string());
    }

    let pre_run_time = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(1))
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    let search = tex_env_search_paths(search_dirs);
    let mut cmd = Command::new(&resolved_exe);
    hide_console_window(&mut cmd);
    let output = cmd
        .current_dir(work_dir)
        .kill_on_drop(true)
        .env("TEXINPUTS", &search)
        .env("BIBINPUTS", &search)
        .env("BSTINPUTS", &search)
        .args(&final_args)
        .output()
        .await
        .map_err(|e| {
            format!(
                "Failed to start '{program}' ({e}). Make sure it is installed and accessible in your PATH."
            )
        })?;

    if output.status.success() && work_dir != out_dir {
        let sync_from_work = |src: &Path, dst: &Path| {
            let Ok(s_meta) = std::fs::metadata(src) else {
                return;
            };
            let fresh = s_meta.modified().ok().is_none_or(|m| m >= pre_run_time);
            if !fresh {
                return;
            }
            let should_copy = match std::fs::metadata(dst).and_then(|d| d.modified()) {
                Ok(dm) => s_meta.modified().ok().is_none_or(|sm| sm >= dm),
                Err(_) => true,
            };
            if should_copy {
                let _ = std::fs::copy(src, dst);
            }
        };

        for ext in ["pdf", "synctex.gz", "synctex", "log", "aux"] {
            let dst = out_dir.join(format!("{effective_stem}.{ext}"));
            let primary_src = work_dir.join(format!("{effective_stem}.{ext}"));
            if primary_src.is_file() {
                sync_from_work(&primary_src, &dst);
            } else if job_stem.is_some() {
                let fallback_src = work_dir.join(format!("{source_stem}.{ext}"));
                if fallback_src.is_file() {
                    sync_from_work(&fallback_src, &dst);
                }
            }
        }
    }

    Ok(output)
}

async fn run_bibtex_step(
    out_dir: &Path,
    search_dirs: &[&Path],
    stem: &str,
) -> Result<std::process::Output, String> {
    let search = tex_env_search_paths(search_dirs);
    let mut cmd = Command::new("bibtex");
    hide_console_window(&mut cmd);
    cmd.current_dir(out_dir)
        .kill_on_drop(true)
        .env("BIBINPUTS", &search)
        .env("BSTINPUTS", &search)
        .arg(stem)
        .output()
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "bibtex is not installed on your system. Install TeX Live / MiKTeX bibtex."
                    .to_string()
            } else {
                format!("Failed to start bibtex ({e}).")
            }
        })
}

async fn run_biber_step(
    work_dir: &Path,
    out_dir: &Path,
    search_dirs: &[&Path],
    stem: &str,
) -> Result<std::process::Output, String> {
    let search = tex_env_search_paths(search_dirs);
    let out_str = to_tex_slash_path(out_dir);
    let mut cmd = Command::new("biber");
    hide_console_window(&mut cmd);
    cmd.current_dir(work_dir)
        .kill_on_drop(true)
        .env("BIBINPUTS", &search)
        .args(["--output-directory", &out_str, stem])
        .output()
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "biber is not installed on your system. Install biber or use the pdfLaTeX + BibTeX recipe."
                    .to_string()
            } else {
                format!("Failed to start biber ({e}).")
            }
        })
}

async fn run_makeglossaries_step(
    work_dir: &Path,
    out_dir: &Path,
    stem: &str,
) -> Result<std::process::Output, String> {
    let out_str = to_tex_slash_path(out_dir);
    let mut cmd = Command::new("makeglossaries");
    hide_console_window(&mut cmd);
    cmd.current_dir(work_dir)
        .kill_on_drop(true)
        .args(["-d", &out_str, stem])
        .output()
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "makeglossaries is not installed on your system (texlive-binextra / texlive-extra-utils)."
                    .to_string()
            } else {
                format!("Failed to start makeglossaries ({e}).")
            }
        })
}

async fn run_makeindex_step(out_dir: &Path, stem: &str) -> Result<std::process::Output, String> {
    let idx_name = format!("{stem}.idx");
    let mut cmd = Command::new("makeindex");
    hide_console_window(&mut cmd);
    cmd.current_dir(out_dir)
        .kill_on_drop(true)
        .arg(&idx_name)
        .output()
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "makeindex is not installed on your system.".to_string()
            } else {
                format!("Failed to start makeindex ({e}).")
            }
        })
}

async fn run_latexmk_step(
    engine_flag: &str,
    work_dir: &Path,
    out_dir: &Path,
    search_dirs: &[&Path],
    tex_arg: &str,
    shell_escape: bool,
) -> Result<std::process::Output, String> {
    let out_arg = format!("-outdir={}", to_tex_slash_path(out_dir));
    let search = tex_env_search_paths(search_dirs);
    let mut cmd = Command::new("latexmk");
    hide_console_window(&mut cmd);
    cmd.current_dir(work_dir)
        .kill_on_drop(true)
        .env("TEXINPUTS", &search)
        .env("BIBINPUTS", &search)
        .env("BSTINPUTS", &search)
        .args([
            engine_flag,
            "-synctex=-1",
            "-interaction=batchmode",
            "-file-line-error",
            &out_arg,
        ]);
    if shell_escape {
        cmd.arg("-shell-escape");
    }
    cmd.arg(tex_arg).output().await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "latexmk is not installed on your system. Install latexmk / texlive-binextra."
                .to_string()
        } else {
            format!("Failed to start latexmk ({e}).")
        }
    })
}

async fn run_pdflatex_with_fmt(
    work_dir: &Path,
    out_dir: &Path,
    search_dirs: &[&Path],
    fmt_dir: &Path,
    fmt_name: &str,
    stem: &str,
    body_tex_arg: &str,
) -> Result<std::process::Output, String> {
    let out_arg = format!("-output-directory={}", to_tex_slash_path(out_dir));
    let fmt_arg = format!("-fmt={fmt_name}");
    let job_arg = format!("-jobname={stem}");
    let mut cmd = Command::new("pdflatex");
    hide_console_window(&mut cmd);
    cmd.current_dir(work_dir)
        .kill_on_drop(true)
        .env("TEXINPUTS", tex_env_search_paths(search_dirs))
        .env("TEXFORMATS", tex_env_search_path(fmt_dir))
        .args([
            "-synctex=-1",
            "-interaction=batchmode",
            "-file-line-error",
            &out_arg,
            &fmt_arg,
            &job_arg,
            body_tex_arg,
        ])
        .output()
        .await
        .map_err(|e| {
            format!("Failed to start pdflatex ({e}). Make sure TeX Live is in your PATH.")
        })
}

async fn run_pdflatex_live_pass(
    parent_dir: &Path,
    out_dir_arg: &str,
    stem: &str,
    live_tex_arg: &str,
) -> Result<std::process::Output, String> {
    let out_arg = format!("-output-directory={out_dir_arg}");
    let job_arg = format!("-jobname={stem}");
    let mut cmd = Command::new("pdflatex");
    hide_console_window(&mut cmd);
    cmd.current_dir(parent_dir)
        .kill_on_drop(true)
        .env("TEXINPUTS", tex_env_search_path(parent_dir))
        .args([
            "-synctex=-1",
            "-interaction=batchmode",
            "-file-line-error",
            &out_arg,
            &job_arg,
            live_tex_arg,
        ])
        .output()
        .await
        .map_err(|e| {
            format!("Failed to start pdflatex ({e}). Make sure TeX Live is in your PATH.")
        })
}

/// Asynchronous shadow live compilation:
/// - Waits `debounce_ms` so rapid keystrokes coalesce before spawning `pdflatex`.
/// - Uses the cached precompiled preamble `.fmt` when available (skipping package reloads).
/// - Compiles into RAM (`/dev/shm` when available) without touching the user's `.tex` or visible `.pdf`.
/// - Skips PDF metadata, SyncTeX, and page rasterization during background typing (done on promote
///   in ~15 ms via in-process Poppler+Cairo).
pub async fn compile_latex_live(
    tex_path: PathBuf,
    unsaved_contents: String,
    debounce_ms: u64,
) -> Result<CompileResult, String> {
    if debounce_ms > 0 {
        tokio::time::sleep(Duration::from_millis(debounce_ms)).await;
    }

    let started = Instant::now();
    let parent_dir = tex_path
        .parent()
        .ok_or_else(|| "Could not determine file directory".to_string())?;
    let stem = tex_path
        .file_stem()
        .ok_or_else(|| "Invalid file stem".to_string())?
        .to_string_lossy()
        .to_string();

    let live_dir = live_dir_for(parent_dir);
    tokio::fs::create_dir_all(&live_dir)
        .await
        .map_err(|e| format!("Failed to create live build directory: {e}"))?;

    let canon_parent = std::fs::canonicalize(parent_dir).unwrap_or_else(|_| parent_dir.to_path_buf());
    let _ = tokio::fs::write(live_dir.join(".origin"), canon_parent.to_string_lossy().as_bytes()).await;
    sync_aux_files_to_live(parent_dir, &live_dir, &stem);

    let live_tex_path = live_dir.join(format!("{stem}.tex"));
    let live_dir_str = to_tex_slash_path(&live_dir);
    let live_tex_str = to_tex_slash_path(&live_tex_path);

    let fmt_opt = match split_preamble_and_body(&unsaved_contents) {
        Some((preamble, body)) => match ensure_preamble_fmt(parent_dir, &live_dir, &preamble).await
        {
            Some(fmt_name) => {
                tokio::fs::write(&live_tex_path, body)
                    .await
                    .map_err(|e| format!("Failed to write temporary live file: {e}"))?;
                Some(fmt_name)
            }
            None => {
                tokio::fs::write(&live_tex_path, &unsaved_contents)
                    .await
                    .map_err(|e| format!("Failed to write temporary live file: {e}"))?;
                None
            }
        },
        None => {
            tokio::fs::write(&live_tex_path, &unsaved_contents)
                .await
                .map_err(|e| format!("Failed to write temporary live file: {e}"))?;
            None
        }
    };

    let search_dirs = [parent_dir];
    let mut output = match &fmt_opt {
        Some(fmt) => {
            run_pdflatex_with_fmt(
                parent_dir,
                &live_dir,
                &search_dirs,
                &live_dir,
                fmt,
                &stem,
                &live_tex_str,
            )
            .await?
        }
        None => run_pdflatex_live_pass(parent_dir, &live_dir_str, &stem, &live_tex_str).await?,
    };
    let log_file = live_dir.join(format!("{stem}.log"));

    if output.status.success() {
        if let Some(pass1_log) = read_log_lossy(&log_file).await {
            if log_requests_rerun(&pass1_log) {
                output = match &fmt_opt {
                    Some(fmt) => {
                        run_pdflatex_with_fmt(
                            parent_dir,
                            &live_dir,
                            &search_dirs,
                            &live_dir,
                            fmt,
                            &stem,
                            &live_tex_str,
                        )
                        .await?
                    }
                    None => {
                        run_pdflatex_live_pass(parent_dir, &live_dir_str, &stem, &live_tex_str)
                            .await?
                    }
                };
            }
        }
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    let live_pdf = live_dir.join(format!("{stem}.pdf"));
    // Keep the compiled PDF staged in `live_dir` WITHOUT overwriting `<project_dir>/<stem>.pdf`
    // so the user's visible PDF stays untouched until they press Compila / Ctrl+B.
    let pdf_path = if output.status.success() && live_pdf.exists() {
        Some(live_pdf)
    } else {
        None
    };

    let mut diagnostics = Vec::new();
    let mut log_text = String::new();
    if !output.status.success() {
        let raw_log = read_log_lossy(&log_file).await;
        let combined = match &raw_log {
            Some(r) => format!("{r}\n{stdout}"),
            None => stdout.to_string(),
        };
        diagnostics = match &raw_log {
            Some(r) => {
                let from_log = parse_diagnostics(r);
                if from_log.is_empty() {
                    parse_diagnostics(&stdout)
                } else {
                    from_log
                }
            }
            None => parse_diagnostics(&stdout),
        };
        if let Some(hint) = diagnose_missing_packages(&combined) {
            log_text.push_str(&hint);
            log_text.push_str("\n\n");
        }
        if let Some(raw_log) = raw_log {
            let extracted = extract_errors(&raw_log);
            if !extracted.is_empty() {
                log_text.push_str("=== Errors detected by pdflatex ===\n");
                log_text.push_str(&extracted);
                log_text.push_str("\n\n");
            }
            log_text.push_str("=== Full pdflatex log ===\n");
            log_text.push_str(raw_log.trim());
        }
    }

    if !stdout.trim().is_empty() && log_text.is_empty() {
        log_text.push_str(stdout.trim());
    }
    if !stderr.trim().is_empty() {
        if !log_text.is_empty() {
            log_text.push('\n');
        }
        log_text.push_str(stderr.trim());
    }

    Ok(CompileResult {
        success: output.status.success(),
        pdf_path,
        total_pages: 0,
        page_aspect_ratio: 1.4142,
        page_width_pts: 595.28,
        page_height_pts: 841.89,
        initial_pages: Vec::new(),
        sync_target: None,
        diagnostics,
        preview_note: None,
        log: if log_text.trim().is_empty() {
            "Compilation completed.".to_string()
        } else {
            log_text
        },
        elapsed_secs: started.elapsed().as_secs_f32(),
    })
}

/// Atomically promotes a staged live `.pdf`, `.synctex`, `.log`, and auxiliary files (`.aux`, `.toc`, ...)
/// from the live directory (`/dev/shm` or `<temp_dir>`) into `<project_dir>/output/<category>/`.
pub fn promote_staged_live_result(mut result: CompileResult) -> Result<CompileResult, String> {
    if !result.success {
        return Ok(result);
    }
    let Some(live_pdf) = result.pdf_path.clone() else {
        return Ok(result);
    };
    let Some(file_name) = live_pdf.file_name() else {
        return Ok(result);
    };
    let Some(live_dir) = live_pdf.parent() else {
        return Ok(result);
    };

    let project_dir = if let Ok(origin) = std::fs::read_to_string(live_dir.join(".origin")) {
        let trimmed = origin.trim();
        if !trimmed.is_empty() {
            PathBuf::from(trimmed)
        } else {
            live_dir
                .parent()
                .ok_or_else(|| "Project directory not found".to_string())?
                .to_path_buf()
        }
    } else {
        live_dir
            .parent()
            .ok_or_else(|| "Project directory not found".to_string())?
            .to_path_buf()
    };

    let output_dir = project_dir.join("output");
    let pdf_dir = output_dir.join("pdf");
    std::fs::create_dir_all(&pdf_dir)
        .map_err(|e| format!("Failed to create output/pdf for promotion: {e}"))?;

    let final_pdf = pdf_dir.join(file_name);
    if live_pdf.exists() {
        move_file_atomic_or_copy(&live_pdf, &final_pdf)
            .map_err(|e| format!("Failed to promote precompiled PDF: {e}"))?;
    }

    if let Some(stem) = live_pdf.file_stem().and_then(|s| s.to_str()) {
        for syn_name in [format!("{stem}.synctex"), format!("{stem}.synctex.gz")] {
            let live_syn = live_dir.join(&syn_name);
            if live_syn.is_file() {
                let syn_dir = output_dir.join("synctex");
                let _ = std::fs::create_dir_all(&syn_dir);
                let _ = move_file_atomic_or_copy(&live_syn, &syn_dir.join(&syn_name));
            }
        }
        let live_log = live_dir.join(format!("{stem}.log"));
        if live_log.is_file() {
            let log_dir = output_dir.join("log");
            let _ = std::fs::create_dir_all(&log_dir);
            let _ = std::fs::copy(&live_log, log_dir.join(format!("{stem}.log")));
        }
        let aux_dir = output_dir.join("auxiliary");
        let _ = std::fs::create_dir_all(&aux_dir);
        for ext in AUX_EXTENSIONS {
            let live_aux = live_dir.join(format!("{stem}.{ext}"));
            if live_aux.is_file() {
                let _ = std::fs::copy(&live_aux, aux_dir.join(format!("{stem}.{ext}")));
            }
        }
        for rel_aux in {
            let mut rels = Vec::new();
            collect_files_recursive_sync(live_dir, live_dir, &mut rels);
            rels
        } {
            if rel_aux.extension().and_then(|e| e.to_str()) == Some("aux") {
                let dst = aux_dir.join(&rel_aux);
                if let Some(p) = dst.parent() {
                    let _ = std::fs::create_dir_all(p);
                }
                let _ = std::fs::copy(live_dir.join(&rel_aux), dst);
            }
        }
        for ext in CLEANABLE_AUX_EXTENSIONS {
            let old = project_dir.join(format!("{stem}.{ext}"));
            if old.is_file() {
                let _ = std::fs::remove_file(&old);
            }
        }
        let old_pdf = project_dir.join(file_name);
        if old_pdf.is_file() {
            let _ = std::fs::remove_file(&old_pdf);
        }
    }

    result.pdf_path = Some(final_pdf);
    Ok(result)
}

/// Promotes a staged live build into `<project_dir>/output/` and immediately populates metadata,
/// SyncTeX target, and visible page textures (in ~15-25 ms using in-process Poppler+Cairo).
pub async fn finalize_promoted_live_result(
    result: CompileResult,
    tex_path: PathBuf,
    sync_line: usize,
    fallback_page: usize,
    target_width_px: u32,
) -> Result<CompileResult, String> {
    let mut promoted = promote_staged_live_result(result)?;
    if !promoted.success {
        return Ok(promoted);
    }
    let Some(pdf) = promoted.pdf_path.clone() else {
        return Ok(promoted);
    };

    match pdf_metadata(&pdf).await {
        Ok((pages_count, aspect, width_pts, height_pts)) if pages_count > 0 => {
            let sync_target =
                synctex_forward_search(&tex_path, &pdf, sync_line, height_pts, pages_count).await;
            let anchor_page = sync_target
                .map(|t| t.page)
                .unwrap_or(fallback_page)
                .clamp(1, pages_count);
            let start = anchor_page.saturating_sub(1).max(1);
            let end = (anchor_page + 1).min(pages_count);
            let to_render: Vec<usize> = (start..=end).collect();
            let target_h = ((target_width_px as f32) * aspect).round().max(100.0) as u32;

            promoted.total_pages = pages_count;
            promoted.page_aspect_ratio = aspect;
            promoted.page_width_pts = width_pts;
            promoted.page_height_pts = height_pts;
            promoted.sync_target = sync_target;

            match render_pages_parallel(pdf, to_render, target_width_px, target_h).await {
                Ok(rendered) => {
                    promoted.initial_pages = rendered;
                    promoted.preview_note = None;
                }
                Err(err) => {
                    promoted.initial_pages.clear();
                    promoted.preview_note = Some(err);
                }
            }
        }
        Ok(_) => {}
        Err(err) => {
            promoted.preview_note = Some(err);
        }
    }

    Ok(promoted)
}

/// Reads a `pdflatex` `.log` file tolerating invalid UTF-8 sequences (e.g., when pdfTeX
/// hard-wraps a log line at 79 bytes in the middle of a multi-byte accented UTF-8 character).
async fn read_log_lossy(path: &Path) -> Option<String> {
    tokio::fs::read(path)
        .await
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn log_requests_rerun(log: &str) -> bool {
    log.contains("Rerun to get")
        || log.contains("Label(s) may have changed")
        || log.contains("Table widths have changed")
        || (log.contains("No file ") && (log.contains(".toc.") || log.contains(".aux.")))
}

fn append_tex_failure_logs(
    log_text: &mut String,
    engine_name: &str,
    raw_log: Option<&str>,
    stdout: &str,
    stderr: &str,
    diagnostics: &mut Vec<CompileDiagnostic>,
) {
    let combined = match raw_log {
        Some(r) => format!("{r}\n{stdout}"),
        None => stdout.to_string(),
    };
    let parsed = match raw_log {
        Some(r) => {
            let from_log = parse_diagnostics(r);
            if from_log.is_empty() {
                parse_diagnostics(stdout)
            } else {
                from_log
            }
        }
        None => parse_diagnostics(stdout),
    };
    diagnostics.extend(parsed);

    if let Some(hint) = diagnose_missing_packages(&combined) {
        log_text.push_str(&hint);
        log_text.push_str("\n\n");
    }
    if let Some(r) = raw_log {
        let extracted = extract_errors(r);
        if !extracted.is_empty() {
            log_text.push_str(&format!("=== Errors detected by {engine_name} ===\n"));
            log_text.push_str(&extracted);
            log_text.push_str("\n\n");
        }
        log_text.push_str(&format!("=== Full {engine_name} log ===\n"));
        log_text.push_str(r.trim());
        log_text.push('\n');
    } else if !stdout.trim().is_empty() {
        log_text.push_str(stdout.trim());
        log_text.push('\n');
    }
    if !stderr.trim().is_empty() {
        log_text.push_str(stderr.trim());
        log_text.push('\n');
    }
}

fn log_needs_bibliography(log: &str, stem: &str) -> bool {
    let missing_bbl = format!("No file {stem}.bbl.");
    log.contains(&missing_bbl)
        || log.contains("Citation `")
        || log.contains("Citation '")
        || log.contains("Please (re)run Biber")
        || log.contains("Please (re)run BibTeX")
}

pub async fn compile_with_recipe(
    tex_path: PathBuf,
    master_override: Option<PathBuf>,
    recipe: CompileRecipe,
    shell_escape: bool,
    sync_line: usize,
    fallback_page: usize,
    target_width_px: u32,
) -> Result<CompileResult, String> {
    let started = Instant::now();

    let origin_source = read_log_lossy(&tex_path).await.unwrap_or_default();
    let magic = parse_magic_comments(&origin_source);
    let compile_tex_path = if magic.root.is_some() {
        resolve_root_path(&tex_path, &magic)
    } else if let Some(master) = master_override.filter(|p| p.is_file()) {
        std::fs::canonicalize(&master).unwrap_or(master)
    } else {
        tex_path.clone()
    };
    let effective_recipe = effective_recipe_with_magic(&recipe, &magic);

    let tex_parent = compile_tex_path
        .parent()
        .ok_or_else(|| "Could not determine file directory".to_string())?;
    let (project_dir, is_diff_build) = detect_output_project_root(tex_parent);
    let output_dir = project_dir.join("output");
    let live_dir = live_dir_for(&project_dir);
    let stage_dir = live_dir.join("stage");

    let file_name = compile_tex_path
        .file_name()
        .ok_or_else(|| "Invalid file name".to_string())?;

    let stem = compile_tex_path
        .file_stem()
        .ok_or_else(|| "Invalid file stem".to_string())?
        .to_string_lossy()
        .to_string();

    prepare_stage_dir(&project_dir, &output_dir, &stage_dir)
        .map_err(|e| format!("Failed to prepare build staging area: {e}"))?;

    let tex_arg = if is_diff_build {
        to_tex_slash_path(&compile_tex_path)
    } else {
        file_name.to_string_lossy().into_owned()
    };
    let search_dirs: Vec<&Path> = if is_diff_build {
        vec![project_dir.as_path(), tex_parent]
    } else {
        vec![project_dir.as_path()]
    };

    let steps = if effective_recipe.steps.is_empty() {
        vec![RecipeStep::PdfLatex]
    } else {
        effective_recipe.steps.clone()
    };
    let is_single_tex_pass = steps.len() == 1
        && matches!(
            &steps[0],
            RecipeStep::PdfLatex | RecipeStep::LuaLatex | RecipeStep::XeLatex
        );

    let body_tex_path = live_dir.join(format!("{stem}_body.tex"));
    let body_tex_str = to_tex_slash_path(&body_tex_path);
    let mut prepared_fmt: Option<Option<String>> = None;
    let mut last_used_body_path: Option<PathBuf> = None;

    let log_file = stage_dir.join(format!("{stem}.log"));
    let blg_file = stage_dir.join(format!("{stem}.blg"));
    let mut diagnostics = Vec::new();
    let mut log_text = String::new();
    if compile_tex_path != tex_path {
        log_text.push_str(&format!(
            "=== Active !TeX root: {} ===\n",
            compile_tex_path.display()
        ));
    }

    let mut pipeline_ok = true;
    let total_steps = steps.len();

    for (idx, step) in steps.iter().enumerate() {
        if !log_text.is_empty() && !log_text.ends_with('\n') {
            log_text.push('\n');
        }
        log_text.push_str(&format!(
            "=== [{}/{}] {} ===\n",
            idx + 1,
            total_steps,
            step.label()
        ));

        match step {
            RecipeStep::PdfLatex => {
                let fmt_opt = if shell_escape {
                    None
                } else {
                    if prepared_fmt.is_none() {
                        let root_src = read_log_lossy(&compile_tex_path).await;
                        let computed = match root_src
                            .as_deref()
                            .and_then(split_preamble_and_body)
                        {
                            Some((preamble, body)) => {
                                if !preamble_supports_fmt(&preamble)
                                    || tokio::fs::create_dir_all(&live_dir).await.is_err()
                                {
                                    None
                                } else {
                                    let canon_parent = std::fs::canonicalize(&project_dir)
                                        .unwrap_or_else(|_| project_dir.clone());
                                    let _ = tokio::fs::write(
                                        live_dir.join(".origin"),
                                        canon_parent.to_string_lossy().as_bytes(),
                                    )
                                    .await;
                                    match ensure_preamble_fmt(&project_dir, &live_dir, &preamble).await {
                                        Some(fmt_name) => {
                                            if tokio::fs::write(&body_tex_path, body).await.is_ok() {
                                                Some(fmt_name)
                                            } else {
                                                None
                                            }
                                        }
                                        None => None,
                                    }
                                }
                            }
                            None => None,
                        };
                        prepared_fmt = Some(computed);
                    }
                    prepared_fmt.as_ref().and_then(|o| o.as_ref()).cloned()
                };

                let mut output = match &fmt_opt {
                    Some(fmt) => {
                        last_used_body_path = Some(body_tex_path.clone());
                        run_pdflatex_with_fmt(
                            &project_dir,
                            &stage_dir,
                            &search_dirs,
                            &live_dir,
                            fmt,
                            &stem,
                            &body_tex_str,
                        )
                        .await?
                    }
                    None => {
                        last_used_body_path = None;
                        run_tex_engine_pass(
                            "pdflatex",
                            &project_dir,
                            &stage_dir,
                            &search_dirs,
                            &tex_arg,
                            None,
                            shell_escape,
                        )
                        .await?
                    }
                };

                if is_single_tex_pass && output.status.success() {
                    if let Some(pass1_log) = read_log_lossy(&log_file).await {
                        let mut did_auto_bib = false;
                        if log_needs_bibliography(&pass1_log, &stem) {
                            let bcf_path = stage_dir.join(format!("{stem}.bcf"));
                            let aux_path = stage_dir.join(format!("{stem}.aux"));
                            if bcf_path.exists() {
                                if let Ok(bib_out) =
                                    run_biber_step(&project_dir, &stage_dir, &search_dirs, &stem)
                                        .await
                                {
                                    if bib_out.status.success() {
                                        log_text.push_str("=== [auto] Biber ===\n");
                                        did_auto_bib = true;
                                    }
                                }
                            } else if let Some(aux_txt) = read_log_lossy(&aux_path).await {
                                if aux_txt.contains("\\bibdata{") && aux_txt.contains("\\citation{")
                                {
                                    if let Ok(bib_out) =
                                        run_bibtex_step(&stage_dir, &search_dirs, &stem).await
                                    {
                                        if bib_out.status.success() {
                                            log_text.push_str("=== [auto] BibTeX ===\n");
                                            did_auto_bib = true;
                                        }
                                    }
                                }
                            }
                        }

                        if did_auto_bib {
                            for _ in 0..2 {
                                output = match &fmt_opt {
                                    Some(fmt) => {
                                        run_pdflatex_with_fmt(
                                            &project_dir,
                                            &stage_dir,
                                            &search_dirs,
                                            &live_dir,
                                            fmt,
                                            &stem,
                                            &body_tex_str,
                                        )
                                        .await?
                                    }
                                    None => {
                                        run_tex_engine_pass(
                                            "pdflatex",
                                            &project_dir,
                                            &stage_dir,
                                            &search_dirs,
                                            &tex_arg,
                                            None,
                                            shell_escape,
                                        )
                                        .await?
                                    }
                                };
                                if !output.status.success() {
                                    break;
                                }
                            }
                        } else if log_requests_rerun(&pass1_log) {
                            output = match &fmt_opt {
                                Some(fmt) => {
                                    run_pdflatex_with_fmt(
                                        &project_dir,
                                        &stage_dir,
                                        &search_dirs,
                                        &live_dir,
                                        fmt,
                                        &stem,
                                        &body_tex_str,
                                    )
                                    .await?
                                }
                                None => {
                                    run_tex_engine_pass(
                                        "pdflatex",
                                        &project_dir,
                                        &stage_dir,
                                        &search_dirs,
                                        &tex_arg,
                                        None,
                                        shell_escape,
                                    )
                                    .await?
                                }
                            };
                        }
                    }
                }

                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                if output.status.success() {
                    if !stdout.trim().is_empty() {
                        log_text.push_str(stdout.trim());
                        log_text.push('\n');
                    }
                } else {
                    let raw_log = read_log_lossy(&log_file).await;
                    append_tex_failure_logs(
                        &mut log_text,
                        "pdflatex",
                        raw_log.as_deref(),
                        &stdout,
                        &stderr,
                        &mut diagnostics,
                    );
                    pipeline_ok = false;
                    break;
                }
            }
            RecipeStep::LuaLatex | RecipeStep::XeLatex => {
                last_used_body_path = None;
                let engine = if *step == RecipeStep::LuaLatex {
                    "lualatex"
                } else {
                    "xelatex"
                };
                let mut output = run_tex_engine_pass(
                    engine,
                    &project_dir,
                    &stage_dir,
                    &search_dirs,
                    &tex_arg,
                    None,
                    shell_escape,
                )
                .await?;
                if is_single_tex_pass && output.status.success() {
                    if let Some(pass1_log) = read_log_lossy(&log_file).await {
                        if log_requests_rerun(&pass1_log) {
                            output = run_tex_engine_pass(
                                engine,
                                &project_dir,
                                &stage_dir,
                                &search_dirs,
                                &tex_arg,
                                None,
                                shell_escape,
                            )
                            .await?;
                        }
                    }
                }

                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                if output.status.success() {
                    if !stdout.trim().is_empty() {
                        log_text.push_str(stdout.trim());
                        log_text.push('\n');
                    }
                } else {
                    let raw_log = read_log_lossy(&log_file).await;
                    append_tex_failure_logs(
                        &mut log_text,
                        engine,
                        raw_log.as_deref(),
                        &stdout,
                        &stderr,
                        &mut diagnostics,
                    );
                    pipeline_ok = false;
                    break;
                }
            }
            RecipeStep::BibTex => {
                let output = run_bibtex_step(&stage_dir, &search_dirs, &stem).await?;
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                let blg_raw = read_log_lossy(&blg_file).await.unwrap_or_default();
                let combined_bib = if stdout.trim().is_empty() {
                    blg_raw.clone()
                } else {
                    stdout.to_string()
                };

                if !combined_bib.trim().is_empty() {
                    log_text.push_str(combined_bib.trim());
                    log_text.push('\n');
                }
                if !stderr.trim().is_empty() {
                    log_text.push_str(stderr.trim());
                    log_text.push('\n');
                }

                if !output.status.success() {
                    let only_missing_bib = (combined_bib.contains("I found no \\citation commands")
                        || combined_bib.contains("I found no \\bibdata command")
                        || combined_bib.contains("I found no \\bibstyle command"))
                        && !combined_bib.contains("error message");
                    if only_missing_bib {
                        log_text.push_str(
                            "(Note: no citations or \\bibliography found in document — BibTeX step skipped.)\n",
                        );
                    } else {
                        diagnostics.push(CompileDiagnostic {
                            line: None,
                            title: "BibTeX bibliography error".to_string(),
                            explanation: "Check your .bib files, \\cite{...} keys, and \\bibliographystyle{...}.".to_string(),
                            raw_excerpt: combined_bib
                                .lines()
                                .take(8)
                                .collect::<Vec<_>>()
                                .join("\n"),
                        });
                        pipeline_ok = false;
                        break;
                    }
                }
            }
            RecipeStep::Biber => {
                let output =
                    run_biber_step(&project_dir, &stage_dir, &search_dirs, &stem).await?;
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                if !stdout.trim().is_empty() {
                    log_text.push_str(stdout.trim());
                    log_text.push('\n');
                }
                if !stderr.trim().is_empty() {
                    log_text.push_str(stderr.trim());
                    log_text.push('\n');
                }

                if !output.status.success() {
                    let combined_biber = format!("{stdout}\n{stderr}");
                    let title = if combined_biber.contains(".bcf")
                        && combined_biber.contains("not found")
                    {
                        "Biber: .bcf file not found (use \\usepackage{biblatex})".to_string()
                    } else {
                        "Biber bibliography error".to_string()
                    };
                    diagnostics.push(CompileDiagnostic {
                        line: None,
                        title,
                        explanation: "Make sure your preamble uses biblatex and your .bib file is valid without syntax errors.".to_string(),
                        raw_excerpt: combined_biber
                            .lines()
                            .take(8)
                            .collect::<Vec<_>>()
                            .join("\n"),
                    });
                    pipeline_ok = false;
                    break;
                }
            }
            RecipeStep::MakeGlossaries => {
                let output = run_makeglossaries_step(&project_dir, &stage_dir, &stem).await?;
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                if !stdout.trim().is_empty() {
                    log_text.push_str(stdout.trim());
                    log_text.push('\n');
                }
                if !stderr.trim().is_empty() {
                    log_text.push_str(stderr.trim());
                    log_text.push('\n');
                }
                if !output.status.success() {
                    let combined = format!("{stdout}\n{stderr}");
                    if combined.contains("doesn't have a .glo file")
                        || combined.contains("Nothing to do")
                    {
                        log_text.push_str("(No active glossary found — step skipped.)\n");
                    } else {
                        diagnostics.push(CompileDiagnostic {
                            line: None,
                            title: "makeglossaries error".to_string(),
                            explanation:
                                "Check \\newglossaryentry / \\makeglossaries entries in your document."
                                    .to_string(),
                            raw_excerpt: combined.lines().take(6).collect::<Vec<_>>().join("\n"),
                        });
                        pipeline_ok = false;
                        break;
                    }
                }
            }
            RecipeStep::MakeIndex => {
                let idx_path = stage_dir.join(format!("{stem}.idx"));
                if !idx_path.exists() {
                    log_text.push_str("(No .idx file found — MakeIndex step skipped.)\n");
                    continue;
                }
                let output = run_makeindex_step(&stage_dir, &stem).await?;
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                if !stdout.trim().is_empty() {
                    log_text.push_str(stdout.trim());
                    log_text.push('\n');
                }
                if !stderr.trim().is_empty() {
                    log_text.push_str(stderr.trim());
                    log_text.push('\n');
                }
                if !output.status.success() {
                    diagnostics.push(CompileDiagnostic {
                        line: None,
                        title: "MakeIndex error".to_string(),
                        explanation: "Check \\makeindex / \\index{} commands in your source."
                            .to_string(),
                        raw_excerpt: format!("{stdout}\n{stderr}")
                            .lines()
                            .take(6)
                            .collect::<Vec<_>>()
                            .join("\n"),
                    });
                    pipeline_ok = false;
                    break;
                }
            }
            RecipeStep::LatexMkPdf | RecipeStep::LatexMkLua | RecipeStep::LatexMkXe => {
                last_used_body_path = None;
                let flag = match step {
                    RecipeStep::LatexMkLua => "-lualatex",
                    RecipeStep::LatexMkXe => "-xelatex",
                    _ => "-pdf",
                };
                let output = run_latexmk_step(
                    flag,
                    &project_dir,
                    &stage_dir,
                    &search_dirs,
                    &tex_arg,
                    shell_escape,
                )
                .await?;
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                if output.status.success() {
                    if !stdout.trim().is_empty() {
                        log_text.push_str(stdout.trim());
                        log_text.push('\n');
                    }
                } else {
                    let raw_log = read_log_lossy(&log_file).await;
                    append_tex_failure_logs(
                        &mut log_text,
                        "latexmk",
                        raw_log.as_deref(),
                        &stdout,
                        &stderr,
                        &mut diagnostics,
                    );
                    pipeline_ok = false;
                    break;
                }
            }
            RecipeStep::Custom { program, args } => {
                last_used_body_path = None;
                let rerun_if_requested =
                    steps.len() == 1 && args.trim().is_empty();
                let mut output = run_custom_command_step(
                    program,
                    args,
                    &project_dir,
                    &stage_dir,
                    &search_dirs,
                    &tex_arg,
                    &stem,
                    None,
                    shell_escape,
                )
                .await?;
                if rerun_if_requested && output.status.success() {
                    if let Some(pass1_log) = read_log_lossy(&log_file).await {
                        if log_requests_rerun(&pass1_log) {
                            output = run_custom_command_step(
                                program,
                                args,
                                &project_dir,
                                &stage_dir,
                                &search_dirs,
                                &tex_arg,
                                &stem,
                                None,
                                shell_escape,
                            )
                            .await?;
                        }
                    }
                }
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                if output.status.success() {
                    if !stdout.trim().is_empty() {
                        log_text.push_str(stdout.trim());
                        log_text.push('\n');
                    }
                } else {
                    let raw_log = read_log_lossy(&log_file).await;
                    append_tex_failure_logs(
                        &mut log_text,
                        program,
                        raw_log.as_deref(),
                        &stdout,
                        &stderr,
                        &mut diagnostics,
                    );
                    pipeline_ok = false;
                    break;
                }
            }
        }
    }

    if pipeline_ok {
        organize_stage_into_output_dirs(&project_dir, &stage_dir, &output_dir, &stem);
    } else {
        for log_name in [format!("{stem}.log"), format!("{stem}.blg")] {
            let staged_log = stage_dir.join(&log_name);
            if staged_log.is_file() {
                let log_dir = output_dir.join("log");
                let _ = std::fs::create_dir_all(&log_dir);
                let _ = move_file_atomic_or_copy(&staged_log, &log_dir.join(&log_name));
            }
        }
    }
    let _ = tokio::fs::remove_dir_all(&stage_dir).await;

    let sync_tex_path: &Path = if compile_tex_path != tex_path {
        tex_path.as_path()
    } else if let Some(ref body) = last_used_body_path {
        body.as_path()
    } else {
        compile_tex_path.as_path()
    };

    let pdf_candidate = output_dir.join("pdf").join(format!("{stem}.pdf"));
    let pdf_path = if pipeline_ok && pdf_candidate.exists() {
        Some(pdf_candidate)
    } else {
        None
    };

    let mut sync_target = None;
    let (
        total_pages,
        page_aspect_ratio,
        page_width_pts,
        page_height_pts,
        initial_pages,
        preview_note,
    ) = match &pdf_path {
        Some(pdf) => match pdf_metadata(pdf).await {
            Ok((pages_count, aspect, width_pts, height_pts)) if pages_count > 0 => {
                sync_target =
                    synctex_forward_search(sync_tex_path, pdf, sync_line, height_pts, pages_count)
                        .await;
                let anchor_page = sync_target
                    .map(|t| t.page)
                    .unwrap_or(fallback_page)
                    .clamp(1, pages_count);
                let start = anchor_page.saturating_sub(1).max(1);
                let end = (anchor_page + 1).min(pages_count);
                let to_render: Vec<usize> = (start..=end).collect();
                let target_h = ((target_width_px as f32) * aspect).round().max(100.0) as u32;
                match render_pages_parallel(pdf.clone(), to_render, target_width_px, target_h).await
                {
                    Ok(rendered) => (pages_count, aspect, width_pts, height_pts, rendered, None),
                    Err(err) => (
                        pages_count,
                        aspect,
                        width_pts,
                        height_pts,
                        Vec::new(),
                        Some(err),
                    ),
                }
            }
            Ok(_) => (0, 1.4142, 595.28, 841.89, Vec::new(), None),
            Err(err) => (0, 1.4142, 595.28, 841.89, Vec::new(), Some(err)),
        },
        None => (0, 1.4142, 595.28, 841.89, Vec::new(), None),
    };

    Ok(CompileResult {
        success: pipeline_ok,
        pdf_path,
        total_pages,
        page_aspect_ratio,
        page_width_pts,
        page_height_pts,
        initial_pages,
        sync_target,
        diagnostics,
        preview_note,
        log: if log_text.trim().is_empty() {
            "Compilation completed with no output.".to_string()
        } else {
            log_text
        },
        elapsed_secs: started.elapsed().as_secs_f32(),
    })
}

/// Forward SyncTeX search: maps a 1-based line in `tex_path` to `(page, v_ratio)` in `pdf_path`.
/// Automatically checks staged live/body files in `live_dir_for(parent)` when compiled
/// with precompiled `.fmt` or shadow live compilation.
pub async fn synctex_forward_search(
    tex_path: &Path,
    pdf_path: &Path,
    line_1based: usize,
    page_height_pts: f32,
    total_pages: usize,
) -> Option<PdfSyncTarget> {
    if let Some(hit) =
        synctex_forward_query(tex_path, pdf_path, line_1based, page_height_pts, total_pages).await
    {
        return Some(hit);
    }
    let parent = tex_path.parent()?;
    let live_dir = live_dir_for(parent);
    if let Some(stem) = tex_path.file_stem().and_then(|s| s.to_str()) {
        let body_candidate = live_dir.join(format!("{stem}_body.tex"));
        if body_candidate != tex_path && body_candidate.exists() {
            if let Some(hit) = synctex_forward_query(
                &body_candidate,
                pdf_path,
                line_1based,
                page_height_pts,
                total_pages,
            )
            .await
            {
                return Some(hit);
            }
        }
    }
    let file_name = tex_path.file_name()?;
    let live_candidate = live_dir.join(file_name);
    if live_candidate != tex_path && live_candidate.exists() {
        return synctex_forward_query(
            &live_candidate,
            pdf_path,
            line_1based,
            page_height_pts,
            total_pages,
        )
        .await;
    }
    None
}

async fn synctex_forward_query(
    tex_path: &Path,
    pdf_path: &Path,
    line_1based: usize,
    page_height_pts: f32,
    total_pages: usize,
) -> Option<PdfSyncTarget> {
    let (proj_opt, syn_dir_opt) = pdf_project_and_synctex_dirs(pdf_path);
    let parent = proj_opt.as_deref().or_else(|| tex_path.parent())?;
    let input_spec = format!("{}:1:{}", line_1based.max(1), tex_path.display());

    let mut cmd = Command::new("synctex");
    hide_console_window(&mut cmd);
    cmd.current_dir(parent)
        .args(["view", "-i", &input_spec, "-o"])
        .arg(pdf_path);
    if let Some(ref syn_dir) = syn_dir_opt {
        if syn_dir.is_dir() {
            cmd.arg("-d").arg(syn_dir);
        }
    }
    let out = cmd.output().await.ok()?;

    if !out.status.success() {
        return None;
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut page: Option<usize> = None;
    let mut v_pts: Option<f32> = None;

    for line in stdout.lines() {
        if page.is_none() {
            if let Some(rest) = line.strip_prefix("Page:") {
                if let Ok(p) = rest.trim().parse::<usize>() {
                    if p >= 1 && p <= total_pages {
                        page = Some(p);
                    }
                }
            }
        } else if v_pts.is_none() {
            if let Some(rest) = line.strip_prefix("v:") {
                if let Ok(v) = rest.trim().parse::<f32>() {
                    v_pts = Some(v);
                    break;
                }
            }
        }
    }

    let page = page?;
    let v_ratio = v_pts
        .map(|v| (v / page_height_pts.max(100.0)).clamp(0.0, 1.0))
        .unwrap_or(0.0);

    Some(PdfSyncTarget { page, v_ratio })
}

/// Maps shadow live/body or isolated wrapper `.tex` paths back to the real source `.tex` file
/// so reverse SyncTeX always opens the user's actual file.
fn remap_live_tex_path(path: PathBuf) -> PathBuf {
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return path;
    };
    let Some(parent) = path.parent() else {
        return path;
    };

    if let Ok(target) = std::fs::read_to_string(parent.join(".iso_target")) {
        let trimmed = target.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.exists() {
                return candidate;
            }
        }
    }

    // Shadow live/cache directory (`/dev/shm/feathertex_live_...` or temp dir) with `.origin`
    if let Ok(origin) = std::fs::read_to_string(parent.join(".origin")) {
        let trimmed = origin.trim();
        if !trimmed.is_empty() {
            let mapped_name = if let Some(stem) = file_name.strip_suffix("_body.tex") {
                format!("{stem}.tex")
            } else {
                file_name.to_string()
            };
            let candidate = Path::new(trimmed).join(&mapped_name);
            if candidate.exists() {
                return candidate;
            }
        }
    }

    path
}

fn is_user_tex_source(path: &Path) -> bool {
    let raw = path.to_string_lossy().to_ascii_lowercase();
    if raw.contains("texmf-dist") || raw.contains("texmf-texlive") || raw.contains("miktex") {
        return false;
    }
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => matches!(
            ext.to_ascii_lowercase().as_str(),
            "tex" | "ltx" | "dtx" | "rnw"
        ),
        None => true,
    }
}

fn finalize_reverse_sync_path(raw_path: PathBuf, base_dir: Option<&Path>) -> PathBuf {
    let anchored = if !raw_path.is_absolute() {
        match base_dir {
            Some(dir) => dir.join(&raw_path),
            None => raw_path,
        }
    } else {
        raw_path
    };
    let remapped = remap_live_tex_path(anchored);
    let canon = std::fs::canonicalize(&remapped).unwrap_or(remapped);
    remap_live_tex_path(canon)
}

fn locate_uncompressed_synctex(pdf_path: &Path, syn_dir: Option<&Path>) -> Option<PathBuf> {
    let stem = pdf_path.file_stem()?.to_str()?;
    let mut candidates = Vec::new();
    if let Some(dir) = syn_dir {
        candidates.push(dir.join(format!("{stem}.synctex")));
    }
    if let Some(pdf_dir) = pdf_path.parent() {
        candidates.push(pdf_dir.join(format!("{stem}.synctex")));
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn parse_synctex_coords(
    rest: &str,
) -> Option<(u32, usize, f64, f64, Option<(f64, Option<(f64, f64)>)>)> {
    // Format: `<tag>,<line>:<h>,<v>[:<W>[,<H>,<D>]]`
    let mut colon_parts = rest.splitn(3, ':');
    let head = colon_parts.next()?;
    let pos_str = colon_parts.next()?;
    let size_opt = colon_parts.next();

    let (tag_str, line_str) = head.split_once(',')?;
    let tag = tag_str.trim().parse::<u32>().ok()?;
    let line = line_str.split(',').next()?.trim().parse::<usize>().ok()?;

    let (h_str, v_str) = pos_str.split_once(',')?;
    let h = h_str.trim().parse::<f64>().ok()?;
    let v = v_str.trim().parse::<f64>().ok()?;

    let dims = if let Some(size_str) = size_opt {
        let mut nums = size_str.split(',');
        if let Some(w) = nums.next().and_then(|s| s.trim().parse::<f64>().ok()) {
            let hd = match (
                nums.next().and_then(|s| s.trim().parse::<f64>().ok()),
                nums.next().and_then(|s| s.trim().parse::<f64>().ok()),
            ) {
                (Some(hh), Some(dd)) => Some((hh, dd)),
                _ => None,
            };
            Some((w, hd))
        } else {
            None
        }
    } else {
        None
    };

    Some((tag, line.max(1), h, v, dims))
}

fn reverse_search_synctex_content(
    synctex_text: &str,
    target_page: usize,
    x_pts: f32,
    y_pts: f32,
    base_dir: Option<&Path>,
) -> Option<ReverseSyncResult> {
    let mut inputs: std::collections::HashMap<u32, (PathBuf, bool)> =
        std::collections::HashMap::new();
    let mut mag: f64 = 1000.0;
    let mut unit: f64 = 1.0;
    let mut x_off: f64 = 0.0;
    let mut y_off: f64 = 0.0;

    let mut in_content = false;
    let mut current_page: Option<usize> = None;

    // Candidate tuple: (dist_bp, is_outer_vbox, area_bp2, tag, line)
    let mut best_user: Option<(f64, bool, f64, u32, usize)> = None;
    let mut best_any: Option<(f64, bool, f64, u32, usize)> = None;

    let px = x_pts.max(0.0) as f64;
    let py = y_pts.max(0.0) as f64;
    let page_wanted = target_page.max(1);

    for raw_line in synctex_text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if !in_content {
            if line == "Content:" {
                in_content = true;
                continue;
            }
            if let Some(rest) = line.strip_prefix("Input:") {
                if let Some((tag_s, path_s)) = rest.split_once(':') {
                    if let Ok(tag) = tag_s.trim().parse::<u32>() {
                        let resolved = finalize_reverse_sync_path(PathBuf::from(path_s.trim()), base_dir);
                        let is_user = is_user_tex_source(&resolved);
                        inputs.insert(tag, (resolved, is_user));
                    }
                }
            } else if let Some(v) = line.strip_prefix("Magnification:") {
                if let Ok(m) = v.trim().parse::<f64>() {
                    if m > 0.0 {
                        mag = m;
                    }
                }
            } else if let Some(v) = line.strip_prefix("Unit:") {
                if let Ok(u) = v.trim().parse::<f64>() {
                    if u > 0.0 {
                        unit = u;
                    }
                }
            } else if let Some(v) = line.strip_prefix("X Offset:") {
                if let Ok(x) = v.trim().parse::<f64>() {
                    x_off = x;
                }
            } else if let Some(v) = line.strip_prefix("Y Offset:") {
                if let Ok(y) = v.trim().parse::<f64>() {
                    y_off = y;
                }
            }
            continue;
        }

        if let Some(page_s) = line.strip_prefix('{') {
            if let Ok(p) = page_s.trim().parse::<usize>() {
                current_page = Some(p);
            }
            continue;
        }
        if line.starts_with('}') {
            if current_page == Some(page_wanted) {
                break;
            }
            current_page = None;
            continue;
        }
        if current_page != Some(page_wanted) {
            continue;
        }

        let Some(first) = line.bytes().next() else {
            continue;
        };
        if !matches!(first, b'(' | b'[' | b'h' | b'v' | b'x' | b'k' | b'g' | b'$') {
            continue;
        }
        let Some((tag, src_line, h_raw, v_raw, dims)) = parse_synctex_coords(&line[1..]) else {
            continue;
        };
        let Some((_, is_user)) = inputs.get(&tag) else {
            continue;
        };

        let scale = unit * (mag / 1000.0) / 65781.76;
        let h = (h_raw - x_off) * scale;
        let v = (v_raw - y_off) * scale;

        let (dist, area) = match dims {
            Some((w_raw, Some((hh_raw, dd_raw)))) => {
                let w = (w_raw * scale).max(0.0);
                let hh = (hh_raw * scale).max(0.0);
                let dd = (dd_raw * scale).max(0.0);
                let dx = if px < h {
                    h - px
                } else if px > h + w {
                    px - (h + w)
                } else {
                    0.0
                };
                let min_y = v - hh;
                let max_y = v + dd;
                let dy = if py < min_y {
                    min_y - py
                } else if py > max_y {
                    py - max_y
                } else {
                    0.0
                };
                (dx.hypot(dy), w * (hh + dd))
            }
            Some((w_raw, None)) => {
                let w = (w_raw * scale).max(0.0);
                let dx = if px < h {
                    h - px
                } else if px > h + w {
                    px - (h + w)
                } else {
                    0.0
                };
                let dy = (py - v).abs();
                (dx.hypot(dy), w * 10.0)
            }
            None => ((px - h).hypot(py - v), 0.0),
        };

        let is_outer_vbox = first == b'[';
        let cand = (dist, is_outer_vbox, area, tag, src_line);
        let better_than = |cur: &(f64, bool, f64, u32, usize)| {
            cand.0 + 0.01 < cur.0
                || ((cand.0 - cur.0).abs() <= 0.01
                    && ((cand.1 != cur.1 && !cand.1) || (cand.1 == cur.1 && cand.2 < cur.2)))
        };

        if *is_user && best_user.as_ref().is_none_or(better_than) {
            best_user = Some(cand);
        }
        if best_any.as_ref().is_none_or(better_than) {
            best_any = Some(cand);
        }
    }

    let chosen = best_user.or(best_any)?;
    let (file_path, _) = inputs.get(&chosen.3)?;
    Some(ReverseSyncResult {
        file_path: file_path.clone(),
        line: chosen.4.max(1),
    })
}

/// Reverse SyncTeX search: maps a clicked `(page, x_pts, y_pts)` in `pdf_path` back to
/// the originating `.tex` file and 1-based line number.
pub async fn synctex_reverse_search(
    pdf_path: &Path,
    page: usize,
    x_pts: f32,
    y_pts: f32,
) -> Option<ReverseSyncResult> {
    let spec = format!(
        "{}:{:.2}:{:.2}:{}",
        page.max(1),
        x_pts.max(0.0),
        y_pts.max(0.0),
        pdf_path.display()
    );

    let (proj_opt, syn_dir_opt) = pdf_project_and_synctex_dirs(pdf_path);

    let mut cli_res: Option<ReverseSyncResult> = None;
    for use_syn_dir in [true, false] {
        let mut cmd = Command::new("synctex");
        hide_console_window(&mut cmd);
        if let Some(ref work_dir) = proj_opt {
            cmd.current_dir(work_dir);
        }
        cmd.args(["edit", "-o", &spec]);
        if use_syn_dir {
            if let Some(ref syn_dir) = syn_dir_opt {
                if syn_dir.is_dir() {
                    cmd.arg("-d").arg(syn_dir);
                } else {
                    continue;
                }
            } else {
                continue;
            }
        }
        if let Ok(out) = cmd.output().await {
            if out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                if let Some(mut res) = parse_synctex_edit_output(&stdout) {
                    res.file_path =
                        finalize_reverse_sync_path(res.file_path, proj_opt.as_deref());
                    cli_res = Some(res);
                    break;
                }
            }
        }
    }

    if let Some(ref res) = cli_res {
        if is_user_tex_source(&res.file_path) && res.file_path.exists() {
            return cli_res;
        }
    }

    // Fallback for missing `synctex` CLI or macro/formula hits resolving to `.sty`/`.cls`:
    if let Some(syn_path) = locate_uncompressed_synctex(pdf_path, syn_dir_opt.as_deref()) {
        if let Ok(bytes) = tokio::fs::read(&syn_path).await {
            let text = String::from_utf8_lossy(&bytes);
            if let Some(fb) =
                reverse_search_synctex_content(&text, page, x_pts, y_pts, proj_opt.as_deref())
            {
                if is_user_tex_source(&fb.file_path) || cli_res.is_none() {
                    return Some(fb);
                }
            }
        }
    }

    cli_res
}

fn parse_synctex_edit_output(stdout: &str) -> Option<ReverseSyncResult> {
    let mut input: Option<PathBuf> = None;
    let mut line: Option<usize> = None;

    for raw in stdout.lines() {
        if input.is_none() {
            if let Some(rest) = raw.strip_prefix("Input:") {
                let p = rest.trim();
                if !p.is_empty() {
                    input = Some(PathBuf::from(p));
                }
            }
        } else if line.is_none() {
            if let Some(rest) = raw.strip_prefix("Line:") {
                if let Ok(l) = rest.trim().parse::<usize>() {
                    line = Some(l.max(1));
                    break;
                }
            }
        }
    }

    Some(ReverseSyncResult {
        file_path: input?,
        line: line?,
    })
}

/// Parses pdflatex log output into clear, human-readable Italian diagnostics with line numbers.
pub fn parse_diagnostics(raw_log: &str) -> Vec<CompileDiagnostic> {
    let lines: Vec<&str> = raw_log.lines().collect();
    let mut out: Vec<CompileDiagnostic> = Vec::new();
    let mut seen: HashSet<(Option<usize>, String)> = HashSet::new();

    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim_end();

        // Format A: `-file-line-error` in user's .tex -> `./file.tex:42: Undefined control sequence.`
        // Format B: `-file-line-error` in a system .sty/.cls -> `/usr/.../babel.sty:4330: Package babel Error: ...`
        //           (do NOT treat the .sty line number as a line in the user's .tex file!)
        // Format C: classic TeX `! Error message`
        let parsed_entry: Option<(Option<usize>, String, usize)> =
            if let Some((line_no, msg)) = parse_tex_file_line_error(line) {
                Some((Some(line_no), msg.to_string(), i))
            } else if let Some(msg) = parse_package_file_line_error(line) {
                Some((None, msg.to_string(), i))
            } else if let Some(msg) = line.strip_prefix("! ") {
                Some((None, msg.trim().to_string(), i))
            } else {
                None
            };

        if let Some((mut line_no, mut msg, start_idx)) = parsed_entry {
            // Skip generic trailing stop messages if we already captured the actual error.
            if (msg.contains("Emergency stop") || msg.contains("Fatal error occurred"))
                && !out.is_empty()
            {
                i += 1;
                continue;
            }

            // Rejoin wrapped pdflatex error lines (pdflatex wraps log lines at 79 columns, e.g.
            // `Package babel Error: Un\nknown option 'italian'.`).
            let mut look_start = start_idx + 1;
            if start_idx + 1 < lines.len() {
                let next_raw = lines[start_idx + 1].trim_end();
                if line.len() >= 78
                    && !next_raw.is_empty()
                    && !next_raw.starts_with('!')
                    && !next_raw.starts_with("l.")
                    && !next_raw.starts_with('(')
                    && parse_tex_file_line_error(next_raw).is_none()
                    && parse_package_file_line_error(next_raw).is_none()
                {
                    msg.push_str(next_raw);
                    look_start = start_idx + 2;
                }
            }

            // Look ahead for `l.<N> <context>` and offending command.
            // For missing-file prompts (`! LaTeX Error: File ...`), `l.<N>` can appear ~10 lines
            // later after interactive prompt text (`Type X to quit...`, `Enter file name:`).
            let is_from_package = parse_package_file_line_error(line).is_some();
            let look_limit = if msg.contains("not found") { 14 } else { 7 };
            let look_end = (look_start + look_limit).min(lines.len());
            let mut context_lines = Vec::new();
            let mut offending_cmd: Option<String> = None;

            for j in look_start..look_end {
                let next = lines[j].trim();
                if next.starts_with('!') || parse_package_file_line_error(next).is_some() {
                    break;
                }
                if let Some((lno, sub_msg)) = parse_tex_file_line_error(next) {
                    if (sub_msg.contains("Emergency stop") || sub_msg.contains("Fatal error"))
                        && line_no.is_none()
                        && !is_from_package
                    {
                        line_no = Some(lno);
                        continue;
                    }
                    break;
                }
                if next.is_empty() {
                    if msg.contains("not found") && line_no.is_none() {
                        continue;
                    }
                    break;
                }
                if let Some((lno, snippet)) = parse_l_dot_line(next) {
                    if line_no.is_none() && !is_from_package {
                        line_no = Some(lno);
                    }
                    if offending_cmd.is_none() {
                        offending_cmd = extract_last_latex_cmd(snippet);
                    }
                    context_lines.push(next.to_string());
                } else if !next.starts_with("Type ")
                    && !next.starts_with("See the ")
                    && !next.starts_with("For immediate")
                    && !next.starts_with("or enter new name")
                    && !next.starts_with("Enter file name")
                    && !next.starts_with("<read")
                    && context_lines.len() < 3
                {
                    context_lines.push(next.to_string());
                }
            }

            let (title, explanation) = humanize_error(&msg, offending_cmd.as_deref());
            let key = (line_no, title.clone());
            if seen.insert(key) {
                let raw_excerpt = if context_lines.is_empty() {
                    msg
                } else {
                    format!("{msg}\n{}", context_lines.join("\n"))
                };
                out.push(CompileDiagnostic {
                    line: line_no,
                    title,
                    explanation,
                    raw_excerpt,
                });
            }
            i += 1;
        } else {
            i += 1;
        }
    }

    out
}

fn parse_tex_file_line_error(line: &str) -> Option<(usize, &str)> {
    let tex_idx = line.find(".tex:")?;
    let after_tex = &line[tex_idx + ".tex:".len()..];
    let colon = after_tex.find(':')?;
    let line_no: usize = after_tex[..colon].trim().parse().ok()?;
    let msg = after_tex[colon + 1..].trim();
    if msg.is_empty() {
        return None;
    }
    Some((line_no, msg))
}

fn parse_package_file_line_error(line: &str) -> Option<&str> {
    let ext_pos = line
        .find(".sty:")
        .map(|i| i + ".sty:".len())
        .or_else(|| line.find(".cls:").map(|i| i + ".cls:".len()))?;
    let after_ext = &line[ext_pos..];
    let colon = after_ext.find(':')?;
    let _line_no: usize = after_ext[..colon].trim().parse().ok()?;
    let msg = after_ext[colon + 1..].trim();
    if msg.is_empty() {
        return None;
    }
    Some(msg)
}

fn parse_l_dot_line(line: &str) -> Option<(usize, &str)> {
    let rest = line.strip_prefix("l.")?;
    let digits_end = rest
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits_end == 0 {
        return None;
    }
    let line_no: usize = rest[..digits_end].parse().ok()?;
    let snippet = rest[digits_end..].trim();
    Some((line_no, snippet))
}

fn extract_last_latex_cmd(snippet: &str) -> Option<String> {
    let pos = snippet.rfind('\\')?;
    let rest = &snippet[pos + 1..];
    let cmd_len = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphabetic())
        .count();
    if cmd_len == 0 {
        return None;
    }
    Some(format!("\\{}", &rest[..cmd_len]))
}

fn humanize_error(msg: &str, offending_cmd: Option<&str>) -> (String, String) {
    if msg.contains("Undefined control sequence") {
        let title = match offending_cmd {
            Some(cmd) => format!("Unknown command: {cmd}"),
            None => "Unknown LaTeX command".to_string(),
        };
        return (
            title,
            "Check the command spelling or add the \\usepackage{...} package that defines it."
                .to_string(),
        );
    }

    if let Some(start) = msg.find("File `") {
        let rest = &msg[start + "File `".len()..];
        if let Some(end) = rest.find('\'') {
            let file = &rest[..end];
            if let Some(pkg) = file.strip_suffix(".sty") {
                let group = suggest_texlive_group(pkg);
                let hint = crate::quality::os_package_install_hint(
                    group,
                    &group.replace("mathscience", "science"),
                    &format!("Install '{pkg}' via MiKTeX Console or TeX Live Manager"),
                );
                return (
                    format!("Missing package: {file}"),
                    format!("Package '{pkg}' is not installed in TeX Live ({group}). {hint}"),
                );
            }
            return (
                format!("File not found: {file}"),
                "Check that the file exists at the specified path and its name is spelled correctly."
                    .to_string(),
            );
        }
    }

    if msg.contains("Package babel Error: Unknown option") {
        if let Some(start) = msg.find("Unknown option '") {
            let rest = &msg[start + "Unknown option '".len()..];
            if let Some(end) = rest.find('\'') {
                let lang = &rest[..end];
                let group = format!("texlive-lang{lang}");
                let hint = crate::quality::os_package_install_hint(
                    &group,
                    &format!("texlive-lang-{lang}"),
                    &format!("Install babel-{lang} via MiKTeX Console or TeX Live Manager"),
                );
                return (
                    format!("Babel language '{lang}' is not installed"),
                    format!("{hint} (or comment out \\usepackage[{lang}]{{babel}})."),
                );
            }
        }
    }

    if msg.contains("Missing $ inserted") {
        return (
            "Missing math delimiter $".to_string(),
            "A math command or symbol (e.g. _, ^, \\alpha, \\frac) was used outside $ ... $."
                .to_string(),
        );
    }

    if msg.contains("Extra }, or forgotten $")
        || msg.contains("Missing } inserted")
        || msg.contains("Too many }'s")
    {
        return (
            "Unbalanced braces { } or $".to_string(),
            "Make sure every opening '{' has a matching '}' and any math expression is properly closed."
                .to_string(),
        );
    }

    if msg.contains("ended by \\end{") {
        return (
            format!("Mismatched environment closing ({msg})"),
            "The name inside \\end{...} does not match the most recently opened \\begin{...}. Check nested environments."
                .to_string(),
        );
    }

    if msg.contains("Environment ") && msg.contains(" undefined") {
        return (
            format!("Undefined environment: {msg}"),
            "Check the environment name or add the required package in the preamble (e.g. amsmath, amsthm, tikz)."
                .to_string(),
        );
    }

    if msg.contains("Extra alignment tab") {
        return (
            "Too many '&' alignment tabs in row".to_string(),
            "Check the number of columns in your table/equation and make sure rows end with \\\\ (double backslash)."
                .to_string(),
        );
    }

    if msg.contains("Misplaced alignment tab character &") {
        return (
            "Misplaced '&' outside table or alignment".to_string(),
            "In regular text, escape '&' as \\&.".to_string(),
        );
    }

    if msg.contains("Double subscript") || msg.contains("Double superscript") {
        return (
            "Double subscript (_) or superscript (^)".to_string(),
            "Group nested scripts with braces, e.g. x_{a_b} or x^{2^n}.".to_string(),
        );
    }

    if msg.contains("Runaway argument") {
        return (
            "Runaway argument (likely missing '}')".to_string(),
            "An earlier opening brace '{' was not closed before the end of the paragraph."
                .to_string(),
        );
    }

    (
        msg.to_string(),
        "Check the highlighted line in the editor or open the full compilation log for details."
            .to_string(),
    )
}

/// Renders a requested batch of 1-based PDF pages in parallel at exact physical display pixels
/// `(target_width_px, target_height_px)`.
/// Prefers `pdftocairo` (Cairo + FreeType glyph rasterizer, same stack as Linux browsers/Evince,
/// default antialiasing without `-antialias best` so Type 1 `cm-super` fonts stay intact) streaming
/// PNG directly to stdout, with automatic fallback to `pdftoppm`.
pub async fn render_pdf_page_batch(
    pdf_path: PathBuf,
    pages: Vec<usize>,
    generation: u64,
    target_width_px: u32,
    target_height_px: u32,
) -> Result<(u64, Vec<RenderedPage>), String> {
    let rendered =
        render_pages_parallel(pdf_path, pages, target_width_px, target_height_px).await?;
    Ok((generation, rendered))
}

async fn render_pages_parallel(
    pdf_path: PathBuf,
    pages: Vec<usize>,
    target_width_px: u32,
    target_height_px: u32,
) -> Result<Vec<RenderedPage>, String> {
    #[cfg(target_os = "linux")]
    {
        let p = pdf_path.clone();
        let req_pages = pages.clone();
        if let Ok(Ok(rendered)) = tokio::task::spawn_blocking(move || {
            crate::poppler_ffi::render_pages_sync(&p, &req_pages, target_width_px, target_height_px)
        })
        .await
        {
            return Ok(rendered);
        }
    }

    const MAX_CONCURRENT_CLI_RENDERS: usize = if cfg!(target_os = "windows") { 2 } else { 4 };
    let mut set = JoinSet::new();
    let mut pending = pages.into_iter();

    for _ in 0..MAX_CONCURRENT_CLI_RENDERS {
        let Some(page_num) = pending.next() else {
            break;
        };
        let pdf_owned = pdf_path.clone();
        set.spawn(async move {
            render_single_page(pdf_owned, page_num, target_width_px, target_height_px).await
        });
    }

    let mut out = Vec::new();
    while let Some(res) = set.join_next().await {
        match res {
            Ok(Ok(page)) => out.push(page),
            Ok(Err(e)) => return Err(e),
            Err(e) => return Err(format!("PDF rendering worker error: {e}")),
        }
        if let Some(page_num) = pending.next() {
            let pdf_owned = pdf_path.clone();
            set.spawn(async move {
                render_single_page(pdf_owned, page_num, target_width_px, target_height_px).await
            });
        }
    }

    out.sort_by_key(|p| p.page_number);
    Ok(out)
}

async fn render_single_page(
    pdf_path: PathBuf,
    page_number: usize,
    target_width_px: u32,
    target_height_px: u32,
) -> Result<RenderedPage, String> {
    let target_w = target_width_px.clamp(240, 3600);
    let target_h = target_height_px.clamp(120, 4800);
    let w_str = target_w.to_string();
    let h_str = target_h.to_string();
    let p_str = page_number.to_string();

    // Primary: `pdftocairo -png -singlefile` (Cairo + FreeType, exact physical pixels,
    // zero temp files). Note: intentionally uses default Cairo antialiasing (never `-antialias best`,
    // which triggers a Poppler/Cairo bug on Type 1 `cm-super` fonts).
    if CLI_PDF_RENDERER.get().copied() != Some(CliPdfRenderer::Pdftoppm) {
        let mut cairo_cmd = Command::new("pdftocairo");
        hide_console_window(&mut cairo_cmd);
        match cairo_cmd
            .args([
                "-png",
                "-singlefile",
                "-scale-to-x",
                &w_str,
                "-scale-to-y",
                &h_str,
                "-f",
                &p_str,
                "-l",
                &p_str,
            ])
            .arg(&pdf_path)
            .arg("-")
            .output()
            .await
        {
            Ok(output)
                if output.status.success() && output.stdout.starts_with(b"\x89PNG\r\n\x1a\n") =>
            {
                let _ = CLI_PDF_RENDERER.set(CliPdfRenderer::Pdftocairo);
                return Ok(RenderedPage {
                    page_number,
                    data: RenderedPageData::Png(output.stdout),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let _ = CLI_PDF_RENDERER.set(CliPdfRenderer::Pdftoppm);
            }
            _ => {}
        }
    }

    // Fallback: `pdftoppm` raw PPM P6 via stdout (`-thinlinemode shape` improves crisp vector strokes
    // like TikZ/tikz-cd arrows on Windows/Poppler Splash; falls back cleanly if unsupported).
    let mut ppm_cmd = Command::new("pdftoppm");
    hide_console_window(&mut ppm_cmd);
    let primary_ppm = ppm_cmd
        .args([
            "-scale-to-x",
            &w_str,
            "-scale-to-y",
            &h_str,
            "-aa",
            "yes",
            "-aaVector",
            "yes",
            "-thinlinemode",
            "shape",
            "-f",
            &p_str,
            "-l",
            &p_str,
        ])
        .arg(&pdf_path)
        .output()
        .await;

    let output = match primary_ppm {
        Ok(out) if out.status.success() => out,
        _ => {
            let mut fallback_ppm = Command::new("pdftoppm");
            hide_console_window(&mut fallback_ppm);
            fallback_ppm
                .args([
                    "-scale-to-x",
                    &w_str,
                    "-scale-to-y",
                    &h_str,
                    "-aa",
                    "yes",
                    "-aaVector",
                    "yes",
                    "-f",
                    &p_str,
                    "-l",
                    &p_str,
                ])
                .arg(&pdf_path)
                .output()
                .await
                .map_err(|_| {
                    "Built-in preview unavailable: install 'poppler' (pdftocairo/pdftoppm) or use 'External'."
                        .to_string()
                })?
        }
    };

    if !output.status.success() {
        return Err(format!(
            "Failed to render page {page_number}: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    let _ = CLI_PDF_RENDERER.set(CliPdfRenderer::Pdftoppm);
    let (width, height, bytes) = parse_ppm_p6_to_rgba(&output.stdout, false)?;
    Ok(RenderedPage {
        page_number,
        data: RenderedPageData::Rgba {
            width,
            height,
            bytes,
        },
    })
}

fn parse_ppm_p6_to_rgba(
    data: &[u8],
    downsample_2x: bool,
) -> Result<(u32, u32, Vec<u8>), String> {
    let mut idx = 0usize;
    let len = data.len();

    let next_token = |idx: &mut usize| -> Option<&[u8]> {
        while *idx < len {
            let b = data[*idx];
            if b.is_ascii_whitespace() {
                *idx += 1;
            } else if b == b'#' {
                while *idx < len && data[*idx] != b'\n' {
                    *idx += 1;
                }
            } else {
                break;
            }
        }
        let start = *idx;
        while *idx < len && !data[*idx].is_ascii_whitespace() && data[*idx] != b'#' {
            *idx += 1;
        }
        if *idx > start {
            Some(&data[start..*idx])
        } else {
            None
        }
    };

    let magic = next_token(&mut idx).ok_or_else(|| "Missing PPM header".to_string())?;
    if magic != b"P6" {
        return Err("Unsupported PPM format (expected P6)".to_string());
    }

    let w_tok = next_token(&mut idx).ok_or_else(|| "Missing PPM width".to_string())?;
    let h_tok = next_token(&mut idx).ok_or_else(|| "Missing PPM height".to_string())?;
    let max_tok = next_token(&mut idx).ok_or_else(|| "Missing PPM maxval".to_string())?;

    let width: u32 = std::str::from_utf8(w_tok)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "Invalid PPM width".to_string())?;
    let height: u32 = std::str::from_utf8(h_tok)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "Invalid PPM height".to_string())?;
    let _maxval: u32 = std::str::from_utf8(max_tok)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "Invalid PPM maxval".to_string())?;

    if idx < len && data[idx].is_ascii_whitespace() {
        idx += 1;
    }

    let pixel_count = (width as usize).saturating_mul(height as usize);
    let expected_rgb = pixel_count.saturating_mul(3);
    if len.saturating_sub(idx) < expected_rgb {
        return Err("Truncated PPM data".to_string());
    }

    let rgb = &data[idx..idx + expected_rgb];

    if downsample_2x && width >= 2 && height >= 2 {
        let out_w = (width / 2) as usize;
        let out_h = (height / 2) as usize;
        let row_stride = (width as usize) * 3;
        let mut rgba = vec![255u8; out_w * out_h * 4];

        for oy in 0..out_h {
            let r0 = (oy * 2) * row_stride;
            let r1 = r0 + row_stride;
            let dst_row = oy * out_w * 4;
            for ox in 0..out_w {
                let c0 = ox * 6;
                let c1 = c0 + 3;
                let d = dst_row + ox * 4;
                for ch in 0..3 {
                    let sum = rgb[r0 + c0 + ch] as u16
                        + rgb[r0 + c1 + ch] as u16
                        + rgb[r1 + c0 + ch] as u16
                        + rgb[r1 + c1 + ch] as u16;
                    rgba[d + ch] = ((sum + 2) >> 2) as u8;
                }
            }
        }
        return Ok((out_w as u32, out_h as u32, rgba));
    }

    let mut rgba = vec![255u8; pixel_count * 4];
    for (src, dst) in rgb.chunks_exact(3).zip(rgba.chunks_exact_mut(4)) {
        dst[0] = src[0];
        dst[1] = src[1];
        dst[2] = src[2];
    }

    Ok((width, height, rgba))
}

async fn pdf_metadata(pdf_path: &Path) -> Result<(usize, f32, f32, f32), String> {
    #[cfg(target_os = "linux")]
    {
        let p = pdf_path.to_path_buf();
        if let Ok(Ok(meta)) =
            tokio::task::spawn_blocking(move || crate::poppler_ffi::pdf_metadata_sync(&p)).await
        {
            return Ok(meta);
        }
    }

    let mut info_cmd = Command::new("pdfinfo");
    hide_console_window(&mut info_cmd);
    let out = info_cmd
        .arg(pdf_path)
        .output()
        .await
        .map_err(|_| {
            "Built-in preview unavailable: install 'poppler' (pdfinfo/pdftoppm) or use 'External'."
                .to_string()
        })?;

    if !out.status.success() {
        return Err(format!(
            "pdfinfo error: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }

    let text = String::from_utf8_lossy(&out.stdout);
    let mut pages = 0usize;
    let mut aspect = 1.4142_f32;
    let mut width_pts = 595.28_f32;
    let mut height_pts = 841.89_f32;

    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Pages:") {
            if let Ok(n) = rest.trim().parse::<usize>() {
                pages = n;
            }
        } else if let Some(rest) = line.strip_prefix("Page size:") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if parts.len() >= 3 && parts[1] == "x" {
                if let (Ok(w), Ok(h)) = (parts[0].parse::<f32>(), parts[2].parse::<f32>()) {
                    if w > 1.0 && h > 1.0 {
                        aspect = h / w;
                        width_pts = w;
                        height_pts = h;
                    }
                }
            }
        }
    }

    Ok((pages, aspect, width_pts, height_pts))
}

fn suggest_texlive_group(sty: &str) -> &'static str {
    if let Some(lib) = MATH_LIBRARIES.iter().find(|l| l.package == sty) {
        return lib.texlive_group;
    }
    match sty {
        "pgf" | "tikz" | "tikz-cd" | "pgfplots" => "texlive-pictures",
        "stmaryrd" | "dsfont" | "mathrsfs" | "bbm" => "texlive-fontsextra",
        "physics" | "siunitx" | "ebproof" | "bussproofs" | "algorithm2e" | "algpseudocode"
        | "esint" | "braket" | "tensor" | "derivative" | "diffcoeff" | "nicematrix" => {
            "texlive-mathscience"
        }
        _ => "texlive-latexextra",
    }
}

fn diagnose_missing_packages(log: &str) -> Option<String> {
    let mut missing_items: Vec<String> = Vec::new();
    let mut arch_groups: Vec<String> = Vec::new();

    for line in log.lines() {
        if let Some(start) = line.find("File `") {
            let rest = &line[start + "File `".len()..];
            if let Some(end) = rest.find('\'') {
                let filename = &rest[..end];
                if let Some(pkg) = filename.strip_suffix(".sty") {
                    let group = suggest_texlive_group(pkg);
                    let entry = format!("• Missing package '{pkg}.sty' (group: {group})");
                    if !missing_items.contains(&entry) {
                        missing_items.push(entry);
                    }
                    if !arch_groups.iter().any(|g| g == group) {
                        arch_groups.push(group.to_string());
                    }
                }
            }
        }

        if line.contains("Package babel Error: Unknown option") {
            if let Some(start) = line.find("Unknown option '") {
                let rest = &line[start + "Unknown option '".len()..];
                if let Some(end) = rest.find('\'') {
                    let lang = &rest[..end];
                    let group = format!("texlive-lang{lang}");
                    let entry = format!("• Missing babel language '{lang}' (group: {group})");
                    if !missing_items.contains(&entry) {
                        missing_items.push(entry);
                    }
                    if !arch_groups.iter().any(|g| g == &group) {
                        arch_groups.push(group);
                    }
                }
            }
        }
    }

    if missing_items.is_empty() {
        return None;
    }

    let mut out = String::from("=== Missing TeX Live packages hint ===\n");
    for item in &missing_items {
        out.push_str(item);
        out.push('\n');
    }
    if !arch_groups.is_empty() {
        let arch_str = arch_groups.join(" ");
        let deb_str = arch_str.replace("mathscience", "science");
        let hint = crate::quality::os_package_install_hint(
            &arch_str,
            &deb_str,
            "Install the missing packages via MiKTeX Console or TeX Live Manager",
        );
        out.push_str(&format!("\nInstall missing packages:\n  {hint}"));
    }
    Some(out)
}

pub fn open_pdf_external(pdf_path: &Path) {
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(pdf_path).spawn();

    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(pdf_path).spawn();

    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("rundll32.exe");
        hide_std_console_window(&mut cmd);
        let _ = cmd.arg("url.dll,FileProtocolHandler").arg(pdf_path).spawn();
    }
}

pub fn open_url_external(url: &str) {
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();

    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();

    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("rundll32.exe");
        hide_std_console_window(&mut cmd);
        let _ = cmd.arg("url.dll,FileProtocolHandler").arg(url).spawn();
    }
}

pub async fn export_pdf_as(
    source_pdf: PathBuf,
    default_name: String,
    default_dir: Option<PathBuf>,
) -> Result<PathBuf, String> {
    let mut dialog = rfd::AsyncFileDialog::new()
        .set_title("Save PDF")
        .add_filter("PDF Document", &["pdf"])
        .set_file_name(&default_name);
    if let Some(dir) = default_dir {
        if dir.is_dir() {
            dialog = dialog.set_directory(dir);
        }
    }
    let handle = dialog
        .save_file()
        .await
        .ok_or_else(|| "PDF export canceled".to_string())?;
    let dest = handle.path().to_path_buf();

    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let bytes = std::fs::read(&source_pdf)
            .map_err(|e| format!("Failed to read PDF: {e}"))?;
        crate::document::write_file_atomic_sync(&dest, &bytes)
            .map_err(|e| format!("Failed to save PDF: {e}"))?;
        Ok(())
    })
    .await
    .map_err(|e| format!("PDF save worker error: {e}"))??;

    Ok(handle.path().to_path_buf())
}

const CLEANABLE_AUX_EXTENSIONS: &[&str] = &[
    "aux",
    "log",
    "bbl",
    "blg",
    "bcf",
    "run.xml",
    "toc",
    "out",
    "lof",
    "lot",
    "nav",
    "snm",
    "vrb",
    "fdb_latexmk",
    "fls",
    "synctex.gz",
    "synctex",
    "glo",
    "gls",
    "glg",
    "ist",
    "acn",
    "acr",
    "alg",
    "idx",
    "ind",
    "ilg",
];

pub async fn clean_build_dir(tex_path: PathBuf) -> Result<String, String> {
    let raw_parent = tex_path
        .parent()
        .ok_or_else(|| "File directory not found".to_string())?;
    let (project_dir, _) = detect_output_project_root(raw_parent);
    let mut removed = 0usize;

    let output_dir = project_dir.join("output");
    for sub in ["auxiliary", "ausiliari", "log", "bibliography", "bibliografia", "synctex", "diff"] {
        let p = output_dir.join(sub);
        if p.is_dir() && !p.is_symlink() && tokio::fs::remove_dir_all(&p).await.is_ok() {
            removed += 1;
        }
    }

    if let Some(stem) = tex_path.file_stem().and_then(|s| s.to_str()) {
        for ext in CLEANABLE_AUX_EXTENSIONS {
            let candidate = project_dir.join(format!("{stem}.{ext}"));
            if candidate.is_file() && tokio::fs::remove_file(&candidate).await.is_ok() {
                removed += 1;
            }
        }
    }

    let legacy_build = project_dir.join(".build");
    if legacy_build.is_dir() && !legacy_build.is_symlink() {
        let _ = tokio::fs::remove_dir_all(&legacy_build).await;
    }

    let shm_live = live_dir_for(&project_dir);
    if shm_live.exists() {
        let _ = tokio::fs::remove_dir_all(&shm_live).await;
    }

    if removed > 0 {
        Ok("Auxiliary, log, and diff files cleaned (PDF kept)".to_string())
    } else {
        Ok("Auxiliary files cleaned".to_string())
    }
}

fn source_has_documentclass(src: &str) -> bool {
    src.lines().any(|raw| {
        let code = raw.split('%').next().unwrap_or("");
        code.contains("\\documentclass")
    })
}

fn source_requires_lua_or_xe(src: &str) -> bool {
    src.lines().any(|raw| {
        let code = raw.split('%').next().unwrap_or("");
        code.contains("fontspec") || code.contains("unicode-math") || code.contains("luacode")
    })
}

fn sanitize_isolated_stem(stem: &str) -> String {
    let mut out: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        out.push_str("isolated");
    }
    out
}

fn paths_match_loose(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

async fn read_source_from_buffers_or_disk(
    path: &Path,
    open_buffers: &[(PathBuf, String)],
) -> Option<String> {
    if let Some((_, text)) = open_buffers
        .iter()
        .find(|(p, _)| paths_match_loose(p, path))
    {
        return Some(text.clone());
    }
    read_log_lossy(path).await
}

async fn resolve_isolated_master(
    tex_path: &Path,
    unsaved_contents: &str,
    master_override: Option<&Path>,
    open_buffers: &[(PathBuf, String)],
) -> Option<(PathBuf, String)> {
    let parent_dir = tex_path.parent()?;
    let stem = tex_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let file_name_str = tex_path.file_name().and_then(|s| s.to_str()).unwrap_or("");

    let origin_magic = parse_magic_comments(unsaved_contents);
    if origin_magic.root.is_some() {
        let resolved = resolve_root_path(tex_path, &origin_magic);
        if resolved != tex_path {
            if let Some(src) = read_source_from_buffers_or_disk(&resolved, open_buffers).await {
                if source_has_documentclass(&src) {
                    return Some((resolved, src));
                }
            }
        }
    }

    if let Some(master) = master_override {
        if !paths_match_loose(master, tex_path) {
            if let Some(src) = read_source_from_buffers_or_disk(master, open_buffers).await {
                if source_has_documentclass(&src) {
                    return Some((master.to_path_buf(), src));
                }
            }
        }
    }

    // Check open tabs sharing the project tree before hitting disk.
    let canon_parent =
        std::fs::canonicalize(parent_dir).unwrap_or_else(|_| parent_dir.to_path_buf());
    let mut best_open: Option<(u8, PathBuf, String)> = None;
    for (buf_path, buf_text) in open_buffers {
        if paths_match_loose(buf_path, tex_path) || !source_has_documentclass(buf_text) {
            continue;
        }
        let Some(buf_dir) = buf_path.parent() else {
            continue;
        };
        let canon_buf_dir =
            std::fs::canonicalize(buf_dir).unwrap_or_else(|_| buf_dir.to_path_buf());
        let same_tree = canon_parent.starts_with(&canon_buf_dir) || parent_dir.starts_with(buf_dir);
        let mentions_me = (!stem.is_empty() && buf_text.contains(stem))
            || (!file_name_str.is_empty() && buf_text.contains(file_name_str));
        let is_common_name = buf_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| {
                matches!(
                    n.to_ascii_lowercase().as_str(),
                    "main.tex" | "master.tex" | "thesis.tex" | "tesi.tex"
                )
            });
        let score = if same_tree && mentions_me {
            4
        } else if same_tree && is_common_name {
            3
        } else if same_tree {
            2
        } else if is_common_name || mentions_me {
            1
        } else {
            0
        };
        if score > 0 && best_open.as_ref().is_none_or(|(best_s, _, _)| score > *best_s) {
            best_open = Some((score, buf_path.clone(), buf_text.clone()));
        }
    }
    if let Some((_, p, src)) = best_open {
        return Some((p, src));
    }

    // Walk up up to 4 levels on disk checking standard root names first, then any `.tex` with `\documentclass`.
    for anc in parent_dir.ancestors().take(4) {
        for common in ["main.tex", "master.tex", "thesis.tex", "tesi.tex"] {
            let candidate = anc.join(common);
            if candidate.is_file() && !paths_match_loose(&candidate, tex_path) {
                if let Some(src) = read_log_lossy(&candidate).await {
                    if source_has_documentclass(&src) {
                        return Some((candidate, src));
                    }
                }
            }
        }
        if let Ok(entries) = std::fs::read_dir(anc) {
            let mut candidates: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| e.eq_ignore_ascii_case("tex"))
                        && !paths_match_loose(p, tex_path)
                })
                .collect();
            candidates.sort();
            let mut first_with_docclass: Option<(PathBuf, String)> = None;
            for cand in candidates {
                if let Some(src) = read_log_lossy(&cand).await {
                    if source_has_documentclass(&src) {
                        if !stem.is_empty() && src.contains(stem) {
                            return Some((cand, src));
                        }
                        if first_with_docclass.is_none() {
                            first_with_docclass = Some((cand, src));
                        }
                    }
                }
            }
            if let Some(found) = first_with_docclass {
                return Some(found);
            }
        }
    }

    None
}

/// Compiles `tex_path` in isolation inside a temporary directory using the active `recipe`
/// (borrowing the preamble from the resolved master root via `\input{"<tex_path>"}` when
/// `\documentclass` is missing) so the user stays on their exact real file with SyncTeX intact
/// and without touching the project's `output/` or auxiliary files.
pub async fn compile_isolated_file(
    tex_path: PathBuf,
    unsaved_contents: String,
    master_override: Option<PathBuf>,
    recipe: CompileRecipe,
    shell_escape: bool,
    open_buffers: Vec<(PathBuf, String)>,
    sync_line: usize,
    fallback_page: usize,
    target_width_px: u32,
) -> Result<CompileResult, String> {
    let started = Instant::now();
    let parent_dir = tex_path
        .parent()
        .ok_or_else(|| "Could not determine file directory".to_string())?;
    let stem = tex_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("isolated");

    let canon_tex = std::fs::canonicalize(&tex_path).unwrap_or_else(|_| tex_path.clone());
    let has_docclass = source_has_documentclass(&unsaved_contents);
    let real_file_exists = canon_tex.is_file();
    let real_input_slash = to_tex_slash_path(&canon_tex);

    let (wrapper_src_opt, master_path_opt, magic_src, check_source) = if has_docclass {
        let wrapper = if real_file_exists {
            None
        } else {
            Some(unsaved_contents.clone())
        };
        (
            wrapper,
            None,
            unsaved_contents.clone(),
            unsaved_contents.clone(),
        )
    } else {
        let fallback_preamble = "\\documentclass[11pt,a4paper]{article}\n\\usepackage[utf8]{inputenc}\n\\usepackage[T1]{fontenc}\n\\usepackage{amsmath,amssymb,graphicx}".to_string();
        let master_info = resolve_isolated_master(
            &tex_path,
            &unsaved_contents,
            master_override.as_deref(),
            &open_buffers,
        )
        .await;
        let (preamble, master_p, master_raw) = match master_info {
            Some((mp, msrc)) => {
                let pre = split_preamble_and_body(&msrc)
                    .map(|(p, _)| p)
                    .unwrap_or(fallback_preamble);
                (pre, Some(mp), msrc)
            }
            None => (fallback_preamble, None, String::new()),
        };
        let combined = if real_file_exists {
            format!("{preamble}\n\\begin{{document}}\n\\input{{\"{real_input_slash}\"}}\n\\end{{document}}\n")
        } else {
            format!("{preamble}\n\\begin{{document}}\n{unsaved_contents}\n\\end{{document}}\n")
        };
        let mut check_buf = preamble;
        check_buf.push('\n');
        check_buf.push_str(&unsaved_contents);
        let mut magic_buf = unsaved_contents.clone();
        if !master_raw.is_empty() {
            magic_buf.push('\n');
            magic_buf.push_str(&master_raw);
        }
        (Some(combined), master_p, magic_buf, check_buf)
    };

    let work_dir = master_path_opt
        .as_deref()
        .and_then(|p| p.parent())
        .unwrap_or(parent_dir)
        .to_path_buf();
    let search_dirs: Vec<&Path> = if work_dir != parent_dir {
        vec![work_dir.as_path(), parent_dir]
    } else {
        vec![work_dir.as_path()]
    };

    let magic = parse_magic_comments(&magic_src);
    let effective_recipe = effective_recipe_with_magic(&recipe, &magic);
    let needs_unicode_engine = source_requires_lua_or_xe(&check_source);
    let mut steps = if effective_recipe.steps.is_empty() {
        vec![RecipeStep::PdfLatex]
    } else {
        effective_recipe.steps.clone()
    };
    if needs_unicode_engine {
        for s in &mut steps {
            match s {
                RecipeStep::PdfLatex => *s = RecipeStep::LuaLatex,
                RecipeStep::LatexMkPdf => *s = RecipeStep::LatexMkLua,
                _ => {}
            }
        }
    }
    let is_single_tex_pass = steps.len() == 1
        && matches!(
            &steps[0],
            RecipeStep::PdfLatex | RecipeStep::LuaLatex | RecipeStep::XeLatex
        );

    let hash = fnv1a_64(canon_tex.to_string_lossy().as_bytes());
    let iso_dir = std::env::temp_dir().join(format!("feathertex_iso_{hash:016x}"));
    if iso_dir.exists() {
        let _ = tokio::fs::remove_dir_all(&iso_dir).await;
    }
    tokio::fs::create_dir_all(&iso_dir)
        .await
        .map_err(|e| format!("Failed to create isolated build directory: {e}"))?;

    if real_file_exists {
        let _ = tokio::fs::write(
            iso_dir.join(".iso_target"),
            canon_tex.to_string_lossy().as_bytes(),
        )
        .await;
    }

    let iso_stem = format!("{}_iso", sanitize_isolated_stem(stem));
    let iso_tex_arg = match &wrapper_src_opt {
        Some(wrapper_src) => {
            let iso_tex = iso_dir.join(format!("{iso_stem}.tex"));
            tokio::fs::write(&iso_tex, wrapper_src.as_bytes())
                .await
                .map_err(|e| format!("Failed to write isolated file: {e}"))?;
            to_tex_slash_path(&iso_tex)
        }
        None => real_input_slash.clone(),
    };

    let log_file = iso_dir.join(format!("{iso_stem}.log"));
    let blg_file = iso_dir.join(format!("{iso_stem}.blg"));
    let mut diagnostics = Vec::new();
    let mut log_text = format!(
        "=== Isolated preview ({}): {} ===\n",
        effective_recipe.name,
        canon_tex.display()
    );
    if let Some(ref mp) = master_path_opt {
        log_text.push_str(&format!("=== Preamble from: {} ===\n", mp.display()));
    }

    let mut pipeline_ok = true;
    let total_steps = steps.len();

    for (idx, step) in steps.iter().enumerate() {
        log_text.push_str(&format!(
            "=== [{}/{}] {} ===\n",
            idx + 1,
            total_steps,
            step.label()
        ));

        match step {
            RecipeStep::PdfLatex | RecipeStep::LuaLatex | RecipeStep::XeLatex => {
                let engine = match step {
                    RecipeStep::LuaLatex => "lualatex",
                    RecipeStep::XeLatex => "xelatex",
                    _ => "pdflatex",
                };
                let mut output = run_tex_engine_pass(
                    engine,
                    &work_dir,
                    &iso_dir,
                    &search_dirs,
                    &iso_tex_arg,
                    Some(&iso_stem),
                    shell_escape,
                )
                .await?;
                if is_single_tex_pass && output.status.success() {
                    if let Some(pass1_log) = read_log_lossy(&log_file).await {
                        if log_requests_rerun(&pass1_log) {
                            output = run_tex_engine_pass(
                                engine,
                                &work_dir,
                                &iso_dir,
                                &search_dirs,
                                &iso_tex_arg,
                                Some(&iso_stem),
                                shell_escape,
                            )
                            .await?;
                        }
                    }
                }
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                if output.status.success() {
                    if !stdout.trim().is_empty() {
                        log_text.push_str(stdout.trim());
                        log_text.push('\n');
                    }
                } else {
                    let raw_log = read_log_lossy(&log_file).await;
                    append_tex_failure_logs(
                        &mut log_text,
                        engine,
                        raw_log.as_deref(),
                        &stdout,
                        &stderr,
                        &mut diagnostics,
                    );
                    pipeline_ok = false;
                    break;
                }
            }
            RecipeStep::BibTex => {
                let output = run_bibtex_step(&iso_dir, &search_dirs, &iso_stem).await?;
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                let blg_raw = read_log_lossy(&blg_file).await.unwrap_or_default();
                let combined_bib = if stdout.trim().is_empty() {
                    blg_raw
                } else {
                    stdout.to_string()
                };
                if !combined_bib.trim().is_empty() {
                    log_text.push_str(combined_bib.trim());
                    log_text.push('\n');
                }
                if !output.status.success() {
                    let only_missing_bib = (combined_bib.contains("I found no \\citation commands")
                        || combined_bib.contains("I found no \\bibdata command")
                        || combined_bib.contains("I found no \\bibstyle command"))
                        && !combined_bib.contains("error message");
                    if only_missing_bib {
                        log_text.push_str(
                            "(Note: no citations in chapter — BibTeX step skipped.)\n",
                        );
                    } else {
                        diagnostics.push(CompileDiagnostic {
                            line: None,
                            title: "BibTeX bibliography error".to_string(),
                            explanation: "Check your .bib files and \\cite{...}.".to_string(),
                            raw_excerpt: combined_bib
                                .lines()
                                .take(8)
                                .collect::<Vec<_>>()
                                .join("\n"),
                        });
                        pipeline_ok = false;
                        break;
                    }
                }
                let _ = stderr;
            }
            RecipeStep::Biber => {
                let bcf_path = iso_dir.join(format!("{iso_stem}.bcf"));
                if !bcf_path.exists() {
                    log_text.push_str("(No .bcf file found — Biber step skipped.)\n");
                    continue;
                }
                let output =
                    run_biber_step(&work_dir, &iso_dir, &search_dirs, &iso_stem).await?;
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                if !stdout.trim().is_empty() {
                    log_text.push_str(stdout.trim());
                    log_text.push('\n');
                }
                if !stderr.trim().is_empty() {
                    log_text.push_str(stderr.trim());
                    log_text.push('\n');
                }
                if !output.status.success() {
                    let combined_biber = format!("{stdout}\n{stderr}");
                    if combined_biber.contains("does not contain any citations")
                        && !combined_biber.contains("ERROR")
                    {
                        log_text.push_str(
                            "(Note: no citations in chapter — Biber step skipped.)\n",
                        );
                    } else {
                        diagnostics.push(CompileDiagnostic {
                            line: None,
                            title: "Biber bibliography error".to_string(),
                            explanation:
                                "Make sure your preamble uses biblatex and the .bib file is accessible."
                                    .to_string(),
                            raw_excerpt: combined_biber
                                .lines()
                                .take(8)
                                .collect::<Vec<_>>()
                                .join("\n"),
                        });
                        pipeline_ok = false;
                        break;
                    }
                }
            }
            RecipeStep::MakeGlossaries => {
                let output = run_makeglossaries_step(&work_dir, &iso_dir, &iso_stem).await?;
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                let combined = format!("{stdout}\n{stderr}");
                if !output.status.success()
                    && !combined.contains("doesn't have a .glo file")
                    && !combined.contains("Nothing to do")
                {
                    diagnostics.push(CompileDiagnostic {
                        line: None,
                        title: "makeglossaries error".to_string(),
                        explanation: "Check your \\newglossaryentry commands.".to_string(),
                        raw_excerpt: combined.lines().take(6).collect::<Vec<_>>().join("\n"),
                    });
                    pipeline_ok = false;
                    break;
                }
            }
            RecipeStep::MakeIndex => {
                let idx_path = iso_dir.join(format!("{iso_stem}.idx"));
                if !idx_path.exists() {
                    log_text.push_str("(No .idx file found — MakeIndex step skipped.)\n");
                    continue;
                }
                let output = run_makeindex_step(&iso_dir, &iso_stem).await?;
                if !output.status.success() {
                    pipeline_ok = false;
                    break;
                }
            }
            RecipeStep::LatexMkPdf | RecipeStep::LatexMkLua | RecipeStep::LatexMkXe => {
                let flag = match step {
                    RecipeStep::LatexMkLua => "-lualatex",
                    RecipeStep::LatexMkXe => "-xelatex",
                    _ => "-pdf",
                };
                let output = run_latexmk_step(
                    flag,
                    &work_dir,
                    &iso_dir,
                    &search_dirs,
                    &iso_tex_arg,
                    shell_escape,
                )
                .await?;
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                if output.status.success() {
                    if !stdout.trim().is_empty() {
                        log_text.push_str(stdout.trim());
                        log_text.push('\n');
                    }
                } else {
                    let raw_log = read_log_lossy(&log_file).await;
                    append_tex_failure_logs(
                        &mut log_text,
                        "latexmk",
                        raw_log.as_deref(),
                        &stdout,
                        &stderr,
                        &mut diagnostics,
                    );
                    pipeline_ok = false;
                    break;
                }
            }
            RecipeStep::Custom { program, args } => {
                let rerun_if_requested =
                    steps.len() == 1 && args.trim().is_empty();
                let mut output = run_custom_command_step(
                    program,
                    args,
                    &work_dir,
                    &iso_dir,
                    &search_dirs,
                    &iso_tex_arg,
                    stem,
                    Some(&iso_stem),
                    shell_escape,
                )
                .await?;
                if rerun_if_requested && output.status.success() {
                    if let Some(pass1_log) = read_log_lossy(&log_file).await {
                        if log_requests_rerun(&pass1_log) {
                            output = run_custom_command_step(
                                program,
                                args,
                                &work_dir,
                                &iso_dir,
                                &search_dirs,
                                &iso_tex_arg,
                                stem,
                                Some(&iso_stem),
                                shell_escape,
                            )
                            .await?;
                        }
                    }
                }
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                if output.status.success() {
                    if !stdout.trim().is_empty() {
                        log_text.push_str(stdout.trim());
                        log_text.push('\n');
                    }
                } else {
                    let raw_log = read_log_lossy(&log_file).await;
                    append_tex_failure_logs(
                        &mut log_text,
                        program,
                        raw_log.as_deref(),
                        &stdout,
                        &stderr,
                        &mut diagnostics,
                    );
                    pipeline_ok = false;
                    break;
                }
            }
        }
    }

    let iso_pdf = iso_dir.join(format!("{iso_stem}.pdf"));
    let success = pipeline_ok && iso_pdf.exists();
    let pdf_path = if success { Some(iso_pdf) } else { None };

    let mut sync_target = None;
    let (
        total_pages,
        page_aspect_ratio,
        page_width_pts,
        page_height_pts,
        initial_pages,
        preview_note,
    ) = match &pdf_path {
        Some(pdf) => match pdf_metadata(pdf).await {
            Ok((pages_count, aspect, width_pts, height_pts)) if pages_count > 0 => {
                sync_target =
                    synctex_forward_search(&canon_tex, pdf, sync_line, height_pts, pages_count)
                        .await;
                let anchor_page = sync_target
                    .map(|t| t.page)
                    .unwrap_or(fallback_page)
                    .clamp(1, pages_count);
                let start = anchor_page.saturating_sub(1).max(1);
                let end = (anchor_page + 1).min(pages_count);
                let to_render: Vec<usize> = (start..=end).collect();
                let target_h = ((target_width_px as f32) * aspect).round().max(100.0) as u32;
                match render_pages_parallel(pdf.clone(), to_render, target_width_px, target_h)
                    .await
                {
                    Ok(rendered) => (pages_count, aspect, width_pts, height_pts, rendered, None),
                    Err(err) => (
                        pages_count,
                        aspect,
                        width_pts,
                        height_pts,
                        Vec::new(),
                        Some(err),
                    ),
                }
            }
            Ok(_) => (0, 1.4142, 595.28, 841.89, Vec::new(), None),
            Err(err) => (0, 1.4142, 595.28, 841.89, Vec::new(), Some(err)),
        },
        None => (0, 1.4142, 595.28, 841.89, Vec::new(), None),
    };

    Ok(CompileResult {
        success,
        pdf_path,
        total_pages,
        page_aspect_ratio,
        page_width_pts,
        page_height_pts,
        initial_pages,
        sync_target,
        diagnostics,
        preview_note,
        log: log_text,
        elapsed_secs: started.elapsed().as_secs_f32(),
    })
}

fn extract_errors(raw_log: &str) -> String {
    let lines: Vec<&str> = raw_log.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        if line.starts_with('!') || line.contains(".tex:") {
            out.push(line);
            if i + 1 < lines.len() {
                out.push(lines[i + 1]);
            }
            if i + 2 < lines.len() && lines[i + 2].starts_with("l.") {
                out.push(lines[i + 2]);
            }
            out.push("");
            i += 2;
        } else {
            i += 1;
        }
    }

    out.join("\n").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ppm_p6_into_rgba() {
        let mut ppm = b"P6\n# comment\n2 1\n255\n".to_vec();
        ppm.extend_from_slice(&[10, 20, 30, 40, 50, 60]);
        let (w, h, rgba) = parse_ppm_p6_to_rgba(&ppm, false).expect("valid ppm");
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgba, vec![10, 20, 30, 255, 40, 50, 60, 255]);

        // 2x2 supersampled downsample check
        let mut ppm2 = b"P6\n2 2\n255\n".to_vec();
        ppm2.extend_from_slice(&[
            10, 20, 30, 30, 40, 50, // row 0
            50, 60, 70, 70, 80, 90, // row 1
        ]);
        let (w2, h2, rgba2) = parse_ppm_p6_to_rgba(&ppm2, true).expect("downsampled ppm");
        assert_eq!((w2, h2), (1, 1));
        assert_eq!(rgba2, vec![40, 50, 60, 255]);
    }

    #[test]
    fn parses_human_readable_diagnostics_with_line_numbers() {
        let sample_log = r#"
/usr/share/texmf-dist/tex/generic/babel/babel.sty:4330: Package babel Error: Un
known option 'italian'.

./doc.tex:42: Undefined control sequence.
l.42 $x + \nonexistent
                       + y$
! Missing $ inserted.
<inserted text>
                $
l.58 a_1 + b_2
! LaTeX Error: File `stmaryrd.sty' not found.

Type X to quit or <RETURN> to proceed,
or enter new name. (Default extension: sty)

Enter file name:
./MFI.tex:15: Emergency stop.
<read *>

l.15 \usepackage
"#;
        let diags = parse_diagnostics(sample_log);
        assert_eq!(diags.len(), 4);
        assert_eq!(diags[0].line, None);
        assert!(diags[0].title.contains("italian"));
        assert_eq!(diags[1].line, Some(42));
        assert!(diags[1].title.contains("\\nonexistent"));
        assert_eq!(diags[2].line, Some(58));
        assert!(diags[2].title.contains("$"));
        assert_eq!(diags[3].line, Some(15));
        assert!(diags[3].title.contains("stmaryrd.sty"));
    }

    #[test]
    fn parses_synctex_reverse_search_output() {
        let sample = "\
This is SyncTeX command line utility, version 1.5
SyncTeX result begin
Output:.build/MFI.pdf
Input:/home/user/./MFI.tex
Line:342
Column:-1
Offset:0
Context:
SyncTeX result end
";
        let res = parse_synctex_edit_output(sample).expect("parsed reverse sync");
        assert_eq!(res.file_path, PathBuf::from("/home/user/./MFI.tex"));
        assert_eq!(res.line, 342);
    }

    #[test]
    fn remaps_shadow_live_tex_path_back_to_source() {
        let dir = std::env::temp_dir().join("feathertex_live_remap_test");
        let _ = std::fs::remove_dir_all(&dir);
        let proj = dir.join("proj");
        let live_dir = dir.join("live");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::create_dir_all(&live_dir).unwrap();
        let real = proj.join("notes.tex");
        let shadow = live_dir.join("notes.tex");
        let body = live_dir.join("notes_body.tex");
        std::fs::write(&real, "").unwrap();
        std::fs::write(&shadow, "").unwrap();
        std::fs::write(&body, "").unwrap();
        std::fs::write(live_dir.join(".origin"), proj.to_string_lossy().as_bytes()).unwrap();

        assert_eq!(remap_live_tex_path(shadow), real);
        assert_eq!(remap_live_tex_path(body), real);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn splits_preamble_preserving_exact_body_line_numbers() {
        let src = "\\documentclass{article}\n\\usepackage{amsmath}\n\\begin{document}\nHello\n\\end{document}\n";
        let (pre, body) = split_preamble_and_body(src).expect("valid split");
        assert!(pre.contains("\\usepackage{amsmath}"));
        let body_lines: Vec<&str> = body.lines().collect();
        assert_eq!(body_lines[0], "%");
        assert_eq!(body_lines[1], "%");
        assert_eq!(body_lines[2], "\\begin{document}");
        assert_eq!(body_lines[3], "Hello");
    }

    #[test]
    fn promotes_staged_live_pdf_atomically_into_project_dir() {
        let dir = std::env::temp_dir().join("feathertex_promote_test");
        let _ = std::fs::remove_dir_all(&dir);
        let live = dir.join("live");
        std::fs::create_dir_all(&live).unwrap();
        let live_pdf = live.join("doc.pdf");
        let live_sync = live.join("doc.synctex");
        std::fs::write(&live_pdf, b"%PDF-new").unwrap();
        std::fs::write(&live_sync, b"SyncTeX").unwrap();
        std::fs::write(live.join(".origin"), dir.to_string_lossy().as_bytes()).unwrap();

        let staged = CompileResult {
            success: true,
            pdf_path: Some(live_pdf.clone()),
            total_pages: 1,
            page_aspect_ratio: 1.4142,
            page_width_pts: 595.28,
            page_height_pts: 841.89,
            initial_pages: Vec::new(),
            sync_target: None,
            diagnostics: Vec::new(),
            preview_note: None,
            log: String::new(),
            elapsed_secs: 0.4,
        };

        let promoted = promote_staged_live_result(staged).expect("promoted");
        let expected_pdf = dir.join("output").join("pdf").join("doc.pdf");
        assert_eq!(promoted.pdf_path, Some(expected_pdf.clone()));
        assert_eq!(std::fs::read(&expected_pdf).unwrap(), b"%PDF-new");
        assert!(dir.join("output").join("synctex").join("doc.synctex").exists());
        assert!(!live_pdf.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remaps_origin_marker_and_promotes_aux_across_directories() {
        let base = std::env::temp_dir().join("feathertex_origin_promote_test");
        let proj = base.join("project");
        let shm_like = base.join("ram_live");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::create_dir_all(&shm_like).unwrap();

        let real_tex = proj.join("thesis.tex");
        std::fs::write(&real_tex, "\\documentclass{article}").unwrap();
        std::fs::write(shm_like.join(".origin"), proj.to_string_lossy().as_bytes()).unwrap();
        let live_tex = shm_like.join("thesis.tex");
        std::fs::write(&live_tex, "%").unwrap();
        assert_eq!(remap_live_tex_path(live_tex), real_tex);

        let live_pdf = shm_like.join("thesis.pdf");
        let live_sync = shm_like.join("thesis.synctex");
        let live_aux = shm_like.join("thesis.aux");
        std::fs::write(&live_pdf, b"%PDF-ram").unwrap();
        std::fs::write(&live_sync, b"SyncTeX-ram").unwrap();
        std::fs::write(&live_aux, b"\\relax").unwrap();

        let staged = CompileResult {
            success: true,
            pdf_path: Some(live_pdf),
            total_pages: 0,
            page_aspect_ratio: 1.4142,
            page_width_pts: 595.28,
            page_height_pts: 841.89,
            initial_pages: Vec::new(),
            sync_target: None,
            diagnostics: Vec::new(),
            preview_note: None,
            log: String::new(),
            elapsed_secs: 0.2,
        };

        let promoted = promote_staged_live_result(staged).expect("promoted from origin");
        let out_dir = proj.join("output");
        assert_eq!(
            promoted.pdf_path,
            Some(out_dir.join("pdf").join("thesis.pdf"))
        );
        assert_eq!(
            std::fs::read(out_dir.join("pdf").join("thesis.pdf")).unwrap(),
            b"%PDF-ram"
        );
        assert!(out_dir.join("synctex").join("thesis.synctex").exists());
        assert!(out_dir.join("auxiliary").join("thesis.aux").exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn poppler_ffi_reads_metadata_and_renders_rgba_page() {
        if !crate::poppler_ffi::is_available() {
            return;
        }
        let dir = std::env::temp_dir().join("feathertex_poppler_ffi_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tex = dir.join("mini.tex");
        std::fs::write(
            &tex,
            "\\documentclass{article}\n\\begin{document}\nHello $x^2$.\n\\end{document}\n",
        )
        .unwrap();

        let status = std::process::Command::new("pdflatex")
            .current_dir(&dir)
            .args(["-interaction=batchmode", "mini.tex"])
            .status();
        if status.is_ok_and(|s| s.success()) {
            let pdf = dir.join("mini.pdf");
            let (pages, aspect, w_pts, h_pts) =
                crate::poppler_ffi::pdf_metadata_sync(&pdf).expect("poppler metadata");
            assert_eq!(pages, 1);
            assert!(w_pts > 400.0 && h_pts > 600.0 && aspect > 1.0);

            let rendered =
                crate::poppler_ffi::render_pages_sync(&pdf, &[1], 320, 452).expect("poppler render");
            assert_eq!(rendered.len(), 1);
            match &rendered[0].data {
                RenderedPageData::Rgba {
                    width,
                    height,
                    bytes,
                } => {
                    assert_eq!((*width, *height), (320, 452));
                    assert_eq!(bytes.len(), 320 * 452 * 4);
                    // Background pixel at top-left should be opaque white.
                    assert_eq!(&bytes[0..4], &[255, 255, 255, 255]);
                }
                _ => panic!("expected direct RGBA buffer from poppler_ffi"),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_non_utf8_log_lossily_and_extracts_sigma_missing_dollar_line() {
        let dir = std::env::temp_dir().join("feathertex_non_utf8_log_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("doc.log");

        // Simulate pdfTeX splitting a 2-byte UTF-8 accented char ('è' = 0xC3 0xA8) across a 79-byte wrap
        let mut raw = b"Overfull \\hbox: propriet\xc3\n\xa8 del sistema\n".to_vec();
        raw.extend_from_slice(
            b"./MFI.tex:42: Missing $ inserted.\n<inserted text>\n                $\nl.42 Testo con \\sigma qui.\n",
        );
        std::fs::write(&log_path, raw).unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let log_str = rt
            .block_on(read_log_lossy(&log_path))
            .expect("lossy log read must succeed even with split UTF-8 bytes");
        let diags = parse_diagnostics(&log_str);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].line, Some(42));
        assert!(diags[0].title.contains('$'));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compiles_bibliography_recipe_with_bibtex_and_tex_root() {
        if std::process::Command::new("pdflatex").arg("--version").output().is_err()
            || std::process::Command::new("bibtex").arg("--version").output().is_err()
        {
            return;
        }

        let dir = std::env::temp_dir().join("feathertex_bib_recipe_test");
        let _ = std::fs::remove_dir_all(&dir);
        let chap_dir = dir.join("chapters");
        std::fs::create_dir_all(&chap_dir).unwrap();

        let bib_path = dir.join("refs.bib");
        std::fs::write(
            &bib_path,
            "@article{knuth1984,\n  author={Donald E. Knuth},\n  title={Literate Programming},\n  journal={The Computer Journal},\n  year={1984}\n}\n",
        )
        .unwrap();

        let main_path = dir.join("main.tex");
        std::fs::write(
            &main_path,
            "\\documentclass{article}\n\\begin{document}\n\\input{chapters/cap1}\n\\bibliographystyle{plain}\n\\bibliography{refs}\n\\end{document}\n",
        )
        .unwrap();

        let cap1_path = chap_dir.join("cap1.tex");
        std::fs::write(
            &cap1_path,
            "% !TeX root = ../main.tex\nCitiamo Knuth~\\cite{knuth1984}.\n",
        )
        .unwrap();

        let bib_recipe = crate::recipes::builtin_recipes()
            .into_iter()
            .find(|r| r.id == "pdflatex_bibtex")
            .unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let res = rt
            .block_on(compile_with_recipe(
                cap1_path.clone(),
                None,
                bib_recipe,
                false,
                2,
                1,
                500,
            ))
            .expect("bib recipe compilation result");

        assert!(res.success, "expected recipe success, log:\n{}", res.log);
        assert!(res.pdf_path.as_ref().is_some_and(|p| p.exists()));
        assert!(res.log.contains("=== [2/4] BibTeX ==="));
        assert!(res.log.contains("=== Active !TeX root:"));
        assert!(dir.join("output").join("pdf").join("main.pdf").exists());
        assert!(dir.join("output").join("bibliography").join("main.bbl").exists());
        assert!(dir.join("output").join("log").join("main.log").exists());
        assert!(dir.join("output").join("auxiliary").join("main.aux").exists());
        assert!(dir.join("output").join("synctex").join("main.synctex").exists());
        // Project root stays completely clean of generated artifacts.
        assert!(!dir.join("main.aux").exists());
        assert!(!dir.join("main.bbl").exists());
        assert!(!dir.join("main.log").exists());
        assert!(!dir.join("main.pdf").exists());
        assert!(!dir.join(".build").exists());

        // Also verify default single-step `pdfLaTeX` auto-runs BibTeX + pinned `master_override`
        let _ = std::fs::remove_dir_all(dir.join("output"));
        let cap2_path = chap_dir.join("cap2.tex");
        std::fs::write(&cap2_path, " Capitolo senza magic comment.\n").unwrap();
        let default_recipe = crate::recipes::builtin_recipes().into_iter().next().unwrap();
        let auto_res = rt
            .block_on(compile_with_recipe(
                cap2_path,
                Some(main_path.clone()),
                default_recipe,
                false,
                1,
                1,
                500,
            ))
            .expect("auto bib + master override");
        assert!(auto_res.success, "auto bib failed:\n{}", auto_res.log);
        assert!(auto_res.log.contains("=== [auto] BibTeX ==="));
        assert!(dir.join("output").join("bibliography").join("main.bbl").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tikz_preamble_skips_fmt_precompilation() {
        let tikz_pre = "\\documentclass{article}\n\\usepackage{tikz}\n\\usepackage{tikz-cd}\n";
        assert!(!preamble_supports_fmt(tikz_pre));
        let plain_pre = "\\documentclass{article}\n% \\usepackage{tikz}\n\\usepackage{amsmath}\n";
        assert!(preamble_supports_fmt(plain_pre));
    }

    #[test]
    fn compiles_isolated_chapter_borrowing_master_preamble() {
        if std::process::Command::new("pdflatex").arg("--version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join("feathertex_iso_chapter_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let main_path = dir.join("main.tex");
        std::fs::write(
            &main_path,
            "\\documentclass{article}\n\\newcommand{\\mygreeting}{CiaoIsolato}\n\\begin{document}\n\\input{cap1}\n\\end{document}\n",
        )
        .unwrap();

        let cap1_src = "% !TeX root = main.tex\n\\section{Uno}\n\\mygreeting\n";
        let cap1_path = dir.join("cap1.tex");
        std::fs::write(&cap1_path, cap1_src).unwrap();

        let default_recipe = crate::recipes::builtin_recipes().into_iter().next().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let res = rt
            .block_on(compile_isolated_file(
                cap1_path.clone(),
                cap1_src.to_string(),
                None,
                default_recipe,
                false,
                Vec::new(),
                2,
                1,
                500,
            ))
            .expect("isolated compilation result");

        assert!(res.success, "expected isolated success, log:\n{}", res.log);
        assert!(res.total_pages >= 1);
        let pdf = res.pdf_path.as_ref().expect("isolated PDF path");
        assert!(pdf.exists());
        if let Some(rev) = rt.block_on(synctex_reverse_search(pdf, 1, 150.0, 150.0)) {
            assert_eq!(
                rev.file_path,
                std::fs::canonicalize(&cap1_path).unwrap_or(cap1_path)
            );
        }
        // Must not pollute project dir with cap1.pdf, .build, or output/
        assert!(!dir.join("cap1.pdf").exists());
        assert!(!dir.join("output").exists());
        assert!(!dir.join(".build").exists());

        if let Some(iso_dir) = pdf.parent() {
            let _ = std::fs::remove_dir_all(iso_dir);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compiles_isolated_dotted_chapter_with_lualatex_biber_recipe() {
        if std::process::Command::new("lualatex").arg("--version").output().is_err()
            || std::process::Command::new("biber").arg("--version").output().is_err()
        {
            return;
        }
        let dir = std::env::temp_dir().join("feathertex_iso_lualatex_biber_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let bib_path = dir.join("Bibliografia.bib");
        std::fs::write(
            &bib_path,
            "@book{hartshorne1977,\n  author={Robin Hartshorne},\n  title={Algebraic Geometry},\n  year={1977}\n}\n",
        )
        .unwrap();

        let main_path = dir.join("main.tex");
        std::fs::write(
            &main_path,
            "\\documentclass{book}\n\\usepackage{amsmath,amssymb,amsthm}\n\\usepackage[backend=biber,style=alphabetic]{biblatex}\n\\addbibresource{Bibliografia.bib}\n\\usepackage{fontspec}\n\\newtheorem{definition}{Definition}\n\\DeclareMathOperator{\\Sym}{Sym}\n\\begin{document}\n\\include{Chp_1.1}\n\\end{document}\n",
        )
        .unwrap();

        // Mirrors the user's `Chp_1.1.tex`: dotted filename, no `\documentclass`, no `!TeX root`.
        let chp_src = "\\section{The Symmetric Algebra}\n\\begin{definition}\nWe consider $\\Sym_A(M)$.\n\\end{definition}\n";
        let chp_path = dir.join("Chp_1.1.tex");
        std::fs::write(&chp_path, chp_src).unwrap();

        let lualatex_biber_recipe = CompileRecipe {
            id: "custom_lualatex_biber".to_string(),
            name: "LuaLaTeX + Biber".to_string(),
            steps: vec![
                RecipeStep::LuaLatex,
                RecipeStep::Biber,
                RecipeStep::LuaLatex,
                RecipeStep::LuaLatex,
            ],
            builtin: false,
        };

        let rt = tokio::runtime::Runtime::new().unwrap();
        let res = rt
            .block_on(compile_isolated_file(
                chp_path.clone(),
                chp_src.to_string(),
                None,
                lualatex_biber_recipe,
                false,
                Vec::new(),
                2,
                1,
                500,
            ))
            .expect("isolated dotted chapter result");

        assert!(res.success, "expected isolated success, log:\n{}", res.log);
        assert!(res.total_pages >= 1);
        let pdf = res.pdf_path.clone().expect("isolated PDF path");
        assert!(pdf.exists());
        assert_eq!(
            pdf.file_name().and_then(|n| n.to_str()),
            Some("Chp_1_1_iso.pdf")
        );
        if let Some(rev) = rt.block_on(synctex_reverse_search(&pdf, 1, 150.0, 200.0)) {
            assert_eq!(
                rev.file_path,
                std::fs::canonicalize(&chp_path).unwrap_or(chp_path)
            );
        }
        assert!(!dir.join("Chp_1.1.pdf").exists());
        assert!(!dir.join("output").exists());

        if let Some(iso_dir) = pdf.parent() {
            let _ = std::fs::remove_dir_all(iso_dir);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compiles_with_lualatex_recipe() {
        if std::process::Command::new("lualatex").arg("--version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join("feathertex_lualatex_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let tex = dir.join("lua_doc.tex");
        std::fs::write(
            &tex,
            "\\documentclass{article}\n\\begin{document}\nCiao da LuaLaTeX!\n\\end{document}\n",
        )
        .unwrap();

        let lua_recipe = crate::recipes::builtin_recipes()
            .into_iter()
            .find(|r| r.id == "lualatex")
            .unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let res = rt
            .block_on(compile_with_recipe(tex, None, lua_recipe, false, 3, 1, 500))
            .expect("lualatex result");

        assert!(res.success, "expected lualatex success, log:\n{}", res.log);
        assert!(res.log.contains("=== [1/1] LuaLaTeX ==="));
        assert!(res.pdf_path.as_ref().is_some_and(|p| p.exists()));
        assert!(dir.join("output").join("pdf").join("lua_doc.pdf").exists());
        assert!(dir.join("output").join("log").join("lua_doc.log").exists());
        assert!(!dir.join("lua_doc.log").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compiles_with_custom_path_executable_recipe() {
        let dir = std::env::temp_dir().join("feathertex_custom_cmd_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let tex = dir.join("custom_doc.tex");
        std::fs::write(
            &tex,
            "\\documentclass{article}\n\\begin{document}\nCustom PATH step test!\n\\end{document}\n",
        )
        .unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();

        // 1. Plain executable name (auto TeX flags)
        let plain_recipe = CompileRecipe {
            id: "custom_plain".to_string(),
            name: "Plain PATH".to_string(),
            steps: vec![RecipeStep::Custom {
                program: "pdflatex".to_string(),
                args: String::new(),
            }],
            builtin: false,
        };
        let res_plain = rt
            .block_on(compile_with_recipe(
                tex.clone(),
                None,
                plain_recipe,
                false,
                3,
                1,
                500,
            ))
            .expect("plain custom recipe result");
        assert!(
            res_plain.success,
            "expected plain custom recipe success, log:\n{}",
            res_plain.log
        );
        assert!(dir.join("output").join("pdf").join("custom_doc.pdf").exists());

        // 2. Explicit custom arguments with %outdir and %file placeholders
        let args_recipe = CompileRecipe {
            id: "custom_args".to_string(),
            name: "Explicit args PATH".to_string(),
            steps: vec![RecipeStep::Custom {
                program: "pdflatex".to_string(),
                args: "-interaction=batchmode -output-directory=%outdir %file".to_string(),
            }],
            builtin: false,
        };
        let res_args = rt
            .block_on(compile_with_recipe(
                tex,
                None,
                args_recipe,
                false,
                3,
                1,
                500,
            ))
            .expect("args custom recipe result");
        assert!(
            res_args.success,
            "expected args custom recipe success, log:\n{}",
            res_args.log
        );
        assert!(dir.join("output").join("pdf").join("custom_doc.pdf").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_path_executables_safely_and_expands_tokens_single_pass() {
        assert!(resolve_executable_in_path("./retex").is_err());
        assert!(resolve_executable_in_path("../retex").is_err());
        assert!(resolve_executable_in_path("definitely_nonexistent_tex_bin_xyz").is_err());

        // Single-pass expansion must not re-expand placeholders inside substituted values.
        let (expanded, saw_file) = expand_custom_arg_token(
            "--out=%outdir/%stem.pdf",
            "/tmp/%stem/main.tex",
            "doc",
            "/tmp/%dir/out",
            "/tmp/work",
            false,
        );
        assert!(saw_file);
        assert_eq!(expanded, "--out=/tmp/%dir/out/doc.pdf");
    }

    #[test]
    fn reverse_search_synctex_fallback_maps_formula_and_skips_sty_files() {
        let dir = std::env::temp_dir().join("feathertex_rev_sync_formula_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let tex = dir.join("formula.tex");
        std::fs::write(
            &tex,
            "\\documentclass{article}\n\\usepackage{amsmath}\n\\begin{document}\nIntro paragraph.\n\n\\begin{equation}\n  E = mc^2 + \\int_0^1 x\\,dx\n\\end{equation}\n\nConclusion.\n\\end{document}\n",
        )
        .unwrap();

        let recipe = crate::recipes::builtin_recipes()
            .into_iter()
            .find(|r| r.id == "pdflatex")
            .unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let res = rt
            .block_on(compile_with_recipe(tex.clone(), None, recipe, false, 7, 1, 500))
            .expect("compile formula result");
        assert!(res.success, "expected formula compile success");

        let pdf = res.pdf_path.expect("pdf path");
        let syn_path = dir.join("output").join("synctex").join("formula.synctex");
        assert!(syn_path.is_file(), "expected uncompressed synctex file");

        let syn_text = std::fs::read_to_string(&syn_path).unwrap();
        // Verify pure-Rust fallback skips system .sty inputs and maps near equation vertical coordinate (~165bp).
        let fb = reverse_search_synctex_content(&syn_text, 1, 295.0, 165.0, Some(&dir))
            .expect("fallback reverse sync result");
        let canon_tex = std::fs::canonicalize(&tex).unwrap_or(tex.clone());
        assert_eq!(fb.file_path, canon_tex);
        assert!(
            (5..=9).contains(&fb.line),
            "expected line near equation (5..=9), got {}",
            fb.line
        );

        // Verify full async synctex_reverse_search resolves to exact canonical user `.tex`.
        let rev = rt
            .block_on(synctex_reverse_search(&pdf, 1, 295.0, 165.0))
            .expect("async synctex_reverse_search");
        assert_eq!(rev.file_path, canon_tex);
        assert!(rev.line >= 5 && rev.line <= 9);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
