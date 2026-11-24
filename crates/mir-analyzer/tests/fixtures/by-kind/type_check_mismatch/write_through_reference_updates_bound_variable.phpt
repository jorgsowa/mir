===description===
Assigning through a `=&` reference changes the type of every variable bound to it, or of the array
element it is bound to; rebinding the reference leaves its old partner alone.
===config===
<mir>
  <issueHandlers>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function written(): int {
    $a = 'safe';
    $b =& $a;
    $b = 5;
    /** @mir-check $a is int */
    return $a;
}
function rebound(): string {
    $a = 'safe';
    $c = 1;
    $b =& $a;
    $b =& $c;
    $b = 7;
    /** @mir-check $a is 'safe' */
    return $a;
}
function element(): array {
    $a = array('x' => 'safe');
    $b =& $a['x'];
    $b = 5;
    /** @mir-check $a is array{x: 5} */
    return $a;
}
function each_row(): array {
    $rows = array('a' => 'safe');
    foreach ($rows as &$row) {
        $row = 5;
    }
    unset($row);
    /** @mir-check $rows is array{a: 'safe'|5} */
    return $rows;
}
