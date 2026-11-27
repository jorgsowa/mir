===description===
Request data checked against a literal list, matched by an anchored pattern or URL-encoded
can't add XPath syntax. A `query()` method of a class that isn't an XPath evaluator, and
request data as the context node's name in `DOMDocument::getElementsByTagName()`,
aren't XPath sinks.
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
final class Search {
    public function query(string $q): array { return []; }
}

function sanitized(DOMXPath $xpath): void {
    $tag = (string) $_GET['tag'];
    if (in_array($tag, ['user', 'group'], true)) {
        $xpath->query('//' . $tag);
    }
    $id = (string) $_GET['id'];
    if (preg_match('/^[a-z0-9]+$/', $id) === 1) {
        $xpath->query("//user[@id='" . $id . "']");
    }
    $xpath->query("//user[@name='" . rawurlencode((string) $_GET['name']) . "']");
}

function lookAlikes(Search $search, DOMDocument $doc): void {
    $search->query("//user[name='" . $_GET['name'] . "']");
    $doc->getElementsByTagName((string) $_GET['tag']);
}
