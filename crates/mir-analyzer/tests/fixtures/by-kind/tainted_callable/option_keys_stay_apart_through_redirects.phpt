===description===
An options array keeps each key's taint apart through a function that reads more keys than
there are label slots, writes some keys on one branch only, and passes the array back to its
caller recursively: a tainted `useragent` option doesn't reach the sink the `transport` option
feeds, while a tainted `transport` still does.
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
final class Client {
    public static function request($url, $headers = [], $data = [], $type = 'GET', $options = []) {
        if (empty($options['type'])) {
            $options['type'] = $type;
        }
        $options = array_merge(['transport' => null, 'redirected' => 0, 'redirects' => 3], $options);
        $transport = $options['transport'];
        $handler = new $transport();
        return self::parse($handler->send($url), $url, $headers, $data, $options);
    }

    private static function parse($response, $url, $headers, $data, $options) {
//                                           ^^^^ UnusedParam: Parameter $url is never used
        $timeout = $options['timeout'];
        $agent = $options['useragent'];
        $proxy = $options['proxy'];
        $hooks = $options['hooks'];
        if ($response->status === 303) {
//          ^^^^^^^^^^^^^^^^^ MixedPropertyFetch: Property $status fetched on mixed type
            $options['type'] = 'GET';
        }
        if ($options['redirected'] < $options['redirects']) {
            $options['redirected']++;
            return self::request($response->location, $headers, $data, $options['type'], $options);
//                               ^^^^^^^^^^^^^^^^^^^ MixedPropertyFetch: Property $location fetched on mixed type
        }
        $response->meta = [$timeout, $agent, $proxy, $hooks];
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ MixedPropertyAssignment: Property $meta assigned on mixed type
        return $response;
    }
}

function calls(): void {
    Client::request('https://example.com/', [], [], 'GET', ['useragent' => $_SERVER['HTTP_USER_AGENT']]);
    Client::request('https://example.com/', [], [], 'GET', ['transport' => $_GET['t']]);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
}
