use std::path::PathBuf;
use std::process;

// macOS's default `libmalloc` serializes heavily under the multi-threaded,
// allocation-dense `body_analysis` phase. mimalloc (per-thread arenas) is what
// the benchmarks already run under; matching it in the shipping binary removes
// that allocator-lock contention from real `mir` runs.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use clap::{Parser, ValueEnum};

mod analyze;
mod color;
mod composer;
mod config;
mod format;
mod path_util;
mod plugins;
mod report;

use color::ColorChoice;
use config::Config;

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

/// mir — fast PHP static analyzer
#[derive(Parser, Debug)]
#[command(name = "mir", version, about, long_about = None)]
struct Cli {
    /// Files or directories to analyze (defaults to current directory)
    #[arg(value_name = "PATH")]
    paths: Vec<PathBuf>,

    /// Output format
    #[arg(long, value_enum, default_value = "text")]
    format: OutputFormat,

    /// Show info-level issues (redundancies, style)
    #[arg(long)]
    show_info: bool,

    /// Suppress all output except errors (exit code only)
    #[arg(short, long)]
    quiet: bool,

    /// Extra diagnostic output (file-by-file counts)
    #[arg(short, long)]
    verbose: bool,

    /// Disable the progress bar
    #[arg(long)]
    no_progress: bool,

    /// Number of threads (defaults to logical CPU count)
    #[arg(short = 'j', long)]
    threads: Option<usize>,

    /// Print analysis statistics after the run
    #[arg(long)]
    stats: bool,

    /// PHP version to target (e.g. 8.2) — overrides config
    #[arg(long, value_name = "X.Y")]
    php_version: Option<String>,

    /// Override the cache directory (default: platform cache dir / mir)
    #[arg(long, value_name = "DIR")]
    cache_dir: Option<PathBuf>,

    /// Config file to use [default: mir.xml auto-discovered from current directory]
    #[arg(short = 'c', long, value_name = "FILE")]
    config: Option<PathBuf>,

    /// Baseline XML to suppress known issues [default: mir-baseline.xml, else psalm-baseline.xml]
    #[arg(long, value_name = "FILE")]
    baseline: Option<PathBuf>,

    /// Psalm-compatible strictness: 1 (strictest) to 8 (most lenient); unset keeps mir's severities
    #[arg(long, value_name = "1-8")]
    error_level: Option<u8>,

    /// Save all current issues to a baseline file and exit [default: mir-baseline.xml, replacing psalm-baseline.xml]
    #[arg(long, value_name = "FILE", num_args = 0..=1)]
    set_baseline: Option<Option<PathBuf>>,

    /// Update the baseline by removing issues that are no longer present
    #[arg(long)]
    update_baseline: bool,

    /// Report baseline entries that no longer match emitted issues
    #[arg(long)]
    report_stale_baseline: bool,

    /// Ignore the baseline and report all issues
    #[arg(long)]
    ignore_baseline: bool,

    /// Skip reading from and writing to the cache for this run
    #[arg(long)]
    no_cache: bool,

    /// Delete all cached results and exit
    #[arg(long)]
    clear_cache: bool,

    /// Run dead code detection (UnusedMethod, UnusedProperty, UnusedFunction)
    #[arg(long)]
    find_dead_code: bool,

    /// Skip taint analysis (no `Tainted*` issues); faster on large codebases
    #[arg(long)]
    no_taint: bool,

    /// Treat parameters of public functions and methods as tainted, to audit a library
    #[arg(long)]
    taint_public_api: bool,

    /// Treat command-line input ($argv, getopt(), STDIN, console arguments) as tainted
    #[arg(long)]
    taint_cli_input: bool,

    /// Treat stored data (database rows, the session, Eloquent attributes) as tainted
    #[arg(long)]
    taint_stored: bool,

    /// Report the opt-in issue kinds of an audit profile, such as `deserialization`
    #[arg(long, value_enum)]
    audit: Vec<AuditProfile>,

    /// Colorize output [default: auto-detect NO_COLOR/CLICOLOR/tty]
    #[arg(long, value_enum, default_value = "auto")]
    color: ColorChoice,
}

/// Opt-in issue kinds to report together for a focused review.
#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum AuditProfile {
    /// Every `unserialize()` without `allowed_classes`, and the magic methods a payload can chain.
    Deserialization,
    /// WordPress AJAX, admin-post and REST handlers that change state without checking who asks.
    AccessControl,
    /// User input passed to calls the analyzer can't resolve, where sinks go unchecked.
    TaintCoverage,
}

