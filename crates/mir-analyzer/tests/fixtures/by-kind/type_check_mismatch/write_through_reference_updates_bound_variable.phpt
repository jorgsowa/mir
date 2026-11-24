===description===
Assigning through a `=&` reference changes the type of every variable bound to it; rebinding the
reference leaves its old partner alone.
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
