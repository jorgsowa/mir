use super::*;
use mir_types::{Atomic, StringRefinement};

#[test]
fn parse_string() {
    let u = parse_type_string("string");
    assert_eq!(u.types.len(), 1);
    assert!(matches!(u.types[0], Atomic::TString));
}

#[test]
fn parse_nullable_string() {
    let u = parse_type_string("?string");
    assert!(u.is_nullable());
    assert!(u.contains(|t| matches!(t, Atomic::TString)));
}

#[test]
fn parse_union() {
    let u = parse_type_string("string|int|null");
    assert!(u.contains(|t| matches!(t, Atomic::TString)));
    assert!(u.contains(|t| matches!(t, Atomic::TInt)));
    assert!(u.is_nullable());
}

#[test]
fn parse_array_of_string() {
    let u = parse_type_string("array<string>");
    assert!(u.contains(|t| matches!(t, Atomic::TArray { .. })));
}

#[test]
fn parse_associative_array_is_distinct_non_list_array() {
    let u = parse_type_string("associative-array<string, int>");
    let Atomic::TIntersection { parts } = &u.types[0] else {
        panic!("expected intersection");
    };
    assert!(parts
        .iter()
        .any(|part| { part.contains(|t| matches!(t, Atomic::TArray { .. })) }));
    assert!(parts.iter().any(|part| {
        part.contains(|t| {
            matches!(
                t,
                Atomic::TKeyedArray {
                    properties,
                    is_open: true,
                    is_list: false,
                } if properties.is_empty()
            )
        })
    }));
}

#[test]
fn parse_arraylike_object_is_structural_intersection() {
    let u = parse_type_string("arraylike-object<string, int>");
    let Atomic::TIntersection { parts } = &u.types[0] else {
        panic!("expected intersection");
    };
    assert_eq!(parts.len(), 3);
    assert!(parts.iter().any(|part| {
        part.contains(|t| {
            matches!(
                t,
                Atomic::TNamedObject { fqcn, type_params }
                    if fqcn.as_ref() == "\\ArrayAccess" && type_params.len() == 2
            )
        })
    }));
    assert!(parts.iter().any(|part| {
        part.contains(|t| {
            matches!(
                t,
                Atomic::TNamedObject { fqcn, type_params }
                    if fqcn.as_ref() == "\\Countable" && type_params.is_empty()
            )
        })
    }));
    assert!(parts.iter().any(|part| {
        part.contains(|t| {
            matches!(
                t,
                Atomic::TNamedObject { fqcn, type_params }
                    if fqcn.as_ref() == "\\Traversable" && type_params.len() == 2
            )
        })
    }));
}

#[test]
fn parse_list_of_int() {
    let u = parse_type_string("list<int>");
    assert!(u.contains(|t| matches!(t, Atomic::TList { .. })));
}

#[test]
fn parse_bare_array_keys_on_array_key_not_mixed() {
    // A bare `array` keys on `array-key`: a `mixed` key would misrepresent
    // the PHP array-key domain (`int|string`) and defeat the
    // `array<mixed, mixed>` -> `array` display collapse.
    let u = parse_type_string("array");
    assert!(u.contains(|t| matches!(t, Atomic::TArray { key, .. } if key.is_array_key())));
}

#[test]
fn parse_bare_array_displays_as_bare_array() {
    let u = parse_type_string("array");
    assert_eq!(format!("{u}"), "array");
}

#[test]
fn parse_bare_associative_array_is_distinct_non_list_array() {
    let u = parse_type_string("associative-array");
    let Atomic::TIntersection { parts } = &u.types[0] else {
        panic!("expected intersection");
    };
    assert_eq!(parts.len(), 2);
}

#[test]
fn parse_bare_list_displays_as_bare_list() {
    let u = parse_type_string("list");
    assert_eq!(format!("{u}"), "list");
}

#[test]
fn parse_bare_iterable_keys_array_branch_on_array_key_not_mixed() {
    // Same regression class as bare `array`: `iterable`'s array branch used
    // to build its key as a literal `mixed` instead of the true array-key
    // domain (`int|string`).
    let u = parse_type_string("iterable");
    assert!(u.contains(|t| matches!(t, Atomic::TArray { key, .. } if key.is_array_key())));
}

#[test]
fn parse_iterable_with_one_param_keys_array_branch_on_array_key_not_mixed() {
    let u = parse_type_string("iterable<string>");
    assert!(u.contains(|t| matches!(t, Atomic::TArray { key, .. } if key.is_array_key())));
}

#[test]
fn parse_named_class() {
    let u = parse_type_string("Foo\\Bar");
    assert!(u.contains(
        |t| matches!(t, Atomic::TNamedObject { fqcn, .. } if fqcn.as_ref() == "Foo\\Bar")
    ));
}

#[test]
fn parse_docblock_param_return() {
    let doc = r#"/**
         * @param string $name
         * @param int $age
         * @return bool
         */"#;
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.params.len(), 2);
    assert!(parsed.return_type.is_some());
    let ret = parsed.return_type.unwrap();
    assert!(ret.contains(|t| matches!(t, Atomic::TBool)));
}

