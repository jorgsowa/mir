===description===
A write through a `=&` reference, to the whole value, one key, or an appended element, reaches
every variable bound to it, also one that held a literal before: a reference to a property or an
array element, a `foreach` value taken by reference, a closure's `use (&$x)`, `??=` and a by-ref
builtin argument write through it too.
===config===
<mir>
  <issueHandlers>
    <MissingPropertyType errorLevel="suppress"/>
    <MissingClosureReturnType errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
    <MixedInferredReturnType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function whole(): void {
    $a = 'safe';
    $b =& $a;
    $b = $_GET['x'];
    echo $a;
//  ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
function key_write(): void {
    $a = array('x' => 'safe');
    $b =& $a;
    $b['x'] = $_GET['x'];
    echo $a['x'];
//  ^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
function append(array $a): void {
    $b =& $a;
    $b[] = $_GET['x'];
    echo implode(',', $a);
//  ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
function returned(array $a): array {
    $b =& $a;
    $b['x'] = $_GET['x'];
    return $a;
}
function caller(): void {
    $r = returned(array('x' => 'safe'));
    echo $r['x'];
//  ^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
function other_key(): void {
    $a = array('x' => 'safe', 'y' => 'safe');
    $b =& $a;
    $b['x'] = $_GET['x'];
    echo $a['y'];
}
class Holder {
    public $title = 'safe';
    public function retitle(): void {
        $title =& $this->title;
        $title = $_GET['x'];
        echo $this->title;
//      ^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}
function element(): void {
    $a = array('x' => 'safe');
    $b =& $a['x'];
    $b = $_GET['x'];
    echo $a['x'];
//  ^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
function each_row(): void {
    $rows = array('safe');
    foreach ($rows as &$row) {
        $row = $_GET['x'];
    }
    unset($row);
    echo $rows[0];
//  ^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
function captured(): void {
    $a = 'safe';
    $set = function () use (&$a) { $a = $_GET['x']; };
    $set();
    echo $a;
//  ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
function coalesce($a): void {
    $b =& $a;
    $b ??= $_GET['x'];
    echo $a;
//  ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
function pushed(array $a): void {
    $b =& $a;
    array_push($b, $_GET['x']);
    echo implode(',', $a);
//  ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
