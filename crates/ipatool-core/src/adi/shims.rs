//! Guest environment and in-memory virtual filesystem for Android `CoreADI`.
//!
//! `libCoreADI.so` and the ADI client layer in `libstoreservicescore.so` run
//! inside an x86-64 Unicorn instance with no host Android or POSIX descriptors
//! exposed. Every external import resolves to a one-byte `ret` stub in
//! [`SHIM_BASE`], intercepted by a code hook and serviced in Rust.
//!
//! File operations under `/adi` are backed by an in-memory [`Vfs`] using Linux
//! x86-64 (`Bionic`) flags and `struct stat` layout, and flushed atomically to
//! the caller's state directory on disk so `adi.pb` survives across runs on
//! macOS, Linux, and Windows alike.

use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::ClientError;
use crate::sap::unicorn::{Guest, reg};

pub const SHIM_BASE: u64 = 0x0000_2000_0000_0000;
pub const SHIM_CODE_SIZE: u64 = 0x0008_0000;
pub const SHIM_SIZE: u64 = 0x0010_0000;

const SLOT_SIZE: u64 = 16;
const RET: u8 = 0xC3;

pub const HEAP_BASE: u64 = 0x0000_4000_0000_0000;
pub const HEAP_SIZE: u64 = 64 << 20;

const PAGE_SIZE: u64 = 0x1000;
const MAX_TRANSFER: u64 = 64 << 20;

const CORE_ADI_HANDLE: u64 = 0xDEAD_BEEF_0000_0001;

pub const VFS_ROOT: &str = "/adi";

// Linux / Android Bionic x86-64 errno constants.
const ENOENT: i32 = 2;
const EBADF: i32 = 9;
const EEXIST: i32 = 17;
const EISDIR: i32 = 21;
const EINVAL: i32 = 22;

// Linux / Android Bionic x86-64 open(2) flags and stat(2) mode bits.
const O_ACCMODE: i32 = 0o3;
const O_RDONLY: i32 = 0o0;
const O_WRONLY: i32 = 0o1;
const O_RDWR: i32 = 0o2;
const O_CREAT: i32 = 0o100;
const O_EXCL: i32 = 0o200;
const O_TRUNC: i32 = 0o1000;
const O_APPEND: i32 = 0o2000;

const S_IFDIR: u32 = 0o04_0000;
const S_IFREG: u32 = 0o10_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shim {
    Malloc,
    Calloc,
    Realloc,
    Free,
    Memmove,
    Memset,
    Memcmp,
    Strlen,
    Strcmp,
    Strncmp,
    Strncpy,

    ReturnZero,
    Abort,
    ErrnoLocation,
    SystemPropertyGet,
    Arc4Random,
    Gettimeofday,
    Dlopen,
    Dlsym,
    PthreadOnce,

    Open,
    Close,
    Read,
    Write,
    Fstat,
    Lstat,
    Ftruncate,
    Mkdir,
    Chmod,
    Umask,
    Unlink,
    Rename,

    Unsupported(String),
}

#[derive(Debug, Clone, Copy)]
struct Allocation {
    size: u64,
    reserved: u64,
}

#[derive(Debug, Clone, Copy)]
struct FreeBlock {
    address: u64,
    size: u64,
}

#[derive(Debug, Clone)]
enum VfsNode {
    Dir {
        ino: u64,
        mode: u32,
        mtime: i64,
    },
    File {
        ino: u64,
        data: Vec<u8>,
        mode: u32,
        mtime: i64,
    },
}

#[derive(Debug, Clone)]
struct OpenFile {
    path: String,
    offset: usize,
    readable: bool,
    writable: bool,
    append: bool,
}

pub struct Vfs {
    nodes: HashMap<String, VfsNode>,
    fds: HashMap<i32, OpenFile>,
    next_fd: i32,
    next_ino: u64,
    umask: u32,
}

impl Vfs {
    pub fn load_from_disk(dir: &Path) -> Result<Self, ClientError> {
        let now = unix_seconds();
        let mut vfs = Self {
            nodes: HashMap::new(),
            fds: HashMap::new(),
            next_fd: 3,
            next_ino: 1,
            umask: 0o022,
        };

        vfs.insert_dir("/", 0o755, now);
        vfs.insert_dir(VFS_ROOT, 0o700, now);

        let disk_vfs = dir.join("vfs");
        if disk_vfs.exists() {
            vfs.load_tree(&disk_vfs, VFS_ROOT, now)?;
        }

        Ok(vfs)
    }

    fn load_tree(
        &mut self,
        host_dir: &Path,
        guest_prefix: &str,
        now: i64,
    ) -> Result<(), ClientError> {
        let entries = std::fs::read_dir(host_dir)
            .map_err(|e| ClientError::Adi(format!("read ADI state {}: {e}", host_dir.display())))?;

        for entry in entries {
            let entry =
                entry.map_err(|e| ClientError::Adi(format!("read ADI state entry: {e}")))?;
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.ends_with(".partial") {
                continue;
            }
            let host_path = entry.path();
            let guest_path = format!("{guest_prefix}/{name_str}");
            let meta = entry
                .metadata()
                .map_err(|e| ClientError::Adi(format!("stat {}: {e}", host_path.display())))?;

            if meta.is_dir() {
                self.insert_dir(&guest_path, 0o700, now);
                self.load_tree(&host_path, &guest_path, now)?;
            } else if meta.is_file() {
                let data = std::fs::read(&host_path)
                    .map_err(|e| ClientError::Adi(format!("read {}: {e}", host_path.display())))?;
                self.insert_file(&guest_path, data, 0o600, now);
            }
        }

        Ok(())
    }

