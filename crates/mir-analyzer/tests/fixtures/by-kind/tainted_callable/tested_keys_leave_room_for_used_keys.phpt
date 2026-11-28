===description===
Keys of an array parameter that a body only tests (`is_string($element['#k1'])`, `isset()`, `empty()`, `instanceof`, comparisons) don't take the per-key labels a summary has from a key it uses as a value, so with many tested keys a tainted `'#theme'` still doesn't reach a callable read from `'#post_render'`. A tainted `'#post_render'` is still reported.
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
function render(array $element): array
{
    $seen = [];
    if (is_string($element['#k1'])) {
        $seen[] = 1;
    }
    if (is_string($element['#k2'])) {
        $seen[] = 2;
    }
    if (is_string($element['#k3'])) {
        $seen[] = 3;
    }
    if (is_string($element['#k4'])) {
        $seen[] = 4;
    }
    if (is_string($element['#k5'])) {
        $seen[] = 5;
    }
    if (is_string($element['#k6'])) {
        $seen[] = 6;
    }
    if (is_string($element['#k7'])) {
        $seen[] = 7;
    }
    if (is_string($element['#k8'])) {
        $seen[] = 8;
    }
    if (is_string($element['#k9'])) {
        $seen[] = 9;
    }
    if (is_string($element['#k10'])) {
        $seen[] = 10;
    }
    if (is_string($element['#k11'])) {
        $seen[] = 11;
    }
    if (is_string($element['#k12'])) {
        $seen[] = 12;
    }
    if (is_string($element['#k13'])) {
        $seen[] = 13;
    }
    if (is_string($element['#k14'])) {
        $seen[] = 14;
    }
    if (is_string($element['#k15'])) {
        $seen[] = 15;
    }
    if (is_string($element['#k16'])) {
        $seen[] = 16;
    }
    if (is_string($element['#k17'])) {
        $seen[] = 17;
    }
    if (is_string($element['#k18'])) {
        $seen[] = 18;
    }
    if (is_string($element['#k19'])) {
        $seen[] = 19;
    }
    if (is_string($element['#k20'])) {
        $seen[] = 20;
    }
    if (is_string($element['#k21'])) {
        $seen[] = 21;
    }
    if (is_string($element['#k22'])) {
        $seen[] = 22;
    }
    if (is_string($element['#k23'])) {
        $seen[] = 23;
    }
    if (is_string($element['#k24'])) {
        $seen[] = 24;
    }
    if (is_string($element['#k25'])) {
        $seen[] = 25;
    }
    if (is_string($element['#k26'])) {
        $seen[] = 26;
    }
    if (is_string($element['#k27'])) {
        $seen[] = 27;
    }
    if (is_string($element['#k28'])) {
        $seen[] = 28;
    }
    if (is_string($element['#k29'])) {
        $seen[] = 29;
    }
    if (is_string($element['#k30'])) {
        $seen[] = 30;
    }
    foreach ($element['#post_render'] as $callback) {
        call_user_func($callback);
    }
    return $seen;
}

function otherKey(): void
{
    render(['#theme' => $_GET['t'], '#post_render' => []]);
}

function callableKey(): void
{
    render(['#post_render' => [$_GET['t']]]);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
}
