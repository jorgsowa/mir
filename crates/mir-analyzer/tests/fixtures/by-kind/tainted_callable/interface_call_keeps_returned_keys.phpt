===description===
A method called on a service property (`$this->placeholders->create($element)`, through its interface) returns the keys its implementation returns, even while the receiver carries a property label, so a tainted `'#theme'` the result doesn't keep doesn't reach a callable read from `'#post_render'`. A tainted `'#post_render'` is still reported.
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
interface AccessResult { public function isAllowed(): bool; }

final class Meta
{
    private array $tags = [];

    public static function fromArray(array $build): self
    {
        $meta = new self();
        $meta->tags = $build['#cache']['tags'] ?? [];
        return $meta;
    }

    public static function fromObject(object $o): self
//                                    ^^^^^^^^^ UnusedParam: Parameter $o is never used
    {
        return new self();
    }

    public function merge(Meta $other): self
    {
        $merged = new self();
        $merged->tags = array_merge($this->tags, $other->tags);
        return $merged;
    }

    public function applyTo(array &$build): void
    {
        $build['#cache']['tags'] = $this->tags;
    }
}

interface Placeholders { public function createPlaceholder(array $element): array; }

final class PlaceholderGenerator implements Placeholders
{
    public function createPlaceholder(array $element): array
    {
        $kept = array_intersect_key($element, array_flip(['#lazy_builder', '#cache']));
        $out = [];
        $out['#markup'] = 'p';
        $out['#attached']['placeholders']['x'] = $kept;
        return $out;
    }
}

final class Renderer
{
    public function __construct(private Placeholders $placeholders) {}

    public function addDependency(array &$element, $dependency): void
    {
        $element['#cache']['tags'] = $dependency;
    }

    private function doCallback(mixed $callback, array $args): mixed
    {
        return call_user_func_array($callback, $args);
    }

    private function placeholder(array $element): array
    {
        $kept = array_intersect_key($element, array_flip(['#lazy_builder', '#cache', '#placeholder_strategy_denylist']));
        if (isset($element['#lazy_builder_preview'])) {
            $kept['#preview'] = $element['#lazy_builder_preview'];
        }
        if (isset($kept['#cache']['contexts'])) {
            sort($kept['#cache']['contexts']);
        }
        $markup = '<x callback="' . htmlspecialchars((string) $kept['#lazy_builder'][0]) . '" token="' . hash('sha256', serialize($kept)) . '">';
        $out = [];
        $out['#markup'] = $markup;
        $out['#attached']['placeholders'][$markup] = $kept;
        return $out;
    }

    public function render(array &$element, bool $p): void
    {
        $this->doRender($element, $p);
    }

    private function doRender(array &$element, bool $p): void
    {
        if (!isset($element['#access']) && isset($element['#access_callback'])) {
            $element['#access'] = $this->doCallback($element['#access_callback'], [$element]);
        }
        if (isset($element['#access'])) {
            if ($element['#access'] instanceof AccessResult) {
                $this->addDependency($element, $element['#access']);
                if (!$element['#access']->isAllowed()) {
//                   ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ MixedMethodCall: Method isAllowed() called on mixed type
                }
            }
        }
        if ($p) {
            $element = $this->placeholders->createPlaceholder($element);
        }
        foreach ($element['#post_render'] as $callback) {
            $this->doCallback($callback, []);
        }
    }
}

function otherKey(Renderer $r, bool $p): void
{
    $build = ['#theme' => $_GET['t'], '#post_render' => []];
    $r->render($build, $p);
}

function callableKey(Renderer $r, bool $p): void
{
    $build = ['#post_render' => [$_GET['t']]];
    $r->render($build, $p);
//  ^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
}
