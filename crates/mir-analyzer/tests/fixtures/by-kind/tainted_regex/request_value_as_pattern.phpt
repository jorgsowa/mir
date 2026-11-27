===description===
A pattern built from request data can hold nested quantifiers that backtrack for
minutes (ReDoS) or change what the pattern matches. Parts quoted with
`preg_quote()` match only their own text, also inside `sprintf()`. A helper that compiles
its parameter into a pattern unquoted is reported at the caller passing request data.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function search(array $rows): array {
    return preg_grep($_GET['pattern'], $rows) ?: [];
//         ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedRegex: Tainted regular expression — possible ReDoS or regex injection
}

function highlight(string $text): string {
    $term = (string) $_GET['q'];
    return (string) preg_replace('/(' . $term . ')/i', '<b>$1</b>', $text);
//                  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedRegex: Tainted regular expression — possible ReDoS or regex injection
}

function matches(string $subject, string $pattern): bool {
    return preg_match("~$pattern~", $subject) === 1;
}

function caller(): bool {
    return matches('subject', (string) $_POST['filter']);
//         ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedRegex: Tainted regular expression — possible ReDoS or regex injection
}

function quoted(string $text): bool {
    return preg_match('/' . preg_quote((string) $_GET['q'], '/') . '/i', $text) === 1;
}

function quotedVariable(string $text): bool {
    $term = preg_quote((string) $_GET['q'], '/');
    return preg_match("/^$term\$/", $text) === 1;
}

function formatted(string $text): bool {
    return preg_match(sprintf('/^%s$/', preg_quote((string) $_GET['q'], '/')), $text) === 1;
}

function formattedRaw(string $text): bool {
    return preg_match(sprintf('/^%s$/', $_GET['q']), $text) === 1;
//         ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedRegex: Tainted regular expression — possible ReDoS or regex injection
}

function subject(): bool {
    return preg_match('/^[a-z]+$/', (string) $_GET['name']) === 1;
}
