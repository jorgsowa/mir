===description===
A by-reference argument of the program's own function holds what the callee's summary says it
writes: its own value, or what the body assigns it. Other arguments of the same call don't flow
into it, and when the callee writes nothing new the variable keeps the taint of each of its keys.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function normalize(&$url, &$headers, &$options) {
    if (empty($options['hooks'])) {
        $options['hooks'] = 'default_hooks';
    }
}

class Client {
    protected static function setDefaults(&$url, &$headers, &$options) {
    }

    public static function request($url, $headers = [], $options = []) {
        self::setDefaults($url, $headers, $options);
        $transport = $options['transport'];
        return new $transport();
    }
}

function send($url, $headers = [], $options = []) {
    normalize($url, $headers, $options);
    $transport = $options['transport'];
    return new $transport();
}

send('https://example.com/', $_GET['headers']);
Client::request('https://example.com/', $_GET['headers']);
send('https://example.com/', [], ['transport' => $_GET['t']]);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
