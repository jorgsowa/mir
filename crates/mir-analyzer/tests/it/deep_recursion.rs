//! Analysis of deeply nested input must not overflow a small thread stack.
//!
//! Each case runs on a 512 KiB stack, far below what the recursion needs unguarded.

use std::sync::Arc;

use mir_analyzer::{test_utils::fresh_session, FileAnalyzer, PhpVersion};

const SMALL_STACK: usize = 512 * 1024;

fn analyze_on_small_stack(files: Vec<(&'static str, String)>) -> Vec<String> {
    std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(move || {
            let mut session = fresh_session(PhpVersion::LATEST);
            for (path, src) in &files {
                session.ingest_file(Arc::from(*path), Arc::from(src.as_str()));
            }
            let (path, src) = files.last().unwrap();
            let parsed =
                mir_analyzer::recursion::parse_versioned(src, PhpVersion::LATEST.parser_version());
            FileAnalyzer::new(&mut session)
                .analyze_diagnostics_only(
                    Arc::from(*path),
                    src,
                    &parsed.program,
                    &parsed.source_map,
                )
                .issues
                .iter()
                .map(|i| i.kind.name().to_string())
                .collect()
        })
        .unwrap()
        .join()
        .expect("analysis overflowed or panicked")
}

#[test]
fn long_fluent_method_chain() {
    let src = format!(
        "<?php\nclass B {{ public function a(): static {{ return $this; }} }}\n\
         function f(B $b): void {{ $b{}; }}\n",
        "->a()".repeat(5000)
    );
    let issues = analyze_on_small_stack(vec![("<test>", src)]);
    assert!(issues.is_empty(), "{issues:?}");
}

#[test]
fn long_fluent_method_chain_on_tainted_root() {
    let src = format!(
        "<?php\nfinal class B {{ public function __construct(private string $s) {{}}\n\
         public function a(): static {{ return $this; }}\n\
         public function out(): void {{ echo $this->s; }} }}\n\
         function f(): void {{ $b = (new B((string) $_GET['q'])){}; $b->out(); }}\n",
        "->a()".repeat(1000)
    );
    let issues = analyze_on_small_stack(vec![("<test>", src)]);
    let taint: Vec<_> = issues.iter().filter(|k| k.starts_with("Tainted")).collect();
    assert_eq!(taint, ["TaintedHtml"]);
}

#[test]
fn long_left_associative_binary_expression() {
    let src = format!(
        "<?php\nfunction f(int $x): int {{ return $x{}; }}\n",
        " + $x".repeat(5000)
    );
    let issues = analyze_on_small_stack(vec![("<test>", src)]);
    assert!(issues.is_empty(), "{issues:?}");
}

#[test]
fn deeply_nested_statements() {
    let depth = 400;
    let src = format!(
        "<?php\nfunction f(): void {{ {}echo 1;{} }}\n",
        "if (rand(0, 1)) { ".repeat(depth),
        " }".repeat(depth)
    );
    let issues = analyze_on_small_stack(vec![("<test>", src)]);
    assert!(issues.is_empty(), "{issues:?}");
}

#[test]
fn deeply_nested_statements_keep_taint() {
    let depth = 400;
    let src = format!(
        "<?php\nfunction f(): void {{ $v = (string) $_GET['q']; {}echo $v;{} }}\n",
        "if (rand(0, 1)) { ".repeat(depth),
        " }".repeat(depth)
    );
    let issues = analyze_on_small_stack(vec![("<test>", src)]);
    let taint: Vec<_> = issues.iter().filter(|k| k.starts_with("Tainted")).collect();
    assert_eq!(taint, ["TaintedHtml"]);
}

#[test]
fn nested_cross_file_return_type_inference() {
    let depth = 150;
    let mut files: Vec<(&'static str, String)> = Vec::new();
    for i in 0..depth {
        let next = if i + 1 < depth {
            format!("return (new C{}())->m();", i + 1)
        } else {
            "return 1;".to_string()
        };
        let path: &'static str = Box::leak(format!("<c{i}>").into_boxed_str());
        files.push((
            path,
            format!("<?php\nclass C{i} {{ public function m() {{ {next} }} }}\n"),
        ));
    }
    files.push((
        "<main>",
        "<?php\nfunction f(): int { return (new C0())->m(); }\n".to_string(),
    ));
    let issues = analyze_on_small_stack(files);
    assert!(issues.is_empty(), "{issues:?}");
}

#[test]
fn nested_expression_at_parser_limit() {
    let depth = 500;
    let src = format!(
        "<?php\nfunction f(int $x): int {{ return {}$x{}; }}\n",
        "(".repeat(depth),
        ")".repeat(depth)
    );
    let issues = analyze_on_small_stack(vec![("<test>", src)]);
    assert!(issues.is_empty(), "{issues:?}");
}

#[test]
fn nested_expression_beyond_parser_limit_on_worker_stack() {
    let depth = 2000;
    let src = format!(
        "<?php\nfunction f(int $x): int {{ return {}$x{}; }}\n",
        "(".repeat(depth),
        ")".repeat(depth)
    );
    std::thread::Builder::new()
        .stack_size(mir_analyzer::recursion::STACK_SIZE)
        .spawn(move || {
            let mut session = fresh_session(PhpVersion::LATEST);
            session.ingest_file(Arc::from("<test>"), Arc::from(src.as_str()));
        })
        .unwrap()
        .join()
        .expect("analysis overflowed or panicked");
}
