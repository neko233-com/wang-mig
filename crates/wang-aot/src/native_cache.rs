//! Versioned bounded cache for Wang's own compiled root objects, never the image.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};

use cranelift_module::Module;
use object::Object;
use sha2::{Digest, Sha256};
use wang_core::driver::CheckedNativeSource;

use super::{AotCompiler, MetadataEvidence};

pub(super) mod fragments;
// Identity-only until scalar module partition and linker custody are proven.
#[allow(dead_code)]
pub(super) mod module_plan;

// One exact scalar owner object only; no stock cache consumer is enabled.
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[allow(dead_code)]
pub(super) mod module_emit;
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[allow(dead_code)]
pub(super) mod module_bank;

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[allow(dead_code)]
pub(super) mod module_root;

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
mod windows;
#[cfg(all(test, target_arch = "x86_64"))]
mod tests;

const TAG: &[u8] = b"WangNativeObjectV2\0";
const BUCKETS: usize = 2;
const WAYS: usize = 2;
const STAGES_PER_BUCKET: usize = 2;
const MAX_OBJECT: usize = 16 * 1024 * 1024;
const MAX_EVIDENCE: usize = 256 * 1024;
const MAX_PROTECTED: usize = MAX_OBJECT + MAX_EVIDENCE + 4096;

/// Unforgeable via the public API: constructed only from the OS-known profile
/// and the running compiler image, not from the project or arbitrary paths.
pub struct NativeObjectCache {
    store: Box<dyn Store>,
}

impl NativeObjectCache {
    /// Call before running project lifecycle hooks. Unavailable means compile
    /// normally. This never reads a path configured by the repository.
    pub fn open_current() -> Option<Self> {
        #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
        {
            let store = windows::open_current()?;
            Some(Self { store: Box::new(store) })
        }
        #[cfg(not(all(windows, target_arch = "x86_64", target_env = "msvc")))]
        None
    }
}

pub(super) type Product = (Vec<u8>, MetadataEvidence);
pub(super) type Key = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct EntryKey {
    // Stable checked root / entry identity for placement only.
    scope: Key,
    // Complete checked authority; the authenticated exact hit condition.
    exact: Key,
}

pub(super) trait Store {
    fn image(&self) -> &Key;
    fn load(&self, key: &EntryKey) -> Option<Product>;
    fn save(&self, key: &EntryKey, object: &[u8], metadata: &MetadataEvidence);
    fn load_leaves(&self, key: &EntryKey) -> fragments::Rows { let _ = key; Default::default() }
    fn save_leaves(&self, key: &EntryKey, rows: &fragments::Rows) { let _ = (key, rows); }
    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    fn load_partition(&self, _: &EntryKey) -> Option<module_bank::PartitionRow> { None }
    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    fn save_partition(&self, _: &EntryKey, _: &module_bank::PartitionRow) {}
}

pub(super) fn store(cache: &NativeObjectCache) -> &dyn Store {
    cache.store.as_ref()
}

/// The initial support check is only a preflight. Bind both lookup and
/// publication to the compiler's actual lane, without rereading overrides.
/// Identity is local to this invocation; equivalent fresh checks still key alike.
pub(super) fn admitted(
    source: &CheckedNativeSource, build: &wang_core::driver::Build,
    compiler: &AotCompiler<'_>, plugins: bool,
) -> bool {
    compiler.self_link_win64 && !plugins && compiler.module.isa().flags().enable_verifier()
        && std::ptr::eq(source.build(), build)
        && std::ptr::eq(compiler.program, build.program.as_ref())
}

// The checked filesystem origin already canonicalized these names; never
// reopen a source or interpret any project text as a cache path.
fn root_scope(root: &Path, entry: &Path) -> Key {
    let mut input = Sha256::new();
    input.update(b"wang-native-root-placement/2");
    for path in [root, entry] {
        let bytes = path.as_os_str().as_encoded_bytes();
        input.update((bytes.len() as u64).to_le_bytes());
        input.update(bytes);
    }
    input.finalize().into()
}

pub(super) fn key(
    store: &dyn Store, origin: &CheckedNativeSource, compiler: &AotCompiler<'_>,
) -> EntryKey {
    key_with_input(store, origin, compiler, TAG, origin.fingerprint())
}

pub(super) fn leaf_key(
    store: &dyn Store, origin: &CheckedNativeSource, compiler: &AotCompiler<'_>,
) -> EntryKey {
    key_with_input(store, origin, compiler, b"wang-native-scalar-fixed-rbp-bank-key/1", origin.fragment_context())
}

