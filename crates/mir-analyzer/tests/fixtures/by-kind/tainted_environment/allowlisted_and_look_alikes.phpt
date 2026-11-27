===description===
An environment name checked against a literal list or mapped through a literal table isn't
reported. Reading the environment, writing request data to a local array or a computed
`$_SERVER` key, and writing a `$_SERVER` entry the client already controls aren't sinks.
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
function allowlisted(): void {
    $env = (string) $_GET['env'];
    if (in_array($env, ['dev', 'prod'], true)) {
        putenv('APP_ENV=' . $env);
    }
    $mode = ['debug' => 'dev', 'live' => 'prod'][(string) $_GET['mode']] ?? 'prod';
    putenv('APP_ENV=' . $mode);
}

function lookAlikes(string $key): void {
    $config = [];
    $config['APP_ENV'] = $_GET['env'];
    $_SERVER[$key] = $_GET['v'];
    $_SERVER['HTTP_X_FORWARDED_FOR'] = $_GET['ip'];
    echo getenv((string) $_GET['name']) === false ? 'unset' : 'set';
}
