//! Test utilities for fixture-based testing.
//!
//! # Fixture formats
//!
//! **Single-file** (`===file===`, appears exactly once):
//! ```text
//! ===file===
//! <?php
//! $foo->bar();
//! //    ^^^ UndefinedMethod: Method Foo::bar() does not exist
//! ```
//!
//! **Multi-file** (`===file:name===`, one or more):
//! ```text
//! ===file:Base.php===
//! <?php
//! class Base { ... }
//! ===file:Child.php===
//! <?php
//! class Child extends Base { ... }
//! ```
//!
//! **With config** (optional `===config===` section, must appear before file sections;
//! the body is a real `mir.xml`):
//! ```text
//! ===config===
//! <mir>
//!   <stubs>
//!     <file name="stubs/helpers.php"/>
//!   </stubs>
//!   <issueHandlers>
//!     <MissingThrowsDocblock errorLevel="suppress"/>
//!   </issueHandlers>
//!   <phpVersion>8.1</phpVersion>
//! </mir>
//! ===file===
//! <?php
//! ...
//! ```
//!
//! `<stubs>` `<file>`/`<directory>` names refer to files/directories already declared
//! with `===file:path===` markers. They are wired into the session via
//! `AnalysisSession::with_user_stubs` and excluded from the analysis file list, so only the non-stub PHP
//! files are analysed.
//!
//! **With Composer/PSR-4**:
//! ```text
//! ===file:composer.json===
//! {"autoload":{"psr-4":{"App\\":"src/"}}}
//! ===file:src/Base.php===
//! <?php
//! namespace App;
//! class Base { ... }
//! ===file:Child.php===
//! <?php
//! class Child extends \App\Base { ... }
//! ```
//!
//! **With description** (optional `===description===` section, must appear before file sections):
//! ```text
//! ===description===
//! Verify that calling a method on a null variable is reported.
//! ===file===
//! <?php
//! ...
//! ```
//!
//! **Skipped / WIP fixture** (`===ignore===`, must appear before file sections):
//! ```text
//! ===ignore===
//! ===file===
//! <?php
//! ...
//! ```
//!
//! The presence of `===ignore===` causes the generated test to be marked
//! `#[ignore]` at compile time (via `build.rs`), so it shows up as `ignored`
//! rather than `ok` or `FAILED` in test output.
//!
//! **Editor query** (`===cursor===`, must appear before file sections):
//! ```text
//! ===cursor===
//! references include_declaration
//! ===file===
//! <?php
//! function greet(): void {}
//! gr<CURSOR>eet();
//! ===expect===
//! test.php@2:9-2:14
//! test.php@3:0-3:5
//! ```
//!
//! The files are analyzed as a project, then the query runs at the `<CURSOR>`
//! marker, which is removed from the source first and must appear exactly once
//! across all files. Queries exercise the resolution primitives editor
//! front-ends build on; presentation (hover text, docblock rendering) is theirs.
//!
//! - `symbol` — the `ResolvedSymbol` at the cursor from `FileAnalysis::symbol_at`
//!   as `kind: K` and `type: T`; must agree with `AnalysisSession::symbol_at`.
//! - `definition` — `name_at`, then the declaration's `LOCATION` from
//!   `definition_of_cached`.
//! - `references [include_declaration] [use_imports]` — `name_at`, then one
//!   `LOCATION` per `indexed_references_to` hit, sorted, searched across every
//!   non-stub PHP file.
//!
//! A `LOCATION` is `path@line:col-line_end:col_end`, with `path` relative to
//! the fixture root (stub declarations keep their `stubs/…` path). A failed
//! lookup renders as `error: NotFound` or `error: NoSourceLocation`.
//!
//! **Annotations**: a diagnostic fixture lists every expected issue as a
//! `// ^^^ Kind: message` comment line under its source line, starting at the
//! first caret's column and spanning the carets. `//<^^^` starts at column 0 and
//! `//< ^^^` at column 1 (one column per space after `<`). A `+N:C` token after
//! the carets (`// ^ +2:1 Kind`) ends the span at column `C` of the source line
//! `N` lines below (annotation lines don't count); `+0:C` is only for spans
//! carets can't draw (`C` ≤ start column). Annotation lines are blanked before
//! analysis, so line numbers count them.
//! ```text
//! ===file===
//! <?php
//! function f(Missing $x): void {}
//! //         ^^^^^^^ UndefinedClass: Class Missing does not exist
//! ```
//!
//! **Edits** (`===edit:name===`, after the file sections, multi-file only):
//! ```text
//! ===file:Lib.php===
//! <?php
//! function lib(): int { return 1; }
//! ===file:Use.php===
//! <?php
//! function run(): int { return lib(); }
//! ===expect===
//! <<none>>
//! ===edit:Lib.php===
//! <?php
//! function lib(): string { return ''; }
//! ===expect===
//! Use.php: InvalidReturnType@2:22-2:35: Return type 'string' is not compatible with declared 'int'
//! ```
//!
//! Replays an editor session: the files are ingested and warmed on a
//! snapshot and their diagnostics are asserted against the first
//! `===expect===`; then each edit replaces its file's text in place and the
//! diagnostics are asserted against the second, edited files first. Both
//! cover open-file and class-level issues.
//!
//! # Validation rules
//!
//! - `===file===` (bare, no name) must appear **at most once** per fixture.
//! - `===file===` and `===file:name===` cannot appear in the same fixture.
//! - A fixture with no file section at all fails immediately.
//! - `===config===` must appear **at most once** per fixture.
//! - The `===config===` body must be a `<mir>` document using only supported options:
//!   root attributes `memoizeMethodCallResults`, `taintPublicApi`, `taintCliInput` and `taintStored`, and the children `<phpVersion>` (also
//!   accepted as a root attribute), `<findUnusedCode>`, `<findUnusedVariables>`, `<fileExtensions>`, `<issueHandlers>`,
//!   `<stubs>`, `<projectFiles>` and `<frameworks>`. Anything else fails the test.
//! - `<phpVersion>` is parsed via [`std::str::FromStr`] on [`PhpVersion`] (same parser as the
//!   real CLI config); invalid values fail the test.
//! - `<issueHandlers>` entries (`<IssueKind errorLevel="suppress"/>`) drop that [`IssueKind`](mir_issues::IssueKind)
//!   from the analyzer's output. Every other kind is asserted strictly: a
//!   fixture must either expect each issue its example code produces or suppress
//!   the kind here. The dead-code group (`UnusedFunction`/`UnusedMethod`/
//!   `UnusedProperty`) is the one exception — it is suppressed by default
//!   (merged on top of any explicit handlers) so a fixture's bare top-level
//!   functions don't emit unsolicited noise. That default is held back when the
//!   fixture sets `<findUnusedCode>true</findUnusedCode>` or expects one of
//!   those kinds. Opt-in kinds ([`crate::batch::opt_in_issue_kinds`]) are suppressed the
//!   same way unless the fixture expects one or enables it with a level other than
//!   `suppress` (`<UnsafeUnserialize errorLevel="warning"/>`).
//! - `<fileExtensions><extension name="module"/>…` sets the extensions treated as PHP
//!   source (default `php`); every fixture file with one is analyzed.
//! - `<projectFiles><file name="a.module"/>` analyzes only that file plus what
//!   `require`/`include` following reaches under the configured extensions, instead of every
//!   matching file. Listing `<directory name="vendor"/>` lets that following enter `vendor`.
//! - `<stubs>` names accept a relative path (matching a `===file:===` name).
//! - `===description===` must appear **at most once** and before any file section.
//! - `===ignore===` must appear **at most once** and before any file section.
//! - `===cursor===` must appear **at most once** and before any file section,
//!   and only together with a `<CURSOR>` marker; `suppress` is rejected there.
//! - `===edit:name===` must follow every file section and name a declared,
//!   analyzed project file; it can't be combined with `===cursor===`.
//! - Diagnostic fixtures have no `===expect===`; their issues are annotations.
//!   `===cursor===` fixtures have it exactly once. Edit fixtures have it twice,
//!   between the file and edit sections and after the edits; each lists issues
//!   or holds `<<none>>` alone.
//!
//! # Expect format
//!
//! Edit fixtures use `KindName@line:col-line_end:col_end: message`, prefixed
//! with `FileName.php: `. `===cursor===` fixtures use the query output described above.
//!
//! Set `UPDATE_FIXTURES=1` to rewrite annotations or the expect section from the actual output.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::{batch::BatchOptions, session::AnalysisSession, PhpVersion, ReferenceIncludes};
use mir_issues::Issue;
use parking_lot::Mutex;

static COUNTER: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Fixture configuration
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FixtureConfig {
    php_version: Option<PhpVersion>,
    /// Issue kinds to drop from the analyzer's output, set from the
    /// `<issueHandlers>` entries (`errorLevel="suppress"`). The runner additionally merges in the
    /// dead-code group by default (see `run_fixture`) unless the fixture
    /// expects a dead-code diagnostic.
    suppressed_issue_kinds: Option<rustc_hash::FxHashSet<String>>,
    /// Paths (relative to temp dir) to pass as `analyzer.stub_files`.
    stub_files: Vec<String>,
    /// Paths (relative to temp dir) to pass as `analyzer.stub_dirs`.
    stub_dirs: Vec<String>,
    memoize_method_call_results: bool,
    taint_public_api: bool,
    taint_cli_input: bool,
    taint_stored: bool,
    /// `<frameworks><framework name="..."/>`: the frameworks whose rules apply, instead of
    /// detecting them.
    frameworks: Option<crate::frameworks::FrameworkSet>,
    /// `<forbiddenFunctions><function name="..."/>` entries.
    forbidden_functions: Vec<String>,
    /// Raw `<fileExtensions>` entries; normalized by `PhpFileExtensions::new`.
    file_extensions: Vec<String>,
    /// `<projectFiles><file>` entries (relative to temp dir). When set, the analyzed
    /// set is these files plus whatever `include_closure` reaches, instead of
    /// every file with a configured extension.
    include_seeds: Vec<String>,
    follow_vendor_targets: bool,
    /// `<findUnusedCode>true</findUnusedCode>`: dead-code kinds are reported.
    find_unused_code: bool,
    /// `<findUnusedVariables>`: `false` hides the unused-variable kinds unless
    /// `findUnusedCode` is set; absent leaves them reported.
    find_unused_variables: Option<bool>,
    /// Opt-in kinds an `<issueHandlers>` entry enables with a level other than `suppress`.
    enabled_opt_in_kinds: Vec<String>,
    /// Set when the `.phpt` file itself isn't valid UTF-8: it was decoded as
    /// Latin-1, and its files are written back to disk as Latin-1 bytes.
    latin1: bool,
}

// ---------------------------------------------------------------------------
// Public inline-analysis API
// ---------------------------------------------------------------------------

/// Run the full analyzer on an inline PHP string and return all unsuppressed issues.
pub fn check(src: &str) -> Vec<Issue> {
    ensure_worker_stack();
    run_analyzer(&[("test.php", src)], &FixtureConfig::default())
}

// ---------------------------------------------------------------------------
// Fixture data types
// ---------------------------------------------------------------------------

/// One expected issue from a `.phpt` fixture's `===expect===` section.
pub(crate) struct ExpectedIssue {
    pub file: Option<String>,
    pub kind_name: String,
    pub message: String,
    pub line: Option<u32>,
    pub col_start: Option<u16>,
    pub line_end: Option<u32>,
    pub col_end: Option<u16>,
}

