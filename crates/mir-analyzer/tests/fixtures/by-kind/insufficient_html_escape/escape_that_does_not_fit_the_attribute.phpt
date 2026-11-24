===description===
HTML escaping protects element text, and a quoted attribute when it encodes that
quote. Reported for request data escaped with `ENT_NOQUOTES`, `strip_tags()`, or
`ENT_COMPAT` inside single quotes, and for any escaping in an unquoted attribute
or an event handler, whose entities the browser decodes before running it. Not
reported in element text, a quoted attribute the escaper covers, or for values
that aren't request data.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function quotes(): void {
    $v = (string) $_GET['v'];
    echo '<input value="' . htmlspecialchars($v, ENT_NOQUOTES) . '">';
//                          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ InsufficientHtmlEscape: HTML-escaped request data placed where the escaping doesn't protect it — possible XSS
    echo "<input value='" . htmlspecialchars($v, ENT_COMPAT | ENT_HTML5) . "'>";
//                          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ InsufficientHtmlEscape: HTML-escaped request data placed where the escaping doesn't protect it — possible XSS
    $stripped = strip_tags($v);
    echo "<img alt=\"$stripped\">";
//                   ^^^^^^^^^ InsufficientHtmlEscape: HTML-escaped request data placed where the escaping doesn't protect it — possible XSS
}

function contexts(): void {
    $v = (string) $_GET['v'];
    echo '<div title=' . htmlspecialchars($v) . '>';
//                       ^^^^^^^^^^^^^^^^^^^^ InsufficientHtmlEscape: HTML-escaped request data placed where the escaping doesn't protect it — possible XSS
    echo '<b onclick="go(\'' . htmlspecialchars($v) . '\')">go</b>';
//                             ^^^^^^^^^^^^^^^^^^^^ InsufficientHtmlEscape: HTML-escaped request data placed where the escaping doesn't protect it — possible XSS
}

function covered(): void {
    $v = (string) $_GET['v'];
    echo '<p>' . htmlspecialchars($v, ENT_NOQUOTES) . '</p>';
    echo '<input value="' . htmlspecialchars($v) . '">';
    echo '<input value="' . htmlspecialchars($v, ENT_COMPAT) . '">';
    echo '<a href="' . htmlspecialchars($v) . '">link</a>';
    $stripped = strip_tags($v);
    echo "<p>$stripped</p>";
    echo '<input value="' . htmlspecialchars('fixed', ENT_NOQUOTES) . '">';
}
