//! Random and deeply nested input from people: the planners and the
//! formula compiler answer with an error, never a panic or a stack overflow.
//! Seeded, so a failure repeats.

use beam_odata::*;
fn set() -> EntitySet {
    let p = |name: &str, edm| Property { name: name.into(), edm };
    EntitySet {
        name: "sales".into(),
        key: "id".into(),
        properties: vec![
            p("id", EdmType::Int64),
            p("region", EdmType::String),
            p("amount", EdmType::Double),
            p("sold_on", EdmType::Date),
            p("ok", EdmType::Boolean),
            p("at", EdmType::DateTimeOffset),
            p(
                "price",
                EdmType::Decimal {
                    precision: 18,
                    scale: 2,
                },
            ),
        ],
        source: None,
    }
}
const T: &[&str] = &[
    "region",
    "amount",
    "id",
    "sold_on",
    "ok",
    "at",
    "price",
    "nope",
    " eq ",
    " ne ",
    " gt ",
    " lt ",
    " ge ",
    " le ",
    " and ",
    " or ",
    "not ",
    "(",
    ")",
    ",",
    "'x'",
    "'it''s'",
    "''",
    "'",
    "1",
    "-1",
    "1.5",
    "1e309",
    "-9223372036854775808",
    "99999999999999999999999",
    "2024-01-05",
    "2024-13-45",
    "2024-01-05T10:00:00Z",
    "true",
    "false",
    "null",
    "contains(",
    "startswith(",
    "endswith(",
    "tolower(",
    "toupper(",
    "year(",
    "month(",
    "day(",
    "length(",
    "substring(",
    "trim(",
    "concat(",
    "round(",
    "floor(",
    "ceiling(",
    " add ",
    " sub ",
    " mul ",
    " div ",
    " mod ",
    "in ",
    "(1,2)",
    "$it",
    "é",
    "\u{0}",
    "\"",
    "\\",
    "%",
    "*",
    "/",
    "+",
    "=",
    "<",
    ">",
    "&",
    "|",
    "if(",
    "sum(",
    "avg(",
    "IF(",
    "AND(",
    "OR(",
    "LEFT(",
    "RIGHT(",
    "MID(",
    "LEN(",
    "TEXT(",
    "DATE(",
    "YEAR(",
    "&\"a\"",
    "\"b\"",
    "=",
    "0/0",
    "1/0",
    ";",
    "--",
    "DROP TABLE x",
];
struct R(u64);
impl R {
    fn n(&mut self, b: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % b
    }
}
fn soup(r: &mut R) -> String {
    let k = 1 + r.n(12);
    (0..k).map(|_| T[r.n(T.len() as u64) as usize]).collect()
}
#[test]
fn random_filters_formulas_and_options_never_panic() {
    let s = set();
    let mut r = R(0x1234_5678_9abc_def1);
    for i in 0..100_000u64 {
        let text = soup(&mut r);
        let res = std::panic::catch_unwind(|| {
            let _ = plan(
                &s,
                &[
                    ("$filter".into(), text.clone()),
                    ("$select".into(), soup(&mut R(i + 1))),
                    ("$orderby".into(), soup(&mut R(i + 7))),
                ],
                100,
            );
            let _ = formula::compile(&text, &s);
            let _ = formula::compile(&format!("={text}"), &s);
            let _ = plan_summary(
                &s,
                "region",
                Some("amount"),
                Aggregate::Sum,
                Bucket::Month,
                Some(&text),
                10,
            );
        });
        if res.is_err() {
            panic!("PANIC on input {text:?}");
        }
    }
}
#[test]
fn deep_nesting_is_refused_not_a_stack_overflow() {
    let s = set();
    for n in [1_000usize, 10_000, 100_000] {
        let f = format!("{}id eq 1{}", "(".repeat(n), ")".repeat(n));
        let _ = plan(&s, &[("$filter".into(), f)], 10);
        let g = format!("{}id eq 1", "not ".repeat(n));
        let _ = plan(&s, &[("$filter".into(), g)], 10);
        let h = format!("={}1{}", "(".repeat(n), ")".repeat(n));
        let _ = formula::compile(&h, &s);
        let m = format!("={}1", "-".repeat(n));
        let _ = formula::compile(&m, &s);
        let c = format!("={}", vec!["1"; n].join("+"));
        let _ = formula::compile(&c, &s);
    }
}
