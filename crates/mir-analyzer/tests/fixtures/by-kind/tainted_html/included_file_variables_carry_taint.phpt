===description===
Variables assigned by the top-level code of an included file carry its source
taint into the including file. A target chosen by a switch over literal file
names loads each of them.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <PossiblyUndefinedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file:index.php===
<?php
switch ((string) ($_COOKIE['level'] ?? '')) {
    case 'low':
        $file = 'low.php';
        break;
    default:
        $file = 'impossible.php';
        break;
}
require_once "source/{$file}";
echo "<div>{$html}</div>";
//<^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
require __DIR__ . '/source/clean.php';
echo $greeting;
===file:source/low.php===
<?php
$html = '<pre>' . $_GET['name'] . '</pre>';
===file:source/impossible.php===
<?php
$html = htmlspecialchars((string) ($_GET['name'] ?? ''));
===file:source/clean.php===
<?php
$greeting = htmlspecialchars((string) ($_GET['name'] ?? ''));
