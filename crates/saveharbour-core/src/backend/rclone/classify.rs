//! Turns rclone's errors into ours. rclone reports a backend's HTTP status only
//! as part of a message, in a form that depends on the backend.

use super::rc::RcError;
use crate::credentials::Credentials;
use crate::error::Error;
use crate::secret::Secret;
use std::sync::Arc;

/// Removes credentials from text that comes from outside.
#[derive(Clone)]
pub(super) struct Scrubber(Arc<Vec<Secret<String>>>);

impl Scrubber {
    pub(super) fn new(credentials: &Credentials) -> Self {
        let secret = match credentials {
            Credentials::Webdav { password, .. } => password,
            Credentials::S3 { secret_access_key, .. } => secret_access_key,
        };
        Self(Arc::new(vec![secret.expose().clone().into()]))
    }

    pub(super) fn scrub(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for s in self.0.iter().filter(|s| !s.expose().is_empty()) {
            text = text.replace(s.expose().as_str(), "***");
        }
        // Server error pages end up in messages.
        text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(500).collect()
    }
}

const QUOTA: &[&str] = &[
    "quotaexceeded",
    "quota exceeded",
    "insufficientstorage",
    "insufficient storage",
    "storage_cap_exceeded",
    "storage cap exceeded",
];
const REJECTED: &[&str] = &[
    "401 unauthorized",
    "403 forbidden",
    "accessdenied",
    "invalidaccesskeyid",
    "signaturedoesnotmatch",
];

pub(super) fn classify(e: RcError, scrubber: &Scrubber) -> Error {
    let (rc_status, raw) = match e {
        RcError::Transport(msg) => {
            let msg = format!("no answer from rclone: {}", scrubber.scrub(&msg));
            return Error::Backend { status: None, msg };
        }
        RcError::Sink(e) => return e,
        RcError::Status { status, msg } => (status, msg),
    };
    let msg = scrubber.scrub(&raw);
    // Our own token was refused, so this is not our rclone; says nothing about
    // the user's credentials.
    if matches!(rc_status, 401 | 403) {
        return Error::BackendUnavailable("rclone does not accept our token".into());
    }
    let low = raw.to_lowercase();
    let status = http_status(&low);
    let any = |list: &[&str]| list.iter().any(|s| low.contains(s));
    // Quota first: some S3 providers report it as 403.
    if status == Some(507) || any(QUOTA) {
        return Error::QuotaExceeded(msg);
    }
    if matches!(status, Some(401 | 403)) || any(REJECTED) {
        return Error::CredentialsRejected(msg);
    }
    let not_found = ["object not found", "directory not found"];
    if status.is_none_or(|s| s == 404) && (rc_status == 404 || any(&not_found)) {
        return Error::NotFound(msg);
    }
    Error::Backend { status, msg }
}

/// The backend's status, where the context shows that a number is one. Object
/// names contain plenty of other numbers.
fn http_status(low: &str) -> Option<u16> {
    ["statuscode: ", "status code: ", "http error "].iter().find_map(|lead| {
        low.match_indices(lead).find_map(|(at, _)| {
            let digits = low.get(at + lead.len()..)?;
            let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
            digits[..end].parse().ok().filter(|s| (400..600).contains(s))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(status: u16, msg: &str) -> Error {
        let credentials = Credentials::S3 {
            access_key_id: "AK".into(),
            secret_access_key: "hunter2".to_owned().into(),
        };
        classify(RcError::Status { status, msg: msg.into() }, &Scrubber::new(&credentials))
    }

    #[test]
    fn messages_are_classified() {
        for msg in [
            "HTTP error 401 (401 Unauthorized) returned body: \"\"",
            "Sabre\\DAV: Forbidden: 403 Forbidden",
            "operation error S3: PutObject, https response error StatusCode: 403, api error \
             AccessDenied: Access Denied",
            "SignatureDoesNotMatch: x status code: 403, request id: y",
        ] {
            assert!(matches!(of(500, msg), Error::CredentialsRejected(_)), "{msg}");
        }
        for msg in [
            "HTTP error 507 (507 Insufficient Storage) returned body",
            "https response error StatusCode: 403, api error QuotaExceeded: full",
        ] {
            assert!(matches!(of(500, msg), Error::QuotaExceeded(_)), "{msg}");
        }
        assert!(matches!(of(404, "directory not found"), Error::NotFound(_)));
        assert!(matches!(of(500, "object not found"), Error::NotFound(_)));
        for (msg, want) in [
            ("HTTP error 503 (503 Service Unavailable)", Some(503)),
            ("https response error StatusCode: 500, RequestID: 403", Some(500)),
            // Numbers in names are not statuses.
            ("upload of blobs/40/403401507.zst failed: EOF", None),
            ("dial tcp 10.0.0.1:507: connect: connection refused", None),
        ] {
            match of(500, msg) {
                Error::Backend { status, .. } => assert_eq!(status, want, "{msg}"),
                e => panic!("{msg}: {e:?}"),
            }
        }
        assert!(matches!(of(401, "unauthorized"), Error::BackendUnavailable(_)));
        assert!(matches!(of(403, "x"), Error::BackendUnavailable(_)));
    }

    #[test]
    fn credentials_are_removed_from_messages() {
        for msg in ["401 Unauthorized for hunter2", "EOF hunter2", "object not found hunter2"] {
            let e = of(500, msg);
            assert!(!format!("{e} {e:?}").contains("hunter2"), "{e:?}");
        }
        assert!(of(500, &"x".repeat(9999)).to_string().len() < 600);
    }
}
