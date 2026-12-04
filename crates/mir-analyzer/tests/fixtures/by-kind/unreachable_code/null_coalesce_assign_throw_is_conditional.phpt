===description===
`$x ??= <never>` runs its right-hand side only when the target is null, so the code after it
stays reachable and the target is non-null there; unreachable only when the target is surely null.
===config===
<mir/>
===file===
<?php
class Err extends RuntimeException {}
final class Box {
    public ?int $v = null;
    public static ?int $s = null;
}
function fail(): never { throw new Err('fail'); }

function nonNullTarget(): void {
    $x = 5;
    $x ??= throw new Err('nope');
    echo $x;
}

function nullableTarget(?int $y): int {
    $y ??= throw new Err('nope');
    /** @mir-check $y is int */
    echo 1;
    return $y;
}

function viaExit(?int $y): int {
    $y ??= exit(1);
    return $y;
}

function viaNeverCall(?int $y): int {
    $y ??= fail();
    return $y;
}

function propertyTarget(Box $b): int {
    $b->v ??= throw new Err('nope');
    return $b->v;
}

function staticPropertyTarget(): int {
    Box::$s ??= throw new Err('nope');
    return Box::$s;
}

function asExpression(?int $y): int {
    $z = ($y ??= throw new Err('nope'));
    return $z;
}

function presentKey(): void {
    $a = ['k' => 1];
    $a['k'] ??= throw new Err('nope');
    echo 'live';
}

function nullTarget(): void {
    $x = null;
    $x ??= throw new Err('nope');
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function undefinedTarget(): void {
    $x ??= throw new Err('nope');
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function absentKey(): void {
    $a = [];
    $a['k'] ??= throw new Err('nope');
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}
