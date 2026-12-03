use super::*;
use crate::expression::ast::print;
use proptest::prelude::*;

fn p(src: &str) -> Expr {
    parse(src).unwrap().without_positions()
}

fn name(n: &str) -> Expr {
    Expr::Name {
        name: n.into(),
        pos: 0,
    }
}

fn bin(op: BinOp, l: Expr, r: Expr) -> Expr {
    Expr::Binary {
        op,
        left: Box::new(l),
        right: Box::new(r),
    }
}

#[test]
fn precedence_and_associativity() {
    use BinOp::*;
    assert_eq!(
        p("1 + 2 * 3"),
        bin(Add, Expr::Int(1), bin(Mul, Expr::Int(2), Expr::Int(3)))
    );
    assert_eq!(
        p("1 - 2 - 3"),
        bin(Sub, bin(Sub, Expr::Int(1), Expr::Int(2)), Expr::Int(3))
    );
    assert_eq!(
        p("2 ** 3 ** 2"),
        bin(Pow, Expr::Int(2), bin(Pow, Expr::Int(3), Expr::Int(2)))
    );
    assert_eq!(
        p("a or b and c"),
        bin(Or, name("a"), bin(And, name("b"), name("c")))
    );
    assert_eq!(
        p("'a' ~ 1 + 2"),
        bin(
            Add,
            bin(Concat, Expr::Str("a".into()), Expr::Int(1)),
            Expr::Int(2)
        )
    );
    // Symfony gotcha: `not` binds tighter than comparisons.
    assert_eq!(
        p("not a == b"),
        bin(
            Eq,
            Expr::Unary {
                op: UnaryOp::Not,
                expr: Box::new(name("a"))
            },
            name("b")
        )
    );
    assert_eq!(
        p("-a.b"),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr: Box::new(Expr::GetAttr {
                object: Box::new(name("a")),
                name: "b".into(),
                args: None,
                nullsafe: false
            }),
        }
    );
    assert_eq!(
        p("a ?? b or c"),
        bin(Coalesce, name("a"), bin(Or, name("b"), name("c")))
    );
    assert_eq!(
        p("x not in 1..3"),
        bin(NotIn, name("x"), bin(Range, Expr::Int(1), Expr::Int(3)))
    );
}

#[test]
fn literals_calls_and_access() {
    assert_eq!(
        p("[1, 'a', true, null, 2.5]"),
        Expr::Array(vec![
            Expr::Int(1),
            Expr::Str("a".into()),
            Expr::Bool(true),
            Expr::Null,
            Expr::Float(2.5)
        ])
    );
    assert_eq!(
        p("{a: 1, 'b c': 2, 3: 4, (x): 5}"),
        Expr::Hash(vec![
            (Expr::Str("a".into()), Expr::Int(1)),
            (Expr::Str("b c".into()), Expr::Int(2)),
            (Expr::Int(3), Expr::Int(4)),
            (name("x"), Expr::Int(5)),
        ])
    );
    assert_eq!(
        p("service('m').send('x', 2)?.id[0]"),
        Expr::Index {
            object: Box::new(Expr::GetAttr {
                object: Box::new(Expr::GetAttr {
                    object: Box::new(Expr::Function {
                        name: "service".into(),
                        args: vec![Expr::Str("m".into())],
                        pos: 0
                    }),
                    name: "send".into(),
                    args: Some(vec![Expr::Str("x".into()), Expr::Int(2)]),
                    nullsafe: false,
                }),
                name: "id".into(),
                args: None,
                nullsafe: true,
            }),
            index: Box::new(Expr::Int(0)),
        }
    );
    assert!(
        matches!(p("a ? b"), Expr::Conditional { then: Some(_), otherwise, .. } if *otherwise == Expr::Null)
    );
    assert!(matches!(p("a ?: b"), Expr::Conditional { then: None, .. }));
}

