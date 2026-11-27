===description===
A fluent chain's result keeps the properties its root object holds, through methods returning
`$this`, `static` or a modified clone, and a `with`-style call that replaces a property
replaces its taint. A hop whose return type isn't the chain's class drops the properties.
A chain of hundreds of calls on a tainted root is walked once.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class Mail {
    public function __construct(private string $body) {}
    public function to(string $address): static { return $this; }
    public function subject(string $subject): self { return $this; }
    public function withBody(string $body): static {
        $copy = clone $this;
        $copy->body = $body;
        return $copy;
    }
    public function draft(): Draft { return new Draft(); }
    public function send(): void { echo $this->body; }
}

final class Draft {
    public function send(): void { echo 'draft'; }
}

function chains(): void {
    $root = (new Mail((string) $_GET['b']))->to('a')->subject('s');
    $root->send();
//  ^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    $replaced = (new Mail('safe'))->to('a')->withBody((string) $_GET['b'])->subject('s');
    $replaced->send();
//  ^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    $cleared = (new Mail((string) $_GET['b']))->to('a')->withBody('safe');
    $cleared->send();
    $other = (new Mail((string) $_GET['b']))->to('a')->draft();
    $other->send();
}

function longChain(): void {
    $mail = (new Mail((string) $_GET['b']))->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a')->to('a');
    $mail->send();
//  ^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
