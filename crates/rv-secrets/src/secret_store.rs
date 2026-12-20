//! SQLite secret store encrypted with AES-256-GCM.

use aes_gcm::aead::AeadInOut;
use aes_gcm::{Aes256Gcm, Key, KeyInit, Nonce, Tag};
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD};
use base64::{Engine, alphabet, engine::DecodePaddingMode};
use rusqlite::OptionalExtension;
use rv_core::{
    InvocationMetricsRegistry, RpcErrorCode, RpcErrorPayload, SecretBackendCapabilities,
    SecretBackendKind, current_platform, is_ecmascript_whitespace,
};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

/// Legacy AES-256-GCM envelope prefix authenticated with empty AAD.
pub const AES_PREFIX: &str = "v1:aes:";
/// AAD-bound AES-256-GCM envelope prefix (`namespace` + `secret_key` authenticated).
pub const AES_V2_PREFIX: &str = "v2:aes:";
/// Ciphertext prefix written by the legacy Electron `safeStorage` adapter.
pub const LEGACY_SAFE_PREFIX: &str = "v1:safe:";
pub const AES_KEY_BYTES: usize = 32;
pub const AES_IV_BYTES: usize = 12;
pub const AES_TAG_BYTES: usize = 16;

/// Standalone DDL mirror for `encrypted_secrets` (used by `rv-secrets` unit tests).
/// Production schema creation lives in `rv-db/src/migrations.rs` (`CORE_TABLES_DDL`);
/// `rv-app` asserts parity between both definitions.
pub const ENCRYPTED_SECRETS_DDL: &str = r#"CREATE TABLE IF NOT EXISTS "encrypted_secrets" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "namespace" TEXT NOT NULL,
    "secret_key" TEXT NOT NULL,
    "ciphertext" TEXT NOT NULL,
    "created_at" TEXT NOT NULL,
    "updated_at" TEXT NOT NULL,
    UNIQUE ("namespace", "secret_key")
  )"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeyringErrorCode {
    KeyringError,
    SecretMissing,
    InvalidArgument,
}

impl KeyringErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::KeyringError => "keyring-error",
            Self::SecretMissing => "secret-missing",
            Self::InvalidArgument => "invalid-argument",
        }
    }
}

