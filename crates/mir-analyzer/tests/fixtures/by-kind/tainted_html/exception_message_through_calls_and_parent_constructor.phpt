===description===
An exception's message reaches the `catch` that prints it from a call in the `try` body even when
the call passes no request data itself, as long as the function reads it and throws it, and
through a subclass constructor handing it to `parent::__construct()`. A call that catches the
exception itself, or a fixed message, isn't reported.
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
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class NotFound extends RuntimeException {
    public function __construct(string $what) {
        parent::__construct('Not found: ' . $what);
    }
}

final class Fixed extends RuntimeException {
    public function __construct(string $what) {
        parent::__construct('Not found');
    }
}

function find(): void {
    throw new InvalidArgumentException((string) $_GET['id']);
}

function guarded(): void {
    try {
        find();
    } catch (InvalidArgumentException $e) {
    }
}

function no_arguments(): void {
    try {
        find();
    } catch (InvalidArgumentException $e) {
        echo $e->getMessage();
//      ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}

function caught_inside(): void {
    try {
        guarded();
    } catch (Exception $e) {
        echo $e->getMessage();
    }
}

function subclass(): void {
    try {
        throw new NotFound((string) $_GET['id']);
    } catch (NotFound $e) {
        echo $e->getMessage();
//      ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
    try {
        throw new Fixed((string) $_GET['id']);
    } catch (Fixed $e) {
        echo $e->getMessage();
    }
}
