===description===
A literal replacement that turns an entity back into its character undoes
HTML escaping, and one that drops the backslash before a quote undoes
`addslashes()`. Replacements that only add markup of their own keep the value
escaped, and a backslash in a regex pattern is syntax, not an escape.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function undone(mysqli $db): void {
    $v = (string) $_GET['v'];
    echo str_replace('&lt;', '<', htmlspecialchars($v));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo str_replace(['&lt;', '&gt;'], ['<', '>'], htmlspecialchars($v));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo strtr(htmlspecialchars($v), ['&quot;' => '"']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    mysqli_query($db, "SELECT * FROM t WHERE a = '" . str_replace("\\'", "'", addslashes($v)) . "'");
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}

function kept(): void {
    $v = (string) $_GET['v'];
    echo str_replace("\n", '<br>', htmlspecialchars($v));
    echo strtr(htmlspecialchars($v), ['&amp;' => '&amp;amp;']);
    echo nl2br(htmlspecialchars($v));
    echo preg_replace('/[^a-z0-9_\-]/', '', $v);
}
