===description===
A variable assigned in the right-hand side of `??=` is defined only when the target was null.
===config===
<mir/>
===file===
<?php
function nullable(?int $x): int {
    $x ??= ($y = 1);
    return $x + $y;
//              ^^ PossiblyUndefinedVariable: Variable $y might not be defined
}

function alwaysNull(): int {
    $x = null;
    $x ??= ($y = 1);
    return $x + $y;
}
