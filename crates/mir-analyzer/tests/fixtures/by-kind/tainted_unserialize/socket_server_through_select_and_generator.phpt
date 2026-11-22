===description===
A body that accepts client connections reads client data from its sockets even
when they pass through an array and `stream_select()`, and a generator yielding
those reads hands the data to its caller: a log server unserializing what clients
send.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <PossiblyFalseArgument errorLevel="suppress"/>
    <PossiblyInvalidArgument errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class LogServer {
    public function run(): void {
        $socket = stream_socket_server('tcp://0.0.0.0:9911', $errno, $errstr);
        foreach ($this->logs($socket) as $message) {
            $record = unserialize(base64_decode((string) $message));
//                    ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
        }
    }

    /** @param resource $socket */
    private function logs($socket): iterable {
        $sockets = [(int) $socket => $socket];
        $write = [];
        while (true) {
            $read = $sockets;
            stream_select($read, $write, $write, null);
            foreach ($read as $stream) {
                if ($socket === $stream) {
                    $stream = stream_socket_accept($socket);
                    $sockets[(int) $stream] = $stream;
                } else {
                    yield fgets($stream);
                }
            }
        }
    }
}

final class FileReader {
    /** @param resource $handle */
    public function load($handle): void {
        $record = unserialize((string) fgets($handle));
    }
}