#[test]
fn parse_template() {
    let doc = "/** @template T of object */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.templates.len(), 1);
    assert_eq!(parsed.templates[0].0, "T");
    assert!(parsed.templates[0].1.is_some());
    assert_eq!(parsed.templates[0].2, Variance::Invariant);
}

#[test]
fn parse_template_covariant() {
    let doc = "/** @template-covariant T */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.templates.len(), 1);
    assert_eq!(parsed.templates[0].0, "T");
    assert_eq!(parsed.templates[0].2, Variance::Covariant);
}

#[test]
fn parse_template_contravariant() {
    let doc = "/** @template-contravariant T */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.templates.len(), 1);
    assert_eq!(parsed.templates[0].0, "T");
    assert_eq!(parsed.templates[0].2, Variance::Contravariant);
}

#[test]
fn parse_template_single_line_does_not_over_read() {
    // Single-line docblock: the @template body runs to the closing `*/`, so
    // the parser must not take `T @param T $x @return T` as the template name.
    let doc = "/** @template T @param T $x @return T */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.templates.len(), 1);
    assert_eq!(parsed.templates[0].0, "T");
    assert!(parsed.templates[0].1.is_none(), "expected no bound");
}

#[test]
fn parse_template_multiline_with_bound_still_works() {
    // E1 regression guard: a normal multi-line `@template T of Base` keeps name + bound.
    let doc = r#"/**
         * @template T of Base
         */"#;
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.templates.len(), 1);
    assert_eq!(parsed.templates[0].0, "T");
    let bound = parsed.templates[0].1.as_ref().expect("expected a bound");
    assert!(bound
        .contains(|t| matches!(t, Atomic::TNamedObject { fqcn, .. } if fqcn.as_ref() == "Base")));
}

#[test]
fn parse_template_extends_alias() {
    // `@template-extends` / `@phpstan-extends` route into `extends`.
    for tag in ["template-extends", "phpstan-extends"] {
        let doc = format!("/** @{tag} Base<User> */");
        let parsed = DocblockParser::parse(&doc);
        let extends = parsed
            .extends
            .first()
            .cloned()
            .unwrap_or_else(|| panic!("@{tag} should populate extends"));
        assert!(
            extends.contains(|t| matches!(
                t,
                Atomic::TNamedObject { fqcn, type_params }
                    if fqcn.as_ref() == "Base" && !type_params.is_empty()
            )),
            "@{tag} should produce a generic Base<User>"
        );
    }
}

#[test]
fn parse_template_implements_alias() {
    // `@template-implements` / `@phpstan-implements` route into `implements`.
    for tag in ["template-implements", "phpstan-implements"] {
        let doc = format!("/** @{tag} Iter<User> */");
        let parsed = DocblockParser::parse(&doc);
        assert_eq!(
            parsed.implements.len(),
            1,
            "@{tag} should populate implements"
        );
        assert!(
            parsed.implements[0].contains(|t| matches!(
                t,
                Atomic::TNamedObject { fqcn, type_params }
                    if fqcn.as_ref() == "Iter" && !type_params.is_empty()
            )),
            "@{tag} should produce a generic Iter<User>"
        );
    }
}

#[test]
fn parse_deprecated() {
    let doc = "/** @deprecated use newMethod() instead */";
    let parsed = DocblockParser::parse(doc);
    assert!(parsed.is_deprecated);
    assert_eq!(
        parsed.deprecated.as_deref(),
        Some("use newMethod() instead")
    );
}

#[test]
fn parse_since_plain() {
    let parsed = DocblockParser::parse("/** @since 8.0 */");
    assert_eq!(parsed.since.as_deref(), Some("8.0"));
    assert_eq!(parsed.removed, None);
}

#[test]
fn parse_since_strips_trailing_description() {
    // phpstorm-stubs commonly writes `@since X.Y description text`.
    // Only the leading version token must reach the version parser.
    let parsed = DocblockParser::parse("/** @since 1.4.0 added \\$options argument */");
    assert_eq!(parsed.since.as_deref(), Some("1.4.0"));
}

#[test]
fn parse_removed_tag() {
    let parsed = DocblockParser::parse("/** @removed 8.0 use mb_convert_encoding */");
    assert_eq!(parsed.removed.as_deref(), Some("8.0"));
}

#[test]
fn parse_since_empty_body_is_none() {
    let parsed = DocblockParser::parse("/** @since */");
    assert_eq!(parsed.since, None);
}

#[test]
fn parse_description() {
    let doc = r#"/**
         * This is a description.
         * Spans two lines.
         * @param string $x
         */"#;
    let parsed = DocblockParser::parse(doc);
    assert!(parsed.description.contains("This is a description"));
    assert!(parsed.description.contains("Spans two lines"));
}