impl AuditProfile {
    fn issue_kinds(self) -> &'static [&'static str] {
        match self {
            AuditProfile::Deserialization => &["UnsafeUnserialize", "UnserializeGadget"],
            AuditProfile::AccessControl => &["MissingAuthorizationCheck"],
            AuditProfile::TaintCoverage => &["UntracedTaint"],
        }
    }
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum OutputFormat {
    Text,
    Json,
    GithubActions,
    Junit,
    Sarif,
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn main() {
    let cli = Cli::parse();
    color::apply(cli.color);

    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    if cli.clear_cache {
        // Resolve the composer root first so we clear the *project-local*
        // `.mir/cache` the analyze path actually uses — not just the platform
        // default. Done before config loading: clearing the cache needs neither.
        clear_cache(&cli, resolve_composer_root(&cli, &cwd).as_deref());
    }

    let (mut config, config_base) = load_config(&cli);
    analyze::resolve_scoped_issue_handlers(&mut config, &config_base);

    if let Some(level) = cli.error_level {
        config.error_level = Some(level.clamp(1, 8));
    }
    if let Some(ver) = &cli.php_version {
        config.php_version = Some(ver.clone());
    }

    let mut pool = rayon::ThreadPoolBuilder::new().stack_size(mir_analyzer::recursion::STACK_SIZE);
    if let Some(n) = cli.threads {
        pool = pool.num_threads(n);
    }
    if let Err(e) = pool.build_global() {
        eprintln!("mir: failed to set thread pool: {e}");
    }

    let composer_root = resolve_composer_root(&cli, &cwd)
        .or_else(|| composer_root_from_config(&cli, &config, &config_base));

    plugins::setup_plugins(&cli, &mut config, &config_base, composer_root.as_deref());

    report::check_set_baseline_target(&cli);
    let baseline = report::load_baseline(&cli, &config);
    if cli.update_baseline && cli.set_baseline.is_none() && baseline.is_none() {
        eprintln!(
            "mir: --update-baseline needs an existing baseline; create one with --set-baseline"
        );
        process::exit(2);
    }

    let (files, result, elapsed) = if let Some(ref root) = composer_root {
        analyze::run_composer_flow(&cli, &config, &config_base, root)
    } else {
        analyze::run_plain_flow(&cli, &config, &config_base)
    };

    report::run_output(&cli, &config, &files, result, baseline, elapsed);
}

// ---------------------------------------------------------------------------
// Bootstrap helpers
// ---------------------------------------------------------------------------

fn clear_cache(cli: &Cli, composer_root: Option<&std::path::Path>) -> ! {
    // Mirror the cache-dir resolution in `analyze::run_composer_flow`: an
    // explicit `--cache-dir`, else the project-local `{composer_root}/.mir/cache`,
    // else the platform default. The previous version only ever looked at the
    // platform default and removed a `cache.json` that no longer exists (the
    // format is `cache.bin`), so `--clear-cache` silently did nothing for a
    // normal project run.
    let cache_dir = cli
        .cache_dir
        .clone()
        .or_else(|| composer_root.map(|r| r.join(".mir/cache")))
        .or_else(analyze::default_cache_dir);
    if let Some(cache_dir) = cache_dir {
        if cache_dir.exists() {
            // Remove the whole cache directory: it holds the result cache
            // (`cache.bin`), any legacy `cache.json`, and the stub-definition
            // cache under `stubs/`. A partial delete leaves a half-stale cache.
            if let Err(e) = std::fs::remove_dir_all(&cache_dir) {
                eprintln!("mir: failed to clear cache: {}", e);
                process::exit(1);
            }
        }
        if !cli.quiet {
            eprintln!("mir: cache cleared ({})", cache_dir.display());
        }
    } else {
        eprintln!(
            "mir: --clear-cache requires --cache-dir (no project or platform cache dir found)"
        );
        process::exit(2);
    }
    process::exit(0);
}

fn load_config(cli: &Cli) -> (Config, PathBuf) {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    if let Some(path) = &cli.config {
        // Absolutize before taking `.parent()` — a bare relative filename like
        // `mir.xml` (no directory component) has `Path::parent()` return
        // `Some("")`, not `None`, so the `cwd` fallback below never triggered
        // and every relative `<directory>`/`<ignoreFiles>` entry silently
        // resolved against an empty base instead of `cwd`.
        let abs_path = if path.is_absolute() {
            path.clone()
        } else {
            cwd.join(path)
        };
        let config_base = abs_path
            .parent()
            .map_or_else(|| cwd.clone(), |p| p.to_path_buf());
        let config = match Config::from_file(path) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("mir: config error: {e}");
                process::exit(2);
            }
        };
        return (config, config_base);
    }

    if let Some(found) = Config::find(&cwd) {
        let config_base = found
            .parent()
            .map_or_else(|| cwd.clone(), |p| p.to_path_buf());
        let config = match Config::from_file(&found) {
            Ok(c) => {
                if !cli.quiet {
                    eprintln!("mir: using config {}", found.display());
                }
                c
            }
            Err(e) => {
                eprintln!("mir: config error in {}: {}", found.display(), e);
                process::exit(2);
            }
        };
        return (config, config_base);
    }

    (Config::default(), cwd)
}

/// Config outside the project root: locate composer.json from its `<projectFiles>` dirs.
fn composer_root_from_config(
    cli: &Cli,
    config: &Config,
    config_base: &std::path::Path,
) -> Option<PathBuf> {
    if !cli.paths.is_empty() {
        return None;
    }
    config
        .project_dirs
        .iter()
        .map(|d| config_base.join(d))
        .chain(std::iter::once(config_base.to_path_buf()))
        .find_map(|p| composer::find_composer_root_for_path(&p))
}

fn resolve_composer_root(cli: &Cli, cwd: &std::path::Path) -> Option<PathBuf> {
    if cli.paths.is_empty() {
        if cwd.join("composer.json").exists() {
            Some(cwd.to_path_buf())
        } else {
            None
        }
    } else {
        composer::find_composer_root_for_path(&common_ancestor(&cli.paths))
    }
}

/// Deepest directory containing every path (falls back to the first path).
fn common_ancestor(paths: &[PathBuf]) -> PathBuf {
    let resolved: Vec<PathBuf> = paths
        .iter()
        .map(|p| p.canonicalize().unwrap_or_else(|_| p.clone()))
        .collect();
    let mut common = resolved[0].clone();
    for p in &resolved[1..] {
        while !p.starts_with(&common) {
            if !common.pop() {
                return paths[0].clone();
            }
        }
    }
    common
}
