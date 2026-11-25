===description===
Symfony Mime, which Laravel's mailer builds on, strips line breaks from address names,
rejects addresses holding control characters and encodes them in a subject, so request
data in a recipient, sender or subject can't start a new header.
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
        public function subject(string $subject): static { return $this; }
    }
}

namespace App {
    use Illuminate\Mail\Message;
    use Symfony\Component\Mime\{Address, Email};

    function contact(Email $email, Message $message): void {
        $email->to((string) $_POST['email']);
        $email->subject('Contact: ' . $_POST['subject']);
        $address = new Address((string) $_POST['email'], (string) $_POST['name']);
        $message->replyTo((string) $_POST['email'], (string) $_POST['name']);
        $message->subject((string) $_POST['subject']);
    }
}
