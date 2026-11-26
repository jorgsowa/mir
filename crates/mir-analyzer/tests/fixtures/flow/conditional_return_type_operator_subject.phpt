===description===
A nested conditional tested on `value-of<T>` takes the union of its branches instead of being
read as a class name.
===file===
<?php
/**
 * @template T
 * @param T $value
 * @return (T is string ? string : (T is array ? array<key-of<T>, (value-of<T> is string ? string : value-of<T>)> : T))
 */
function slash(mixed $value): mixed { return $value; }

/** @param array<string, mixed> $row */
function f(array $row): array {
    $a = slash($row);
    /** @mir-check $a is array<string, mixed> */
    echo 1;
    $b = slash(['a' => 'x', 'b' => 1]);
    /** @mir-check $b is array<"a"|"b", string|1> */
    echo 1;
    return [$a, $b];
}
