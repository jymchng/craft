#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_observability::{REDACTED, Redactor, Secret};
use proptest::prelude::*;
use serde_json::json;

static SHARED: std::sync::LazyLock<Redactor> =
    std::sync::LazyLock::new(|| Redactor::new().unwrap());

fn redactor() -> &'static Redactor {
    &SHARED
}

fn fresh() -> Redactor {
    Redactor::new().unwrap()
}

/// (input, secret substring that must not survive)
const POSITIVES: &[(&str, &str)] = &[
    // Provider and platform key formats
    (
        concat!(
            "key sk-ant",
            "-api03-abcdEFGH1234567890abcdEFGH1234567890 used"
        ),
        "abcdEFGH1234567890abcdEFGH",
    ),
    (
        "OPENAI sk-proj-AbCdEf1234567890AbCdEf1234567890 end",
        "AbCdEf1234567890AbCdEf",
    ),
    (
        "legacy sk-1234567890abcdefghijklmnopqrstuv!",
        "1234567890abcdefghijklmnop",
    ),
    (
        concat!("gh gh", "p_abcdefghijklmnopqrstuvwxyz0123456789 ok"),
        "abcdefghijklmnopqrstuvwxyz0123456789",
    ),
    (
        concat!(
            "pat githu",
            "b_pat_11AAAAAAA0abcdefghijklmnopqrstuvwxyz0123456789 ok"
        ),
        "abcdefghijklmnopqrstuvwxyz0123456789",
    ),
    (
        concat!(
            "slack xo",
            "xb-123456789012-1234567890123-abcdefghijklmnopqrstuvwx"
        ),
        "123456789012-1234567890123",
    ),
    (
        concat!("aws AK", "IAIOSFODNN7EXAMPLE here"),
        concat!("AK", "IAIOSFODNN7EXAMPLE"),
    ),
    (
        concat!("google AI", "zaSyA1234567890abcdefghijklmnopqrstuv end"),
        "SyA1234567890abcdefghijklmnopqrstuv",
    ),
    (
        concat!("stripe sk_l", "ive_abcdefghijklmnopqrstuvwx ok"),
        "abcdefghijklmnopqrstuvwx",
    ),
    (
        concat!("npm np", "m_abcdefghijklmnopqrstuvwxyz0123456789 ok"),
        "abcdefghijklmnopqrstuvwxyz0123456789",
    ),
    (
        concat!("hf h", "f_abcdefghijklmnopqrstuvwxyzABCDEFGH1234 ok"),
        "abcdefghijklmnopqrstuvwxyzABCDEFGH1234",
    ),
    (
        concat!(
            "jwt e",
            "yJhbGciOiJIUzI1NiJ9.e",
            "yJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijklmnop_-xyz"
        ),
        concat!("e", "yJzdWIiOiIxMjM0NTY3ODkwIn0"),
    ),
    // Headers
    ("Authorization: Bearer abc.def.ghi-123", "abc.def.ghi-123"),
    ("authorization=bearer short_tok_1", "short_tok_1"),
    (
        "Proxy-Authorization: Basic dXNlcjpwYXNzd29yZA==",
        "dXNlcjpwYXNzd29yZA",
    ),
    (
        "curl -H 'Authorization: Token abcdef123456' https://x",
        "abcdef123456",
    ),
    ("Cookie: sid=abc123; theme=dark", "abc123"),
    ("Set-Cookie: session=zzz999; HttpOnly", "zzz999"),
    ("x-api-key: k9d8f7g6h5", "k9d8f7g6h5"),
    (
        concat!("got Bearer e", "yJ0eXAiOiJKV1QiLCJhbGciOi in header"),
        concat!("e", "yJ0eXAiOiJKV1QiLCJhbGciOi"),
    ),
    // URLs
    (
        "postgres://craft:s3cr3tpw@db.internal:5432/craft",
        "s3cr3tpw",
    ),
    ("https://user:p%40ss@example.com/path", "p%40ss"),
    ("GET /cb?token=abc123def&x=1", "abc123def"),
    ("GET /cb?x=1&api_key=zzz111yyy", "zzz111yyy"),
    // Key/value shapes
    ("password=hunter2xyz", "hunter2xyz"),
    ("PASSWORD: hunter2xyz", "hunter2xyz"),
    (
        "password = \"correct horse battery\"",
        "correct horse battery",
    ),
    ("db_passwd='p4ssw0rd!'", "p4ssw0rd"),
    ("export OPENAI_API_KEY=abcdef0123456789", "abcdef0123456789"),
    (
        "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        "wJalrXUtnFEMI",
    ),
    ("GITHUB_TOKEN: ghs_shortvalue", "ghs_shortvalue"),
    ("client_secret=abcDEF123", "abcDEF123"),
    ("{\"api_key\":\"abc123def\",\"n\":1}", "abc123def"),
    ("{\"apiKey\": \"abc123def\"}", "abc123def"),
    ("{'password': 'abc123def'}", "abc123def"),
    ("secret: top-secret-value", "top-secret-value"),
    // Secrets embedded in the value of a non-sensitive key (log lines, URLs)
    (
        "{\"message\":\"login password=hunter2xyz ok\",\"level\":\"INFO\"}",
        "hunter2xyz",
    ),
    (
        "{\"message\":\"cfg password=\\\"hunter2 xyz\\\" end\",\"n\":1}",
        "hunter2 xyz",
    ),
    (
        "{\"fields\":{\"message\":\"x [REDACTED] and password=hunter2xyz\",\"a\":1}}",
        "hunter2xyz",
    ),
    ("url=http://x/y?password=abc123def", "abc123def"),
    (
        "msg=\"nested token=abc123def456 inside\" level=info",
        "abc123def456",
    ),
    // Private keys
    (
        concat!(
            "-----",
            "BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA7bq98\nabcdef\n-----END RSA PRIVATE KEY----- trailing"
        ),
        "MIIEpAIBAAKCAQEA7bq98",
    ),
    (
        concat!(
            "-----",
            "BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA"
        ),
        "b3BlbnNzaC1rZXktdjEAAAAA",
    ),
    (
        concat!(
            "-----",
            "BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkq\n-----END PRIVATE KEY-----"
        ),
        "MIIEvQIBADANBgkq",
    ),
];

