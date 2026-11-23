===description===
An array keyed by input holds values input didn't choose: `array_flip()`, `array_fill_keys()`,
a literal with a computed key and `compact()` keep the keys' taint apart from the values, while
iterating the keys, here or in a callee, still sees it.
===config===
<mir>
  <issueHandlers>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedArrayOffset errorLevel="suppress"/>
    <PossiblyUndefinedArrayOffset errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function loadMultiple(array $ids, array $entities): array {
    $flipped = array_flip($ids);
    foreach ($flipped as $id => $unused) {
        $flipped[$id] = $entities[$id] ?? null;
    }
    return $flipped;
}
function load(string $id, array $entities): mixed {
    $found = loadMultiple([$id], $entities);
    return $found[$id] ?? null;
}
function flippedLookup(array $entities): void { $f = load($_GET['id'], $entities); $f(); }
//                                                                                 ^^^^ MixedFunctionCall: Cannot call mixed type as a function
function literalKey(array $entities): void { $r = [$_GET['k'] => 'x']; $r['a'] = $entities[0]; $f = $r['a']; $f(); }
//                                                                                                           ^^^^ MixedFunctionCall: Cannot call mixed type as a function
function filledKeys(): void { $r = array_fill_keys([$_GET['k']], 'handler'); $r['b'] = 'x'; $f = $r['a']; $f(); }
//                                                                                                        ^^^^ MixedFunctionCall: Cannot call mixed type as a function
function compacted(string $name): void { $kind = $_GET['k']; $r = compact('name', 'kind'); $f = $r['name']; $f(); }
function compactedTainted(string $name): void { $kind = $_GET['k']; $r = compact('name', 'kind'); $f = $r['kind']; $f(); }
//                                                                                                                 ^^^^ MixedFunctionCall: Cannot call mixed type as a function
//                                                                                                                 ^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
function echoKeys(array $a): void { foreach ($a as $k => $v) { echo $k; } }
//                                                       ^^ UnusedForeachValue: Foreach value $v is never read
function keysReachCallee(): void { $r = [$_GET['k'] => 1]; echoKeys($r); }
//                                                         ^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
function writtenKeysReachCallee(): void { $r = []; $r[$_GET['k']] = 1; echoKeys($r); }
//                                                                     ^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
function flippedKeysHere(): void { $r = array_flip([$_GET['k']]); foreach ($r as $k => $v) { echo $k; } }
//                                                                                     ^^ UnusedForeachValue: Foreach value $v is never read
//                                                                                           ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
function flipReturned(?array $ids): array|false { $f = $ids ? array_flip($ids) : false; return $f; }
function flipWritten(array $ids): array { $f = array_flip($ids); foreach ($f as $id => $u) { $f[$id] = 1; } return $f; }
//                                                                                     ^^ UnusedForeachValue: Foreach value $u is never read
function returnedKeys(): void { foreach (flipReturned([$_GET['k']]) as $k => $v) { echo $k; } }
//                                                                           ^^ UnusedForeachValue: Foreach value $v is never read
//                                                                                 ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
function writtenReturnedKeys(): void { foreach (flipWritten([$_GET['k']]) as $k => $v) { echo $k; } }
//                                                                                 ^^ UnusedForeachValue: Foreach value $v is never read
//                                                                                       ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
function returnedValues(): void { foreach (flipWritten([$_GET['k']]) as $v) { $v(); } }
//                                                                            ^^^^ MixedFunctionCall: Cannot call mixed type as a function
