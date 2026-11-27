//! Taint issues carry the path the data took from its source to the sink.

use mir_analyzer::test_utils::check;
use mir_issues::IssueKind;

fn traces(src: &str) -> Vec<Vec<(String, u32)>> {
    check(src)
        .into_iter()
        .filter(|issue| matches!(issue.kind, IssueKind::TaintedHtml | IssueKind::TaintedShell))
        .map(|issue| {
            issue
                .taint_trace
                .unwrap_or_default()
                .iter()
                .map(|step| (step.label.clone(), step.location.line))
                .collect()
        })
        .collect()
}

#[test]
fn trace_follows_assignments_from_the_source() {
    let src = "<?php\nfunction page(): void {\n    $q = $_GET['q'];\n    $label = 'Search: ' . trim($q);\n    echo \"<b>$label</b>\";\n}\n";
    assert_eq!(
        traces(src),
        vec![vec![
            ("$_GET['q']".to_string(), 3),
            ("$q".to_string(), 3),
            ("trim($q)".to_string(), 4),
            ("$label".to_string(), 4),
        ]]
    );
}

#[test]
fn trace_names_the_call_that_returns_tainted_data_and_its_source() {
    let src = "<?php\nfunction readQuery(): string { return (string) $_GET['q']; }\nfunction page(): void {\n    echo readQuery();\n}\n";
    assert_eq!(
        traces(src),
        vec![vec![
            ("$_GET['q']".to_string(), 4),
            ("readQuery()".to_string(), 4),
        ]]
    );
}

#[test]
fn trace_follows_the_source_through_nested_calls() {
    let src = "<?php\nfunction url(): string { $u = $_SERVER['REQUEST_URI']; return 'http://x' . $u; }\nfunction link(): string { return '<a href=\"' . url() . '\">'; }\nfunction page(): void {\n    echo link();\n}\n";
    assert_eq!(
        traces(src),
        vec![vec![
            ("$_SERVER['REQUEST_URI'] → $u → url()".to_string(), 5),
            ("link()".to_string(), 5),
        ]]
    );
}

#[test]
fn trace_ends_at_the_sink_inside_the_callee() {
    let src = "<?php\nfunction show(string $text): void { echo '<p>' . $text; }\nfunction relay(string $t): void { show($t); }\nfunction page(): void {\n    relay($_GET['a']);\n}\n";
    assert_eq!(
        traces(src),
        vec![vec![
            ("$_GET['a']".to_string(), 5),
            ("reaches '<p>' . $text in show()".to_string(), 5),
        ]]
    );
}

#[test]
fn trace_names_the_method_holding_the_sink() {
    let src = "<?php\nclass Shell { public function run(string $arg): void { system('ls ' . $arg); } }\nfunction page(Shell $s): void {\n    $s->run($_GET['d']);\n}\n";
    assert_eq!(
        traces(src),
        vec![vec![
            ("$_GET['d']".to_string(), 4),
            ("reaches 'ls ' . $arg in Shell::run()".to_string(), 4),
        ]]
    );
}

#[test]
fn trace_follows_foreach_values() {
    let src = "<?php\nfunction run(): void {\n    foreach ($_POST['tags'] as $tag) {\n        system('tag ' . $tag);\n    }\n}\n";
    assert_eq!(
        traces(src),
        vec![vec![
            ("$_POST['tags']".to_string(), 3),
            ("$tag".to_string(), 3),
        ]]
    );
}

#[test]
fn long_trails_keep_the_source_and_the_latest_steps() {
    let src = "<?php\nfunction page(): void {\n    $a = $_GET['q'];\n    $b = $a;\n    $c = $b;\n    $d = $c;\n    $e = $d;\n    $f = $e;\n    $g = $f;\n    echo $g;\n}\n";
    let trace = traces(src).remove(0);
    assert_eq!(trace.len(), 6);
    assert_eq!(trace[0], ("$_GET['q']".to_string(), 3));
    assert_eq!(trace[5], ("$g".to_string(), 9));
}

#[test]
fn trace_follows_an_object_property_into_the_method_that_sends_it() {
    let src = "<?php\nfinal class Page {\n    public function __construct(private string $body) {}\n    public function render(): void { echo $this->body; }\n}\nfunction make(string $b): Page { return new Page($b); }\nfunction page(): void {\n    $p = make($_GET['q']);\n    $p->render();\n}\n";
    assert_eq!(
        traces(src),
        vec![vec![
            ("$_GET['q']".to_string(), 8),
            ("make($_GET['q'])".to_string(), 8),
            ("$p".to_string(), 8),
            ("reaches $this->body in Page::render()".to_string(), 9),
        ]]
    );
}

#[test]
fn trace_follows_a_constructed_object_into_its_method() {
    let src = "<?php\nfinal class Page {\n    public function __construct(private string $body) {}\n    public function render(): void { echo $this->body; }\n}\nfunction page(): void {\n    $p = new Page($_GET['q']);\n    $q = $p;\n    $q->render();\n}\n";
    assert_eq!(
        traces(src),
        vec![vec![
            ("$_GET['q']".to_string(), 7),
            ("new Page($_GET['q'])".to_string(), 7),
            ("$p".to_string(), 7),
            ("$q".to_string(), 8),
            ("reaches $this->body in Page::render()".to_string(), 9),
        ]]
    );
}

#[test]
fn trace_follows_a_local_object_property_to_its_write() {
    let src = "<?php\nfunction page(): void {\n    $o = new stdClass();\n    $o->v = $_COOKIE['c'];\n    $copy = $o;\n    echo $copy->v;\n}\n";
    assert_eq!(
        traces(src),
        vec![vec![
            ("$_COOKIE['c']".to_string(), 4),
            ("$o->v".to_string(), 4),
            ("$copy".to_string(), 5),
            ("$copy->v".to_string(), 6),
        ]]
    );
}

#[test]
fn trace_names_the_method_that_stored_a_property() {
    let src = "<?php\nclass M {\n    private string $h = '';\n    public function load(): void { $this->h = $this->read(); }\n    private function read(): string { return $_POST['h']; }\n    public function out(): void { echo $this->h; }\n}\n";
    assert_eq!(
        traces(src),
        vec![vec![
            (
                "$_POST['h'] → $this->read() → $this->h in M::load()".to_string(),
                6
            ),
            ("$this->h".to_string(), 6),
        ]]
    );
}

#[test]
fn trace_names_the_method_that_stored_a_static_property() {
    let src = "<?php\nclass Cur {\n    public static string $q = '';\n    public static function init(): void { self::$q = trim($_GET['q']); }\n}\nfunction run(): void { echo Cur::$q; }\n";
    assert_eq!(
        traces(src),
        vec![vec![
            (
                "$_GET['q'] → trim($_GET['q']) → self::$q in Cur::init()".to_string(),
                6
            ),
            ("Cur::$q".to_string(), 6),
        ]]
    );
}

#[test]
fn trace_follows_a_static_property_written_in_the_same_function() {
    let src = "<?php\nfinal class Cur { public static string $q = ''; }\nfunction page(): void {\n    Cur::$q = 'x';\n    Cur::$q .= $_GET['a'];\n    echo Cur::$q;\n}\n";
    assert_eq!(
        traces(src),
        vec![vec![
            ("$_GET['a']".to_string(), 5),
            ("Cur::$q".to_string(), 5),
            ("Cur::$q".to_string(), 6),
        ]]
    );
}
