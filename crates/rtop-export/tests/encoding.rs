// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for exposing system telemetry as
// stable, scriptable machine-readable interfaces for its clients. If your
// team needs expertise in observability data contracts then you can procure
// our services by sending an email to info@swedishembedded.com.

//! The byte-exact YAML and JSON encoding of every document node: the format
//! is the contract, so these tests pin text, not properties.

use rtop_export::{Doc, write_json, write_yaml};
use yaml_rust2::{Yaml, YamlLoader};

fn json(d: &Doc) -> String {
    json_at(d, 0)
}

fn json_at(d: &Doc, indent: usize) -> String {
    let mut out = Vec::new();
    write_json(&mut out, d, indent).unwrap();
    String::from_utf8(out).unwrap()
}

fn yaml(d: &Doc) -> String {
    let mut out = Vec::new();
    write_yaml(&mut out, d).unwrap();
    String::from_utf8(out).unwrap()
}

fn s(text: &str) -> Doc {
    Doc::Str(text.to_owned())
}

fn map(entries: Vec<(&str, Doc)>) -> Doc {
    Doc::Map(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    )
}

fn parse_yaml(text: &str) -> Yaml {
    YamlLoader::load_from_str(text)
        .unwrap_or_else(|e| panic!("invalid YAML {text:?}: {e}"))
        .remove(0)
}

#[test]
fn numbers_booleans_and_null_have_one_spelling_in_both_formats() {
    let cases: Vec<(Doc, &str)> = vec![
        (Doc::Null, "null"),
        (Doc::Bool(true), "true"),
        (Doc::Bool(false), "false"),
        (Doc::Int(0), "0"),
        (Doc::Int(-7), "-7"),
        (Doc::Int(i64::MIN), "-9223372036854775808"),
        (Doc::Int(i64::MAX), "9223372036854775807"),
        (Doc::UInt(0), "0"),
        (Doc::UInt(u64::MAX), "18446744073709551615"),
        (Doc::Float(0.0), "0.0"),
        (Doc::Float(-0.0), "-0.0"),
        (Doc::Float(1.0), "1.0"),
        (Doc::Float(-1.0), "-1.0"),
        (Doc::Float(0.5), "0.5"),
        (Doc::Float(-0.125), "-0.125"),
        (Doc::Float(1e21), "1000000000000000000000.0"),
        (Doc::Float(1e-7), "0.0000001"),
        (Doc::Float(f64::NAN), "null"),
        (Doc::Float(f64::INFINITY), "null"),
        (Doc::Float(f64::NEG_INFINITY), "null"),
    ];
    for (doc, text) in cases {
        assert_eq!(json(&doc), text, "json of {doc:?}");
        assert_eq!(yaml(&doc), format!("{text}\n"), "yaml of {doc:?}");
    }
}

