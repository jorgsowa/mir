===description===
A generic class written without type arguments binds the templates it would fill to mixed, so another branch's literal shape doesn't become the whole binding.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MissingClosureParamType errorLevel="suppress"/>
    <MissingClosureReturnType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
/**
 * @template TKey of array-key
 * @template TValue
 */
final class Coll {
    /** @param array<TKey, TValue> $items */
    public function __construct(public array $items = []) {}
    /**
     * @template TFlatKey of array-key
     * @template TFlatValue
     * @param callable(TValue): (Coll<TFlatKey, TFlatValue>|array<TFlatKey, TFlatValue>) $callback
     * @return Coll<TFlatKey, TFlatValue>
     */
    public function flatMap(callable $callback): Coll { return new Coll(); }
    /** @param TValue $value */
    public function push($value): void {}
}

/** @return Coll */
function untyped(): Coll { return new Coll(); }

/** @param Coll<int, string> $c */
function f(Coll $c, bool $b): void {
    $c->flatMap(fn ($item) => $b ? [['url' => null]] : untyped())->push(['url' => 'x', 'page' => 1]);
    $c->flatMap(fn ($item) => [['url' => null]])->push(['url' => 'x']);
//                                                     ^^^^^^^^^^^^^^ InvalidArgument: Argument $value of push() expects 'array{'url': null}', got 'array{'url': "x"}'
}
