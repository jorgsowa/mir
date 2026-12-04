===description===
A ternary branch that throws or exits is a live branch, not one the condition rules out.
===config===
<mir>
  <issueHandlers>
    <MissingThrowsDocblock errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function viaExit(bool $c): int {
    $y = $c ? 1 : exit(1);
    return $y;
}

function viaThrow(bool $c): int {
    return $c ? throw new RuntimeException('no') : 2;
}

function impossible(int $x): int {
    return is_int($x) ? 1 : 2;
//         ^^^^^^^^^^ RedundantCondition: Condition is always true, so the else branch is never reached
}
