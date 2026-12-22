//! Signed WBC hot-update admission.
//!
//! This module is the policy boundary for downloaded gameplay updates. It does
//! not download files or persist the rollback counter; the host owns secure
//! storage and passes the previously admitted security epoch.
//!
//! Hard rules:
//! * hot-update payloads are WBC metadata/bytecode only;
//! * native slabs, dynamic libraries, JIT images and non-WBC fallbacks fail;
//! * target and WBC ABI must match exactly;
//! * a lower security epoch is rejected as rollback;
//! * iOS/macOS hot-update hosts may require pure interpretation.

use crate::hybrid::ExecutionContract;
use crate::wanglib::ArchiveTarget;
use std::path::{Path, PathBuf};

/// 持久化 anti-rollback 计数器。宿主 App 负责把文件放进受保护目录
/// （iOS Application Support + Keychain 保护、Android 私有目录）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RollbackStoreError {
    Io(String),
    Corrupt,
    InvalidEpoch,
    Rollback { offered: u64, installed: u64 },
}

impl std::fmt::Display for RollbackStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "E_ROLLBACK_IO: {msg}"),
            Self::Corrupt => write!(f, "E_ROLLBACK_CORRUPT"),
            Self::InvalidEpoch => write!(f, "E_ROLLBACK_EPOCH: security epoch must be non-zero"),
            Self::Rollback { offered, installed } => write!(
                f,
                "E_UPDATE_ROLLBACK: security epoch {offered} < installed {installed}"
            ),
        }
    }
}

impl std::error::Error for RollbackStoreError {}

pub trait RollbackStore {
    fn load(&self) -> Result<u64, RollbackStoreError>;
    fn commit(&self, epoch: u64) -> Result<(), RollbackStoreError>;
}

/// 本地文件实现的 anti-rollback 存储：单行十进制 epoch，同目录临时文件 + rename
/// 原子替换，提交时强制单调递增。
#[derive(Clone, Debug)]
pub struct FileRollbackStore {
    path: PathBuf,
}

impl FileRollbackStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl RollbackStore for FileRollbackStore {
    fn load(&self) -> Result<u64, RollbackStoreError> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => text
                .trim()
                .parse::<u64>()
                .map_err(|_| RollbackStoreError::Corrupt),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(RollbackStoreError::Io(e.to_string())),
        }
    }

    fn commit(&self, epoch: u64) -> Result<(), RollbackStoreError> {
        if epoch == 0 {
            return Err(RollbackStoreError::InvalidEpoch);
        }
        let installed = self.load()?;
        if epoch < installed {
            return Err(RollbackStoreError::Rollback { offered: epoch, installed });
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| RollbackStoreError::Io(e.to_string()))?;
        }
        let tmp = self.path.with_extension("tmp");
        {
            use std::io::Write;
            let mut file = std::fs::File::create(&tmp)
                .map_err(|e| RollbackStoreError::Io(e.to_string()))?;
            file.write_all(format!("{epoch}\n").as_bytes())
                .map_err(|e| RollbackStoreError::Io(e.to_string()))?;
            file.sync_all()
                .map_err(|e| RollbackStoreError::Io(e.to_string()))?;
        }
        std::fs::rename(&tmp, &self.path).map_err(|e| RollbackStoreError::Io(e.to_string()))?;
        #[cfg(unix)]
        if let Some(parent) = self.path.parent() {
            if let Ok(dir) = std::fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
        Ok(())
    }
}

/// 验签通过后提交 anti-rollback。提交失败不得继续安装。
pub fn admit_and_commit(
    facts: &HotUpdateFacts<'_>,
    host: &HotUpdateHost,
    store: &dyn RollbackStore,
) -> Result<AdmittedHotUpdate, HotUpdateError> {
    let map_store_error = |e: RollbackStoreError| match e {
        RollbackStoreError::Rollback { offered, installed } => {
            HotUpdateError::Rollback { offered, installed }
        }
        RollbackStoreError::InvalidEpoch => HotUpdateError::InvalidEpoch,
        other => HotUpdateError::RollbackStore(other.to_string()),
    };
    let installed = store.load().map_err(map_store_error)?;
    let admitted = admit_wbc_update(facts, installed, host)?;
    store.commit(admitted.security_epoch).map_err(map_store_error)?;
    Ok(admitted)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HotUpdateHost {
    pub target: ArchiveTarget,
    pub wbc_abi: u32,
    /// iOS must be true. macOS may also select the same App-Store-safe policy;
    /// desktop JIT is never part of the portable hot-update contract.
    pub pure_interpreter_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotUpdateFacts<'a> {
    pub target: ArchiveTarget,
    pub wbc_abi: u32,
    pub security_epoch: u64,
    pub contract: &'a ExecutionContract,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdmittedHotUpdate {
    pub security_epoch: u64,
    pub target: ArchiveTarget,
    pub wbc_abi: u32,
    pub pure_interpreter: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HotUpdateError {
    Rollback { offered: u64, installed: u64 },
    WrongTarget { offered: ArchiveTarget, host: ArchiveTarget },
    WrongAbi { offered: u32, host: u32 },
    InvalidEpoch,
    IncompleteWbc(String),
    NativeCodeForbidden,
    ApplePureInterpreterRequired,
    RollbackStore(String),
    Trust(String),
    Install(String),
}

impl std::fmt::Display for HotUpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rollback { offered, installed } => write!(
                f,
                "E_UPDATE_ROLLBACK: security epoch {offered} < installed {installed}"
            ),
            Self::WrongTarget { offered, host } => write!(
                f,
                "E_UPDATE_TARGET: expected {}, found {}",
                host.tag(),
                offered.tag()
            ),
            Self::WrongAbi { offered, host } => {
                write!(f, "E_UPDATE_ABI: WBC ABI {offered} != host {host}")
            }
            Self::InvalidEpoch => write!(f, "E_UPDATE_EPOCH: security epoch must be non-zero"),
            Self::IncompleteWbc(reason) => write!(f, "E_WBC_INCOMPLETE: {reason}"),
            Self::NativeCodeForbidden => write!(
                f,
                "E_UPDATE_NATIVE_FORBIDDEN: hot updates contain WBC only; native code belongs in the reviewed base package"
            ),
            Self::ApplePureInterpreterRequired => write!(
                f,
                "E_APPLE_W_X: this host admits only pure interpreted WBC; no JIT, executable mmap, dlopen or native hot-update section"
            ),
            Self::RollbackStore(reason) => write!(f, "E_UPDATE_ROLLBACK_STORE: {reason}"),
            Self::Trust(reason) => write!(f, "E_UPDATE_TRUST: {reason}"),
            Self::Install(reason) => write!(f, "E_UPDATE_INSTALL: {reason}"),
        }
    }
}

