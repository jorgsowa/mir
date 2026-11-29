===description===
A small bounded int range fits a union listing each of its values, including class constants
===file===
<?php
class Installer {
    const ERROR_GENERIC = 1;
    const ERROR_SOLVER = 2;
    const ERROR_LOCK = 4;

    /** @return self::ERROR_* */
    function fromMax(int $code): int {
        if ($code === 2) {
            return max(self::ERROR_GENERIC, $code);
        }
        return self::ERROR_GENERIC;
    }

    /**
     * @param int<1, 2> $n
     * @return 1|2|4
     */
    function wholeRange(int $n): int {
        return $n;
    }

    /**
     * @param int<1, 3> $n
     * @return 1|2|4
     */
    function missingValue(int $n): int {
        return $n;
//      ^^^^^^^^^^ InvalidReturnType: Return type 'int<1, 3>' is not compatible with declared '1|2|4'
    }
}