fn key_with_input(
    store: &dyn Store, origin: &CheckedNativeSource, compiler: &AotCompiler<'_>,
    domain: &[u8], input_digest: &Key,
) -> EntryKey {
    let mut input = Sha256::new();
    let mut field = |bytes: &[u8]| {
        input.update((bytes.len() as u64).to_le_bytes());
        input.update(bytes);
    };
    field(domain);
    field(b"native-bin-self-link-without-plugins");
    field(store.image());
    field(input_digest);
    if let Some(plan) = &compiler.root_plan {
        plan.bind_compat_cache(&mut field);
    }
    let isa = compiler.module.isa();
    field(isa.triple().to_string().as_bytes());
    field(format!("{:?}", compiler.call_conv).as_bytes());
    field(&[compiler.module.target_config().pointer_bits()]);
    // The compiled-in backend flags include PIC, optimization, verifier and
    // host CPU features, even though the target triple alone is unchanged.
    let mut settings: Vec<_> = isa.flags().iter().chain(isa.isa_flags()).collect();
    settings.sort_unstable_by(|a, b| a.name.cmp(b.name));
    field(&(settings.len() as u64).to_le_bytes());
    for flag in settings { field(flag.to_string().as_bytes()); }
    let mut prune: Vec<_> = compiler.pruned_names.iter().collect();
    prune.sort_unstable();
    field(&(prune.len() as u64).to_le_bytes());
    for name in prune { field(name.as_bytes()); }
    if compiler.prune_implicit_json_defaults {
        // Equal merged prune sets can have different default-initializer admission.
        field(b"explicit-json-default-pruning-v1");
    }
    // Exact keys, in their own domain. The origin already binds source,
    // owners, aliases, import edges, policy and every consumed lock snapshot.
    if !compiler.pruned_packages.is_empty() {
        field(b"checked-root-package-pruning-v1");
        field(&(compiler.pruned_packages.len() as u64).to_le_bytes());
        for key in &compiler.pruned_packages { field(key.as_bytes()); }
    }
    let build = origin.build();
    let entry = &build.program.modules[build.program.entry].source.path;
    EntryKey { scope: root_scope(&build.root, entry), exact: input.finalize().into() }
}

pub(super) fn get_or_codegen(
    entry: Option<(&dyn Store, &EntryKey)>,
    codegen: impl FnOnce() -> Result<Product, String>,
) -> Result<(Product, bool), String> {
    if let Some(hit) = entry.and_then(|(store, key)| store.load(key)) {
        return Ok((hit, true));
    }
    codegen().map(|product| (product, false))
}

fn encode(key: &EntryKey, object: &[u8], evidence: &MetadataEvidence) -> Option<Vec<u8>> {
    if object.len() > MAX_OBJECT { return None; }
    let evidence = serde_json::to_vec(evidence).ok()?;
    if evidence.len() > MAX_EVIDENCE { return None; }
    let mut data = Vec::with_capacity(TAG.len() + 64 + 4 + evidence.len() + object.len() + 32);
    data.extend_from_slice(TAG);
    data.extend_from_slice(&key.scope);
    data.extend_from_slice(&key.exact);
    data.extend_from_slice(&(evidence.len() as u32).to_le_bytes());
    data.extend_from_slice(&evidence);
    data.extend_from_slice(object);
    let checksum = Sha256::digest(&data);
    data.extend_from_slice(&checksum);
    Some(data)
}

struct Record<'a> {
    scope: &'a Key,
    exact: &'a Key,
    evidence: &'a [u8],
    object: &'a [u8],
}

fn record(data: &[u8]) -> Option<Record<'_>> {
    let (data, checksum) = data.split_at_checked(data.len().checked_sub(32)?)?;
    let tagged = data.strip_prefix(TAG)?;
    let (scope, payload) = tagged.split_at_checked(32)?;
    let (exact, payload) = payload.split_at_checked(32)?;
    let (size, payload) = payload.split_at_checked(4)?;
    let size = u32::from_le_bytes(size.try_into().ok()?) as usize;
    let (evidence, object) = payload.split_at_checked(size)?;
    if size > MAX_EVIDENCE || object.len() > MAX_OBJECT
        || Sha256::digest(data).as_slice() != checksum
    {
        return None;
    }
    Some(Record { scope: scope.try_into().ok()?, exact: exact.try_into().ok()?, evidence, object })
}

