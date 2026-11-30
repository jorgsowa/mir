===description===
A WordPress HTTP API response from a URL whose origin the client can't choose is that server's
data, as `file_get_contents()` returns its file's data: request data in the query doesn't flow
into the response. A client-chosen URL's response still carries the client's taint.
===config===
<mir>
  <frameworks>
    <framework name="wordpress"/>
  </frameworks>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <MixedPropertyFetch errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function wp_remote_get(string $url, array $args = []): array {
    return ['body' => $url];
}

function wp_remote_retrieve_body(array $response): string {
    return (string) $response['body'];
}

function theme_slug(): void {
    $response = wp_remote_get('https://api.wordpress.org/themes/info/?slug=' . urlencode((string) $_GET['s']));
    $info = json_decode(wp_remote_retrieve_body($response));
    unlink('/themes/' . $info->slug);
}

function proxied(): void {
    $response = wp_remote_get((string) $_GET['url']);
    unlink('/themes/' . wp_remote_retrieve_body($response));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
}
