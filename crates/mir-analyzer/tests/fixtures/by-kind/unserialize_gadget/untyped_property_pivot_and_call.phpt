===description===
A magic method that runs on unserialized objects calling a method on a property
without a native type lets the payload put any object there and pivot the chain to
that class's method, as Drupal's `StorageComparer::$targetCacheStorage` and
`ViewExecutable::$query` did. `__call()` calling a function its method name picks
reaches any function. A natively typed property limits the call to that type.
===config===
<mir>
  <issueHandlers>
    <MixedMethodCall errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
    <UnserializeGadget errorLevel="warning"/>
  </issueHandlers>
</mir>
===file===
<?php
interface CacheBackend {
    public function deleteAll(): void;
}

final class StorageComparer {
    /** @var CacheBackend */
    protected $targetCacheStorage;

    public function __destruct() {
        $this->targetCacheStorage->deleteAll();
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UnserializeGadget: StorageComparer::__destruct() makes a call an unserialized object controls: a dangerous call on its property, a method of any class, or any function
    }
}

final class TypedComparer {
    public function __construct(protected CacheBackend $cache) {}

    public function __destruct() {
        $this->cache->deleteAll();
    }
}

final class ProceduralCall {
    public function __call(string $name, array $args): mixed {
        return ('\\' . $name)(...$args);
//             ^^^^^^^^^^^^^^^^^^^^^^^^ UnserializeGadget: ProceduralCall::__call() makes a call an unserialized object controls: a dangerous call on its property, a method of any class, or any function
    }
}

final class Service {
    /** @var CacheBackend */
    private $cache;

    public function clear(): void {
        $this->cache->deleteAll();
    }
}