#[test]
fn parse_see_and_link() {
    let doc = "/** @see SomeClass\n * @link https://example.com */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.see.len(), 2);
    assert!(parsed.see.contains(&"SomeClass".to_string()));
    assert!(parsed.see.contains(&"https://example.com".to_string()));
}

#[test]
fn parse_mixin() {
    let doc = "/** @mixin SomeTrait */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.mixins, vec!["SomeTrait".to_string()]);
}

#[test]
fn parse_property_tags() {
    let doc = r#"/**
         * @property string $name
         * @property-read int $id
         * @property-write bool $active
         */"#;
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.properties.len(), 3);
    let name_prop = parsed.properties.iter().find(|p| p.name == "name").unwrap();
    assert_eq!(name_prop.type_hint, "string");
    assert!(!name_prop.read_only);
    assert!(!name_prop.write_only);
    let id_prop = parsed.properties.iter().find(|p| p.name == "id").unwrap();
    assert!(id_prop.read_only);
    let active_prop = parsed
        .properties
        .iter()
        .find(|p| p.name == "active")
        .unwrap();
    assert!(active_prop.write_only);
}

#[test]
fn parse_method_tag() {
    let doc = r#"/**
         * @method string getName()
         * @method static int create()
         */"#;
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.methods.len(), 2);
    let get_name = parsed.methods.iter().find(|m| m.name == "getName").unwrap();
    assert_eq!(get_name.return_type, "string");
    assert!(!get_name.is_static);
    let create = parsed.methods.iter().find(|m| m.name == "create").unwrap();
    assert!(create.is_static);
}

#[test]
fn parse_method_tag_description_with_parens() {
    // Carbon-style: description text contains "(using date interval)" after the
    // closing paren of the method signature. The old rfind(')') would capture
    // the description's closing paren and produce a phantom parameter.
    let doc = r#"/**
         * @method $this addDay() Add one day to the instance (using date interval).
         * @method $this subDays(int|float $value = 1) Sub days (the $value count passed in).
         */"#;
    let parsed = DocblockParser::parse(doc);
    let add_day = parsed.methods.iter().find(|m| m.name == "addDay").unwrap();
    assert_eq!(add_day.params.len(), 0, "addDay() must have zero params");
    let sub_days = parsed.methods.iter().find(|m| m.name == "subDays").unwrap();
    assert_eq!(sub_days.params.len(), 1);
    assert!(sub_days.params[0].is_optional);
}

#[test]
fn parse_type_alias_tag() {
    let doc = "/** @psalm-type MyAlias = string|int */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.type_aliases.len(), 1);
    assert_eq!(parsed.type_aliases[0].name, "MyAlias");
    assert_eq!(parsed.type_aliases[0].type_expr, "string|int");
}

#[test]
fn parse_import_type_no_as() {
    let doc = "/** @psalm-import-type UserId from UserRepository */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.import_types.len(), 1);
    assert_eq!(parsed.import_types[0].original, "UserId");
    assert_eq!(parsed.import_types[0].local, "UserId");
    assert_eq!(parsed.import_types[0].from_class, "UserRepository");
}

#[test]
fn parse_import_type_with_as() {
    let doc = "/** @psalm-import-type UserId as LocalId from UserRepository */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.import_types.len(), 1);
    assert_eq!(parsed.import_types[0].original, "UserId");
    assert_eq!(parsed.import_types[0].local, "LocalId");
    assert_eq!(parsed.import_types[0].from_class, "UserRepository");
}

#[test]
fn parse_import_type_with_as_after_from() {
    let doc = "/** @phpstan-import-type UserId from UserRepository as LocalId */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.import_types.len(), 1);
    assert_eq!(parsed.import_types[0].original, "UserId");
    assert_eq!(parsed.import_types[0].local, "LocalId");
    assert_eq!(parsed.import_types[0].from_class, "UserRepository");
}

#[test]
fn parse_require_extends() {
    let doc = "/** @psalm-require-extends Model */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.require_extends, vec!["Model".to_string()]);
}

#[test]
fn parse_require_implements() {
    let doc = "/** @psalm-require-implements Countable */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.require_implements, vec!["Countable".to_string()]);
}

#[test]
fn parse_intersection_two_parts() {
    let u = parse_type_string("Iterator&Countable");
    assert_eq!(u.types.len(), 1);
    assert!(matches!(u.types[0], Atomic::TIntersection { ref parts } if parts.len() == 2));
    if let Atomic::TIntersection { parts } = &u.types[0] {
        assert!(parts[0].contains(
            |t| matches!(t, Atomic::TNamedObject { fqcn, .. } if fqcn.as_ref() == "Iterator")
        ));
        assert!(parts[1].contains(
            |t| matches!(t, Atomic::TNamedObject { fqcn, .. } if fqcn.as_ref() == "Countable")
        ));
    }
}