impl std::error::Error for HotUpdateError {}

/// Admit an already authenticated and parsed WBC update against local state.
///
/// Signature verification is deliberately separate: call
/// [`verify_signed_wbc_update`] first when the `publisher-archives` feature is
/// enabled, or use another audited authenticator that yields the exact payload.
pub fn admit_wbc_update(
    facts: &HotUpdateFacts<'_>,
    installed_security_epoch: u64,
    host: &HotUpdateHost,
) -> Result<AdmittedHotUpdate, HotUpdateError> {
    if facts.security_epoch == 0 {
        return Err(HotUpdateError::InvalidEpoch);
    }
    if facts.security_epoch < installed_security_epoch {
        return Err(HotUpdateError::Rollback {
            offered: facts.security_epoch,
            installed: installed_security_epoch,
        });
    }
    if facts.target != host.target {
        return Err(HotUpdateError::WrongTarget { offered: facts.target, host: host.target });
    }
    if facts.wbc_abi != host.wbc_abi {
        return Err(HotUpdateError::WrongAbi { offered: facts.wbc_abi, host: host.wbc_abi });
    }

    let c = facts.contract;
    if c.native_slab_present
        || c.hot_update_native_allowed
        || c.requested == crate::hybrid::ExecutionMode::FullAot
    {
        return Err(HotUpdateError::NativeCodeForbidden);
    }
    if host.target == ArchiveTarget::Ios
        && (!host.pure_interpreter_only || !c.apple_pure_interpreter_required)
    {
        // iOS is always pure interpreted WBC: the host policy and the explicit
        // iOS contract bit must both be present even if a caller tries to
        // describe an iOS package as a generic desktop payload.
        return Err(HotUpdateError::ApplePureInterpreterRequired);
    }
    if let Err(reason) = c.require_strict_wbc() {
        return Err(HotUpdateError::IncompleteWbc(reason));
    }
    if c.requested != crate::hybrid::ExecutionMode::Wbc || !c.wbc_complete {
        return Err(HotUpdateError::IncompleteWbc(
            "downloaded hot update must be complete WBC, not Hybrid or native AOT".into(),
        ));
    }

    Ok(AdmittedHotUpdate {
        security_epoch: facts.security_epoch,
        target: facts.target,
        wbc_abi: facts.wbc_abi,
        pure_interpreter: host.pure_interpreter_only || host.target == ArchiveTarget::Ios,
    })
}

#[cfg(feature = "publisher-archives")]
pub mod signed {
    //! Exact-byte Ed25519 envelope for WBC update payloads.
    //!
    //! The signature covers audience, rollback epoch, WBC ABI and the complete
    //! payload. There is no algorithm negotiation inside the envelope.
    //! `TrustProvider` holds audience-scoped trusted public keys for key
    //! rotation; `ProtectedUpdateSession` combines it with a durable rollback
    //! store and a `HybridRegistry` so an update is verified, admitted, loaded
    //! and committed as one protected operation.

    use super::*;
    use ring::signature::{UnparsedPublicKey, ED25519};

    const DOMAIN: &[u8] = b"WANG.wbc-hot-update.v1\0";
    const VERSION: u8 = 1;
    const SIGNATURE_BYTES: usize = 64;
    const LABEL_LIMIT: usize = 63;
    const TARGET_LIMIT: usize = 7;
    pub const MAX_WBC_UPDATE_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;

    #[derive(Clone, Debug, Eq, PartialEq)]
    pub enum EnvelopeError {
        InvalidPolicy,
        Size,
        Framing,
        UnsupportedVersion,
        BadSignature,
        WrongAudience,
    }