fn is_wang_object(bytes: &[u8]) -> bool {
    object::File::parse(bytes).is_ok_and(|parsed| {
        parsed.format() == object::BinaryFormat::Coff
            && parsed.kind() == object::ObjectKind::Relocatable
            && parsed.architecture() == object::Architecture::X86_64
    })
}

fn decode(key: &EntryKey, data: &[u8]) -> Option<Product> {
    let record = record(data)?;
    if record.scope != &key.scope || record.exact != &key.exact || !is_wang_object(record.object) {
        return None;
    }
    let metadata = serde_json::from_slice(record.evidence).ok()?;
    Some((record.object.to_vec(), metadata))
}

trait Protector {
    fn protect(&self, plaintext: &[u8]) -> Option<Vec<u8>>;
    fn unprotect(&self, ciphertext: &[u8]) -> Option<Vec<u8>>;
}

struct FilesystemStore<P> {
    directory: PathBuf,
    image: Key,
    protector: P,
}

fn bucket(scope: &Key) -> usize { usize::from(scope[0]) % BUCKETS }

fn entry_path(directory: &Path, bucket: usize, way: usize) -> PathBuf {
    directory.join(format!("object-{bucket}-{way}"))
}

fn lease_path(directory: &Path, bucket: usize) -> PathBuf {
    directory.join(format!("writer-{bucket}"))
}

fn stage_path(directory: &Path, bucket: usize, stage: usize) -> PathBuf {
    directory.join(format!("stage-{bucket}-{stage}"))
}

fn open_options(allow_replace: bool) -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_DELETE: u32 = 4;
        // Readers see either held complete handle while an atomic replace
        // proceeds. Cooperating writers never mutate a published handle.
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | if allow_replace { FILE_SHARE_DELETE } else { 0 });
    }
    #[cfg(not(windows))]
    let _ = allow_replace;
    options
}

enum EntryBytes {
    Missing,
    Unavailable,
    Complete(Vec<u8>),
}

// An object we could not read is not evidence of a vacant cache way. Only an
// observed absence, or a complete bounded read from an admitted plain handle,
// lets placement consider reusing the name.
fn read_entry_bytes(path: &Path) -> EntryBytes {
    read_bounded_entry_bytes(path, MAX_PROTECTED)
}

fn read_bounded_entry_bytes(path: &Path, cap: usize) -> EntryBytes {
    let observed = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return EntryBytes::Missing,
        Err(_) => return EntryBytes::Unavailable,
    };
    let plain_bounded = |meta: &fs::Metadata| {
        meta.is_file() && !is_reparse(meta) && meta.len() <= cap as u64
    };
    if !plain_bounded(&observed) { return EntryBytes::Unavailable; }
    let Ok(mut file) = open_options(true).read(true).open(path) else {
        // Even NotFound after observed existence is not a vacant-slot proof.
        return EntryBytes::Unavailable;
    };
    let Ok(held) = file.metadata() else { return EntryBytes::Unavailable };
    if !plain_bounded(&held) || held.len() != observed.len() { return EntryBytes::Unavailable; }

    let len = held.len() as usize;
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(len).is_err() { return EntryBytes::Unavailable; }
    bytes.resize(len, 0);
    let mut extra = [0];
    if file.read_exact(&mut bytes).is_err() || !matches!(file.read(&mut extra), Ok(0)) {
        return EntryBytes::Unavailable;
    }
    EntryBytes::Complete(bytes)
}

#[derive(Debug, PartialEq, Eq)]
enum Placement {
    Recyclable,
    Authenticated(Key),
    Unavailable,
}

fn choose_way(scope: &Key, mut probe: impl FnMut(usize) -> Placement) -> Option<usize> {
    let preferred = usize::from(scope[1]) % WAYS;
    let mut available = None;
    let mut victim = None;
    let mut unavailable = false;
    for step in 0..WAYS {
        let way = (preferred + step) % WAYS;
        match probe(way) {
            Placement::Authenticated(found) if &found == scope => return Some(way),
            Placement::Recyclable => { if available.is_none() { available = Some(way); } }
            Placement::Authenticated(_) => { if victim.is_none() { victim = Some(way); } }
            Placement::Unavailable => unavailable = true,
        }
    }
    // An unreadable way could already belong to this root. Don't evict an
    // authenticated peer on that incomplete view of bucket occupancy.
    available.or(if unavailable { None } else { victim })
}

