===description===
`$array += $other` with an array of unknown keys leaves the keys `$array` already has as they were and lets any other key take what `$other` holds, also when a function does it to a by-reference parameter. A tainted `'#theme'` doesn't reach a callable read from `'#post_render'`, while a tainted `'#post_render'` or tainted added data still does.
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
interface ElementInfo
{
    public function getInfo(string $type): array;
}

function runCallbacks(array $element): void
{
    foreach ($element['#post_render'] as $callback) {
        call_user_func($callback);
    }
}

function loadDefaults(array &$element, ElementInfo $info): void
{
    if (isset($element['#type'])) {
        $element += $info->getInfo($element['#type']);
    }
}

function otherKeyThroughReference(ElementInfo $info): void
{
    $element = ['#theme' => $_GET['t'], '#post_render' => []];
    loadDefaults($element, $info);
    runCallbacks($element);
}

function callableKeyThroughReference(ElementInfo $info): void
{
    $element = ['#post_render' => [$_GET['t']]];
    loadDefaults($element, $info);
    runCallbacks($element);
//  ^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
}

function otherKeyLocally(array $defaults): void
{
    $element = ['#theme' => $_GET['t'], '#post_render' => []];
    $element += $defaults;
    runCallbacks($element);
}

function taintedDefaultsLocally(): void
{
    $element = ['#theme' => 'node'];
    $element += $_GET;
    runCallbacks($element);
//  ^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
}
