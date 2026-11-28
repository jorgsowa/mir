===description===
After one key of an array parameter is written from the whole array, a branch that replaces the array with a call's result doesn't make the other keys stand for the whole argument where the branches meet: a tainted `'#theme'` doesn't reach a callable read from `'#post_render'`, while a tainted `'#post_render'` still does.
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
    public function render(array &$element, bool $placeholder): void
    {
        if (isset($element['#access_callback'])) {
            $element['#access'] = $this->doCallback($element['#access_callback'], [$element]);
        }
        if ($placeholder) {
            $element = $this->placeholder($element);
        }
        foreach ($element['#post_render'] as $callback) {
            $this->doCallback($callback, []);
        }
    }

    private function placeholder(array $element): array
    {
        return ['#markup' => 'placeholder', '#cache' => $element['#cache'] ?? []];
    }

    private function doCallback(mixed $callback, array $args): mixed
    {
        return call_user_func_array($callback, $args);
    }
}

function otherKey(Renderer $r, bool $placeholder): void
{
    $build = ['#theme' => $_GET['t'], '#post_render' => []];
    $r->render($build, $placeholder);
}

function callableKey(Renderer $r, bool $placeholder): void
{
    $build = ['#post_render' => [$_GET['t']]];
    $r->render($build, $placeholder);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
}
