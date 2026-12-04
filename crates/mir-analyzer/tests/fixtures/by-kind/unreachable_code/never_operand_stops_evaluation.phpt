===description===
A `throw` or a call returning `never` inside an operand that always runs ends the statement, so the
code after it is unreachable; inside an operand that runs only sometimes it doesn't.
===config===
<mir>
  <issueHandlers>
    <UnusedVariable errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <MissingThrowsDocblock errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class Err extends RuntimeException {}
function fail(): never { throw new Err('fail'); }
function take(mixed $v): void {}
final class Svc {
    public static function stop(): never { throw new Err('stop'); }
    public function halt(): never { throw new Err('halt'); }
    public function put(mixed $v): void {}
}

function argument(): void {
    take(fail());
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function echoed(): void {
    echo Svc::stop();
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function arithmetic(int $n): void {
    $m = $n + fail();
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function concat(string $s, Svc $svc): void {
    $t = $s . $svc->halt();
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function arrayElement(): void {
    $a = ['k' => fail()];
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function constructorArgument(): void {
    $o = new ArrayObject(fail());
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function xorEvaluatesBoth(bool $c): void {
    $c xor throw new Err('both');
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function castAndNot(): void {
    $b = !(int) fail();
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function coalesceLeft(?int $x): void {
    $y = fail() ?? $x;
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function ternaryCondition(): void {
    $y = fail() ? 1 : 2;
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function andLeft(bool $c): void {
    fail() && $c;
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function firstIssetOperand(array $a): void {
    $b = isset($a[fail()]);
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function firstMatchCondition(int $x): void {
    $y = match ($x) { fail() => 1, default => 2 };
    echo 'dead';
//  ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
}

function orRight(bool $c): void {
    $c || fail();
    echo 'live';
}

function andRight(bool $c): void {
    $c and throw new Err('a');
    echo 'live';
}

function ternaryBranch(bool $c): int {
    $y = $c ? 1 : fail();
    return $y;
}

function shortTernaryRight(int $n): int {
    $y = $n ?: fail();
    return $y;
}

function coalesceRight(?int $x): int {
    $y = $x ?? fail();
    return $y;
}

function nullsafeArgument(?Svc $svc): void {
    $svc?->put(fail());
    echo 'live';
}

function nullsafeChainArgument(?Svc $svc, ?Svc $other): void {
    $svc?->put($other?->put(fail()));
    echo 'live';
}

function nullsafeNeverMethod(?Svc $svc): void {
    $svc?->halt();
    echo 'live';
}

function laterIssetOperand(?int $b, array $a): void {
    $r = isset($b, $a[fail()]);
    echo 'live';
}

function laterMatchCondition(int $x): int {
    return match ($x) { 1 => 0, fail() => 1, default => 2 };
}

function matchArmBody(int $x): int {
    $y = match ($x) { 1 => 1, default => fail() };
    return $y;
}

function laterSwitchCase(int $x): void {
    switch ($x) {
        case 1:
            break;
        case fail():
            echo 'dead';
//          ^^^^^^^^^^^^ UnreachableCode: Unreachable code detected
            break;
    }
    echo 'live';
}

function forIncrement(int $n): void {
    for ($i = 0; $i < $n; fail()) {
        break;
    }
    echo 'live';
}

function closureBody(): void {
    $f = fn() => fail();
    $g = function (): void { fail(); };
    echo 'live';
}
