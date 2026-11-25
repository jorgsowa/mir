use std::path::PathBuf;
use std::process;
use std::sync::Arc;
use std::time::{Duration, Instant};

use indicatif::{ProgressBar, ProgressStyle};

use mir_analyzer::{
    dead_code_issue_kinds, discover_files_pruned, discover_files_with_extensions,
    opt_in_issue_kinds, unused_variable_issue_kinds, AnalysisResult, AnalysisSession, BatchOptions,
    IndexCancel, IndexParallelism, PhpFileExtensions, PhpVersion,
};

use crate::config::{Config, ErrorLevel};
use crate::path_util::normalize_for_compare;
use crate::{color, Cli, OutputFormat};

// ---------------------------------------------------------------------------
// Public entry points — one per project type
// ---------------------------------------------------------------------------

pub fn run_composer_flow(
    cli: &Cli,
    config: &Config,
    config_base: &std::path::Path,
    composer_root: &std::path::Path,
) -> (Vec<PathBuf>, AnalysisResult, Duration) {
    let extensions = PhpFileExtensions::new(&config.file_extensions);
    let map = match mir_analyzer::composer::Psr4Map::from_composer_with_extensions(
        composer_root,
        extensions.clone(),
    ) {
        Ok(m) => m,
        Err(mir_analyzer::composer::ComposerError::MissingAutoload) => {
            return run_plain_flow(cli, config, config_base);
        }
        Err(e) => {
            eprintln!("mir: composer error: {e}");
            process::exit(2);
        }
    };

    let version = resolve_php_version(config);
    let cache_dir = if cli.no_cache {
        None
    } else {
        Some(
            cli.cache_dir
                .clone()
                .unwrap_or_else(|| composer_root.join(".mir/cache")),
        )
    };
    let (stub_files, stub_dirs) = collect_stub_paths(config, config_base);
    let mut session = build_session(
        version,
        config.memoize_method_call_results,
        RuleOptions::of(cli, config).rooted(composer_root),
        config.forbidden_functions.clone(),
        cache_dir,
        stub_files,
        stub_dirs,
    );
    session = session.with_psr4(Arc::new(map.clone()));

    let opts = build_batch_opts(cli, config);

    // Lazy vendor by default: only eagerly load `autoload.files` entries.
    // Set `MIR_EAGER_VENDOR=1` to parse every vendor file upfront.
    let eager_vendor = std::env::var("MIR_EAGER_VENDOR")
        .ok()
        .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes"));

    let ignore_dirs = resolve_ignore_dirs(config, config_base);

    let is_composer_root =
        |p: &PathBuf| normalize_for_compare(p) == normalize_for_compare(composer_root);
    let analyze_whole_composer_project =
        cli.paths.is_empty() || cli.paths.iter().any(is_composer_root);

    let mut discovered: Vec<PathBuf> = if analyze_whole_composer_project {
        let all = map.project_files();
        if config.project_dirs.is_empty() {
            all
        } else {
            // `<projectFiles>` intersects with the composer autoload roots
            // rather than replacing them — a dir outside every autoload root
            // still contributes nothing, same as before this config existed.
            let project_roots: Vec<PathBuf> = config
                .project_dirs
                .iter()
                .flat_map(|d| expand_glob_dir(d, config_base))
                .collect();
            filter_to_dirs(all, &project_roots, composer_root)
        }
    } else {
        Vec::new()
    };
    if !cli.paths.is_empty() {
        let mut seen: std::collections::HashSet<PathBuf> = discovered.iter().cloned().collect();
        let ignored = normalized_dir_set(&ignore_dirs);
        for path in cli.paths.iter().filter(|p| !is_composer_root(p)) {
            for file in discover_unignored(path, &extensions, &ignored, composer_root) {
                if seen.insert(file.clone()) {
                    discovered.push(file);
                }
            }
        }
    }

    let files = filter_ignore(discovered, &ignore_dirs, composer_root);

    if files.is_empty() {
        if !cli.quiet {
            eprintln!("No PHP files found via composer.json.");
        }
        process::exit(0);
    }

    if !cli.quiet {
        eprintln!(
            "{} Analyzing {} file{} (from composer.json)...",
            color::banner(),
            files.len(),
            if files.len() == 1 { "" } else { "s" },
        );
    }

    session.ensure_all_stubs();

    // vendor autoload.files globals are lazy-loaded automatically on first
    // FileAnalyzer call (via prepare_ast_for_analysis → ensure_vendor_eager_functions).
    // In eager-vendor mode we still pre-index everything upfront.
    if eager_vendor {
        let vendor_files = map.vendor_files();
        if !vendor_files.is_empty() {
            if !cli.quiet {
                eprintln!(
                    "mir: scanning {} vendor files for types...",
                    vendor_files.len()
                );
            }
            index_vendor_chunked(&mut session, &vendor_files);
        }
    } else {
        let eager_files = map.vendor_eager_files();
        if !eager_files.is_empty() && !cli.quiet {
            eprintln!(
                "mir: {} files-autoload entries will be lazy-loaded ({} classmap entries available lazily)",
                eager_files.len(),
                map.classmap_len()
            );
        }
    }

    let show_progress = !cli.no_progress && !cli.quiet && matches!(cli.format, OutputFormat::Text);
    let start = Instant::now();
    let result = run_with_progress(session, &files, opts, show_progress);
    (files, result, start.elapsed())
}

