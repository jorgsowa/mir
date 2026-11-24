===description===
A function that returns source data only while a parameter is truthy (`if (!$api) { return
$defaults; }`) doesn't hand it to callers that pass a falsy value or whose falsy default applies,
typed or not. Callers passing a truthy value or relying on a truthy default still get it.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
    <MixedInferredReturnType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function features($api = true) {
    if (!$api || !function_exists('curl_init')) {
        return 'Subject';
    }
    return $_GET['features'];
}
function label(string $text, $translate = false) {
    if (!$translate) {
        return 'Label';
    }
    return $text;
}
function cached(): void {
    echo features(false);
    echo features(0);
    echo label($_GET['text']);
}
function fetched(): void {
    echo features();
//  ^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo features(true);
//  ^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo label($_GET['text'], 'yes');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
