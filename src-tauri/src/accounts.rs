//! OTP account model and parsing of everything a user can paste or scan: otpauth:// URIs,
//! Google Authenticator otpauth-migration:// exports and bare base32 secrets.

use data_encoding::{Encoding, BASE32_NOPAD, BASE64};
use hmac::{Hmac, Mac};
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use prost::Message;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{collections::HashSet, sync::LazyLock};

const MIGRATION_HOTP: i32 = 1;
const MIGRATION_TOTP: i32 = 2;
/// Accounts per QR code, same as Google Authenticator.
const MIGRATION_BATCH_SIZE: usize = 10;

const QUERY: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');
const LABEL: &AsciiSet = &QUERY.remove(b':').remove(b'@').remove(b'/');

/// Real-world secrets often have non-zero trailing bits, which strict base32 rejects.
static BASE32: LazyLock<Encoding> = LazyLock::new(|| {
    let mut spec = BASE32_NOPAD.specification();
    spec.check_trailing_bits = false;
    spec.encoding().unwrap()
});

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum Algorithm {
    #[default]
    SHA1,
    SHA256,
    SHA512,
    MD5,
}

impl Algorithm {
    fn parse(s: &str) -> Result<Self, String> {
        let upper = s.to_uppercase();
        serde_json::from_value(Value::String(upper.clone()))
            .map_err(|_| format!("Unsupported algorithm {upper}"))
    }
}

fn six() -> u32 {
    6
}
fn thirty() -> u64 {
    30
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    #[serde(default)]
    pub name: String,
    pub secret: String,
    #[serde(default)]
    pub issuer: String,
    #[serde(default = "six")]
    pub digits: u32,
    #[serde(default = "thirty")]
    pub period: u64,
    #[serde(default)]
    pub algorithm: Algorithm,
}

impl Account {
    pub fn new(name: impl Into<String>, secret: impl Into<String>) -> Self {
        Account {
            name: name.into(),
            secret: secret.into(),
            issuer: String::new(),
            digits: 6,
            period: 30,
            algorithm: Algorithm::SHA1,
        }
    }

    /// Rejects values that can't produce a code (they'd come from a bad URI or backup).
    pub fn validated(mut self) -> Result<Self, String> {
        self.secret = normalize_secret(&self.secret)?;
        if !(1..=10).contains(&self.digits) {
            return Err(format!("Unsupported number of digits ({})", self.digits));
        }
        if !(1..=86400).contains(&self.period) {
            return Err(format!("Unsupported period ({})", self.period));
        }
        Ok(self)
    }

    fn secret_bytes(&self) -> Vec<u8> {
        BASE32.decode(self.secret.as_bytes()).unwrap_or_default()
    }

    /// RFC 6238 code at a unix time.
    pub fn code_at(&self, unix: u64) -> String {
        fn mac<M: Mac + hmac::digest::KeyInit>(key: &[u8], msg: &[u8]) -> Vec<u8> {
            let mut m = <M as Mac>::new_from_slice(key).expect("HMAC takes any key length");
            m.update(msg);
            m.finalize().into_bytes().to_vec()
        }
        let key = self.secret_bytes();
        let msg = (unix / self.period.max(1)).to_be_bytes();
        let hash = match self.algorithm {
            Algorithm::SHA1 => mac::<Hmac<sha1::Sha1>>(&key, &msg),
            Algorithm::SHA256 => mac::<Hmac<sha2::Sha256>>(&key, &msg),
            Algorithm::SHA512 => mac::<Hmac<sha2::Sha512>>(&key, &msg),
            Algorithm::MD5 => mac::<Hmac<md5::Md5>>(&key, &msg),
        };
        // An MD5 digest is 16 bytes, so the RFC's 4-bit offset can run past its end
        let offset = (hash[hash.len() - 1] & 0xf) as usize;
        let word = (0..4).fold(0u32, |acc, i| {
            acc << 8 | hash.get(offset + i).copied().unwrap_or(0) as u32
        });
        let digits = self.digits.min(10);
        let code = (word & 0x7fff_ffff) as u64 % 10u64.pow(digits);
        format!("{code:0width$}", width = digits as usize)
    }

