===description===
A write several levels down (`$out['#attached']['placeholders'][$id] = $value`) changes only what the top-level key holds, also in an array a function returns, so it doesn't reach a callable read from another key such as `'#post_render'`. A nested write under `'#post_render'` itself, and a returned `'#post_render'` passed straight to the callee, are still reported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function runCallbacks(array $element): void
{
    foreach ($element['#post_render'] as $callback) {
        call_user_func($callback);
    }
}

function placeholder(array $element, string $id): array
{
    $out = [];
    $out['#markup'] = 'placeholder';
    $out['#attached']['placeholders'][$id] = $element;
    return $out;
}

function otherKeyThroughReturn(string $id): void
{
    runCallbacks(placeholder(['#theme' => $_GET['t']], $id));
}

function otherKeyLocally(string $id): void
{
    $out = [];
    $out['#attached']['placeholders'][$id] = $_GET['t'];
    runCallbacks($out);
}

function callableKeyLocally(string $id): void
{
    $out = [];
    $out['#post_render'][$id] = $_GET['t'];
    runCallbacks($out);
//  ^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
}

function keepCallbacks(array $element): array
{
    return ['#post_render' => $element['#post_render']];
}

function callableKeyThroughReturn(): void
{
    runCallbacks(keepCallbacks(['#post_render' => [$_GET['t']]]));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
}
