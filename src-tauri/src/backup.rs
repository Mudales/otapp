//! Password-protected backup files, same format as the Python versions.
//!
//! JSON: scrypt derives a 256-bit key from the password, AES-256-GCM encrypts
//! {"accounts": [...]}. The header is authenticated as associated data.

use crate::accounts::Account;
use aes_gcm::{
    aead::{Aead, Payload},
    Aes256Gcm, KeyInit,
};
use data_encoding::BASE64;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const FORMAT: &str = "otapp-backup";
const VERSION: u32 = 1;
pub const MIN_PASSWORD_LENGTH: usize = 8;
const INVALID: &str = "This isn't a valid OTP App backup file";

// Fields are in alphabetical order: the associated data is the header as compact JSON with
// sorted keys, and serde writes fields in declaration order.
#[derive(Serialize, Deserialize)]
struct Header {
    cipher: Cipher,
    format: String,
    kdf: Kdf,
    version: u32,
}
#[derive(Serialize, Deserialize)]
struct Cipher {
    name: String,
    nonce: String,
}
#[derive(Serialize, Deserialize)]
struct Kdf {
    n: u32,
    name: String,
    p: u32,
    r: u32,
    salt: String,
}
#[derive(Serialize, Deserialize)]
struct File {
    #[serde(flatten)]
    header: Header,
    data: String,
}
#[derive(Serialize, Deserialize)]
struct Contents {
    accounts: Vec<Account>,
}

fn cipher(password: &str, kdf: &Kdf) -> Result<Aes256Gcm, String> {
    // The limits keep a hostile file from asking for gigabytes of memory
    if !kdf.n.is_power_of_two() || !(2..=1 << 20).contains(&kdf.n) || kdf.r > 16 || kdf.p > 16 {
        return Err(INVALID.into());
    }
    let salt = BASE64.decode(kdf.salt.as_bytes()).map_err(|_| INVALID)?;
    let params = scrypt::Params::new(kdf.n.ilog2() as u8, kdf.r, kdf.p, 32).map_err(|_| INVALID)?;
    let mut key = [0u8; 32];
    scrypt::scrypt(password.as_bytes(), &salt, &params, &mut key).map_err(|_| INVALID)?;
    Ok(Aes256Gcm::new(&key.into()))
}

pub fn encrypt(accounts: &[Account], password: &str) -> Result<Vec<u8>, String> {
    if password.chars().count() < MIN_PASSWORD_LENGTH {
        return Err(format!("Password must be at least {MIN_PASSWORD_LENGTH} characters"));
    }
    let (mut salt, mut nonce) = ([0u8; 16], [0u8; 12]);
    getrandom::fill(&mut salt).map_err(|e| e.to_string())?;
    getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
    let header = Header {
        cipher: Cipher { name: "AES-256-GCM".into(), nonce: BASE64.encode(&nonce) },
        format: FORMAT.into(),
        // ~32 MB of memory and well under a second on a phone
        kdf: Kdf { n: 1 << 15, name: "scrypt".into(), p: 1, r: 8, salt: BASE64.encode(&salt) },
        version: VERSION,
    };
    let aad = serde_json::to_vec(&header).unwrap();
    let msg = serde_json::to_vec(&Contents { accounts: accounts.to_vec() }).unwrap();
    let data = cipher(password, &header.kdf)?
        .encrypt(&nonce.into(), Payload { msg: &msg, aad: &aad })
        .map_err(|_| "Encryption failed")?;
    Ok(serde_json::to_vec_pretty(&File { header, data: BASE64.encode(&data) }).unwrap())
}

pub fn decrypt(data: &[u8], password: &str) -> Result<Vec<Account>, String> {
    let doc: Value = serde_json::from_slice(data).map_err(|_| INVALID)?;
    if doc["format"] != FORMAT {
        return Err("This isn't an OTP App backup file".into());
    }
    if doc["version"] != VERSION {
        return Err(format!("Unsupported backup version {}", doc["version"]));
    }
    let file: File = serde_json::from_value(doc).map_err(|_| INVALID)?;
    let nonce: [u8; 12] = BASE64
        .decode(file.header.cipher.nonce.as_bytes())
        .ok()
        .and_then(|n| n.try_into().ok())
        .ok_or(INVALID)?;
    let msg = BASE64.decode(file.data.as_bytes()).map_err(|_| INVALID)?;
    let aad = serde_json::to_vec(&file.header).unwrap();
    let plain = cipher(password, &file.header.kdf)?
        .decrypt(&nonce.into(), Payload { msg: &msg, aad: &aad })
        .map_err(|_| "Wrong password, or the file is damaged")?;
    let contents: Contents = serde_json::from_slice(&plain).map_err(|_| INVALID)?;
    contents.accounts.into_iter().map(Account::validated).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_backup_made_by_python_version() {
        let accounts = decrypt(include_bytes!("../tests/fixtures/python-0.3.0.otapp"), "correct horse").unwrap();
        assert_eq!(accounts.len(), 3);
        assert_eq!((accounts[1].name.as_str(), accounts[1].digits, accounts[2].period), ("בנק", 8, 60));
    }

    #[test]
    fn roundtrip_wrong_password_and_tampering() {
        let accounts = [Account::new("a", "JBSWY3DPEHPK3PXP")];
        let data = encrypt(&accounts, "correct horse").unwrap();
        let text = String::from_utf8(data.clone()).unwrap();
        assert!(!text.contains("JBSWY3DPEHPK3PXP"));
        assert_eq!(decrypt(&data, "correct horse").unwrap(), accounts);
        assert!(decrypt(&data, "wrong horse!").unwrap_err().contains("Wrong password"));
        let tampered = text.replace("32768", "16384");
        assert!(decrypt(tampered.as_bytes(), "correct horse").is_err());
        let huge = text.replace("32768", "2147483648");
        assert_eq!(decrypt(huge.as_bytes(), "correct horse").unwrap_err(), INVALID);
    }

    #[test]
    fn rejects_short_password_and_junk() {
        assert!(encrypt(&[], "short").is_err());
        assert_eq!(decrypt(b"not json", "x").unwrap_err(), INVALID);
        assert!(decrypt(br#"{"format": "other"}"#, "x").unwrap_err().contains("isn't an OTP App backup"));
    }
}
