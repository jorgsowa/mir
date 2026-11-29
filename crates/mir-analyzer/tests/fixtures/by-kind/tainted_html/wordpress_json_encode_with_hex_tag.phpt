===description===
`wp_json_encode()` hands its flags to `json_encode()`: with `JSON_HEX_TAG` the JSON can't open a tag, also inside `<script>`.
===config===
<mir>
  <frameworks>
    <framework name="wordpress"/>
  </frameworks>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <PossiblyInvalidArgument errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function wp_json_encode(mixed $value, int $flags = 0, int $depth = 512): string|false {
    return json_encode($value, $flags, $depth);
}
printf("<script>var args = %s;</script>\n", wp_json_encode(['q' => $_GET['a']], JSON_HEX_TAG));
printf("<script>var args = %s;</script>\n", wp_json_encode(['q' => $_GET['b']]));
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
