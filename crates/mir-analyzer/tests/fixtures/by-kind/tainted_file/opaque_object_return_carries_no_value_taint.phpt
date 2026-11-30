===description===
A returned object that can't become a string or hand out elements carries its data in its properties only, so a caller's string result isn't tainted by the error object returned on another path.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class Failure {
    public $message;
    public function __construct($message) { $this->message = $message; }
}
function is_failure($thing): bool { return $thing instanceof Failure; }

/** @return array{body: string}|Failure */
function fetch(string $url) {
    return $url === '' ? new Failure($url) : ['body' => 'ok'];
}

/** @return string|Failure */
function download(string $url) {
    $response = fetch($url);
    if (is_failure($response)) {
        return $response;
    }
    return tempnam('/tmp', 'dl');
}

/** @return string|Failure */
function named(string $url) {
    $response = fetch($url);
    if (is_failure($response)) {
        return $response;
    }
    return '/tmp/' . $url;
}

function wrap(string $m): Failure { return new Failure($m); }

$file = download($_GET['u']);
if (is_failure($file)) {
    return;
}
unlink($file);
$other = named($_GET['u']);
if (is_failure($other)) {
    return;
}
unlink($other);
//<^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
echo wrap($_GET['m'])->message;
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
