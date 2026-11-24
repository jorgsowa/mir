===description===
An empty `<frameworks/>` applies no framework's function rules even where the
code looks written for one: here the `add_action()` handler is not checked.
===config===
<mir>
  <frameworks/>
  <issueHandlers>
    <MissingAuthorizationCheck errorLevel="warning"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <UndefinedFunction errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function save(): void {
    update_option('x', $_POST['x']);
}
add_action('wp_ajax_save', 'save');