#[test]
fn parse_intersection_three_parts() {
    let u = parse_type_string("Iterator&Countable&Stringable");
    assert_eq!(u.types.len(), 1);
    let Atomic::TIntersection { parts } = &u.types[0] else {
        panic!("expected TIntersection");
    };
    assert_eq!(parts.len(), 3);
    assert!(parts[0].contains(
        |t| matches!(t, Atomic::TNamedObject { fqcn, .. } if fqcn.as_ref() == "Iterator")
    ));
    assert!(parts[1].contains(
        |t| matches!(t, Atomic::TNamedObject { fqcn, .. } if fqcn.as_ref() == "Countable")
    ));
    assert!(parts[2].contains(
        |t| matches!(t, Atomic::TNamedObject { fqcn, .. } if fqcn.as_ref() == "Stringable")
    ));
}

#[test]
fn parse_intersection_in_union_with_null() {
    let u = parse_type_string("Iterator&Countable|null");
    assert!(u.is_nullable());
    let intersection = u
        .types
        .iter()
        .find_map(|t| {
            if let Atomic::TIntersection { parts } = t {
                Some(parts)
            } else {
                None
            }
        })
        .expect("expected TIntersection");
    assert_eq!(intersection.len(), 2);
    assert!(intersection[0].contains(
        |t| matches!(t, Atomic::TNamedObject { fqcn, .. } if fqcn.as_ref() == "Iterator")
    ));
    assert!(intersection[1].contains(
        |t| matches!(t, Atomic::TNamedObject { fqcn, .. } if fqcn.as_ref() == "Countable")
    ));
}

#[test]
fn parse_intersection_in_union_with_scalar() {
    let u = parse_type_string("Iterator&Countable|string");
    assert!(u.contains(|t| matches!(t, Atomic::TString)));
    let intersection = u
        .types
        .iter()
        .find_map(|t| {
            if let Atomic::TIntersection { parts } = t {
                Some(parts)
            } else {
                None
            }
        })
        .expect("expected TIntersection");
    assert!(intersection[0].contains(
        |t| matches!(t, Atomic::TNamedObject { fqcn, .. } if fqcn.as_ref() == "Iterator")
    ));
    assert!(intersection[1].contains(
        |t| matches!(t, Atomic::TNamedObject { fqcn, .. } if fqcn.as_ref() == "Countable")
    ));
}

#[test]
fn validate_unclosed_generic_return() {
    let parsed = DocblockParser::parse("/** @return array< */");
    assert_eq!(parsed.invalid_annotations.len(), 1);
    assert!(
        parsed.invalid_annotations[0].contains("unclosed generic"),
        "got: {}",
        parsed.invalid_annotations[0]
    );
}

#[test]
fn parse_empty_generic_array_graceful() {
    let u = parse_type_string("array<>");
    assert!(u.contains(|t| matches!(t, Atomic::TArray { .. })));
}

#[test]
fn parse_empty_generic_iterable_graceful() {
    let u = parse_type_string("iterable<>");
    assert!(u.contains(|t| matches!(t, Atomic::TArray { .. })));
}

#[test]
fn parse_empty_generic_non_empty_array_graceful() {
    let u = parse_type_string("non-empty-array<>");
    assert!(u.contains(|t| matches!(t, Atomic::TNonEmptyArray { .. })));
    // Bare spelling (no `<>`): non-empty array of mixed.
    let b = parse_type_string("non-empty-array");
    assert!(b.contains(|t| matches!(t, Atomic::TNonEmptyArray { .. })));
}

#[test]
fn validate_variable_in_type_position_param() {
    let parsed = DocblockParser::parse("/** @param Foo|$invalid $x */");
    assert_eq!(parsed.invalid_annotations.len(), 1);
    assert!(
        parsed.invalid_annotations[0].contains("$invalid"),
        "got: {}",
        parsed.invalid_annotations[0]
    );
}

#[test]
fn validate_this_is_valid_in_type_position() {
    let parsed = DocblockParser::parse("/** @return $this */");
    assert!(
        parsed.invalid_annotations.is_empty(),
        "unexpected error: {:?}",
        parsed.invalid_annotations
    );
}

#[test]
fn validate_unclosed_generic_var() {
    let parsed = DocblockParser::parse("/** @var array<string */");
    assert_eq!(parsed.invalid_annotations.len(), 1);
    assert!(parsed.invalid_annotations[0].contains("@var"));
}

#[test]
fn validate_unterminated_string_literal_lone_quote() {
    let parsed = DocblockParser::parse("/** @var ' */");
    assert_eq!(parsed.invalid_annotations.len(), 1);
    assert!(
        parsed.invalid_annotations[0].contains("unterminated string literal"),
        "got: {}",
        parsed.invalid_annotations[0]
    );
}

#[test]
fn validate_unterminated_string_literal_with_content() {
    // Not just a lone quote — an opening quote with real content and no closer.
    let parsed = DocblockParser::parse("/** @return 'foo */");
    assert_eq!(parsed.invalid_annotations.len(), 1);
    assert!(
        parsed.invalid_annotations[0].contains("unterminated string literal"),
        "got: {}",
        parsed.invalid_annotations[0]
    );
}