pub fn run_plain_flow(
    cli: &Cli,
    config: &Config,
    config_base: &std::path::Path,
) -> (Vec<PathBuf>, AnalysisResult, Duration) {
    let paths: Vec<PathBuf> = if cli.paths.is_empty() {
        vec![std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))]
    } else {
        cli.paths.clone()
    };

    let extensions = PhpFileExtensions::new(&config.file_extensions);
    let ignore_dirs = resolve_ignore_dirs(config, config_base);

    let scan_roots: Vec<PathBuf> = if !config.project_dirs.is_empty() && cli.paths.is_empty() {
        config
            .project_dirs
            .iter()
            .flat_map(|d| expand_glob_dir(d, config_base))
            .collect()
    } else {
        paths
    };

    let cwd_abs = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let ignored = normalized_dir_set(&ignore_dirs);
    let files = filter_ignore(
        scan_roots
            .iter()
            .flat_map(|p| discover_unignored(p, &extensions, &ignored, &cwd_abs))
            .collect(),
        &ignore_dirs,
        &cwd_abs,
    );

    if files.is_empty() {
        if !cli.quiet {
            eprintln!("No PHP files found.");
        }
        process::exit(0);
    }

    if !cli.quiet {
        eprintln!(
            "{} Analyzing {} file{}{}...",
            color::banner(),
            files.len(),
            if files.len() == 1 { "" } else { "s" },
            cli.php_version
                .as_deref()
                .map(|v| format!(" (PHP {v})"))
                .unwrap_or_default(),
        );
    }

    let version = resolve_php_version(config);
    let cache_dir = if cli.no_cache {
        None
    } else {
        cli.cache_dir.clone().or_else(default_cache_dir)
    };
    let (stub_files, stub_dirs) = collect_stub_paths(config, config_base);
    let mut session = build_session(
        version,
        config.memoize_method_call_results,
        RuleOptions::of(cli, config).rooted(config_base),
        config.forbidden_functions.clone(),
        cache_dir,
        stub_files,
        stub_dirs,
    );
    let opts = build_batch_opts(cli, config);

    session.ensure_all_stubs();

    // Collect type definitions from ignore_dirs (vendor) — no error reporting there.
    if !ignore_dirs.is_empty() {
        let vendor_files: Vec<PathBuf> = ignore_dirs
            .iter()
            .flat_map(|p| discover_files_with_extensions(p, &extensions))
            .collect();
        if !vendor_files.is_empty() {
            if !cli.quiet {
                eprintln!(
                    "mir: scanning {} vendor files for types...",
                    vendor_files.len()
                );
            }
            index_vendor_chunked(&mut session, &vendor_files);
        }
    }

    let show_progress = !cli.no_progress && !cli.quiet && matches!(cli.format, OutputFormat::Text);
    let start = Instant::now();
    let result = run_with_progress(session, &files, opts, show_progress);
    (files, result, start.elapsed())
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Default number of vendor files indexed per `index_batch` chunk; override
/// with `MIR_INDEX_CHUNK` for tuning.
const VENDOR_INDEX_CHUNK: usize = 512;

