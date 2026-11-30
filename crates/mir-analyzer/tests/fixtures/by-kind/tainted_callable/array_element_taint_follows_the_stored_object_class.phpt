===description===
Element taint is kept apart by the class of the object each element is, so narrowing a value
read from the array to one class keeps only what objects of that class carried. Values of the
tainted class still report.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedPropertyFetch errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class Failure {
    public string $message = 'failed';
}

final class Request {
    public function __construct(public string $path) {}
}

function failures(array $input): void {
    $requests = [];
    foreach ($input as $item) {
        if (!$item) {
            $requests[] = new Failure();
            continue;
        }
        $requests[] = new Request((string) $_GET['path']);
    }
    foreach ($requests as $request) {
        if ($request instanceof Failure) {
            echo $request->message;
        }
    }
}

function requests(array $input): void {
    $requests = [];
    foreach ($input as $item) {
        if (!$item) {
            $requests[] = new Failure();
            continue;
        }
        $requests[] = new Request((string) $_GET['path']);
    }
    foreach ($requests as $request) {
        if (!$request instanceof Failure) {
            echo $request->path;
//          ^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }
    }
}