    /// Synchronizes `/adi` contents atomically to `dir/vfs` on disk.
    pub fn flush_to_disk(&self, dir: &Path) -> Result<(), ClientError> {
        let disk_vfs = dir.join("vfs");
        std::fs::create_dir_all(&disk_vfs)
            .map_err(|e| ClientError::Adi(format!("create ADI state directory: {e}")))?;

        let mut expected_files = std::collections::HashSet::new();
        let mut paths: Vec<&String> = self.nodes.keys().collect();
        paths.sort();

        for &guest_path in &paths {
            let Some(rel) = guest_path.strip_prefix("/adi/") else {
                continue;
            };
            if rel.is_empty()
                || rel
                    .split('/')
                    .any(|seg| seg.is_empty() || seg == "." || seg == "..")
            {
                continue;
            }
            let host_path = disk_vfs.join(rel);

            match &self.nodes[guest_path] {
                VfsNode::Dir { .. } => {
                    std::fs::create_dir_all(&host_path).map_err(|e| {
                        ClientError::Adi(format!("create {}: {e}", host_path.display()))
                    })?;
                }
                VfsNode::File { data, .. } => {
                    if let Some(parent) = host_path.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| {
                            ClientError::Adi(format!("create {}: {e}", parent.display()))
                        })?;
                    }
                    let mut temp_os = host_path.as_os_str().to_os_string();
                    temp_os.push(format!(".{}.partial", std::process::id()));
                    let temp = std::path::PathBuf::from(temp_os);

                    let write_res = (|| -> std::io::Result<()> {
                        use std::io::Write as _;
                        let mut opts = std::fs::OpenOptions::new();
                        opts.create(true).write(true).truncate(true);
                        #[cfg(unix)]
                        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
                        let mut f = opts.open(&temp)?;
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
                        }
                        f.write_all(data)?;
                        Ok(())
                    })();
                    if let Err(e) = write_res {
                        let _ = std::fs::remove_file(&temp);
                        return Err(ClientError::Adi(format!("write {}: {e}", temp.display())));
                    }
                    if let Err(e) = std::fs::rename(&temp, &host_path) {
                        let _ = std::fs::remove_file(&temp);
                        return Err(ClientError::Adi(format!(
                            "install {}: {e}",
                            host_path.display()
                        )));
                    }
                    expected_files.insert(host_path);
                }
            }
        }

        // Remove any stale regular files that were erased inside the VFS.
        prune_stale_files(&disk_vfs, &expected_files);

        Ok(())
    }

    fn alloc_ino(&mut self) -> u64 {
        let ino = self.next_ino;
        self.next_ino += 1;
        ino
    }

    fn insert_dir(&mut self, path: &str, mode: u32, mtime: i64) {
        let ino = self.alloc_ino();
        self.nodes.insert(
            normalize_path(path),
            VfsNode::Dir {
                ino,
                mode: S_IFDIR | (mode & 0o7777),
                mtime,
            },
        );
    }

    fn insert_file(&mut self, path: &str, data: Vec<u8>, mode: u32, mtime: i64) {
        let ino = self.alloc_ino();
        self.nodes.insert(
            normalize_path(path),
            VfsNode::File {
                ino,
                data,
                mode: S_IFREG | (mode & 0o7777),
                mtime,
            },
        );
    }
}

fn prune_stale_files(dir: &Path, expected: &std::collections::HashSet<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            prune_stale_files(&path, expected);
        } else if !expected.contains(&path) {
            if path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(".partial"))
            {
                continue;
            }
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn normalize_path(raw: &str) -> String {
    let mut parts = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", parts.join("/"))
    }
}

pub struct Shims {
    entries: HashMap<u64, Shim>,
    symbols: HashMap<String, u64>,
    code_cursor: u64,
    data_cursor: u64,

    allocations: HashMap<u64, Allocation>,
    free_blocks: Vec<FreeBlock>,
    heap_cursor: u64,

    errno_addr: u64,
    once_done_trampoline: u64,
    core_adi_exports: HashMap<String, u64>,
    pub vfs: Vfs,
}

impl Shims {
    pub fn new(
        guest: &Guest<'_>,
        core_adi_exports: HashMap<String, u64>,
        vfs: Vfs,
    ) -> Result<Self, ClientError> {
        guest.mem_map(SHIM_BASE, SHIM_SIZE)?;

        // `xor eax, eax; ret` — returned through by pthread_once initializers so
        // `pthread_once` yields 0 in `rax`.
        let once_done_trampoline = SHIM_BASE + SHIM_CODE_SIZE;
        guest.mem_write(once_done_trampoline, &[0x31, 0xC0, RET])?;

        let mut shims = Self {
            entries: HashMap::new(),
            symbols: HashMap::new(),
            code_cursor: SHIM_BASE,
            data_cursor: SHIM_BASE + SHIM_CODE_SIZE + 16,
            allocations: HashMap::new(),
            free_blocks: Vec::new(),
            heap_cursor: 0,
            errno_addr: 0,
            once_done_trampoline,
            core_adi_exports,
            vfs,
        };

        shims.errno_addr = shims.add_data("__guest_errno", &[0u8; 8], guest)?;
        shims.register_all(guest)?;

        Ok(shims)
    }