impl<P: Protector> FilesystemStore<P> {
    fn unprotect(&self, ciphertext: &[u8]) -> Option<Vec<u8>> {
        let data = self.protector.unprotect(ciphertext)?;
        (data.len() <= MAX_PROTECTED).then_some(data)
    }

    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        match read_entry_bytes(path) {
            EntryBytes::Complete(bytes) => self.unprotect(&bytes),
            EntryBytes::Missing | EntryBytes::Unavailable => None,
        }
    }

    fn placement(&self, path: &Path) -> Placement {
        match read_entry_bytes(path) {
            EntryBytes::Missing => Placement::Recyclable,
            EntryBytes::Unavailable => Placement::Unavailable,
            EntryBytes::Complete(bytes) => self.unprotect(&bytes)
                .and_then(|data| record(&data).map(|r| Placement::Authenticated(*r.scope)))
                .unwrap_or(Placement::Recyclable),
        }
    }

    /// Only cooperating writers in the private AppData cache share this
    /// lease. Selecting a path after a held read is not custody against a
    /// hostile same-user process changing names between the read and rename.
    fn target(&self, key: &EntryKey) -> Option<PathBuf> {
        let bucket = bucket(&key.scope);
        choose_way(&key.scope, |way| self.placement(&entry_path(&self.directory, bucket, way)))
            .map(|way| entry_path(&self.directory, bucket, way))
    }
}

impl<P: Protector> Store for FilesystemStore<P> {
    fn image(&self) -> &Key { &self.image }

    fn load(&self, key: &EntryKey) -> Option<Product> {
        let bucket = bucket(&key.scope);
        (0..WAYS).find_map(|way| self.read(&entry_path(&self.directory, bucket, way))
            .and_then(|data| decode(key, &data)))
    }