#[test]
fn syntax_errors_have_symfony_messages() {
    let err = |src: &str| parse(src).unwrap_err().render(src);
    assert_eq!(err("foo(1))"), "Unexpected token \"punctuation\" of value \")\" around position 7 for expression `foo(1))`.");
    assert_eq!(
        err("1 +"),
        "Unexpected token \"end of expression\" around position 4 for expression `1 +`."
    );
    assert_eq!(
        err("[1 2]"),
        "Unexpected token \"number\" of value \"2\" around position 4 for expression `[1 2]`."
    );
    assert!(err("{[1]: 2}").starts_with("A hash key must be a quoted string"));
    assert!(
        err("a.1").starts_with("Expected name, got \"number\" of value \"1\" around position 3")
    );
    assert_eq!(
        parse("service('x')").unwrap(),
        Expr::Function {
            name: "service".into(),
            args: vec![Expr::Str("x".into())],
            pos: 1
        }
    );
}

fn leaf() -> impl Strategy<Value = Expr> {
    prop_oneof![
        Just(Expr::Null),
        any::<bool>().prop_map(Expr::Bool),
        (0i64..1000).prop_map(Expr::Int),
        prop_oneof![Just(0.5), Just(1.25), Just(2.0)].prop_map(Expr::Float),
        "[a-z '\\\\]{0,4}".prop_map(Expr::Str),
        prop_oneof![Just("a"), Just("foo"), Just("container")].prop_map(name),
    ]
}

fn tree() -> impl Strategy<Value = Expr> {
    leaf().prop_recursive(4, 40, 3, |inner| {
        let ops: Vec<BinOp> = BinOp::ALL.iter().map(|(_, op, _)| *op).collect();
        let b = |e: Expr| Box::new(e);
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..3).prop_map(Expr::Array),
            prop::collection::vec(
                (
                    prop_oneof![
                        "[a-z]{1,3}".prop_map(Expr::Str),
                        (0i64..9).prop_map(Expr::Int)
                    ],
                    inner.clone()
                ),
                0..3
            )
            .prop_map(Expr::Hash),
            (
                prop_oneof![Just("service"), Just("f")],
                prop::collection::vec(inner.clone(), 0..3)
            )
                .prop_map(|(n, args)| Expr::Function {
                    name: n.into(),
                    args,
                    pos: 0
                }),
            (
                prop_oneof![Just(UnaryOp::Not), Just(UnaryOp::Neg), Just(UnaryOp::Plus)],
                inner.clone()
            )
                .prop_map(move |(op, e)| Expr::Unary { op, expr: b(e) }),
            (prop::sample::select(ops), inner.clone(), inner.clone()).prop_map(
                move |(op, l, r)| Expr::Binary {
                    op,
                    left: b(l),
                    right: b(r)
                }
            ),
            (
                inner.clone(),
                prop::option::of(inner.clone()),
                inner.clone()
            )
                .prop_map(move |(c, t, o)| {
                    Expr::Conditional {
                        cond: b(c),
                        then: t.map(b),
                        otherwise: b(o),
                    }
                }),
            (
                inner.clone(),
                prop_oneof![Just("b"), Just("len"), Just("contains")],
                prop::option::of(prop::collection::vec(inner.clone(), 0..2)),
                any::<bool>()
            )
                .prop_map(move |(o, n, args, nullsafe)| Expr::GetAttr {
                    object: b(o),
                    name: n.into(),
                    args,
                    nullsafe
                }),
            (inner.clone(), inner).prop_map(move |(o, i)| Expr::Index {
                object: b(o),
                index: b(i)
            }),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Printing with minimal parentheses and parsing back gives the same tree,
    /// which checks precedence, associativity and escaping together.
    #[test]
    fn print_then_parse_roundtrip(e in tree()) {
        let printed = print(&e);
        let parsed = parse(&printed).map_err(|err| TestCaseError::fail(err.render(&printed)))?;
        prop_assert_eq!(parsed.without_positions(), e, "printed as `{}`", printed);
    }
}
