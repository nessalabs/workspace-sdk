//! AWS's Signature Version 4, for one form sent to the root of a service.
//! <https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-create-signed-request.html>
use crate::ports::AwsCredentials;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write,
    time::{SystemTime, UNIX_EPOCH},
};

const ALGORITHM: &str = "AWS4-HMAC-SHA256";

/// What a signature is made for.
pub(super) struct Scope<'a> {
    pub region: &'a str,
    pub service: &'a str,
    /// From [`now`].
    pub date: &'a str,
}
pub(super) struct Request<'a> {
    pub method: &'a str,
    /// The query, sorted and encoded.
    pub query: &'a str,
    /// Lower case names, sorted, and what each holds.
    pub headers: &'a [(&'a str, &'a str)],
    pub body: &'a [u8],
}

/// The `Authorization` header of `request`.
pub(super) fn authorization(
    credentials: &AwsCredentials,
    scope: &Scope<'_>,
    request: &Request<'_>,
) -> String {
    let names: Vec<_> = request.headers.iter().map(|(name, _)| *name).collect();
    let names = names.join(";");
    let mut headers = String::new();
    for (name, value) in request.headers {
        // Writing to a string does not fail.
        let _ = writeln!(headers, "{name}:{value}");
    }
    let canonical = format!(
        "{}\n/\n{}\n{headers}\n{names}\n{}",
        request.method,
        request.query,
        hex(&Sha256::digest(request.body))
    );
    let day = scope.date.split('T').next().unwrap_or_default();
    let within = format!("{day}/{}/{}/aws4_request", scope.region, scope.service);
    let to_sign = format!(
        "{ALGORITHM}\n{}\n{within}\n{}",
        scope.date,
        hex(&Sha256::digest(canonical.as_bytes()))
    );
    let first = zeroize::Zeroizing::new(format!("AWS4{}", credentials.secret.expose()));
    let mut key = mac(first.as_bytes(), day);
    for part in [scope.region, scope.service, "aws4_request"] {
        key = mac(&key, part);
    }
    format!(
        "{ALGORITHM} Credential={}/{within}, SignedHeaders={names}, Signature={}",
        credentials.id,
        hex(&mac(&key, &to_sign))
    )
}

fn mac(key: &[u8], text: &str) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().into()
}
pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `pairs` as a form, sorted by name.
pub(super) fn form(pairs: &[(String, String)]) -> String {
    let mut pairs: Vec<_> = pairs.iter().collect();
    pairs.sort();
    let encoded = |(name, value): &(String, String)| format!("{}={}", encode(name), encode(value));
    let pairs: Vec<_> = pairs.into_iter().map(encoded).collect();
    pairs.join("&")
}
fn encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// This moment as AWS writes it, `20150830T123600Z`.
pub(super) fn now() -> String {
    // A clock before 1970 gets a request refused, like any wrong clock.
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    date(since.unwrap_or_default().as_secs())
}
/// Days to a date by Howard Hinnant's `civil_from_days`, for days from 1970.
fn date(unix_seconds: u64) -> String {
    let (days, seconds) = (unix_seconds / 86_400, unix_seconds % 86_400);
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    // Counted from March, so that a leap day is a year's last.
    let from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * from_march + 2) / 5 + 1;
    let month = if from_march < 10 {
        from_march + 3
    } else {
        from_march - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    let (hour, minute, second) = (seconds / 3_600, seconds / 60 % 60, seconds % 60);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::AccessKey;

    /// The example AWS publishes with the algorithm.
    #[test]
    fn a_request_is_signed_as_aws_signs_its_example() {
        let credentials = AwsCredentials {
            id: "AKIDEXAMPLE".into(),
            secret: AccessKey::new("wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY").unwrap(),
            session: None,
        };
        let scope = Scope {
            region: "us-east-1",
            service: "iam",
            date: "20150830T123600Z",
        };
        let request = Request {
            method: "GET",
            query: "Action=ListUsers&Version=2010-05-08",
            headers: &[
                (
                    "content-type",
                    "application/x-www-form-urlencoded; charset=utf-8",
                ),
                ("host", "iam.amazonaws.com"),
                ("x-amz-date", "20150830T123600Z"),
            ],
            body: b"",
        };
        assert_eq!(
            authorization(&credentials, &scope, &request),
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/iam/aws4_request, \
             SignedHeaders=content-type;host;x-amz-date, \
             Signature=5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7"
        );
    }

    #[test]
    fn a_moment_is_written_as_aws_writes_it() {
        for (seconds, expected) in [
            (0, "19700101T000000Z"),
            (951_782_399, "20000228T235959Z"),
            (951_782_400, "20000229T000000Z"),
            (951_868_800, "20000301T000000Z"),
            (1_440_938_160, "20150830T123600Z"),
            (1_798_761_599, "20261231T235959Z"),
            (1_798_761_600, "20270101T000000Z"),
            (4_107_542_400, "21000301T000000Z"),
        ] {
            assert_eq!(date(seconds), expected);
        }
    }

    #[test]
    fn a_form_is_sorted_and_everything_but_plain_text_is_escaped() {
        let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        let pairs = [pair("b", "é\n+"), pair("a.1", "1 2~")];
        assert_eq!(form(&pairs), "a.1=1%202~&b=%C3%A9%0A%2B");
    }
}