    pub fn to_uri(&self) -> String {
        let mut uri = format!(
            "otpauth://totp/{}?secret={}",
            utf8_percent_encode(&self.name, LABEL),
            self.secret
        );
        if !self.issuer.is_empty() {
            uri += &format!("&issuer={}", utf8_percent_encode(&self.issuer, QUERY));
        }
        if self.algorithm != Algorithm::SHA1 {
            uri += &format!("&algorithm={:?}", self.algorithm);
        }
        if self.digits != 6 {
            uri += &format!("&digits={}", self.digits);
        }
        if self.period != 30 {
            uri += &format!("&period={}", self.period);
        }
        uri
    }

    /// Google Authenticator's export format has no period field and only 6 or 8 digits.
    pub fn migration_compatible(&self) -> bool {
        self.period == 30 && matches!(self.digits, 6 | 8)
    }

    /// Two accounts are the same if they generate the same codes, whatever they're called.
    fn key(&self) -> (String, u32, u64, Algorithm) {
        (self.secret.clone(), self.digits, self.period, self.algorithm)
    }
}

pub fn normalize_secret(secret: &str) -> Result<String, String> {
    let secret: String = secret
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect::<String>()
        .to_uppercase();
    let secret = secret.trim_end_matches('=');
    if secret.is_empty() || BASE32.decode(secret.as_bytes()).is_err() {
        return Err("Secret is not valid base32".into());
    }
    Ok(secret.to_string())
}

fn default_name() -> String {
    format!("Default- {}", chrono::Local::now().format("%d/%m/%Y"))
}

fn query_param(uri: &str, key: &str) -> Option<String> {
    let query = uri.split_once('?')?.1.split('#').next()?;
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if !k.eq_ignore_ascii_case(key) || v.is_empty() {
            return None;
        }
        let v = v.replace('+', " ");
        Some(percent_decode_str(&v).decode_utf8_lossy().into_owned())
    })
}

fn parse_otpauth_uri(uri: &str) -> Result<Account, String> {
    let rest = &uri["otpauth://".len()..];
    let path = rest.split(['?', '#']).next().unwrap_or("");
    let (kind, label) = path.split_once('/').unwrap_or((path, ""));
    if !kind.eq_ignore_ascii_case("totp") {
        return Err(format!("Only TOTP codes are supported (got {})", kind.to_uppercase()));
    }
    let secret = query_param(uri, "secret").ok_or("URI has no secret")?;
    let label = percent_decode_str(label.trim_start_matches('/')).decode_utf8_lossy().into_owned();
    let issuer = query_param(uri, "issuer")
        .or_else(|| label.split_once(':').map(|(i, _)| i.to_string()))
        .unwrap_or_default();
    let name = [&label, &issuer].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_else(default_name);
    let number = |key: &str, default: u64| match query_param(uri, key) {
        Some(v) => v.trim().parse::<u64>().map_err(|_| format!("Invalid {key} \"{v}\"")),
        None => Ok(default),
    };
    Account {
        name,
        secret,
        issuer,
        digits: number("digits", 6)?.try_into().unwrap_or(0),
        period: number("period", 30)?,
        algorithm: query_param(uri, "algorithm").map_or(Ok(Algorithm::SHA1), |a| Algorithm::parse(&a))?,
    }
    .validated()
}

#[derive(Clone, PartialEq, Message)]
struct OtpParameters {
    #[prost(bytes = "vec", tag = "1")]
    secret: Vec<u8>,
    #[prost(string, tag = "2")]
    name: String,
    #[prost(string, tag = "3")]
    issuer: String,
    #[prost(int32, tag = "4")]
    algorithm: i32,
    #[prost(int32, tag = "5")]
    digits: i32,
    #[prost(int32, tag = "6")]
    r#type: i32,
}

#[derive(Clone, PartialEq, Message)]
struct MigrationPayload {
    #[prost(message, repeated, tag = "1")]
    otp_parameters: Vec<OtpParameters>,
    #[prost(int32, tag = "2")]
    version: i32,
    #[prost(int32, tag = "3")]
    batch_size: i32,
    #[prost(int32, tag = "4")]
    batch_index: i32,
    #[prost(int32, tag = "5")]
    batch_id: i32,
}