    #[derive(Clone, Debug, Eq, PartialEq)]
    pub struct VerifiedEnvelope<'a> {
        pub payload: &'a [u8],
        pub product: &'a str,
        pub channel: &'a str,
        pub target: ArchiveTarget,
        pub security_epoch: u64,
        pub wbc_abi: u32,
    }

    pub struct UpdateSigningPolicy<'a> {
        key: [u8; 32],
        product: &'a str,
        channel: &'a str,
        target: ArchiveTarget,
    }

    impl<'a> UpdateSigningPolicy<'a> {
        pub fn new(
            key: [u8; 32],
            product: &'a str,
            channel: &'a str,
            target: ArchiveTarget,
        ) -> Result<Self, EnvelopeError> {
            if !valid_label(product.as_bytes()) || !valid_label(channel.as_bytes()) {
                return Err(EnvelopeError::InvalidPolicy);
            }
            Ok(Self { key, product, channel, target })
        }

        /// Build the exact signed transcript. A signer signs these bytes and
        /// appends the 64-byte Ed25519 signature.
        pub fn transcript(
            &self,
            security_epoch: u64,
            wbc_abi: u32,
            payload: &[u8],
        ) -> Result<Vec<u8>, EnvelopeError> {
            if security_epoch == 0
                || payload.is_empty()
                || payload.len() > MAX_WBC_UPDATE_PAYLOAD_BYTES
            {
                return Err(EnvelopeError::Size);
            }
            let target = self.target.tag().as_bytes();
            let mut out = Vec::with_capacity(
                DOMAIN.len() + 1 + 3 + 8 + 4 + 4 + self.product.len() + self.channel.len()
                    + target.len() + payload.len(),
            );
            out.extend_from_slice(DOMAIN);
            out.push(VERSION);
            out.extend_from_slice(&[
                self.product.len() as u8,
                self.channel.len() as u8,
                target.len() as u8,
            ]);
            out.extend_from_slice(&security_epoch.to_le_bytes());
            out.extend_from_slice(&wbc_abi.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(self.product.as_bytes());
            out.extend_from_slice(self.channel.as_bytes());
            out.extend_from_slice(target);
            out.extend_from_slice(payload);
            Ok(out)
        }
    }

    fn valid_label(bytes: &[u8]) -> bool {
        let alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
        bytes.len() <= LABEL_LIMIT
            && bytes.first().copied().is_some_and(alnum)
            && bytes.iter().copied().all(|b| alnum(b) || matches!(b, b'.' | b'_' | b'-'))
    }

    struct EnvelopeParts<'a> {
        signed: &'a [u8],
        signature: &'a [u8],
        product: &'a str,
        channel: &'a str,
        target: ArchiveTarget,
        target_bytes: &'a [u8],
        security_epoch: u64,
        wbc_abi: u32,
        payload: &'a [u8],
    }

    fn parse_envelope<'a>(bytes: &'a [u8]) -> Result<EnvelopeParts<'a>, EnvelopeError> {
        use EnvelopeError::*;
        let fixed = DOMAIN.len() + 1 + 3 + 8 + 4 + 4;
        if bytes.len() < fixed + SIGNATURE_BYTES || !bytes.starts_with(DOMAIN) {
            return Err(Framing);
        }
        let (signed, signature) = bytes.split_at(bytes.len() - SIGNATURE_BYTES);
        let header = &signed[DOMAIN.len()..fixed];
        if header[0] != VERSION {
            return Err(UnsupportedVersion);
        }
        let product_len = header[1] as usize;
        let channel_len = header[2] as usize;
        let target_len = header[3] as usize;
        if !(1..=LABEL_LIMIT).contains(&product_len)
            || !(1..=LABEL_LIMIT).contains(&channel_len)
            || !(1..=TARGET_LIMIT).contains(&target_len)
        {
            return Err(Framing);
        }
        let security_epoch =
            u64::from_le_bytes(header[4..12].try_into().map_err(|_| Framing)?);
        let wbc_abi = u32::from_le_bytes(header[12..16].try_into().map_err(|_| Framing)?);
        let payload_len =
            u32::from_le_bytes(header[16..20].try_into().map_err(|_| Framing)?) as usize;
        if security_epoch == 0 || payload_len == 0 || payload_len > MAX_WBC_UPDATE_PAYLOAD_BYTES {
            return Err(Size);
        }
        let labels_len = product_len + channel_len + target_len;
        let start = fixed + labels_len;
        if signed.len() != start + payload_len {
            return Err(Framing);
        }
        let product_bytes = &signed[fixed..fixed + product_len];
        let channel_start = fixed + product_len;
        let channel_bytes = &signed[channel_start..channel_start + channel_len];
        let target_start = channel_start + channel_len;
        let target_bytes = &signed[target_start..target_start + target_len];
        let product = std::str::from_utf8(product_bytes).map_err(|_| Framing)?;
        let channel = std::str::from_utf8(channel_bytes).map_err(|_| Framing)?;
        let target = ArchiveTarget::parse_tag(
            std::str::from_utf8(target_bytes).map_err(|_| Framing)?,
        )
        .map_err(|_| Framing)?;
        Ok(EnvelopeParts {
            signed,
            signature,
            product,
            channel,
            target,
            target_bytes,
            security_epoch,
            wbc_abi,
            payload: &signed[start..],
        })
    }

    pub fn verify_envelope<'a>(
        bytes: &'a [u8],
        policy: &UpdateSigningPolicy<'_>,
    ) -> Result<VerifiedEnvelope<'a>, EnvelopeError> {
        let parts = parse_envelope(bytes)?;
        // Authenticity before audience trust decisions.
        UnparsedPublicKey::new(&ED25519, &policy.key)
            .verify(parts.signed, parts.signature)
            .map_err(|_| EnvelopeError::BadSignature)?;
        if parts.product != policy.product
            || parts.channel != policy.channel
            || parts.target_bytes != policy.target.tag().as_bytes()
        {
            return Err(EnvelopeError::WrongAudience);
        }
        Ok(VerifiedEnvelope {
            payload: parts.payload,
            product: parts.product,
            channel: parts.channel,
            target: parts.target,
            security_epoch: parts.security_epoch,
            wbc_abi: parts.wbc_abi,
        })
    }

    /// A trusted publisher public key scoped to one exact audience.
    #[derive(Clone, Debug, Eq, PartialEq)]
    pub struct TrustedKey {
        public_key: [u8; 32],
        product: String,
        channel: String,
        target: ArchiveTarget,
    }

    impl TrustedKey {
        pub fn new(
            public_key: [u8; 32],
            product: &str,
            channel: &str,
            target: ArchiveTarget,
        ) -> Result<Self, EnvelopeError> {
            if !valid_label(product.as_bytes()) || !valid_label(channel.as_bytes()) {
                return Err(EnvelopeError::InvalidPolicy);
            }
            Ok(Self {
                public_key,
                product: product.to_owned(),
                channel: channel.to_owned(),
                target,
            })
        }

        pub fn public_key(&self) -> [u8; 32] {
            self.public_key
        }

        pub fn product(&self) -> &str {
            &self.product
        }

        pub fn channel(&self) -> &str {
            &self.channel
        }

        pub fn target(&self) -> ArchiveTarget {
            self.target
        }
    }

    /// Production trust provider: holds one or more audience-scoped Ed25519
    /// public keys so keys can be rotated by adding a new key and retiring the
    /// old one without changing the envelope format.
    #[derive(Clone, Debug, Default)]
    pub struct TrustProvider {
        keys: Vec<TrustedKey>,
    }

    impl TrustProvider {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn add_key(&mut self, key: TrustedKey) -> Result<(), EnvelopeError> {
            if self
                .keys
                .iter()
                .any(|existing| existing.public_key == key.public_key)
            {
                return Err(EnvelopeError::InvalidPolicy);
            }
            self.keys.push(key);
            Ok(())
        }

        /// Retire a key during rotation; returns whether it was present.
        pub fn retire_key(&mut self, public_key: [u8; 32]) -> bool {
            let before = self.keys.len();
            self.keys.retain(|key| key.public_key != public_key);
            before != self.keys.len()
        }

        pub fn keys(&self) -> &[TrustedKey] {
            &self.keys
        }

        pub fn is_empty(&self) -> bool {
            self.keys.is_empty()
        }

        pub fn verify<'a>(
            &self,
            envelope: &'a [u8],
        ) -> Result<VerifiedEnvelope<'a>, EnvelopeError> {
            let parts = parse_envelope(envelope)?;
            let mut audience_matched = false;
            for key in &self.keys {
                if key.product != parts.product
                    || key.channel != parts.channel
                    || key.target != parts.target
                {
                    continue;
                }
                audience_matched = true;
                if UnparsedPublicKey::new(&ED25519, &key.public_key)
                    .verify(parts.signed, parts.signature)
                    .is_ok()
                {
                    return Ok(VerifiedEnvelope {
                        payload: parts.payload,
                        product: parts.product,
                        channel: parts.channel,
                        target: parts.target,
                        security_epoch: parts.security_epoch,
                        wbc_abi: parts.wbc_abi,
                    });
                }
            }
            if audience_matched {
                Err(EnvelopeError::BadSignature)
            } else {
                Err(EnvelopeError::WrongAudience)
            }
        }
    }

    // ------------------------- 载荷机密性（AES-256-GCM） -------------------------

    use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
    use ring::rand::{SecureRandom, SystemRandom};

    pub const ENCRYPTED_PAYLOAD_MAGIC: &[u8; 8] = b"WANGENC1";
    const TAG_LEN: usize = 16;
    const ENC_HEADER: usize = 8 + NONCE_LEN;

    #[derive(Clone, Debug, Eq, PartialEq)]
    pub enum CipherError {
        BadMagic,
        Truncated,
        InvalidKey,
        Encrypt,
        Decrypt,
    }

    /// 独立的载荷加密密钥；不得复用签名私钥。
    pub struct UpdateEncryptionKey {
        key: [u8; 32],
    }

    impl UpdateEncryptionKey {
        pub fn new(key: [u8; 32]) -> Self {
            Self { key }
        }
    }

    fn sealing_key(key: &UpdateEncryptionKey) -> Result<LessSafeKey, CipherError> {
        UnboundKey::new(&AES_256_GCM, &key.key)
            .map(LessSafeKey::new)
            .map_err(|_| CipherError::InvalidKey)
    }

    fn cipher_aad(
        policy: &UpdateSigningPolicy<'_>,
        security_epoch: u64,
        wbc_abi: u32,
        plaintext_len: usize,
    ) -> Vec<u8> {
        let mut aad = Vec::with_capacity(64 + policy.product.len() + policy.channel.len());
        aad.extend_from_slice(b"WANG.wbc-hot-update.enc.v1\0");
        aad.push(VERSION);
        aad.extend_from_slice(&[
            policy.product.len() as u8,
            policy.channel.len() as u8,
            policy.target.tag().len() as u8,
        ]);
        aad.extend_from_slice(&security_epoch.to_le_bytes());
        aad.extend_from_slice(&wbc_abi.to_le_bytes());
        aad.extend_from_slice(&(plaintext_len as u32).to_le_bytes());
        aad.extend_from_slice(policy.product.as_bytes());
        aad.extend_from_slice(policy.channel.as_bytes());
        aad.extend_from_slice(policy.target.tag().as_bytes());
        aad
    }

    /// 加密已验签的 WBC 载荷：`WANGENC1 | nonce(12) | ciphertext+tag`。
    /// AAD 绑定 product/channel/target/epoch/WBC ABI，不能跨受众或跨版本重放。
    pub fn seal_payload(
        policy: &UpdateSigningPolicy<'_>,
        key: &UpdateEncryptionKey,
        security_epoch: u64,
        wbc_abi: u32,
        plaintext: &[u8],
    ) -> Result<Vec<u8>, CipherError> {
        if security_epoch == 0 || plaintext.is_empty() || plaintext.len() > MAX_WBC_UPDATE_PAYLOAD_BYTES {
            return Err(CipherError::Encrypt);
        }
        let mut nonce_bytes = [0u8; NONCE_LEN];
        SystemRandom::new().fill(&mut nonce_bytes).map_err(|_| CipherError::Encrypt)?;
        let aad = cipher_aad(policy, security_epoch, wbc_abi, plaintext.len());
        let mut body = plaintext.to_vec();
        sealing_key(key)?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::from(aad.as_slice()),
                &mut body,
            )
            .map_err(|_| CipherError::Encrypt)?;
        let mut out = Vec::with_capacity(ENC_HEADER + body.len());
        out.extend_from_slice(ENCRYPTED_PAYLOAD_MAGIC);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// 先 `verify_envelope` 验签，再解密载荷；任何前缀/密钥/受众/AAD 不匹配都失败。
    pub fn open_payload(
        policy: &UpdateSigningPolicy<'_>,
        key: &UpdateEncryptionKey,
        security_epoch: u64,
        wbc_abi: u32,
        envelope: &[u8],
    ) -> Result<Vec<u8>, CipherError> {
        if envelope.len() < ENC_HEADER + TAG_LEN {
            return Err(CipherError::Truncated);
        }
        if &envelope[..8] != ENCRYPTED_PAYLOAD_MAGIC {
            return Err(CipherError::BadMagic);
        }
        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(&envelope[8..ENC_HEADER]);
        let body = &envelope[ENC_HEADER..];
        let plaintext_len = body.len() - TAG_LEN;
        let aad = cipher_aad(policy, security_epoch, wbc_abi, plaintext_len);
        let mut buf = body.to_vec();
        let opened = sealing_key(key)?
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::from(aad.as_slice()),
                &mut buf,
            )
            .map_err(|_| CipherError::Decrypt)?;
        Ok(opened.to_vec())
    }
}