    fn register_all(&mut self, guest: &Guest<'_>) -> Result<(), ClientError> {
        let services: &[(&[&str], Shim)] = &[
            (&["malloc", "_Znwm"], Shim::Malloc),
            (&["calloc"], Shim::Calloc),
            (&["realloc"], Shim::Realloc),
            (&["free", "_ZdlPv"], Shim::Free),
            (&["memcpy", "memmove"], Shim::Memmove),
            (&["memset"], Shim::Memset),
            (&["memcmp"], Shim::Memcmp),
            (&["strlen"], Shim::Strlen),
            (&["strcmp"], Shim::Strcmp),
            (&["strncmp"], Shim::Strncmp),
            (&["strncpy"], Shim::Strncpy),
            (
                &[
                    "__cxa_atexit",
                    "__cxa_finalize",
                    "dlclose",
                    "pthread_rwlock_init",
                    "pthread_rwlock_destroy",
                    "pthread_rwlock_rdlock",
                    "pthread_rwlock_wrlock",
                    "pthread_rwlock_unlock",
                    "pthread_mutex_init",
                    "pthread_mutex_destroy",
                    "pthread_mutex_lock",
                    "pthread_mutex_unlock",
                ],
                Shim::ReturnZero,
            ),
            (&["abort", "__stack_chk_fail"], Shim::Abort),
            (&["__errno", "__errno_location"], Shim::ErrnoLocation),
            (&["__system_property_get"], Shim::SystemPropertyGet),
            (&["arc4random"], Shim::Arc4Random),
            (&["gettimeofday"], Shim::Gettimeofday),
            (&["dlopen"], Shim::Dlopen),
            (&["dlsym"], Shim::Dlsym),
            (&["pthread_once"], Shim::PthreadOnce),
            (&["open", "open64"], Shim::Open),
            (&["close"], Shim::Close),
            (&["read"], Shim::Read),
            (&["write"], Shim::Write),
            (&["fstat", "fstat64"], Shim::Fstat),
            (&["lstat", "lstat64", "stat", "stat64"], Shim::Lstat),
            (&["ftruncate", "ftruncate64"], Shim::Ftruncate),
            (&["mkdir"], Shim::Mkdir),
            (&["chmod"], Shim::Chmod),
            (&["umask"], Shim::Umask),
            (&["unlink", "remove"], Shim::Unlink),
            (&["rename"], Shim::Rename),
        ];

        for (names, shim) in services {
            for name in *names {
                self.add_function(name, shim.clone(), guest)?;
            }
        }

        Ok(())
    }

    pub fn resolve(&mut self, name: &str, guest: &Guest<'_>) -> Result<u64, ClientError> {
        if let Some(&addr) = self.symbols.get(name) {
            return Ok(addr);
        }
        self.add_function(name, Shim::Unsupported(name.to_string()), guest)
    }

    fn add_function(
        &mut self,
        name: &str,
        shim: Shim,
        guest: &Guest<'_>,
    ) -> Result<u64, ClientError> {
        if let Some(&addr) = self.symbols.get(name) {
            return Ok(addr);
        }

        if self.code_cursor + SLOT_SIZE > SHIM_BASE + SHIM_CODE_SIZE {
            return Err(ClientError::Adi("guest stub area is full".into()));
        }

        let addr = self.code_cursor;
        self.code_cursor += SLOT_SIZE;

        guest.mem_write(addr, &[RET])?;
        self.entries.insert(addr, shim);
        self.symbols.insert(name.to_string(), addr);

        Ok(addr)
    }

    fn add_data(&mut self, name: &str, data: &[u8], guest: &Guest<'_>) -> Result<u64, ClientError> {
        if let Some(&addr) = self.symbols.get(name) {
            return Ok(addr);
        }

        self.data_cursor = self.data_cursor.next_multiple_of(8);
        if self.data_cursor + data.len() as u64 > SHIM_BASE + SHIM_SIZE {
            return Err(ClientError::Adi("guest data area is full".into()));
        }

        let addr = self.data_cursor;
        self.data_cursor += (data.len() as u64).max(8);

        guest.mem_write(addr, data)?;
        self.symbols.insert(name.to_string(), addr);

        Ok(addr)
    }

    fn set_errno(&self, guest: &Guest<'_>, err: i32) -> Result<(), ClientError> {
        guest.mem_write(self.errno_addr, &err.to_le_bytes())
    }
}

