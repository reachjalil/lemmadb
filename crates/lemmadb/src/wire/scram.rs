//! SCRAM-SHA-256 (RFC 5802 and RFC 7677) without channel binding.

use crate::sql::{base64, from_base64, sha};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

type Key = [u8; 32];
const ITERATIONS: usize = 4096;

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn hash(bytes: &[u8]) -> Key {
    sha(256, bytes).try_into().expect("SHA-256 has 32 bytes")
}

fn hmac(key: &[u8], data: &[u8]) -> Key {
    let mut block = [0; 64];
    if key.len() > block.len() {
        block[..32].copy_from_slice(&hash(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let pad = |byte, text: &[u8]| hash(&[block.map(|b| b ^ byte).as_slice(), text].concat());
    pad(0x5c, &pad(0x36, data))
}

fn xor(left: Key, right: Key) -> Key {
    std::array::from_fn(|i| left[i] ^ right[i])
}

/// PBKDF2 needs only its first block to give us 32 bytes.
fn salted(password: &[u8], salt: &[u8; 16]) -> Key {
    let mut part = hmac(password, &[salt.as_slice(), &1u32.to_be_bytes()].concat());
    let mut result = part;
    for _ in 1..ITERATIONS {
        part = hmac(password, &part);
        result = xor(result, part);
    }
    result
}

pub(super) struct Keys {
    salt: [u8; 16],
    stored: Key,
    server: Key,
}

impl Keys {
    fn new(password: &[u8], salt: [u8; 16]) -> Self {
        let key = salted(password, &salt);
        Self { salt, stored: hash(&hmac(&key, b"Client Key")), server: hmac(&key, b"Server Key") }
    }
}

impl Keys {
    fn display(&self) -> String {
        format!("SCRAM-SHA-256${ITERATIONS}:{}${}:{}", base64(&self.salt), base64(&self.stored), base64(&self.server))
    }

    pub(super) fn read(s: &str) -> Option<Self> {
        let (salt, keys) = s.strip_prefix("SCRAM-SHA-256$4096:")?.split_once('$')?;
        let (stored, server) = keys.split_once(':')?;
        let value = Self {
            salt: from_base64(salt).ok()?.try_into().ok()?,
            stored: from_base64(stored).ok()?.try_into().ok()?,
            server: from_base64(server).ok()?.try_into().ok()?,
        };
        (value.display() == s).then_some(value)
    }
}

pub(crate) fn valid(s: &str) -> bool {
    s.is_empty() || Keys::read(s).is_some()
}

pub(crate) fn encode(value: &str) -> Result<String, crate::Error> {
    if value.starts_with("SCRAM-SHA-256$") {
        return Keys::read(value)
            .map(|v| v.display())
            .ok_or_else(|| crate::Error::unsupported("this SCRAM verifier format"));
    }
    if value.len() == 35 && value.starts_with("md5") && value[3..].bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(crate::Error::unsupported("MD5 password verifiers"));
    }
    if !value.bytes().all(|b| (32..=126).contains(&b)) {
        return Err(crate::Error::unsupported("passwords outside printable ASCII"));
    }
    Ok(Keys::new(value.as_bytes(), random()?).display())
}

/// A verifier for each user and a secret for making salts for unknown names.
pub struct Passwords {
    pub(super) require_roles: bool,
    users: HashMap<String, Keys>,
    secret: Key,
}

impl Passwords {
    /// Read one user:password pair per line. Keep only the keys needed for authentication.
    pub fn read(path: &Path) -> io::Result<Self> {
        let mut users = HashMap::new();
        for (i, line) in BufReader::new(File::open(path)?).lines().enumerate() {
            let line = line?;
            let invalid = || {
                io::Error::other(format!("expected user:password with a printable ASCII password on line {}", i + 1))
            };
            let (name, password) = line.split_once(':').ok_or_else(invalid)?;
            if name.is_empty()
                || name.contains(char::is_control)
                || password.is_empty()
                || !password.bytes().all(|b| (32..=126).contains(&b))
            {
                return Err(invalid());
            }
            if users.contains_key(name) {
                return Err(io::Error::other(format!("duplicate user on line {}", i + 1)));
            }
            users.insert(name.to_string(), Keys::new(password.as_bytes(), random()?));
        }
        Ok(Self { users, secret: random()?, require_roles: false })
    }

    /// Require a LOGIN role in each database for every user except postgres.
    pub fn with_login_roles(mut self) -> Self {
        self.require_roles = true;
        self
    }

    pub(super) fn begin<'a>(
        &'a self,
        user: &str,
        first: &[u8],
        sql: Option<Option<&'a Keys>>,
    ) -> io::Result<Option<Exchange<'a>>> {
        // Repeat the salt for an unknown name just as we do for a known one.
        let other = hmac(&self.secret, user.as_bytes());
        let keys = sql.unwrap_or_else(|| self.users.get(user));
        let salt = keys.map_or(&other[..16], |k| k.salt.as_slice());
        let nonce = base64(&random::<18>()?);
        Ok(Exchange::start(first, keys, salt, &nonce))
    }
}

pub(super) struct Exchange<'a> {
    pub(super) challenge: String,
    keys: Option<&'a Keys>,
    bare: String,
    nonce: String,
    channel: &'static str,
}

fn extensions<'a>(parts: impl Iterator<Item = &'a str>, reserved: &str) -> bool {
    let mut seen = [false; 128];
    for part in parts {
        let [key, b'=', _, ..] = part.as_bytes() else { return false };
        if !key.is_ascii_alphabetic() || reserved.contains(*key as char) || seen[*key as usize] {
            return false;
        }
        seen[*key as usize] = true;
    }
    true
}

