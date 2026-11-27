===description===
`array_intersect_key($array, $keys)` with literal keys (`['a' => true]` or `array_flip(['a'])`) keeps only those keys of `$array`, also when a function returns it: a tainted key left out doesn't reach a sink on a kept one, while a tainted kept key still does.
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
function run_callbacks(array $element): void
{
    foreach ($element['#lazy_builder'] as $callback) {
        call_user_func($callback);
    }
}

function pick(array $element): array
{
    return array_intersect_key($element, array_flip(['#lazy_builder', '#cache']));
}

function otherKeyLeftOut(): void
{
    run_callbacks(pick(['#theme' => [$_GET['t']], '#lazy_builder' => []]));
    $local = array_intersect_key(['#theme' => [$_GET['t']], '#lazy_builder' => []], ['#lazy_builder' => true]);
    run_callbacks($local);
}

function keptKeyReported(): void
{
    run_callbacks(pick(['#lazy_builder' => [$_GET['t']]]));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
    $local = array_intersect_key(['#lazy_builder' => [$_GET['t']]], ['#lazy_builder' => true]);
    run_callbacks($local);
//  ^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
}
