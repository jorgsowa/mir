===description===
Request data as a regex subject, replacement or limit, in a non-regex string function, or
in an `mb_ereg`-style call's subject, isn't a pattern.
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
function lookAlikes(string $text): void {
    preg_replace('/x/', (string) $_GET['r'], $text);
    preg_split('/,/', (string) $_GET['csv'], (int) $_GET['limit']);
    preg_replace_callback('/\d+/', fn (array $m): string => (string) $_GET['r'], $text);
    str_replace((string) $_GET['search'], '', $text);
    strpos($text, (string) $_GET['needle']);
    fnmatch('*.txt', (string) $_GET['name']);
}
