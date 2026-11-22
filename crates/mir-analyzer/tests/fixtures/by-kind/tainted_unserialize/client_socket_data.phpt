===description===
Data read from a socket a remote client connected or sent to is client input, like
a request: `fread()`, `fgets()` or `stream_socket_recvfrom()` on a
`stream_socket_accept()`, `socket_accept()` or `stream_socket_server()` socket.
A file opened with `fopen()` isn't.
===config===
<mir>
  <issueHandlers>
    <PossiblyFalseArgument errorLevel="suppress"/>
    <PossiblyInvalidArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function serve(): void {
    $server = stream_socket_server('tcp://0.0.0.0:9911');
    $conn = stream_socket_accept($server);
    $message = fgets($conn);
    $value = unserialize(base64_decode((string) $message));
//           ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
}

function datagram(): void {
    $server = stream_socket_server('udp://0.0.0.0:9911', $errno, $errstr, STREAM_SERVER_BIND);
    $payload = stream_socket_recvfrom($server, 4096);
    $value = unserialize((string) $payload);
//           ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
}

function rawSocket(Socket $listener): void {
    $client = socket_accept($listener);
    $line = socket_read($client, 1024);
    $value = unserialize((string) $line);
//           ^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
}

function file(): void {
    $handle = fopen('/var/cache/app/state.bin', 'r');
    $value = unserialize((string) fread($handle, 4096));
}