/// Returns (accounts, skipped counter-based accounts).
fn parse_migration_uri(uri: &str) -> Result<(Vec<Account>, usize), String> {
    let data = query_param(uri, "data").ok_or("Migration URI has no data")?;
    // query_param turns '+' into ' ' when the URI wasn't percent-encoded
    let data = data.replace(' ', "+");
    let bytes = data_encoding::BASE64_NOPAD
        .decode(data.trim_end_matches('=').as_bytes())
        .map_err(|_| "Migration data is damaged")?;
    let payload = MigrationPayload::decode(&*bytes).map_err(|_| "Migration data is damaged")?;

    let (mut accounts, mut skipped) = (vec![], 0);
    for otp in payload.otp_parameters {
        if otp.r#type == MIGRATION_HOTP {
            skipped += 1;
            continue;
        }
        let prefix = format!("{}:", otp.issuer);
        let name = if !otp.issuer.is_empty() && !otp.name.is_empty() && !otp.name.starts_with(&prefix) {
            prefix + &otp.name
        } else if otp.name.is_empty() {
            otp.issuer.clone()
        } else {
            otp.name
        };
        accounts.push(
            Account {
                name: if name.is_empty() { default_name() } else { name },
                secret: BASE32_NOPAD.encode(&otp.secret),
                issuer: otp.issuer,
                digits: if otp.digits == 2 { 8 } else { 6 },
                period: 30,
                algorithm: match otp.algorithm {
                    2 => Algorithm::SHA256,
                    3 => Algorithm::SHA512,
                    4 => Algorithm::MD5,
                    _ => Algorithm::SHA1,
                },
            }
            .validated()?,
        );
    }
    Ok((accounts, skipped))
}

/// Parses pasted/scanned text: one secret, or any number of URIs on separate lines.
/// Returns (accounts, skipped counter-based accounts).
pub fn parse_any(text: &str) -> Result<(Vec<Account>, usize), String> {
    let text = text.trim();
    if !text.to_lowercase().starts_with("otpauth") {
        return Ok((vec![Account::new(default_name(), normalize_secret(text)?)], 0));
    }
    let (mut accounts, mut skipped) = (vec![], 0);
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let lower = line.to_lowercase();
        if lower.starts_with("otpauth-migration://") {
            let (more, s) = parse_migration_uri(line)?;
            accounts.extend(more);
            skipped += s;
        } else if lower.starts_with("otpauth://") {
            accounts.push(parse_otpauth_uri(line)?);
        } else {
            return Err("Not an otpauth:// URI".into());
        }
    }
    Ok((accounts, skipped))
}

/// Encodes accounts as otpauth-migration:// URIs, one per QR code. Incompatible ones are left out.
pub fn build_migration_uris(accounts: &[Account]) -> Vec<String> {
    let accounts: Vec<_> = accounts.iter().filter(|a| a.migration_compatible()).collect();
    let batches: Vec<_> = accounts.chunks(MIGRATION_BATCH_SIZE).collect();
    let batch_id = (getrandom::u32().expect("system randomness") >> 1) as i32;
    batches
        .iter()
        .enumerate()
        .map(|(index, batch)| {
            let payload = MigrationPayload {
                otp_parameters: batch
                    .iter()
                    .map(|a| OtpParameters {
                        secret: a.secret_bytes(),
                        // We store "Issuer:account" as the name; Google keeps the issuer separately
                        name: a
                            .name
                            .strip_prefix(&format!("{}:", a.issuer))
                            .filter(|_| !a.issuer.is_empty())
                            .unwrap_or(&a.name)
                            .to_string(),
                        issuer: a.issuer.clone(),
                        algorithm: match a.algorithm {
                            Algorithm::SHA1 => 1,
                            Algorithm::SHA256 => 2,
                            Algorithm::SHA512 => 3,
                            Algorithm::MD5 => 4,
                        },
                        digits: if a.digits == 6 { 1 } else { 2 },
                        r#type: MIGRATION_TOTP,
                    })
                    .collect(),
                version: 1,
                batch_size: batches.len() as i32,
                batch_index: index as i32,
                batch_id,
            };
            let data = BASE64.encode(&payload.encode_to_vec());
            format!("otpauth-migration://offline?data={}", utf8_percent_encode(&data, QUERY))
        })
        .collect()
}