/// Build the workspace symbol index from vendor files via the chunked
/// background-indexing engine (`index_batch` + `finalize_index`) instead of the
/// one-shot `collect_definitions`.
///
/// The CLI is a batch run with no concurrent interactive reads and no
/// cancellation, so the per-chunk short-write-window and `IndexCancel` are inert
/// here — the win over `collect_definitions` is **transient peak RSS**: this
/// reads and collects one chunk at a time, so the all-files read buffer and the
/// all-files `StubSlice` clones never coexist. The registered file *texts* are
/// retained by salsa either way.
///
/// No `finalize_index` (full rebuild) is issued: each `index_batch` merges its
/// chunk into the singleton incrementally, and `incremental_index_matches_-
/// full_rebuild` proves the incrementally-merged index equals a full rebuild for
/// arbitrary chunk order — so a trailing rebuild here would be pure duplicate
/// work. (A long-lived consumer that *edits* after warm-up still calls
/// `finalize_index` once; a one-shot batch run that only reads does not.)
fn index_vendor_chunked(session: &mut AnalysisSession, vendor_files: &[PathBuf]) {
    use rayon::prelude::*;

    let chunk_size = std::env::var("MIR_INDEX_CHUNK")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(VENDOR_INDEX_CHUNK);

    let cancel = IndexCancel::new();
    for paths in vendor_files.chunks(chunk_size) {
        // Read this chunk's texts off-thread, in parallel, then index and drop —
        // keeping only one chunk's worth of transient buffers alive at a time.
        let pairs: Vec<(Arc<str>, Arc<str>)> = paths
            .par_iter()
            .filter_map(|p| {
                let src = mir_analyzer::read_php_source(p).ok()?;
                Some((
                    Arc::from(p.to_string_lossy().as_ref()),
                    Arc::from(src.as_str()),
                ))
            })
            .collect();
        session.index_batch(&pairs, IndexParallelism::Rayon, &cancel);
    }
}

pub fn default_cache_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Caches/mir"))
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("mir"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        std::env::var_os("XDG_CACHE_HOME")
            .map(|d| PathBuf::from(d).join("mir"))
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/mir")))
    }
}

fn resolve_php_version(config: &Config) -> PhpVersion {
    config
        .php_version
        .as_deref()
        .and_then(|raw| match raw.parse::<PhpVersion>() {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("mir: {}; using default PHP {}", e, PhpVersion::LATEST);
                None
            }
        })
        .unwrap_or(PhpVersion::LATEST)
}

/// Which rules a run applies: taint analysis, and the frameworks whose functions it knows.
#[derive(Clone)]
struct RuleOptions {
    taint: bool,
    public_api_taint: bool,
    cli_input_taint: bool,
    stored_taint: bool,
    frameworks: Option<mir_analyzer::frameworks::FrameworkSet>,
    /// Where the project's Blade and Twig templates live.
    template_root: Option<PathBuf>,
}

impl RuleOptions {
    fn rooted(mut self, root: &std::path::Path) -> Self {
        self.template_root = Some(root.to_path_buf());
        self
    }

    fn of(cli: &Cli, config: &Config) -> Self {
        let frameworks = config.frameworks.as_ref().map(|names| {
            names
                .iter()
                .filter_map(|name| {
                    let framework = mir_analyzer::frameworks::Framework::from_name(name);
                    if framework.is_none() {
                        eprintln!("mir: unknown framework {name:?} in <frameworks>; ignoring it");
                    }
                    framework
                })
                .collect()
        });
        RuleOptions {
            taint: !cli.no_taint,
            public_api_taint: cli.taint_public_api || config.taint_public_api,
            cli_input_taint: cli.taint_cli_input || config.taint_cli_input,
            stored_taint: cli.taint_stored || config.taint_stored,
            frameworks,
            template_root: None,
        }
    }
}

