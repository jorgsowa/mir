===description===
A `realpath()` result checked to start with a fixed directory stays inside it, also when both
sides go through `wp_normalize_path()`, which only rewrites separators.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function wp_normalize_path(string $path): string {
    return str_replace('\\', '/', $path);
}

function trailingslashit(string $value): string {
    return rtrim($value, '/\\') . '/';
}

function template(string $slug): string {
    $file = realpath('/themes/' . $slug . '.html');
    $root = realpath('/themes');
    if (false !== $file && false !== $root
        && str_starts_with(wp_normalize_path($file), trailingslashit(wp_normalize_path($root)))) {
        return (string) file_get_contents($file);
    }
    return '';
}

function unchecked(string $slug): string {
    $file = realpath('/themes/' . $slug . '.html');
    if (false !== $file && str_starts_with(wp_normalize_path($file), '')) {
        return (string) file_get_contents($file);
    }
    return '';
}

template($_GET['a']);
unchecked($_GET['a']);
//<^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