#[test]
fn validate_unterminated_string_literal_in_array_shape_key() {
    let parsed = DocblockParser::parse("/** @var array{': int} */");
    assert_eq!(parsed.invalid_annotations.len(), 1);
    assert!(
        parsed.invalid_annotations[0].contains("unterminated string literal"),
        "got: {}",
        parsed.invalid_annotations[0]
    );
}

#[test]
fn validate_unterminated_string_literal_in_union() {
    let parsed = DocblockParser::parse("/** @var 'a'|' */");
    assert_eq!(parsed.invalid_annotations.len(), 1);
    assert!(
        parsed.invalid_annotations[0].contains("unterminated string literal"),
        "got: {}",
        parsed.invalid_annotations[0]
    );
}

#[test]
fn validate_balanced_quotes_are_not_flagged() {
    // Sanity check: a properly closed literal-string union must not trip the
    // unterminated-quote check.
    let parsed = DocblockParser::parse("/** @var 'a'|'b' */");
    assert!(
        parsed.invalid_annotations.is_empty(),
        "unexpected error: {:?}",
        parsed.invalid_annotations
    );
}

#[test]
fn validate_variable_in_template_bound() {
    let parsed = DocblockParser::parse("/** @template T of $invalid */");
    assert_eq!(parsed.invalid_annotations.len(), 1);
    assert!(parsed.invalid_annotations[0].contains("$invalid"));
}

// ---------------------------------------------------------------------------
// Float-literal types
// ---------------------------------------------------------------------------

#[test]
fn parse_float_literal_positive() {
    let u = parse_type_string("3.14");
    assert_eq!(u.types.len(), 1);
    assert!(matches!(u.types[0], Atomic::TLiteralFloat(..)));
    assert_eq!(format!("{u}"), "3.14");
}

#[test]
fn parse_float_literal_negative() {
    let u = parse_type_string("-0.5");
    assert!(matches!(u.types[0], Atomic::TLiteralFloat(..)));
    assert_eq!(format!("{u}"), "-0.5");
}

#[test]
fn plain_integer_is_not_float_literal() {
    let u = parse_type_string("42");
    assert!(matches!(u.types[0], Atomic::TLiteralInt(42)));
}

#[test]
fn dotted_non_number_is_not_float_literal() {
    // A malformed token with a dot must not be mistaken for a float.
    let u = parse_type_string("1.2.3");
    assert!(!matches!(u.types[0], Atomic::TLiteralFloat(..)));
}

// ---------------------------------------------------------------------------
// Psalm string refinements / int-mask
// ---------------------------------------------------------------------------

#[test]
fn parse_truthy_and_non_falsy_string() {
    assert!(matches!(
        parse_type_string("truthy-string").types[0],
        Atomic::TNonFalsyString
    ));
    assert!(matches!(
        parse_type_string("non-falsy-string").types[0],
        Atomic::TNonFalsyString
    ));
}

#[test]
fn parse_case_constrained_string() {
    for (keyword, refinement, non_empty) in [
        ("lowercase-string", StringRefinement::Lowercase, false),
        ("uppercase-string", StringRefinement::Uppercase, false),
        (
            "non-empty-lowercase-string",
            StringRefinement::Lowercase,
            true,
        ),
        (
            "non-empty-uppercase-string",
            StringRefinement::Uppercase,
            true,
        ),
    ] {
        assert_eq!(
            parse_type_string(keyword).types[0],
            Atomic::TRefinedString {
                refinement,
                non_empty
            }
        );
    }
}

#[test]
fn parse_int_mask_expands_to_literal_union() {
    // int-mask<1, 2, 4> → all OR-combinations: 0,1,2,3,4,5,6,7
    let u = parse_type_string("int-mask<1, 2, 4>");
    assert_eq!(
        u.types.len(),
        8,
        "expected 2^3=8 members, got {}",
        u.types.len()
    );
    for n in 0i64..8 {
        assert!(
            u.contains(|t| matches!(t, Atomic::TLiteralInt(m) if *m == n)),
            "missing literal {n} in int-mask<1,2,4> union: {u}"
        );
    }
}

#[test]
fn parse_int_mask_single_member() {
    // int-mask<4> → {0, 4}
    let u = parse_type_string("int-mask<4>");
    assert_eq!(u.types.len(), 2);
    assert!(u.contains(|t| matches!(t, Atomic::TLiteralInt(0))));
    assert!(u.contains(|t| matches!(t, Atomic::TLiteralInt(4))));
}

#[test]
fn parse_int_mask_with_zero_member_deduplicates() {
    // int-mask<0, 1> → {0, 1} (0 is already included as the empty subset)
    let u = parse_type_string("int-mask<0, 1>");
    assert_eq!(u.types.len(), 2);
    assert!(u.contains(|t| matches!(t, Atomic::TLiteralInt(0))));
    assert!(u.contains(|t| matches!(t, Atomic::TLiteralInt(1))));
}

