use super::LIMIT;
use anyhow::{anyhow, ensure, Result};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use ring::{
    aead, hkdf, hmac,
    rand::{SecureRandom, SystemRandom},
};
use std::io::{Read, Write};
use x25519_dalek::{x25519, X25519_BASEPOINT_BYTES};

pub(super) type Key = [u8; 32];

#[cfg(windows)]
pub(super) fn local_bytes(data: &[u8], protect: bool) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    ensure!(!data.is_empty() && data.len() <= 65536, "本机同步凭据无效");
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // DPAPI owns the result until LocalFree. Only the current Windows account may open it.
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        ensure!(ok != 0, "本机同步凭据不可用");
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(bytes)
    }
}

#[cfg(not(windows))]
pub(super) fn local_bytes(data: &[u8], _: bool) -> Result<Vec<u8>> {
    // Saved with atomic_write_private (0600).
    Ok(data.to_vec())
}

const RECOVERY_PREFIX: &str = "CCM1-";

pub(super) fn recovery_code(key: &Key) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use sha2::{Digest, Sha256};
    let sum = Sha256::digest(key);
    let payload = URL_SAFE_NO_PAD.encode([key.as_slice(), &sum[..5]].concat());
    format!("{RECOVERY_PREFIX}{payload}")
}

pub(super) fn recover(code: &str) -> Result<Key> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let code = code.trim();
    let bytes = code
        .strip_prefix(RECOVERY_PREFIX)
        .filter(|s| s.len() == 50)
        .and_then(|s| URL_SAFE_NO_PAD.decode(s).ok())
        .ok_or_else(|| anyhow!("恢复码格式不正确，请完整复制 CCM1- 开头的恢复码"))?;
    let key: Key = bytes[..32].try_into()?;
    ensure!(recovery_code(&key) == code, "恢复码校验失败，请重新复制");
    Ok(key)
}

fn cipher(key: &Key) -> Result<aead::LessSafeKey> {
    Ok(aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_256_GCM, key).map_err(|_| anyhow!("密钥无效"))?,
    ))
}

pub(super) fn seal(key: &Key, label: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
    gzip.write_all(data)?;
    let mut msg = gzip.finish()?;
    let mut nonce = [0; 12];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| anyhow!("生成随机数失败"))?;
    cipher(key)?
        .seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(label),
            &mut msg,
        )
        .map_err(|_| anyhow!("加密失败"))?;
    ensure!(
        data.len() <= LIMIT && msg.len() + 12 <= LIMIT,
        "汇总文件过大"
    );
    Ok([nonce.as_slice(), msg.as_slice()].concat())
}

pub(super) fn open(key: &Key, label: &[u8], blob: &[u8]) -> Result<Vec<u8>> {
    ensure!((28..=LIMIT).contains(&blob.len()), "汇总密文长度异常");
    let mut data = blob[12..].to_vec();
    let nonce =
        aead::Nonce::try_assume_unique_for_key(&blob[..12]).map_err(|_| anyhow!("密文不完整"))?;
    let plain = cipher(key)?
        .open_in_place(nonce, aead::Aad::from(label), &mut data)
        .map_err(|_| anyhow!("无法解密，请核对两端配对"))?;
    let mut result = Vec::new();
    GzDecoder::new(&plain[..])
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut result)?;
    ensure!(result.len() <= LIMIT, "汇总文件过大");
    Ok(result)
}

// The usage-only device receives just the public key, never a personal pairing key.
pub(super) fn inbox_secret(master: &Key) -> Key {
    let key = hmac::Key::new(hmac::HMAC_SHA256, master);
    let mut result = [0; 32];
    result.copy_from_slice(hmac::sign(&key, b"CC-Switch-Multi/usage-inbox/v1").as_ref());
    result
}
pub(super) fn public(secret: Key) -> Key {
    x25519(secret, X25519_BASEPOINT_BYTES)
}
const INBOX: &[u8] = b"CC-Switch-Multi/hourly/v1";
fn derive(private: Key, peer: Key) -> Result<Key> {
    let shared = x25519(private, peer);
    ensure!(shared != [0; 32], "用量公钥无效");
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, INBOX).extract(&shared);
    let mut key = [0; 32];
    prk.expand(&[INBOX], hkdf::HKDF_SHA256)
        .map_err(|_| anyhow!("用量密钥无效"))?
        .fill(&mut key)
        .map_err(|_| anyhow!("用量密钥长度异常"))?;
    Ok(key)
}
pub(super) fn wrap(recipient: Key, report: &[u8]) -> Result<Vec<u8>> {
    let mut ephemeral = [0; 32];
    SystemRandom::new()
        .fill(&mut ephemeral)
        .map_err(|_| anyhow!("生成用量密钥失败"))?;
    let ct = seal(&derive(ephemeral, recipient)?, INBOX, report)?;
    Ok([public(ephemeral).as_slice(), ct.as_slice()].concat())
}
pub(super) fn unwrap_report(secret: Key, blob: &[u8]) -> Result<Vec<u8>> {
    ensure!(blob.len() >= 60, "用量文件不完整");
    open(&derive(secret, blob[..32].try_into()?)?, INBOX, &blob[32..])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovery_code_preserves_both_private_and_inbox_keys() -> Result<()> {
        let key = [0xe7; 32];
        let mut code = recovery_code(&key);
        let restored = recover(&format!("  {code}\n"))?;
        let private = seal(&key, b"mac-live.bin", b"usage")?;
        assert_eq!(open(&restored, b"mac-live.bin", &private)?, b"usage");
        let report = wrap(public(inbox_secret(&key)), b"third")?;
        assert_eq!(unwrap_report(inbox_secret(&restored), &report)?, b"third");
        code.replace_range(6..7, "A");
        assert!(recover(&code).is_err());
        assert!(recover(&code[..51]).is_err());
        assert!(recover("not-a-recovery-code").is_err());
        Ok(())
    }

    #[test]
    fn only_paired_devices_can_open_reports() -> Result<()> {
        let master = [6; 32];
        let sk = inbox_secret(&master);
        let mut sealed = wrap(public(sk), b"aggregate")?;
        assert_eq!(unwrap_report(sk, &sealed)?, b"aggregate");
        assert!(unwrap_report(public(sk), &sealed).is_err());
        assert!(unwrap_report(master, &sealed).is_err());
        sealed[41] ^= 1;
        assert!(unwrap_report(sk, &sealed).is_err());
        let peer = seal(&master, b"mac", b"private")?;
        assert_eq!(open(&master, b"mac", &peer)?, b"private");
        assert!(open(&master, b"windows", &peer).is_err());
        assert!(unwrap_report(sk, &peer).is_err());
        Ok(())
    }
}