fn build_session(
    version: PhpVersion,
    memoize_method_call_results: bool,
    rules: RuleOptions,
    forbidden_functions: Vec<String>,
    cache_dir: Option<PathBuf>,
    stub_files: Vec<PathBuf>,
    stub_dirs: Vec<PathBuf>,
) -> AnalysisSession {
    let mut session = AnalysisSession::new(version)
        .with_memoize_method_call_results(memoize_method_call_results)
        .with_taint_analysis(rules.taint)
        .with_public_api_taint(rules.public_api_taint)
        .with_cli_input_taint(rules.cli_input_taint)
        .with_stored_taint(rules.stored_taint)
        .with_forbidden_functions(forbidden_functions);
    if let Some(frameworks) = rules.frameworks {
        session = session.with_frameworks(frameworks);
    }
    if let Some(root) = &rules.template_root {
        session = session.with_template_root(root);
    }
    // User stubs must be configured BEFORE the cache is opened: the cache epoch
    // folds in the user-stub fingerprint, so it has to see them at open time.
    if !stub_files.is_empty() || !stub_dirs.is_empty() {
        session = session.with_user_stubs(stub_files, stub_dirs);
    }
    if let Some(dir) = cache_dir {
        session = session.with_cache_dir(&dir);
    }
    session
}

fn build_batch_opts(cli: &Cli, config: &Config) -> BatchOptions {
    let find_dead_code = cli.find_dead_code;
    let audited = |kind: &str| cli.audit.iter().any(|p| p.issue_kinds().contains(&kind));
    // The CLI only reports diagnostics; per-expression symbols (hover /
    // go-to-definition data for LSP consumers) would be collected and never
    // read — a Laravel-scale run retains ~600k of them.
    let mut opts = BatchOptions::new().without_symbols();
    if !find_dead_code {
        opts.suppressed_issue_kinds
            .extend(dead_code_issue_kinds().iter().map(|s| (*s).to_string()));
    }
    // Like Psalm, dead-code analysis implies unused-variable reporting.
    if !(find_dead_code || config.find_unused_variables || config.find_unused_code) {
        opts.suppressed_issue_kinds.extend(
            unused_variable_issue_kinds()
                .iter()
                .map(|s| (*s).to_string()),
        );
    }
    // An opt-in kind is reported once an `<issueHandlers>` entry gives it a level, or an
    // `--audit` profile covers it; an explicit `suppress` entry still hides it.
    opts.suppressed_issue_kinds.extend(
        opt_in_issue_kinds()
            .iter()
            .filter(|k| {
                !audited(k)
                    && !matches!(config.issue_handlers.get(**k), Some(level) if *level != ErrorLevel::Suppress)
            })
            .map(|s| (*s).to_string()),
    );
    opts
}

/// Resolve each scoped issue handler's directories and files against `config_base`.
pub(crate) fn resolve_scoped_issue_handlers(config: &mut Config, config_base: &std::path::Path) {
    for scope in &mut config.scoped_issue_handlers {
        scope.resolved = scope
            .dirs
            .iter()
            .flat_map(|d| expand_glob_dir(d, config_base))
            .chain(scope.files.iter().map(|f| config_base.join(f)))
            .map(|p| normalize_for_compare(&p))
            .collect();
    }
}

fn resolve_ignore_dirs(config: &Config, config_base: &std::path::Path) -> Vec<PathBuf> {
    config
        .ignore_dirs
        .iter()
        .flat_map(|d| expand_glob_dir(d, config_base))
        .collect()
}

