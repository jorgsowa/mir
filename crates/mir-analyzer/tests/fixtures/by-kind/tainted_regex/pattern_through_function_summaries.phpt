===description===
A `@taint-sink regex` parameter is reported where a caller passes request data. Known miss:
a pattern only counts as request data where it is read, so a helper's returned request data
and a helper's parameter compiled into a pattern aren't reported (`returned()`, `passed()`).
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

/** @taint-sink regex $pattern */
function compile(string $pattern): void {}

function returned(string $text): bool {
    return preg_match('/' . searchTerm() . '/', $text) === 1;
}

function passed(array $rows): array {
    return filterRows($rows, (string) $_GET['q']);
}

function tagged(): void {
    compile((string) $_GET['q']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedRegex: Tainted regular expression — possible ReDoS or regex injection
}

function passedLiteral(array $rows): array {
    return filterRows($rows, 'a+b');
}
