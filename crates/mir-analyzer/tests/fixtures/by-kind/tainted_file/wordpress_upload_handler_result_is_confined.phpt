===description===
`wp_handle_upload()` and `wp_handle_sideload()` move PHP's temporary file into the uploads
directory under a sanitized name with an allowed extension: the client picks neither the
`tmp_name` they read nor the path they return. The client's original name still reports.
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
  </issueHandlers>
</mir>
===file===
<?php
function wp_handle_upload(array $file, array|false $overrides = false): array {
    $type = mime_content_type($file['tmp_name']);
    return ['file' => '/uploads/' . $file['name'], 'type' => $type];
}

function wp_handle_sideload(array $file, array|false $overrides = false): array {
    return wp_handle_upload($file, $overrides);
}

function upload(): void {
    $result = wp_handle_upload($_FILES['f']);
    unlink($result['file']);
}

function sideload(): void {
    $result = wp_handle_sideload($_FILES['f']);
    echo file_get_contents($result['file']);
}

function original_name(): void {
    unlink('/uploads/' . $_FILES['f']['name']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
}
