use crate::store::Store;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha1::Sha1;

pub const TOTP_PERIOD_SECONDS: u32 = 30;
const TOTP_PERIOD_MILLIS: u64 = (TOTP_PERIOD_SECONDS as u64) * 1000;
const STORE_KEY: &str = "otpAccounts";
const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

fn default_period() -> u32 {
    TOTP_PERIOD_SECONDS
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtpAccount {
    pub key: String,
    #[serde(default)]
    pub issuer: String,
    #[serde(default)]
    pub account: String,
    pub secret: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default = "default_period")]
    pub period_seconds: u32,
}

/// Milliseconds left in the current TOTP period (for smooth progress).
pub fn millis_remaining(now_ms: u64) -> u32 {
    let period = TOTP_PERIOD_MILLIS;
    let remaining = period - (now_ms % period);
    remaining as u32
}

pub fn period_bucket(now_ms: u64) -> u64 {
    now_ms / 1000 / (TOTP_PERIOD_SECONDS as u64)
}

fn decode_base32(encoded: &str) -> Option<Vec<u8>> {
    let clean: String = encoded
        .trim()
        .to_uppercase()
        .trim_end_matches('=')
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    if clean.is_empty() {
        return None;
    }
    let mut buffer: u32 = 0;
    let mut bits_left: u32 = 0;
    let mut out = Vec::new();
    for ch in clean.bytes() {
        let value = BASE32_ALPHABET.iter().position(|c| *c == ch)? as u32;
        buffer = (buffer << 5) | value;
        bits_left += 5;
        if bits_left >= 8 {
            out.push(((buffer >> (bits_left - 8)) & 0xff) as u8);
            bits_left -= 8;
        }
    }
    Some(out)
}

/// Match server padBase32To16Bytes: zero-pad secrets shorter than 16 bytes.
fn decode_base32_padded(encoded: &str) -> Option<Vec<u8>> {
    let decoded = decode_base32(encoded)?;
    if decoded.len() >= 16 {
        return Some(decoded);
    }
    let mut padded = vec![0u8; 16];
    padded[..decoded.len()].copy_from_slice(&decoded);
    Some(padded)
}

fn generate_totp_period(secret: &str, now_ms: u64, period_seconds: u32) -> Option<String> {
    let key = decode_base32_padded(secret)?;
    let period = if period_seconds == 0 {
        TOTP_PERIOD_SECONDS as u64
    } else {
        period_seconds as u64
    };
    let counter = now_ms / 1000 / period;
    let counter_bytes = counter.to_be_bytes();

    let mut mac = Hmac::<Sha1>::new_from_slice(&key).ok()?;
    mac.update(&counter_bytes);
    let hash = mac.finalize().into_bytes();
    let offset = (hash[hash.len() - 1] & 0x0f) as usize;
    if offset + 4 > hash.len() {
        return None;
    }
    let binary = (((hash[offset] & 0x7f) as u32) << 24)
        | ((hash[offset + 1] as u32) << 16)
        | ((hash[offset + 2] as u32) << 8)
        | (hash[offset + 3] as u32);
    let otp = binary % 1_000_000;
    Some(format!("{:06}", otp))
}

pub fn generate_totp(secret: &str, now_ms: u64) -> Option<String> {
    generate_totp_period(secret, now_ms, TOTP_PERIOD_SECONDS)
}

pub fn format_otp_code(code: &str) -> String {
    let raw: String = code.chars().filter(|ch| !ch.is_whitespace()).collect();
    if raw.len() == 6 && raw.is_ascii() {
        format!("{} {}", &raw[..3], &raw[3..])
    } else if raw.is_empty() {
        "------".to_string()
    } else {
        raw
    }
}

pub fn parse_accounts(data: &serde_json::Value) -> Vec<OtpAccount> {
    let Some(array) = data.get("accounts").and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|item| {
            let key = item
                .get("key")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let secret = item
                .get("secret")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if key.is_empty() || secret.is_empty() {
                return None;
            }
            let issuer = item
                .get("issuer")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string();
            let account = item
                .get("account")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string();
            let code = match item.get("code") {
                Some(serde_json::Value::String(text)) if !text.trim().is_empty() => {
                    Some(text.clone())
                }
                Some(serde_json::Value::Number(number)) => Some(number.to_string()),
                _ => None,
            };
            let period_seconds = match item.get("periodSeconds") {
                Some(serde_json::Value::Number(number)) => {
                    let value = number.as_u64().unwrap_or(0) as u32;
                    if value == 0 {
                        TOTP_PERIOD_SECONDS
                    } else {
                        value
                    }
                }
                Some(serde_json::Value::String(text)) => {
                    let value = text.trim().parse::<u32>().unwrap_or(0);
                    if value == 0 {
                        TOTP_PERIOD_SECONDS
                    } else {
                        value
                    }
                }
                _ => TOTP_PERIOD_SECONDS,
            };
            Some(OtpAccount {
                key,
                issuer,
                account,
                secret,
                code,
                period_seconds,
            })
        })
        .collect()
}

pub fn with_fresh_codes(accounts: &mut [OtpAccount], now_ms: u64) {
    for account in accounts.iter_mut() {
        let period = if account.period_seconds == 0 {
            TOTP_PERIOD_SECONDS
        } else {
            account.period_seconds
        };
        let code = generate_totp_period(&account.secret, now_ms, period)
            .or_else(|| account.code.clone())
            .unwrap_or_else(|| "------".to_string());
        account.code = Some(code);
    }
}

