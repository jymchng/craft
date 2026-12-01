//! Internal macros shared by the wire modules.

/// Defines a forward-compatible string enum.
///
/// Every generated enum has an extra `Unknown` variant that absorbs values
/// introduced by newer peers (`#[serde(other)]`), plus `as_str()` and
/// `Display`. `Unknown` serializes as `"unknown"` and is never produced by a
/// conforming sender; receivers should treat it as "something I cannot
/// interpret" and fall back to generic rendering.
macro_rules! wire_enum {
    (
        $(#[$meta:meta])*
        $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident => $wire:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        pub enum $name {
            $( $(#[$vmeta])* #[serde(rename = $wire)] $variant, )+
            /// A value introduced by a newer protocol revision.
            #[serde(rename = "unknown", other)]
            Unknown,
        }

        impl $name {
            /// All known (non-`Unknown`) variants.
            pub const KNOWN: &'static [Self] = &[ $( Self::$variant ),+ ];

            /// The wire string.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $( Self::$variant => $wire, )+
                    Self::Unknown => "unknown",
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}