pub fn dispatch(shims: &mut Shims, guest: Guest<'_>, address: u64) -> Result<(), ClientError> {
    let Some(shim) = shims.entries.get(&address).cloned() else {
        return Err(ClientError::Adi(format!(
            "guest entered unknown stub {address:#x}"
        )));
    };

    match shim {
        Shim::Malloc => malloc(shims, &guest),
        Shim::Calloc => calloc(shims, &guest),
        Shim::Realloc => realloc(shims, &guest),
        Shim::Free => free(shims, &guest),
        Shim::Memmove => memmove(&guest),
        Shim::Memset => memset(&guest),
        Shim::Memcmp => memcmp(&guest),
        Shim::Strlen => strlen(&guest),
        Shim::Strcmp => strcmp(&guest),
        Shim::Strncmp => strncmp(&guest),
        Shim::Strncpy => strncpy(&guest),

        Shim::ReturnZero => set_result(&guest, 0),
        Shim::Abort => Err(ClientError::Adi("guest called abort".into())),
        Shim::ErrnoLocation => set_result(&guest, shims.errno_addr),
        Shim::SystemPropertyGet => system_property_get(&guest),
        Shim::Arc4Random => arc4random(&guest),
        Shim::Gettimeofday => gettimeofday(&guest),
        Shim::Dlopen => dlopen(&guest),
        Shim::Dlsym => dlsym(shims, &guest),
        Shim::PthreadOnce => pthread_once(shims, &guest),

        Shim::Open => vfs_open(shims, &guest),
        Shim::Close => vfs_close(shims, &guest),
        Shim::Read => vfs_read(shims, &guest),
        Shim::Write => vfs_write(shims, &guest),
        Shim::Fstat => vfs_fstat(shims, &guest),
        Shim::Lstat => vfs_lstat(shims, &guest),
        Shim::Ftruncate => vfs_ftruncate(shims, &guest),
        Shim::Mkdir => vfs_mkdir(shims, &guest),
        Shim::Chmod => vfs_chmod(shims, &guest),
        Shim::Umask => vfs_umask(shims, &guest),
        Shim::Unlink => vfs_unlink(shims, &guest),
        Shim::Rename => vfs_rename(shims, &guest),

        Shim::Unsupported(name) => Err(ClientError::Adi(format!(
            "guest called unsupported import {name}"
        ))),
    }
}

pub fn argument(guest: &Guest<'_>, index: usize) -> Result<u64, ClientError> {
    const REGISTERS: [i32; 6] = [reg::RDI, reg::RSI, reg::RDX, reg::RCX, reg::R8, reg::R9];

    if let Some(&register) = REGISTERS.get(index) {
        return guest.reg_read(register);
    }

    let stack = guest.reg_read(reg::RSP)?;
    let slot = stack + 8 + (index - REGISTERS.len()) as u64 * 8;
    read_u64(guest, slot)
}

pub fn set_result(guest: &Guest<'_>, value: u64) -> Result<(), ClientError> {
    guest.reg_write(reg::RAX, value)
}

pub fn read_u32(guest: &Guest<'_>, address: u64) -> Result<u32, ClientError> {
    let data = guest.mem_read(address, 4)?;
    Ok(u32::from_le_bytes(data.try_into().unwrap()))
}

pub fn write_u32(guest: &Guest<'_>, address: u64, value: u32) -> Result<(), ClientError> {
    guest.mem_write(address, &value.to_le_bytes())
}

pub fn read_u64(guest: &Guest<'_>, address: u64) -> Result<u64, ClientError> {
    let data = guest.mem_read(address, 8)?;
    Ok(u64::from_le_bytes(data.try_into().unwrap()))
}

pub fn write_u64(guest: &Guest<'_>, address: u64, value: u64) -> Result<(), ClientError> {
    guest.mem_write(address, &value.to_le_bytes())
}

pub fn read_c_string(guest: &Guest<'_>, address: u64) -> Result<String, ClientError> {
    const MAX: usize = 4096;

    let mut out = Vec::new();
    let mut cursor = address;

    while out.len() < MAX {
        let chunk = (PAGE_SIZE - cursor % PAGE_SIZE).min((MAX - out.len()) as u64);
        let data = guest.mem_read(cursor, chunk as usize)?;
        if let Some(end) = data.iter().position(|&b| b == 0) {
            out.extend_from_slice(&data[..end]);
            return Ok(String::from_utf8_lossy(&out).into_owned());
        }
        out.extend_from_slice(&data);
        cursor += chunk;
    }

    Err(ClientError::Adi(format!(
        "guest string at {address:#x} exceeds {MAX} bytes"
    )))
}

fn checked_size(size: u64) -> Result<usize, ClientError> {
    if size > MAX_TRANSFER {
        return Err(ClientError::Adi(format!(
            "guest transfer of {size} bytes exceeds limit"
        )));
    }
    Ok(size as usize)
}

fn reserved_for(size: u64) -> u64 {
    size.max(1).next_multiple_of(16)
}

fn allocate(shims: &mut Shims, size: u64) -> Result<u64, ClientError> {
    if size > MAX_TRANSFER {
        return Err(ClientError::Adi(format!(
            "allocation size {size} exceeds limit"
        )));
    }

    let reserved = reserved_for(size);

    if let Some(index) = shims
        .free_blocks
        .iter()
        .position(|block| block.size >= reserved)
    {
        let block = shims.free_blocks[index];
        if block.size == reserved {
            shims.free_blocks.remove(index);
        } else {
            shims.free_blocks[index].address += reserved;
            shims.free_blocks[index].size -= reserved;
        }
        shims
            .allocations
            .insert(block.address, Allocation { size, reserved });
        return Ok(block.address);
    }

    if shims.heap_cursor > HEAP_SIZE || reserved > HEAP_SIZE - shims.heap_cursor {
        return Err(ClientError::Adi("guest heap exhausted".into()));
    }

    let address = HEAP_BASE + shims.heap_cursor;
    shims.heap_cursor += reserved;
    shims
        .allocations
        .insert(address, Allocation { size, reserved });

    Ok(address)
}

fn release(shims: &mut Shims, guest: &Guest<'_>, address: u64) -> Result<(), ClientError> {
    let allocation = shims
        .allocations
        .remove(&address)
        .ok_or_else(|| ClientError::Adi(format!("free unknown pointer {address:#x}")))?;

    guest.mem_write(address, &vec![0u8; checked_size(allocation.reserved)?])?;

    shims.free_blocks.push(FreeBlock {
        address,
        size: allocation.reserved,
    });
    coalesce(shims);
    Ok(())
}

