//! Thin binding to the Unicorn CPU emulator.
//!
//! Only the entry points the SAP runtime needs are bound, loaded from a
//! digest-pinned prebuilt library at runtime rather than linked at build time.
//! See [`artifact`] for why.

#[cfg(not(any(feature = "unicorn-dlopen", feature = "unicorn-tci")))]
compile_error!("ipatool-core requires either feature `unicorn-dlopen` (default) or `unicorn-tci`");

#[cfg(feature = "unicorn-dlopen")]
pub mod artifact;
#[cfg(feature = "unicorn-dlopen")]
pub mod library;
#[cfg(feature = "unicorn-dlopen")]
pub mod patch;
#[cfg(all(target_os = "windows", feature = "unicorn-dlopen"))]
pub mod windows;

use std::ffi::{CStr, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::time::Duration;

#[cfg(all(feature = "unicorn-dlopen", not(feature = "unicorn-tci")))]
use libloading::Library;

use crate::client::AppleClient;
use crate::error::ClientError;

const ARCH_X86: c_int = 4;
const MODE_64: c_int = 8;
/// `UC_PROT_READ | UC_PROT_WRITE | UC_PROT_EXEC`.
const PROT_ALL: u32 = 7;
/// `UC_HOOK_CODE`.
const HOOK_CODE: c_int = 1 << 2;

/// x86-64 register identifiers, as numbered by Unicorn.
pub mod reg {
    pub const RAX: i32 = 35;
    pub const RCX: i32 = 38;
    pub const RDI: i32 = 39;
    pub const RDX: i32 = 40;
    pub const RIP: i32 = 41;
    pub const RSI: i32 = 43;
    pub const RSP: i32 = 44;
    pub const R8: i32 = 106;
    pub const R9: i32 = 107;
}

type Handle = *mut c_void;
type HookHandle = usize;

/// Entry points bound from the loaded library.
///
/// Held at a stable address so hook callbacks can reach it through a raw
/// pointer carried in Unicorn's `user_data`.
struct Api {
    version: unsafe extern "C" fn(*mut u32, *mut u32) -> u32,
    open: unsafe extern "C" fn(c_int, c_int, *mut Handle) -> c_int,
    close: unsafe extern "C" fn(Handle) -> c_int,
    strerror: unsafe extern "C" fn(c_int) -> *const c_char,
    mem_map: unsafe extern "C" fn(Handle, u64, usize, u32) -> c_int,
    mem_unmap: unsafe extern "C" fn(Handle, u64, usize) -> c_int,
    mem_read: unsafe extern "C" fn(Handle, u64, *mut c_void, usize) -> c_int,
    mem_write: unsafe extern "C" fn(Handle, u64, *const c_void, usize) -> c_int,
    reg_read: unsafe extern "C" fn(Handle, c_int, *mut c_void) -> c_int,
    reg_write: unsafe extern "C" fn(Handle, c_int, *const c_void) -> c_int,
    emu_start: unsafe extern "C" fn(Handle, u64, u64, u64, usize) -> c_int,
    emu_stop: unsafe extern "C" fn(Handle) -> c_int,
    hook_add: unsafe extern "C" fn(
        Handle,
        *mut HookHandle,
        c_int,
        *mut c_void,
        *mut c_void,
        u64,
        u64,
        ...
    ) -> c_int,
    hook_del: unsafe extern "C" fn(Handle, HookHandle) -> c_int,
}

#[cfg(feature = "unicorn-tci")]
mod ffi {
    use std::ffi::{c_char, c_int, c_void};

    use super::{Handle, HookHandle};

    pub const TCI_DEFAULT_TB_BUFFER_BYTES: u32 = 32 * 1024 * 1024;
    const UC_CTL_TCG_BUFFER_SIZE: u32 = 13;
    const UC_CTL_IO_WRITE: u32 = 1;
    const UC_CTL_IO_READ: u32 = 2;

    pub const fn ctl_read_tcg_buffer_size() -> u32 {
        UC_CTL_TCG_BUFFER_SIZE | (1 << 26) | (UC_CTL_IO_READ << 30)
    }

    pub const fn ctl_write_tcg_buffer_size() -> u32 {
        UC_CTL_TCG_BUFFER_SIZE | (1 << 26) | (UC_CTL_IO_WRITE << 30)
    }

    unsafe extern "C" {
        pub fn uc_version(major: *mut u32, minor: *mut u32) -> u32;
        pub fn uc_open(arch: c_int, mode: c_int, uc: *mut Handle) -> c_int;
        pub fn uc_close(uc: Handle) -> c_int;
        pub fn uc_strerror(code: c_int) -> *const c_char;
        pub fn uc_ctl(uc: Handle, control: u32, ...) -> c_int;
        pub fn uc_mem_map(uc: Handle, address: u64, size: usize, perms: u32) -> c_int;
        pub fn uc_mem_unmap(uc: Handle, address: u64, size: usize) -> c_int;
        pub fn uc_mem_read(uc: Handle, address: u64, bytes: *mut c_void, size: usize) -> c_int;
        pub fn uc_mem_write(uc: Handle, address: u64, bytes: *const c_void, size: usize) -> c_int;
        pub fn uc_reg_read(uc: Handle, regid: c_int, value: *mut c_void) -> c_int;
        pub fn uc_reg_write(uc: Handle, regid: c_int, value: *const c_void) -> c_int;
        pub fn uc_emu_start(
            uc: Handle,
            begin: u64,
            until: u64,
            timeout: u64,
            count: usize,
        ) -> c_int;
        pub fn uc_emu_stop(uc: Handle) -> c_int;
        pub fn uc_hook_add(
            uc: Handle,
            hh: *mut HookHandle,
            hook_type: c_int,
            callback: *mut c_void,
            user_data: *mut c_void,
            begin: u64,
            end: u64,
            ...
        ) -> c_int;
        pub fn uc_hook_del(uc: Handle, hh: HookHandle) -> c_int;
    }
}

/// Access to emulator state, usable both from outside and from within a hook.
///
/// Hook callbacks re-enter the emulator to read and write guest registers and
/// memory. Handing them a `Guest` rather than the owning [`Engine`] keeps that
/// re-entry from aliasing the engine itself.
#[derive(Clone, Copy)]
pub struct Guest<'a> {
    api: &'a Api,
    handle: Handle,
}

