===description===
`apply_filters_ref_array()` returns what the callbacks make of the first element of its
argument list; the other elements, such as the query object passed by reference, are context.
===config===
<mir>
  <issueHandlers>
    <MixedMethodCall errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function apply_filters_ref_array($hook_name, $args) { return $args[0]; }

class Query {
    public $vars;
    public function __construct($vars) { $this->vars = $vars; }
    public function results() {
        $found = apply_filters_ref_array('pre_query', [null, &$this]);
        return $found;
    }
}

echo (new Query($_GET['q']))->results();
echo apply_filters_ref_array('title', [$_GET['t']]);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
