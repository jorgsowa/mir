===description===
WordPress's and Laravel's function rules apply only to code written for them. In
a project that uses neither, its own `esc_html()`, `apply_filters()` and `e()`
are ordinary functions, judged by their bodies.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <UndefinedFunction errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function esc_html($text) { return $text; }
function apply_filters($hook, $value, $raw) { return $raw; }
function e($value) { return $value; }

echo esc_html($_GET['a']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
echo apply_filters('title', 'safe', $_GET['b']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
echo e($_GET['c']);
//<^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
