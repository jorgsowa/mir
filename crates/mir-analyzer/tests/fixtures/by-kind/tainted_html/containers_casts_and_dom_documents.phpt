===description===
Data stored in an SPL container (`SplQueue::enqueue()`, `SplStack::push()`, `SplObjectStorage`)
comes back out of it, markup loaded into a `DOMDocument` comes back from `saveHTML()`, and
`(array) $object` and `get_object_vars($object)` hold the object's properties. Containers holding
only literals stay clean.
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
final class Profile {
    public string $name = '';
}

function queue(): void {
    $queue = new SplQueue();
    $queue->enqueue((string) $_GET['a']);
    echo $queue->dequeue();
//  ^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    $clean = new SplQueue();
    $clean->enqueue('fixed');
    echo $clean->dequeue();
}

function stack(): void {
    $stack = new SplStack();
    $stack->push((string) $_GET['a']);
    echo $stack->pop();
//  ^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function dom(): void {
    $doc = new DOMDocument();
    $doc->loadHTML((string) $_POST['html']);
    echo $doc->saveHTML();
//  ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    $fixed = new DOMDocument();
    $fixed->loadHTML('<p>fixed</p>');
    echo $fixed->saveHTML();
}

function object_to_array(): void {
    $profile = new Profile();
    $profile->name = (string) $_GET['name'];
    $fields = (array) $profile;
    echo $fields['name'];
//  ^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    foreach (get_object_vars($profile) as $value) {
        echo $value;
//      ^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
    $empty = new Profile();
    echo implode(',', (array) $empty);
}
