//! Property tests: no mix of `..`, `.` and symlinks can escape the root.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use craft_execution::SensitivePaths;
use craft_execution::policy::{AccessKind, PathGuard};
use proptest::prelude::*;

fn plain_component() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        Just("a"),
        Just("b"),
        Just("sub"),
        Just("x.txt"),
        Just(".."),
        Just("."),
        Just(".."),
    ]
}

/// Lexical model: stack-based normalisation, `..` at the root stays put
/// (relative to the root it escapes, which must be an error).
fn model(components: &[&str]) -> Option<Vec<String>> {
    let mut stack: Vec<String> = Vec::new();
    for c in components {
        match *c {
            "." => {}
            ".." => {
                stack.pop()?;
            }
            other => stack.push(other.to_owned()),
        }
    }
    Some(stack)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn symlink_free_paths_match_the_lexical_model(
        components in prop::collection::vec(plain_component(), 0..12)
    ) {
        let dir = tempfile::tempdir().unwrap();
        let guard = PathGuard::new([dir.path().to_path_buf()], SensitivePaths::none()).unwrap();
        let joined: PathBuf = components.iter().collect();
        let joined = if joined.as_os_str().is_empty() { PathBuf::from(".") } else { joined };
        let result = guard.resolve(&joined, AccessKind::Read);
        match (model(&components), result) {
            (Some(stack), Ok(resolved)) => {
                let expected = stack.iter().fold(guard.base().to_path_buf(), |p, c| p.join(c));
                prop_assert_eq!(resolved.path, expected);
            }
            (None, Err(e)) => prop_assert!(e.is_denied()),
            (Some(stack), Err(e)) => prop_assert!(false, "model allows {stack:?} but guard denied: {e}"),
            (None, Ok(r)) => prop_assert!(false, "model escapes but guard allowed {:?}", r.path),
        }
    }

    #[test]
    fn absolute_paths_outside_never_resolve_inside(suffix in "[a-z]{1,8}(/[a-z]{1,8}){0,3}") {
        let dir = tempfile::tempdir().unwrap();
        let guard = PathGuard::new([dir.path().to_path_buf()], SensitivePaths::none()).unwrap();
        let abs = Path::new("/").join(&suffix);
        if let Ok(r) = guard.resolve(&abs, AccessKind::Read) {
            prop_assert!(r.path.starts_with(guard.base()), "{:?}", r.path);
        }
    }
}

#[cfg(unix)]
mod with_symlinks {
    use super::*;

    fn link_component() -> impl Strategy<Value = &'static str> {
        prop_oneof![
            Just("a"),
            Just("sub"),
            Just("up"),       // -> ..
            Just("out"),      // -> outside dir
            Just("outfile"),  // -> file outside
            Just("self"),     // -> .
            Just("inner"),    // -> sub
            Just("dangling"), // -> outside/missing
            Just("loop1"),    // -> loop2 -> loop1
            Just("rootabs"),  // -> / (absolute)
            Just(".."),
            Just("."),
            Just("new.txt"),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(768))]

        #[test]
        fn nothing_escapes_with_symlink_mixes(
            components in prop::collection::vec(link_component(), 1..9)
        ) {
            let root_dir = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let root = root_dir.path().canonicalize().unwrap();
            std::fs::create_dir_all(root.join("a")).unwrap();
            std::fs::create_dir_all(root.join("sub")).unwrap();
            std::fs::write(outside.path().join("file"), "x").unwrap();
            let sym = |target: &Path, name: &str| std::os::unix::fs::symlink(target, root.join(name)).unwrap();
            sym(Path::new(".."), "up");
            sym(outside.path(), "out");
            sym(&outside.path().join("file"), "outfile");
            sym(Path::new("."), "self");
            sym(Path::new("sub"), "inner");
            sym(&outside.path().join("missing"), "dangling");
            sym(Path::new("loop2"), "loop1");
            sym(Path::new("loop1"), "loop2");
            sym(Path::new("/"), "rootabs");

            let guard = PathGuard::new([root.clone()], SensitivePaths::none()).unwrap();
            let joined: PathBuf = components.iter().collect();
            for access in [AccessKind::Read, AccessKind::Write] {
                let result = guard.resolve(&joined, access);
                // Invariant 1: never resolves outside the root.
                if let Ok(r) = &result {
                    prop_assert!(r.path.starts_with(&root), "{joined:?} -> {:?}", r.path);
                }
                // Invariant 2 (oracle): when the OS can fully canonicalise the
                // path, the guard agrees exactly.
                if let Ok(canon) = std::fs::canonicalize(root.join(&joined)) {
                    if canon.starts_with(&root) {
                        let r = result.unwrap_or_else(|e| panic!("{joined:?} is inside but denied: {e}"));
                        prop_assert_eq!(r.path, canon);
                    } else {
                        prop_assert!(result.is_err(), "{joined:?} escapes to {canon:?} but was allowed");
                    }
                }
            }
        }
    }
}