/// Parsed representation of a `.phpt` fixture.
pub(crate) struct ParsedFixture {
    /// `(filename, content)` pairs — always at least one entry.
    pub files: Vec<(String, String)>,
    /// `files` with annotation lines blanked, so an annotation never alters what the analyzer sees.
    analyzed_files: Vec<(String, String)>,
    pub expected: Vec<ExpectedIssue>,
    pub is_multi: bool,
    /// Optional human-readable description from `===description===`.
    pub description: Option<String>,
    /// Set for `===cursor===` fixtures, whose `expected` issue list stays empty.
    cursor: Option<Cursor>,
    /// `(filename, new content)` from `===edit:name===`, applied in order.
    edits: Vec<(String, String)>,
    /// Edit fixtures' `===expect===` issues before the first edit.
    expected_before_edits: Vec<ExpectedIssue>,
    config: FixtureConfig,
}

/// Editor query a `===cursor===` fixture runs at its `<CURSOR>` marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CursorQuery {
    Symbol,
    Definition,
    References {
        include_declaration: bool,
        includes: ReferenceIncludes,
    },
}

struct Cursor {
    query: CursorQuery,
    /// Index into [`ParsedFixture::files`] of the file holding the marker.
    file: usize,
    /// Byte offset of the marker in that file, after the marker is removed.
    offset: u32,
    expected: Vec<String>,
}

// ---------------------------------------------------------------------------
// Fixture parsing
// ---------------------------------------------------------------------------

const BARE_FILE: &str = "===file===";
const FILE_PREFIX: &str = "===file:";
const EDIT_PREFIX: &str = "===edit:";
const CONFIG_MARKER: &str = "===config===";
const EXPECT_MARKER: &str = "===expect===";
const DESCRIPTION_MARKER: &str = "===description===";
const IGNORE_MARKER: &str = "===ignore===";
const CURSOR_MARKER: &str = "===cursor===";
const CURSOR: &str = "<CURSOR>";
/// Body of an edit fixture's `===expect===` section that expects no issues.
const NO_ISSUES: &str = "<<none>>";

/// Parse a `.phpt` fixture file.
pub(crate) fn parse_phpt(content: &str, path: &str) -> ParsedFixture {
    // --- Locate the final expect (edit and cursor fixtures require it; edit fixtures have one before their edits too) ---
    let expect_count = count_occurrences(content, EXPECT_MARKER);
    let edit_fixture = content.contains(EDIT_PREFIX);
    let cursor_fixture = content.contains(CURSOR_MARKER);
    let diagnostic_fixture = !edit_fixture && !cursor_fixture;
    if diagnostic_fixture {
        // UPDATE_FIXTURES reads a leftover section to keep dead-code kinds reported while annotating.
        assert!(
            expect_count == 0 || update_requested(),
            "fixture {path}: write expected issues as `// ^^^ Kind: message` annotations under their source line, not in {EXPECT_MARKER}; {UPDATE_HINT} converts it"
        );
    } else {
        let wanted = if edit_fixture { 2 } else { 1 };
        assert!(
            expect_count == wanted,
            "fixture {path}: {EXPECT_MARKER} must appear {} (found {expect_count})",
            if edit_fixture {
                "twice: before the first ===edit:name=== and after the edits"
            } else {
                "exactly once"
            }
        );
    }
    let (header_region, expect_content) = match content.rfind(EXPECT_MARKER) {
        Some(pos) => (&content[..pos], content[pos + EXPECT_MARKER.len()..].trim()),
        None => (content, ""),
    };

    // --- Validate header sections ---
    // They must appear before any file marker so their text is never silently
    // included in the PHP source of the first file.
    for marker in [
        CONFIG_MARKER,
        DESCRIPTION_MARKER,
        IGNORE_MARKER,
        CURSOR_MARKER,
    ] {
        let count = count_occurrences(header_region, marker);
        assert!(
            count <= 1,
            "fixture {path}: {marker} must appear at most once, found {count} times"
        );
        if let (Some(pos), Some(first_file_pos)) =
            (header_region.find(marker), header_region.find("===file"))
        {
            assert!(
                pos < first_file_pos,
                "fixture {path}: {marker} must appear before the first ===file=== / ===file:name=== marker"
            );
        }
    }

    // --- Count and validate file markers ---
    let bare_count = count_occurrences(header_region, BARE_FILE);
    // FILE_PREFIX ("===file:") won't match BARE_FILE ("===file===") since after
    // "file" one has ':' and the other '='.
    let named_count = count_occurrences(header_region, FILE_PREFIX);

    assert!(
        !(bare_count > 0 && named_count > 0),
        "fixture {path}: cannot mix ===file=== and ===file:name=== markers in the same fixture"
    );
    assert!(
        bare_count > 0 || named_count > 0,
        "fixture {path}: no ===file=== or ===file:name=== section found"
    );
    assert!(
        bare_count <= 1,
        "fixture {path}: ===file=== must appear at most once, found {bare_count} times"
    );

    let is_multi = named_count > 0;

    let edits = extract_named_sections(header_region, EDIT_PREFIX, path);
    if let Some(first_edit) = header_region.find(EDIT_PREFIX) {
        assert!(
            is_multi,
            "fixture {path}: {EDIT_PREFIX}name=== needs {FILE_PREFIX}name=== sections"
        );
        assert!(
            header_region.rfind(FILE_PREFIX).unwrap() < first_edit,
            "fixture {path}: {EDIT_PREFIX}name=== must follow every file section"
        );
        assert!(
            section_body(header_region, CURSOR_MARKER).is_none(),
            "fixture {path}: {EDIT_PREFIX}name=== can't be combined with {CURSOR_MARKER}"
        );
    }
    let expected_before_edits = match header_region.find(EXPECT_MARKER) {
        Some(pos) => {
            let first_edit = header_region.find(EDIT_PREFIX);
            assert!(
                first_edit.is_some_and(|edit| header_region.rfind(FILE_PREFIX).unwrap() < pos
                    && pos < edit),
                "fixture {path}: the first {EXPECT_MARKER} must sit between the file and edit sections"
            );
            let body = &header_region[pos + EXPECT_MARKER.len()..first_edit.unwrap()];
            parse_edit_expect_lines(body, is_multi, path)
        }
        None => Vec::new(),
    };

    // --- Extract file content(s) ---
    let mut files = if is_multi {
        extract_named_sections(header_region, FILE_PREFIX, path)
    } else {
        let bare_pos = header_region.find(BARE_FILE).unwrap();
        let src = header_region[bare_pos + BARE_FILE.len()..]
            .trim()
            .to_string();
        vec![("test.php".to_string(), src)]
    };

    let config = section_body(header_region, CONFIG_MARKER)
        .map(|text| parse_config_section(text, path))
        .unwrap_or_default();
    let description = section_body(header_region, DESCRIPTION_MARKER).map(str::to_string);

    let expect_lines = meaningful_lines(expect_content);

    for (name, _) in &edits {
        assert!(
            files.iter().any(|(file, _)| file == name),
            "fixture {path}: {EDIT_PREFIX}{name}=== names no {FILE_PREFIX}{name}=== section"
        );
    }

    let marker = take_cursor_marker(&mut files, path);
    let (expected, cursor) = match (section_body(header_region, CURSOR_MARKER), marker) {
        (Some(query), Some((file, offset))) => {
            assert!(
                config.suppressed_issue_kinds.is_none(),
                "fixture {path}: suppress has no effect in a ===cursor=== fixture"
            );
            let cursor = Cursor {
                query: parse_cursor_query(query, path),
                file,
                offset,
                expected: expect_lines.map(str::to_string).collect(),
            };
            (Vec::new(), Some(cursor))
        }
        (Some(_), None) => panic!("fixture {path}: ===cursor=== needs a {CURSOR} marker"),
        (None, Some(_)) => panic!("fixture {path}: {CURSOR} marker needs a ===cursor=== section"),
        (None, None) if edit_fixture => (
            parse_edit_expect_lines(expect_content, is_multi, path),
            None,
        ),
        (None, None) => {
            let mut expected = parse_expect_lines(expect_content, is_multi, path);
            expected.extend(parse_annotations(&files, is_multi, path));
            (expected, None)
        }
    };

    let analyzed_files = files
        .iter()
        .map(|(name, src)| (name.clone(), blank_annotation_lines(src)))
        .collect();
    ParsedFixture {
        files,
        analyzed_files,
        expected,
        is_multi,
        description,
        cursor,
        edits,
        expected_before_edits,
        config,
    }
}

/// Expected issues from `// ^^^ Kind: message` lines under a source line.
/// Carets give the 0-based start column and length on the nearest preceding
/// non-annotation line. `//<^^^` starts at column 0; a `+N:C` token after the
/// carets ends the span at column `C` of the source line `N` lines below
/// (annotation lines don't count).
fn parse_annotations(files: &[(String, String)], is_multi: bool, path: &str) -> Vec<ExpectedIssue> {
    files
        .iter()
        .flat_map(|(name, src)| file_annotations(name, src, is_multi, path))
        .map(|(_, expected)| expected)
        .collect()
}

/// `(0-based line index, expected issue)` for each annotation in one file.
fn file_annotations(
    name: &str,
    src: &str,
    is_multi: bool,
    path: &str,
) -> Vec<(usize, ExpectedIssue)> {
    let mut out = Vec::new();
    {
        let lines: Vec<&str> = src.lines().collect();
        let mut target: Option<u32> = None;
        for (idx, &text) in lines.iter().enumerate() {
            let Some((col, len, rest)) = split_annotation(text) else {
                target = Some(idx as u32 + 1);
                continue;
            };
            let line = target.unwrap_or_else(|| {
                panic!(
                    "fixture {path}: annotation on line {} has no source line above it",
                    idx + 1
                )
            });
            let (line_end, col_end, rest) = match parse_span_end(rest) {
                Some((lines_below, end_col, rest)) => {
                    assert!(
                        lines_below > 0 || end_col <= col,
                        "fixture {path}: annotation on line {} spans one line; use carets instead of `+0:C`",
                        idx + 1
                    );
                    (
                        nth_source_line_after(&lines, line, lines_below),
                        end_col,
                        rest,
                    )
                }
                None => (line, col + len, rest),
            };
            let (kind, message) = match rest.split_once(": ") {
                Some((kind, message)) => (kind, message.trim()),
                None => (rest, ""),
            };
            assert!(
                !kind.is_empty(),
                "fixture {path}: annotation on line {} needs a Kind after the carets",
                idx + 1
            );
            out.push((
                idx,
                ExpectedIssue {
                    file: is_multi.then(|| basename(name)),
                    kind_name: kind.to_string(),
                    message: message.to_string(),
                    line: Some(line),
                    col_start: Some(col),
                    line_end: Some(line_end),
                    col_end: Some(col_end),
                },
            ));
        }
    }
    out
}

fn basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

fn blank_annotation_lines(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.split_inclusive('\n') {
        if split_annotation(line).is_none() {
            out.push_str(line);
        } else if line.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// 1-based file line of the `n`th source (non-annotation) line after `line`.
fn nth_source_line_after(lines: &[&str], line: u32, n: u32) -> u32 {
    let mut remaining = n;
    let mut at = line;
    while remaining > 0 && (at as usize) < lines.len() {
        at += 1;
        if split_annotation(lines[at as usize - 1]).is_none() {
            remaining -= 1;
        }
    }
    at
}

/// `(lines below, end column, remaining text)` for a leading `+N:C` token.
fn parse_span_end(rest: &str) -> Option<(u32, u16, &str)> {
    let body = rest.strip_prefix('+')?;
    let (span, remaining) = body.split_once(' ').unwrap_or((body, ""));
    let (lines_below, end_col) = span.split_once(':')?;
    Some((
        lines_below.parse().ok()?,
        end_col.parse().ok()?,
        remaining.trim(),
    ))
}

/// `(caret column, caret count, text after the carets)` for an annotation line.
fn split_annotation(text: &str) -> Option<(u16, u16, &str)> {
    let after_slashes = text.trim_start().strip_prefix("//")?;
    let (carets_at, col) = match after_slashes.strip_prefix('<') {
        Some(rest) => {
            let carets_at = rest.trim_start_matches(' ');
            (carets_at, (rest.len() - carets_at.len()) as u16)
        }
        None => {
            let carets_at = after_slashes.trim_start();
            (
                carets_at,
                (text.chars().count() - carets_at.chars().count()) as u16,
            )
        }
    };
    if !carets_at.starts_with('^') {
        return None;
    }
    let len = carets_at.chars().take_while(|&c| c == '^').count();
    let rest = carets_at.trim_start_matches('^').trim();
    Some((col, len as u16, rest))
}

fn meaningful_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
}

fn parse_expect_lines(text: &str, is_multi: bool, path: &str) -> Vec<ExpectedIssue> {
    meaningful_lines(text)
        .map(|l| {
            if is_multi {
                parse_multi_expect_line(l, path)
            } else {
                parse_single_expect_line(l, path)
            }
        })
        .collect()
}

/// Trimmed text between `marker` and the next section marker.
fn section_body<'a>(region: &'a str, marker: &str) -> Option<&'a str> {
    let start = region.find(marker)? + marker.len();
    let end = region[start..]
        .find("\n===")
        .map_or(region.len(), |r| start + r);
    Some(region[start..end].trim())
}