/// Inputs that must pass through unchanged.
const NEGATIVES: &[&str] = &[
    "max_tokens=4096 input_tokens: 1200 output_tokens=33",
    "cache_read_input_tokens: 512",
    "token_count=7 token_type=Bearer",
    "the token budget is exhausted",
    "author: Jane Doe",
    "monkey=banana keyboard=qwerty",
    "task-force-delta-alpha-bravo-charlie-delta",
    "risk-assessment-framework-for-ai-agents-2024",
    "sk-learn-tutorial",
    "sk-this-is-a-long-kebab-case-word-without-any-digits",
    "bearer of bad news",
    "Bearer authentication scheme",
    "/home/user/.ssh/id_rsa and ~/.aws/credentials",
    "https://example.com/a/b?x=1&page=2",
    "http://user@host/path",
    "postgres://craft@localhost/craft",
    "commit a94a8fe5ccb19ba61c4c0873d391e987982fbbd3",
    "id 550e8400-e29b-41d4-a716-446655440000",
    "api_key_env = ANTHROPIC_API_KEY",
    "{\"token_count\": 5, \"tokens\": 10, \"session_id\": \"abc\"}",
    "passwords must be rotated every 90 days",
    "Enter your password: ",
    "let token = lexer.next_token();",
    "password = $DB_PASSWORD",
    "token: <your-token-here>",
    "password=null secret=false",
    "turn_id=7 session_id=s-1 component=runtime operation=submit",
    concat!(
        "-----",
        "BEGIN CERTIFICATE-----\nMIIDdzCCAl+gAwIBAgIE\n-----END CERTIFICATE-----"
    ),
    "",
    "plain ordinary log line with nothing sensitive",
];

#[test]
fn positives_are_redacted() {
    let r = redactor();
    for (input, secret) in POSITIVES {
        let out = r.redact_str(input);
        assert!(
            !out.contains(secret),
            "secret `{secret}` survived in `{out}` (input `{input}`)"
        );
        assert!(
            out.contains("[REDACTED"),
            "no marker in `{out}` (input `{input}`)"
        );
    }
}

