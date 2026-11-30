===description===
A core block type fetched by name renders through its `render_block_core_*()` callback, so
`$block->render($attributes)` returns what that callback returns for those attributes: a
callback using an attribute only as a lookup key returns no client data, one echoing it does.
===config===
<mir>
  <frameworks>
    <framework name="wordpress"/>
  </frameworks>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <MixedArrayOffset errorLevel="suppress"/>
    <PossiblyNullMethodCall errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class WP_Block_Type {
    /** @var callable */
    public $render_callback;
    public function render(array $attributes = [], string $content = ''): string {
        return (string) call_user_func($this->render_callback, $attributes, $content);
    }
}

final class WP_Block_Type_Registry {
    public static function get_instance(): self { return new self(); }
    public function get_registered(string $name): ?WP_Block_Type { return null; }
}

function render_block_core_legacy_widget(array $attributes): string {
    $known = ['search' => 'Search', 'text' => 'Text'];
    return $known[$attributes['idBase']] ?? '';
}

function render_block_core_echo(array $attributes): string {
    return '<p>' . $attributes['text'] . '</p>';
}

function preview(): void {
    $block = WP_Block_Type_Registry::get_instance()->get_registered('core/legacy-widget');
    echo $block->render(['idBase' => $_GET['id']]);
}

function echoed(): void {
    $block = WP_Block_Type_Registry::get_instance()->get_registered('core/echo');
    echo $block->render(['text' => $_GET['t']]);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