/// Resolve a `<directory name="...">` entry (from `<projectFiles>`/`<ignoreFiles>`) to
/// concrete on-disk directories, glob-expanding a `*` path segment the same way Psalm's
/// own `glob()`-based resolution does — `*` matches any run of characters within a single
/// path segment, never across a `/`. A pattern with no `*` at all is returned unexpanded
/// (joined to `config_base` if relative) even if that path doesn't exist, matching prior
/// behavior — but once ANY segment glob-expands, every segment (including later literal
/// ones) is existence-checked, since a real `glob()` call would never yield a dangling path.
fn expand_glob_dir(d: &str, config_base: &std::path::Path) -> Vec<PathBuf> {
    if !d.contains('*') {
        let p = PathBuf::from(d);
        return vec![if p.is_absolute() {
            p
        } else {
            config_base.join(d)
        }];
    }
    let p = PathBuf::from(d);
    let (mut current, rel): (Vec<PathBuf>, &str) = if p.is_absolute() {
        (vec![PathBuf::from("/")], d.trim_start_matches('/'))
    } else {
        (vec![config_base.to_path_buf()], d)
    };
    for segment in rel.split('/').filter(|s| !s.is_empty()) {
        if !segment.contains('*') {
            current = current
                .into_iter()
                .map(|base| base.join(segment))
                .filter(|p| p.is_dir())
                .collect();
            continue;
        }
        let mut next = Vec::new();
        for base in &current {
            let Ok(entries) = std::fs::read_dir(base) else {
                continue;
            };
            for entry in entries.flatten() {
                if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let name = entry.file_name();
                if glob_segment_matches(segment, &name.to_string_lossy()) {
                    next.push(entry.path());
                }
            }
        }
        current = next;
    }
    current
}

/// Match a single path segment (no `/`) against a glob pattern where `*` stands for any
/// run of characters — supports any number of `*` in one segment (`*Test*`, `a*b*c`), not
/// just the single-wildcard case Psalm's docs show as the common example.
fn glob_segment_matches(pattern: &str, name: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == name;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !name.starts_with(first) || !name.ends_with(last) {
        return false;
    }
    let mut rest = &name[first.len()..name.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        if part.is_empty() {
            continue;
        }
        match rest.find(part) {
            Some(idx) => rest = &rest[idx + part.len()..],
            None => return false,
        }
    }
    true
}

fn collect_stub_paths(
    config: &Config,
    config_base: &std::path::Path,
) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let stub_files = config
        .stub_files
        .iter()
        .map(|f| {
            let p = PathBuf::from(f);
            if p.is_absolute() {
                p
            } else {
                config_base.join(f)
            }
        })
        .collect();
    let stub_dirs = config
        .stub_dirs
        .iter()
        .map(|d| {
            let p = PathBuf::from(d);
            if p.is_absolute() {
                p
            } else {
                config_base.join(d)
            }
        })
        .collect();
    (stub_files, stub_dirs)
}

fn normalized_dir_set(dirs: &[PathBuf]) -> std::collections::HashSet<PathBuf> {
    use rayon::prelude::*;
    dirs.par_iter().map(|d| normalize_for_compare(d)).collect()
}

/// Discover PHP files under `root` without descending into an `ignored` (normalized)
/// directory; `base` is what [`filter_ignore`] anchors relative paths at.
fn discover_unignored(
    root: &std::path::Path,
    extensions: &PhpFileExtensions,
    ignored: &std::collections::HashSet<PathBuf>,
    base: &std::path::Path,
) -> Vec<PathBuf> {
    // Pruning must judge a directory exactly as `filter_ignore` later judges its files,
    // which only holds when anchoring at `base` names the tree being walked.
    let same_anchor = || {
        std::env::current_dir()
            .is_ok_and(|cwd| normalize_for_compare(&cwd) == normalize_for_compare(base))
    };
    if ignored.is_empty() || !(root.is_absolute() || same_anchor()) {
        return discover_files_with_extensions(root, extensions);
    }
    let canonical_root = normalize_for_compare(root);
    // The walk never follows symlinks, so a subdirectory's canonical path is the
    // root's plus its relative path; `filter_ignore` still runs on the result.
    discover_files_pruned(root, extensions, &|dir| {
        dir.strip_prefix(root).is_ok_and(|rel| {
            canonical_root
                .join(rel)
                .ancestors()
                .any(|a| ignored.contains(a))
        })
    })
}

fn filter_ignore(
    files: Vec<PathBuf>,
    ignore_dirs: &[PathBuf],
    base: &std::path::Path,
) -> Vec<PathBuf> {
    retain_by_dirs(files, ignore_dirs, base, false)
}

