===description===
WordPress is detected from code written for it, such as the `ABSPATH` guard of a
plugin file, so its escaping functions sanitize without any configuration.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <UndefinedFunction errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
defined('ABSPATH') || exit;

echo esc_html($_GET['a']);
echo $_GET['b'];
//<^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
