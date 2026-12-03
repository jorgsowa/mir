===description===
Calling an object, `$handler($x)` or `(new Handler())($x)`, runs its `__invoke()`: arguments reach the
sinks inside it and the call returns what it returns. A call to a method the class lacks runs
`__call()`, whose `$arguments` array holds the call's arguments. Clean arguments, and an
`__invoke()` returning a literal, aren't reported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class Runner {
    public function __invoke(string $command): void {
        system($command);
    }
}

final class Reader {
    public function __invoke(): string {
        return (string) $_GET['q'];
    }
}

final class Greeting {
    public function __invoke(): string {
        return 'hello';
    }
}

final class Proxy {
    public function __call(string $name, array $arguments): void {
        system((string) $arguments[0]);
    }
}

function invoke(): void {
    $run = new Runner();
    $run((string) $_GET['cmd']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    (new Runner())((string) $_GET['cmd']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    $run('ls');
}

function invoke_return(): void {
    $read = new Reader();
    echo $read();
//  ^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    $greet = new Greeting();
    echo $greet();
}

function magic_call(): void {
    $proxy = new Proxy();
    $proxy->anything((string) $_GET['cmd']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    $proxy->anything('ls');
}
