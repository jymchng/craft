//! Credentials on the wire: secrets serialize transparently (the server must
//! read them) but never appear in `Debug` or `Display` output, so logging a
//! request or an error cannot leak a token.

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_protocol::methods::{Credentials, Secret};
use serde_json::json;

fn token_value() -> String {
    // Assembled at runtime so the source contains no secret-shaped literal.
    ["tok", "value", "1f2e3d"].join("-")
}

#[test]
fn secret_is_transparent_on_the_wire_and_hidden_in_formatting() {
    let raw = token_value();
    let secret = Secret::new(raw.clone());
    assert_eq!(secret.expose(), raw);
    assert_eq!(serde_json::to_value(&secret).unwrap(), json!(raw));
    assert_eq!(
        serde_json::from_value::<Secret>(json!(raw)).unwrap(),
        secret
    );
    assert_eq!(format!("{secret:?}"), "Secret(<redacted>)");
    assert_eq!(secret.to_string(), "<redacted>");
}

#[test]
fn credentials_debug_never_contains_the_token() {
    let raw = token_value();
    let cases = [
        (
            Credentials::ApiToken {
                token: Secret::new(raw.clone()),
            },
            "Credentials::ApiToken(<redacted>)",
            json!({ "type": "api_token", "token": raw }),
        ),
        (
            Credentials::Session {
                token: Secret::new(raw.clone()),
            },
            "Credentials::Session(<redacted>)",
            json!({ "type": "session", "token": raw }),
        ),
        (
            Credentials::LocalOwner {
                proof: Some(Secret::new(raw.clone())),
            },
            "Credentials::LocalOwner",
            json!({ "type": "local_owner", "proof": raw }),
        ),
    ];
    for (credentials, debug, wire) in cases {
        let shown = format!("{credentials:?}");
        assert_eq!(shown, debug);
        assert!(!shown.contains(&raw));
        // Nested in another Debug (e.g. a logged params struct) it stays hidden.
        assert!(!format!("{:?}", Some(&credentials)).contains(&raw));
        assert_eq!(serde_json::to_value(&credentials).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<Credentials>(wire).unwrap(),
            credentials
        );
    }
    // A local owner without proof omits the field entirely.
    assert_eq!(
        serde_json::to_value(Credentials::LocalOwner { proof: None }).unwrap(),
        json!({ "type": "local_owner" })
    );
}
