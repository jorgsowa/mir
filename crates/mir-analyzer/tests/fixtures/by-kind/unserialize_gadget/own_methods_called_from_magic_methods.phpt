===description===
A method the class's `__destruct()` calls on `$this` runs on an unserialized object too,
so its call on an untyped property is a pivot (Yii's `BatchQueryResult::reset()`,
CVE-2020-15148). A class whose `__wakeup()` throws can't be unserialized, and a method
no magic method reaches isn't reported.
===config===
<mir>
  <issueHandlers>
    <UnserializeGadget errorLevel="warning"/>
  </issueHandlers>
</mir>
===file===
<?php
interface Reader {
    public function close(): void;
}

final class BatchResult {
    /** @var Reader|null */
    private $reader;

    public function __destruct() {
        $this->reset();
    }

    public function reset(): void {
        if ($this->reader !== null) {
            $this->reader->close();
//          ^^^^^^^^^^^^^^^^^^^^^^ UnserializeGadget: BatchResult::reset() makes a call an unserialized object controls: a dangerous call on its property, a method of any class, or any function
        }
    }
}

final class GuardedBatchResult {
    /** @var Reader|null */
    private $reader;

    public function __destruct() {
        $this->reset();
    }

    public function reset(): void {
        if ($this->reader !== null) {
            $this->reader->close();
        }
    }

    public function __wakeup() {
        throw new \BadMethodCallException('Cannot unserialize ' . __CLASS__);
    }
}

final class Unreached {
    /** @var Reader|null */
    private $reader;

    public function close(): void {
        $this->reader?->close();
    }
}
