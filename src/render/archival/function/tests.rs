//! Calculator programs. The other types, and what is refused of all, are in `tests/colors.rs`.

use super::*;

/// The `n` values that `{ program }` leaves for `input`.
fn calculate(program: &str, input: &[f64], n: usize) -> Option<Vec<f64>> {
    let never = AtomicBool::new(false);
    let mut meter = Meter {
        used: 0,
        max: i64::MAX,
        cancel: &never,
    };
    let mem = Limits::default().mem();
    let mut held = mem.hold();
    let program = format!("{{{program}}}");
    let code = compile(program.as_bytes(), &mem, &mut held).ok()?;
    let mut out = vec![0.0; n];
    run(&code, input, &mut out, &mut meter).ok()?;
    Some(out)
}

#[test]
fn operators_with_one_result() {
    let cases = [
        ("-4.5 abs", 4.5),
        ("3 .5 add", 3.5),
        ("1 0 atan", 90.0),
        ("-100 0 atan", 270.0),
        ("4 4 atan", 45.0),
        ("-4.8 ceiling", -4.0),
        ("60 cos", 0.5),
        ("-47.8 cvi", -47.0),
        ("-47.8 cvr", -47.8),
        ("3 2 div", 1.5),
        ("9 0.5 exp", 3.0),
        ("-4.8 floor", -5.0),
        ("-5 2 idiv", -2.0),
        ("100 ln", 4.605170185988092),
        ("1e3 log", 3.0),
        ("-5 3 mod", -2.0),
        ("-2 6 mul", -12.0),
        ("4.5 neg", -4.5),
        ("6.5 round", 7.0),
        ("-6.5 round", -6.0),
        ("30 sin", 0.5),
        ("100 sqrt", 10.0),
        ("3 4 sub", -1.0),
        ("-4.8 truncate", -4.0),
        ("52 7 and", 4.0),
        ("17 5 or", 21.0),
        ("12 5 xor", 9.0),
        ("52 not", -53.0),
        ("7 3 bitshift", 56.0),
        ("142 -3 bitshift", 17.0),
        ("1 40 bitshift", 0.0),
        ("+7 % the rest is not read {\n1 add%nor this\r2 mul", 16.0),
    ];
    for (program, want) in cases {
        let got = calculate(program, &[], 1).unwrap_or_else(|| panic!("{program}"));
        assert!((got[0] - want).abs() < 1e-12, "{program}: {got:?}");
    }
}

#[test]
fn conditions() {
    let cases = [
        ("1 2 lt", true),
        ("2 2 lt", false),
        ("2 2 le", true),
        ("2 1 gt", true),
        ("2 3 ge", false),
        ("2.0 2 eq", true),
        ("2 2 ne", false),
        ("true false eq", false),
        ("true false ne", true),
        ("true false and", false),
        ("true false or", true),
        ("true true xor", false),
        ("1 2 lt not", false),
    ];
    for (program, want) in cases {
        let program = format!("{program} {{5}}{{6}}ifelse");
        let want = if want { 5.0 } else { 6.0 };
        assert_eq!(calculate(&program, &[], 1), Some(vec![want]), "{program}");
    }
    let nested = "dup 0 lt {pop 0} {dup 1 gt {pop 1} if} ifelse";
    for (x, want) in [(-3.0, 0.0), (0.25, 0.25), (3.0, 1.0)] {
        assert_eq!(calculate(nested, &[x], 1), Some(vec![want]), "{x}");
    }
}

#[test]
fn stack_operators() {
    let cases: [(&str, &[f64]); 11] = [
        ("2 copy", &[1.0, 2.0, 3.0, 2.0, 3.0]),
        ("0 copy", &[1.0, 2.0, 3.0]),
        ("dup", &[1.0, 2.0, 3.0, 3.0]),
        ("exch", &[1.0, 3.0, 2.0]),
        ("0 index", &[1.0, 2.0, 3.0, 3.0]),
        ("2 index", &[1.0, 2.0, 3.0, 1.0]),
        ("pop", &[1.0, 2.0]),
        ("3 1 roll", &[3.0, 1.0, 2.0]),
        ("3 -1 roll", &[2.0, 3.0, 1.0]),
        ("2 5 roll", &[1.0, 3.0, 2.0]),
        ("0 2 roll", &[1.0, 2.0, 3.0]),
    ];
    for (program, want) in cases {
        let got = calculate(program, &[1.0, 2.0, 3.0], want.len());
        assert_eq!(got.as_deref(), Some(want), "{program}");
    }
    // What is below the results is left.
    assert_eq!(calculate("", &[1.0, 2.0], 1), Some(vec![2.0]));
}

#[test]
fn errors_of_a_program() {
    let cases = [
        // Its text.
        "what",
        "16#ff",
        "1 2 (x)",
        "inf",
        "1.2.3",
        "-",
        "1 }{ 2",
        "1 } 2",
        "{ 1",
        "{ 1 }",
        "{ 1 } 2",
        "{ 1 } if",
        "true { 1 } { 2 } if",
        "true { 1 } ifelse",
        "true { 1 } 2 { 3 } ifelse",
        "{ 1 } { 2 } { 3 }",
        "true if",
        // Its values.
        "",
        "true",
        "1 { 2 } if",
        "true 1 add",
        "true 1 and",
        "1.5 2 and",
        "1.5 not",
        "add",
        "1 0 div",
        "1 0 idiv",
        "1.5 2 idiv",
        "1 0 mod",
        "0 ln",
        "-1 sqrt",
        "-2147483648 -1 idiv",
        "1 2 copy",
        "1 -1 copy",
        "1 1 index",
        "1 2 1 roll",
        "1 -1 1 roll",
        "1 1 1e9 roll 1e30 cvi 1 bitshift",
    ];
    for program in cases {
        assert_eq!(calculate(program, &[], 1), None, "{program}");
    }
}

#[test]
fn a_program_is_bounded() {
    assert!(calculate(&"1 ".repeat(100), &[], 1).is_some());
    assert!(calculate(&"1 ".repeat(101), &[], 1).is_none());
    assert!(calculate(&"1 ".repeat(100), &[0.0], 1).is_none());
    assert!(calculate(&format!("{} 60 copy", "1 ".repeat(60)), &[], 1).is_none());

    // Blocks nest without recursion.
    let n = 100_000;
    let deep = format!("{}7{}", "true {".repeat(n), "} if".repeat(n));
    assert_eq!(calculate(&deep, &[], 1), Some(vec![7.0]));
    let open = "{".repeat(n);
    assert_eq!(calculate(&open, &[], 1), None);
    assert_eq!(calculate(&format!("{open}{}", "}".repeat(n)), &[], 1), None);
}