fn coalesce(shims: &mut Shims) {
    shims.free_blocks.sort_by_key(|b| b.address);
    let mut merged: Vec<FreeBlock> = Vec::with_capacity(shims.free_blocks.len());
    for block in shims.free_blocks.drain(..) {
        match merged.last_mut() {
            Some(last) if last.address + last.size == block.address => last.size += block.size,
            _ => merged.push(block),
        }
    }
    while let Some(last) = merged.last() {
        if last.address + last.size != HEAP_BASE + shims.heap_cursor {
            break;
        }
        shims.heap_cursor -= last.size;
        merged.pop();
    }
    shims.free_blocks = merged;
}

fn malloc(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let size = argument(guest, 0)?;
    let addr = allocate(shims, size)?;
    set_result(guest, addr)
}

fn calloc(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let count = argument(guest, 0)?;
    let size = argument(guest, 1)?;
    let total = count
        .checked_mul(size)
        .ok_or_else(|| ClientError::Adi("calloc size overflow".into()))?;
    let addr = allocate(shims, total)?;
    if total != 0 {
        guest.mem_write(addr, &vec![0u8; checked_size(total)?])?;
    }
    set_result(guest, addr)
}

fn realloc(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let old_addr = argument(guest, 0)?;
    let new_size = argument(guest, 1)?;
    if old_addr == 0 {
        let addr = allocate(shims, new_size)?;
        return set_result(guest, addr);
    }
    let old = *shims
        .allocations
        .get(&old_addr)
        .ok_or_else(|| ClientError::Adi(format!("realloc unknown pointer {old_addr:#x}")))?;

    if new_size <= old.reserved {
        shims.allocations.insert(
            old_addr,
            Allocation {
                size: new_size,
                reserved: old.reserved,
            },
        );
        return set_result(guest, old_addr);
    }

    let new_addr = allocate(shims, new_size)?;
    let data = guest.mem_read(old_addr, checked_size(old.size)?)?;
    guest.mem_write(new_addr, &data)?;
    release(shims, guest, old_addr)?;
    set_result(guest, new_addr)
}

fn free(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let addr = argument(guest, 0)?;
    if addr != 0 {
        release(shims, guest, addr)?;
    }
    set_result(guest, 0)
}

fn memmove(guest: &Guest<'_>) -> Result<(), ClientError> {
    let dst = argument(guest, 0)?;
    let src = argument(guest, 1)?;
    let len = checked_size(argument(guest, 2)?)?;
    let data = guest.mem_read(src, len)?;
    guest.mem_write(dst, &data)?;
    set_result(guest, dst)
}

fn memset(guest: &Guest<'_>) -> Result<(), ClientError> {
    let dst = argument(guest, 0)?;
    let val = argument(guest, 1)? as u8;
    let len = checked_size(argument(guest, 2)?)?;
    guest.mem_write(dst, &vec![val; len])?;
    set_result(guest, dst)
}

fn memcmp(guest: &Guest<'_>) -> Result<(), ClientError> {
    let a = argument(guest, 0)?;
    let b = argument(guest, 1)?;
    let len = checked_size(argument(guest, 2)?)?;
    let left = guest.mem_read(a, len)?;
    let right = guest.mem_read(b, len)?;
    let diff = left
        .iter()
        .zip(right.iter())
        .find_map(|(&x, &y)| (x != y).then_some(i32::from(x) - i32::from(y)))
        .unwrap_or(0);
    set_result(guest, diff as i64 as u64)
}

fn strlen(guest: &Guest<'_>) -> Result<(), ClientError> {
    let s = read_c_string(guest, argument(guest, 0)?)?;
    set_result(guest, s.len() as u64)
}

fn strcmp(guest: &Guest<'_>) -> Result<(), ClientError> {
    let left = read_c_string(guest, argument(guest, 0)?)?;
    let right = read_c_string(guest, argument(guest, 1)?)?;
    let diff = left
        .bytes()
        .chain(std::iter::once(0))
        .zip(right.bytes().chain(std::iter::once(0)))
        .find_map(|(x, y)| (x != y).then_some(i32::from(x) - i32::from(y)))
        .unwrap_or(0);
    set_result(guest, diff as i64 as u64)
}

fn strncmp(guest: &Guest<'_>) -> Result<(), ClientError> {
    let a = argument(guest, 0)?;
    let b = argument(guest, 1)?;
    let limit = checked_size(argument(guest, 2)?)?;
    if limit == 0 {
        return set_result(guest, 0);
    }
    let left = read_bounded_c_bytes(guest, a, limit)?;
    let right = read_bounded_c_bytes(guest, b, limit)?;
    for idx in 0..limit {
        let x = left.get(idx).copied().unwrap_or(0);
        let y = right.get(idx).copied().unwrap_or(0);
        if x != y || x == 0 {
            let diff = i32::from(x) - i32::from(y);
            return set_result(guest, diff as i64 as u64);
        }
    }
    set_result(guest, 0)
}

fn strncpy(guest: &Guest<'_>) -> Result<(), ClientError> {
    let dst = argument(guest, 0)?;
    let src = argument(guest, 1)?;
    let n = checked_size(argument(guest, 2)?)?;
    if n != 0 {
        let mut out = vec![0u8; n];
        let src_bytes = read_bounded_c_bytes(guest, src, n)?;
        out[..src_bytes.len()].copy_from_slice(&src_bytes);
        guest.mem_write(dst, &out)?;
    }
    set_result(guest, dst)
}

