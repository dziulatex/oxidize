use super::*;
use proptest::prelude::*;

#[test]
fn base64_examples() {
    assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
    assert_eq!(
        base64_decode("aGVsbG8").unwrap(),
        b"hello",
        "padding optional"
    );
    assert_eq!(
        base64_decode("-_8").unwrap(),
        [0xfb, 0xff],
        "URL-safe alphabet"
    );
    assert!(base64_decode("a").is_none());
    assert!(base64_decode("aGVsbG8=x").is_none());
    assert!(base64_decode("a*b=").is_none());
    assert_eq!(base64_encode(b"hi"), "aGk=");
}

#[test]
fn csv_examples() {
    assert_eq!(parse_csv("a,b,,c").unwrap(), ["a", "b", "", "c"]);
    assert_eq!(
        parse_csv(r#""x, y","say ""hi""",z"#).unwrap(),
        ["x, y", r#"say "hi""#, "z"]
    );
    assert!(parse_csv(r#""open"#).is_err());
    assert!(parse_csv(r#""a"b"#).is_err());
}

#[test]
fn query_and_url_examples() {
    let q = parse_query("?a=1&b=x%20y&c=a+b&flag&a=2&bad=%zz");
    assert_eq!(q["a"], "2");
    assert_eq!(q["b"], "x y");
    assert_eq!(q["c"], "a b");
    assert_eq!(q["flag"], "");
    assert_eq!(q["bad"], "%zz");
    let u = Url::parse("mysql://user:p%40ss@db.local:3306/blog?charset=utf8#frag").unwrap();
    assert_eq!(
        u,
        Url {
            scheme: "mysql".into(),
            host: "db.local".into(),
            port: Some(3306),
            user: Some("user".into()),
            pass: Some("p@ss".into()),
            path: "blog".into(),
            query: Some("charset=utf8".into()),
            fragment: Some("frag".into()),
        }
    );
    assert_eq!(Url::parse("redis://cache").unwrap().port, None);
    assert!(Url::parse("no-scheme").is_none());
    assert!(Url::parse("http://h:notaport/").is_none());
}

#[test]
fn param_resolution() {
    let p = [("app.name", "Blog"), ("dir", "/var")];
    assert_eq!(
        resolve_params("%dir%/%app.name%.log 100%%", &p).unwrap(),
        "/var/Blog.log 100%"
    );
    assert_eq!(resolve_params("50% off", &p).unwrap(), "50% off");
    assert_eq!(resolve_params("%nope%", &p).unwrap_err(), "nope");
}

proptest! {
    #[test]
    fn base64_roundtrip(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
        prop_assert_eq!(base64_decode(&base64_encode(&bytes)).unwrap(), bytes);
    }

    #[test]
    fn csv_roundtrip(fields in prop::collection::vec("[ -~]{0,8}", 1..6)) {
        prop_assert_eq!(parse_csv(&format_csv(&fields)).unwrap(), fields);
    }

    #[test]
    fn query_roundtrip(pairs in prop::collection::btree_map("[a-z]{1,6}", "\\PC{0,8}", 0..5)) {
        let q: Vec<String> = pairs.iter().map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v))).collect();
        prop_assert_eq!(parse_query(&q.join("&")), pairs);
    }

    #[test]
    fn url_roundtrip(
        scheme in "[a-z][a-z0-9+]{0,6}",
        host in "[a-z0-9.-]{1,12}",
        port in prop::option::of(any::<u16>()),
        user in prop::option::of("\\PC{1,6}"),
        path in "[a-z0-9/]{0,10}",
    ) {
        let auth = user.as_ref().map(|u| format!("{}@", url_encode(u))).unwrap_or_default();
        let port_s = port.map(|p| format!(":{p}")).unwrap_or_default();
        let u = Url::parse(&format!("{scheme}://{auth}{host}{port_s}/{path}")).unwrap();
        prop_assert_eq!(u.scheme, scheme);
        prop_assert_eq!(u.host, host);
        prop_assert_eq!(u.port, port);
        prop_assert_eq!(u.user, user);
        prop_assert_eq!(u.path, path);
    }

    #[test]
    fn resolve_without_percent_is_identity(s in "[^%]*") {
        prop_assert_eq!(resolve_params(&s, &[]).unwrap(), s);
    }
}
