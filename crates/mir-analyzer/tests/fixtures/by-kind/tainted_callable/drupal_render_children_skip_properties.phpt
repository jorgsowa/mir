===description===
In a Drupal render array, the keys `Element::children()` returns never start with `#`, so an element read under one of them (`$elements[$key]` in a `foreach` over the children, directly or through a variable) is a child, never a property: a tainted `'#theme'` doesn't reach a callable read from a child's `'#post_render'`. A child's own tainted `'#post_render'`, and the element's, are still reported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Drupal\Core\Render {
    class Element
    {
        public static function children(array &$elements, bool $sort = false): array
//                                                        ^^^^^^^^^^^^^^^^^^ UnusedParam: Parameter $sort is never used
        {
            $children = [];
            foreach ($elements as $key => $value) {
                if (is_int($key) || $key === '' || $key[0] !== '#') {
                    $children[$key] = $value;
                }
            }
            return array_keys($children);
        }
    }
}

namespace App {
    use Drupal\Core\Render\Element;

    final class Renderer
    {
        public function render(array &$elements): string
        {
            $out = '';
            foreach (Element::children($elements) as $key) {
                $out .= $this->render($elements[$key]);
//                                              ^^^^ MixedArrayOffset: Mixed type used as array offset
            }
            $children = Element::children($elements);
            foreach ($children as $key) {
                $out .= $this->render($elements[$key]);
//                                              ^^^^ MixedArrayOffset: Mixed type used as array offset
            }
            foreach ($elements['#post_render'] ?? [] as $callback) {
                call_user_func($callback);
            }
            return $out;
        }
    }

    function propertyOnly(Renderer $r): void
    {
        $build = ['#theme' => $_GET['t'], '#post_render' => []];
        $r->render($build);
    }

    function childCallback(Renderer $r): void
    {
        $build = ['#theme' => 'x', 'child' => ['#post_render' => [$_GET['t']]]];
        $r->render($build);
//      ^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
    }

    function ownCallback(Renderer $r): void
    {
        $build = ['#post_render' => [$_GET['t']]];
        $r->render($build);
//      ^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
    }
}
