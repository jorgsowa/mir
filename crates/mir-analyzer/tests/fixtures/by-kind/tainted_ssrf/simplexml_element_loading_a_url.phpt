===description===
`new SimpleXMLElement($url, 0, true)` fetches the document at `$url`, so request data there picks
what the server requests. With `dataIsURL` false the argument is the XML itself.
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
function positional(): void {
    new SimpleXMLElement((string) $_GET['feed'], 0, true);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSsrf: Tainted URL — possible server-side request forgery
}

function named(): void {
    new SimpleXMLElement((string) $_GET['feed'], dataIsURL: true);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSsrf: Tainted URL — possible server-side request forgery
}

function document(): void {
    new SimpleXMLElement((string) $_POST['xml'], 0, false);
}

function fixed(): void {
    new SimpleXMLElement('https://example.com/feed.xml', 0, true);
}
