===description===
A helper returning `true` only when a parameter is in a list guards the argument, also when the
parameter is taken by reference. A list parameter defaulting to `[]` and replaced by a static
property's literal list counts when the call passes a literal list or none. An
`if ($flag) { return false; }` after the strict check makes the guard hold only for calls
passing a truthy literal flag: the looser checks after it accept more (phpMyAdmin's
`checkPageValidity()`, CVE-2018-12613).
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class Core {
    public static $goto_whitelist = ['db_sql.php', 'index.php', 'tbl_sql.php'];
    public static function checkPageValidity(&$page, array $whitelist = [], $include = false)
    {
        if (empty($whitelist)) {
            $whitelist = self::$goto_whitelist;
        }
        if (! isset($page) || !is_string($page)) {
            return false;
        }
        if (in_array($page, $whitelist)) {
            return true;
        }
        if ($include) {
            return false;
        }
        $_page = mb_substr($page, 0, mb_strpos($page . '?', '?'));
//                                   ^^^^^^^^^^^^^^^^^^^^^^^^^^^ PossiblyInvalidArgument: Argument $length of mb_substr() expects 'int|null', possibly different type 'int<0, max>|false' provided
        if (in_array($_page, $whitelist)) {
            return true;
        }
        return false;
    }
}
if (Core::checkPageValidity($_REQUEST['a'], [], true)) { include $_REQUEST['a']; }
if (Core::checkPageValidity($_REQUEST['b'], [], false)) { include $_REQUEST['b']; }
//                                                        ^^^^^^^^^^^^^^^^^^^^^^ TaintedInclude: Tainted include path — possible file inclusion
if (Core::checkPageValidity($_REQUEST['c'])) { include $_REQUEST['c']; }
//                                             ^^^^^^^^^^^^^^^^^^^^^^ TaintedInclude: Tainted include path — possible file inclusion
if (Core::checkPageValidity($_REQUEST['d'], $_GET['list'], true)) { include $_REQUEST['d']; }
//                                                                  ^^^^^^^^^^^^^^^^^^^^^^ TaintedInclude: Tainted include path — possible file inclusion
if (Core::checkPageValidity($_REQUEST['e'], ['x.php'], true)) { include $_REQUEST['e']; }

function isAllowed(&$name)
{
    if (in_array($name, ['a.php', 'b.php'])) {
        return true;
    }
    return false;
}
if (isAllowed($_GET['f'])) { include $_GET['f']; }