#[test]
fn parse_int_mask_too_many_members_falls_back() {
    // > 8 members → fall back to int
    let u = parse_type_string("int-mask<1, 2, 4, 8, 16, 32, 64, 128, 256>");
    assert_eq!(u.types.len(), 1);
    assert!(matches!(u.types[0], Atomic::TInt));
}

#[test]
fn parse_int_mask_of_other_class_is_deferred() {
    let u = parse_type_string("int-mask-of<Foo::*>");
    assert_eq!(
        u.types.as_slice(),
        [Atomic::TRefinedInt(mir_types::IntRefinement::MaskOf(
            "Foo::*".into()
        ))]
    );
    let not_a_pattern = parse_type_string("int-mask-of<Foo::BAR>");
    assert!(matches!(not_a_pattern.types[0], Atomic::TInt));
}

#[test]
fn parse_int_mask_class_constants_fall_back() {
    // Members that are not integer literals → fall back to int
    let u = parse_type_string("int-mask<SORT_ASC, SORT_DESC>");
    assert_eq!(u.types.len(), 1);
    assert!(matches!(u.types[0], Atomic::TInt));
}

// ---------------------------------------------------------------------------
// key-of / value-of evaluation
// ---------------------------------------------------------------------------

#[test]
fn key_of_array_is_key_type() {
    let u = parse_type_string("key-of<array<int, string>>");
    assert_eq!(u.types.len(), 1);
    assert!(matches!(u.types[0], Atomic::TInt));
}

#[test]
fn key_of_list_is_int() {
    let u = parse_type_string("key-of<list<string>>");
    assert!(matches!(u.types[0], Atomic::TInt));
}

#[test]
fn key_of_keyed_array_is_literal_keys() {
    let u = parse_type_string("key-of<array{a: int, b: int}>");
    assert!(u.contains(|t| matches!(t, Atomic::TLiteralString(s) if s.as_ref() == "a")));
    assert!(u.contains(|t| matches!(t, Atomic::TLiteralString(s) if s.as_ref() == "b")));
}

#[test]
fn value_of_array_is_value_type() {
    let u = parse_type_string("value-of<array<int, string>>");
    assert!(matches!(u.types[0], Atomic::TString));
}

#[test]
fn value_of_keyed_array_is_value_union() {
    let u = parse_type_string("value-of<array{a: \"foo\", b: \"bar\"}>");
    assert!(u.contains(|t| matches!(t, Atomic::TLiteralString(s) if s.as_ref() == "foo")));
    assert!(u.contains(|t| matches!(t, Atomic::TLiteralString(s) if s.as_ref() == "bar")));
}

#[test]
fn lone_quote_does_not_panic() {
    assert!(matches!(parse_type_string("'").types[0], Atomic::TMixed));
    assert!(matches!(parse_type_string("\"").types[0], Atomic::TMixed));
}

#[test]
fn lone_quote_array_shape_key_does_not_panic() {
    // Array-shape key parsing runs the same lone-quote text through
    // `strip_quotes`, which had the identical starts_with/ends_with-on-the-
    // same-char bug as `parse_type_string`'s string-literal arm.
    parse_type_string("array{': int}");
    parse_type_string("array{\": int}");
}

#[test]
fn quoted_shape_keys_only_canonicalize_php_int_spellings() {
    let u = parse_type_string("array{'0': int, '007': int, '+1': int, '-1': int, '-0': int}");
    let [Atomic::TKeyedArray { properties, .. }] = &u.types[..] else {
        panic!("expected keyed array, got {u}");
    };

    assert!(properties.contains_key(&mir_types::ArrayKey::Int(0)));
    assert!(properties.contains_key(&mir_types::ArrayKey::Int(-1)));
    assert!(properties.contains_key(&mir_types::ArrayKey::String("007".into())));
    assert!(properties.contains_key(&mir_types::ArrayKey::String("+1".into())));
    assert!(properties.contains_key(&mir_types::ArrayKey::String("-0".into())));
}

#[test]
fn assertion_array_key_suffix_uses_php_key_canonicalization() {
    let (base, keys) = split_array_key_suffix("arr['0']['007']['-1']['+1']");
    assert_eq!(base, "arr");
    assert_eq!(
        keys,
        vec![
            mir_types::ArrayKey::Int(0),
            mir_types::ArrayKey::String("007".into()),
            mir_types::ArrayKey::Int(-1),
            mir_types::ArrayKey::String("+1".into()),
        ]
    );
}