fn read_bounded_c_bytes(
    guest: &Guest<'_>,
    address: u64,
    max: usize,
) -> Result<Vec<u8>, ClientError> {
    let mut out = Vec::with_capacity(max.min(256));
    let mut cursor = address;
    while out.len() < max {
        let chunk = (PAGE_SIZE - cursor % PAGE_SIZE).min((max - out.len()) as u64);
        let data = guest.mem_read(cursor, chunk as usize)?;
        if let Some(end) = data.iter().position(|&b| b == 0) {
            out.extend_from_slice(&data[..end]);
            break;
        }
        out.extend_from_slice(&data);
        cursor += chunk;
    }
    Ok(out)
}

fn system_property_get(guest: &Guest<'_>) -> Result<(), ClientError> {
    let _name = read_c_string(guest, argument(guest, 0)?)?;
    let value_ptr = argument(guest, 1)?;
    if value_ptr != 0 {
        guest.mem_write(value_ptr, b"0\0")?;
    }
    set_result(guest, 1)
}

fn arc4random(guest: &Guest<'_>) -> Result<(), ClientError> {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes)
        .map_err(|e| ClientError::Adi(format!("read system randomness: {e}")))?;
    set_result(guest, u64::from(u32::from_le_bytes(bytes)))
}

fn gettimeofday(guest: &Guest<'_>) -> Result<(), ClientError> {
    let tv_ptr = argument(guest, 0)?;
    let tz_ptr = argument(guest, 1)?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| ClientError::Adi(format!("system clock before UNIX epoch: {e}")))?;

    if tv_ptr != 0 {
        let mut tv = [0u8; 16];
        tv[0..8].copy_from_slice(&(now.as_secs() as i64).to_le_bytes());
        tv[8..16].copy_from_slice(&(i64::from(now.subsec_micros())).to_le_bytes());
        guest.mem_write(tv_ptr, &tv)?;
    }
    if tz_ptr != 0 {
        guest.mem_write(tz_ptr, &[0u8; 8])?;
    }
    set_result(guest, 0)
}

fn dlopen(guest: &Guest<'_>) -> Result<(), ClientError> {
    let path_ptr = argument(guest, 0)?;
    if path_ptr == 0 {
        return set_result(guest, 0);
    }
    let path = read_c_string(guest, path_ptr)?;
    let handle = if path == "libCoreADI.so" || path.ends_with("/libCoreADI.so") {
        CORE_ADI_HANDLE
    } else {
        0
    };
    set_result(guest, handle)
}

fn dlsym(shims: &Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let handle = argument(guest, 0)?;
    let sym_ptr = argument(guest, 1)?;
    if handle != CORE_ADI_HANDLE || sym_ptr == 0 {
        return set_result(guest, 0);
    }
    let name = read_c_string(guest, sym_ptr)?;
    let addr = shims.core_adi_exports.get(&name).copied().unwrap_or(0);
    set_result(guest, addr)
}

fn pthread_once(shims: &Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let control = argument(guest, 0)?;
    let initializer = argument(guest, 1)?;

    // Android Bionic defines `PTHREAD_ONCE_INIT` as 0 (`int`).
    if read_u32(guest, control)? != 0 {
        return set_result(guest, 0);
    }
    write_u32(guest, control, 2)?;

    if initializer != 0 {
        let caller_ret = read_u64(guest, guest.reg_read(reg::RSP)?)?;
        let rsp = guest.reg_read(reg::RSP)?;
        // Stack layout after our `ret` pops `initializer`:
        //   [rsp + 0] -> once_done_trampoline (sets eax = 0, then `ret`s to caller_ret)
        //   [rsp + 8] -> alignment padding
        //   [rsp + 16] -> caller_ret
        let new_rsp = rsp - 16;
        write_u64(guest, new_rsp, initializer)?;
        write_u64(guest, new_rsp + 8, shims.once_done_trampoline)?;
        write_u64(guest, new_rsp + 16, caller_ret)?;
        guest.reg_write(reg::RSP, new_rsp)?;
    }

    set_result(guest, 0)
}

fn vfs_open(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let raw_path = read_c_string(guest, argument(guest, 0)?)?;
    let flags = argument(guest, 1)? as i32;
    let mode = (argument(guest, 2)? as u32) & 0o7777;

    let path = normalize_path(&raw_path);
    let acc = flags & O_ACCMODE;
    let readable = acc == O_RDONLY || acc == O_RDWR;
    let writable = acc == O_WRONLY || acc == O_RDWR;
    let create = flags & O_CREAT != 0;
    let excl = flags & O_EXCL != 0;
    let trunc = flags & O_TRUNC != 0;
    let append = flags & O_APPEND != 0;

    let now = unix_seconds();

    if let Some(node) = shims.vfs.nodes.get_mut(&path) {
        if create && excl {
            shims.set_errno(guest, EEXIST)?;
            return set_result(guest, u64::MAX);
        }
        match node {
            VfsNode::Dir { .. } if writable => {
                shims.set_errno(guest, EISDIR)?;
                return set_result(guest, u64::MAX);
            }
            VfsNode::File { data, mtime, .. } if writable && trunc => {
                data.clear();
                *mtime = now;
            }
            _ => {}
        }
    } else if create {
        let effective_mode = mode & !shims.vfs.umask & 0o777;
        shims
            .vfs
            .insert_file(&path, Vec::new(), effective_mode, now);
    } else {
        shims.set_errno(guest, ENOENT)?;
        return set_result(guest, u64::MAX);
    }

    let fd = shims.vfs.next_fd;
    shims.vfs.next_fd += 1;
    shims.vfs.fds.insert(
        fd,
        OpenFile {
            path,
            offset: 0,
            readable,
            writable,
            append,
        },
    );

    set_result(guest, fd as u64)
}