pub fn load_accounts(store: &Store) -> Vec<OtpAccount> {
    store
        .get_value(STORE_KEY)
        .map(|value| parse_accounts(&value))
        .unwrap_or_default()
}

pub fn save_accounts(store: &Store, accounts: &[OtpAccount]) {
    let items: Vec<serde_json::Value> = accounts
        .iter()
        .map(|account| {
            serde_json::json!({
                "key": account.key,
                "issuer": account.issuer,
                "account": account.account,
                "secret": account.secret,
                "periodSeconds": if account.period_seconds == 0 { TOTP_PERIOD_SECONDS } else { account.period_seconds },
            })
        })
        .collect();
    let _ = store.set_value(STORE_KEY, serde_json::json!({ "accounts": items }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6238_sha1_vector() {
        // RFC 6238 test secret "12345678901234567890" in Base32, T=59s.
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        let code = generate_totp(secret, 59_000).unwrap();
        // RFC 8-digit 94287082 -> 6-digit truncation is 287082.
        assert_eq!(code, "287082");
    }

    #[test]
    fn google_authenticator_secret_pads_and_is_deterministic() {
        let secret = "JBSWY3DPEHPK3PXP";
        let a = generate_totp(secret, 1_700_000_000_000).unwrap();
        let b = generate_totp("jbsw y3dp ehpk 3pxp====", 1_700_000_000_000).unwrap();
        assert_eq!(a, b);
        assert_eq!(a, "324550");
        assert_eq!(a.len(), 6);
        assert!(a.chars().all(|c| c.is_ascii_digit()));
        // Padding to 16 bytes changes the code from an unpadded 10-byte key.
        let mut raw = decode_base32(secret).unwrap();
        assert_eq!(raw.len(), 10);
        raw.resize(16, 0);
        assert_eq!(decode_base32_padded(secret).unwrap(), raw);
        assert_eq!(generate_totp("not base32!", 0), None);
        assert_eq!(generate_totp("", 0), None);
    }

    #[test]
    fn period_helpers() {
        assert_eq!(millis_remaining(0), 30000);
        assert_eq!(millis_remaining(1_000), 29000);
        assert_eq!(millis_remaining(29_999), 1);
        assert_eq!(millis_remaining(30_000), 30000);
        assert_eq!(period_bucket(0), 0);
        assert_eq!(period_bucket(29_999), 0);
        assert_eq!(period_bucket(30_000), 1);
        assert_eq!(period_bucket(1_700_000_000_000), 56_666_666);
    }

    #[test]
    fn formatting() {
        assert_eq!(format_otp_code("123456"), "123 456");
        assert_eq!(format_otp_code("123 456"), "123 456");
        assert_eq!(format_otp_code(""), "------");
        assert_eq!(format_otp_code("12345"), "12345");
    }

    #[test]
    fn parses_and_serializes_accounts() {
        let data = serde_json::json!({
            "accounts": [
                {"key": "a", "issuer": "Acme", "account": "me@example.com", "secret": "JBSWY3DPEHPK3PXP", "code": "", "periodSeconds": 0},
                {"key": "b", "secret": "GEZDGNBVGY3TQOJQ", "periodSeconds": 60, "code": "654321"},
                {"key": "", "secret": "NOPE"},
                {"key": "c", "secret": "   "},
                "junk"
            ]
        });
        let accounts = parse_accounts(&data);
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0].issuer, "Acme");
        assert_eq!(accounts[0].code, None);
        assert_eq!(accounts[0].period_seconds, 30);
        assert_eq!(accounts[1].period_seconds, 60);
        assert_eq!(accounts[1].code.as_deref(), Some("654321"));
        assert!(parse_accounts(&serde_json::json!({})).is_empty());
        assert!(parse_accounts(&serde_json::json!(null)).is_empty());

        let json = serde_json::to_value(&accounts[0]).unwrap();
        assert_eq!(json["periodSeconds"], 30);
        assert!(json.get("period_seconds").is_none());
        let round: OtpAccount = serde_json::from_value(serde_json::json!({"key":"k","secret":"s"})).unwrap();
        assert_eq!(round.period_seconds, 30);
        assert_eq!(round.code, None);
    }

    #[test]
    fn fresh_codes_fill_in_and_fallback() {
        let mut accounts = vec![
            OtpAccount {
                key: "a".into(),
                issuer: String::new(),
                account: String::new(),
                secret: "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ".into(),
                code: None,
                period_seconds: 30,
            },
            OtpAccount {
                key: "bad".into(),
                issuer: String::new(),
                account: String::new(),
                secret: "!!!".into(),
                code: Some("111111".into()),
                period_seconds: 30,
            },
            OtpAccount {
                key: "bad2".into(),
                issuer: String::new(),
                account: String::new(),
                secret: "!!!".into(),
                code: None,
                period_seconds: 30,
            },
        ];
        with_fresh_codes(&mut accounts, 59_000);
        assert_eq!(accounts[0].code.as_deref(), Some("287082"));
        assert_eq!(accounts[1].code.as_deref(), Some("111111"));
        assert_eq!(accounts[2].code.as_deref(), Some("------"));
    }
}