#[test]
fn callable_syntax_is_case_insensitive() {
    // parse_callable_syntax was rewritten to match "closure"/"callable"/
    // "pure-" case-insensitively via byte comparison instead of
    // `s.to_lowercase().starts_with(..)` + slicing the original string by a
    // fixed ASCII length (the same panic-prone pattern fixed in strip_quotes
    // and parse_type_string). These lock in that the case-insensitive match
    // still works after the rewrite.
    assert!(matches!(
        parse_type_string("CALLABLE(int): void").types[0],
        Atomic::TCallable { .. }
    ));
    assert!(matches!(
        parse_type_string("Closure(): void").types[0],
        Atomic::TClosure { .. }
    ));
    assert!(matches!(
        parse_type_string("Pure-Closure(): void").types[0],
        Atomic::TClosure { .. }
    ));
    assert!(matches!(
        parse_type_string("pure-CALLABLE(): void").types[0],
        Atomic::TCallable { .. }
    ));
}

#[test]
fn validate_method_body_strips_static_prefix_case_insensitively() {
    // The "static " prefix strip in validate_method_body was rewritten to use
    // strip_ascii_ci_prefix instead of `s.to_lowercase().starts_with(..)` +
    // slicing the original by a fixed length. Confirm the prefix is still
    // recognized regardless of case, by checking the by-ref validation that
    // only fires once "static " has been correctly stripped off the front.
    let err = validate_method_body("STATIC int foo(&$x)");
    assert!(
        err.is_some_and(|m| m.contains("by-reference")),
        "STATIC prefix must still be stripped so the by-ref param is reached"
    );
}

#[test]
fn value_of_union_of_lists_and_shapes() {
    let u = parse_type_string("value-of<list<0|1|2>|array{0: 3, 1: 4}>");
    for n in [0, 1, 2, 3, 4] {
        assert!(
            u.contains(|t| matches!(t, Atomic::TLiteralInt(m) if *m == n)),
            "missing literal {n} in {u}"
        );
    }
}

#[test]
fn key_of_unresolvable_is_preserved_for_later_resolution() {
    // key-of over a named class cannot be resolved statically at parse time.
    let u = parse_type_string("key-of<\\SplStack>");
    assert!(matches!(u.types.as_slice(), [Atomic::TKeyOf { .. }]));
}

// ---------------------------------------------------------------------------
// parse_param_line: first-match / depth-tracking
// ---------------------------------------------------------------------------

#[test]
fn parse_param_line_description_with_dollar_var_ignored() {
    // Description text that contains a $var reference must not bleed into
    // the type or replace the param name with the var from the description.
    let doc = "/** @param bool $flag Whether the $option should be enabled */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.params.len(), 1, "should register exactly one param");
    let (name, ty) = &parsed.params[0];
    assert_eq!(name, "flag", "param name must be 'flag', not 'option'");
    assert!(
        ty.contains(|t| matches!(t, Atomic::TBool)),
        "param type must be bool, got {ty}"
    );
}

#[test]
fn parse_param_line_callable_dollar_inside_parens_not_the_name() {
    // $a inside callable(int $a) is at depth > 0 and must not be chosen as
    // the parameter name; $callback at depth 0 is the correct match.
    let doc = "/** @param callable(int $a): void $callback The callback to invoke */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.params.len(), 1);
    let (name, _ty) = &parsed.params[0];
    assert_eq!(name, "callback", "param name must be 'callback', not 'a'");
}

#[test]
fn parse_param_line_byref_param_name_correct() {
    // &$out — the leading & must be stripped; the param name is 'out'.
    let doc = "/** @param string &$out The output buffer */";
    let parsed = DocblockParser::parse(doc);
    assert_eq!(parsed.params.len(), 1);
    let (name, ty) = &parsed.params[0];
    assert_eq!(name, "out");
    assert!(ty.contains(|t| matches!(t, Atomic::TString)));
}

/// The keyword table is the single source of truth for "docblock type name,
/// not a class": every bare entry must parse to a non-class, every
/// generic-only entry must dispatch through `parse_generic`. Fails if a
/// parser arm recognizes a keyword missing from the table (it would then be
/// namespace-qualified / class-existence-checked as a class).
#[test]
fn every_keyword_table_entry_parses_as_a_keyword() {
    for kw in super::types::DOCBLOCK_TYPE_KEYWORDS {
        let ty = parse_type_string(kw);
        assert!(
            ty.types.iter().all(
                |a| !matches!(
                    a,
                    Atomic::TNamedObject { fqcn, .. } if *fqcn == mir_types::Name::from(*kw)
                )
            ),
            "table entry `{kw}` parses as a class named `{kw}` — add a match arm in parse_type_string/parse_generic",
        );
    }
    for kw in [
        "arraylike-object",
        "class-string-map",
        "int-mask",
        "int-mask-of",
        "key-of",
        "non-empty-array",
        "non-empty-list",
        "value-of",
    ] {
        let ty = parse_type_string(&format!("{kw}<string>"));
        assert!(
            ty.types.iter().all(|a| !matches!(
                a,
                Atomic::TNamedObject { fqcn, .. } if *fqcn == mir_types::Name::from(kw)
            )),
            "generic form of `{kw}` didn't dispatch to parse_generic",
        );
    }
}

