//! Local secret encryption (port of `secrets.ts`).
//!
//! AES-256-GCM with a per-user key at `<userData>/secrets.key` (mode 0600).
//! Ciphertext layout is `base64(iv[12] || tag[16] || ciphertext)`, identical to
//! the TypeScript implementation so existing secrets remain readable.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce};

use crate::errors::{codes, CoreResult, NexusError};
use crate::util::{base64_decode, base64_encode, ensure_directory, path_join, random_hex};

pub struct SecretStore {
    user_data_dir: String,
    key: Option<[u8; 32]>,
}

impl SecretStore {
    pub fn new(user_data_dir: &str) -> Self {
        let mut store = Self {
            user_data_dir: user_data_dir.to_string(),
            key: None,
        };
        store.ensure_key();
        store
    }

    pub fn available(&mut self) -> bool {
        self.ensure_key()
    }

    pub fn encrypt(&mut self, plaintext: &str) -> CoreResult<String> {
        if !self.ensure_key() {
            return Err(NexusError::new(codes::E_CONFIG, "Secret store is unavailable"));
        }
        let key = self.key.unwrap();
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key));
        let iv_bytes = random_bytes(12);
        let nonce = Nonce::from_slice(&iv_bytes);
        let ciphertext = cipher
            .encrypt(nonce, plaintext.as_bytes())
            .map_err(|_| NexusError::new(codes::E_INTERNAL, "Encryption failed"))?;
        let mut payload = Vec::with_capacity(12 + 16 + ciphertext.len());
        payload.extend_from_slice(&iv_bytes);
        // aes-gcm appends the 16-byte tag to the ciphertext.
        payload.extend_from_slice(&ciphertext);
        Ok(base64_encode(&payload))
    }

    pub fn decrypt(&mut self, ciphertext: &str) -> CoreResult<String> {
        if !self.ensure_key() {
            return Err(NexusError::new(codes::E_CONFIG, "Secret store is unavailable"));
        }
        let payload = base64_decode(ciphertext);
        if payload.len() < 28 {
            return Err(NexusError::new(codes::E_AUTH, "Invalid encrypted secret"));
        }
        let key = self.key.unwrap();
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key));
        let iv = &payload[..12];
        let body = &payload[12..];
        let nonce = Nonce::from_slice(iv);
        let plaintext = cipher
            .decrypt(nonce, body)
            .map_err(|_| NexusError::new(codes::E_AUTH, "Cannot decrypt secret (key changed or data corrupted)"))?;
        String::from_utf8(plaintext)
            .map_err(|_| NexusError::new(codes::E_AUTH, "Cannot decrypt secret (invalid utf8)"))
    }

    /// Display hint: reveal only the identifying prefix, never the real value.
    pub fn mask(api_key: &str) -> String {
        if api_key.is_empty() {
            return String::new();
        }
        let prefixes = [
            "sk-ant-", "sk-", "ghp_", "gho_", "github_pat_", "glpat-", "xoxb-", "xoxa-",
            "xoxp-", "xoxr-", "xoxs-", "AIza",
        ];
        let lower = api_key.to_lowercase();
        let prefix = prefixes
            .iter()
            .find(|p| lower.starts_with(&p.to_lowercase()))
            .map(|p| p.to_string());
        match prefix {
            None => "****".to_string(),
            Some(p) => {
                let rest_len = api_key.len() - p.len();
                format!("{p}{}", "*".repeat(rest_len.min(4)))
            }
        }
    }

    fn ensure_key(&mut self) -> bool {
        if let Some(key) = self.key {
            if key.len() == 32 {
                return true;
            }
        }
        let path = path_join(&self.user_data_dir, "secrets.key");
        if Path::new(&path).exists() {
            if let Ok(existing) = fs::read(&path) {
                if existing.len() == 32 {
                    let mut key = [0u8; 32];
                    key.copy_from_slice(&existing);
                    self.key = Some(key);
                    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
                    return true;
                }
            }
        }
        ensure_directory(&self.user_data_dir);
        let key_bytes = random_bytes(32);
        if fs::write(&path, &key_bytes).is_err() {
            return false;
        }
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        let mut key = [0u8; 32];
        key.copy_from_slice(&key_bytes);
        self.key = Some(key);
        true
    }
}

/// Random bytes using the UUID v4 generator as an entropy source.
fn random_bytes(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let u = uuid::Uuid::new_v4();
        out.extend_from_slice(u.as_bytes());
    }
    out.truncate(len);
    let _ = random_hex(0);
    out
}