fn vfs_close(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let fd = argument(guest, 0)? as i32;
    if shims.vfs.fds.remove(&fd).is_none() {
        shims.set_errno(guest, EBADF)?;
        return set_result(guest, u64::MAX);
    }
    set_result(guest, 0)
}

fn vfs_read(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let fd = argument(guest, 0)? as i32;
    let buf = argument(guest, 1)?;
    let count = checked_size(argument(guest, 2)?)?;

    let Some(open) = shims.vfs.fds.get_mut(&fd) else {
        shims.set_errno(guest, EBADF)?;
        return set_result(guest, u64::MAX);
    };
    if !open.readable {
        shims.set_errno(guest, EBADF)?;
        return set_result(guest, u64::MAX);
    }
    let path = open.path.clone();
    let offset = open.offset;

    let Some(VfsNode::File { data, .. }) = shims.vfs.nodes.get(&path) else {
        shims.set_errno(guest, EINVAL)?;
        return set_result(guest, u64::MAX);
    };

    let available = data.len().saturating_sub(offset);
    let n = count.min(available);
    if n != 0 {
        guest.mem_write(buf, &data[offset..offset + n])?;
        if let Some(open) = shims.vfs.fds.get_mut(&fd) {
            open.offset += n;
        }
    }

    set_result(guest, n as u64)
}

fn vfs_write(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let fd = argument(guest, 0)? as i32;
    let buf = argument(guest, 1)?;
    let count = checked_size(argument(guest, 2)?)?;

    let Some(open) = shims.vfs.fds.get(&fd).cloned() else {
        shims.set_errno(guest, EBADF)?;
        return set_result(guest, u64::MAX);
    };
    if !open.writable {
        shims.set_errno(guest, EBADF)?;
        return set_result(guest, u64::MAX);
    }

    let incoming = guest.mem_read(buf, count)?;
    let now = unix_seconds();

    let Some(VfsNode::File { data, mtime, .. }) = shims.vfs.nodes.get_mut(&open.path) else {
        shims.set_errno(guest, EINVAL)?;
        return set_result(guest, u64::MAX);
    };

    let write_offset = if open.append { data.len() } else { open.offset };
    let end = write_offset
        .checked_add(count)
        .ok_or_else(|| ClientError::Adi("VFS write offset overflow".into()))?;
    if end > MAX_TRANSFER as usize {
        return Err(ClientError::Adi("VFS file size exceeds limit".into()));
    }
    if end > data.len() {
        data.resize(end, 0);
    }
    data[write_offset..end].copy_from_slice(&incoming);
    *mtime = now;

    if let Some(open_mut) = shims.vfs.fds.get_mut(&fd) {
        open_mut.offset = end;
    }

    set_result(guest, count as u64)
}

fn vfs_ftruncate(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let fd = argument(guest, 0)? as i32;
    let length = argument(guest, 1)? as i64;
    if length < 0 || length as u64 > MAX_TRANSFER {
        shims.set_errno(guest, EINVAL)?;
        return set_result(guest, u64::MAX);
    }

    let Some(open) = shims.vfs.fds.get(&fd).cloned() else {
        shims.set_errno(guest, EBADF)?;
        return set_result(guest, u64::MAX);
    };
    if !open.writable {
        shims.set_errno(guest, EINVAL)?;
        return set_result(guest, u64::MAX);
    }

    let Some(VfsNode::File { data, mtime, .. }) = shims.vfs.nodes.get_mut(&open.path) else {
        shims.set_errno(guest, EINVAL)?;
        return set_result(guest, u64::MAX);
    };

    data.resize(length as usize, 0);
    *mtime = unix_seconds();
    set_result(guest, 0)
}

fn vfs_fstat(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let fd = argument(guest, 0)? as i32;
    let stat_ptr = argument(guest, 1)?;

    let Some(open) = shims.vfs.fds.get(&fd) else {
        shims.set_errno(guest, EBADF)?;
        return set_result(guest, u64::MAX);
    };
    let Some(node) = shims.vfs.nodes.get(&open.path) else {
        shims.set_errno(guest, ENOENT)?;
        return set_result(guest, u64::MAX);
    };

    write_linux_stat(guest, stat_ptr, node)?;
    set_result(guest, 0)
}

fn vfs_lstat(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let raw_path = read_c_string(guest, argument(guest, 0)?)?;
    let stat_ptr = argument(guest, 1)?;
    let path = normalize_path(&raw_path);

    let Some(node) = shims.vfs.nodes.get(&path) else {
        shims.set_errno(guest, ENOENT)?;
        return set_result(guest, u64::MAX);
    };

    write_linux_stat(guest, stat_ptr, node)?;
    set_result(guest, 0)
}

