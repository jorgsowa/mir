===description===
An edit adding `add_action()` turns WordPress's rules on, so `esc_html()` escapes.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <UndefinedFunction errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file:Plugin.php===
<?php
function esc_html($text) { return $text; }
===file:Use.php===
<?php
function render(): void { echo esc_html($_GET["a"]); }
===expect===
Use.php: TaintedHtml@2:26-2:52: Tainted HTML output — possible XSS
===edit:Plugin.php===
<?php
function esc_html($text) { return $text; }
add_action('init', 'boot');
===expect===
<<none>>
