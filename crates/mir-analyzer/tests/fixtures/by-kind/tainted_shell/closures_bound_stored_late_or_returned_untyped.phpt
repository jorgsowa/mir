===description===
A closure keeps the sinks its parameters reach when it is copied with `Closure::bind()` or
`bindTo()`, run through `->call($newThis, ...)` or `->__invoke(...)`, stored under a literal key of
an array that already exists, or returned by a function or method that declares no return type.
Fixed arguments and closures without sinks aren't reported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingClosureReturnType errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function runner() {
    return function (string $command): void {
        system($command);
    };
}

final class Factory {
    public function make() {
        return function (string $command): void {
            system($command);
        };
    }
}

function returned(): void {
    $run = runner();
    $run((string) $_GET['cmd']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    $make = (new Factory())->make();
    $make((string) $_GET['cmd']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    $run('ls');
}

function stored_late(): void {
    $handlers = [];
    $handlers['run'] = function (string $command): void {
        system($command);
    };
    $handlers['run']((string) $_GET['cmd']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    $handlers['run']('ls');
}

function bound(): void {
    $run = function (string $command): void {
        system($command);
    };
    $bound = Closure::bind($run, null, null);
    $bound((string) $_GET['cmd']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    $rebound = $run->bindTo(null);
    $rebound((string) $_GET['cmd']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    $run->call(new stdClass(), (string) $_GET['cmd']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    $run->__invoke((string) $_GET['cmd']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    $run->call(new stdClass(), 'ls');
}