/// Writes the 144-byte Linux / Android Bionic x86-64 `struct stat`.
fn write_linux_stat(guest: &Guest<'_>, stat_ptr: u64, node: &VfsNode) -> Result<(), ClientError> {
    let (ino, nlink, mode, size, mtime) = match node {
        VfsNode::Dir { ino, mode, mtime } => (*ino, 2u64, *mode, 4096i64, *mtime),
        VfsNode::File {
            ino,
            data,
            mode,
            mtime,
        } => (*ino, 1u64, *mode, data.len() as i64, *mtime),
    };

    let blocks = (size + 511) / 512;
    let mut buf = [0u8; 144];
    buf[0..8].copy_from_slice(&1u64.to_le_bytes()); // st_dev
    buf[8..16].copy_from_slice(&ino.to_le_bytes()); // st_ino
    buf[16..24].copy_from_slice(&nlink.to_le_bytes()); // st_nlink
    buf[24..28].copy_from_slice(&mode.to_le_bytes()); // st_mode
    // st_uid (28..32), st_gid (32..36), __pad0 (36..40), st_rdev (40..48) = 0
    buf[48..56].copy_from_slice(&size.to_le_bytes()); // st_size
    buf[56..64].copy_from_slice(&4096i64.to_le_bytes()); // st_blksize
    buf[64..72].copy_from_slice(&blocks.to_le_bytes()); // st_blocks
    buf[72..80].copy_from_slice(&mtime.to_le_bytes()); // st_atime
    buf[88..96].copy_from_slice(&mtime.to_le_bytes()); // st_mtime
    buf[104..112].copy_from_slice(&mtime.to_le_bytes()); // st_ctime

    guest.mem_write(stat_ptr, &buf)
}

fn vfs_mkdir(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let raw_path = read_c_string(guest, argument(guest, 0)?)?;
    let mode = argument(guest, 1)? as u32;
    let path = normalize_path(&raw_path);

    if shims.vfs.nodes.contains_key(&path) {
        shims.set_errno(guest, EEXIST)?;
        return set_result(guest, u64::MAX);
    }

    let effective = mode & !shims.vfs.umask & 0o777;
    shims.vfs.insert_dir(&path, effective, unix_seconds());
    set_result(guest, 0)
}

fn vfs_chmod(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let raw_path = read_c_string(guest, argument(guest, 0)?)?;
    let new_mode = (argument(guest, 1)? as u32) & 0o7777;
    let path = normalize_path(&raw_path);

    let Some(node) = shims.vfs.nodes.get_mut(&path) else {
        shims.set_errno(guest, ENOENT)?;
        return set_result(guest, u64::MAX);
    };

    match node {
        VfsNode::Dir { mode, .. } | VfsNode::File { mode, .. } => {
            *mode = (*mode & !0o7777) | new_mode;
        }
    }
    set_result(guest, 0)
}

fn vfs_umask(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let mask = (argument(guest, 0)? as u32) & 0o777;
    let previous = shims.vfs.umask;
    shims.vfs.umask = mask;
    set_result(guest, u64::from(previous))
}

fn vfs_unlink(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let raw_path = read_c_string(guest, argument(guest, 0)?)?;
    let path = normalize_path(&raw_path);
    if shims.vfs.nodes.remove(&path).is_none() {
        shims.set_errno(guest, ENOENT)?;
        return set_result(guest, u64::MAX);
    }
    set_result(guest, 0)
}

fn vfs_rename(shims: &mut Shims, guest: &Guest<'_>) -> Result<(), ClientError> {
    let old_path = normalize_path(&read_c_string(guest, argument(guest, 0)?)?);
    let new_path = normalize_path(&read_c_string(guest, argument(guest, 1)?)?);
    let Some(node) = shims.vfs.nodes.remove(&old_path) else {
        shims.set_errno(guest, ENOENT)?;
        return set_result(guest, u64::MAX);
    };
    shims.vfs.nodes.insert(new_path, node);
    set_result(guest, 0)
}

fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_paths_cleanly() {
        assert_eq!(normalize_path("/adi//adi.pb"), "/adi/adi.pb");
        assert_eq!(normalize_path("/adi/./sub/../adi.pb/"), "/adi/adi.pb");
        assert_eq!(normalize_path("/"), "/");
    }

    #[test]
    fn flush_to_disk_writes_private_files_and_preserves_other_process_partials() {
        let dir = std::env::temp_dir().join(format!("ipatool-adi-vfs-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let mut vfs = Vfs::load_from_disk(&dir).unwrap();
        vfs.insert_file("/adi/adi.pb", b"provisioned-state".to_vec(), 0o600, 100);

        // Simulate an in-flight `.{other_pid}.partial` created concurrently by another process.
        let disk_vfs = dir.join("vfs");
        std::fs::create_dir_all(&disk_vfs).unwrap();
        let other_partial = disk_vfs.join("adi.pb.999999.partial");
        std::fs::write(&other_partial, b"in-flight").unwrap();
        let stale_file = disk_vfs.join("obsolete.bin");
        std::fs::write(&stale_file, b"stale").unwrap();

        vfs.flush_to_disk(&dir).unwrap();

        assert_eq!(
            std::fs::read(disk_vfs.join("adi.pb")).unwrap(),
            b"provisioned-state"
        );
        assert!(
            other_partial.exists(),
            "in-flight .partial from another PID must not be deleted by prune_stale_files"
        );
        assert!(!stale_file.exists(), "regular stale files must be pruned");

        let reloaded = Vfs::load_from_disk(&dir).unwrap();
        assert!(reloaded.nodes.contains_key("/adi/adi.pb"));
        assert!(!reloaded.nodes.contains_key("/adi/adi.pb.999999.partial"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
