===description===
An assignment in an operand PHP may skip (a nullsafe call's arguments, a later `isset()` operand,
the right side of `??`, `?:`, `&&`, `||`, a later `case` or `match` condition) leaves the variable
possibly undefined; one in an operand that always runs defines it.
===config===
<mir>
  <issueHandlers>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class Node {
    public ?Node $next = null;
    public function take(int $v): int { return $v; }
    public function fill(?int &$out): void { $out = 1; }
}

function nullsafeArgument(?Node $n): int {
    $n?->take($y = 1);
    return $y;
//         ^^ PossiblyUndefinedVariable: Variable $y might not be defined
}

function nullsafeChainArgument(?Node $n): int {
    $n?->next->take($y = 1);
    return $y;
//         ^^ PossiblyUndefinedVariable: Variable $y might not be defined
}

function nestedNullsafeArgument(?Node $n): int {
    $n?->next?->take($y = 1);
    return $y;
//         ^^ PossiblyUndefinedVariable: Variable $y might not be defined
}

function nullsafeOutParam(?Node $n): int {
    $n?->fill($out);
    return $out ?? 0;
}

function nonNullReceiverArgument(Node $n): int {
    $n->take($y = 1);
    return $y;
}

function laterIssetOperand(?int $b, array $a): int {
    $r = isset($b, $a[$y = 1]);
    return $y;
//         ^^ PossiblyUndefinedVariable: Variable $y might not be defined
}

function firstIssetOperand(array $a): int {
    $r = isset($a[$y = 1]);
    return $y;
}

function coalesceRight(?int $x): int {
    $x ?? ($y = 1);
    return $y;
//         ^^ PossiblyUndefinedVariable: Variable $y might not be defined
}

function coalesceRightOnNull(): int {
    $x = null;
    $x ?? ($y = 1);
    return $y;
}

function shortTernaryRight(int $x): int {
    $x ?: ($y = 1);
    return $y;
//         ^^ PossiblyUndefinedVariable: Variable $y might not be defined
}

function shortTernaryRightOnFalsy(): int {
    $x = 0;
    $x ?: ($y = 1);
    return $y;
}

function orRight(bool $c): int {
    $c or ($y = 1);
    return $y;
//         ^^ PossiblyUndefinedVariable: Variable $y might not be defined
}

function xorRight(bool $c): int {
    $c xor ($y = 1);
    return $y;
}

function laterCase(int $x): int {
    switch ($x) {
        case 1:
            break;
        case ($y = 2):
            break;
    }
    return $y;
//         ^^ PossiblyUndefinedVariable: Variable $y might not be defined
}

function firstCase(int $x): int {
    switch ($x) {
        case ($y = 2):
            break;
        default:
            break;
    }
    return $y;
}

function laterMatchCondition(int $x): int {
    $r = match ($x) { 1 => 0, ($y = 2) => 0, default => 0 };
    return $y;
//         ^^ PossiblyUndefinedVariable: Variable $y might not be defined
}

function firstMatchCondition(int $x): int {
    $r = match ($x) { ($y = 2) => 0, default => 0 };
    return $y;
}