/// Remove the `<CURSOR>` marker, returning its file index and byte offset.
fn take_cursor_marker(files: &mut [(String, String)], path: &str) -> Option<(usize, u32)> {
    let mut found = None;
    for (index, (_, src)) in files.iter_mut().enumerate() {
        let Some(offset) = src.find(CURSOR) else {
            continue;
        };
        assert!(
            found.is_none() && count_occurrences(src, CURSOR) == 1,
            "fixture {path}: {CURSOR} must appear exactly once across all files"
        );
        src.replace_range(offset..offset + CURSOR.len(), "");
        found = Some((index, offset as u32));
    }
    found
}

fn parse_cursor_query(text: &str, path: &str) -> CursorQuery {
    let mut words = text.split_whitespace();
    let query = words.next().unwrap_or_else(|| {
        panic!("fixture {path}: ===cursor=== needs a query — valid queries: symbol, definition, references")
    });
    let options: Vec<&str> = words.collect();
    match query {
        "symbol" | "definition" => {
            assert!(
                options.is_empty(),
                "fixture {path}: {query} takes no options, found {options:?}"
            );
            if query == "symbol" {
                CursorQuery::Symbol
            } else {
                CursorQuery::Definition
            }
        }
        "references" => {
            let mut include_declaration = false;
            let mut includes = ReferenceIncludes::Plain;
            for option in options {
                match option {
                    "include_declaration" => include_declaration = true,
                    "use_imports" => includes = ReferenceIncludes::PlainAndUseImports,
                    other => panic!(
                        "fixture {path}: unknown references option {other:?} — valid options: include_declaration, use_imports"
                    ),
                }
            }
            CursorQuery::References {
                include_declaration,
                includes,
            }
        }
        other => panic!(
            "fixture {path}: unknown ===cursor=== query {other:?} — valid queries: symbol, definition, references"
        ),
    }
}

/// Parse a `===config===` body as a `mir.xml`, honoring the subset of real options fixtures need.
fn parse_config_section(text: &str, path: &str) -> FixtureConfig {
    use quick_xml::events::{BytesStart, Event};
    use quick_xml::{Reader, XmlVersion};

    fn attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
        e.attributes()
            .flatten()
            .find(|a| a.key.as_ref() == name)
            .map(|a| a.value.as_ref().to_owned())
    }

    let mut config = FixtureConfig::default();
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);
    let mut stack: Vec<String> = Vec::new();
    let mut text_buf = String::new();
    let mut project_entries: Vec<(String, String)> = Vec::new();

    loop {
        let event = reader
            .read_event()
            .unwrap_or_else(|e| panic!("fixture {path}: invalid mir.xml config: {e}"));
        let (e, empty) = match &event {
            Event::Start(e) => (Some(e), false),
            Event::Empty(e) => (Some(e), true),
            _ => (None, false),
        };
        if let Some(e) = e {
            let name = e.name().as_ref().to_owned();
            let parent = stack.last().map(String::as_str);
            match (parent, name.as_str()) {
                (None, "mir") => {
                    for a in e.attributes().flatten() {
                        let key = a.key.as_ref().to_owned();
                        let value = a.value.as_ref().to_owned();
                        match key.as_str() {
                            "phpVersion" => config.php_version = Some(parse_php_version(&value, path)),
                            "memoizeMethodCallResults" => {
                                config.memoize_method_call_results = value == "true";
                            }
                            "taintPublicApi" => config.taint_public_api = value == "true",
                            "taintCliInput" => config.taint_cli_input = value == "true",
                            "taintStored" => config.taint_stored = value == "true",
                            k if k.starts_with("xmlns") => {}
                            other => panic!(
                                "fixture {path}: unsupported <mir> attribute {other:?} — supported: phpVersion, memoizeMethodCallResults, taintPublicApi, taintCliInput, taintStored"
                            ),
                        }
                    }
                }
                (None, other) => panic!("fixture {path}: root element must be <mir>, got <{other}>"),
                (Some("mir"), "frameworks") => {
                    config.frameworks.get_or_insert(crate::frameworks::FrameworkSet::EMPTY);
                }
                (Some("frameworks"), "framework") => {
                    let name = attr(e, "name").unwrap_or_default();
                    let framework = crate::frameworks::Framework::from_name(&name)
                        .unwrap_or_else(|| panic!("fixture {path}: unknown framework {name:?}"));
                    let set = config.frameworks.get_or_insert(crate::frameworks::FrameworkSet::EMPTY);
                    *set = set.with(framework);
                }
                (Some("mir"), "phpVersion" | "findUnusedCode" | "findUnusedVariables" | "fileExtensions" | "issueHandlers" | "stubs" | "projectFiles" | "forbiddenFunctions") => {}
                (Some("mir"), other) => panic!(
                    "fixture {path}: unsupported <{other}> — supported: phpVersion, findUnusedCode, findUnusedVariables, fileExtensions, issueHandlers, stubs, projectFiles, forbiddenFunctions, frameworks"
                ),
                (Some("issueHandlers"), kind)
                    if crate::batch::opt_in_issue_kinds().contains(&kind)
                        && attr(e, "errorLevel").as_deref() != Some("suppress") =>
                {
                    config.enabled_opt_in_kinds.push(kind.to_string());
                }
                (Some("issueHandlers"), kind) => {
                    let level = attr(e, "errorLevel").unwrap_or_default();
                    assert_eq!(
                        level, "suppress",
                        "fixture {path}: <{kind}> errorLevel must be \"suppress\" (other levels don't change which issues a fixture sees)"
                    );
                    config
                        .suppressed_issue_kinds
                        .get_or_insert_with(Default::default)
                        .insert(kind.to_string());
                }
                (Some("fileExtensions"), "extension") => {
                    config.file_extensions.extend(attr(e, "name"));
                }
                (Some("forbiddenFunctions"), "function") => {
                    config.forbidden_functions.extend(attr(e, "name"));
                }
                (Some("stubs"), "file") => config.stub_files.extend(attr(e, "name")),
                (Some("stubs"), "directory") => config.stub_dirs.extend(attr(e, "name")),
                (Some("projectFiles"), kind @ ("file" | "directory")) => {
                    project_entries.push((kind.to_string(), attr(e, "name").unwrap_or_default()));
                }
                (Some(parent), other) => panic!("fixture {path}: unsupported <{other}> inside <{parent}>"),
            }
            if !empty {
                text_buf.clear();
                stack.push(name);
            }
        }
        match event {
            Event::Text(t) => text_buf = t.xml_content(XmlVersion::Implicit1_0).to_string(),
            Event::End(_) => {
                match (stack.pop().as_deref(), stack.last().map(String::as_str)) {
                    (Some("phpVersion"), Some("mir")) => {
                        config.php_version = Some(parse_php_version(text_buf.trim(), path));
                    }
                    (Some("findUnusedCode"), Some("mir")) => {
                        config.find_unused_code = text_buf.trim() == "true";
                    }
                    (Some("findUnusedVariables"), Some("mir")) => {
                        config.find_unused_variables = Some(text_buf.trim() == "true");
                    }
                    _ => {}
                }
                text_buf.clear();
            }
            Event::Eof => break,
            _ => {}
        }
    }

    for (kind, name) in project_entries {
        match kind.as_str() {
            "file" => config.include_seeds.push(name),
            // A listed `vendor` directory opts into following includes into it.
            _ if name.trim_end_matches('/') == "vendor" => config.follow_vendor_targets = true,
            _ => panic!("fixture {path}: <projectFiles> <directory name={name:?}> is unsupported — only <file> entries and the vendor directory"),
        }
    }
    if config.find_unused_code {
        config
            .suppressed_issue_kinds
            .get_or_insert_with(Default::default);
    } else if config.find_unused_variables == Some(false) {
        config
            .suppressed_issue_kinds
            .get_or_insert_with(Default::default)
            .extend(
                crate::batch::unused_variable_issue_kinds()
                    .iter()
                    .map(|k| (*k).to_string()),
            );
    }
    config
}

fn parse_php_version(value: &str, path: &str) -> PhpVersion {
    value
        .trim()
        .parse::<PhpVersion>()
        .unwrap_or_else(|e| panic!("fixture {path}: invalid phpVersion: {e}"))
}

/// `(name, content)` of every `{prefix}name===` section; content runs to the
/// next file, edit, or expect section.
fn extract_named_sections(region: &str, prefix: &str, path: &str) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let mut search_from = 0;

    while let Some(marker_rel) = region[search_from..].find(prefix) {
        let marker_abs = search_from + marker_rel;
        let after_prefix = marker_abs + prefix.len();

        let close_rel = region[after_prefix..]
            .find("===")
            .unwrap_or_else(|| panic!("fixture {path}: unclosed {prefix} marker"));

        let file_name = region[after_prefix..after_prefix + close_rel].to_string();
        let content_start = after_prefix + close_rel + "===".len();

        let content_end = [FILE_PREFIX, EDIT_PREFIX, EXPECT_MARKER]
            .iter()
            .filter_map(|next| region[content_start..].find(next))
            .min()
            .map_or(region.len(), |r| content_start + r);

        let file_content = region[content_start..content_end].trim().to_string();
        files.push((file_name, file_content));
        search_from = content_end;
    }

    files
}

fn parse_single_expect_line(line: &str, path: &str) -> ExpectedIssue {
    let parts: Vec<&str> = line.splitn(2, ": ").collect();
    let (kind_part, message) = match parts.len() {
        2 => (parts[0], parts[1].trim().to_string()),
        1 => (parts[0], String::new()),
        _ => panic!("fixture {path}: invalid expect line {line:?}"),
    };

    let (kind_name, line_col) = if let Some(at_pos) = kind_part.find('@') {
        (
            kind_part[..at_pos].trim().to_string(),
            Some(&kind_part[at_pos + 1..]),
        )
    } else {
        (kind_part.trim().to_string(), None)
    };

    let (line_num, col_start, line_end, col_end) = if let Some(loc) = line_col {
        // Format: "line:col" or "line:col-line_end:col_end"
        let (start_part, end_part) = if let Some(dash) = loc.find('-') {
            (&loc[..dash], Some(&loc[dash + 1..]))
        } else {
            (loc, None)
        };
        let loc_parts: Vec<&str> = start_part.split(':').collect();
        if loc_parts.len() != 2 {
            panic!("fixture {path}: invalid location format in {line:?} — expected \"@line:col\"");
        }
        let l = loc_parts[0]
            .parse::<u32>()
            .unwrap_or_else(|_| panic!("fixture {path}: invalid line number in {line:?}"));
        let c = loc_parts[1]
            .parse::<u16>()
            .unwrap_or_else(|_| panic!("fixture {path}: invalid column number in {line:?}"));
        let (le, ce) = if let Some(end) = end_part {
            let end_parts: Vec<&str> = end.split(':').collect();
            if end_parts.len() != 2 {
                panic!("fixture {path}: invalid end-location format in {line:?} — expected \"line_end:col_end\"");
            }
            let le = end_parts[0]
                .parse::<u32>()
                .unwrap_or_else(|_| panic!("fixture {path}: invalid end line number in {line:?}"));
            let ce = end_parts[1].parse::<u16>().unwrap_or_else(|_| {
                panic!("fixture {path}: invalid end column number in {line:?}")
            });
            (Some(le), Some(ce))
        } else {
            (None, None)
        };
        (Some(l), Some(c), le, ce)
    } else {
        (None, None, None, None)
    };

    ExpectedIssue {
        file: None,
        kind_name,
        message,
        line: line_num,
        col_start,
        line_end,
        col_end,
    }
}

