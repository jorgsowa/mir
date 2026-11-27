---
title: Error codes
description: All MIR error codes in numeric order, with links to per-issue pages.
sidebar:
  order: 1
---

Every issue mir emits carries a stable identifier of the form `MIR####`.
The code appears in CLI output and JSON/SARIF output:

```
src/x.php:12:4 error[MIR0005] UndefinedClass: Class Foo not found
```

Codes are organized into bands by category. Bands have headroom for growth;
once a code ships, it is **never reused** for a different issue. Renamed
issues keep their code.

## Bands

| Range         | Category                  |
|---------------|---------------------------|
| MIR0001–0099  | Undefined symbols         |
| MIR0100–0199  | Nullability               |
| MIR0200–0299  | Type mismatches           |
| MIR0300–0399  | Array / offset            |
| MIR0400–0499  | Redundancy                |
| MIR0500–0599  | Dead code                 |
| MIR0600–0699  | Readonly                  |
| MIR0700–0799  | Inheritance               |
| MIR0800–0899  | Security (taint)          |
| MIR0900–0999  | Generics                  |
| MIR1000–1099  | Deprecation / internal    |
| MIR1100–1199  | Missing types / docblocks |
| MIR1200–1299  | Mixed                     |
| MIR1300–1399  | Trait                     |
| MIR1400–1499  | Parse                     |
| MIR1500–1599  | Other                     |
| MIR1600–1699  | Attributes                |

## All codes

