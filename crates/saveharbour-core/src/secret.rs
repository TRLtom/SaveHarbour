//! A value that must never be printed.

use std::fmt;

/// Wraps a secret. `Debug` and `Display` are redacted, and there is deliberately
/// no `Clone`, `Serialize`, `Deref` or `AsRef`: the only way in is
/// [`Secret::expose`], whose call sites `tests/architecture.rs` pins down.
pub struct Secret<T>(T);

impl<T> Secret<T> {
    /// Wrap a value.
    pub fn new(value: T) -> Self {
        Self(value)
    }

    /// The value itself. Only for handing it to whatever needs the bytes.
    pub fn expose(&self) -> &T {
        &self.0
    }
}

impl<T> From<T> for Secret<T> {
    fn from(value: T) -> Self {
        Self(value)
    }
}

impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

impl<T> fmt::Display for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, thiserror::Error)]
    #[error("login with {token} failed")]
    struct Inner {
        token: Secret<String>,
    }

    #[derive(Debug, thiserror::Error)]
    #[error("sync: {source}")]
    struct Outer {
        #[from]
        source: Inner,
    }

    #[test]
    fn redaction_holds_in_nested_errors() {
        let outer = Outer::from(Inner { token: Secret::new("hunter2".into()) });
        let io = std::io::Error::other(outer);
        let e = crate::Error::RecoveryPending {
            game: "g".into(),
            cause: Box::new(crate::Error::Io { path: "p".into(), source: io }),
        };
        for text in [format!("{e}"), format!("{e:?}"), format!("{e:#?}")] {
            assert!(!text.contains("hunter2"), "{text}");
            assert!(text.contains("Secret(***)"), "{text}");
        }
        let nested = Secret::new(vec![Some("hunter2")]);
        assert_eq!(format!("{nested:?} {nested} {nested:>40}"), ["Secret(***)"; 3].join(" "));
        assert_eq!(nested.expose()[0], Some("hunter2"));
    }
}
