===description===
Once an edit drops the last `add_action()`, WordPress's rules stop applying: the project's
own `esc_html()` is judged by its body.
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
add_action('init', 'boot');
===file:Use.php===
<?php
function render(): void { echo esc_html($_GET["a"]); }
===expect===
<<none>>
===edit:Plugin.php===
<?php
function esc_html($text) { return $text; }
===expect===
Use.php: TaintedHtml@2:26-2:52: Tainted HTML output — possible XSS