/// Picks the incoming accounts that aren't already here. Returns (to_add, already_here).
///
/// "Already here" means the same secret and settings under any name (it may have been renamed).
/// A different account whose name is taken gets a " (2)" style suffix instead of being dropped.
pub fn merge(existing: &[Account], incoming: Vec<Account>) -> (Vec<Account>, usize) {
    let mut known: HashSet<_> = existing.iter().map(Account::key).collect();
    let mut names: HashSet<_> = existing.iter().map(|a| a.name.clone()).collect();
    let (mut to_add, mut already) = (vec![], 0);
    for mut acc in incoming {
        if !known.insert(acc.key()) {
            already += 1;
            continue;
        }
        let base = acc.name.clone();
        let mut n = 2;
        while !names.insert(acc.name.clone()) {
            acc.name = format!("{base} ({n})");
            n += 1;
        }
        to_add.push(acc);
    }
    (to_add, already)
}

/// Storage format, shared with the Python versions: {name: {secret, issuer, ...}} in list order.
pub fn encode_store(accounts: &[Account]) -> String {
    let map: Map<String, Value> = accounts
        .iter()
        .map(|a| {
            let mut v = serde_json::to_value(a).expect("plain data");
            v.as_object_mut().unwrap().shift_remove("name");
            (a.name.clone(), v)
        })
        .collect();
    Value::Object(map).to_string()
}

