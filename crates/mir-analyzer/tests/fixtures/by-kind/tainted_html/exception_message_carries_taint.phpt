===description===
An exception's message keeps the taint of what it was built from: `getMessage()` on
`new Exception($x)`, on the variable of a `catch` whose `try` throws it, and on one a
function or method called in the `try` throws without catching. A fixed message and a
message the callee catches itself stay clean.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class NotFound extends RuntimeException {}

function direct(): void {
    $e = new Exception($_GET['x']);
    echo $e->getMessage();
//  ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function local(): void {
    try {
        throw new NotFound('No page ' . $_GET['page']);
    } catch (NotFound $e) {
        echo 'Error: ' . $e->getMessage();
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}

function find(string $id): string {
    throw new InvalidArgumentException("Unknown id $id");
}

final class Repository {
    public function load(string $slug): string {
        throw new NotFound(message: "No post $slug");
    }

    public function quiet(string $slug): string {
        try {
            throw new NotFound("No post $slug");
        } catch (NotFound) {
            return '';
        }
    }
}

function callee(Repository $repo): void {
    try {
        find($_GET['id']);
    } catch (InvalidArgumentException $e) {
        echo $e->getMessage();
//      ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
    try {
        $repo->load($_GET['slug']);
    } catch (NotFound $e) {
        echo $e->getMessage();
//      ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
    try {
        $repo->quiet($_GET['slug']);
        throw new NotFound('fixed');
    } catch (NotFound $e) {
        echo $e->getMessage();
    }
}