#[test]
fn negatives_are_untouched() {
    let r = redactor();
    for input in NEGATIVES {
        assert_eq!(r.redact_str(input), *input, "false positive");
    }
}

#[test]
fn redaction_is_idempotent_on_the_matrix() {
    let r = redactor();
    for (input, _) in POSITIVES {
        let once = r.redact_str(input).into_owned();
        let twice = r.redact_str(&once).into_owned();
        assert_eq!(once, twice, "not idempotent for `{input}`");
    }
}

#[test]
fn surrounding_text_is_preserved() {
    let r = redactor();
    assert_eq!(
        r.redact_str("before password=hunter2xyz after"),
        "before password=[REDACTED] after"
    );
    assert_eq!(
        r.redact_str("{\"api_key\":\"abc123def\",\"n\":1}"),
        "{\"api_key\":\"[REDACTED]\",\"n\":1}"
    );
    assert_eq!(
        r.redact_str("Authorization: Bearer abc.def.ghi-123"),
        "Authorization: Bearer [REDACTED]"
    );
    assert_eq!(
        r.redact_str("postgres://craft:s3cr3tpw@db:5432/craft"),
        "postgres://craft:[REDACTED]@db:5432/craft"
    );
}

#[test]
fn multiple_secrets_in_one_string() {
    let r = redactor();
    let out = r.redact_str(concat!(
        "a=1 password=aaaaaa token=bbbbbb AK",
        "IAIOSFODNN7EXAMPLE sk-ant",
        "-api03-abcdEFGH1234567890abcdEFGH"
    ));
    for s in [
        "aaaaaa",
        "bbbbbb",
        concat!("AK", "IAIOSFODNN7EXAMPLE"),
        "abcdEFGH1234567890",
    ] {
        assert!(!out.contains(s), "{out}");
    }
    assert!(out.starts_with("a=1 "));
}

#[test]
fn json_values_redact_by_key_and_by_content() {
    let r = redactor();
    let input = json!({
        "model": "m",
        "max_tokens": 100,
        "password": "hunter2xyz",
        "nested": {
            "api_key": "abc",
            "pin": 1234,
            "credentials": { "user": "bob", "pass": "swordfish", "n": 7 },
            "token": 424242,
            "list": [{"secret": "s1"}, "ok", concat!("gh", "p_abcdefghijklmnopqrstuvwxyz0123456789")]
        },
        "env": [
            {"name": "PATH", "value": "/usr/bin"},
            {"name": "AWS_SECRET_ACCESS_KEY", "value": "wJalrXUtnFEMI"}
        ],
        "message": "login with password=hunter2xyz please",
        "flag": true,
        "none": null,
        "headers": {"Authorization": "Bearer xyz.abc", "Content-Type": "application/json"}
    });
    let out = r.redact_value(&input);
    let text = out.to_string();
    for leak in [
        "hunter2xyz",
        "swordfish",
        "wJalrXUtnFEMI",
        concat!("gh", "p_abcdef"),
        "xyz.abc",
        "424242",
        "\"s1\"",
    ] {
        assert!(!text.contains(leak), "{leak} leaked in {text}");
    }
    assert_eq!(out["model"], "m");
    assert_eq!(out["max_tokens"], 100);
    assert_eq!(out["nested"]["pin"], 1234);
    assert_eq!(out["nested"]["credentials"]["user"], REDACTED); // whole subtree under a sensitive key
    assert_eq!(out["nested"]["credentials"]["n"], REDACTED);
    assert_eq!(out["nested"]["list"][1], "ok");
    assert_eq!(out["env"][0]["value"], "/usr/bin");
    assert_eq!(out["env"][1]["value"], REDACTED);
    assert_eq!(out["flag"], true);
    assert!(out["none"].is_null());
    assert_eq!(out["headers"]["Content-Type"], "application/json");
    // Input is untouched.
    assert_eq!(input["password"], "hunter2xyz");
}

#[test]
fn registered_literals_are_scrubbed_in_any_context() {
    let r = fresh();
    r.register_secret("plain-looking-secret-value");
    assert_eq!(
        r.redact_str("see plain-looking-secret-value."),
        "see [REDACTED]."
    );
    let v = r.redact_value(&json!({"note": "x plain-looking-secret-value y"}));
    assert_eq!(v["note"], "x [REDACTED] y");
}

