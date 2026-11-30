===description===
An include naming no file of the analyzed code, like an install's own `wp-config.php`, runs code
that may define any variable, so later reads aren't reported. Without one they still are.
===file===
<?php
function with_config(): void {
    require __DIR__ . '/wp-config.php';
    echo $table_prefix;
}

function without_config(): void {
    echo $table_prefix;
//       ^^^^^^^^^^^^^ UndefinedVariable: Variable $table_prefix is not defined
}