fn parse_multi_expect_line(line: &str, path: &str) -> ExpectedIssue {
    let parts: Vec<&str> = line.splitn(3, ": ").collect();
    assert!(
        parts.len() >= 2,
        "fixture {path}: invalid multi-file expect line {line:?} — expected \"FileName.php: KindName[@line:col][ : message]\""
    );

    let kind_part = parts[1];
    let message = if parts.len() >= 3 {
        parts[2].trim().to_string()
    } else {
        String::new()
    };

    let (kind_name, line_col) = if let Some(at_pos) = kind_part.find('@') {
        (
            kind_part[..at_pos].trim().to_string(),
            Some(&kind_part[at_pos + 1..]),
        )
    } else {
        (kind_part.trim().to_string(), None)
    };

    let (line_num, col_start, line_end, col_end) = if let Some(loc) = line_col {
        // Format: "line:col" or "line:col-line_end:col_end"
        let (start_part, end_part) = if let Some(dash) = loc.find('-') {
            (&loc[..dash], Some(&loc[dash + 1..]))
        } else {
            (loc, None)
        };
        let loc_parts: Vec<&str> = start_part.split(':').collect();
        if loc_parts.len() != 2 {
            panic!("fixture {path}: invalid location format in {line:?} — expected \"@line:col\"");
        }
        let l = loc_parts[0]
            .parse::<u32>()
            .unwrap_or_else(|_| panic!("fixture {path}: invalid line number in {line:?}"));
        let c = loc_parts[1]
            .parse::<u16>()
            .unwrap_or_else(|_| panic!("fixture {path}: invalid column number in {line:?}"));
        let (le, ce) = if let Some(end) = end_part {
            let end_parts: Vec<&str> = end.split(':').collect();
            if end_parts.len() != 2 {
                panic!("fixture {path}: invalid end-location format in {line:?} — expected \"line_end:col_end\"");
            }
            let le = end_parts[0]
                .parse::<u32>()
                .unwrap_or_else(|_| panic!("fixture {path}: invalid end line number in {line:?}"));
            let ce = end_parts[1].parse::<u16>().unwrap_or_else(|_| {
                panic!("fixture {path}: invalid end column number in {line:?}")
            });
            (Some(le), Some(ce))
        } else {
            (None, None)
        };
        (Some(l), Some(c), le, ce)
    } else {
        (None, None, None, None)
    };

    ExpectedIssue {
        file: Some(parts[0].trim().to_string()),
        kind_name,
        message,
        line: line_num,
        col_start,
        line_end,
        col_end,
    }
}

fn count_occurrences(haystack: &str, needle: &str) -> usize {
    let mut count = 0;
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        count += 1;
        start += pos + needle.len();
    }
    count
}

// ---------------------------------------------------------------------------
// Fixture runner
// ---------------------------------------------------------------------------

/// Run a `.phpt` fixture file and assert its output matches the `===expect===` section.
///
/// Set `UPDATE_FIXTURES=1` to rewrite the expect section with actual output.
pub fn run_fixture(path: &str) {
    ensure_worker_stack();
    let bytes =
        std::fs::read(path).unwrap_or_else(|e| panic!("failed to read fixture {path}: {e}"));
    let (content, latin1) = match String::from_utf8(bytes) {
        Ok(content) => (content, false),
        Err(e) => (e.as_bytes().iter().map(|&b| char::from(b)).collect(), true),
    };

    let mut fixture = parse_phpt(&content, path);
    fixture.config.latin1 = latin1;
    match fixture.cursor.take() {
        Some(cursor) => run_cursor_fixture(path, &content, &fixture, &cursor),
        None if !fixture.edits.is_empty() => run_edit_fixture(path, &content, fixture),
        None => run_diagnostic_fixture(path, &content, fixture),
    }
}

const UPDATE_HINT: &str =
    "UPDATE_FIXTURES=1 cargo test -p mir-analyzer --test fixtures <fixture name>";

fn update_requested() -> bool {
    std::env::var("UPDATE_FIXTURES").as_deref() == Ok("1")
}

fn run_diagnostic_fixture(path: &str, content: &str, mut fixture: ParsedFixture) {
    suppress_dead_code_by_default(&mut fixture);
    suppress_opt_in_by_default(&mut fixture);
    let actual = run_analyzer(&file_refs(&fixture), &fixture.config);

    if update_requested() {
        rewrite_annotations(path, content, &fixture, &actual);
        return;
    }

    assert_fixture(path, &fixture, &actual);
}

fn run_edit_fixture(path: &str, content: &str, mut fixture: ParsedFixture) {
    suppress_dead_code_by_default(&mut fixture);
    suppress_opt_in_by_default(&mut fixture);
    let suppressed = fixture
        .config
        .suppressed_issue_kinds
        .clone()
        .unwrap_or_default();
    let (before, after) =
        with_fixture_session(&file_refs(&fixture), &fixture.config, |session, ws| {
            let files: Vec<Arc<str>> = ws
                .analyzed
                .iter()
                .map(|p| Arc::from(p.to_string_lossy().as_ref()))
                .collect();
            let read = |file: &str| -> Arc<str> {
                crate::read_php_source(file)
                    .unwrap_or_else(|e| panic!("failed to read {file}: {e}"))
                    .into()
            };
            for file in &files {
                session.ingest_file(file.clone(), read(file));
            }
            session.prepare_for_query(None);
            let warmed = session
                .snapshot()
                .warm_files(&files, &crate::IndexCancel::new())
                .expect("uncancelled warm pass");
            assert!(warmed, "fixture {path}: warm pass stopped early");

            let diagnostics = |session: &mut AnalysisSession, order: &[&Arc<str>]| {
                order
                    .iter()
                    .flat_map(|file| {
                        let mut issues = session.analyze_file_diagnostics(file, &read(file)).issues;
                        issues.extend(session.class_issues(std::slice::from_ref(*file)));
                        issues
                    })
                    .filter(|i| !i.suppressed && !suppressed.contains(i.kind.display_name()))
                    .collect::<Vec<_>>()
            };
            let before = diagnostics(session, &files.iter().collect::<Vec<_>>());

            let mut edited: HashSet<Arc<str>> = HashSet::new();
            for (name, text) in &fixture.edits {
                let file = fixture_path(&ws.dir, name);
                assert!(
                    ws.analyzed.contains(&file),
                    "fixture {path}: {EDIT_PREFIX}{name}=== must edit an analyzed project file"
                );
                std::fs::write(&file, text)
                    .unwrap_or_else(|e| panic!("failed to write {name}: {e}"));
                let file: Arc<str> = Arc::from(file.to_string_lossy().as_ref());
                session.ingest_file(file.clone(), Arc::from(text.as_str()));
                edited.insert(file);
            }

            let (mut order, rest): (Vec<_>, Vec<_>) =
                files.iter().partition(|file| edited.contains(*file));
            order.extend(rest);
            (before, diagnostics(session, &order))
        });

    if update_requested() {
        rewrite_edit_expect_sections(
            path,
            content,
            &fmt_expect_lines(&before, fixture.is_multi),
            &fmt_expect_lines(&after, fixture.is_multi),
        );
        return;
    }

    let mut failures = issue_failures(&fixture.expected_before_edits, &before, fixture.is_multi)
        .into_iter()
        .map(|f| format!("{f}  (before edits)"))
        .collect::<Vec<_>>();
    failures.extend(
        issue_failures(&fixture.expected, &after, fixture.is_multi)
            .into_iter()
            .map(|f| format!("{f}  (after edits)")),
    );
    if !failures.is_empty() {
        panic!(
            "fixture {path} FAILED:{}\n{}\n\nTo fix, run: {UPDATE_HINT}\n\nActual issues before edits:\n{}\n\nActual issues after edits:\n{}",
            fmt_description(&fixture),
            failures.join("\n"),
            fmt_issues(&before, fixture.is_multi),
            fmt_issues(&after, fixture.is_multi)
        );
    }
}

/// Opt-in kinds stay hidden, as in the CLI, unless the fixture enables or expects them.
fn suppress_opt_in_by_default(fixture: &mut ParsedFixture) {
    for kind in crate::batch::opt_in_issue_kinds() {
        let wanted = fixture
            .config
            .enabled_opt_in_kinds
            .iter()
            .any(|k| k == kind)
            || fixture
                .expected
                .iter()
                .chain(&fixture.expected_before_edits)
                .any(|e| e.kind_name == *kind);
        if !wanted {
            fixture
                .config
                .suppressed_issue_kinds
                .get_or_insert_with(Default::default)
                .insert((*kind).to_string());
        }
    }
}

fn suppress_dead_code_by_default(fixture: &mut ParsedFixture) {
    // The dead-code group (UnusedMethod/Property/Function) is suppressed by default so
    // fixtures don't need boilerplate handlers for an uncalled global function. It is
    // merged on top of any explicit `<issueHandlers>` and held back when the fixture
    // expects a dead-code diagnostic or sets `<findUnusedCode>true</findUnusedCode>`.
    // Every other diagnostic is asserted strictly.
    let dead = crate::batch::dead_code_issue_kinds();
    let expects_dead_code = fixture
        .expected
        .iter()
        .chain(&fixture.expected_before_edits)
        .any(|e| dead.contains(&e.kind_name.as_str()));
    let opts_into_dead_code = fixture.config.find_unused_code;
    if !expects_dead_code && !opts_into_dead_code {
        let set = fixture
            .config
            .suppressed_issue_kinds
            .get_or_insert_with(Default::default);
        for kind in dead {
            set.insert((*kind).to_string());
        }
    }
}

fn run_cursor_fixture(path: &str, content: &str, fixture: &ParsedFixture, cursor: &Cursor) {
    let actual = with_fixture_session(&file_refs(fixture), &fixture.config, |session, ws| {
        let file = fixture_path(&ws.dir, &fixture.files[cursor.file].0);
        // An editor analyzes the file it has open even when PSR-4 discovery
        // would otherwise leave it unloaded.
        let mut analyzed = ws.analyzed.clone();
        if !analyzed.contains(&file) {
            analyzed.push(file.clone());
        }
        session.analyze_paths(&analyzed, &BatchOptions::new().without_symbols());
        run_cursor_query(session, ws, &file.to_string_lossy(), cursor)
    });

    if update_requested() {
        rewrite_expect_section(path, content, &actual);
        return;
    }

    if actual != cursor.expected {
        let desc = fixture
            .description
            .as_deref()
            .map(|d| format!("\n\nDescription: {d}"))
            .unwrap_or_default();
        panic!(
            "fixture {path} FAILED:{desc}\n\nExpected:\n{}\n\nActual:\n{}\n\nTo update: {UPDATE_HINT}",
            fmt_lines(&cursor.expected),
            fmt_lines(&actual),
        );
    }
}