impl Guest<'_> {
    pub fn mem_map(&self, address: u64, size: u64) -> Result<(), ClientError> {
        // SAFETY: `handle` is a live engine created by `uc_open`.
        self.check(unsafe { (self.api.mem_map)(self.handle, address, size as usize, PROT_ALL) })
    }

    pub fn mem_unmap(&self, address: u64, size: u64) -> Result<(), ClientError> {
        // SAFETY: as above.
        self.check(unsafe { (self.api.mem_unmap)(self.handle, address, size as usize) })
    }

    pub fn mem_write(&self, address: u64, data: &[u8]) -> Result<(), ClientError> {
        if data.is_empty() {
            return Ok(());
        }

        // SAFETY: `data` is valid for `data.len()` bytes; Unicorn only reads it.
        self.check(unsafe {
            (self.api.mem_write)(self.handle, address, data.as_ptr().cast(), data.len())
        })
    }

    pub fn mem_read(&self, address: u64, size: usize) -> Result<Vec<u8>, ClientError> {
        let mut data = vec![0u8; size];
        self.mem_read_into(address, &mut data)?;

        Ok(data)
    }

    pub fn mem_read_into(&self, address: u64, data: &mut [u8]) -> Result<(), ClientError> {
        if data.is_empty() {
            return Ok(());
        }

        // SAFETY: `data` is valid for `data.len()` bytes and uniquely borrowed.
        self.check(unsafe {
            (self.api.mem_read)(self.handle, address, data.as_mut_ptr().cast(), data.len())
        })
    }

    pub fn reg_read(&self, register: i32) -> Result<u64, ClientError> {
        let mut value = 0u64;

        // SAFETY: a 64-bit register is written into a 64-bit slot.
        self.check(unsafe { (self.api.reg_read)(self.handle, register, (&raw mut value).cast()) })?;

        Ok(value)
    }

    pub fn reg_write(&self, register: i32, value: u64) -> Result<(), ClientError> {
        // SAFETY: as above; Unicorn only reads the slot.
        self.check(unsafe {
            (self.api.reg_write)(self.handle, register, (&raw const value).cast())
        })
    }

    /// Requests that a running `emu_start` return.
    pub fn stop(&self) -> Result<(), ClientError> {
        // SAFETY: `handle` is a live engine.
        self.check(unsafe { (self.api.emu_stop)(self.handle) })
    }

    fn check(&self, code: c_int) -> Result<(), ClientError> {
        if code == 0 {
            return Ok(());
        }

        // SAFETY: uc_strerror returns a static NUL-terminated string.
        let message = unsafe { CStr::from_ptr((self.api.strerror)(code)) }
            .to_string_lossy()
            .into_owned();

        Err(ClientError::Sap(format!("unicorn error {code}: {message}")))
    }
}