#[test]
fn json_strings_escape_exactly_the_required_characters() {
    let cases = [
        ("", r#""""#),
        ("plain text", r#""plain text""#),
        ("say \"hi\"", r#""say \"hi\"""#),
        ("back\\slash", r#""back\\slash""#),
        ("a\nb", r#""a\nb""#),
        ("a\tb", r#""a\tb""#),
        ("a\rb", r#""a\rb""#),
        ("\u{0}", r#""\u0000""#),
        ("\u{1}", r#""\u0001""#),
        ("\u{8}", r#""\u0008""#),
        ("\u{1b}[31m", r#""\u001b[31m""#),
        ("\u{1f}", r#""\u001f""#),
        ("\u{20}", r#"" ""#),
        ("/ ~", r#""/ ~""#),
        ("\u{7f}", r#""\u007f""#),
        ("\u{80}", "\"\u{80}\""),
        ("é€😀", "\"é€😀\""),
    ];
    for (input, expected) in cases {
        assert_eq!(json(&s(input)), expected, "json of {input:?}");
        let parsed: serde_json::Value = serde_json::from_str(&json(&s(input))).unwrap();
        assert_eq!(parsed.as_str(), Some(input), "round trip of {input:?}");
    }
}

#[test]
fn json_containers_are_pretty_printed_with_two_space_steps() {
    let doc = map(vec![
        ("empty_list", Doc::List(vec![])),
        ("empty_map", Doc::Map(vec![])),
        ("list", Doc::List(vec![Doc::UInt(1), Doc::List(vec![])])),
        ("nested", map(vec![("k\"q", s("v")), ("n", Doc::Null)])),
    ]);
    let expected = "{\n  \"empty_list\": [],\n  \"empty_map\": {},\n  \"list\": [\n    1,\n    []\n  ],\n  \"nested\": {\n    \"k\\\"q\": \"v\",\n    \"n\": null\n  }\n}";
    assert_eq!(json(&doc), expected);
    assert_eq!(json(&Doc::List(vec![])), "[]");
    assert_eq!(json(&Doc::Map(vec![])), "{}");
    assert_eq!(
        json(&Doc::List(vec![Doc::Int(1), Doc::Int(2)])),
        "[\n  1,\n  2\n]"
    );
}

#[test]
fn json_containers_nested_in_lists_indent_one_step_per_level() {
    let doc = Doc::List(vec![
        Doc::List(vec![Doc::UInt(1)]),
        map(vec![("a", Doc::List(vec![Doc::UInt(2)]))]),
    ]);
    assert_eq!(
        json(&doc),
        "[\n  [\n    1\n  ],\n  {\n    \"a\": [\n      2\n    ]\n  }\n]"
    );
}

#[test]
fn json_indent_offsets_every_line_after_the_first() {
    let doc = map(vec![("a", Doc::List(vec![Doc::UInt(1)]))]);
    assert_eq!(
        json_at(&doc, 4),
        "{\n      \"a\": [\n        1\n      ]\n    }"
    );
    assert_eq!(json_at(&Doc::List(vec![Doc::Null]), 2), "[\n    null\n  ]");
}

#[test]
fn yaml_strings_are_plain_only_when_every_parser_reads_them_back_as_text() {
    let plain = [
        "a",
        "Z",
        "name",
        "_",
        "_x",
        "/",
        "/dev/sda",
        "a.b-c_d",
        "a:b",
        "user@host+1",
        "a1",
        "nope",
        "yesterday",
        "nullable",
        "truest",
        "infinity",
        "nano",
        "yes_",
    ];
    for t in plain {
        assert_eq!(yaml(&s(t)), format!("{t}\n"), "{t:?} should stay plain");
    }
    let quoted = [
        "",
        " ",
        " lead",
        "trail ",
        "a b",
        "a:",
        ":",
        "a: b",
        "a #b",
        "a#b",
        "1",
        "1abc",
        "-1",
        "-x",
        "+1",
        ".5",
        "1e3",
        "0x1F",
        "~",
        "?x",
        "[x]",
        "{x}",
        "!x",
        "&x",
        "*x",
        "|x",
        ">x",
        "'x",
        "\"x",
        "%x",
        "@x",
        "`x",
        "#x",
        ",x",
        "a,b",
        "a'b",
        "a\"b",
        "a\\b",
        "a\nb",
        "a\tb",
        "\u{1b}[0m",
        "\u{7f}",
        "é",
        "😀",
        "true",
        "True",
        "TRUE",
        "false",
        "False",
        "yes",
        "Yes",
        "YES",
        "no",
        "No",
        "NO",
        "on",
        "On",
        "ON",
        "off",
        "Off",
        "OFF",
        "null",
        "Null",
        "NULL",
        "y",
        "Y",
        "n",
        "N",
        "nan",
        "NaN",
        "NAN",
        "inf",
        "Inf",
        "INF",
    ];
    for t in quoted {
        assert_eq!(
            yaml(&s(t)),
            format!("{}\n", json(&s(t))),
            "{t:?} should be quoted"
        );
    }
    for t in plain.iter().chain(quoted.iter()) {
        let doc = map(vec![("k", s(t))]);
        let parsed = parse_yaml(&yaml(&doc));
        assert_eq!(parsed["k"].as_str(), Some(*t), "yaml round trip of {t:?}");
    }
}

#[test]
fn yaml_keys_follow_the_same_plain_or_quoted_rule() {
    let doc = map(vec![
        ("plain_key", Doc::UInt(1)),
        ("needs quote", Doc::UInt(2)),
        ("", Doc::UInt(3)),
        ("yes", Doc::UInt(4)),
        ("a:", Doc::UInt(5)),
        ("9", Doc::UInt(6)),
    ]);
    assert_eq!(
        yaml(&doc),
        "plain_key: 1\n\"needs quote\": 2\n\"\": 3\n\"yes\": 4\n\"a:\": 5\n\"9\": 6\n"
    );
    let parsed = parse_yaml(&yaml(&doc));
    for (key, value) in [
        ("plain_key", 1),
        ("needs quote", 2),
        ("", 3),
        ("yes", 4),
        ("a:", 5),
        ("9", 6),
    ] {
        assert_eq!(parsed[key].as_i64(), Some(value), "key {key:?}");
    }
}

#[test]
fn yaml_block_layout_is_pinned_for_every_nesting_of_lists_and_maps() {
    let doc = map(vec![
        ("empty_list", Doc::List(vec![])),
        ("empty_map", Doc::Map(vec![])),
        (
            "scalars",
            Doc::List(vec![Doc::UInt(1), s("two"), Doc::Null]),
        ),
        (
            "records",
            Doc::List(vec![
                map(vec![("a", Doc::UInt(1)), ("b", Doc::Bool(true))]),
                map(vec![("only", s("x y"))]),
            ]),
        ),
        (
            "matrix",
            Doc::List(vec![
                Doc::List(vec![Doc::UInt(1), Doc::UInt(2)]),
                Doc::List(vec![Doc::List(vec![Doc::UInt(3)])]),
            ]),
        ),
        (
            "hollow",
            Doc::List(vec![Doc::List(vec![]), Doc::Map(vec![])]),
        ),
        (
            "deep",
            map(vec![("inner", map(vec![("leaf", Doc::Float(1.5))]))]),
        ),
        (
            "mixed",
            Doc::List(vec![map(vec![
                ("list", Doc::List(vec![Doc::UInt(9)])),
                ("map", map(vec![("k", Doc::Int(-1))])),
                ("empty", Doc::List(vec![])),
            ])]),
        ),
    ]);
    let expected = "\
empty_list: []
empty_map: {}
scalars:
  - 1
  - two
  - null
records:
  - a: 1
    b: true
  - only: \"x y\"
matrix:
  - 
    - 1
    - 2
  - 
    - 
      - 3
hollow:
  - []
  - {}
deep:
  inner:
    leaf: 1.5
mixed:
  - list:
      - 9
    map:
      k: -1
    empty: []
";
    assert_eq!(yaml(&doc), expected);
    let parsed = parse_yaml(expected);
    assert_eq!(parsed["records"][1]["only"].as_str(), Some("x y"));
    assert_eq!(parsed["matrix"][1][0][0].as_i64(), Some(3));
    assert_eq!(parsed["mixed"][0]["map"]["k"].as_i64(), Some(-1));
    assert_eq!(parsed["hollow"][1].as_hash().map(|h| h.len()), Some(0));
}

#[test]
fn yaml_top_level_list_of_maps_aligns_continuation_keys_under_the_first() {
    let doc = Doc::List(vec![
        map(vec![
            ("a", Doc::UInt(1)),
            ("b", Doc::List(vec![Doc::UInt(2)])),
        ]),
        Doc::List(vec![map(vec![("c", Doc::Null), ("d", Doc::Null)])]),
    ]);
    let expected = "- a: 1\n  b:\n    - 2\n- \n  - c: null\n    d: null\n";
    assert_eq!(yaml(&doc), expected);
    let parsed = parse_yaml(expected);
    assert_eq!(parsed[0]["b"][0].as_i64(), Some(2));
    assert!(parsed[1][0]["d"].is_null());
}

#[test]
fn yaml_top_level_scalars_and_empty_containers_are_single_lines() {
    assert_eq!(yaml(&Doc::UInt(3)), "3\n");
    assert_eq!(yaml(&s("a b")), "\"a b\"\n");
    assert_eq!(yaml(&Doc::List(vec![])), "");
    assert_eq!(yaml(&Doc::Map(vec![])), "");
}

#[test]
fn yaml_and_json_agree_on_a_document_with_awkward_values() {
    let doc = map(vec![
        ("text", s("line1\nline2\t\"q\" \\ \u{1b} é")),
        ("float", Doc::Float(-2.25)),
        ("big", Doc::UInt(u64::MAX)),
        ("list", Doc::List(vec![s("true"), s("1"), s("~"), s("")])),
    ]);
    let j: serde_json::Value = serde_json::from_str(&json(&doc)).unwrap();
    let y = parse_yaml(&yaml(&doc));
    assert_eq!(y["text"].as_str(), j["text"].as_str());
    assert_eq!(y["float"].as_f64(), j["float"].as_f64());
    for i in 0..4 {
        assert_eq!(y["list"][i].as_str(), j["list"][i].as_str());
    }
    assert_eq!(j["big"].as_u64(), Some(u64::MAX));
}