fn run_cursor_query(
    session: &mut AnalysisSession,
    ws: &FixtureWorkspace,
    file: &str,
    cursor: &Cursor,
) -> Vec<String> {
    let not_found = || vec![format!("error: {:?}", crate::SymbolLookupError::NotFound)];
    match cursor.query {
        CursorQuery::Symbol => {
            let whole_file = whole_file_symbol_at(session, file, cursor.offset);
            let targeted = session.symbol_at(file, cursor.offset);
            let (whole_file, targeted) = (
                whole_file.as_ref().map(fmt_symbol),
                targeted.as_ref().map(fmt_symbol),
            );
            assert_eq!(
                whole_file, targeted,
                "FileAnalysis::symbol_at and AnalysisSession::symbol_at disagree"
            );
            whole_file.unwrap_or_else(not_found)
        }
        CursorQuery::Definition => match session.name_at(file, cursor.offset) {
            Some(name) => match session.definition_of_cached(&name) {
                Ok(def) => vec![ws.fmt_location(&def)],
                Err(e) => vec![format!("error: {e:?}")],
            },
            None => not_found(),
        },
        CursorQuery::References {
            include_declaration,
            includes,
        } => {
            let Some(name) = session.name_at(file, cursor.offset) else {
                return not_found();
            };
            let files: Vec<Arc<str>> = ws
                .project_files
                .iter()
                .map(|p| Arc::from(p.to_string_lossy().as_ref()))
                .collect();
            let mut refs = session
                .indexed_references_to(&name, &files, include_declaration, includes, &|| false)
                .expect("uncancelled references query");
            refs.sort_by_key(|(file, range)| (file.clone(), range.start, range.end));
            refs.iter()
                .map(|(file, range)| ws.fmt_range(file, range))
                .collect()
        }
    }
}

/// `symbol_at` on a whole-file analysis with retained symbols, the path an
/// editor takes when it keeps the file's `FileAnalysis` around.
fn whole_file_symbol_at(
    session: &mut AnalysisSession,
    file: &str,
    offset: u32,
) -> Option<crate::ResolvedSymbol> {
    use crate::db::MirDatabase;
    let (text, parsed) = {
        let view = session.db_view();
        let db = view.db();
        let sf = db.lookup_source_file(file)?;
        let prepared = crate::db::prepare_analysis_file(db, sf);
        (prepared.text.clone(), prepared.parsed.0.clone())
    };
    crate::FileAnalyzer::new(session)
        .analyze(Arc::from(file), &text, &parsed.program, &parsed.source_map)
        .symbol_at(offset)
        .cloned()
}

fn fmt_symbol(symbol: &crate::ResolvedSymbol) -> Vec<String> {
    vec![
        format!("kind: {}", fmt_reference_kind(&symbol.kind)),
        format!("type: {}", symbol.resolved_type),
    ]
}

fn fmt_reference_kind(kind: &crate::ReferenceKind) -> String {
    use crate::ReferenceKind as K;
    match kind {
        K::Variable(name) => format!("variable ${}", name),
        K::MethodCall { class, method } => format!("method call {class}::{method}"),
        K::StaticCall { class, method } => format!("static call {class}::{method}"),
        K::PropertyAccess { class, property } => format!("property {class}::${property}"),
        K::FunctionCall(name) => format!("function call {name}"),
        K::ClassReference(name) => format!("class {name}"),
        K::ConstantAccess { class, constant } => format!("class constant {class}::{constant}"),
        K::GlobalConstant(name) => format!("global constant {name}"),
        K::UseImport(inner) => format!("use import of {}", fmt_reference_kind(inner)),
        K::Receiver => "receiver".to_string(),
    }
}

fn file_refs(fixture: &ParsedFixture) -> Vec<(&str, &str)> {
    fixture
        .analyzed_files
        .iter()
        .map(|(n, s)| (n.as_str(), s.as_str()))
        .collect()
}

// ---------------------------------------------------------------------------
// Core analyzer runner
// ---------------------------------------------------------------------------

/// Shared on-disk stub-slice cache dir, reused across fixtures, binaries, and
/// runs. Keyed by (path, content_hash, php_version, mir_version) where
/// mir_version covers the stub-collection sources, so it self-invalidates and
/// stale entries are never read.
fn fixture_stub_cache_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("mir-fixture-stub-cache")
}

/// Pool of pre-warmed base sessions reused across "plain" fixtures (no user
/// stubs, no PSR-4/composer). A checked-out session has the stdlib stub index
/// already materialized — the dominant per-fixture cost. The caller analyzes
/// its fixture files, then invalidates them to restore the stubs-only state
/// before returning the session, so each reuse is independent. Keyed by PHP
/// version; entries with different versions never mix. Opt out with
/// `MIR_TEST_NO_SESSION_POOL=1` (the fresh-session path then runs per fixture).
static SESSION_POOL: Mutex<Vec<(PhpVersion, AnalysisSession)>> = Mutex::new(Vec::new());

/// Gives rayon's global pool the CLI's worker stack: tests share it, and a worker blocked in one
/// test's analysis runs other tests' jobs on top of its own stack.
fn ensure_worker_stack() {
    static POOL: std::sync::Once = std::sync::Once::new();
    POOL.call_once(|| {
        let _ = rayon::ThreadPoolBuilder::new()
            .stack_size(crate::recursion::STACK_SIZE)
            .build_global();
    });
}

fn session_pool_enabled() -> bool {
    std::env::var_os("MIR_TEST_NO_SESSION_POOL").is_none()
        && std::env::var_os("MIR_TEST_NO_STUB_CACHE").is_none()
}

fn checkout_base_session(version: PhpVersion) -> AnalysisSession {
    {
        let mut pool = SESSION_POOL.lock();
        if let Some(pos) = pool.iter().position(|(v, _)| *v == version) {
            return pool.swap_remove(pos).1;
        }
    }
    AnalysisSession::new(version).with_cache_dir(&fixture_stub_cache_dir())
}

fn return_base_session(version: PhpVersion, session: AnalysisSession) {
    SESSION_POOL.lock().push((version, session));
}

/// Pool behind [`fresh_session`]. Unlike [`SESSION_POOL`], these sessions
/// carry only the definition-slice cache: the body-analysis issue cache is
/// keyed by path, and tests reuse fixed paths like `a.php` with different
/// neighbours, so a cached issue list could leak between them.
static TEST_SESSION_POOL: Mutex<Vec<AnalysisSession>> = Mutex::new(Vec::new());

/// A warm stubs-only session for a test: every embedded stub ingested and the
/// workspace symbol index built, with default configuration and no files.
///
/// Building the stdlib stub index costs ~0.3s per session in debug builds —
/// the dominant cost of most session tests. Under `cargo test` a pooled
/// session already has it; under nextest (one process per test) the pool is
/// empty and the shared on-disk definition cache halves the build.
///
/// A new session is warmed up front so tests see the same state whether or
/// not one was pooled. Tests that observe cold-session behaviour — lazy stub
/// loading, `set_file_text` before the index exists, cumulative work counters,
/// cache attachment, `with_*` builders — must use [`AnalysisSession::new`].
pub fn fresh_session(version: PhpVersion) -> TestSession {
    ensure_worker_stack();
    let pooled = session_pool_enabled()
        .then(|| {
            let mut pool = TEST_SESSION_POOL.lock();
            let pos = pool.iter().position(|s| s.php_version == version)?;
            Some(pool.swap_remove(pos))
        })
        .flatten();
    let session = pooled.unwrap_or_else(|| {
        let mut session = AnalysisSession::new(version);
        if std::env::var_os("MIR_TEST_NO_STUB_CACHE").is_none() {
            session.db.attach_cache_dir(&fixture_stub_cache_dir());
        }
        session.ensure_all_stubs();
        session.rebuild_workspace_symbol_index();
        session
    });
    TestSession {
        session: Some(session),
    }
}

/// A session from [`fresh_session`]; returns to the pool when dropped.
pub struct TestSession {
    session: Option<AnalysisSession>,
}

impl std::ops::Deref for TestSession {
    type Target = AnalysisSession;

    fn deref(&self) -> &AnalysisSession {
        self.session.as_ref().expect("session present until drop")
    }
}

impl std::ops::DerefMut for TestSession {
    fn deref_mut(&mut self) -> &mut AnalysisSession {
        self.session.as_mut().expect("session present until drop")
    }
}

impl Drop for TestSession {
    fn drop(&mut self) {
        let Some(mut session) = self.session.take() else {
            return;
        };
        // A failed test may have left the session mid-edit; never recycle it.
        if std::thread::panicking() || !session_pool_enabled() {
            return;
        }
        if reset_to_stubs(&mut session) {
            TEST_SESSION_POOL.lock().push(session);
        }
    }
}

/// Invalidate every non-stub file, restoring the stubs-only state a pooled
/// session is handed out in. `false` when anything else survives, in which
/// case the session must not be reused.
fn reset_to_stubs(session: &mut AnalysisSession) -> bool {
    for path in session.db.salsa.source_file_paths() {
        if !crate::stubs::is_stub_path(&path) {
            session.invalidate_file(&path);
        }
    }
    session.tracked_file_count() == session.loaded_stub_count()
}

/// A fixture's files written to a temp directory.
struct FixtureWorkspace {
    dir: PathBuf,
    /// PHP files outside the configured stubs.
    project_files: Vec<PathBuf>,
    /// Project files to pass to `analyze_paths`; PSR-4-mapped ones are left
    /// for lazy discovery.
    analyzed: Vec<PathBuf>,
}

/// `name` under `dir` with the platform separator, as a directory walk would name it.
fn fixture_path(dir: &Path, name: &str) -> PathBuf {
    if Path::new(name).is_absolute() {
        return PathBuf::from(name);
    }
    let mut path = dir.to_path_buf();
    path.extend(name.split('/').filter(|s| !s.is_empty()));
    path
}

impl FixtureWorkspace {
    /// `file` relative to the fixture root; paths outside it (stubs) as-is.
    fn display_path(&self, file: &str) -> String {
        let dir = self.dir.to_string_lossy();
        file.strip_prefix(dir.as_ref())
            .map_or(file, |rel| rel.trim_start_matches(['/', '\\']))
            .replace('\\', "/")
    }

    fn fmt_location(&self, loc: &mir_types::Location) -> String {
        format!(
            "{}@{}:{}-{}:{}",
            self.display_path(&loc.file),
            loc.line,
            loc.col_start,
            loc.line_end,
            loc.col_end
        )
    }

    fn fmt_range(&self, file: &str, range: &crate::Range) -> String {
        format!(
            "{}@{}:{}-{}:{}",
            self.display_path(file),
            range.start.line,
            range.start.column,
            range.end.line,
            range.end.column
        )
    }
}

