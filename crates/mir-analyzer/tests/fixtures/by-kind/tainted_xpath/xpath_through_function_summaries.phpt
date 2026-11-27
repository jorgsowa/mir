===description===
An XPath expression a helper builds from its parameter is reported where a caller passes
request data, and a helper returning request data taints the expression its caller builds.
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
function findUser(DOMXPath $xpath, string $name): DOMNodeList|false {
    return $xpath->query("//user[name='" . $name . "']");
}

function requestedTag(): string {
    return (string) $_GET['tag'];
}

function passed(DOMXPath $xpath): void {
    findUser($xpath, (string) $_GET['name']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedXpath: Tainted XPath query — possible XPath injection
}

function returned(SimpleXMLElement $xml): void {
    $xml->xpath('//' . requestedTag());
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedXpath: Tainted XPath query — possible XPath injection
}

function passedLiteral(DOMXPath $xpath): void {
    findUser($xpath, 'admin');
}
