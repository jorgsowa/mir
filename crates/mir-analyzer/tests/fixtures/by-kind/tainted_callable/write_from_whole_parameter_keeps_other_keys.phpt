===description===
Writing one key of an array parameter with a value computed from the whole array (`$element['#access'] = $this->doCallback($check, [$element])`) leaves every other key holding the argument's own element there, so a tainted `'#theme'` doesn't reach a callable read from `'#post_render'`. A tainted `'#post_render'` is still reported.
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
final class Renderer
{
    public function render(array &$element): void
    {
        if (isset($element['#access_callback'])) {
            $element['#access'] = $this->doCallback($element['#access_callback'], [$element]);
        }
        foreach ($element['#post_render'] as $callback) {
            $this->doCallback($callback, []);
        }
    }

    private function doCallback(mixed $callback, array $args): mixed
    {
        return call_user_func_array($callback, $args);
    }
}

function otherKey(Renderer $r): void
{
    $build = ['#theme' => $_GET['t'], '#post_render' => []];
    $r->render($build);
}

function callableKey(Renderer $r): void
{
    $build = ['#post_render' => [$_GET['t']]];
    $r->render($build);
//  ^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
}
