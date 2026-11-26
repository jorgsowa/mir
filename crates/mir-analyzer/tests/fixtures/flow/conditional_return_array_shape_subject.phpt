===description===
A conditional return on an `array{...}` shape takes the true branch for a matching argument and
the false branch for a closed shape that lacks a required key or holds a different literal,
including an omitted `[]` default.
===file===
<?php
/**
 * @return void
 * @phpstan-return ($args is array{exit: false} ? void : never)
 */
function halt(string $m, array $args = array()) { if ($args !== ['exit' => false]) { exit($m); } }

function omitted(): int { halt('x'); }
function emptyArray(): int { halt('x', []); }
function otherKey(): int { halt('x', ['response' => 403]); }
function exitTrue(): int { halt('x', ['exit' => true]); }

function exitFalse(): int {
//                    ^^^ InvalidReturnType: Return type 'void' is not compatible with declared 'int'
    halt('x', ['exit' => false]);
}

function unknownFlag(bool $b): int {
//                             ^^^ InvalidReturnType: Return type 'void' is not compatible with declared 'int'
    halt('x', ['exit' => $b]);
}
