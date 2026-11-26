===description===
A class-type `@phpstan-assert-if-true` also removes that class when the call is false, and an
`-if-false` one when it is true, unless the callee states the other branch. Non-class assertions
aren't negated.
===file===
<?php
class Err {}

/** @phpstan-assert-if-true Err $thing */
function is_err(mixed $thing): bool { return $thing instanceof Err; }

/** @phpstan-assert-if-false Err $thing */
function is_ok(mixed $thing): bool { return !$thing instanceof Err; }

/**
 * @phpstan-assert-if-true Err $thing
 * @phpstan-assert-if-false stdClass|Err $thing
 */
function both(mixed $thing): bool { return $thing instanceof Err; }

/** @phpstan-assert-if-true non-empty-string $s */
function is_filled(mixed $s): bool { return is_string($s) && $s !== '' && $s !== 'x'; }

/** @return stdClass|array|Err */
function fetch() { return []; }

function guarded(): void {
    $r = fetch();
    if (is_err($r)) {
        return;
    }
    /** @mir-check $r is stdClass|array */
    echo 1;
}

function okBranch(): void {
    $r = fetch();
    if (is_ok($r)) {
        /** @mir-check $r is stdClass|array */
        echo 1;
    }
}

function statedFalseBranch(): void {
    $r = fetch();
    if (!both($r)) {
        /** @mir-check $r is stdClass|Err */
        echo 1;
    }
}

function scalarNotNegated(string $s): void {
    if (!is_filled($s)) {
        /** @mir-check $s is string */
        echo 1;
    }
}
