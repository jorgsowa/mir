===description===
In script scope `$GLOBALS['x'] = ...` writes the variable `$x`, so a later read of `$x` is
defined. Inside a function the entry is still only the global.
===config===
<mir>
  <issueHandlers>
    <MixedAssignment errorLevel="suppress"/>
    <MixedPropertyAssignment errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class Query {
    public bool $is_404 = true;
}

unset($wp_query);
$GLOBALS['wp_query'] = new Query();
$wp_query->is_404 = false;

function local(): void {
    $GLOBALS['other'] = new Query();
    $other->is_404 = false;
//  ^^^^^^ UndefinedVariable: Variable $other is not defined
}
