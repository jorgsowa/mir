===description===
A helper's returned request data compiled into a pattern, a helper's parameter compiled into
a pattern unquoted, and a `@taint-sink regex` parameter are reported where request data
reaches them. A helper that `preg_quote()`s its parameter is clean.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function searchTerm(): string {
    return (string) $_GET['q'];
}

function filterRows(array $rows, string $pattern): array {
    return preg_grep('/' . $pattern . '/', $rows) ?: [];
}

function filterQuoted(array $rows, string $term): array {
    return preg_grep('/' . preg_quote($term, '/') . '/', $rows) ?: [];
}

/** @taint-sink regex $pattern */
function compile(string $pattern): void {}

function returned(string $text): bool {
    return preg_match('/' . searchTerm() . '/', $text) === 1;
//         ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedRegex: Tainted regular expression — possible ReDoS or regex injection
}

function passed(array $rows): array {
    return filterRows($rows, (string) $_GET['q']);
//         ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedRegex: Tainted regular expression — possible ReDoS or regex injection
}

function tagged(): void {
    compile((string) $_GET['q']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedRegex: Tainted regular expression — possible ReDoS or regex injection
}

function passedQuoted(array $rows): array {
    return filterQuoted($rows, (string) $_GET['q']);
}

function passedLiteral(array $rows): array {
    return filterRows($rows, 'a+b');
}
