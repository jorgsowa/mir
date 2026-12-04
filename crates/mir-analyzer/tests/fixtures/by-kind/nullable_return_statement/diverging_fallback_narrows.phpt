===description===
Code after `$x ?? throw ...`, `$x ?: throw ...` or `$x ??= throw ...` runs only where `$x` held a
value, so `$x` is no longer null there.
===config===
<mir>
  <issueHandlers>
    <MissingThrowsDocblock errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function fail(): never { throw new RuntimeException('fail'); }
final class Box { public ?string $v = null; }

function coalesce(?int $x): int {
    $x ?? throw new RuntimeException('none');
    return $x;
}

function coalesceNeverCall(?int $x): int {
    $x ?? fail();
    return $x;
}

function coalesceExit(?int $x): int {
    $x ?? exit(1);
    return $x;
}

function coalesceProperty(Box $b): string {
    $b->v ?? throw new RuntimeException('none');
    return $b->v;
}

function coalesceAssign(?int $x): int {
    $x ??= throw new RuntimeException('none');
    return $x;
}

function shortTernary(?string $s): string {
    $s ?: throw new RuntimeException('empty');
    return $s;
}

function orThrow(?int $x): int {
    $x !== null || throw new RuntimeException('none');
    return $x;
}

function fallbackValue(?int $x): int {
    $x ?? 0;
    return $x;
//  ^^^^^^^^^^ NullableReturnStatement: Return type 'int|null' is not compatible with declared 'int'
}
