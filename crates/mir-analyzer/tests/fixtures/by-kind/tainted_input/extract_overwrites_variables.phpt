===description===
`extract()` of request data turns each key into a variable, overwriting the script's own (`$is_admin`,
`$file`), as `register_globals` once did. `EXTR_SKIP` keeps existing variables and the prefix
flags rename every key, so those, and arrays not from the request, aren't reported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function overwrite(): void {
    $is_admin = false;
    extract($_GET);
//  ^^^^^^^^^^^^^^ TaintedInput: Tainted input reaching sink 'extract'
    extract($_POST, EXTR_OVERWRITE);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedInput: Tainted input reaching sink 'extract'
}

function kept(array $config): void {
    extract($_GET, EXTR_SKIP);
    extract($_POST, EXTR_PREFIX_ALL, 'post');
    extract($config);
    extract(['a' => 1]);
}
