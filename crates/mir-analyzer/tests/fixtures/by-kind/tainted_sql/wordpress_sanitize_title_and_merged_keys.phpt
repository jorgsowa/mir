===description===
`sanitize_title()` and `sanitize_title_for_query()` leave a slug safe for everything but callables,
but `sanitize_title()` returns its fallback unchanged when the title sanitizes to ''. The keys of
`array_merge()` and `+` are the keys of their operands, so literal keys stay untainted while
tainted values or tainted keys still are.
===config===
<mir>
  <frameworks>
    <framework name="wordpress"/>
  </frameworks>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function sanitize_title($title, $fallback_title = '', $context = 'save') { return $title === '' ? $fallback_title : $title; }
function sanitize_title_for_query($title) { return sanitize_title($title, '', 'query'); }

function slugs(mysqli $db): void {
    $db->query("SELECT * FROM t WHERE slug = '" . sanitize_title($_GET['name']) . "'");
    $db->query("SELECT * FROM t WHERE slug = '" . sanitize_title_for_query($_GET['name']) . "'");
    $db->query("SELECT * FROM t WHERE slug = '" . sanitize_title('', $_GET['name']) . "'");
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}

function mergedKeys(mysqli $db): void {
    $defaults = ['siteurl' => 'http://' . $_SERVER['HTTP_HOST'], 'home' => 'x'];
    $merged = array_merge($defaults, ['blogname' => $_GET['name']]);
    $db->query("SELECT " . implode(',', array_keys($merged)));
    $db->query("SELECT " . implode(',', array_keys($defaults + ['blogname' => 1])));
    $db->query("SELECT " . implode(',', $merged));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    $request = array_merge($defaults, (array) $_GET['options']);
    $db->query("SELECT " . implode(',', array_keys($request)));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}