/// Write `files` to a fresh temp directory, then call `run` with a session
/// configured for them (PHP version, user stubs, PSR-4 map).
fn with_fixture_session<R>(
    files: &[(&str, &str)],
    config: &FixtureConfig,
    run: impl FnOnce(&mut AnalysisSession, &FixtureWorkspace) -> R,
) -> R {
    // The pid disambiguates concurrent nextest processes: COUNTER is
    // process-local and resets to 0 in each, so without it they'd all share
    // `mir_fixture_0/` and clobber each other's `test.php`.
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_dir = std::env::temp_dir().join(format!("mir_fixture_{}_{id}", std::process::id()));
    std::fs::create_dir_all(&tmp_dir)
        .unwrap_or_else(|e| panic!("failed to create temp dir {}: {e}", tmp_dir.display()));

    let paths: Vec<PathBuf> = files
        .iter()
        .map(|(name, src)| {
            let path = fixture_path(&tmp_dir, name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .unwrap_or_else(|e| panic!("failed to create dir for {name}: {e}"));
            }
            let bytes = if config.latin1 {
                encode_latin1(src)
            } else {
                src.as_bytes().to_vec()
            };
            std::fs::write(&path, bytes).unwrap_or_else(|e| panic!("failed to write {name}: {e}"));
            path
        })
        .collect();

    // Resolve the requested PHP version (defaulting to LATEST), user stubs, and
    // PSR-4/composer mapping, plus the set of files to analyze. Session
    // construction is deferred until after we know whether this fixture can
    // reuse a pooled base session.
    let version = config.php_version.unwrap_or(PhpVersion::LATEST);

    let stub_files: Vec<PathBuf> = config
        .stub_files
        .iter()
        .map(|f| fixture_path(&tmp_dir, f))
        .collect();
    let stub_dirs: Vec<PathBuf> = config
        .stub_dirs
        .iter()
        .map(|d| fixture_path(&tmp_dir, d))
        .collect();
    let stub_file_set: HashSet<PathBuf> = stub_files.iter().cloned().collect();
    let extensions = crate::PhpFileExtensions::new(&config.file_extensions);
    let project_files: Vec<PathBuf> = files_with_extensions(&paths, &extensions)
        .into_iter()
        .filter(|p| !stub_file_set.contains(p) && !stub_dirs.iter().any(|d| p.starts_with(d)))
        .collect();

    let has_composer = files.iter().any(|(name, _)| *name == "composer.json");
    let psr4 = has_composer
        .then(|| {
            crate::composer::Psr4Map::from_composer_with_extensions(&tmp_dir, extensions.clone())
                .ok()
        })
        .flatten()
        .map(Arc::new);
    let analyzed: Vec<PathBuf> = match &psr4 {
        Some(map) => {
            let psr4_files: HashSet<PathBuf> = map.project_files().into_iter().collect();
            project_files
                .iter()
                .filter(|p| !psr4_files.contains(*p))
                .cloned()
                .collect()
        }
        None => project_files.clone(),
    };
    let analyzed = if config.include_seeds.is_empty() {
        analyzed
    } else {
        let seeds = config
            .include_seeds
            .iter()
            .map(|f| fixture_path(&tmp_dir, f))
            .collect();
        let vendor = if config.follow_vendor_targets {
            crate::VendorTargets::Follow
        } else {
            crate::VendorTargets::Skip
        };
        crate::include_closure(seeds, vendor, &extensions)
    };

    let ws = FixtureWorkspace {
        dir: tmp_dir,
        project_files,
        analyzed,
    };

    // The ~96% of fixtures with no user stubs and no PSR-4/composer need nothing
    // in their session beyond the stdlib stubs, which are identical across all
    // such fixtures. Reuse a pooled base session (stub index already
    // materialized) and reset it afterwards by invalidating the fixture's files,
    // amortizing the one-time stub-index build. Fixtures with custom stubs or a
    // composer map get a fresh, isolated session.
    let reusable = stub_files.is_empty()
        && stub_dirs.is_empty()
        && !has_composer
        && !config.memoize_method_call_results
        && !config.taint_public_api
        && !config.taint_cli_input
        && !config.taint_stored
        && config.frameworks.is_none()
        && config.forbidden_functions.is_empty()
        && session_pool_enabled();

    let result = if reusable {
        let mut session = checkout_base_session(version);
        let result = run(&mut session, &ws);
        for p in &ws.analyzed {
            session.invalidate_file(&p.to_string_lossy());
        }
        return_base_session(version, session);
        result
    } else {
        let mut session = AnalysisSession::new(version)
            .with_memoize_method_call_results(config.memoize_method_call_results)
            .with_public_api_taint(config.taint_public_api)
            .with_cli_input_taint(config.taint_cli_input)
            .with_stored_taint(config.taint_stored);
        if let Some(frameworks) = config.frameworks {
            session = session.with_frameworks(frameworks);
        }
        session = session.with_forbidden_functions(config.forbidden_functions.clone());
        if std::env::var_os("MIR_TEST_NO_STUB_CACHE").is_none() {
            session = session.with_cache_dir(&fixture_stub_cache_dir());
        }
        if !stub_files.is_empty() || !stub_dirs.is_empty() {
            session = session.with_user_stubs(stub_files, stub_dirs);
        }
        if let Some(map) = psr4 {
            session = session.with_psr4(map);
        }
        run(&mut session, &ws)
    };
    std::fs::remove_dir_all(&ws.dir).ok();
    result
}

fn encode_latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(c).expect("Latin-1 fixture text holds only U+0000..=U+00FF"))
        .collect()
}

/// Rewrite a fixture, keeping a non-UTF-8 (Latin-1) fixture in its encoding.
fn write_fixture(path: &str, out: &str) {
    let latin1 = std::fs::read(path).is_ok_and(|b| std::str::from_utf8(&b).is_err());
    let bytes = if latin1 {
        encode_latin1(out)
    } else {
        out.as_bytes().to_vec()
    };
    std::fs::write(path, bytes).unwrap_or_else(|e| panic!("failed to write fixture {path}: {e}"));
}

fn run_analyzer(files: &[(&str, &str)], config: &FixtureConfig) -> Vec<Issue> {
    let mut opts = BatchOptions::new().without_symbols();
    if let Some(explicit) = &config.suppressed_issue_kinds {
        opts.suppressed_issue_kinds = explicit.clone();
    }
    let dead_code_enabled = crate::batch::dead_code_issue_kinds()
        .iter()
        .any(|k| !opts.suppressed_issue_kinds.contains(*k));

    with_fixture_session(files, config, |session, ws| {
        let tmp_dir_str = ws.dir.to_string_lossy();
        session
            .analyze_paths(&ws.analyzed, &opts)
            .issues
            .into_iter()
            .filter(|i| !i.suppressed)
            // When dead-code analysis runs, the analyzer walks the entire
            // codebase including stubs. Filter to issues from the temp directory
            // only so stub-side false positives don't pollute fixture output.
            .filter(|i| {
                !dead_code_enabled || i.location.file.as_ref().starts_with(tmp_dir_str.as_ref())
            })
            .collect()
    })
}

