===description===
The raw request body is read through a local holding `php://input` and through `SplFileObject`; other paths are files.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingClosureParamType errorLevel="suppress"/>
    <MissingClosureReturnType errorLevel="suppress"/>
    <UnusedClosureParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
$path = 'php://input';
echo file_get_contents($path);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS

$body = new SplFileObject('php://input');
echo $body->fgets();
//<^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS

$file = new SplFileObject('/etc/app.conf');
echo $file->fgets();
