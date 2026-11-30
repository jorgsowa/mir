===description===
An `@phpstan-assert-if-true` helper narrows an array element passed to it, like `instanceof`.
===file===
<?php
class Failure {}
class Response {}

/** @phpstan-assert-if-true Failure $thing */
function is_failure(mixed $thing): bool {
    return $thing instanceof Failure;
}

/** @return int|string|Failure */
function check(): int|string|Failure {
    return 1;
}

function respond(array $p): Response|Failure {
    $p['a'] = check();
    if (is_failure($p['a'])) {
        return $p['a'];
    }
    return new Response();
}

function respondInt(array $p): Response|int {
    $p['a'] = check();
    if (! is_failure($p['a'])) {
        return $p['a'];
//      ^^^^^^^^^^^^^^^ InvalidReturnType: Return type 'int|string' is not compatible with declared 'Response|int'
    }
    return new Response();
}
