===description===
An element read or written under a variable that holds one of a literal list's values (`foreach (['#a', '#b'] as $k)`, also through a variable holding the list) touches only those keys, so a tainted `'#theme'` doesn't reach a callable read from `'#post_render'`. A list naming the callable's key, a key variable reassigned in the loop, and an unknown key are still reported.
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
function render(array $e): void
{
    foreach (['#a', '#b'] as $k) {
        if (!empty($e[$k])) {
            $e[$k] = trim($e[$k]);
        }
    }
    foreach ($e['#post_render'] as $c) {
        call_user_func($c);
    }
}

function renderListVariable(array $e): void
{
    $keys = ['#a', '#b'];
    foreach ($keys as $k) {
        $e[$k] = trim($e[$k]);
    }
    foreach ($e['#post_render'] as $c) {
        call_user_func($c);
    }
}

function renderListWithCallableKey(array $e): void
{
    foreach (['#a', '#post_render'] as $k) {
        $e[$k] = $e['#theme'];
    }
    foreach ($e['#post_render'] as $c) {
        call_user_func($c);
    }
}

function renderReassignedKey(array $e, string $other): void
{
    foreach (['#a', '#b'] as $k) {
//                           ^^ UnusedForeachValue: Foreach value $k is never read
        $k = $other;
        $e[$k] = $e['#theme'];
    }
    foreach ($e['#post_render'] as $c) {
        call_user_func($c);
    }
}

render(['#theme' => $_GET['t'], '#post_render' => []]);
renderListVariable(['#theme' => $_GET['t'], '#post_render' => []]);
renderListWithCallableKey(['#theme' => [$_GET['t']], '#post_render' => []]);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
renderReassignedKey(['#theme' => [$_GET['t']], '#post_render' => []], '#post_render');
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
