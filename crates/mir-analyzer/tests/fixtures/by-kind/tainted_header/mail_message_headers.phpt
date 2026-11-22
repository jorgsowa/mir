===description===
A recipient, sender or subject from the request reaches a mail header, where a line
break starts a new header or SMTP command: Symfony Mime's `Email` methods and
`new Address()`, and Laravel's `Message`. A value checked for line breaks is safe.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\Mime {
    class Address {
        public function __construct(string $address, string $name = '') {}
    }
    class Email {
        public function to(Address|string ...$addresses): static { return $this; }
        public function subject(string $subject): static { return $this; }
    }
}

namespace Illuminate\Mail {
    class Message {
        public function replyTo(string|array $address, ?string $name = null): static { return $this; }
    }
}

namespace App {
    use Illuminate\Mail\Message;
    use Symfony\Component\Mime\{Address, Email};

    function contact(Email $email, Message $message): void {
        $email->to((string) $_POST['email']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
        $email->subject('Contact: ' . $_POST['subject']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
        $address = new Address((string) $_POST['email']);
//                 ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
        $message->replyTo((string) $_POST['email'], (string) $_POST['name']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
    }

    function checked(Email $email): void {
        $to = (string) $_POST['email'];
        if (preg_match('/[\r\n]/', $to)) {
            return;
        }
        $email->to($to);
    }
}