/// A leading backslash on a docblock keyword means the same keyword, not a
/// global class: class names cannot contain `-`, and the hyphen-free
/// keywords are PHP reserved words, so nothing else can share the spelling.
#[test]
fn parse_backslash_qualified_keyword_stays_a_keyword() {
    let u = parse_type_string(r"\interface-string");
    assert!(u.contains(|t| matches!(t, Atomic::TInterfaceString(_))));
    let u = parse_type_string(r"\int");
    assert!(u.contains(|t| matches!(t, Atomic::TInt)));
    // Non-keyword FQCNs are unaffected: `\MyClass` stays a class.
    let c = parse_type_string(r"\MyClass");
    assert!(
        c.contains(|t| {
            matches!(t, Atomic::TNamedObject { fqcn, .. } if *fqcn == mir_types::Name::from("\\MyClass"))
        }),
        "expected TNamedObject \\MyClass, got {c}"
    );
}

// ---------------------------------------------------------------------------
// Tag descriptions
// ---------------------------------------------------------------------------

#[test]
fn param_descriptions_cover_typed_untyped_byref_and_variadic() {
    let doc = "/**
     * @param int $a First
     * @param $b Untyped
     * @param string &$c By ref
     * @param int ...$d Many
     * @param array<string, int> $e Generic, with $dollar in prose
     * @param int $f
     */";
    let parsed = DocblockParser::parse_with_descriptions(doc);
    let described: Vec<_> = parsed
        .param_descriptions
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_str()))
        .collect();
    assert_eq!(
        described,
        [
            ("a", "First"),
            ("b", "Untyped"),
            ("c", "By ref"),
            ("d", "Many"),
            ("e", "Generic, with $dollar in prose"),
        ]
    );
}

#[test]
fn return_description_follows_the_type() {
    let parsed =
        DocblockParser::parse_with_descriptions("/** @return array<string, int> Counts by key */");
    assert_eq!(parsed.return_description.as_deref(), Some("Counts by key"));
    let parsed = DocblockParser::parse_with_descriptions("/** @return int|null */");
    assert_eq!(parsed.return_description, None);
}

#[test]
fn return_tag_without_type_on_its_line_has_no_type() {
    let parsed = DocblockParser::parse("/**\n * @return\n *   The properly-prefixed string.\n */");
    assert!(parsed.return_type.is_none());
    assert!(parsed.invalid_annotations.is_empty());
    let parsed = DocblockParser::parse("/**\n * @return string\n *   The string.\n */");
    assert!(parsed.return_type.is_some());
    assert!(DocblockParser::parse("/** @return */")
        .return_type
        .is_none());
}

#[test]
fn throws_description_applies_to_each_union_member() {
    let parsed = DocblockParser::parse_with_descriptions("/** @throws A|B When broken */");
    let described: Vec<_> = parsed
        .throws_descriptions
        .iter()
        .map(|(c, d)| (c.as_str(), d.as_str()))
        .collect();
    assert_eq!(described, [("A", "When broken"), ("B", "When broken")]);
    assert!(DocblockParser::parse_with_descriptions("/** @throws A */")
        .throws_descriptions
        .is_empty());
}

#[test]
fn plain_parse_skips_tag_descriptions() {
    let parsed = DocblockParser::parse(
        "/** @param int $a Some prose\n * @return int Result\n * @throws E Boom */",
    );
    assert!(parsed.param_descriptions.is_empty());
    assert_eq!(parsed.return_description, None);
    assert!(parsed.throws_descriptions.is_empty());
}

#[test]
fn docblock_type_keyword_match_is_case_insensitive() {
    use super::is_docblock_type_keyword;
    assert!(is_docblock_type_keyword("non-empty-string"));
    assert!(is_docblock_type_keyword("Non-Empty-String"));
    assert!(is_docblock_type_keyword("\\INT"));
    assert!(!is_docblock_type_keyword("\\Foo"));
    assert!(!is_docblock_type_keyword("intx"));
    assert!(!is_docblock_type_keyword("ïnt"));
}

#[test]
fn int_mask_expansion_matches_a_union_built_by_add_type() {
    for members in [
        &[1, 2, 4][..],
        &[1, 3, 4],
        &[0, 2],
        &[1, 2, 4, 8, 16, 32, 64, 128],
    ] {
        let expanded = expand_int_mask_members(members).unwrap();
        let mut built = mir_types::Type::empty();
        for atomic in expanded.types.iter().cloned() {
            built.add_type(atomic);
        }
        assert_eq!(expanded, built, "{members:?}");
    }
}

#[test]
fn global_tag_gives_the_imported_variable_its_type() {
    let doc = DocblockParser::parse(
        "/**\n * @global wpdb $wpdb WordPress database abstraction object.\n * @global array $wp_filter\n * @global\n */",
    );
    let globals: Vec<_> = doc
        .globals
        .iter()
        .map(|(name, ty)| (name.as_str(), ty.to_string()))
        .collect();
    assert_eq!(
        globals,
        [
            ("wpdb", "wpdb".to_string()),
            ("wp_filter", "array".to_string())
        ]
    );
}