/// Callback invoked before each instruction covered by a code hook.
type CodeHook = Box<dyn FnMut(Guest<'_>, u64, u32) -> Result<(), ClientError> + Send>;

/// A registered code hook: the boxed callback plus the state the C trampoline
/// needs to reach it.
struct HookData {
    callback: CodeHook,
    api: *const Api,
    handle: Handle,
    fault: Option<ClientError>,
}

struct HookSlot {
    data: Box<HookData>,
    handle: HookHandle,
}

pub struct Engine {
    /// Boxed for a stable address; `HookData` holds a pointer to it.
    api: Box<Api>,
    handle: Handle,
    hooks: Vec<HookSlot>,

    // Declared last so they drop last: everything above borrows from them, and
    // the dependencies must outlive the library that needs them.
    #[cfg(not(feature = "unicorn-tci"))]
    _library: Library,
    #[cfg(not(feature = "unicorn-tci"))]
    _dependencies: Vec<Library>,
}

// SAFETY: `Engine` owns the sole Unicorn `Handle` (moving transfers unique
// ownership; `Engine` is `!Sync` so concurrent access is impossible), `Box<Api>`
// and `Box<HookData>` keep stable heap addresses across moves, every registered
// `CodeHook` is `Send`, and `libloading::Library` is `Send`.
unsafe impl Send for Engine {}

impl Engine {
    /// Opens the statically linked Unicorn-TCI x86-64 emulator without runtime
    /// downloads, `dlopen`, or RWX/JIT mappings, capping `code_gen_buffer` to
    /// 32 MiB per engine so dual SAP + ADI instances stay well within iOS
    /// Jetsam virtual memory limits.
    #[cfg(feature = "unicorn-tci")]
    pub fn open_static() -> Result<Self, ClientError> {
        let api = Box::new(Api {
            version: ffi::uc_version,
            open: ffi::uc_open,
            close: ffi::uc_close,
            strerror: ffi::uc_strerror,
            mem_map: ffi::uc_mem_map,
            mem_unmap: ffi::uc_mem_unmap,
            mem_read: ffi::uc_mem_read,
            mem_write: ffi::uc_mem_write,
            reg_read: ffi::uc_reg_read,
            reg_write: ffi::uc_reg_write,
            emu_start: ffi::uc_emu_start,
            emu_stop: ffi::uc_emu_stop,
            hook_add: ffi::uc_hook_add,
            hook_del: ffi::uc_hook_del,
        });

        let mut major = 0u32;
        let mut minor = 0u32;

        // SAFETY: both pointers are valid for the call.
        unsafe { (api.version)(&raw mut major, &raw mut minor) };

        if (major, minor) != (2, 1) {
            return Err(ClientError::Sap(format!(
                "unsupported Unicorn API version {major}.{minor}"
            )));
        }

        let mut handle: Handle = std::ptr::null_mut();

        // SAFETY: `handle` is a valid out-parameter.
        let code = unsafe { (api.open)(ARCH_X86, MODE_64, &raw mut handle) };
        if code != 0 || handle.is_null() {
            return Err(ClientError::Sap(format!(
                "create x86-64 emulator: unicorn error {code}"
            )));
        }

        let engine = Self {
            api,
            handle,
            hooks: Vec::new(),
        };

        // Enforce the 32 MiB TB buffer ceiling explicitly before lazy TCG init,
        // matching the patched CONFIG_TCG_INTERPRETER default.
        // SAFETY: `engine.handle` is a freshly opened, uninitialized uc_engine.
        let ctl_code = unsafe {
            ffi::uc_ctl(
                engine.handle,
                ffi::ctl_write_tcg_buffer_size(),
                ffi::TCI_DEFAULT_TB_BUFFER_BYTES,
            )
        };
        engine.guest().check(ctl_code)?;

        Ok(engine)
    }

    /// Reads the active TCG translation buffer size (triggers lazy TCG init if
    /// not yet initialized).
    #[cfg(feature = "unicorn-tci")]
    pub fn tcg_buffer_size(&self) -> Result<u32, ClientError> {
        let mut size = 0u32;
        // SAFETY: `self.handle` is live and `&raw mut size` is a valid `uint32_t*`.
        let code =
            unsafe { ffi::uc_ctl(self.handle, ffi::ctl_read_tcg_buffer_size(), &raw mut size) };
        self.guest().check(code)?;
        Ok(size)
    }

    #[cfg(feature = "unicorn-tci")]
    pub async fn open(_client: &AppleClient, _cache_dir: &Path) -> Result<Self, ClientError> {
        Self::open_static()
    }

    #[cfg(feature = "unicorn-tci")]
    pub async fn open_with_http(
        _http: &reqwest::Client,
        _cache_dir: &Path,
    ) -> Result<Self, ClientError> {
        Self::open_static()
    }

    /// Downloads (or reuses) the pinned Unicorn build and opens an x86-64
    /// emulator.
    #[cfg(not(feature = "unicorn-tci"))]
    pub async fn open(client: &AppleClient, cache_dir: &Path) -> Result<Self, ClientError> {
        Self::open_with_http(client.http(), cache_dir).await
    }

    /// Same as [`Self::open`], accepting a cloned HTTP client directly.
    #[cfg(not(feature = "unicorn-tci"))]
    pub async fn open_with_http(
        http: &reqwest::Client,
        cache_dir: &Path,
    ) -> Result<Self, ClientError> {
        let paths = library::ensure_with_http(http, cache_dir).await?;

        // SAFETY: `ensure` returns paths whose contents matched the pinned
        // digests for this platform's Unicorn build.
        let (dependencies, library) = unsafe { library::open(&paths) }?;

        // SAFETY: every signature below is the one from unicorn.h for the
        // pinned version, and the pointers live no longer than `library`.
        let api = unsafe {
            Box::new(Api {
                version: symbol(&library, b"uc_version\0")?,
                open: symbol(&library, b"uc_open\0")?,
                close: symbol(&library, b"uc_close\0")?,
                strerror: symbol(&library, b"uc_strerror\0")?,
                mem_map: symbol(&library, b"uc_mem_map\0")?,
                mem_unmap: symbol(&library, b"uc_mem_unmap\0")?,
                mem_read: symbol(&library, b"uc_mem_read\0")?,
                mem_write: symbol(&library, b"uc_mem_write\0")?,
                reg_read: symbol(&library, b"uc_reg_read\0")?,
                reg_write: symbol(&library, b"uc_reg_write\0")?,
                emu_start: symbol(&library, b"uc_emu_start\0")?,
                emu_stop: symbol(&library, b"uc_emu_stop\0")?,
                hook_add: symbol(&library, b"uc_hook_add\0")?,
                hook_del: symbol(&library, b"uc_hook_del\0")?,
            })
        };

        let mut major = 0u32;
        let mut minor = 0u32;

        // SAFETY: both pointers are valid for the call.
        unsafe { (api.version)(&raw mut major, &raw mut minor) };

        // The register numbering and hook ABI below are those of 2.1.
        if (major, minor) != (2, 1) {
            return Err(ClientError::Sap(format!(
                "unsupported Unicorn API version {major}.{minor}"
            )));
        }

        let mut handle: Handle = std::ptr::null_mut();

        // SAFETY: `handle` is a valid out-parameter.
        let code = unsafe { (api.open)(ARCH_X86, MODE_64, &raw mut handle) };
        if code != 0 || handle.is_null() {
            return Err(ClientError::Sap(format!(
                "create x86-64 emulator: unicorn error {code}"
            )));
        }

        Ok(Self {
            api,
            handle,
            hooks: Vec::new(),
            _library: library,
            _dependencies: dependencies,
        })
    }

    pub fn guest(&self) -> Guest<'_> {
        Guest {
            api: &self.api,
            handle: self.handle,
        }
    }

    /// Registers `callback` for instructions starting in `[begin, end]`.
    ///
    /// If the callback returns an error the emulator is stopped and the error
    /// surfaces from the [`Engine::start`] call that was running.
    pub fn add_code_hook(
        &mut self,
        begin: u64,
        end: u64,
        callback: impl FnMut(Guest<'_>, u64, u32) -> Result<(), ClientError> + Send + 'static,
    ) -> Result<(), ClientError> {
        let mut data = Box::new(HookData {
            callback: Box::new(callback),
            api: &raw const *self.api,
            handle: self.handle,
            fault: None,
        });

        let mut hook_handle: HookHandle = 0;
        let user_data: *mut c_void = (&raw mut *data).cast();

        // SAFETY: the trampoline matches uc_cb_hookcode_t, and `data` is kept
        // alive in `self.hooks` for as long as the hook is registered.
        let code = unsafe {
            (self.api.hook_add)(
                self.handle,
                &raw mut hook_handle,
                HOOK_CODE,
                code_hook_trampoline as *mut c_void,
                user_data,
                begin,
                end,
            )
        };

        self.guest().check(code)?;

        self.hooks.push(HookSlot {
            data,
            handle: hook_handle,
        });

        Ok(())
    }

    /// Runs from `begin` until `end` is reached, the limits are hit, or a hook
    /// stops execution.
    pub fn start(
        &mut self,
        begin: u64,
        end: u64,
        timeout: Duration,
        instruction_limit: usize,
    ) -> Result<(), ClientError> {
        // A zero timeout means "no limit" to Unicorn, which is not what a
        // caller passing a duration intends.
        let microseconds = u64::try_from(timeout.as_micros())
            .unwrap_or(u64::MAX)
            .max(1);

        self.clear_faults();

        // SAFETY: `handle` is a live engine; hook callbacks re-enter through
        // the trampoline while this runs.
        let code = unsafe {
            (self.api.emu_start)(self.handle, begin, end, microseconds, instruction_limit)
        };

        // A fault raised inside a hook is the real cause; report it in
        // preference to the "stopped early" status Unicorn returns.
        if let Some(fault) = self.take_fault() {
            return Err(fault);
        }

        self.guest().check(code)
    }

    fn clear_faults(&mut self) {
        for slot in &mut self.hooks {
            slot.data.fault = None;
        }
    }

    fn take_fault(&mut self) -> Option<ClientError> {
        self.hooks
            .iter_mut()
            .find_map(|slot| slot.data.fault.take())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        for slot in &self.hooks {
            // SAFETY: `handle` is still live; failures here cannot be reported.
            unsafe { (self.api.hook_del)(self.handle, slot.handle) };
        }

        // SAFETY: the engine is closed exactly once, here.
        unsafe { (self.api.close)(self.handle) };
    }
}

/// `uc_cb_hookcode_t`: called by Unicorn before each instruction in range.
///
/// Unwinding into C is undefined, so panics are caught and turned into faults.
unsafe extern "C" fn code_hook_trampoline(
    _engine: Handle,
    address: u64,
    size: u32,
    user_data: *mut c_void,
) {
    let data = user_data.cast::<HookData>();

    // SAFETY: `user_data` is the pointer registered in `add_code_hook`, and the
    // `HookData` it names outlives the hook registration.
    let data = unsafe { &mut *data };

    if data.fault.is_some() {
        return;
    }

    let guest = Guest {
        // SAFETY: the `Api` is boxed by the engine and outlives the hook.
        api: unsafe { &*data.api },
        handle: data.handle,
    };

    let result = catch_unwind(AssertUnwindSafe(|| (data.callback)(guest, address, size)));

    let fault = match result {
        Ok(Ok(())) => return,
        Ok(Err(e)) => e,
        Err(_) => ClientError::Sap(format!("guest hook panicked at {address:#x}")),
    };

    data.fault = Some(fault);
    let _ = guest.stop();
}

/// # Safety
///
/// `T` must match the symbol's actual signature in the loaded library.
#[cfg(not(feature = "unicorn-tci"))]
unsafe fn symbol<T: Copy>(library: &Library, name: &[u8]) -> Result<T, ClientError> {
    let symbol: libloading::Symbol<T> = unsafe { library.get(name) }.map_err(|e| {
        ClientError::Sap(format!(
            "Unicorn library is missing {}: {e}",
            String::from_utf8_lossy(&name[..name.len() - 1])
        ))
    })?;

    Ok(*symbol)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_client() -> AppleClient {
        crate::client::AppleClient::for_tests()
    }

    fn cache() -> std::path::PathBuf {
        std::env::temp_dir().join("ipatool-rs-unicorn-test")
    }

    async fn engine() -> Engine {
        Engine::open(&test_client(), &cache())
            .await
            .expect("open engine")
    }

    const CODE: u64 = 0x1000;
    const RETURN: u64 = 0x2000;

    /// Downloads ~12 MB from PyPI on a cold cache, so these are opt-in:
    /// `cargo test -p ipatool-core -- --ignored live_`.
    #[tokio::test]
    #[ignore = "requires network access to files.pythonhosted.org"]
    async fn live_executes_x86_64_and_returns_the_result() {
        let mut engine = engine().await;
        let guest = engine.guest();

        guest.mem_map(CODE, 0x1000).unwrap();
        // mov rax, rdi; add rax, rsi; ret
        guest
            .mem_write(CODE, &[0x48, 0x89, 0xF8, 0x48, 0x01, 0xF0, 0xC3])
            .unwrap();

        guest.reg_write(reg::RDI, 40).unwrap();
        guest.reg_write(reg::RSI, 2).unwrap();

        engine
            .start(CODE, CODE + 6, Duration::from_secs(5), 1000)
            .unwrap();

        assert_eq!(engine.guest().reg_read(reg::RAX).unwrap(), 42);
    }

    /// The pattern the SAP shims rely on: a hook intercepts a call, supplies a
    /// result, and redirects control flow back to the caller.
    #[tokio::test]
    #[ignore = "requires network access to files.pythonhosted.org"]
    async fn live_hook_can_service_a_guest_call() {
        let mut engine = engine().await;

        {
            let guest = engine.guest();

            guest.mem_map(CODE, 0x1000).unwrap();
            guest.mem_map(RETURN, 0x1000).unwrap();
            // The hook stands in for whatever would live at RETURN.
            guest.mem_write(RETURN, &[0xC3]).unwrap();

            // jmp to RETURN
            let offset = (RETURN as i64 - (CODE as i64 + 5)) as i32;
            guest.mem_write(CODE, &[0xE9]).unwrap();
            guest.mem_write(CODE + 1, &offset.to_le_bytes()).unwrap();
        }

        engine
            .add_code_hook(RETURN, RETURN, |guest, _, _| {
                guest.reg_write(reg::RAX, 0xD00D)?;
                guest.stop()
            })
            .unwrap();

        engine.start(CODE, 0, Duration::from_secs(5), 1000).unwrap();

        assert_eq!(engine.guest().reg_read(reg::RAX).unwrap(), 0xD00D);
    }

    /// An error out of a hook must surface from `start`, not be swallowed by
    /// the "stopped early" status Unicorn reports.
    #[tokio::test]
    #[ignore = "requires network access to files.pythonhosted.org"]
    async fn live_hook_error_surfaces_from_start() {
        let mut engine = engine().await;
        let guest = engine.guest();

        guest.mem_map(CODE, 0x1000).unwrap();
        guest.mem_write(CODE, &[0x90, 0x90, 0xC3]).unwrap();

        engine
            .add_code_hook(CODE, CODE, |_, address, _| {
                Err(ClientError::Sap(format!("refused at {address:#x}")))
            })
            .unwrap();

        let error = engine
            .start(CODE, CODE + 2, Duration::from_secs(5), 1000)
            .unwrap_err()
            .to_string();

        assert!(error.contains("refused at 0x1000"), "{error}");
    }

    #[cfg(feature = "unicorn-tci")]
    #[test]
    fn tci_static_executes_x86_64_hooks_and_caps_tb_buffer_to_32_mib() {
        let mut engine = Engine::open_static().expect("open static TCI engine");
        assert_eq!(
            engine.tcg_buffer_size().expect("query tcg_buffer_size"),
            32 * 1024 * 1024
        );

        let guest = engine.guest();
        guest.mem_map(CODE, 0x1000).unwrap();
        guest.mem_map(RETURN, 0x1000).unwrap();

        // mov rax, rdi; add rax, rsi; jmp RETURN
        let offset = (RETURN as i64 - (CODE as i64 + 11)) as i32;
        let mut code = vec![0x48, 0x89, 0xF8, 0x48, 0x01, 0xF0, 0xE9];
        code.extend_from_slice(&offset.to_le_bytes());
        guest.mem_write(CODE, &code).unwrap();
        guest.mem_write(RETURN, &[0xC3]).unwrap();

        guest.reg_write(reg::RDI, 40).unwrap();
        guest.reg_write(reg::RSI, 2).unwrap();

        engine
            .add_code_hook(RETURN, RETURN, |guest, _, _| {
                let val = guest.reg_read(reg::RAX)?;
                guest.reg_write(reg::RAX, val + 100)?;
                guest.stop()
            })
            .unwrap();

        engine.start(CODE, 0, Duration::from_secs(5), 1000).unwrap();
        assert_eq!(engine.guest().reg_read(reg::RAX).unwrap(), 142);
    }
}