/// A protected signed-update session: trust provider + rollback store +
/// `HybridRegistry`. Every accepted envelope is verified against the trusted
/// audience keys, decoded as strict WBC, preflighted before the rollback epoch
/// advances, installed atomically, and the epoch is committed durably. Any
/// rejection leaves the previous generation and stored epoch untouched.
#[cfg(feature = "publisher-archives")]
pub struct ProtectedUpdateSession {
    registry: crate::hybrid::vm::HybridRegistry,
    trust: signed::TrustProvider,
    host: HotUpdateHost,
    store: Box<dyn RollbackStore>,
}

#[cfg(feature = "publisher-archives")]
impl ProtectedUpdateSession {
    pub fn new(
        trust: signed::TrustProvider,
        host: HotUpdateHost,
        store: Box<dyn RollbackStore>,
    ) -> Result<Self, HotUpdateError> {
        if trust.is_empty() {
            return Err(HotUpdateError::Trust(
                "trust provider has no trusted public keys".into(),
            ));
        }
        Ok(Self {
            registry: crate::hybrid::vm::HybridRegistry::new(),
            trust,
            host,
            store,
        })
    }

    pub fn apply(
        &mut self,
        envelope: &[u8],
    ) -> Result<crate::hybrid::vm::LoadSummary, HotUpdateError> {
        let verified = self
            .trust
            .verify(envelope)
            .map_err(|error| HotUpdateError::Trust(format!("{error:?}")))?;
        self.registry
            .load_verified_update(&verified, self.host, Some(self.store.as_ref()))
            .map_err(|error| HotUpdateError::Install(error.to_string()))
    }

