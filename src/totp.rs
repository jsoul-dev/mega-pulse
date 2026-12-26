use anyhow::{anyhow, Result};
use totp_rs::{Builder, Secret, Totp};
use zeroize::Zeroizing;

const MIN_SECRET_BYTES: usize = 10;

fn is_otpauth_uri(input: &str) -> bool {
    input
        .get(..10)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("otpauth://"))
}

fn extract_uri_secret_param(uri: &str) -> Option<Zeroizing<String>> {
    let (_, query) = uri.split_once('?')?;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k.eq_ignore_ascii_case("secret") {
                return Some(Zeroizing::new(v.to_string()));
            }
        }
    }
    None
}

fn build_totp(secret_input: &str) -> Result<Totp> {
    let trimmed = secret_input.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("TOTP secret cannot be empty."));
    }

    if is_otpauth_uri(trimmed) {
        let raw_secret = extract_uri_secret_param(trimmed)
            .ok_or_else(|| anyhow!("otpauth:// URI is missing a secret parameter."))?;
        let decoded = Secret::try_from_base32(raw_secret.as_str())
            .map_err(|_| anyhow!("otpauth:// URI contains an invalid Base32 secret."))?;
        if decoded.as_bytes().len() < MIN_SECRET_BYTES {
            return Err(anyhow!(
                "TOTP secret in otpauth:// URI is too short (expected at least 16 Base32 characters)."
            ));
        }

        // Normalize scheme to lowercase before handing to totp_rs.
        let normalized_uri = Zeroizing::new(format!("otpauth://{}", &trimmed[10..]));
        let totp = Totp::from_url_unchecked(normalized_uri.as_str())
            .map_err(|_| anyhow!("Invalid otpauth:// TOTP URI format."))?;

        if totp.step() == 0 {
            return Err(anyhow!("otpauth:// URI period must be greater than 0."));
        }
        if totp.digits() != 6 {
            return Err(anyhow!("MEGA 2FA requires 6-digit TOTP codes."));
        }
        return Ok(totp);
    }

    let normalized = Zeroizing::new(
        trimmed
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .map(|c| c.to_ascii_uppercase())
            .collect::<String>(),
    );

    if normalized.is_empty() {
        return Err(anyhow!("TOTP secret cannot be empty."));
    }

    let secret = Secret::try_from_base32(normalized.as_str())
        .map_err(|_| anyhow!("Invalid Base32 TOTP secret. Check for typos and try again."))?;

    if secret.as_bytes().len() < MIN_SECRET_BYTES {
        return Err(anyhow!(
            "TOTP secret is too short (expected at least 16 Base32 characters)."
        ));
    }

    let totp = Builder::new().with_secret(secret).build_noncompliant();
    Ok(totp)
}

pub fn validate_totp_secret(secret_input: &str) -> Result<()> {
    let _ = build_totp(secret_input)?;
    Ok(())
}

pub fn generate_totp_code(secret_input: &str) -> Result<Zeroizing<String>> {
    let totp = build_totp(secret_input)?;
    let code = totp.generate_current().to_string();
    Ok(Zeroizing::new(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_base32_with_spaces_and_lowercase() {
        let secret = "jbsw y3dp ehpk 3pxp";
        validate_totp_secret(secret).unwrap();
        let code = generate_totp_code(secret).unwrap();
        assert_eq!(code.len(), 6);
        assert!(code.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn parses_otpauth_uri_case_insensitively() {
        let uri = "OTPAUTH://totp/MEGA:user@example.com?secret=JBSWY3DPEHPK3PXP&issuer=MEGA";
        validate_totp_secret(uri).unwrap();
        let code = generate_totp_code(uri).unwrap();
        assert_eq!(code.len(), 6);
        assert!(code.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn rejects_invalid_or_unsafe_otpauth_params() {
        assert!(validate_totp_secret("not-valid-base32!!!").is_err());
        assert!(validate_totp_secret("   ").is_err());
        assert!(validate_totp_secret("AAAA").is_err());
        assert!(validate_totp_secret("otpauth://totp/MEGA?secret=AAAA").is_err());
        assert!(validate_totp_secret(
            "otpauth://totp/MEGA?secret=JBSWY3DPEHPK3PXP&period=0"
        )
        .is_err());
        assert!(validate_totp_secret(
            "otpauth://totp/MEGA?secret=JBSWY3DPEHPK3PXP&digits=8"
        )
        .is_err());
    }
}