fn files_with_extensions(paths: &[PathBuf], extensions: &crate::PhpFileExtensions) -> Vec<PathBuf> {
    paths
        .iter()
        .filter(|p| extensions.is_php_source(p))
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------
// Fixture assertion
// ---------------------------------------------------------------------------

fn assert_fixture(path: &str, fixture: &ParsedFixture, actual: &[Issue]) {
    let failures = issue_failures(&fixture.expected, actual, fixture.is_multi);
    if !failures.is_empty() {
        panic!(
            "fixture {path} FAILED:{}\n{}\n\nTo fix, run: {UPDATE_HINT}\n\nAll actual issues:\n{}",
            fmt_description(fixture),
            failures.join("\n"),
            fmt_issues(actual, fixture.is_multi)
        );
    }
}

fn fmt_description(fixture: &ParsedFixture) -> String {
    fixture
        .description
        .as_deref()
        .map(|d| format!("\n\nDescription: {d}"))
        .unwrap_or_default()
}

/// `MISSING`/`UNEXPECTED` lines for `actual` against `expected`.
fn issue_failures(expected: &[ExpectedIssue], actual: &[Issue], is_multi: bool) -> Vec<String> {
    let mut failures: Vec<String> = Vec::new();

    for exp in expected {
        if exp.line.is_none() || exp.col_start.is_none() {
            failures.push(format!(
                "  MISSING LOCATION  {}: expected issue must include @line:col (e.g., {}@1:1: {})",
                exp.kind_name, exp.kind_name, exp.message
            ));
        }
        if !actual.iter().any(|a| issue_matches(a, exp)) {
            failures.push(format!("  MISSING  {}", fmt_expected(exp, is_multi)));
        }
    }

    for (i, act) in actual.iter().enumerate() {
        if !expected.iter().any(|e| issue_matches(act, e)) {
            failures.push(format!("  UNEXPECTED {}", fmt_actual(act, is_multi)));
        }
        // Expected issues are matched as a set, so a repeat would pass unseen.
        if actual[..i].iter().any(|earlier| same_issue(earlier, act)) {
            failures.push(format!("  DUPLICATE {}", fmt_actual(act, is_multi)));
        }
    }
    failures
}

fn same_issue(a: &Issue, b: &Issue) -> bool {
    a.location == b.location
        && a.kind.name() == b.kind.name()
        && a.kind.message() == b.kind.message()
}

fn issue_matches(actual: &Issue, expected: &ExpectedIssue) -> bool {
    if actual.kind.name() != expected.kind_name {
        return false;
    }
    if actual.kind.message() != expected.message.as_str() {
        return false;
    }
    if let Some(expected_file) = &expected.file {
        let actual_basename = Path::new(actual.location.file.as_ref())
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        if actual_basename.as_ref() != expected_file.as_str() {
            return false;
        }
    }
    if let Some(line) = expected.line {
        if actual.location.line != line {
            return false;
        }
    }
    if let Some(col) = expected.col_start {
        if actual.location.col_start != col {
            return false;
        }
    }
    if let Some(line_end) = expected.line_end {
        if actual.location.line_end != line_end {
            return false;
        }
    }
    if let Some(col_end) = expected.col_end {
        if actual.location.col_end != col_end {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// UPDATE_FIXTURES rewrite
// ---------------------------------------------------------------------------

/// Sorted `===expect===` lines for `actual`.
fn fmt_expect_lines(actual: &[Issue], is_multi: bool) -> Vec<String> {
    let mut sorted: Vec<&Issue> = actual.iter().collect();
    if is_multi {
        sorted.sort_by_key(|i| {
            let basename = Path::new(i.location.file.as_ref())
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            (
                basename,
                i.location.line,
                i.location.col_start,
                i.kind.name(),
            )
        });
    } else {
        sorted.sort_by_key(|i| (i.location.line, i.location.col_start, i.kind.name()));
    }
    sorted
        .into_iter()
        .map(|i| fmt_actual(i, is_multi))
        .collect()
}

/// Annotate `actual` under its source lines, drop stale annotations and any `===expect===` section.
fn rewrite_annotations(path: &str, content: &str, fixture: &ParsedFixture, actual: &[Issue]) {
    let end = content.find(EXPECT_MARKER).unwrap_or(content.len());
    let mut out = format!("{}\n", content[..end].trim_end());
    let mut sections: Vec<(usize, &str, String)> = Vec::new();
    for (name, src) in &fixture.files {
        let marker = if fixture.is_multi {
            format!("{FILE_PREFIX}{name}===")
        } else {
            BARE_FILE.to_string()
        };
        let after_marker = out.find(&marker).unwrap() + marker.len();
        let start = after_marker + out[after_marker..].find(src.as_str()).unwrap();
        let issues: Vec<&Issue> = actual
            .iter()
            .filter(|i| issue_file(path, fixture, i) == name.as_str())
            .collect();
        sections.push((
            start,
            src,
            annotate_source(path, name, src, fixture.is_multi, &issues),
        ));
    }
    sections.sort_by_key(|(start, ..)| std::cmp::Reverse(*start));
    for (start, old, new) in sections {
        out.replace_range(start..start + old.len(), &new);
    }
    write_fixture(path, &out);
}

/// Name of the fixture file `issue` is reported in.
fn issue_file<'a>(path: &str, fixture: &'a ParsedFixture, issue: &Issue) -> &'a str {
    let reported = basename(issue.location.file.as_ref());
    let mut matching = fixture
        .files
        .iter()
        .filter(|(name, _)| !fixture.is_multi || basename(name) == reported);
    match (matching.next(), matching.next()) {
        (Some((name, _)), None) => name,
        _ => panic!("fixture {path}: can't tell which file {reported} names; give fixture files distinct basenames"),
    }
}

/// `src` with stale annotations removed and one added under its line for each unannotated issue.
fn annotate_source(path: &str, name: &str, src: &str, is_multi: bool, issues: &[&Issue]) -> String {
    let existing = file_annotations(name, src, is_multi, path);
    let stale: HashSet<usize> = existing
        .iter()
        .filter(|(_, e)| !issues.iter().any(|a| issue_matches(a, e)))
        .map(|(idx, _)| *idx)
        .collect();
    let mut missing: Vec<&Issue> = issues
        .iter()
        .copied()
        .filter(|a| !existing.iter().any(|(_, e)| issue_matches(a, e)))
        .collect();
    missing.sort_by_key(|i| (i.location.line, i.location.col_start, i.kind.name()));

    let lines: Vec<&str> = src.lines().collect();
    for issue in &missing {
        let line = issue.location.line as usize;
        assert!(
            (1..=lines.len()).contains(&line) && split_annotation(lines[line - 1]).is_none(),
            "fixture {path}: {} is on no source line of {name}",
            fmt_actual(issue, is_multi)
        );
    }
    let mut out = String::with_capacity(src.len());
    for (idx, text) in lines.iter().enumerate() {
        if !stale.contains(&idx) {
            out.push_str(text);
            out.push('\n');
        }
        let block_ends = lines
            .get(idx + 1)
            .is_none_or(|next| split_annotation(next).is_none());
        if !block_ends {
            continue;
        }
        let target = lines[..=idx]
            .iter()
            .rposition(|l| split_annotation(l).is_none())
            .map(|i| i + 1);
        for issue in missing
            .iter()
            .filter(|i| Some(i.location.line as usize) == target)
        {
            out.push_str(&fmt_annotation(&lines, issue));
            out.push('\n');
        }
    }
    out.trim_end_matches('\n').to_string()
}

fn fmt_annotation(lines: &[&str], issue: &Issue) -> String {
    let loc = &issue.location;
    let mut out = match loc.col_start {
        0 => "//<".to_string(),
        1 => "//< ".to_string(),
        col => format!("//{}", " ".repeat(col as usize - 2)),
    };
    if loc.line_end == loc.line && loc.col_end > loc.col_start {
        out.push_str(&"^".repeat((loc.col_end - loc.col_start) as usize));
    } else {
        let span_end = (loc.line_end as usize).clamp(loc.line as usize, lines.len());
        let lines_below = lines[loc.line as usize..span_end]
            .iter()
            .filter(|l| split_annotation(l).is_none())
            .count();
        out.push_str(&format!("^ +{lines_below}:{}", loc.col_end));
    }
    out.push(' ');
    out.push_str(issue.kind.name());
    let message = issue.kind.message();
    if !message.is_empty() {
        out.push_str(": ");
        out.push_str(&message);
    }
    out
}

/// Rewrite only the `===expect===` section, preserving everything before it.
fn rewrite_expect_section(path: &str, content: &str, lines: &[String]) {
    let exp_pos = content.find(EXPECT_MARKER).unwrap_or(content.len());

    let mut out = content[..exp_pos].to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(EXPECT_MARKER);
    out.push('\n');
    for line in lines {
        out.push_str(line);
        out.push('\n');
    }

    write_fixture(path, &out);
}

/// Edit-fixture expect lines, where an empty section must read `<<none>>`.
fn parse_edit_expect_lines(text: &str, is_multi: bool, path: &str) -> Vec<ExpectedIssue> {
    let lines: Vec<&str> = meaningful_lines(text).collect();
    match lines.as_slice() {
        [] => {
            panic!("fixture {path}: an edit fixture's empty {EXPECT_MARKER} must read {NO_ISSUES}")
        }
        [NO_ISSUES] => Vec::new(),
        _ => {
            assert!(
                !lines.contains(&NO_ISSUES),
                "fixture {path}: {NO_ISSUES} can't be combined with expected issues"
            );
            parse_expect_lines(text, is_multi, path)
        }
    }
}

/// Rewrite both `===expect===` sections of an edit fixture, keeping the edits.
fn rewrite_edit_expect_sections(path: &str, content: &str, before: &[String], after: &[String]) {
    let first = content.find(EXPECT_MARKER).unwrap();
    let edits = content.find(EDIT_PREFIX).unwrap();
    let last = content.rfind(EXPECT_MARKER).unwrap();

    let mut out = content[..first].to_string();
    for (lines, following) in [(before, &content[edits..last]), (after, "")] {
        out.push_str(EXPECT_MARKER);
        out.push('\n');
        let lines = if lines.is_empty() {
            &[NO_ISSUES.to_string()][..]
        } else {
            lines
        };
        for line in lines {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str(following);
    }

    write_fixture(path, &out);
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

fn fmt_expected(exp: &ExpectedIssue, is_multi: bool) -> String {
    let kind_with_loc = if let (Some(line), Some(col)) = (exp.line, exp.col_start) {
        if let (Some(le), Some(ce)) = (exp.line_end, exp.col_end) {
            format!("{}@{}:{}-{}:{}", exp.kind_name, line, col, le, ce)
        } else {
            format!("{}@{}:{}", exp.kind_name, line, col)
        }
    } else {
        exp.kind_name.clone()
    };

    if is_multi {
        if let Some(f) = &exp.file {
            return format!("{}: {}: {}", f, kind_with_loc, exp.message);
        }
    }
    format!("{}: {}", kind_with_loc, exp.message)
}

fn fmt_actual(act: &Issue, is_multi: bool) -> String {
    if is_multi {
        let basename = Path::new(act.location.file.as_ref())
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        return format!(
            "{}: {}@{}:{}-{}:{}: {}",
            basename,
            act.kind.name(),
            act.location.line,
            act.location.col_start,
            act.location.line_end,
            act.location.col_end,
            act.kind.message()
        );
    }
    format!(
        "{}@{}:{}-{}:{}: {}",
        act.kind.name(),
        act.location.line,
        act.location.col_start,
        act.location.line_end,
        act.location.col_end,
        act.kind.message()
    )
}

fn fmt_issues(issues: &[Issue], is_multi: bool) -> String {
    if issues.is_empty() {
        return "  (none)".to_string();
    }
    issues
        .iter()
        .map(|i| format!("  {}", fmt_actual(i, is_multi)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn fmt_lines(lines: &[String]) -> String {
    if lines.is_empty() {
        return "  (none)".to_string();
    }
    lines
        .iter()
        .map(|l| format!("  {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// Fixture parser validation tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod test_session_pool {
    use std::sync::Arc;

    use super::{fresh_session, reset_to_stubs};
    use crate::{AnalysisSession, PhpVersion};

    const DECL: &str = "<?php\nclass Foo { function h() { return 1; } }\n";
    const USE: &str = "<?php\nfunction test(): string { return (new Foo)->h(); }\n";

    fn issue_names(session: &mut AnalysisSession, file: &str, src: &str) -> Vec<String> {
        let mut names: Vec<String> = session
            .analyze_file_diagnostics(file, src)
            .issues
            .iter()
            .map(|i| i.kind.name().to_string())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn reset_forgets_every_file_and_its_declarations() {
        let mut session = fresh_session(PhpVersion::LATEST);
        session.ingest_file(Arc::from("decl.php"), Arc::from(DECL));
        session.set_file_text(Arc::from("use.php"), Arc::from(USE));
        assert!(session.contains_class("Foo"));

        assert!(
            reset_to_stubs(&mut session),
            "only stubs may survive a reset"
        );
        assert!(!session.contains_class("Foo"));
        assert!(session.contains_function("strlen"), "stubs stay loaded");
        assert!(
            issue_names(&mut session, "use.php", USE).contains(&"UndefinedClass".to_string()),
            "a reset session must not resolve the previous test's classes"
        );
    }

    #[test]
    fn reset_session_reports_what_a_cold_session_reports() {
        let mut warm = fresh_session(PhpVersion::LATEST);
        warm.ingest_file(Arc::from("decl.php"), Arc::from("<?php\nclass Foo {}\n"));
        warm.analyze_file_diagnostics("use.php", USE);
        assert!(reset_to_stubs(&mut warm));

        let mut cold = AnalysisSession::new(PhpVersion::LATEST);
        for session in [&mut *warm, &mut cold] {
            session.ingest_file(Arc::from("decl.php"), Arc::from(DECL));
        }
        let expected = issue_names(&mut cold, "use.php", USE);
        assert!(
            expected.contains(&"InvalidReturnType".to_string()),
            "{expected:?}"
        );
        assert_eq!(issue_names(&mut warm, "use.php", USE), expected);
    }

    #[test]
    fn new_sessions_start_as_warm_as_pooled_ones() {
        let session = fresh_session(PhpVersion::LATEST);
        assert!(session.workspace_symbol_index_ready());
        assert_eq!(session.tracked_file_count(), session.loaded_stub_count());
    }

    /// Once the index exists, `set_file_text` only queues the file; the query
    /// prelude must settle it before snapshots see it.
    #[test]
    fn set_file_text_on_a_warm_session_is_visible_after_the_query_prelude() {
        let mut session = fresh_session(PhpVersion::LATEST);
        session.set_file_text(Arc::from("decl.php"), Arc::from(DECL));
        session.prepare_for_query(None);
        assert!(session.contains_class("Foo"));
        let found = session.snapshot().find_method_in_chain("Foo", "h");
        assert!(matches!(found, Ok(Some(_))), "{found:?}");
    }

    #[test]
    fn pooled_sessions_keep_their_php_version() {
        let old = PhpVersion::new(7, 4);
        drop(fresh_session(old));
        drop(fresh_session(PhpVersion::LATEST));
        let mut session = fresh_session(old);
        session.ingest_file(Arc::from("v.php"), Arc::from("<?php\n"));
        assert!(
            !session.contains_function("str_contains"),
            "a PHP 7.4 session must not see 8.0 functions"
        );
    }
}

#[cfg(test)]
mod parser_validation {
    use super::{parse_phpt, CursorQuery, ParsedFixture, ReferenceIncludes};

    fn p(content: &str) -> ParsedFixture {
        parse_phpt(content, "<test>")
    }

    #[test]
    fn annotation_becomes_expected_issue() {
        let f = p("===file===\n<?php\n\nfoo();\n//^^^ K: msg here\n// ^^ Other\n");
        assert_eq!(f.expected.len(), 2);
        let a = &f.expected[0];
        assert_eq!(
            (a.line, a.col_start, a.line_end, a.col_end),
            (Some(3), Some(2), Some(3), Some(5))
        );
        assert_eq!(
            (a.kind_name.as_str(), a.message.as_str()),
            ("K", "msg here")
        );
        let b = &f.expected[1];
        assert_eq!(
            (b.line, b.col_start, b.col_end),
            (Some(3), Some(3), Some(5))
        );
        assert_eq!((b.kind_name.as_str(), b.message.as_str()), ("Other", ""));
    }

    #[test]
    fn annotation_at_column_zero_and_multiline_end() {
        let f = p("===file===\n<?php\nfoo();\n//<^^^ K\nfoo(\n// ^ +1:2 M: multi\n);\n");
        let a = &f.expected[0];
        assert_eq!(
            (a.line, a.col_start, a.line_end, a.col_end),
            (Some(2), Some(0), Some(2), Some(3))
        );
        let b = &f.expected[1];
        assert_eq!(
            (b.line, b.col_start, b.line_end, b.col_end),
            (Some(4), Some(3), Some(6), Some(2))
        );
        assert_eq!((b.kind_name.as_str(), b.message.as_str()), ("M", "multi"));
    }

    #[test]
    fn repeated_actual_issue_is_a_duplicate() {
        let f = p(
            "===file===\n<?php\nfoo();\n//<^^^ UndefinedFunction: Function foo() is not defined\n",
        );
        let issue = mir_issues::Issue::new(
            mir_issues::IssueKind::UndefinedFunction {
                name: "foo".to_string(),
            },
            mir_issues::Location {
                file: std::sync::Arc::from("a.php"),
                line: 2,
                line_end: 2,
                col_start: 0,
                col_end: 3,
            },
        );
        let failures = super::issue_failures(&f.expected, &[issue.clone(), issue], false);
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert!(failures[0].starts_with("  DUPLICATE "), "{failures:?}");
    }

    #[test]
    fn annotation_in_multi_file_names_its_file() {
        let f = p("===file:A.php===\n<?php\nfoo();\n// ^^^ K\n===file:B.php===\n<?php\n");
        assert_eq!(f.expected[0].file.as_deref(), Some("A.php"));
    }

    #[test]
    #[should_panic(expected = "has no source line above it")]
    fn annotation_without_source_line() {
        p("===file===\n// ^^^ K\n");
    }

    #[test]
    #[should_panic(expected = "===file=== must appear at most once")]
    fn duplicate_bare_file_marker() {
        p("===file===\n<?php\n===file===\n<?php\n");
    }

    #[test]
    #[should_panic(expected = "cannot mix ===file=== and ===file:name===")]
    fn mixed_bare_and_named_markers() {
        p("===file===\n<?php\n===file:Other.php===\n<?php\n");
    }

    #[test]
    #[should_panic(expected = "===config=== must appear at most once")]
    fn duplicate_config_section() {
        p("===config===\n<mir/>\n===config===\n<mir/>\n===file===\n<?php\n");
    }

    #[test]
    #[should_panic(expected = "unsupported <foo>")]
    fn unknown_config_key() {
        p("===config===\n<mir><foo/></mir>\n===file===\n<?php\n");
    }

    #[test]
    #[should_panic(expected = "invalid phpVersion")]
    fn invalid_php_version() {
        p("===config===\n<mir><phpVersion>banana</phpVersion></mir>\n===file===\n<?php\n");
    }

    #[test]
    #[should_panic(expected = "===config=== must appear before the first ===file===")]
    fn config_after_file_marker() {
        p("===file===\n<?php\n===config===\n<mir/>\n");
    }

    #[test]
    fn valid_config_is_accepted() {
        p("===config===\n<mir><phpVersion>8.1</phpVersion><issueHandlers><Foo errorLevel=\"suppress\"/></issueHandlers></mir>\n===file===\n<?php\n");
    }

    #[test]
    #[should_panic(expected = "===description=== must appear at most once")]
    fn duplicate_description_section() {
        p("===description===\nfoo\n===description===\nbar\n===file===\n<?php\n");
    }

    #[test]
    #[should_panic(expected = "===description=== must appear before the first ===file===")]
    fn description_after_file_marker() {
        p("===file===\n<?php\n===description===\nfoo\n");
    }

    #[test]
    fn valid_description_is_accepted() {
        let f = p("===description===\nChecks null method call.\n===file===\n<?php\n");
        assert_eq!(f.description.as_deref(), Some("Checks null method call."));
    }

    #[test]
    #[should_panic(expected = "===ignore=== must appear at most once")]
    fn duplicate_ignore_marker() {
        p("===ignore===\n===ignore===\n===file===\n<?php\n");
    }

    #[test]
    #[should_panic(expected = "===ignore=== must appear before the first ===file===")]
    fn ignore_after_file_marker() {
        p("===file===\n<?php\n===ignore===\n");
    }

    #[test]
    fn valid_ignore_is_accepted() {
        let f = p("===ignore===\n===file===\n<?php\n");
        assert!(f.description.is_none());
    }

    #[test]
    fn cursor_marker_is_removed_and_located() {
        let f = p("===cursor===\nreferences include_declaration use_imports\n\
                   ===file:a.php===\n<?php\n===file:b.php===\n<?php f<CURSOR>oo();\n\
                   ===expect===\nb.php@1:6-1:9\n");
        let cursor = f.cursor.expect("cursor fixture");
        assert_eq!(
            cursor.query,
            CursorQuery::References {
                include_declaration: true,
                includes: ReferenceIncludes::PlainAndUseImports,
            }
        );
        assert_eq!((cursor.file, cursor.offset), (1, 7));
        assert_eq!(f.files[1].1, "<?php foo();");
        assert_eq!(cursor.expected, ["b.php@1:6-1:9"]);
        assert!(f.expected.is_empty());
    }

    #[test]
    fn config_before_cursor_section_is_accepted() {
        let f = p(
            "===config===\n<mir><phpVersion>8.1</phpVersion></mir>\n===cursor===\nsymbol\n\
                   ===file===\n<?php f<CURSOR>();\n===expect===\n",
        );
        assert_eq!(f.cursor.map(|c| c.query), Some(CursorQuery::Symbol));
    }

    #[test]
    #[should_panic(expected = "===cursor=== needs a <CURSOR> marker")]
    fn cursor_section_without_marker() {
        p("===cursor===\nsymbol\n===file===\n<?php\n===expect===\n");
    }

    #[test]
    #[should_panic(expected = "<CURSOR> marker needs a ===cursor=== section")]
    fn marker_without_cursor_section() {
        p("===file===\n<?php f<CURSOR>();\n");
    }

    #[test]
    #[should_panic(expected = "<CURSOR> must appear exactly once across all files")]
    fn marker_in_two_files() {
        p("===cursor===\nsymbol\n===file:a.php===\n<?php <CURSOR>\n\
           ===file:b.php===\n<?php <CURSOR>\n===expect===\n");
    }

    #[test]
    #[should_panic(expected = "unknown ===cursor=== query")]
    fn unknown_cursor_query() {
        p("===cursor===\ncompletion\n===file===\n<?php <CURSOR>\n===expect===\n");
    }

    #[test]
    #[should_panic(expected = "unknown references option")]
    fn unknown_references_option() {
        p("===cursor===\nreferences all\n===file===\n<?php <CURSOR>\n===expect===\n");
    }

    #[test]
    #[should_panic(expected = "symbol takes no options")]
    fn symbol_with_options() {
        p("===cursor===\nsymbol include_declaration\n===file===\n<?php <CURSOR>\n===expect===\n");
    }

    #[test]
    #[should_panic(expected = "suppress has no effect in a ===cursor=== fixture")]
    fn suppress_in_cursor_fixture() {
        p("===config===\n<mir><issueHandlers><Foo errorLevel=\"suppress\"/></issueHandlers></mir>\n===cursor===\nsymbol\n\
           ===file===\n<?php <CURSOR>\n===expect===\n");
    }

    #[test]
    #[should_panic(expected = "===cursor=== must appear before the first ===file===")]
    fn cursor_after_file_marker() {
        p("===file===\n<?php <CURSOR>\n===cursor===\nsymbol\n===expect===\n");
    }

    #[test]
    fn edits_are_split_from_files_and_expects_in_order() {
        let f = p(
            "===file:a.php===\n<?php a();\n===file:b.php===\n<?php b();\n\
             ===expect===\na.php: UndefinedFunction@1:6-1:9: Function a() is not defined\n\
             ===edit:b.php===\n<?php b2();\n===edit:a.php===\n<?php a2();\n\
             ===edit:b.php===\n<?php b3();\n===expect===\n<<none>>\n",
        );
        assert_eq!(f.files[0].1, "<?php a();");
        assert_eq!(f.files[1].1, "<?php b();");
        let edits: Vec<_> = f
            .edits
            .iter()
            .map(|(n, t)| (n.as_str(), t.as_str()))
            .collect();
        assert_eq!(
            edits,
            [
                ("b.php", "<?php b2();"),
                ("a.php", "<?php a2();"),
                ("b.php", "<?php b3();")
            ]
        );
        let before: Vec<_> = f
            .expected_before_edits
            .iter()
            .map(|e| (e.file.as_deref(), e.kind_name.as_str()))
            .collect();
        assert_eq!(before, [(Some("a.php"), "UndefinedFunction")]);
        assert!(f.expected.is_empty());
    }

    #[test]
    #[should_panic(expected = "an edit fixture's empty ===expect=== must read <<none>>")]
    fn empty_expect_before_edits() {
        p("===file:a.php===\n<?php\n===expect===\n===edit:a.php===\n<?php\n===expect===\n<<none>>\n");
    }

    #[test]
    #[should_panic(expected = "an edit fixture's empty ===expect=== must read <<none>>")]
    fn empty_expect_after_edits() {
        p("===file:a.php===\n<?php\n===expect===\n<<none>>\n===edit:a.php===\n<?php\n===expect===\n");
    }

    #[test]
    #[should_panic(expected = "<<none>> can't be combined with expected issues")]
    fn no_issues_placeholder_with_issues() {
        p("===file:a.php===\n<?php a();\n===expect===\n<<none>>\n\
           a.php: UndefinedFunction@1:6-1:9: Function a() is not defined\n\
           ===edit:a.php===\n<?php\n===expect===\n<<none>>\n");
    }

    #[test]
    fn no_issues_placeholder_expects_nothing() {
        let f = p("===file:a.php===\n<?php\n===expect===\n<<none>>\n\
                   ===edit:a.php===\n<?php\n===expect===\n<<none>>\n");
        assert!(f.expected_before_edits.is_empty() && f.expected.is_empty());
    }

    #[test]
    #[should_panic(expected = "===expect=== must appear twice")]
    fn edit_without_expect_before_edits() {
        p("===file:a.php===\n<?php\n===edit:a.php===\n<?php\n===expect===\n<<none>>\n");
    }

    #[test]
    #[should_panic(expected = "not in ===expect===")]
    fn diagnostic_fixture_rejects_expect() {
        p("===file===\n<?php\n===expect===\n");
    }

    #[test]
    fn annotation_at_column_one_and_zero_width() {
        let f = p("===file===\n<?php\n foo();\n//< ^^^ K\n//   ^ +0:5 Z\n");
        let spans: Vec<_> = f
            .expected
            .iter()
            .map(|e| (e.line, e.col_start, e.line_end, e.col_end))
            .collect();
        assert_eq!(
            spans,
            [
                (Some(2), Some(1), Some(2), Some(4)),
                (Some(2), Some(5), Some(2), Some(5))
            ]
        );
    }

    #[test]
    #[should_panic(expected = "===expect=== must appear exactly once")]
    fn cursor_fixture_requires_expect() {
        p("===cursor===\nsymbol\n===file===\n<?php\n<CURSOR>");
    }

    #[test]
    #[should_panic(expected = "the first ===expect=== must sit between the file and edit sections")]
    fn expect_between_edits() {
        p(
            "===file:a.php===\n<?php\n===edit:a.php===\n<?php\n===expect===\n<<none>>\n\
           ===edit:a.php===\n<?php\n===expect===\n<<none>>\n",
        );
    }

    #[test]
    #[should_panic(expected = "the first ===expect=== must sit between the file and edit sections")]
    fn expect_before_file_section() {
        p(
            "===file:a.php===\n<?php\n===expect===\n<<none>>\n===file:b.php===\n<?php\n\
           ===edit:a.php===\n<?php\n===expect===\n<<none>>\n",
        );
    }

    #[test]
    #[should_panic(expected = "===edit:name=== must follow every file section")]
    fn edit_before_file_section() {
        p(
            "===file:a.php===\n<?php\n===expect===\n<<none>>\n===edit:a.php===\n<?php\n\
           ===file:b.php===\n<?php\n===expect===\n<<none>>\n",
        );
    }

    #[test]
    #[should_panic(expected = "===edit:name=== needs ===file:name=== sections")]
    fn edit_with_bare_file() {
        p("===file===\n<?php\n===expect===\n<<none>>\n===edit:test.php===\n<?php\n===expect===\n<<none>>\n");
    }

    #[test]
    #[should_panic(expected = "===edit:c.php=== names no ===file:c.php=== section")]
    fn edit_of_undeclared_file() {
        p("===file:a.php===\n<?php\n===expect===\n<<none>>\n===edit:c.php===\n<?php\n===expect===\n<<none>>\n");
    }

    #[test]
    #[should_panic(expected = "===edit:name=== can't be combined with ===cursor===")]
    fn edit_in_cursor_fixture() {
        p(
            "===cursor===\nsymbol\n===file:a.php===\n<?php <CURSOR>\n===expect===\n<<none>>\n\
           ===edit:a.php===\n<?php\n===expect===\n<<none>>\n",
        );
    }
}