impl fmt::Display for KeyringErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<KeyringErrorCode> for RpcErrorCode {
    fn from(code: KeyringErrorCode) -> Self {
        match code {
            KeyringErrorCode::KeyringError => Self::KeyringError,
            KeyringErrorCode::SecretMissing => Self::SecretMissing,
            KeyringErrorCode::InvalidArgument => Self::InvalidArgument,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct KeyringError {
    pub code: KeyringErrorCode,
    pub message: String,
}

impl KeyringError {
    pub fn new(code: KeyringErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: crate::diagnostics::redact_sensitive_text(&message.into()),
        }
    }

    pub fn keyring(message: impl Into<String>) -> Self {
        Self::new(KeyringErrorCode::KeyringError, message)
    }

    pub fn secret_missing(message: impl Into<String>) -> Self {
        Self::new(KeyringErrorCode::SecretMissing, message)
    }

    pub fn invalid_argument(message: impl Into<String>) -> Self {
        Self::new(KeyringErrorCode::InvalidArgument, message)
    }

    pub fn code(&self) -> KeyringErrorCode {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn to_rpc_error(&self) -> RpcErrorPayload {
        RpcErrorPayload::new(self.code.into(), self.message.clone(), None)
    }
}

impl From<KeyringError> for RpcErrorPayload {
    fn from(err: KeyringError) -> Self {
        err.to_rpc_error()
    }
}

impl From<rusqlite::Error> for KeyringError {
    fn from(err: rusqlite::Error) -> Self {
        Self::keyring(format!("Secret store database error: {err}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretDecryptResult {
    pub plaintext: String,
    pub needs_re_encryption: bool,
}

pub trait SecretCipher: Send + Sync {
    fn is_available(&self) -> bool;
    fn encrypt(&self, plaintext: &str) -> Result<String, KeyringError>;
    fn decrypt(&self, ciphertext: &str) -> Result<SecretDecryptResult, KeyringError>;

    /// Whether this cipher uses in-process / SQLite AES-256-GCM fallback encryption rather than
    /// an OS credential vault (`MacOsKeychain` / `WindowsCredentialManager` / `LinuxSecretService`).
    fn uses_sqlite_fallback(&self) -> bool {
        false
    }

    /// Non-destructively probes runtime secret backend reachability without overwriting secrets.
    fn probe_capabilities(&self) -> SecretBackendCapabilities {
        let available = self.is_available();
        SecretBackendCapabilities {
            backend: SecretBackendKind::for_platform(current_platform()),
            available,
            status_detail: (!available).then(|| "secret store unavailable".to_owned()),
        }
    }

    /// Encrypt `plaintext` binding optional associated data (`aad`).
    /// Implementations that do not support AAD fall back to [`Self::encrypt`].
    fn encrypt_with_aad(&self, plaintext: &str, _aad: &[u8]) -> Result<String, KeyringError> {
        self.encrypt(plaintext)
    }

    /// Decrypt `ciphertext` verifying optional associated data (`aad`).
    /// Implementations that do not support AAD fall back to [`Self::decrypt`].
    fn decrypt_with_aad(
        &self,
        ciphertext: &str,
        _aad: &[u8],
    ) -> Result<SecretDecryptResult, KeyringError> {
        self.decrypt(ciphertext)
    }
}

#[derive(Clone)]
pub struct AesGcmCipher {
    key: [u8; AES_KEY_BYTES],
}

impl Drop for AesGcmCipher {
    fn drop(&mut self) {
        self.key.fill(0);
    }
}

impl fmt::Debug for AesGcmCipher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AesGcmCipher")
            .field("key", &"[redacted]")
            .finish()
    }
}

impl AesGcmCipher {
    pub fn new(key: &[u8]) -> Result<Self, KeyringError> {
        if key.len() != AES_KEY_BYTES {
            return Err(KeyringError::invalid_argument(
                "AES-256-GCM key must be exactly 32 bytes",
            ));
        }
        let mut owned = [0u8; AES_KEY_BYTES];
        owned.copy_from_slice(key);
        Ok(Self::from_bytes(owned))
    }

    pub fn from_bytes(key: [u8; AES_KEY_BYTES]) -> Self {
        Self { key }
    }

    pub fn generate() -> Self {
        let mut key = [0u8; AES_KEY_BYTES];
        rand::Rng::fill_bytes(&mut rand::rng(), &mut key);
        Self::from_bytes(key)
    }

    fn aes(&self) -> Aes256Gcm {
        let key: Key<Aes256Gcm> = self.key.into();
        Aes256Gcm::new(&key)
    }
}

impl SecretCipher for AesGcmCipher {
    fn is_available(&self) -> bool {
        true
    }

    fn uses_sqlite_fallback(&self) -> bool {
        true
    }

    fn probe_capabilities(&self) -> SecretBackendCapabilities {
        let os_caps = probe_os_keyring_capabilities();
        let status_detail = match os_caps.status_detail {
            Some(detail) => Some(format!(
                "encrypted SQLite AES-256-GCM fallback active ({detail})"
            )),
            None => Some("encrypted SQLite AES-256-GCM fallback active".to_owned()),
        };
        SecretBackendCapabilities {
            backend: os_caps.backend,
            available: os_caps.available,
            status_detail,
        }
    }

    fn encrypt(&self, plaintext: &str) -> Result<String, KeyringError> {
        self.encrypt_with_aad(plaintext, b"")
    }

    fn decrypt(&self, ciphertext: &str) -> Result<SecretDecryptResult, KeyringError> {
        self.decrypt_with_aad(ciphertext, b"")
    }

    fn encrypt_with_aad(&self, plaintext: &str, aad: &[u8]) -> Result<String, KeyringError> {
        let mut iv = [0u8; AES_IV_BYTES];
        rand::Rng::fill_bytes(&mut rand::rng(), &mut iv);
        let mut buf = plaintext.as_bytes().to_vec();
        let nonce: Nonce<_> = iv.into();
        let tag = self
            .aes()
            .encrypt_inout_detached(&nonce, aad, buf.as_mut_slice().into())
            .map_err(|_| KeyringError::keyring("Failed to encrypt secret"))?;
        let prefix = if aad.is_empty() {
            AES_PREFIX
        } else {
            AES_V2_PREFIX
        };
        Ok(format!(
            "{prefix}{}:{}:{}",
            STANDARD.encode(iv),
            STANDARD.encode(tag.as_slice()),
            STANDARD.encode(&buf),
        ))
    }

    fn decrypt_with_aad(
        &self,
        ciphertext: &str,
        aad: &[u8],
    ) -> Result<SecretDecryptResult, KeyringError> {
        if ciphertext.starts_with(LEGACY_SAFE_PREFIX) {
            return Err(legacy_safe_storage_error());
        }
        let (rest, decrypt_aad, needs_re_encryption) =
            if let Some(rest) = ciphertext.strip_prefix(AES_V2_PREFIX) {
                if aad.is_empty() {
                    return Err(KeyringError::keyring(
                        "Failed to decrypt secret: missing associated data for v2 envelope",
                    ));
                }
                (rest, aad, false)
            } else if let Some(rest) = ciphertext.strip_prefix(AES_PREFIX) {
                (rest, &[][..], !aad.is_empty())
            } else {
                return Err(KeyringError::keyring(
                    "Unsupported secret ciphertext format",
                ));
            };
        let parts: Vec<&str> = rest.split(':').collect();
        if parts.len() != 3 {
            return Err(KeyringError::keyring("Malformed AES secret envelope"));
        }
        let iv = decode_envelope_part(parts[0])?;
        let tag = decode_envelope_part(parts[1])?;
        let mut payload = decode_envelope_part(parts[2])?;
        let Ok(nonce) = Nonce::try_from(iv.as_slice()) else {
            return Err(KeyringError::keyring(
                "Invalid IV or authentication tag length",
            ));
        };
        let Ok(tag) = Tag::try_from(tag.as_slice()) else {
            return Err(KeyringError::keyring(
                "Invalid IV or authentication tag length",
            ));
        };
        self.aes()
            .decrypt_inout_detached(&nonce, decrypt_aad, payload.as_mut_slice().into(), &tag)
            .map_err(|_| {
                KeyringError::keyring(
                    "Failed to decrypt secret: authentication tag verification failed",
                )
            })?;
        let plaintext = String::from_utf8(payload)
            .map_err(|_| KeyringError::keyring("Decrypted secret is not valid UTF-8"))?;
        Ok(SecretDecryptResult {
            plaintext,
            needs_re_encryption,
        })
    }
}

fn decode_envelope_part(part: &str) -> Result<Vec<u8>, KeyringError> {
    const NODE_BASE64: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::RequireNone)
            .with_decode_allow_trailing_bits(true),
    );
    let mut encoded: Vec<_> = part
        .bytes()
        .take_while(|&byte| byte != b'=')
        .filter_map(|byte| match byte {
            b'-' => Some(b'+'),
            b'_' => Some(b'/'),
            b'+' | b'/' => Some(byte),
            byte if byte.is_ascii_alphanumeric() => Some(byte),
            _ => None,
        })
        .collect();
    if encoded.len() % 4 == 1 {
        encoded.pop();
    }
    NODE_BASE64
        .decode(encoded)
        .map_err(|_| KeyringError::keyring("Malformed AES secret envelope"))
}

pub const DEFAULT_KEYRING_SERVICE: &str = "reelvox";
pub const DEFAULT_KEYRING_USER: &str = "master-key";
const CAPABILITY_PROBE_USER: &str = "__reelvox_capability_probe__";

fn legacy_safe_storage_error() -> KeyringError {
    KeyringError::keyring(
        "This secret was stored by the legacy Electron safeStorage (v1:safe:) and cannot be decrypted. Re-enter it in Settings.",
    )
}

enum BackendSecretError {
    NoEntry,
    Failed(String),
}

trait KeyringBackend: Send + Sync {
    fn store_status_ok(&self) -> bool;
    fn entry_ok(&self) -> bool;
    /// Non-destructively verifies that the OS keyring / Secret Service D-Bus daemon is reachable
    /// using a read-only probe entry without reading or overwriting real credentials.
    fn probe_reachability(&self) -> Result<(), String> {
        if !self.store_status_ok() {
            return Err("OS keyring store status unavailable".to_owned());
        }
        if !self.entry_ok() {
            return Err("OS keyring entry initialization failed".to_owned());
        }
        Ok(())
    }
    fn get_secret(&self) -> Result<Vec<u8>, BackendSecretError>;
    fn set_secret(&self, secret: &[u8]) -> Result<(), String>;
}

struct SystemKeyring {
    service: String,
    user: String,
}

impl KeyringBackend for SystemKeyring {
    fn store_status_ok(&self) -> bool {
        keyring::Entry::store_status().is_ok()
    }

    fn entry_ok(&self) -> bool {
        keyring::Entry::new(&self.service, &self.user).is_ok()
    }

    fn probe_reachability(&self) -> Result<(), String> {
        keyring::Entry::store_status()
            .as_ref()
            .map_err(|err| err.to_string())?;
        let probe = keyring::Entry::new(&self.service, CAPABILITY_PROBE_USER)
            .map_err(|err| err.to_string())?;
        match probe.get_secret() {
            Ok(mut bytes) => {
                bytes.fill(0);
                Ok(())
            }
            Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    fn get_secret(&self) -> Result<Vec<u8>, BackendSecretError> {
        let entry = keyring::Entry::new(&self.service, &self.user)
            .map_err(|err| BackendSecretError::Failed(err.to_string()))?;
        match entry.get_secret() {
            Ok(bytes) => Ok(bytes),
            Err(keyring::Error::NoEntry) => Err(BackendSecretError::NoEntry),
            Err(err) => Err(BackendSecretError::Failed(err.to_string())),
        }
    }

    fn set_secret(&self, secret: &[u8]) -> Result<(), String> {
        let entry =
            keyring::Entry::new(&self.service, &self.user).map_err(|err| err.to_string())?;
        entry.set_secret(secret).map_err(|err| err.to_string())
    }
}

pub struct OsKeyringCipher {
    service: String,
    user: String,
    cached_cipher: Mutex<Option<AesGcmCipher>>,
    backend: Arc<dyn KeyringBackend>,
}

impl Default for OsKeyringCipher {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for OsKeyringCipher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OsKeyringCipher")
            .field("service", &self.service)
            .field("user", &self.user)
            .field("cached_cipher", &"<redacted>")
            .finish()
    }
}

impl OsKeyringCipher {
    pub fn new() -> Self {
        Self::with_service_user(DEFAULT_KEYRING_SERVICE, DEFAULT_KEYRING_USER)
    }

    pub fn with_service_user(service: impl Into<String>, user: impl Into<String>) -> Self {
        let service = service.into();
        let user = user.into();
        let backend = Arc::new(SystemKeyring {
            service: service.clone(),
            user: user.clone(),
        });
        Self {
            service,
            user,
            cached_cipher: Mutex::new(None),
            backend,
        }
    }

    #[cfg(test)]
    fn with_backend(backend: Arc<dyn KeyringBackend>) -> Self {
        Self {
            service: DEFAULT_KEYRING_SERVICE.to_owned(),
            user: DEFAULT_KEYRING_USER.to_owned(),
            cached_cipher: Mutex::new(None),
            backend,
        }
    }

    fn lock_cache(&self) -> MutexGuard<'_, Option<AesGcmCipher>> {
        self.cached_cipher
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn load_master_key(&self, create_if_missing: bool) -> Result<AesGcmCipher, KeyringError> {
        let mut guard = self.lock_cache();
        if let Some(cipher) = guard.as_ref() {
            return Ok(cipher.clone());
        }
        match self.backend.get_secret() {
            Ok(mut bytes) => {
                if bytes.len() != AES_KEY_BYTES {
                    let len = bytes.len();
                    bytes.fill(0);
                    return Err(KeyringError::keyring(format!(
                        "OS keychain master key has invalid format: expected {AES_KEY_BYTES} bytes, got {len}"
                    )));
                }
                let mut key = [0u8; AES_KEY_BYTES];
                key.copy_from_slice(&bytes);
                bytes.fill(0);
                let cipher = AesGcmCipher::from_bytes(key);
                *guard = Some(cipher.clone());
                Ok(cipher)
            }
            Err(BackendSecretError::NoEntry) if create_if_missing => {
                self.store_generated_key(&mut guard)
            }
            Err(BackendSecretError::NoEntry) => {
                Err(KeyringError::keyring("OS keychain master key is missing"))
            }
            Err(BackendSecretError::Failed(err)) => Err(KeyringError::keyring(format!(
                "OS keychain access failed: {err}"
            ))),
        }
    }

    fn store_generated_key(
        &self,
        guard: &mut Option<AesGcmCipher>,
    ) -> Result<AesGcmCipher, KeyringError> {
        let mut key = [0u8; AES_KEY_BYTES];
        rand::Rng::fill_bytes(&mut rand::rng(), &mut key);
        if let Err(err) = self.backend.set_secret(&key) {
            key.fill(0);
            return Err(KeyringError::keyring(format!(
                "OS keychain access failed: {err}"
            )));
        }
        let cipher = AesGcmCipher::from_bytes(key);
        *guard = Some(cipher.clone());
        Ok(cipher)
    }
}

impl SecretCipher for OsKeyringCipher {
    fn is_available(&self) -> bool {
        if self.lock_cache().is_some() {
            return true;
        }
        self.backend.probe_reachability().is_ok()
    }

    fn probe_capabilities(&self) -> SecretBackendCapabilities {
        let backend = SecretBackendKind::for_platform(current_platform());
        if self.lock_cache().is_some() {
            return SecretBackendCapabilities {
                backend,
                available: true,
                status_detail: None,
            };
        }
        match self.backend.probe_reachability() {
            Ok(()) => SecretBackendCapabilities {
                backend,
                available: true,
                status_detail: None,
            },
            Err(detail) => SecretBackendCapabilities {
                backend,
                available: false,
                status_detail: Some(crate::diagnostics::redact_sensitive_text(&detail)),
            },
        }
    }

    fn encrypt(&self, plaintext: &str) -> Result<String, KeyringError> {
        self.encrypt_with_aad(plaintext, b"")
    }

    fn decrypt(&self, ciphertext: &str) -> Result<SecretDecryptResult, KeyringError> {
        self.decrypt_with_aad(ciphertext, b"")
    }

    fn encrypt_with_aad(&self, plaintext: &str, aad: &[u8]) -> Result<String, KeyringError> {
        let cipher = self.load_master_key(true)?;
        cipher.encrypt_with_aad(plaintext, aad)
    }

    fn decrypt_with_aad(
        &self,
        ciphertext: &str,
        aad: &[u8],
    ) -> Result<SecretDecryptResult, KeyringError> {
        if ciphertext.starts_with(LEGACY_SAFE_PREFIX) {
            return Err(legacy_safe_storage_error());
        }
        let cipher = self.load_master_key(false)?;
        cipher.decrypt_with_aad(ciphertext, aad)
    }
}

/// Length-prefixed domain-separated AAD binding an encrypted row to `(namespace, secret_key)`.
fn row_aad(namespace: &str, secret_key: &str) -> Vec<u8> {
    const DOMAIN: &[u8] = b"rv-secrets:v2:";
    let ns_bytes = namespace.as_bytes();
    let key_bytes = secret_key.as_bytes();
    let mut out = Vec::with_capacity(DOMAIN.len() + 8 + ns_bytes.len() + 8 + key_bytes.len());
    out.extend_from_slice(DOMAIN);
    out.extend_from_slice(&(ns_bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(ns_bytes);
    out.extend_from_slice(&(key_bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(key_bytes);
    out
}

#[derive(Clone)]
pub struct SecretStore {
    conn: Arc<Mutex<rusqlite::Connection>>,
    cipher: Arc<dyn SecretCipher>,
    telemetry: Option<Arc<InvocationMetricsRegistry>>,
}

// Prints no fields: the store decrypts every stored secret.
rv_core::impl_debug_non_exhaustive!(SecretStore);

impl SecretStore {
    pub fn new(conn: Arc<Mutex<rusqlite::Connection>>, cipher: Arc<dyn SecretCipher>) -> Self {
        Self {
            conn,
            cipher,
            telemetry: None,
        }
    }

    /// Construct a secret store whose shared-connection lock wait, reads, and writes are
    /// recorded in `telemetry` without introducing a Tier-1 dependency on `rv-db`.
    pub fn with_telemetry(
        conn: Arc<Mutex<rusqlite::Connection>>,
        cipher: Arc<dyn SecretCipher>,
        telemetry: Arc<InvocationMetricsRegistry>,
    ) -> Self {
        Self {
            conn,
            cipher,
            telemetry: Some(telemetry),
        }
    }

    pub fn is_available(&self) -> bool {
        self.cipher.is_available()
    }

    /// Whether encrypted SQLite AES-256-GCM fallback is active instead of the OS credential vault.
    pub fn uses_sqlite_fallback(&self) -> bool {
        self.cipher.uses_sqlite_fallback()
    }

    /// Non-destructively probes whether the OS keyring (macOS Keychain / Windows Credential
    /// Manager / Linux Secret Service D-Bus) is reachable without overwriting real secrets, and
    /// reports whether encrypted SQLite AES-256-GCM fallback is active.
    pub fn probe_secret_backend_capabilities(&self) -> SecretBackendCapabilities {
        self.cipher.probe_capabilities()
    }

    pub fn ensure_schema(&self) -> Result<(), KeyringError> {
        let conn = self.lock_conn();
        init_encrypted_secrets_table(&conn)
    }

    pub fn set_secret(
        &self,
        namespace: &str,
        secret_key: &str,
        plaintext: &str,
    ) -> Result<(), KeyringError> {
        let clean_ns = namespace.trim_matches(is_ecmascript_whitespace);
        let clean_key = secret_key.trim_matches(is_ecmascript_whitespace);
        if clean_ns.is_empty() || clean_key.is_empty() || plaintext.is_empty() {
            return Err(KeyringError::invalid_argument(
                "Secret namespace, key, and plaintext must be non-empty",
            ));
        }
        if !self.cipher.is_available() {
            return Err(KeyringError::keyring(
                "OS keychain encryption is unavailable",
            ));
        }
        let aad = row_aad(clean_ns, clean_key);
        let ciphertext = self.cipher.encrypt_with_aad(plaintext, &aad)?;
        let now = rv_core::now_iso();
        let conn = self.lock_conn();
        let mut stmt = conn.prepare_cached(
            "INSERT INTO encrypted_secrets (namespace, secret_key, ciphertext, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(namespace, secret_key) DO UPDATE SET
               ciphertext = excluded.ciphertext,
               updated_at = excluded.updated_at",
        )?;
        let written = stmt.execute((clean_ns, clean_key, ciphertext, now))?;
        self.record_write(written);
        Ok(())
    }

    pub fn get_secret(
        &self,
        namespace: &str,
        secret_key: &str,
    ) -> Result<Option<String>, KeyringError> {
        let clean_ns = namespace.trim_matches(is_ecmascript_whitespace);
        let clean_key = secret_key.trim_matches(is_ecmascript_whitespace);
        if clean_ns.is_empty() || clean_key.is_empty() {
            return Err(KeyringError::invalid_argument(
                "Secret namespace and key must be non-empty",
            ));
        }
        let ciphertext = {
            let conn = self.lock_conn();
            let mut stmt = conn.prepare_cached(
                "SELECT ciphertext FROM encrypted_secrets WHERE namespace = ?1 AND secret_key = ?2",
            )?;
            let value = stmt
                .query_row((clean_ns, clean_key), |row| row.get::<_, String>(0))
                .optional()?;
            self.record_query(usize::from(value.is_some()));
            value
        };
        let Some(ciphertext) = ciphertext else {
            return Ok(None);
        };
        if ciphertext.starts_with(LEGACY_SAFE_PREFIX) {
            return Err(legacy_safe_storage_error());
        }
        if !self.cipher.is_available() {
            return Err(KeyringError::keyring(
                "OS keychain decryption is unavailable",
            ));
        }
        let aad = row_aad(clean_ns, clean_key);
        let decrypted = self.cipher.decrypt_with_aad(&ciphertext, &aad)?;
        if decrypted.needs_re_encryption {
            let next_ciphertext = self.cipher.encrypt_with_aad(&decrypted.plaintext, &aad)?;
            let updated_at = rv_core::now_iso();
            let conn = self.lock_conn();
            let mut stmt = conn.prepare_cached(
                "UPDATE encrypted_secrets SET ciphertext = ?1, updated_at = ?2
                 WHERE namespace = ?3 AND secret_key = ?4 AND ciphertext = ?5",
            )?;
            let updated = stmt.execute((
                &next_ciphertext,
                &updated_at,
                clean_ns,
                clean_key,
                &ciphertext,
            ))?;
            self.record_write(updated);
        }
        Ok(Some(decrypted.plaintext))
    }

    pub fn require_secret(
        &self,
        namespace: &str,
        secret_key: &str,
    ) -> Result<String, KeyringError> {
        match self.get_secret(namespace, secret_key)? {
            Some(secret) => Ok(secret),
            None => Err(KeyringError::secret_missing(format!(
                "Secret \"{namespace}/{secret_key}\" is not configured"
            ))),
        }
    }

    pub fn has_secret(&self, namespace: &str, secret_key: &str) -> Result<bool, KeyringError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare_cached(
            "SELECT 1 FROM encrypted_secrets WHERE namespace = ?1 AND secret_key = ?2 LIMIT 1",
        )?;
        let found = stmt
            .query_row(
                (
                    namespace.trim_matches(is_ecmascript_whitespace),
                    secret_key.trim_matches(is_ecmascript_whitespace),
                ),
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        self.record_query(usize::from(found.is_some()));
        Ok(found.is_some())
    }

    pub fn delete_secret(&self, namespace: &str, secret_key: &str) -> Result<(), KeyringError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare_cached(
            "DELETE FROM encrypted_secrets WHERE namespace = ?1 AND secret_key = ?2",
        )?;
        let deleted = stmt.execute((
            namespace.trim_matches(is_ecmascript_whitespace),
            secret_key.trim_matches(is_ecmascript_whitespace),
        ))?;
        self.record_write(deleted);
        Ok(())
    }

    pub fn delete_namespace(&self, namespace: &str) -> Result<(), KeyringError> {
        let deleted = delete_namespace_on(&self.lock_conn(), namespace)?;
        self.record_write(deleted);
        Ok(())
    }

    pub fn list_keys(&self, namespace: &str) -> Result<Vec<String>, KeyringError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare_cached(
            "SELECT secret_key FROM encrypted_secrets WHERE namespace = ?1 ORDER BY secret_key ASC",
        )?;
        let keys = stmt
            .query_map([namespace.trim_matches(is_ecmascript_whitespace)], |row| {
                row.get(0)
            })?
            .collect::<Result<Vec<String>, _>>()?;
        self.record_query(keys.len());
        Ok(keys)
    }

    fn lock_conn(&self) -> MutexGuard<'_, rusqlite::Connection> {
        let started = self.telemetry.as_ref().map(|_| Instant::now());
        let guard = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let (Some(telemetry), Some(started)) = (&self.telemetry, started) {
            let wait_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            telemetry.record_db_lock(wait_us);
        }
        guard
    }

    fn record_query(&self, rows_read: usize) {
        if let Some(telemetry) = &self.telemetry {
            telemetry.record_db_query(rows_read);
        }
    }

    fn record_write(&self, rows_written: usize) {
        if let Some(telemetry) = &self.telemetry {
            telemetry.record_db_write(rows_written);
        }
    }
}

/// Deletes every secret of `namespace` on `conn`, for a caller that removes the secrets'
/// owner (an MCP server) in its own transaction on the shared connection. `rv-secrets` owns
/// `encrypted_secrets`; no other crate issues SQL against it.
pub fn delete_namespace_on(
    conn: &rusqlite::Connection,
    namespace: &str,
) -> rusqlite::Result<usize> {
    conn.prepare_cached("DELETE FROM encrypted_secrets WHERE namespace = ?1")?
        .execute([namespace.trim_matches(is_ecmascript_whitespace)])
}

pub fn init_encrypted_secrets_table(conn: &rusqlite::Connection) -> Result<(), KeyringError> {
    conn.execute(ENCRYPTED_SECRETS_DDL, [])?;
    Ok(())
}

/// Non-destructively checks whether the host OS keyring (macOS Keychain / Windows Credential
/// Manager / Linux Secret Service D-Bus) is reachable without reading or overwriting real secrets.
pub fn probe_os_keyring_capabilities() -> SecretBackendCapabilities {
    let backend = SecretBackendKind::for_platform(current_platform());
    let keyring = SystemKeyring {
        service: DEFAULT_KEYRING_SERVICE.to_owned(),
        user: DEFAULT_KEYRING_USER.to_owned(),
    };
    match keyring.probe_reachability() {
        Ok(()) => SecretBackendCapabilities {
            backend,
            available: true,
            status_detail: None,
        },
        Err(detail) => SecretBackendCapabilities {
            backend,
            available: false,
            status_detail: Some(crate::diagnostics::redact_sensitive_text(&detail)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread;
    use std::time::Duration;

    fn memory_store(cipher: Arc<dyn SecretCipher>) -> SecretStore {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        init_encrypted_secrets_table(&conn).unwrap();
        SecretStore::new(Arc::new(Mutex::new(conn)), cipher)
    }

    fn secret_row(
        store: &SecretStore,
        namespace: &str,
        secret_key: &str,
    ) -> (String, String, String) {
        let conn = store.conn.lock().unwrap();
        conn.query_row(
            "SELECT ciphertext, created_at, updated_at FROM encrypted_secrets
             WHERE namespace = ?1 AND secret_key = ?2",
            (namespace, secret_key),
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
    }

    #[test]
    fn decrypts_node_aes_gcm_envelope_and_normalizes_secret_names_like_javascript() {
        let cipher = Arc::new(AesGcmCipher::from_bytes([7; 32]));
        let envelope =
            "v1:aes:AAECAwQFBgcICQoL:K+6Mu4laWVgV9WBOYWNisg==:e+0q2TBvtjtawoTuiywV1wSTMGeKxw==";
        assert_eq!(
            cipher.decrypt(envelope).unwrap().plaintext,
            "clé-for-parity-密钥"
        );
        let store = memory_store(cipher);
        store
            .set_secret("\u{feff}ns", "key\u{feff}", "value")
            .unwrap();
        assert_eq!(store.require_secret("ns", "key").unwrap(), "value");
        assert!(store.has_secret("ns\u{feff}", "\u{feff}key").unwrap());
        assert_eq!(store.list_keys("ns\u{feff}").unwrap(), ["key"]);
        store.delete_secret("ns", "\u{feff}key").unwrap();
        assert!(store.list_keys("ns").unwrap().is_empty());
        store.set_secret("\u{0085}", "key", "value").unwrap();
        store.delete_namespace("\u{0085}\u{feff}").unwrap();
        assert!(store.list_keys("\u{0085}").unwrap().is_empty());
    }

    #[test]
    fn accepts_node_base64_variants_with_authenticated_ciphertext() {
        let cipher = AesGcmCipher::from_bytes([7; 32]);
        let envelope =
            "v1:aes:AAEC AwQF!!BgcICQoL:K-6Mu4laWVgV9WBOYWNisg:e-0q2TBvtjtawoTuiywV1wSTMGeKxw";
        assert_eq!(
            cipher.decrypt(envelope).unwrap().plaintext,
            "clé-for-parity-密钥"
        );
        for (text, decoded) in [
            ("YWJj=ZGVm", &b"abc"[..]),
            ("Y!R_", &b"a\x1f"[..]),
            ("YWJjA", &b"abc"[..]),
            ("YQ😀", &b"a"[..]),
            ("+_8", &b"\xfb\xff"[..]),
        ] {
            assert_eq!(decode_envelope_part(text).unwrap(), decoded, "{text}");
        }
        assert!(cipher.decrypt(&envelope.replace("e-0q", "f-0q")).is_err());
    }

    #[test]
    fn reencrypt_does_not_overwrite_a_concurrent_update() {
        struct UpdatingCipher {
            inner: AesGcmCipher,
            conn: Arc<Mutex<rusqlite::Connection>>,
        }
        impl SecretCipher for UpdatingCipher {
            fn is_available(&self) -> bool {
                true
            }
            fn encrypt(&self, text: &str) -> Result<String, KeyringError> {
                self.inner.encrypt(text)
            }
            fn decrypt(&self, ciphertext: &str) -> Result<SecretDecryptResult, KeyringError> {
                let mut old = self.inner.decrypt(ciphertext)?;
                let new_ciphertext = self.inner.encrypt("replacement")?;
                self.conn.lock().unwrap().execute(
                    "UPDATE encrypted_secrets SET ciphertext = ?1 WHERE namespace = 'ns' AND secret_key = 'key'",
                    [&new_ciphertext],
                )?;
                old.needs_re_encryption = true;
                Ok(old)
            }
        }
        let conn = Arc::new(Mutex::new(rusqlite::Connection::open_in_memory().unwrap()));
        let inner = AesGcmCipher::from_bytes([1; 32]);
        let store = SecretStore::new(
            conn.clone(),
            Arc::new(UpdatingCipher {
                inner: inner.clone(),
                conn,
            }),
        );
        store.ensure_schema().unwrap();
        store.set_secret("ns", "key", "old").unwrap();
        assert_eq!(store.require_secret("ns", "key").unwrap(), "old");
        assert_eq!(
            inner
                .decrypt(&secret_row(&store, "ns", "key").0)
                .unwrap()
                .plaintext,
            "replacement"
        );
    }

    struct RotatingCipher {
        inner: AesGcmCipher,
        encrypts: AtomicUsize,
    }

    impl RotatingCipher {
        fn new() -> Self {
            Self {
                inner: AesGcmCipher::from_bytes([0x11; 32]),
                encrypts: AtomicUsize::new(0),
            }
        }
    }

    impl SecretCipher for RotatingCipher {
        fn is_available(&self) -> bool {
            true
        }

        fn encrypt(&self, plaintext: &str) -> Result<String, KeyringError> {
            self.encrypts.fetch_add(1, Ordering::SeqCst);
            self.inner.encrypt(plaintext)
        }

        fn decrypt(&self, ciphertext: &str) -> Result<SecretDecryptResult, KeyringError> {
            let mut decrypted = self.inner.decrypt(ciphertext)?;
            decrypted.needs_re_encryption = self.encrypts.load(Ordering::SeqCst) == 1;
            Ok(decrypted)
        }
    }

    struct ToggleCipher {
        inner: AesGcmCipher,
        available: AtomicBool,
        encrypts: AtomicUsize,
        decrypts: AtomicUsize,
    }

    impl ToggleCipher {
        fn new() -> Self {
            Self {
                inner: AesGcmCipher::from_bytes([0x22; 32]),
                available: AtomicBool::new(true),
                encrypts: AtomicUsize::new(0),
                decrypts: AtomicUsize::new(0),
            }
        }
    }

    impl SecretCipher for ToggleCipher {
        fn is_available(&self) -> bool {
            self.available.load(Ordering::SeqCst)
        }

        fn encrypt(&self, plaintext: &str) -> Result<String, KeyringError> {
            self.encrypts.fetch_add(1, Ordering::SeqCst);
            self.inner.encrypt(plaintext)
        }

        fn decrypt(&self, ciphertext: &str) -> Result<SecretDecryptResult, KeyringError> {
            self.decrypts.fetch_add(1, Ordering::SeqCst);
            self.inner.decrypt(ciphertext)
        }
    }

    #[test]
    fn keyring_error_redacts_and_maps_to_rpc() {
        for code in [
            KeyringErrorCode::KeyringError,
            KeyringErrorCode::SecretMissing,
            KeyringErrorCode::InvalidArgument,
        ] {
            let json = serde_json::to_string(&code).unwrap();
            assert_eq!(json, format!("\"{}\"", code.as_str()));
            let back: KeyringErrorCode = serde_json::from_str(&json).unwrap();
            assert_eq!(back, code);
            let rpc: RpcErrorCode = code.into();
            assert_eq!(rpc.as_str(), code.as_str());
            assert_eq!(code.to_string(), code.as_str());
        }

        let err = KeyringError::keyring("authorization: sk-ant-1234567890abcdef Bearer abc.def");
        assert_eq!(err.code(), KeyringErrorCode::KeyringError);
        assert_eq!(err.message(), "authorization: [REDACTED] Bearer [REDACTED]");
        assert!(!err.message().contains("sk-ant-1234567890abcdef"));
        assert!(!err.message().contains("abc.def"));
        assert_eq!(err.to_string(), err.message());
        let payload = err.to_rpc_error();
        assert_eq!(payload.code, RpcErrorCode::KeyringError);
        assert_eq!(payload.message, err.message());
        assert!(payload.detail.is_none());
        let from_payload = RpcErrorPayload::from(err);
        assert_eq!(from_payload.code, RpcErrorCode::KeyringError);

        let missing = KeyringError::secret_missing("token sk-proj-secret1234567890");
        assert_eq!(missing.code(), KeyringErrorCode::SecretMissing);
        assert_eq!(
            RpcErrorPayload::from(missing.clone()).code,
            RpcErrorCode::SecretMissing
        );
        assert!(!missing.message().contains("sk-proj-secret1234567890"));
        assert!(missing.message().contains("[REDACTED_KEY]"));

        let invalid = KeyringError::invalid_argument("password=hunter2");
        assert_eq!(invalid.code(), KeyringErrorCode::InvalidArgument);
        assert_eq!(invalid.message(), "password=[REDACTED]");
        assert_eq!(
            RpcErrorCode::from(invalid.code()),
            RpcErrorCode::InvalidArgument
        );

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let db_err = conn.execute("NOT SQL", []).unwrap_err();
        let mapped = KeyringError::from(db_err);
        assert_eq!(mapped.code(), KeyringErrorCode::KeyringError);
        assert!(mapped.message().starts_with("Secret store database error:"));
    }

    #[test]
    fn aes_gcm_roundtrip_and_rejects_bad_input() {
        let err = AesGcmCipher::new(&[0u8; 16]).unwrap_err();
        assert_eq!(err.code(), KeyringErrorCode::InvalidArgument);
        assert_eq!(err.message(), "AES-256-GCM key must be exactly 32 bytes");
        assert!(AesGcmCipher::new(&[0u8; 31]).is_err());
        assert!(AesGcmCipher::new(&[0u8; 33]).is_err());
        assert!(AesGcmCipher::new(&[]).is_err());

        let cipher = AesGcmCipher::generate();
        assert!(cipher.is_available());
        assert_eq!(
            format!("{cipher:?}"),
            "AesGcmCipher { key: \"[redacted]\" }"
        );

        let plain = "super-secret-plaintext-value";
        let encrypted = cipher.encrypt(plain).unwrap();
        let again = cipher.encrypt(plain).unwrap();
        assert_ne!(encrypted, again);
        assert!(encrypted.starts_with("v1:aes:"));
        let rest = encrypted.strip_prefix("v1:aes:").unwrap();
        let parts: Vec<_> = rest.split(':').collect();
        assert_eq!(parts.len(), 3);
        let iv = STANDARD.decode(parts[0]).unwrap();
        let tag = STANDARD.decode(parts[1]).unwrap();
        let ct = STANDARD.decode(parts[2]).unwrap();
        assert_eq!(iv.len(), AES_IV_BYTES);
        assert_eq!(tag.len(), AES_TAG_BYTES);
        assert_eq!(ct.len(), plain.len());
        let decrypted = cipher.decrypt(&encrypted).unwrap();
        assert_eq!(decrypted.plaintext, plain);
        assert!(!decrypted.needs_re_encryption);
        let unicode = cipher.encrypt("密钥-🎵").unwrap();
        assert_eq!(cipher.decrypt(&unicode).unwrap().plaintext, "密钥-🎵");
        assert_eq!(
            cipher
                .decrypt(&cipher.encrypt("").unwrap())
                .unwrap()
                .plaintext,
            ""
        );

        let other = AesGcmCipher::from_bytes([9u8; 32]);
        let wrong_key = other.decrypt(&encrypted).unwrap_err();
        assert_eq!(wrong_key.code(), KeyringErrorCode::KeyringError);
        assert!(!wrong_key.message().contains(plain));
        assert!(
            wrong_key
                .message()
                .contains("authentication tag verification failed")
        );

        let mut tag_bytes = tag.clone();
        tag_bytes[0] ^= 0xff;
        let tampered_tag = format!(
            "v1:aes:{}:{}:{}",
            STANDARD.encode(&iv),
            STANDARD.encode(&tag_bytes),
            STANDARD.encode(&ct)
        );
        let mut ct_bytes = ct.clone();
        if let Some(first) = ct_bytes.first_mut() {
            *first ^= 0xff;
        }
        let tampered_ct = format!(
            "v1:aes:{}:{}:{}",
            STANDARD.encode(&iv),
            STANDARD.encode(&tag),
            STANDARD.encode(&ct_bytes)
        );
        let sliced = format!("{}AA", &encrypted[..encrypted.len() - 2]);
        for sample in [
            tampered_tag.as_str(),
            tampered_ct.as_str(),
            sliced.as_str(),
            "v0:other:abc",
            "v1:aes:onlyonepart",
            "v1:aes:a:b",
            "v1:aes:a:b:c:d",
            "v1:aes:AA==:BB==:CC==",
            "v1:aes:!!!!:####:$$$$",
        ] {
            let failure = cipher.decrypt(sample).unwrap_err();
            assert_eq!(failure.code(), KeyringErrorCode::KeyringError, "{sample}");
            assert!(!failure.message().contains(plain), "{sample}");
            assert!(!failure.to_string().contains(plain), "{sample}");
        }

        let key: Key<Aes256Gcm> = [7u8; 32].into();
        let aes = Aes256Gcm::new(&key);
        let iv = [1u8; 12];
        let nonce: Nonce<_> = iv.into();
        let mut raw = vec![0xff, 0xfe, 0xfd];
        let raw_tag = aes
            .encrypt_inout_detached(&nonce, b"", raw.as_mut_slice().into())
            .unwrap();
        let envelope = format!(
            "v1:aes:{}:{}:{}",
            STANDARD.encode(iv),
            STANDARD.encode(raw_tag),
            STANDARD.encode(&raw)
        );
        let utf8_err = AesGcmCipher::from_bytes([7u8; 32])
            .decrypt(&envelope)
            .unwrap_err();
        assert_eq!(utf8_err.code(), KeyringErrorCode::KeyringError);
        assert!(utf8_err.message().contains("not valid UTF-8"));
    }

    #[test]
    fn secret_store_crud_upsert_and_reencrypts() {
        let rotating = Arc::new(RotatingCipher::new());
        let store = memory_store(rotating.clone());
        assert!(store.is_available());
        assert!(!store.has_secret("provider", "1").unwrap());
        assert!(store.get_secret("provider", "1").unwrap().is_none());
        let missing = store.require_secret("provider", "1").unwrap_err();
        assert_eq!(missing.code(), KeyringErrorCode::SecretMissing);
        assert_eq!(missing.message(), "Secret \"provider/1\" is not configured");
        assert!(!store.has_secret("", "").unwrap());

        for (namespace, key, plain) in [
            ("", "key", "val"),
            ("   ", "key", "val"),
            ("provider", "", "val"),
            ("provider", "   ", "val"),
            ("provider", "1", ""),
        ] {
            let err = store.set_secret(namespace, key, plain).unwrap_err();
            assert_eq!(
                err.code(),
                KeyringErrorCode::InvalidArgument,
                "{namespace}/{key}"
            );
            assert_eq!(
                err.message(),
                "Secret namespace, key, and plaintext must be non-empty"
            );
        }
        let bad_get = store.get_secret("provider", " ").unwrap_err();
        assert_eq!(bad_get.code(), KeyringErrorCode::InvalidArgument);
        assert_eq!(
            bad_get.message(),
            "Secret namespace and key must be non-empty"
        );
        assert_eq!(
            store.require_secret(" ", "key").unwrap_err().code(),
            KeyringErrorCode::InvalidArgument
        );

        store.set_secret("provider", "1", "sk-initial-key").unwrap();
        assert!(store.has_secret("  provider  ", " 1 ").unwrap());
        assert_eq!(store.list_keys("provider").unwrap(), vec!["1".to_owned()]);
        let (first_ct, created_at, first_updated) = secret_row(&store, "provider", "1");
        assert_eq!(created_at, first_updated);

        thread::sleep(Duration::from_millis(30));
        assert_eq!(
            store.require_secret("provider", "1").unwrap(),
            "sk-initial-key"
        );
        assert_eq!(rotating.encrypts.load(Ordering::SeqCst), 2);
        let (second_ct, created_again, updated_at) = secret_row(&store, "provider", "1");
        assert_ne!(first_ct, second_ct);
        assert_eq!(created_again, created_at);
        assert_ne!(updated_at, created_at);

        thread::sleep(Duration::from_millis(30));
        store.set_secret("provider", "1", "sk-updated-key").unwrap();
        let (third_ct, created_third, updated_third) = secret_row(&store, "provider", "1");
        assert_eq!(created_third, created_at);
        assert_ne!(updated_third, updated_at);
        assert_ne!(third_ct, second_ct);
        store
            .set_secret("  provider  ", "  2  ", "sk-second-key")
            .unwrap();
        store.set_secret("provider", "blank", "   ").unwrap();
        assert_eq!(
            store.list_keys(" provider ").unwrap(),
            vec!["1".to_owned(), "2".to_owned(), "blank".to_owned()]
        );
        store.set_secret("provider", "10", "later").unwrap();
        assert_eq!(
            store.list_keys("provider").unwrap(),
            vec![
                "1".to_owned(),
                "10".to_owned(),
                "2".to_owned(),
                "blank".to_owned()
            ]
        );
        assert_eq!(
            store.get_secret("provider", "1").unwrap().as_deref(),
            Some("sk-updated-key")
        );
        assert_eq!(
            store.get_secret(" provider ", " 2 ").unwrap().as_deref(),
            Some("sk-second-key")
        );
        assert_eq!(
            store.get_secret("provider", "blank").unwrap().as_deref(),
            Some("   ")
        );
        assert_eq!(rotating.encrypts.load(Ordering::SeqCst), 6);

        store.delete_secret(" provider ", " 1 ").unwrap();
        assert!(store.get_secret("provider", "1").unwrap().is_none());
        store.delete_namespace(" provider ").unwrap();
        assert!(store.list_keys("provider").unwrap().is_empty());
        assert!(!store.has_secret("provider", "2").unwrap());
        store.delete_secret("missing", "key").unwrap();
        store.delete_namespace("missing").unwrap();
    }

    #[test]
    fn secret_store_fail_closed_when_cipher_unavailable() {
        let conn = Arc::new(Mutex::new(rusqlite::Connection::open_in_memory().unwrap()));
        init_encrypted_secrets_table(&conn.lock().unwrap()).unwrap();
        init_encrypted_secrets_table(&conn.lock().unwrap()).unwrap();
        let toggle = Arc::new(ToggleCipher::new());
        let store = SecretStore::new(conn.clone(), toggle.clone());
        store.set_secret("provider", "1", "sk-secret").unwrap();
        let encrypts_before = toggle.encrypts.load(Ordering::SeqCst);
        toggle.available.store(false, Ordering::SeqCst);

        assert!(!store.is_available());
        assert!(store.get_secret("provider", "missing").unwrap().is_none());
        assert_eq!(toggle.decrypts.load(Ordering::SeqCst), 0);
        let read_err = store.get_secret("provider", "1").unwrap_err();
        assert_eq!(read_err.code(), KeyringErrorCode::KeyringError);
        assert_eq!(read_err.message(), "OS keychain decryption is unavailable");
        assert_eq!(toggle.decrypts.load(Ordering::SeqCst), 0);
        let write_err = store.set_secret("provider", "2", "sk-secret").unwrap_err();
        assert_eq!(write_err.code(), KeyringErrorCode::KeyringError);
        assert_eq!(write_err.message(), "OS keychain encryption is unavailable");
        assert_eq!(toggle.encrypts.load(Ordering::SeqCst), encrypts_before);

        let bare = Arc::new(Mutex::new(rusqlite::Connection::open_in_memory().unwrap()));
        let unready = SecretStore::new(bare, Arc::new(AesGcmCipher::generate()));
        let db_err = unready.set_secret("ns", "key", "value").unwrap_err();
        assert_eq!(db_err.code(), KeyringErrorCode::KeyringError);
        assert!(db_err.message().contains("Secret store database error:"));
        unready.ensure_schema().unwrap();
        unready.ensure_schema().unwrap();
        unready.set_secret("ns", "key", "value").unwrap();
        assert_eq!(
            unready.get_secret("ns", "key").unwrap().as_deref(),
            Some("value")
        );
    }

    #[test]
    fn os_keyring_cipher_construction_does_not_format_key_material() {
        assert_eq!(DEFAULT_KEYRING_SERVICE, "reelvox");
        assert_eq!(DEFAULT_KEYRING_USER, "master-key");
        let cipher = OsKeyringCipher::new();
        let debug = format!("{cipher:?}");
        assert!(debug.contains("reelvox"));
        assert!(debug.contains("master-key"));
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("v1:aes:"));
        let custom = OsKeyringCipher::with_service_user("svc", "usr");
        let custom_debug = format!("{custom:?}");
        assert!(custom_debug.contains("svc"));
        assert!(custom_debug.contains("usr"));
        let _default = OsKeyringCipher::default();
    }

    struct MockKeyring {
        gets: AtomicUsize,
        secret: Mutex<Vec<u8>>,
        missing: AtomicBool,
        store_ok: AtomicBool,
        entry_ok: AtomicBool,
    }

    impl MockKeyring {
        fn ready(secret: Vec<u8>) -> Self {
            Self {
                gets: AtomicUsize::new(0),
                secret: Mutex::new(secret),
                missing: AtomicBool::new(false),
                store_ok: AtomicBool::new(true),
                entry_ok: AtomicBool::new(true),
            }
        }
    }

    impl KeyringBackend for MockKeyring {
        fn store_status_ok(&self) -> bool {
            self.store_ok.load(Ordering::SeqCst)
        }

        fn entry_ok(&self) -> bool {
            self.entry_ok.load(Ordering::SeqCst)
        }

        fn get_secret(&self) -> Result<Vec<u8>, BackendSecretError> {
            self.gets.fetch_add(1, Ordering::SeqCst);
            if self.missing.load(Ordering::SeqCst) {
                return Err(BackendSecretError::NoEntry);
            }
            Ok(self.secret.lock().unwrap().clone())
        }

        fn set_secret(&self, secret: &[u8]) -> Result<(), String> {
            *self.secret.lock().unwrap() = secret.to_vec();
            self.missing.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    fn assert_legacy_safe(err: &KeyringError) {
        assert_eq!(err.code(), KeyringErrorCode::KeyringError);
        assert!(err.message().contains("safeStorage"), "{}", err.message());
        assert!(err.message().contains("v1:safe:"), "{}", err.message());
        assert!(err.message().contains("Settings"), "{}", err.message());
        assert!(!err.message().contains("unavailable"), "{}", err.message());
        assert!(
            !err.message().contains("master key is missing"),
            "{}",
            err.message()
        );
    }

    #[test]
    fn legacy_safe_storage_is_reported_before_keychain_access() {
        let aes = AesGcmCipher::from_bytes([7u8; 32]);
        assert_legacy_safe(&aes.decrypt("v1:safe:blob").unwrap_err());

        let missing = Arc::new(MockKeyring::ready(Vec::new()));
        missing.missing.store(true, Ordering::SeqCst);
        let cipher = OsKeyringCipher::with_backend(missing.clone());
        assert_legacy_safe(&cipher.decrypt("v1:safe:blob").unwrap_err());
        assert_eq!(missing.gets.load(Ordering::SeqCst), 0);

        let toggle = Arc::new(ToggleCipher::new());
        toggle.available.store(false, Ordering::SeqCst);
        let store = memory_store(toggle.clone());
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO encrypted_secrets
                 (namespace, secret_key, ciphertext, created_at, updated_at)
                 VALUES ('provider', 'legacy', 'v1:safe:blob', 't', 't')",
                [],
            )
            .unwrap();
        assert_legacy_safe(&store.get_secret("provider", "legacy").unwrap_err());
        assert_eq!(toggle.decrypts.load(Ordering::SeqCst), 0);
        assert!(!store.is_available());
    }

    #[test]
    fn availability_probe_does_not_read_the_master_key() {
        let mock = Arc::new(MockKeyring::ready(vec![9u8; 16]));
        let cipher = OsKeyringCipher::with_backend(mock.clone());
        assert!(cipher.is_available());
        assert_eq!(mock.gets.load(Ordering::SeqCst), 0);
        mock.store_ok.store(false, Ordering::SeqCst);
        assert!(!cipher.is_available());
        assert_eq!(mock.gets.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn corrupt_master_key_length_is_a_format_error() {
        let mock = Arc::new(MockKeyring::ready(vec![1u8; 16]));
        let cipher = OsKeyringCipher::with_backend(mock);
        let err = cipher.decrypt("v1:aes:aa").unwrap_err();
        assert_eq!(err.code(), KeyringErrorCode::KeyringError);
        assert!(
            err.message()
                .contains("OS keychain master key has invalid format: expected 32 bytes, got 16"),
            "{}",
            err.message()
        );
        assert!(!err.message().contains("unavailable"), "{}", err.message());
    }

    #[test]
    fn secret_store_binds_aad_rejects_cross_row_swaps_and_upgrades_v1_rows() {
        let cipher = Arc::new(AesGcmCipher::from_bytes([0x42; AES_KEY_BYTES]));
        let store = memory_store(cipher.clone());

        // New writes emit v2:aes: envelopes bound to (namespace, secret_key).
        store.set_secret("provider", "1", "sk-first").unwrap();
        store.set_secret("provider", "2", "sk-second").unwrap();
        let stored_v2: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT ciphertext FROM encrypted_secrets WHERE namespace = 'provider' AND secret_key = '1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(stored_v2.starts_with(AES_V2_PREFIX), "{stored_v2}");
        assert_eq!(
            store.get_secret("provider", "1").unwrap().as_deref(),
            Some("sk-first")
        );

        // Direct decryption of a v2 envelope without AAD must fail (no fallback to empty AAD).
        let empty_aad_err = cipher.decrypt(&stored_v2).unwrap_err();
        assert_eq!(empty_aad_err.code(), KeyringErrorCode::KeyringError);

        // Copying row ('provider','1') ciphertext onto row ('provider','2') fails AAD auth.
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE encrypted_secrets SET ciphertext = ?1 WHERE namespace = 'provider' AND secret_key = '2'",
                [&stored_v2],
            )
            .unwrap();
        let swap_err = store.get_secret("provider", "2").unwrap_err();
        assert_eq!(swap_err.code(), KeyringErrorCode::KeyringError);

        // Delimiter-collision resistance: ("a:b", "c") ciphertext cannot decrypt under ("a", "b:c").
        store.set_secret("a:b", "c", "delim-secret").unwrap();
        let ab_ct: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT ciphertext FROM encrypted_secrets WHERE namespace = 'a:b' AND secret_key = 'c'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO encrypted_secrets (namespace, secret_key, ciphertext, created_at, updated_at)
                 VALUES ('a', 'b:c', ?1, 't', 't')",
                [&ab_ct],
            )
            .unwrap();
        assert!(store.get_secret("a", "b:c").is_err());

        // Legacy v1:aes: rows decrypt with empty AAD and transparently CAS-upgrade to v2:aes:.
        let legacy_v1 = cipher.encrypt("legacy-secret").unwrap();
        assert!(legacy_v1.starts_with(AES_PREFIX));
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO encrypted_secrets (namespace, secret_key, ciphertext, created_at, updated_at)
                 VALUES ('mcp', 'srv-1', ?1, 't', 't')",
                [&legacy_v1],
            )
            .unwrap();
        assert_eq!(
            store.get_secret("mcp", "srv-1").unwrap().as_deref(),
            Some("legacy-secret")
        );
        let upgraded: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT ciphertext FROM encrypted_secrets WHERE namespace = 'mcp' AND secret_key = 'srv-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(upgraded.starts_with(AES_V2_PREFIX), "{upgraded}");
        assert_eq!(
            store.get_secret("mcp", "srv-1").unwrap().as_deref(),
            Some("legacy-secret")
        );
    }

    #[test]
    fn os_keyring_cipher_forwards_aad_for_v2_upgrade_swap_rejection_and_v1_safe() {
        let key = vec![0x77u8; AES_KEY_BYTES];
        let mock = Arc::new(MockKeyring::ready(key.clone()));
        let cipher = Arc::new(OsKeyringCipher::with_backend(mock.clone()));
        let store = memory_store(cipher.clone());

        // Write via OsKeyringCipher -> v2:aes:
        store.set_secret("provider", "10", "os-secret").unwrap();
        let v2_ct: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT ciphertext FROM encrypted_secrets WHERE namespace = 'provider' AND secret_key = '10'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(v2_ct.starts_with(AES_V2_PREFIX), "{v2_ct}");
        assert_eq!(
            store.get_secret("provider", "10").unwrap().as_deref(),
            Some("os-secret")
        );

        // Cross-row swap fails under OsKeyringCipher::decrypt_with_aad.
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO encrypted_secrets (namespace, secret_key, ciphertext, created_at, updated_at)
                 VALUES ('provider', '11', ?1, 't', 't')",
                [&v2_ct],
            )
            .unwrap();
        assert!(store.get_secret("provider", "11").is_err());

        // Legacy v1:aes: upgrades cleanly through OsKeyringCipher::decrypt_with_aad + encrypt_with_aad.
        let raw_aes = AesGcmCipher::new(&key).unwrap();
        let legacy_ct = raw_aes.encrypt("os-legacy").unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO encrypted_secrets (namespace, secret_key, ciphertext, created_at, updated_at)
                 VALUES ('provider', '12', ?1, 't', 't')",
                [&legacy_ct],
            )
            .unwrap();
        assert_eq!(
            store.get_secret("provider", "12").unwrap().as_deref(),
            Some("os-legacy")
        );
        let upgraded: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT ciphertext FROM encrypted_secrets WHERE namespace = 'provider' AND secret_key = '12'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(upgraded.starts_with(AES_V2_PREFIX), "{upgraded}");

        // v1:safe: must fail before touching the keychain backend in decrypt_with_aad.
        let untouched = Arc::new(MockKeyring::ready(Vec::new()));
        untouched.missing.store(true, Ordering::SeqCst);
        let fresh_os = OsKeyringCipher::with_backend(untouched.clone());
        assert_legacy_safe(
            &fresh_os
                .decrypt_with_aad("v1:safe:blob", b"aad")
                .unwrap_err(),
        );
        assert_eq!(untouched.gets.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn secret_store_with_telemetry_records_locks_queries_and_writes() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        init_encrypted_secrets_table(&conn).unwrap();
        let telemetry = Arc::new(InvocationMetricsRegistry::new());
        let store = SecretStore::with_telemetry(
            Arc::new(Mutex::new(conn)),
            Arc::new(AesGcmCipher::generate()),
            Arc::clone(&telemetry),
        );

        store.set_secret("provider", "1", "secret").unwrap();
        assert_eq!(
            store.get_secret("provider", "1").unwrap().as_deref(),
            Some("secret")
        );
        assert!(store.has_secret("provider", "1").unwrap());
        assert_eq!(store.list_keys("provider").unwrap(), vec!["1".to_owned()]);
        store.delete_secret("provider", "1").unwrap();

        let snap = telemetry.snapshot();
        assert_eq!(snap.sqlite.lock_acquisitions, 5);
        assert_eq!(snap.sqlite.query_count, 3);
        assert_eq!(snap.sqlite.rows_read, 3);
        assert_eq!(snap.sqlite.write_count, 2);
        assert_eq!(snap.sqlite.rows_written, 2);
    }

    #[test]
    fn probe_secret_backend_capabilities_is_non_destructive_and_reports_fallback() {
        struct UnreachableDbusKeyring {
            secret: Mutex<Vec<u8>>,
            writes: AtomicUsize,
        }
        impl KeyringBackend for UnreachableDbusKeyring {
            fn store_status_ok(&self) -> bool {
                true
            }
            fn entry_ok(&self) -> bool {
                true
            }
            fn probe_reachability(&self) -> Result<(), String> {
                Err("org.freedesktop.secrets unavailable on D-Bus session".to_owned())
            }
            fn get_secret(&self) -> Result<Vec<u8>, BackendSecretError> {
                Ok(self.secret.lock().unwrap().clone())
            }
            fn set_secret(&self, _secret: &[u8]) -> Result<(), String> {
                self.writes.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        let expected_backend = SecretBackendKind::for_platform(current_platform());

        // 1. Reachable OS keyring: reports available = true, no fallback, zero writes/overwrites.
        let healthy_mock = Arc::new(MockKeyring::ready(vec![0x55; AES_KEY_BYTES]));
        let os_store = memory_store(Arc::new(OsKeyringCipher::with_backend(
            healthy_mock.clone(),
        )));
        assert!(!os_store.uses_sqlite_fallback());
        let caps = os_store.probe_secret_backend_capabilities();
        assert_eq!(caps.backend, expected_backend);
        assert!(caps.available);
        assert_eq!(caps.status_detail, None);
        assert_eq!(healthy_mock.gets.load(Ordering::SeqCst), 0);
        assert_eq!(
            *healthy_mock.secret.lock().unwrap(),
            vec![0x55; AES_KEY_BYTES]
        );

        // 2. Unreachable Linux Secret Service / D-Bus keyring: reports available = false + detail.
        let unreachable = Arc::new(UnreachableDbusKeyring {
            secret: Mutex::new(vec![0x99; AES_KEY_BYTES]),
            writes: AtomicUsize::new(0),
        });
        let dbus_store = memory_store(Arc::new(OsKeyringCipher::with_backend(unreachable.clone())));
        let dbus_caps = dbus_store.probe_secret_backend_capabilities();
        assert_eq!(dbus_caps.backend, expected_backend);
        assert!(!dbus_caps.available);
        assert!(
            dbus_caps
                .status_detail
                .as_deref()
                .is_some_and(|d| d.contains("org.freedesktop.secrets unavailable")),
            "{dbus_caps:?}"
        );
        assert_eq!(unreachable.writes.load(Ordering::SeqCst), 0);

        // 3. Encrypted SQLite AES-256-GCM fallback store: preserves existing secrets and reports fallback active.
        let fallback_store =
            memory_store(Arc::new(AesGcmCipher::from_bytes([0x33; AES_KEY_BYTES])));
        fallback_store
            .set_secret("provider", "1", "sk-preserved-secret")
            .unwrap();
        assert!(fallback_store.uses_sqlite_fallback());
        let fallback_caps = fallback_store.probe_secret_backend_capabilities();
        assert_eq!(fallback_caps.backend, expected_backend);
        assert!(
            fallback_caps
                .status_detail
                .as_deref()
                .is_some_and(|d| d.contains("encrypted SQLite AES-256-GCM fallback active")),
            "{fallback_caps:?}"
        );
        assert_eq!(
            fallback_store
                .get_secret("provider", "1")
                .unwrap()
                .as_deref(),
            Some("sk-preserved-secret")
        );
    }
}
