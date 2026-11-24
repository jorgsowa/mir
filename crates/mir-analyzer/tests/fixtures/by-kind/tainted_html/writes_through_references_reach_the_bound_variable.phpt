===description===
A write through a `=&` reference, to the whole value, one key, or an appended element, reaches
every variable bound to it, also one that held a literal before.
===config===
<mir>
  <issueHandlers>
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