    pub fn installed_epoch(&self) -> Result<u64, HotUpdateError> {
        self.store
            .load()
            .map_err(|error| HotUpdateError::RollbackStore(error.to_string()))
    }

    pub fn registry(&self) -> &crate::hybrid::vm::HybridRegistry {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut crate::hybrid::vm::HybridRegistry {
        &mut self.registry
    }

    pub fn host(&self) -> HotUpdateHost {
        self.host
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hybrid::ExecutionMode;

    fn contract(mode: ExecutionMode, complete: bool, native: bool) -> ExecutionContract {
        ExecutionContract {
            requested: mode,
            wbc_methods: if complete { 4 } else { 1 },
            unresolved_methods: if complete { 0 } else { 2 },
            skipped_functions: 0,
            native_slab_present: native,
            hot_update_native_allowed: false,
            apple_pure_interpreter_required: true,
            wbc_complete: complete,
        }
    }

    fn host(target: ArchiveTarget, pure: bool) -> HotUpdateHost {
        HotUpdateHost { target, wbc_abi: 1, pure_interpreter_only: pure }
    }

    #[test]
    fn admits_complete_ios_wbc_and_rejects_rollback() {
        let c = contract(ExecutionMode::Wbc, true, false);
        let facts = HotUpdateFacts {
            target: ArchiveTarget::Ios,
            wbc_abi: 1,
            security_epoch: 7,
            contract: &c,
        };
        let admitted = admit_wbc_update(&facts, 6, &host(ArchiveTarget::Ios, true)).unwrap();
        assert_eq!(admitted.security_epoch, 7);
        assert!(admitted.pure_interpreter);

        assert!(matches!(
            admit_wbc_update(&facts, 8, &host(ArchiveTarget::Ios, true)),
            Err(HotUpdateError::Rollback { offered: 7, installed: 8 })
        ));
    }

    #[test]
    fn rejects_target_abi_native_and_non_wbc_payloads() {
        let complete = contract(ExecutionMode::Wbc, true, false);
        let base = HotUpdateFacts {
            target: ArchiveTarget::Android,
            wbc_abi: 1,
            security_epoch: 2,
            contract: &complete,
        };
        assert!(matches!(
            admit_wbc_update(&base, 1, &host(ArchiveTarget::Ios, true)),
            Err(HotUpdateError::WrongTarget { .. })
        ));
        assert!(matches!(
            admit_wbc_update(&base, 1, &HotUpdateHost { wbc_abi: 2, ..host(ArchiveTarget::Android, false) }),
            Err(HotUpdateError::WrongAbi { .. })
        ));
        assert!(matches!(
            admit_wbc_update(&HotUpdateFacts { security_epoch: 0, ..base.clone() }, 0, &host(ArchiveTarget::Android, false)),
            Err(HotUpdateError::InvalidEpoch)
        ));

        let native = contract(ExecutionMode::Wbc, true, true);
        let facts = HotUpdateFacts { contract: &native, ..base.clone() };
        assert!(matches!(
            admit_wbc_update(&facts, 1, &host(ArchiveTarget::Android, false)),
            Err(HotUpdateError::NativeCodeForbidden)
        ));

        let mut native_allowed = complete.clone();
        native_allowed.hot_update_native_allowed = true;
        let facts = HotUpdateFacts { contract: &native_allowed, ..base.clone() };
        assert!(matches!(
            admit_wbc_update(&facts, 1, &host(ArchiveTarget::Android, false)),
            Err(HotUpdateError::NativeCodeForbidden)
        ));

        let full_aot = contract(ExecutionMode::FullAot, true, false);
        let facts = HotUpdateFacts { contract: &full_aot, ..base.clone() };
        assert!(matches!(
            admit_wbc_update(&facts, 1, &host(ArchiveTarget::Android, false)),
            Err(HotUpdateError::NativeCodeForbidden)
        ));

        let incomplete = contract(ExecutionMode::Hybrid, false, false);
        let facts = HotUpdateFacts { contract: &incomplete, ..base.clone() };
        assert!(matches!(
            admit_wbc_update(&facts, 1, &host(ArchiveTarget::Android, false)),
            Err(HotUpdateError::IncompleteWbc(_))
        ));

        // Complete WBC delivered as a Hybrid contract is still not a WBC hot update.
        let hybrid_complete = contract(ExecutionMode::Hybrid, true, false);
        let facts = HotUpdateFacts { contract: &hybrid_complete, ..base };
        assert!(matches!(
            admit_wbc_update(&facts, 1, &host(ArchiveTarget::Android, false)),
            Err(HotUpdateError::IncompleteWbc(_))
        ));
    }

    #[test]
    fn ios_requires_pure_interpreter_policy_and_contract_bit() {
        let complete = contract(ExecutionMode::Wbc, true, false);
        let facts = HotUpdateFacts {
            target: ArchiveTarget::Ios,
            wbc_abi: 1,
            security_epoch: 3,
            contract: &complete,
        };
        assert!(matches!(
            admit_wbc_update(&facts, 2, &host(ArchiveTarget::Ios, false)),
            Err(HotUpdateError::ApplePureInterpreterRequired)
        ));

        let mut no_bit = complete.clone();
        no_bit.apple_pure_interpreter_required = false;
        let facts = HotUpdateFacts { contract: &no_bit, ..facts };
        assert!(matches!(
            admit_wbc_update(&facts, 2, &host(ArchiveTarget::Ios, true)),
            Err(HotUpdateError::ApplePureInterpreterRequired)
        ));
    }

    #[test]
    fn admit_and_commit_rejects_before_commit_and_reports_store_errors() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/wbc-rollback-reject-tests")
            .join(format!("pid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("epoch");
        let store = FileRollbackStore::new(&path);
        let complete = contract(ExecutionMode::Wbc, true, false);
        let facts = HotUpdateFacts {
            target: ArchiveTarget::Android,
            wbc_abi: 1,
            security_epoch: 5,
            contract: &complete,
        };
        let h = host(ArchiveTarget::Android, false);
        assert_eq!(admit_and_commit(&facts, &h, &store).unwrap().security_epoch, 5);

        let rollback = HotUpdateFacts { security_epoch: 4, ..facts.clone() };
        assert!(matches!(
            admit_and_commit(&rollback, &h, &store),
            Err(HotUpdateError::Rollback { offered: 4, installed: 5 })
        ));
        let wrong_target = HotUpdateFacts { target: ArchiveTarget::Ios, ..facts };
        assert!(matches!(
            admit_and_commit(&wrong_target, &h, &store),
            Err(HotUpdateError::WrongTarget { .. })
        ));
        assert_eq!(store.load().unwrap(), 5);

        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "not-an-epoch\n").unwrap();
        assert_eq!(store.load(), Err(RollbackStoreError::Corrupt));
        assert!(matches!(
            admit_and_commit(&rollback, &h, &store),
            Err(HotUpdateError::RollbackStore(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "publisher-archives")]
    #[test]
    fn signed_envelope_authenticates_exact_wbc_payload() {
        use ring::signature::{Ed25519KeyPair, KeyPair};
        use signed::*;

        let key = Ed25519KeyPair::from_seed_unchecked(&[31; 32]).unwrap();
        let public = key.public_key().as_ref().try_into().unwrap();
        let policy =
            UpdateSigningPolicy::new(public, "game-1", "stable", ArchiveTarget::Ios).unwrap();
        let payload = b"WANGWBC1-test-payload";
        let transcript = policy.transcript(9, 1, payload).unwrap();
        let signature = key.sign(&transcript);
        let mut envelope = transcript;
        envelope.extend_from_slice(signature.as_ref());

        let verified = verify_envelope(&envelope, &policy).unwrap();
        assert_eq!(verified.payload, payload);
        assert_eq!(verified.security_epoch, 9);
        assert_eq!(verified.wbc_abi, 1);
        assert_eq!(verified.target, ArchiveTarget::Ios);

        let mut tampered = envelope.clone();
        let mid = tampered.len() - 64 - 1;
        tampered[mid] ^= 1;
        assert_eq!(
            verify_envelope(&tampered, &policy).unwrap_err(),
            EnvelopeError::BadSignature
        );

        // 载荷加密：正确策略可解，跨受众/跨 epoch/篡改密文都失败。
        let enc_key = UpdateEncryptionKey::new([77; 32]);
        let sealed = seal_payload(&policy, &enc_key, 9, 1, payload).unwrap();
        assert_eq!(
            open_payload(&policy, &enc_key, 9, 1, &sealed).unwrap(),
            payload
        );
        assert_eq!(
            open_payload(&policy, &enc_key, 10, 1, &sealed).unwrap_err(),
            CipherError::Decrypt
        );
        let ios_policy =
            UpdateSigningPolicy::new(public, "game-1", "stable", ArchiveTarget::Android).unwrap();
        assert_eq!(
            open_payload(&ios_policy, &enc_key, 9, 1, &sealed).unwrap_err(),
            CipherError::Decrypt
        );
        let mut altered = sealed.clone();
        let last = altered.len() - 1;
        altered[last] ^= 0x80;
        assert_eq!(
            open_payload(&policy, &enc_key, 9, 1, &altered).unwrap_err(),
            CipherError::Decrypt
        );
        let mut wrong_magic = sealed.clone();
        wrong_magic[0] ^= 1;
        assert_eq!(
            open_payload(&policy, &enc_key, 9, 1, &wrong_magic).unwrap_err(),
            CipherError::BadMagic
        );
    }

    #[cfg(feature = "publisher-archives")]
    #[test]
    fn signed_update_loader_enforces_admission_and_rollback() {
        use crate::driver::{build_sources, Build};
        use crate::hybrid::vm::HybridRegistry;
        use ring::signature::{Ed25519KeyPair, KeyPair};
        use signed::*;

        let project = build_sources(
            "main.wang",
            &[(
                "main.wang".into(),
                "pub fn add(a: int, b: int) -> int { return a + b; }\nfn main() {}\n"
                    .into(),
            )],
        )
        .unwrap();
        let build = Build::from_checked(project, std::path::PathBuf::from("."), "demo", "0.0.0");
        let (_image, payload, _report) =
            crate::hybrid::build::build_lib2(&build, ArchiveTarget::Server).unwrap();

        let key = Ed25519KeyPair::from_seed_unchecked(&[41; 32]).unwrap();
        let public = key.public_key().as_ref().try_into().unwrap();
        let policy =
            UpdateSigningPolicy::new(public, "game-1", "stable", ArchiveTarget::Server).unwrap();
        let sign = |epoch: u64| {
            let transcript = policy.transcript(epoch, 1, &payload).unwrap();
            let signature = key.sign(&transcript);
            let mut envelope = transcript;
            envelope.extend_from_slice(signature.as_ref());
            envelope
        };

        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/wbc-signed-update-tests")
            .join(format!("pid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = FileRollbackStore::new(dir.join("epoch"));
        let host = HotUpdateHost {
            target: ArchiveTarget::Server,
            wbc_abi: 1,
            pure_interpreter_only: false,
        };

        let mut registry = HybridRegistry::new();
        let summary = registry
            .load_signed_update(&sign(5), &policy, host, Some(&store))
            .unwrap();
        assert!(summary.exports.iter().any(|name| name.ends_with(".add")));
        assert_eq!(store.load().unwrap(), 5);
        let name = registry
            .export_names()
            .into_iter()
            .find(|name| name.ends_with(".add"))
            .unwrap();
        assert_eq!(
            registry
                .call_export(
                    &name,
                    &[crate::hybrid::bytecode::Value::I64(20), crate::hybrid::bytecode::Value::I64(22)],
                )
                .unwrap(),
            crate::hybrid::bytecode::Value::I64(42)
        );

        // A valid signature with a lower epoch is rejected before install/commit.
        assert!(registry
            .load_signed_update(&sign(4), &policy, host, Some(&store))
            .is_err());
        assert_eq!(store.load().unwrap(), 5);

        // Tampered signature never reaches admission or the rollback store.
        let mut tampered = sign(6);
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(registry
            .load_signed_update(&tampered, &policy, host, Some(&store))
            .is_err());
        assert_eq!(store.load().unwrap(), 5);

        // A newer signed epoch is admitted and committed; replaying 5 is rollback.
        registry
            .load_signed_update(&sign(6), &policy, host, Some(&store))
            .unwrap();
        assert_eq!(store.load().unwrap(), 6);
        assert!(registry
            .load_signed_update(&sign(5), &policy, host, Some(&store))
            .is_err());
        assert_eq!(store.load().unwrap(), 6);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "publisher-archives")]
    #[test]
    fn trust_provider_rotates_keys_and_protected_session_commits_atomically() {
        use crate::driver::{build_sources, Build};
        use ring::signature::{Ed25519KeyPair, KeyPair};
        use signed::*;

        let project = build_sources(
            "main.wang",
            &[(
                "main.wang".into(),
                "pub fn version() -> int64 { return 1; }\nfn main() {}\n".into(),
            )],
        )
        .unwrap();
        let build = Build::from_checked(project, std::path::PathBuf::from("."), "protected", "0.0.0");
        let (_image, payload, _report) =
            crate::hybrid::build::build_lib2(&build, ArchiveTarget::Server).unwrap();
        let old_key = Ed25519KeyPair::from_seed_unchecked(&[51; 32]).unwrap();
        let new_key = Ed25519KeyPair::from_seed_unchecked(&[52; 32]).unwrap();
        let old_public: [u8; 32] = old_key.public_key().as_ref().try_into().unwrap();
        let new_public: [u8; 32] = new_key.public_key().as_ref().try_into().unwrap();
        let old_policy =
            UpdateSigningPolicy::new(old_public, "game-1", "stable", ArchiveTarget::Server).unwrap();
        let new_policy =
            UpdateSigningPolicy::new(new_public, "game-1", "stable", ArchiveTarget::Server).unwrap();
        let sign = |policy: &UpdateSigningPolicy<'_>, key: &Ed25519KeyPair, epoch: u64| {
            let transcript = policy.transcript(epoch, 1, &payload).unwrap();
            let signature = key.sign(&transcript);
            let mut envelope = transcript;
            envelope.extend_from_slice(signature.as_ref());
            envelope
        };

        let mut trust = TrustProvider::new();
        trust
            .add_key(TrustedKey::new(old_public, "game-1", "stable", ArchiveTarget::Server).unwrap())
            .unwrap();
        assert!(trust
            .add_key(TrustedKey::new(old_public, "game-1", "stable", ArchiveTarget::Server).unwrap())
            .is_err());
        // A key for another audience never authorizes this envelope.
        assert_eq!(
            trust
                .verify(&sign(&new_policy, &new_key, 1))
                .unwrap_err(),
            EnvelopeError::BadSignature
        );
        trust
            .add_key(TrustedKey::new(new_public, "game-1", "stable", ArchiveTarget::Server).unwrap())
            .unwrap();
        assert_eq!(
            trust.verify(&sign(&new_policy, &new_key, 1)).unwrap().security_epoch,
            1
        );
        assert!(trust.retire_key(old_public));
        assert_eq!(
            trust.verify(&sign(&old_policy, &old_key, 2)).unwrap_err(),
            EnvelopeError::BadSignature
        );

        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/wbc-protected-session-tests")
            .join(format!("pid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = FileRollbackStore::new(dir.join("epoch"));
        let host = HotUpdateHost {
            target: ArchiveTarget::Server,
            wbc_abi: 1,
            pure_interpreter_only: false,
        };
        let mut session = ProtectedUpdateSession::new(trust, host, Box::new(store)).unwrap();
        assert!(ProtectedUpdateSession::new(
            TrustProvider::new(),
            host,
            Box::new(FileRollbackStore::new(dir.join("empty-epoch"))),
        )
        .is_err());

        let summary = session
            .apply(&sign(&new_policy, &new_key, 5))
            .unwrap();
        assert!(summary.exports.iter().any(|name| name.ends_with(".version")));
        assert_eq!(session.installed_epoch().unwrap(), 5);
        let version = session
            .registry()
            .export_names()
            .into_iter()
            .find(|name| name.ends_with(".version"))
            .unwrap();
        assert_eq!(
            session
                .registry_mut()
                .call_export(&version, &[])
                .unwrap(),
            crate::hybrid::bytecode::Value::I64(1)
        );

        // Rollback, bad signature, and wrong audience never advance the epoch
        // or replace the live generation.
        let rollback = session
            .apply(&sign(&new_policy, &new_key, 4))
            .unwrap_err();
        assert!(rollback.to_string().contains("E_UPDATE_ROLLBACK"), "{rollback}");
        let mut tampered = sign(&new_policy, &new_key, 6);
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        let bad = session.apply(&tampered).unwrap_err();
        assert!(bad.to_string().contains("E_UPDATE_TRUST"), "{bad}");
        let wrong_audience = {
            let policy = UpdateSigningPolicy::new(
                new_public,
                "other-game",
                "stable",
                ArchiveTarget::Server,
            )
            .unwrap();
            sign(&policy, &new_key, 6)
        };
        let wrong = session.apply(&wrong_audience).unwrap_err();
        assert!(wrong.to_string().contains("E_UPDATE_TRUST"), "{wrong}");
        assert_eq!(session.installed_epoch().unwrap(), 5);

        // A newer signed epoch commits; replaying 5 is rejected.
        session
            .apply(&sign(&new_policy, &new_key, 6))
            .unwrap();
        assert_eq!(session.installed_epoch().unwrap(), 6);
        assert!(session
            .apply(&sign(&new_policy, &new_key, 5))
            .is_err());
        assert_eq!(session.installed_epoch().unwrap(), 6);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_rollback_store_is_atomic_and_monotonic() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/wbc-rollback-tests")
            .join(format!("pid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("installed-epoch");
        let store = FileRollbackStore::new(&path);
        assert_eq!(store.load().unwrap(), 0);

        let c = contract(ExecutionMode::Wbc, true, false);
        let facts = HotUpdateFacts {
            target: ArchiveTarget::Android,
            wbc_abi: 1,
            security_epoch: 3,
            contract: &c,
        };
        let h = host(ArchiveTarget::Android, false);
        let admitted = admit_and_commit(&facts, &h, &store).unwrap();
        assert_eq!(admitted.security_epoch, 3);
        assert_eq!(store.load().unwrap(), 3);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "3\n");

        // 回滚包不能降低持久化 epoch。
        let older = HotUpdateFacts { security_epoch: 2, ..facts.clone() };
        assert!(matches!(
            admit_and_commit(&older, &h, &store),
            Err(HotUpdateError::Rollback { offered: 2, installed: 3 })
        ));
        assert_eq!(store.commit(2), Err(RollbackStoreError::Rollback { offered: 2, installed: 3 }));
        assert_eq!(store.commit(0), Err(RollbackStoreError::InvalidEpoch));
        assert_eq!(store.load().unwrap(), 3);

        // 同 epoch 重装是幂等的；升级可提交。
        assert!(admit_and_commit(&facts, &h, &store).is_ok());
        let newer = HotUpdateFacts { security_epoch: 4, ..facts };
        assert!(admit_and_commit(&newer, &h, &store).is_ok());
        assert_eq!(store.load().unwrap(), 4);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