/// Keep only files under one of `roots` (resolved `<projectFiles>` directories) — the
/// inverse of `filter_ignore`'s exclude-list semantics.
fn filter_to_dirs(files: Vec<PathBuf>, roots: &[PathBuf], base: &std::path::Path) -> Vec<PathBuf> {
    retain_by_dirs(files, roots, base, true)
}

/// Keep the files that are (`inside`) or aren't under one of `dirs`, comparing
/// canonicalized paths. Runs on the rayon pool: glob entries like
/// `src/*/*/Tests` expand to hundreds of dirs, and a `realpath` per file plus
/// a prefix check per dir took ~0.9s serially on Symfony's 12k files before
/// analysis could start.
fn retain_by_dirs(
    files: Vec<PathBuf>,
    dirs: &[PathBuf],
    base: &std::path::Path,
    inside: bool,
) -> Vec<PathBuf> {
    use rayon::prelude::*;

    if dirs.is_empty() {
        return files;
    }
    let dirs: Vec<PathBuf> = dirs.par_iter().map(|d| normalize_for_compare(d)).collect();
    let under = |abs: &std::path::Path| dirs.iter().any(|d| abs.starts_with(d));
    // Files share parents, so canonicalize each parent once, and check it
    // against `dirs` once: a file is under a dir exactly when its parent is,
    // or when the entry names the file itself. Only a file that is itself a
    // symlink is resolved and checked on its own.
    let exact: std::collections::HashSet<&std::path::Path> =
        dirs.iter().map(PathBuf::as_path).collect();
    let parents: std::collections::HashSet<&std::path::Path> =
        files.iter().filter_map(|p| p.parent()).collect();
    let canonical_parents: std::collections::HashMap<&std::path::Path, (PathBuf, bool)> = parents
        .into_par_iter()
        .map(|parent| {
            let abs = if parent.is_absolute() {
                parent.to_path_buf()
            } else {
                base.join(parent)
            };
            let abs = normalize_for_compare(&abs);
            let parent_under = under(&abs);
            (parent, (abs, parent_under))
        })
        .collect();
    let keep: Vec<bool> = files
        .par_iter()
        .map(|p| {
            let is_symlink = p
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_symlink());
            let is_under = match (p.parent(), p.file_name()) {
                (Some(parent), Some(name)) if !is_symlink => {
                    let (abs_parent, parent_under) = &canonical_parents[parent];
                    *parent_under || exact.contains(abs_parent.join(name).as_path())
                }
                _ if p.is_absolute() => under(&normalize_for_compare(p)),
                _ => under(&normalize_for_compare(&base.join(p))),
            };
            is_under == inside
        })
        .collect();
    files
        .into_iter()
        .zip(keep)
        .filter_map(|(p, keep)| keep.then_some(p))
        .collect()
}

fn run_with_progress(
    mut session: AnalysisSession,
    files: &[PathBuf],
    mut opts: BatchOptions,
    show_progress: bool,
) -> AnalysisResult {
    if show_progress {
        let pb = Arc::new(
            ProgressBar::new(files.len() as u64).with_style(
                ProgressStyle::with_template(
                    "{spinner:.green} [{bar:40.cyan/blue}] {pos}/{len} files {elapsed_precise}",
                )
                .unwrap_or_else(|_| ProgressStyle::default_bar())
                .progress_chars("=> "),
            ),
        );
        let pb2 = pb.clone();
        opts.on_file_done = Some(Arc::new(move || {
            pb2.inc(1);
        }));
        let r = session.analyze_paths(files, &opts);
        pb.finish_and_clear();
        session.finish_for_exit();
        r
    } else {
        let r = session.analyze_paths(files, &opts);
        session.finish_for_exit();
        r
    }
}

#[cfg(test)]
mod filter_to_dirs_tests {
    use super::filter_to_dirs;
    use std::path::PathBuf;

    #[test]
    fn empty_roots_keeps_every_file() {
        let files = vec![
            PathBuf::from("/proj/src/A.php"),
            PathBuf::from("/proj/lib/B.php"),
        ];
        assert_eq!(
            filter_to_dirs(files.clone(), &[], &PathBuf::from("/proj")),
            files
        );
    }

