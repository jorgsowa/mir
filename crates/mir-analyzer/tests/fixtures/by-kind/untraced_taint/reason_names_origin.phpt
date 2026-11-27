===description===
The reason follows a value back to where its type was lost: the call a variable was
assigned from, the untyped receiver a call chain starts at, the array a `foreach`
iterates, or the member of a union receiver that `__call()` answers.
===config===
<mir>
  <issueHandlers>
    <UntracedTaint errorLevel="warning"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace App;

class Response {
    public function __call(string $name, array $args): mixed { return null; }
}

class Redirector {
    public function route(string $name): Response { return new Response(); }
}

/** @return Redirector|Response */
function redirect() { return new Redirector(); }

class Factory {
    private $made;

    public function make() { return $this->made; }
}

class Channel {
    /** @return array */
    protected function sortLoggers(): array { return []; }

    public function log(): void {
        foreach ($this->sortLoggers() as $logger) {
            $logger->log($_GET['m']);
//          ^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $logger->log(), which can't be resolved because App\Channel::sortLoggers() has no element type, so the sinks behind it aren't checked
        }
    }
}

function assigned_from_call(Factory $factory): void {
    $block = $factory->make();
    $block->setRegion($_GET['r']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $block->setRegion(), which can't be resolved because App\Factory::make() has no return type, so the sinks behind it aren't checked
}

function chain_from_untyped_parameter($repository): void {
    $block = $repository->find(1);
    $copy = $block;
    $copy->save($_GET['r']);
//  ^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $copy->save(), which can't be resolved because parameter $repository has no type, so the sinks behind it aren't checked
}

function iterated_parameter(array $handlers): void {
    foreach ($handlers as $handler) {
        $handler->run($_GET['x']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $handler->run(), which can't be resolved because parameter $handlers has no element type, so the sinks behind it aren't checked
    }
}

function union_member_through_call(): void {
    redirect()->route('home')->with('message', $_GET['m']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to redirect()->route('home')->with(), which can't be resolved because App\Response::route() is answered by __call(), so the sinks behind it aren't checked
}

function reassigned_with_a_type(Factory $factory): void {
    $block = $factory->make();
    $block->touch();
    $block = new Response();
    $block->send($_GET['r']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $block->send(), which can't be resolved because App\Response::send() is answered by __call(), so the sinks behind it aren't checked
}
