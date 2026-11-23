===description===
A literal key read from an array parameter (`$options['transport']`) stands for that element of
the argument, so only its taint reaches the callee's sinks through it: a tainted `headers` entry
doesn't reach the sink a `transport` entry feeds. The element comes from a literal array argument,
or from a variable whose keys are tracked (also through `+=` of a literal array), or from the
caller's own parameter passed on whole; any other argument counts whole.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function fetch(string $url, array $options = []): void {
    if (!empty($options['transport'])) {
        $transport = $options['transport'];
        new $transport($url);
    }
    readfile($options['filename'] ?? '/tmp/response');
}

function fallbackCandidates(array $context): void {
    $hook = 'fallback_' . $context['operation'];
    $hook($context['data']);
}

function translate(object $entity, array $context = []): void {
    $context['data'] = $entity;
    $context += ['operation' => 'entity_view'];
    fallbackCandidates($context);
}

function requests(): void {
    fetch('https://example.com/', ['headers' => $_GET['h']]);
    fetch('https://example.com/', ['transport' => $_GET['t']]);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
    $options = ['filename' => $_GET['f'], 'timeout' => 5];
    fetch('https://example.com/', $options);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    translate($_GET['entity']);
    fallbackCandidates(['operation' => $_GET['op'], 'data' => null]);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
}

function forwards(string $url, array $options): void {
    fetch($url, $options);
}

function forwarded(): void {
    forwards('https://example.com/', ['timeout' => $_GET['t']]);
    forwards('https://example.com/', ['transport' => $_GET['t']]);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
}

function wholeArgument(array $all): void {
    fetch('https://example.com/', $all);
}
wholeArgument($_POST);
//<^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
//<^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