    #[test]
    fn keeps_only_files_under_a_configured_root() {
        let files = vec![
            PathBuf::from("/proj/src/A.php"),
            PathBuf::from("/proj/lib/B.php"),
            PathBuf::from("/proj/src/Sub/C.php"),
        ];
        let roots = vec![PathBuf::from("/proj/src")];
        assert_eq!(
            filter_to_dirs(files, &roots, &PathBuf::from("/proj")),
            vec![
                PathBuf::from("/proj/src/A.php"),
                PathBuf::from("/proj/src/Sub/C.php"),
            ]
        );
    }

    #[test]
    fn ignore_entry_may_name_a_single_file() {
        use super::filter_ignore;
        let files = vec![
            PathBuf::from("/proj/src/A.php"),
            PathBuf::from("/proj/src/B.php"),
            PathBuf::from("/proj/srcB/C.php"),
        ];
        let ignore = [PathBuf::from("/proj/src/B.php"), PathBuf::from("/proj/src")];
        assert_eq!(
            filter_ignore(files.clone(), &ignore[..1], &PathBuf::from("/proj")),
            vec![
                PathBuf::from("/proj/src/A.php"),
                PathBuf::from("/proj/srcB/C.php"),
            ]
        );
        // A dir entry is a path-component prefix, not a string prefix.
        assert_eq!(
            filter_ignore(files, &ignore[1..], &PathBuf::from("/proj")),
            vec![PathBuf::from("/proj/srcB/C.php")]
        );
    }
}

#[cfg(test)]
mod glob_dir_tests {
    use super::{expand_glob_dir, glob_segment_matches};
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn make_dirs(root: &std::path::Path, rel_dirs: &[&str]) {
        for d in rel_dirs {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
    }

    #[test]
    fn segment_wildcard_matches_any_run_of_characters() {
        assert!(glob_segment_matches("*", "Tests"));
        assert!(glob_segment_matches("Test*", "TestsFoo"));
        assert!(glob_segment_matches("*Test", "FooTest"));
        assert!(glob_segment_matches("a*b*c", "a123b456c"));
        assert!(!glob_segment_matches("a*b*c", "a123b456"));
        assert!(!glob_segment_matches("Foo", "Bar"));
    }

    #[test]
    fn literal_pattern_returns_unexpanded_joined_path() {
        let base = PathBuf::from("/project");
        assert_eq!(expand_glob_dir("src", &base), vec![base.join("src")]);
        // Absolute literal pattern is returned as-is, config_base ignored.
        assert_eq!(
            expand_glob_dir("/abs/dir", &base),
            vec![PathBuf::from("/abs/dir")]
        );
    }

    #[test]
    fn single_wildcard_segment_expands_to_matching_subdirectories() {
        let tmp = TempDir::new().unwrap();
        make_dirs(
            tmp.path(),
            &["src/Module/Tests", "src/Other/Tests", "src/Other/NotTests"],
        );
        // A same-level FILE (not a directory) must never be treated as a wildcard match.
        std::fs::write(tmp.path().join("src/NotADir.php"), "").unwrap();
        let mut result = expand_glob_dir("src/*/Tests", tmp.path());
        result.sort();
        let mut expected = vec![
            tmp.path().join("src/Module/Tests"),
            tmp.path().join("src/Other/Tests"),
        ];
        expected.sort();
        assert_eq!(result, expected);
    }

    #[test]
    fn wildcard_with_no_matching_directories_expands_to_empty() {
        let tmp = TempDir::new().unwrap();
        make_dirs(tmp.path(), &["src/Module"]);
        assert!(expand_glob_dir("src/*/Tests", tmp.path()).is_empty());
    }

    #[test]
    fn wildcard_never_crosses_a_path_separator() {
        let tmp = TempDir::new().unwrap();
        // A directory literally named "Module/Tests" (impossible on a real fs, so this
        // just confirms a single "*" segment only ever matches one path component deep).
        make_dirs(tmp.path(), &["src/Module/Deep/Tests"]);
        assert!(expand_glob_dir("src/*/Tests", tmp.path()).is_empty());
    }
}