    fn save(&self, key: &EntryKey, object: &[u8], evidence: &MetadataEvidence) {
        if object.len() > MAX_OBJECT || !is_wang_object(object) { return; }
        let Some(data) = encode(key, object, evidence) else { return };
        let Some(blob) = self.protector.protect(&data) else { return };
        drop(data);
        if blob.len() > MAX_PROTECTED { return; }
        let bucket = bucket(&key.scope);
        // Fixed, empty side file, not an index or authorization input.
        // The OS releases the lease on exit. Do not wait on other processes.
        let Ok(lease) = open_options(false).read(true).write(true).create(true).truncate(false)
            .open(lease_path(&self.directory, bucket)) else { return };
        let Ok(meta) = lease.metadata() else { return };
        if !meta.is_file() || meta.len() != 0 || is_reparse(&meta) || lease.try_lock().is_err() {
            return;
        }
        if let Some(target) = self.target(key) {
            let _ = publish(&self.directory, bucket, &target, &blob);
        }
        // Keep the lease through selection and final rename.
        drop(lease);
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    fn load_partition(&self, key: &EntryKey) -> Option<module_bank::PartitionRow> {
        let bucket = bucket(&key.scope);
        (0..WAYS).find_map(|way| self.read_partition(&partition_path(&self.directory, bucket, way))
            .1.and_then(|(found, row)| (&found == key).then_some(row)))
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    fn save_partition(&self, key: &EntryKey, row: &module_bank::PartitionRow) {
        let Some(data) = module_bank::encode(key, row) else { return; };
        let Some(blob) = self.protector.protect(&data) else { return; };
        if blob.len() > module_bank::MAX_BLOB { return; }
        let bucket = bucket(&key.scope);
        let Ok(lease) = open_options(false).read(true).write(true).create(true).truncate(false)
            .open(lease_path(&self.directory, bucket)) else { return; };
        let Ok(meta) = lease.metadata() else { return; };
        if !meta.is_file() || meta.len() != 0 || is_reparse(&meta) || lease.try_lock().is_err() {
            return;
        }
        if let Some(way) = choose_way(&key.scope, |way| self.read_partition(&partition_path(&self.directory, bucket, way)).0) {
            let target = partition_path(&self.directory, bucket, way);
            let _ = publish(&self.directory, bucket, &target, &blob);
        }
    }

    fn load_leaves(&self, key: &EntryKey) -> fragments::Rows {
        let bucket = bucket(&key.scope);
        (0..WAYS).find_map(|way| {
            let (_, opened) = self.read_leaf_bank(&leaf_path(&self.directory, bucket, way));
            opened.and_then(|(found, rows)| (&found == key).then_some(rows))
        }).unwrap_or_default()
    }

    fn save_leaves(&self, key: &EntryKey, rows: &fragments::Rows) {
        let Some(data) = fragments::encode_bank(key, rows) else { return; };
        let Some(blob) = self.protector.protect(&data) else { return; };
        if blob.len() > fragments::MAX_BLOB { return; }
        let bucket = bucket(&key.scope);
        // Same process lease and finite owned staging slots as the complete
        // object. Neither primary nor leaf writer waits on cache custody.
        let Ok(lease) = open_options(false).read(true).write(true).create(true).truncate(false)
            .open(lease_path(&self.directory, bucket)) else { return; };
        let Ok(meta) = lease.metadata() else { return; };
        if !meta.is_file() || meta.len() != 0 || is_reparse(&meta) || lease.try_lock().is_err() {
            return;
        }
        if let Some(way) = choose_way(&key.scope, |way| self.read_leaf_bank(&leaf_path(&self.directory, bucket, way)).0) {
            let target = leaf_path(&self.directory, bucket, way);
            let _ = publish(&self.directory, bucket, &target, &blob);
        }
    }
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
fn partition_path(directory: &Path, bucket: usize, way: usize) -> PathBuf {
    directory.join(format!("scalar-partition-v1-{bucket}-{way}"))
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
impl<P: Protector> FilesystemStore<P> {
    fn read_partition(&self, path: &Path) -> (Placement, Option<(EntryKey, module_bank::PartitionRow)>) {
        match read_bounded_entry_bytes(path, module_bank::MAX_BLOB) {
            EntryBytes::Missing => (Placement::Recyclable, None),
            EntryBytes::Unavailable => (Placement::Unavailable, None),
            EntryBytes::Complete(bytes) => {
                let opened = self.protector.unprotect(&bytes).and_then(|bytes| module_bank::decode(&bytes));
                let placement = opened.as_ref().map_or(Placement::Recyclable,
                    |(key, _)| Placement::Authenticated(key.scope));
                (placement, opened)
            }
        }
    }
}

fn leaf_path(directory: &Path, bucket: usize, way: usize) -> PathBuf {
    directory.join(format!("scalar-bank-{bucket}-{way}"))
}

impl<P: Protector> FilesystemStore<P> {
    fn read_leaf_bank(&self, path: &Path) -> (Placement, Option<(EntryKey, fragments::Rows)>) {
        match read_bounded_entry_bytes(path, fragments::MAX_BLOB) {
            EntryBytes::Missing => (Placement::Recyclable, None),
            EntryBytes::Unavailable => (Placement::Unavailable, None),
            EntryBytes::Complete(bytes) => {
                let opened = self.protector.unprotect(&bytes).and_then(|bytes| fragments::decode_bank(&bytes));
                let placement = opened.as_ref().map_or(Placement::Recyclable,
                    |(key, _)| Placement::Authenticated(key.scope));
                (placement, opened)
            }
        }
    }
}

fn is_reparse(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

fn verify_stage(file: &mut File, expected: &[u8]) -> io::Result<()> {
    let meta = file.metadata()?;
    if !meta.is_file() || is_reparse(&meta) || meta.len() != expected.len() as u64 {
        return Err(io::Error::other("cache stage length or identity mismatch"));
    }
    file.rewind()?;
    let mut block = [0u8; 64 * 1024];
    for chunk in expected.chunks(block.len()) {
        let actual = &mut block[..chunk.len()];
        file.read_exact(actual)?;
        if &*actual != chunk {
            return Err(io::Error::other("cache stage bytes mismatch"));
        }
    }
    let mut sentinel = [0];
    if file.read(&mut sentinel)? != 0 {
        return Err(io::Error::other("cache stage has trailing bytes"));
    }
    Ok(())
}

fn publish(directory: &Path, bucket: usize, target: &Path, bytes: &[u8]) -> io::Result<()> {
    // Bounded stage names; never read, clean or truncate a prior process's
    // stage. A full stage set only disables cache writes for this bucket.
    for index in 0..STAGES_PER_BUCKET {
        let stage = stage_path(directory, bucket, index);
        let mut file = match open_options(false).read(true).write(true).create_new(true).open(&stage) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        };
        let result = file.write_all(bytes).and_then(|_| file.sync_all())
            .and_then(|_| verify_stage(&mut file, bytes));
        drop(file);
        let result = result.and_then(|_| fs::rename(&stage, target));
        if result.is_err() { let _ = fs::remove_file(&stage); }
        return result;
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "all cache bucket stages are occupied"))
}