| Code     | Name                          | Page |
|----------|-------------------------------|------|
| MIR0001  | InvalidScope                  | [undefined/invalid-scope](../undefined/invalid-scope/) |
| MIR0002  | UndefinedVariable             | [undefined/undefined-variable](../undefined/undefined-variable/) |
| MIR0003  | UndefinedFunction             | [undefined/undefined-function](../undefined/undefined-function/) |
| MIR0004  | UndefinedMethod               | [undefined/undefined-method](../undefined/undefined-method/) |
| MIR0005  | UndefinedClass                | [undefined/undefined-class](../undefined/undefined-class/) |
| MIR0006  | UndefinedProperty             | [undefined/undefined-property](../undefined/undefined-property/) |
| MIR0007  | UndefinedConstant             | [undefined/undefined-constant](../undefined/undefined-constant/) |
| MIR0008  | PossiblyUndefinedVariable     | [undefined/possibly-undefined-variable](../undefined/possibly-undefined-variable/) |
| MIR0009  | UndefinedTrait                | [undefined/undefined-trait](../undefined/undefined-trait/) |
| MIR0010  | ParentNotFound                | [undefined/parent-not-found](../undefined/parent-not-found/) |
| MIR0011  | InaccessibleClassConstant     | [undefined/inaccessible-class-constant](../undefined/inaccessible-class-constant/) |
| MIR0012  | TraitConstantAccessedDirectly | [undefined/trait-constant-accessed-directly](../undefined/trait-constant-accessed-directly/) |
| MIR0013  | UndefinedTraitAliasMethod     | [undefined/undefined-trait-alias-method](../undefined/undefined-trait-alias-method/) |
| MIR0014  | InaccessibleProperty          | [undefined/inaccessible-property](../undefined/inaccessible-property/) |
| MIR0015  | PossiblyUndefinedMethod       | [undefined/possibly-undefined-method](../undefined/possibly-undefined-method/) |
| MIR0016  | InvalidDynamicProperty        | [undefined/invalid-dynamic-property](../undefined/invalid-dynamic-property/) |
| MIR0100  | NullArgument                  | [nullability/null-argument](../nullability/null-argument/) |
| MIR0101  | NullPropertyFetch             | [nullability/null-property-fetch](../nullability/null-property-fetch/) |
| MIR0102  | NullMethodCall                | [nullability/null-method-call](../nullability/null-method-call/) |
| MIR0103  | NullArrayAccess               | [nullability/null-array-access](../nullability/null-array-access/) |
| MIR0104  | PossiblyNullArgument          | [nullability/possibly-null-argument](../nullability/possibly-null-argument/) |
| MIR0105  | PossiblyInvalidArgument       | [nullability/possibly-invalid-argument](../nullability/possibly-invalid-argument/) |
| MIR0106  | PossiblyNullPropertyFetch     | [nullability/possibly-null-property-fetch](../nullability/possibly-null-property-fetch/) |
| MIR0107  | PossiblyNullMethodCall        | [nullability/possibly-null-method-call](../nullability/possibly-null-method-call/) |
| MIR0108  | PossiblyNullArrayAccess       | [nullability/possibly-null-array-access](../nullability/possibly-null-array-access/) |
| MIR0109  | NullableReturnStatement       | [nullability/nullable-return-statement](../nullability/nullable-return-statement/) |
| MIR0110  | LessSpecificReturnStatement   | [type-mismatches/less-specific-return-statement](../type-mismatches/less-specific-return-statement/) |
| MIR0200  | InvalidReturnType             | [type-mismatches/invalid-return-type](../type-mismatches/invalid-return-type/) |
| MIR0201  | InvalidArgument               | [type-mismatches/invalid-argument](../type-mismatches/invalid-argument/) |
| MIR0202  | TooFewArguments               | [type-mismatches/too-few-arguments](../type-mismatches/too-few-arguments/) |
| MIR0203  | TooManyArguments              | [type-mismatches/too-many-arguments](../type-mismatches/too-many-arguments/) |
| MIR0204  | InvalidNamedArgument          | [type-mismatches/invalid-named-argument](../type-mismatches/invalid-named-argument/) |
| MIR0205  | InvalidPassByReference        | [type-mismatches/invalid-pass-by-reference](../type-mismatches/invalid-pass-by-reference/) |
| MIR0206  | InvalidPropertyAssignment     | [type-mismatches/invalid-property-assignment](../type-mismatches/invalid-property-assignment/) |
| MIR0207  | InvalidCast                   | [type-mismatches/invalid-cast](../type-mismatches/invalid-cast/) |
| MIR0208  | InvalidOperand                | [type-mismatches/invalid-operand](../type-mismatches/invalid-operand/) |
| MIR0209  | MismatchingDocblockReturnType | [type-mismatches/mismatching-docblock-return-type](../type-mismatches/mismatching-docblock-return-type/) |
| MIR0210  | MismatchingDocblockParamType  | [type-mismatches/mismatching-docblock-param-type](../type-mismatches/mismatching-docblock-param-type/) |
| MIR0211  | InvalidStringClass            | [type-mismatches/invalid-string-class](../type-mismatches/invalid-string-class/) |
| MIR0212  | TypeCheckMismatch             | [type-mismatches/type-check-mismatch](../type-mismatches/type-check-mismatch/) |
| MIR0213  | PossiblyInvalidOperand        | [type-mismatches/possibly-invalid-operand](../type-mismatches/possibly-invalid-operand/) |
| MIR0214  | PossiblyNullOperand           | [type-mismatches/possibly-null-operand](../type-mismatches/possibly-null-operand/) |
| MIR0215  | InvalidStaticInvocation       | [type-mismatches/invalid-static-invocation](../type-mismatches/invalid-static-invocation/) |
| MIR0216  | NonStaticSelfCall             | [type-mismatches/non-static-self-call](../type-mismatches/non-static-self-call/) |
| MIR0217  | DirectConstructorCall         | [type-mismatches/direct-constructor-call](../type-mismatches/direct-constructor-call/) |
| MIR0218  | InvalidPropertyFetch          | [type-mismatches/invalid-property-fetch](../type-mismatches/invalid-property-fetch/) |
| MIR0219  | InvalidArrayAccess            | [type-mismatches/invalid-array-access](../type-mismatches/invalid-array-access/) |
| MIR0220  | InvalidArrayAssignment        | [type-mismatches/invalid-array-assignment](../type-mismatches/invalid-array-assignment/) |
| MIR0221  | Trace                         | [type-mismatches/trace](../type-mismatches/trace/) |
| MIR0222  | RawObjectIteration            | [type-mismatches/raw-object-iteration](../type-mismatches/raw-object-iteration/) |
| MIR0223  | PossiblyRawObjectIteration    | [type-mismatches/possibly-raw-object-iteration](../type-mismatches/possibly-raw-object-iteration/) |
| MIR0224  | InvalidNamedArguments         | [type-mismatches/invalid-named-arguments](../type-mismatches/invalid-named-arguments/) |
| MIR0225  | ArgumentTypeCoercion          | [type-mismatches/argument-type-coercion](../type-mismatches/argument-type-coercion/) |
| MIR0226  | PropertyTypeCoercion          | [type-mismatches/property-type-coercion](../type-mismatches/property-type-coercion/) |
| MIR0227  | PossiblyInvalidArrayAccess    | [type-mismatches/possibly-invalid-array-access](../type-mismatches/possibly-invalid-array-access/) |
| MIR0228  | NotAnInterface                | [type-mismatches/not-an-interface](../type-mismatches/not-an-interface/) |
| MIR0229  | DivisionByZero                | [type-mismatches/division-by-zero](../type-mismatches/division-by-zero/) |
| MIR0230  | InvalidMethodCall             | [type-mismatches/invalid-method-call](../type-mismatches/invalid-method-call/) |
| MIR0231  | InvalidUnpack                 | [type-mismatches/invalid-unpack](../type-mismatches/invalid-unpack/) |
| MIR0232  | PossiblyNullPropertyAssignmentValue | [type-mismatches/possibly-null-property-assignment-value](../type-mismatches/possibly-null-property-assignment-value/) |
| MIR0233  | PossiblyFalsePropertyAssignmentValue | [type-mismatches/possibly-false-property-assignment-value](../type-mismatches/possibly-false-property-assignment-value/) |
| MIR0234  | PossiblyInvalidPropertyAssignmentValue | [type-mismatches/possibly-invalid-property-assignment-value](../type-mismatches/possibly-invalid-property-assignment-value/) |
| MIR0235  | InvalidMemberName             | [type-mismatches/invalid-member-name](../type-mismatches/invalid-member-name/) |
| MIR0236  | NativeResourceType            | [type-mismatches/native-resource-type](../type-mismatches/native-resource-type/) |
| MIR0237  | InvalidGeneratorIteration     | [type-mismatches/invalid-generator-iteration](../type-mismatches/invalid-generator-iteration/) |
| MIR0238  | InvalidScalarArgument         | [type-mismatches/invalid-scalar-argument](../type-mismatches/invalid-scalar-argument/) |
| MIR0300  | InvalidArrayOffset            | [array/invalid-array-offset](../array/invalid-array-offset/) |
| MIR0301  | NonExistentArrayOffset        | [array/non-existent-array-offset](../array/non-existent-array-offset/) |
| MIR0302  | PossiblyInvalidArrayOffset    | [array/possibly-invalid-array-offset](../array/possibly-invalid-array-offset/) |
| MIR0303  | DuplicateArrayKey             | [array/duplicate-array-key](../array/duplicate-array-key/) |
| MIR0400  | RedundantCondition            | [redundancy/redundant-condition](../redundancy/redundant-condition/) |
| MIR0401  | RedundantCast                 | [redundancy/redundant-cast](../redundancy/redundant-cast/) |
| MIR0402  | UnnecessaryVarAnnotation      | [redundancy/unnecessary-var-annotation](../redundancy/unnecessary-var-annotation/) |
| MIR0403  | TypeDoesNotContainType        | [redundancy/type-does-not-contain-type](../redundancy/type-does-not-contain-type/) |
| MIR0404  | ParadoxicalCondition          | [redundancy/paradoxical-condition](../redundancy/paradoxical-condition/) |
| MIR0405  | UnhandledMatchCondition       | [redundancy/unhandled-match-condition](../redundancy/unhandled-match-condition/) |
| MIR0406  | DocblockTypeContradiction     | [redundancy/docblock-type-contradiction](../redundancy/docblock-type-contradiction/) |
| MIR0407  | UnevaluatedCode               | [redundancy/unevaluated-code](../redundancy/unevaluated-code/) |
| MIR0408  | ImpossibleIdenticalComparison | [redundancy/impossible-identical-comparison](../redundancy/impossible-identical-comparison/) |
| MIR0409  | ImpossibleLooseComparison     | [redundancy/impossible-loose-comparison](../redundancy/impossible-loose-comparison/) |
| MIR0500  | UnusedVariable                | [dead-code/unused-variable](../dead-code/unused-variable/) |
| MIR0501  | UnusedParam                   | [dead-code/unused-param](../dead-code/unused-param/) |
| MIR0502  | UnreachableCode               | [dead-code/unreachable-code](../dead-code/unreachable-code/) |
| MIR0503  | UnusedMethod                  | [dead-code/unused-method](../dead-code/unused-method/) |
| MIR0504  | UnusedProperty                | [dead-code/unused-property](../dead-code/unused-property/) |
| MIR0505  | UnusedFunction                | [dead-code/unused-function](../dead-code/unused-function/) |
| MIR0506  | UnusedForeachValue            | [dead-code/unused-foreach-value](../dead-code/unused-foreach-value/) |
| MIR0507  | UnusedClass                   | [dead-code/unused-class](../dead-code/unused-class/) |
| MIR0508  | UnusedSuppress                | [dead-code/unused-suppress](../dead-code/unused-suppress/) |
| MIR0509  | UnusedConstant                | [dead-code/unused-constant](../dead-code/unused-constant/) |
| MIR0600  | ReadonlyPropertyAssignment    | [other/readonly-property-assignment](../other/readonly-property-assignment/) |
| MIR0601  | ReadonlyPropertyAlreadyInitialized | [other/readonly-property-already-initialized](../other/readonly-property-already-initialized/) |
| MIR0700  | UnimplementedAbstractMethod   | [inheritance/unimplemented-abstract-method](../inheritance/unimplemented-abstract-method/) |
| MIR0701  | UnimplementedInterfaceMethod  | [inheritance/unimplemented-interface-method](../inheritance/unimplemented-interface-method/) |
| MIR0702  | MethodSignatureMismatch       | [inheritance/method-signature-mismatch](../inheritance/method-signature-mismatch/) |
| MIR0703  | OverriddenMethodAccess        | [inheritance/overridden-method-access](../inheritance/overridden-method-access/) |
| MIR0704  | InvalidExtendClass            | [inheritance/invalid-extend-class](../inheritance/invalid-extend-class/) |
| MIR0705  | FinalMethodOverridden         | [inheritance/final-method-overridden](../inheritance/final-method-overridden/) |
| MIR0706  | AbstractInstantiation         | [inheritance/abstract-instantiation](../inheritance/abstract-instantiation/) |
| MIR0707  | CircularInheritance           | [inheritance/circular-inheritance](../inheritance/circular-inheritance/) |
| MIR0708  | InvalidOverride               | [inheritance/invalid-override](../inheritance/invalid-override/) |
| MIR0709  | InterfaceInstantiation        | [inheritance/interface-instantiation](../inheritance/interface-instantiation/) |
| MIR0710  | OverriddenPropertyAccess      | [inheritance/overridden-property-access](../inheritance/overridden-property-access/) |
| MIR0711  | AbstractMethodCall            | [inheritance/abstract-method-call](../inheritance/abstract-method-call/) |
| MIR0712  | PropertyTypeRedeclarationMismatch | [inheritance/property-type-redeclaration-mismatch](../inheritance/property-type-redeclaration-mismatch/) |
| MIR0713  | BackedEnumCaseTypeMismatch    | [inheritance/backed-enum-case-type-mismatch](../inheritance/backed-enum-case-type-mismatch/) |
| MIR0714  | ReadonlyPropertyRedeclarationMismatch | [inheritance/readonly-property-redeclaration-mismatch](../inheritance/readonly-property-redeclaration-mismatch/) |
| MIR0715  | StaticPropertyRedeclarationMismatch | [inheritance/static-property-redeclaration-mismatch](../inheritance/static-property-redeclaration-mismatch/) |
| MIR0716  | ReadonlyClassExtendsMismatch  | [inheritance/readonly-class-extends-mismatch](../inheritance/readonly-class-extends-mismatch/) |
| MIR0717  | InvalidReadonlyPropertyDeclaration | [inheritance/invalid-readonly-property-declaration](../inheritance/invalid-readonly-property-declaration/) |
| MIR0718  | DuplicateEnumCaseValue        | [inheritance/duplicate-enum-case-value](../inheritance/duplicate-enum-case-value/) |
| MIR0719  | EnumInstantiation             | [inheritance/enum-instantiation](../inheritance/enum-instantiation/) |
| MIR0720  | TraitInstantiation            | [inheritance/trait-instantiation](../inheritance/trait-instantiation/) |
| MIR0721  | NonInvariantDocblockPropertyType | [inheritance/non-invariant-docblock-property-type](../inheritance/non-invariant-docblock-property-type/) |
| MIR0800  | TaintedInput                  | [security/tainted-input](../security/tainted-input/) |
| MIR0801  | TaintedHtml                   | [security/tainted-html](../security/tainted-html/) |
| MIR0802  | TaintedSql                    | [security/tainted-sql](../security/tainted-sql/) |
| MIR0803  | TaintedShell                  | [security/tainted-shell](../security/tainted-shell/) |
| MIR0804  | TaintedLlmPrompt              | [security/tainted-llm-prompt](../security/tainted-llm-prompt/) |
| MIR0805  | TaintedHeader                 | [security/tainted-header](../security/tainted-header/) |
| MIR0806  | TaintedCookie                 | [security/tainted-cookie](../security/tainted-cookie/) |
| MIR0807  | TaintedSsrf                   | [security/tainted-ssrf](../security/tainted-ssrf/) |
| MIR0808  | TaintedLdap                   | [security/tainted-ldap](../security/tainted-ldap/) |
| MIR0809  | TaintedXpath                  | [security/tainted-xpath](../security/tainted-xpath/) |
| MIR0810  | TaintedCallable               | [security/tainted-callable](../security/tainted-callable/) |
| MIR0811  | TaintedFile                   | [security/tainted-file](../security/tainted-file/) |
| MIR0812  | TaintedInclude                | [security/tainted-include](../security/tainted-include/) |
| MIR0813  | TaintedEval                   | [security/tainted-eval](../security/tainted-eval/) |
| MIR0814  | TaintedUnserialize            | [security/tainted-unserialize](../security/tainted-unserialize/) |
| MIR0815  | InsecurePasswordHash          | [security/insecure-password-hash](../security/insecure-password-hash/) |
| MIR0816  | WeakCryptography              | [security/weak-cryptography](../security/weak-cryptography/) |
| MIR0817  | InsecureSessionConfig         | [security/insecure-session-config](../security/insecure-session-config/) |
| MIR0818  | InsecureRandomness            | [security/insecure-randomness](../security/insecure-randomness/) |
| MIR0819  | TaintedXml                    | [security/tainted-xml](../security/tainted-xml/) |
| MIR0820  | UnsafeUnserialize             | [security/unsafe-unserialize](../security/unsafe-unserialize/) |
| MIR0821  | UnserializeGadget             | [security/unserialize-gadget](../security/unserialize-gadget/) |
| MIR0822  | MissingSensitiveParameter     | [security/missing-sensitive-parameter](../security/missing-sensitive-parameter/) |
| MIR0823  | TaintedMassAssignment         | [security/tainted-mass-assignment](../security/tainted-mass-assignment/) |
| MIR0824  | TaintedCommandArgument        | [security/tainted-command-argument](../security/tainted-command-argument/) |
| MIR0825  | QuotedShellEscape             | [security/quoted-shell-escape](../security/quoted-shell-escape/) |
| MIR0826  | UnrestrictedFileUpload        | [security/unrestricted-file-upload](../security/unrestricted-file-upload/) |
| MIR0827  | HostHeaderInjection           | [security/host-header-injection](../security/host-header-injection/) |
| MIR0828  | TaintedNoSql                  | [security/tainted-no-sql](../security/tainted-no-sql/) |
| MIR0829  | TaintedCsv                    | [security/tainted-csv](../security/tainted-csv/) |
| MIR0830  | TaintedLog                    | [security/tainted-log](../security/tainted-log/) |
| MIR0831  | ResourceExhaustion            | [security/resource-exhaustion](../security/resource-exhaustion/) |
| MIR0832  | SpoofableClientIp             | [security/spoofable-client-ip](../security/spoofable-client-ip/) |
| MIR0833  | CodeAfterRedirect             | [security/code-after-redirect](../security/code-after-redirect/) |
| MIR0834  | InsecureCheckResult           | [security/insecure-check-result](../security/insecure-check-result/) |
| MIR0835  | LdapAnonymousBind             | [security/ldap-anonymous-bind](../security/ldap-anonymous-bind/) |
| MIR0836  | InsecureFilePermissions       | [security/insecure-file-permissions](../security/insecure-file-permissions/) |
| MIR0837  | HardcodedCredential           | [security/hardcoded-credential](../security/hardcoded-credential/) |
| MIR0838  | InsecureCors                  | [security/insecure-cors](../security/insecure-cors/) |
| MIR0839  | PredictableSeed               | [security/predictable-seed](../security/predictable-seed/) |
| MIR0840  | ObfuscatedCode                | [security/obfuscated-code](../security/obfuscated-code/) |
| MIR0841  | InsecureTls                   | [security/insecure-tls](../security/insecure-tls/) |
| MIR0842  | TimingUnsafeComparison        | [security/timing-unsafe-comparison](../security/timing-unsafe-comparison/) |
| MIR0843  | TaintedRegex                  | [security/tainted-regex](../security/tainted-regex/) |
| MIR0844  | TaintedEnvironment            | [security/tainted-environment](../security/tainted-environment/) |
| MIR0845  | UnescapedLikeWildcard         | [security/unescaped-like-wildcard](../security/unescaped-like-wildcard/) |
| MIR0846  | UnquotedSqlEscape             | [security/unquoted-sql-escape](../security/unquoted-sql-escape/) |
| MIR0847  | InsufficientHtmlEscape        | [security/insufficient-html-escape](../security/insufficient-html-escape/) |
| MIR0848  | MissingAuthorizationCheck     | [security/missing-authorization-check](../security/missing-authorization-check/) |
| MIR0849  | UntracedTaint                 | [security/untraced-taint](../security/untraced-taint/) |
| MIR0900  | InvalidTemplateParam          | [generics/invalid-template-param](../generics/invalid-template-param/) |
| MIR0901  | ShadowedTemplateParam         | [generics/shadowed-template-param](../generics/shadowed-template-param/) |
| MIR0902  | IfThisIsMismatch              | [generics/if-this-is-mismatch](../generics/if-this-is-mismatch/) |
| MIR1000  | DeprecatedCall                | [other/deprecated-call](../other/deprecated-call/) |
| MIR1001  | DeprecatedMethodCall          | [other/deprecated-method-call](../other/deprecated-method-call/) |
| MIR1002  | DeprecatedMethod              | [other/deprecated-method](../other/deprecated-method/) |
| MIR1003  | DeprecatedClass               | [other/deprecated-class](../other/deprecated-class/) |
| MIR1004  | InternalMethod                | [other/internal-method](../other/internal-method/) |
| MIR1005  | DeprecatedProperty            | [other/deprecated-property](../other/deprecated-property/) |
| MIR1006  | DeprecatedInterface           | [other/deprecated-interface](../other/deprecated-interface/) |
| MIR1007  | DeprecatedTrait               | [other/deprecated-trait](../other/deprecated-trait/) |
| MIR1008  | DeprecatedConstant            | [other/deprecated-constant](../other/deprecated-constant/) |
| MIR1009  | WrongCaseFunction             | [other/wrong-case-function](../other/wrong-case-function/) |
| MIR1010  | WrongCaseMethod               | [other/wrong-case-method](../other/wrong-case-method/) |
| MIR1011  | WrongCaseClass                | [other/wrong-case-class](../other/wrong-case-class/) |
| MIR1012  | OptionalParameterBeforeRequired | [other/optional-parameter-before-required](../other/optional-parameter-before-required/) |
| MIR1013  | ImplicitlyNullableParameter   | [other/implicitly-nullable-parameter](../other/implicitly-nullable-parameter/) |
| MIR1014  | DynamicPropertyCreation       | [other/dynamic-property-creation](../other/dynamic-property-creation/) |
| MIR1015  | DeprecatedSyntax              | [other/deprecated-syntax](../other/deprecated-syntax/) |
| MIR1100  | MissingReturnType             | [other/missing-return-type](../other/missing-return-type/) |
| MIR1101  | MissingParamType              | [other/missing-param-type](../other/missing-param-type/) |
| MIR1102  | MissingThrowsDocblock         | [other/missing-throws-docblock](../other/missing-throws-docblock/) |
| MIR1103  | InvalidDocblock               | [other/invalid-docblock](../other/invalid-docblock/) |
| MIR1104  | MissingPropertyType           | [other/missing-property-type](../other/missing-property-type/) |
| MIR1105  | MissingClosureReturnType      | [other/missing-closure-return-type](../other/missing-closure-return-type/) |
| MIR1106  | UndefinedThrowsDocblock       | [other/undefined-throws-docblock](../other/undefined-throws-docblock/) |
| MIR1107  | InvalidDocblockType           | [other/invalid-docblock-type](../other/invalid-docblock-type/) |
| MIR1200  | MixedArgument                 | [other/mixed-argument](../other/mixed-argument/) |
| MIR1201  | MixedAssignment               | [other/mixed-assignment](../other/mixed-assignment/) |
| MIR1202  | MixedMethodCall               | [other/mixed-method-call](../other/mixed-method-call/) |
| MIR1203  | MixedPropertyFetch            | [other/mixed-property-fetch](../other/mixed-property-fetch/) |
| MIR1204  | MixedClone                    | [other/mixed-clone](../other/mixed-clone/) |
| MIR1205  | InvalidClone                  | [other/invalid-clone](../other/invalid-clone/) |
| MIR1206  | PossiblyInvalidClone          | [other/possibly-invalid-clone](../other/possibly-invalid-clone/) |
| MIR1207  | InvalidToString               | [other/invalid-to-string](../other/invalid-to-string/) |
| MIR1208  | MixedPropertyAssignment       | [other/mixed-property-assignment](../other/mixed-property-assignment/) |
| MIR1209  | MixedArrayAccess              | [other/mixed-array-access](../other/mixed-array-access/) |
| MIR1210  | MixedArrayOffset              | [other/mixed-array-offset](../other/mixed-array-offset/) |
| MIR1211  | MixedFunctionCall             | [other/mixed-function-call](../other/mixed-function-call/) |
| MIR1212  | MixedReturnStatement          | [other/mixed-return-statement](../other/mixed-return-statement/) |
| MIR1300  | InvalidTraitUse               | [other/invalid-trait-use](../other/invalid-trait-use/) |
| MIR1301  | ForbiddenCode                 | [other/forbidden-code](../other/forbidden-code/) |
| MIR1400  | ParseError                    | [other/parse-error](../other/parse-error/) |
| MIR1401  | CompileError                  | [other/compile-error](../other/compile-error/) |
| MIR1500  | InvalidThrow                  | [other/invalid-throw](../other/invalid-throw/) |
| MIR1501  | ImplicitToStringCast          | [other/implicit-to-string-cast](../other/implicit-to-string-cast/) |
| MIR1502  | ImplicitFloatToIntCast        | [other/implicit-float-to-int-cast](../other/implicit-float-to-int-cast/) |
| MIR1503  | InvalidCatch                  | [other/invalid-catch](../other/invalid-catch/) |
| MIR1504  | NoInterfaceProperties         | [other/no-interface-properties](../other/no-interface-properties/) |
| MIR1505  | UndefinedDocblockClass        | [other/undefined-docblock-class](../other/undefined-docblock-class/) |
| MIR1506  | UnsupportedReferenceUsage     | [other/unsupported-reference-usage](../other/unsupported-reference-usage/) |
| MIR1507  | MissingConstructor            | [other/missing-constructor](../other/missing-constructor/) |
| MIR1508  | UnreachableCatch              | [other/unreachable-catch](../other/unreachable-catch/) |
| MIR1509  | PluginIssue                   | [other/plugin-issue](../other/plugin-issue/) |
| MIR1510  | PropertyPossiblyUninitialized | [other/property-possibly-uninitialized](../other/property-possibly-uninitialized/) |
| MIR1511  | UseStatementHasNoEffect       | [other/use-statement-has-no-effect](../other/use-statement-has-no-effect/) |
| MIR1512  | PrivateFinalMethod            | [other/private-final-method](../other/private-final-method/) |
| MIR1513  | NonPublicMagicMethod          | [other/non-public-magic-method](../other/non-public-magic-method/) |
| MIR1514  | NoDiscardReturnIgnored        | [other/no-discard-return-ignored](../other/no-discard-return-ignored/) |
| MIR1515  | AnalyzerError                 | [other/analyzer-error](../other/analyzer-error/) |
| MIR1600  | InvalidAttribute              | [attributes/invalid-attribute](../attributes/invalid-attribute/) |
| MIR1601  | UndefinedAttributeClass       | [attributes/undefined-attribute-class](../attributes/undefined-attribute-class/) |
| MIR1602  | DuplicateClass                | [attributes/duplicate-class](../attributes/duplicate-class/) |
| MIR1603  | DuplicateInterface            | [attributes/duplicate-interface](../attributes/duplicate-interface/) |
| MIR1604  | DuplicateTrait                | [attributes/duplicate-trait](../attributes/duplicate-trait/) |
| MIR1605  | DuplicateEnum                 | [attributes/duplicate-enum](../attributes/duplicate-enum/) |
| MIR1606  | DuplicateFunction             | [attributes/duplicate-function](../attributes/duplicate-function/) |
| MIR1700  | ImpurePropertyAssignment      | [other/impure-property-assignment](../other/impure-property-assignment/) |
| MIR1701  | ImpureMethodCall              | [other/impure-method-call](../other/impure-method-call/) |
| MIR1702  | ImpureGlobalVariable          | [other/impure-global-variable](../other/impure-global-variable/) |
| MIR1703  | ImpureStaticVariable          | [other/impure-static-variable](../other/impure-static-variable/) |
| MIR1704  | ImpureFunctionCall            | [other/impure-function-call](../other/impure-function-call/) |
| MIR1705  | ImmutablePropertyModification | [other/immutable-property-modification](../other/immutable-property-modification/) |
| MIR1706  | ImpureStaticPropertyAssignment | [other/impure-static-property-assignment](../other/impure-static-property-assignment/) |
| MIR1707  | ImpureByRefAssignment         | [other/impure-by-ref-assignment](../other/impure-by-ref-assignment/) |
| MIR1708  | ImpureStaticPropertyAccess    | [other/impure-static-property-access](../other/impure-static-property-access/) |