pub fn decode_store(text: &str) -> Result<Vec<Account>, String> {
    let map: Map<String, Value> = serde_json::from_str(text).map_err(|e| e.to_string())?;
    map.into_iter()
        .map(|(name, value)| match value {
            // The oldest versions stored just {name: secret}
            Value::String(secret) => Ok(Account::new(name, secret)),
            value => {
                let acc: Account = serde_json::from_value(value).map_err(|e| e.to_string())?;
                Ok(Account { name, ..acc })
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "JBSWY3DPEHPK3PXP";

    fn samples() -> Vec<Account> {
        vec![
            Account { issuer: "GitHub".into(), ..Account::new("GitHub:me@x.com", SECRET) },
            Account {
                digits: 8,
                algorithm: Algorithm::SHA256,
                ..Account::new("בנק", "KRSXG5CTMVRXEZLUKN2XAZLSKNSWG4TF")
            },
            Account { period: 60, algorithm: Algorithm::SHA512, ..Account::new("Weird period", SECRET) },
        ]
    }

    #[test]
    fn codes_match_python_version() {
        let codes: Vec<_> = samples().iter().map(|a| a.code_at(1_700_000_000)).collect();
        assert_eq!(codes, ["324550", "54424173", "721347"]);
    }

    #[test]
    fn rfc6238_vector() {
        let acc = Account { digits: 8, ..Account::new("rfc", BASE32_NOPAD.encode(b"12345678901234567890")) };
        assert_eq!(acc.code_at(59), "94287082");
        assert_eq!(acc.code_at(1_111_111_109), "07081804");
    }

    #[test]
    fn md5_never_panics() {
        let acc = Account { algorithm: Algorithm::MD5, ..Account::new("md5", SECRET) };
        assert!((0..3000).all(|t| acc.code_at(t * 30).len() == 6));
    }

    #[test]
    fn parses_uris_and_secrets() {
        let one = |s: &str| parse_any(s).unwrap().0.remove(0);
        let a = one(&format!("otpauth://totp/PyPI:me%40x.com?secret={SECRET}&issuer=PyPI"));
        assert_eq!((a.name.as_str(), a.issuer.as_str(), a.secret.as_str()), ("PyPI:me@x.com", "PyPI", SECRET));
        let a = one("otpauth://totp/Acme?digits=8&secret=jbswy3dpehpk3pxp&algorithm=sha256&period=60");
        assert_eq!((a.digits, a.period, a.algorithm, a.secret.as_str()), (8, 60, Algorithm::SHA256, SECRET));
        let a = one("jbsw y3dp-ehpk 3pxp");
        assert!(a.secret == SECRET && a.name.starts_with("Default- "));
        // non-zero trailing bits, accepted by the Python version too
        assert_eq!(one("MFRGGZB").secret, "MFRGGZB");
    }

    #[test]
    fn rejects_invalid() {
        for bad in [
            "hello!",
            "",
            "otpauth://totp/x?digits=6",
            "otpauth://hotp/x?secret=JBSWY3DPEHPK3PXP",
            "otpauth://totp/x?secret=JBSWY3DPEHPK3PXP&period=0",
            "otpauth://totp/x?secret=JBSWY3DPEHPK3PXP&digits=99",
            "otpauth://totp/x?secret=JBSWY3DPEHPK3PXP&algorithm=CRC",
            "otpauth-migration://offline?data=%%%",
        ] {
            assert!(parse_any(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn uri_roundtrip_single_and_many_lines() {
        let all: Vec<_> = samples().iter().map(Account::to_uri).collect();
        assert_eq!(all[1], "otpauth://totp/%D7%91%D7%A0%D7%A7?secret=KRSXG5CTMVRXEZLUKN2XAZLSKNSWG4TF&algorithm=SHA256&digits=8");
        assert_eq!(parse_any(&all.join("\n")).unwrap(), (samples(), 0));
        let spaced = Account { issuer: "My Bank".into(), ..Account::new("My Bank:joe smith", SECRET) };
        assert!(!spaced.to_uri().contains(' '));
        assert_eq!(parse_any(&spaced.to_uri()).unwrap().0, [spaced]);
    }

    #[test]
    fn reads_migration_made_by_python_version() {
        let uri = "otpauth-migration://offline?data=CiYKCkhlbGxvId6tvu8SCG1lQHguY29tGgZHaXRIdWIgASgBMAI4AAooChRUZXN0U2VjcmV0U3VwZXJTZWNyZRIG15HXoNenGgAgAigCMAI4ABABGAEgACifv%2FmzAg%3D%3D";
        assert_eq!(parse_any(uri).unwrap(), (samples()[..2].to_vec(), 0));
    }

    #[test]
    fn migration_roundtrip_batches_and_hotp() {
        let uris = build_migration_uris(&samples());
        assert_eq!(parse_any(&uris[0]).unwrap(), (samples()[..2].to_vec(), 0));
        let many: Vec<_> = (0..23).map(|i| Account::new(format!("a{i}"), SECRET)).collect();
        let uris = build_migration_uris(&many);
        assert_eq!(uris.len(), 3);
        assert_eq!(parse_any(&uris.join("\n")).unwrap().0, many);

        let hotp = MigrationPayload {
            otp_parameters: vec![OtpParameters { secret: vec![1; 10], r#type: MIGRATION_HOTP, ..Default::default() }],
            ..Default::default()
        };
        let uri = format!("otpauth-migration://offline?data={}", BASE64.encode(&hotp.encode_to_vec()));
        assert_eq!(parse_any(&uri).unwrap(), (vec![], 1));
    }

    #[test]
    fn store_roundtrip_keeps_order_and_reads_old_format() {
        assert_eq!(decode_store(&encode_store(&samples())).unwrap(), samples());
        assert_eq!(decode_store(r#"{"PyPI": "JBSWY3DPEHPK3PXP"}"#).unwrap(), [Account::new("PyPI", SECRET)]);
        assert!(decode_store("{broken").is_err());
    }

    #[test]
    fn merge_skips_same_and_renames_clashes() {
        let here = [Account::new("Renamed locally", SECRET), Account::new("Bank", "MFRGGZDFMZTWQ2LK")];
        let mut incoming = samples();
        incoming[1].name = "Bank".into();
        incoming.push(Account::new("Bank", "MFRGGZDFMZTWQ2LK"));
        let (added, already) = merge(&here, incoming);
        assert_eq!(already, 2);
        assert_eq!(added.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Bank (2)", "Weird period"]);
    }
}