// ---------------------------------------------------------------------------
// Secret<T>
// ---------------------------------------------------------------------------

#[test]
fn secret_never_leaks_through_formatting_or_serde() {
    const VALUE: &str = "super-sensitive-value-123";
    let s = Secret::new(VALUE.to_owned());
    for rendered in [
        format!("{s}"),
        format!("{s:?}"),
        format!("{s:#?}"),
        format!("{s:>40}"),
        serde_json::to_string(&s).unwrap(),
        toml_like(&s),
    ] {
        assert!(!rendered.contains(VALUE), "{rendered}");
        assert!(rendered.contains("REDACTED"), "{rendered}");
    }
    assert_eq!(s.expose(), VALUE);

    // Nested in containers and derived Debug / Serialize.
    #[derive(Debug, serde::Serialize)]
    struct Holder {
        name: &'static str,
        key: Secret<String>,
        keys: Vec<Secret<String>>,
        opt: Option<Secret<String>>,
    }
    let h = Holder {
        name: "n",
        key: Secret::new(VALUE.to_owned()),
        keys: vec![Secret::new(VALUE.to_owned())],
        opt: Some(Secret::new(VALUE.to_owned())),
    };
    assert!(!format!("{h:?}").contains(VALUE));
    assert!(!format!("{h:#?}").contains(VALUE));
    assert!(!serde_json::to_string(&h).unwrap().contains(VALUE));
    assert!(
        !serde_json::to_string_pretty(&serde_json::to_value(&h).unwrap())
            .unwrap()
            .contains(VALUE)
    );
}

fn toml_like(s: &Secret<String>) -> String {
    // Display via a width/precision formatter and to_string both stay redacted.
    let via_to_string = s.to_string();
    format!("{via_to_string}|{s:.3}")
}

#[test]
fn secret_deserializes_transparently_but_does_not_round_trip() {
    let s: Secret<String> = serde_json::from_str("\"abc-123-def\"").unwrap();
    assert_eq!(s.expose(), "abc-123-def");
    let back = serde_json::to_string(&s).unwrap();
    assert_eq!(back, "\"[REDACTED]\"");
    let s2 = s.clone();
    assert_eq!(s2.into_inner(), "abc-123-def");
}

// ---------------------------------------------------------------------------
// Properties
// ---------------------------------------------------------------------------

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    /// Redaction never panics, never grows pathologically, and is idempotent.
    #[test]
    fn redact_is_total_and_idempotent(s in ".{0,200}") {
        let r = redactor();
        let once = r.redact_str(&s).into_owned();
        prop_assert!(once.len() <= s.len() * 4 + 64);
        let twice = r.redact_str(&once).into_owned();
        prop_assert_eq!(once, twice);
    }

    /// A random alphanumeric password in a `password=` pair never survives.
    #[test]
    fn generated_passwords_never_survive(pw in "[A-Za-z0-9]{8,32}") {
        let r = redactor();
        for template in ["password={}", "PASSWORD: {}", "{{\"password\":\"{}\"}}", "export DB_PASSWORD={}", "?token={}&a=1"] {
            let input = template.replace("{}", &pw).replace("{{", "{").replace("}}", "}");
            let out = r.redact_str(&input);
            prop_assert!(!out.contains(&pw), "leaked in {}", out);
        }
    }

    /// Text without any trigger words or key-like shapes is untouched.
    #[test]
    fn benign_prose_is_untouched(words in proptest::collection::vec("[a-z]{1,8}", 0..20)) {
        let s = words.join(" ");
        let r = redactor();
        prop_assert_eq!(r.redact_str(&s), s.as_str());
    }

    /// Registered literals never survive anywhere in a string.
    #[test]
    fn registered_literals_never_survive(secret in "[A-Za-z0-9]{10,24}", pre in "[a-z ]{0,20}", post in "[a-z ]{0,20}") {
        let r = fresh();
        r.register_secret(&secret);
        let input = format!("{pre}{secret}{post}");
        let out = r.redact_str(&input);
        prop_assert!(!out.contains(&secret));
    }
}
