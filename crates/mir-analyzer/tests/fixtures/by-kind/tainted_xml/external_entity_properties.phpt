===description===
`validateOnParse`, `resolveExternals` and `substituteEntities` make `loadXML()` load
external DTDs or substitute entities, as `LIBXML_DTDLOAD` and `LIBXML_NOENT` do, so
user input it parses can read local files (XXE). Turning them off again is safe.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function validated(): void {
    $doc = new DOMDocument();
    $doc->validateOnParse = true;
    $doc->loadXML((string) $_POST['xml']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedXml: Tainted XML parsed with entity expansion, DTD loading or huge documents enabled — possible XXE or XML denial of service
}

function plain(): void {
    $doc = new DOMDocument();
    $doc->loadXML((string) $_POST['xml']);
}

function turnedOff(): void {
    $doc = new DOMDocument();
    $doc->resolveExternals = true;
    $doc->resolveExternals = false;
    $doc->loadXML((string) $_POST['xml']);
}

function literal(): void {
    $doc = new DOMDocument();
    $doc->validateOnParse = true;
    $doc->loadXML('<root/>');
}