impl<'a> Exchange<'a> {
    fn start(first: &[u8], keys: Option<&'a Keys>, salt: &[u8], suffix: &str) -> Option<Self> {
        let rest = first.strip_prefix(b"SCRAM-SHA-256\0")?;
        let (size, text) = rest.split_first_chunk::<4>()?;
        if u32::from_be_bytes(*size) as usize != text.len() || text.contains(&0) {
            return None;
        }
        let first = std::str::from_utf8(text).ok()?;
        let (channel, bare) = if let Some(bare) = first.strip_prefix("n,,") {
            ("biws", bare)
        } else {
            ("eSws", first.strip_prefix("y,,")?)
        };
        let mut fields = bare.split(',');
        // PostgreSQL takes the user from startup. libpq sends an empty name here.
        let name = fields.next()?.strip_prefix("n=")?;
        if name.split('=').skip(1).any(|part| !part.starts_with("2C") && !part.starts_with("3D")) {
            return None;
        }
        let client = fields.next()?.strip_prefix("r=")?;
        if client.is_empty() || !client.bytes().all(|b| b.is_ascii_graphic()) || !extensions(fields, "mnr") {
            return None;
        }
        let nonce = format!("{client}{suffix}");
        let challenge = format!("r={nonce},s={},i={ITERATIONS}", base64(salt));
        Some(Self { challenge, keys, bare: bare.to_string(), nonce, channel })
    }

    pub(super) fn finish(&self, last: &[u8]) -> Option<String> {
        let (text, proof) = std::str::from_utf8(last).ok()?.rsplit_once(",p=")?;
        let mut fields = text.split(',');
        if fields.next()?.strip_prefix("c=")? != self.channel
            || fields.next()?.strip_prefix("r=")? != self.nonce
            || text.contains('\0')
            || !extensions(fields, "mcrp")
            || proof.len() != 44
        {
            return None;
        }
        let bytes: Key = from_base64(proof).ok()?.try_into().ok()?;
        if base64(&bytes) != proof {
            return None;
        }
        let signed = format!("{},{},{text}", self.bare, self.challenge);
        let stored = self.keys.map_or([0; 32], |keys| keys.stored);
        let client = xor(bytes, hmac(&stored, signed.as_bytes()));
        let mismatch = xor(hash(&client), stored).iter().fold(0, |a, b| a | b);
        if mismatch != 0 {
            return None;
        }
        Some(format!("v={}", base64(&hmac(&self.keys?.server, signed.as_bytes()))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BARE: &str = "n=user,r=rOprNGfwEbeRWgbNEkqO";
    const SUFFIX: &str = "%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0";
    const NONCE: &str = "rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0";
    const PROOF: &str = "dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=";

    fn initial(first: &str) -> Vec<u8> {
        [b"SCRAM-SHA-256\0".as_slice(), &(first.len() as u32).to_be_bytes(), first.as_bytes()].concat()
    }

    #[test]
    fn rfc_7677_section_3() {
        let salt = from_base64("W22ZaJ0SNY7soEsUEjb6gQ==").unwrap();
        let keys = Keys::new(b"pencil", salt.try_into().unwrap());
        let first = initial(&format!("n,,{BARE}"));
        let exchange = Exchange::start(&first, Some(&keys), &keys.salt, SUFFIX).unwrap();
        assert_eq!(exchange.challenge, format!("r={NONCE},s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096"));
        let last = format!("c=biws,r={NONCE},p={PROOF}");
        assert_eq!(exchange.finish(last.as_bytes()).unwrap(), "v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=");
        for at in 0..first.len() {
            assert!(Exchange::start(&first[..at], Some(&keys), &keys.salt, SUFFIX).is_none());
        }
        for at in 0..last.len() {
            assert!(exchange.finish(&last.as_bytes()[..at]).is_none());
            let mut broken = last.as_bytes().to_vec();
            broken[at] = 255;
            assert!(exchange.finish(&broken).is_none());
        }
        for at in 0..first.len() {
            let mut broken = first.clone();
            broken[at] = 255;
            assert!(Exchange::start(&broken, Some(&keys), &keys.salt, SUFFIX).is_none());
        }
    }

    #[test]
    fn no_channel_binding_or_mandatory_extensions() {
        for text in [
            "p=tls-server-end-point,,n=,r=a",
            "n,a=other,n=,r=a",
            "n,,m=required,n=,r=a",
            "n,,n=,r=",
            "n,,n=,r=a,r=b",
            "n,,n=x=,r=a",
            "n,,n=,r=a b",
        ] {
            assert!(Exchange::start(&initial(text), None, &[0; 16], SUFFIX).is_none());
        }
        let first = initial("y,,n=user=2Cname,r=nonce");
        assert_eq!(Exchange::start(&first, None, &[0; 16], SUFFIX).unwrap().channel, "eSws");
    }

    #[test]
    fn require_the_same_nonce_and_channel_even_with_a_valid_signature() {
        let keys = Keys::new(b"pencil", [3; 16]);
        let first = initial(&format!("n,,{BARE}"));
        let exchange = Exchange::start(&first, Some(&keys), &keys.salt, SUFFIX).unwrap();
        let client = hmac(&salted(b"pencil", &[3; 16]), b"Client Key");
        for (channel, nonce, valid) in [("biws", NONCE, true), ("eSws", NONCE, false), ("biws", SUFFIX, false)] {
            let final_text = format!("c={channel},r={nonce},x=extension");
            let signed = format!("{BARE},{},{final_text}", exchange.challenge);
            let proof = xor(client, hmac(&keys.stored, signed.as_bytes()));
            let last = format!("{final_text},p={}", base64(&proof));
            assert_eq!(exchange.finish(last.as_bytes()).is_some(), valid);
        }
    }
}
