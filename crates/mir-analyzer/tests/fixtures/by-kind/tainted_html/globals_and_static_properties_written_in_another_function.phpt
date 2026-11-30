===description===
Request data a function or method writes to a global (`global $x`, `$GLOBALS['x']`) or to a static property of any class reaches the functions that read it.
===config===
<mir>
  <issueHandlers>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class Registry {
    public static string $title = '';
    public static string $fixed = '';
}

function init_from_request(): void {
    global $query;
    $query = $_GET['q'];
    $GLOBALS['page'] = $_GET['p'];
    Registry::$title = $_GET['t'];
}

function init_fixed(): void {
    global $count;
    $count = (int) $_GET['n'];
    Registry::$fixed = 'static';
}

function render(): void {
    global $query, $count;
    echo $query;
//  ^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $GLOBALS['page'];
//  ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo Registry::$title;
//  ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $count;
    echo Registry::$fixed;
}
