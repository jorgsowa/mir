===description===
`ini_set()` and `ini_alter()` change PHP's runtime configuration: a request-chosen option or
value can switch off `open_basedir`-style protections or point `include_path` and
`error_log` elsewhere. Literal settings aren't reported.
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
function settings(): void {
    ini_set((string) $_GET['option'], '1');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedEnvironment: Tainted environment or PHP setting — the client can switch the app's environment, inject LD_PRELOAD or change PHP's configuration
    ini_set('include_path', (string) $_GET['path']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedEnvironment: Tainted environment or PHP setting — the client can switch the app's environment, inject LD_PRELOAD or change PHP's configuration
    ini_alter('error_log', (string) $_GET['log']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedEnvironment: Tainted environment or PHP setting — the client can switch the app's environment, inject LD_PRELOAD or change PHP's configuration
    ini_set('display_errors', '0');
}
