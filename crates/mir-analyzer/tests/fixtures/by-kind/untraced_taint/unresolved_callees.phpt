===description===
Opt-in. Tainted data passed to a call the analyzer can't resolve: a method on an
untyped receiver, an unknown class or one only `__call()` answers, a callable or
class chosen at runtime, or an undefined function. No sink or callee summary is
checked there, so the reason names where the type was lost. A blind spot is
reported once per function, at its first call.
===config===
<mir>
  <issueHandlers>
    <UntracedTaint errorLevel="warning"/>
    <UndefinedFunction errorLevel="suppress"/>
    <UndefinedClass errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <MixedFunctionCall errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace App;

class Magic {
    public function __call(string $name, array $args): mixed { return null; }
}

class Repository {
    private $db;

    public function find(): void {
        $this->db->query('SELECT * FROM posts WHERE id = ' . $_GET['id']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $this->db->query(), which can't be resolved because property App\Repository::$db has no type, so the sinks behind it aren't checked
    }
}

function untyped_param($db): void {
    $db->query('SELECT * FROM posts WHERE id = ' . $_GET['id']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $db->query(), which can't be resolved because parameter $db has no type, so the sinks behind it aren't checked
}

function global_connection(): void {
    global $connection;
    $connection->exec($_POST['sql']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $connection->exec(), which can't be resolved because global $connection has no known type, so the sinks behind it aren't checked
}

function callback($handler): void {
    $handler($_GET['name']);
//  ^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $handler(), which can't be resolved because parameter $handler has no type, so the sinks behind it aren't checked
}

function named_at_runtime(string $function): void {
    $function($_GET['name']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $function(), which can't be resolved because the function name in $function is chosen at runtime, so the sinks behind it aren't checked
}

function missing_function(): void {
    send_mail($_POST['to']);
//  ^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to send_mail(), which can't be resolved because send_mail() is not defined in the analyzed code, so the sinks behind it aren't checked
}

function missing_class(): void {
    $mailer = new \Vendor\Mailer();
    $mailer->send($_POST['to']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $mailer->send(), which can't be resolved because class Vendor\Mailer is not defined in the analyzed code, so the sinks behind it aren't checked
    \Vendor\Mailer::queue($_POST['to']);
}

function magic(Magic $magic): void {
    $magic->anything($_GET['name']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $magic->anything(), which can't be resolved because App\Magic::anything() is answered by __call(), so the sinks behind it aren't checked
}

function class_string($class): void {
    $class::create($_GET['name']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $class::create(), which can't be resolved because parameter $class has no type, so the sinks behind it aren't checked
}

class Connection {
    private $handle;

    public function handle() {
        return $this->handle;
    }
}

function chained(Connection $connection): void {
    $connection->handle()->query($_GET['q']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $connection->handle()->query(), which can't be resolved because App\Connection::handle() has no return type, so the sinks behind it aren't checked
}

function once_per_receiver($db): void {
    $db->query($_GET['a']);
//  ^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $db->query(), which can't be resolved because parameter $db has no type, so the sinks behind it aren't checked
    $db->exec($_GET['b']);
}
