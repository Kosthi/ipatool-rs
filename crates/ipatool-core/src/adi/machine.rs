//! Unicorn-backed execution of Android `CoreADI`.
//!
//! `libCoreADI.so` and `libstoreservicescore.so` are mapped into an x86-64
//! Unicorn address space, initialized with a persistent 16-hex-character
//! machine identifier and `/adi` virtual provisioning directory, and driven
//! through `libstoreservicescore.so`'s C entry points.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::AmdHeaders;
use super::AmdProvider;
use super::STORE_DSID;
use super::assets::Bundle;
use super::elf::ElfImage;
use super::shims::{self, Shims, Vfs};
use crate::client::AppleClient;
use crate::error::ClientError;
use crate::sap::unicorn::{Engine, reg};

const RETURN_ADDRESS: u64 = 0x0000_0001_0000_0000;
const HLT: u8 = 0xF4;

const CORE_ADI_BASE: u64 = 0x0000_1000_0000_0000;
const SSC_BASE: u64 = 0x0000_1000_4000_0000;

const SCRATCH_BASE: u64 = 0x0000_3000_0000_0000;
const SCRATCH_SIZE: u64 = 8 << 20;

const STACK_BASE: u64 = 0x0000_5000_0000_0000;
const STACK_SIZE: u64 = 8 << 20;
const STACK_END: u64 = STACK_BASE + STACK_SIZE;

const PAGE_SIZE: u64 = 0x1000;
const MAX_OUTPUT: u32 = 16 << 20;

const CALL_TIMEOUT: Duration = Duration::from_secs(15);
/// `0` lets Unicorn chain translated blocks at full JIT speed while
/// `CALL_TIMEOUT` still guards against runaway guest execution.
const CALL_INSTRUCTION_LIMIT: usize = 0;

const ERR_NOT_PROVISIONED: i32 = -45061;
const ERR_ERASE_NOT_PROVISIONED: i32 = -45062;

const LIBRARY_DIR: &str = "/adi_lib";

struct EntryPoints {
    load_library: u64,
    set_android_id: u64,
    set_provisioning_path: u64,
    provisioning_erase: u64,
    synchronize: u64,
    provisioning_destroy: u64,
    provisioning_end: u64,
    provisioning_start: u64,
    get_login_code: u64,
    dispose: u64,
    otp_request: u64,
}

struct Inner {
    engine: Engine,
    shims: Arc<Mutex<Shims>>,
    entry: EntryPoints,
    state_dir: PathBuf,
    scratch_cursor: u64,
}

pub struct Machine {
    inner: Mutex<Inner>,
}

impl Machine {
    pub async fn open(
        client: &AppleClient,
        cache_dir: &Path,
        state_dir: &Path,
        bundle: &Bundle,
    ) -> Result<Self, ClientError> {
        let core_adi = ElfImage::open("libCoreADI.so", &bundle.core_adi)?;
        let ssc = ElfImage::open("libstoreservicescore.so", &bundle.store_services_core)?;

        let entry = EntryPoints {
            load_library: ssc.export("kq56gsgHG6", SSC_BASE)?,
            set_android_id: ssc.export("Sph98paBcz", SSC_BASE)?,
            set_provisioning_path: ssc.export("nf92ngaK92", SSC_BASE)?,
            provisioning_erase: ssc.export("p435tmhbla", SSC_BASE)?,
            synchronize: ssc.export("tn46gtiuhw", SSC_BASE)?,
            provisioning_destroy: ssc.export("fy34trz2st", SSC_BASE)?,
            provisioning_end: ssc.export("uv5t6nhkui", SSC_BASE)?,
            provisioning_start: ssc.export("rsegvyrt87", SSC_BASE)?,
            get_login_code: ssc.export("aslgmuibau", SSC_BASE)?,
            dispose: ssc.export("jk24uiwqrg", SSC_BASE)?,
            otp_request: ssc.export("qi864985u0", SSC_BASE)?,
        };

        let core_adi_exports = core_adi.all_exports(CORE_ADI_BASE)?;
        let vfs = Vfs::load_from_disk(state_dir)?;
        let device_id = load_or_create_device_id(state_dir)?;

        let mut engine = Engine::open(client, cache_dir).await?;

        {
            let guest = engine.guest();
            for (address, size) in [
                (RETURN_ADDRESS, PAGE_SIZE),
                (SCRATCH_BASE, SCRATCH_SIZE),
                (shims::HEAP_BASE, shims::HEAP_SIZE),
                (STACK_BASE, STACK_SIZE),
            ] {
                guest.mem_map(address, size)?;
            }
            guest.mem_write(RETURN_ADDRESS, &[HLT])?;
        }

        let mut shims = Shims::new(&engine.guest(), core_adi_exports, vfs)?;

        {
            let guest = engine.guest();
            core_adi.load(CORE_ADI_BASE, &guest, |name| shims.resolve(name, &guest))?;
            ssc.load(SSC_BASE, &guest, |name| shims.resolve(name, &guest))?;
        }

        let shared_shims = Arc::new(Mutex::new(shims));
        let hook_shims = Arc::clone(&shared_shims);

        engine.add_code_hook(
            shims::SHIM_BASE,
            shims::SHIM_BASE + shims::SHIM_CODE_SIZE - 1,
            move |guest, address, _| {
                let mut shims = hook_shims
                    .lock()
                    .map_err(|_| ClientError::Adi("ADI shim state is poisoned".into()))?;
                shims::dispatch(&mut shims, guest, address)
            },
        )?;

        let mut inner = Inner {
            engine,
            shims: shared_shims,
            entry,
            state_dir: state_dir.to_path_buf(),
            scratch_cursor: 0,
        };

        inner.initialize(&device_id)?;

        Ok(Self {
            inner: Mutex::new(inner),
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>, ClientError> {
        self.inner
            .lock()
            .map_err(|_| ClientError::Adi("ADI machine is poisoned".into()))
    }
}

impl Inner {
    fn initialize(&mut self, device_id: &str) -> Result<(), ClientError> {
        self.with_scratch(|inner| {
            let lib_dir = inner.scratch_c_string(LIBRARY_DIR)?;
            let load_fn = inner.entry.load_library;
            check_adi(
                "load CoreADI library",
                inner.invoke_i32(load_fn, &[lib_dir])?,
            )?;

            let prov_dir = inner.scratch_c_string(shims::VFS_ROOT)?;
            let set_path_fn = inner.entry.set_provisioning_path;
            check_adi(
                "set ADI provisioning path",
                inner.invoke_i32(set_path_fn, &[prov_dir])?,
            )?;

            let id_bytes = device_id.as_bytes();
            let id_ptr = inner.scratch(Some(id_bytes), id_bytes.len() as u64)?;
            let set_id_fn = inner.entry.set_android_id;
            check_adi(
                "set ADI device identifier",
                inner.invoke_i32(set_id_fn, &[id_ptr, id_bytes.len() as u64])?,
            )?;

            Ok(())
        })
    }

    fn with_scratch<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, ClientError>,
    ) -> Result<T, ClientError> {
        self.scratch_cursor = 0;
        let res = f(self);
        if self.scratch_cursor != 0 {
            let _ = self
                .engine
                .guest()
                .mem_write(SCRATCH_BASE, &vec![0u8; self.scratch_cursor as usize]);
            self.scratch_cursor = 0;
        }
        res
    }

    fn scratch(&mut self, data: Option<&[u8]>, size: u64) -> Result<u64, ClientError> {
        let reserved = size.max(1).next_multiple_of(16);
        if self.scratch_cursor > SCRATCH_SIZE || reserved > SCRATCH_SIZE - self.scratch_cursor {
            return Err(ClientError::Adi("guest scratch space exhausted".into()));
        }

        let addr = SCRATCH_BASE + self.scratch_cursor;
        self.scratch_cursor += reserved;

        let guest = self.engine.guest();
        guest.mem_write(addr, &vec![0u8; reserved as usize])?;
        if let Some(bytes) = data
            && !bytes.is_empty()
        {
            if bytes.len() as u64 > size {
                return Err(ClientError::Adi("scratch data exceeds reservation".into()));
            }
            guest.mem_write(addr, bytes)?;
        }

        Ok(addr)
    }

    fn scratch_c_string(&mut self, value: &str) -> Result<u64, ClientError> {
        let mut bytes = Vec::with_capacity(value.len() + 1);
        bytes.extend_from_slice(value.as_bytes());
        bytes.push(0);
        self.scratch(Some(&bytes), bytes.len() as u64)
    }

    fn invoke(&mut self, function: u64, arguments: &[u64]) -> Result<u64, ClientError> {
        if function == 0 {
            return Err(ClientError::Adi("guest entry point is null".into()));
        }

        const REGISTERS: [i32; 6] = [reg::RDI, reg::RSI, reg::RDX, reg::RCX, reg::R8, reg::R9];

        {
            let guest = self.engine.guest();
            for (idx, &register) in REGISTERS.iter().enumerate() {
                guest.reg_write(register, arguments.get(idx).copied().unwrap_or(0))?;
            }

            let spilled = arguments.len().saturating_sub(REGISTERS.len());
            let mut stack = STACK_END - (spilled as u64 + 1) * 8;
            if stack % 16 != 8 {
                stack -= 8;
            }

            shims::write_u64(&guest, stack, RETURN_ADDRESS)?;
            for idx in 0..spilled {
                shims::write_u64(
                    &guest,
                    stack + 8 + idx as u64 * 8,
                    arguments[REGISTERS.len() + idx],
                )?;
            }

            guest.reg_write(reg::RSP, stack)?;
        }

        let started = Instant::now();
        self.engine.start(
            function,
            RETURN_ADDRESS,
            CALL_TIMEOUT,
            CALL_INSTRUCTION_LIMIT,
        )?;

        let guest = self.engine.guest();
        let rip = guest.reg_read(reg::RIP)?;
        if rip != RETURN_ADDRESS {
            let elapsed = started.elapsed();
            if elapsed >= CALL_TIMEOUT {
                return Err(ClientError::Adi(format!(
                    "guest timed out at {rip:#x} after {:.1}s (limit {}s)",
                    elapsed.as_secs_f64(),
                    CALL_TIMEOUT.as_secs()
                )));
            }
            return Err(ClientError::Adi(format!(
                "guest stopped unexpectedly at {rip:#x} after {:.1}s",
                elapsed.as_secs_f64()
            )));
        }

        guest.reg_read(reg::RAX)
    }

    fn invoke_i32(&mut self, function: u64, arguments: &[u64]) -> Result<i32, ClientError> {
        Ok(self.invoke(function, arguments)? as i32)
    }

    fn consume_u32_buffer(
        &mut self,
        ptr_field: u64,
        len_field: u64,
    ) -> Result<Vec<u8>, ClientError> {
        let (ptr, len) = {
            let guest = self.engine.guest();
            (
                shims::read_u64(&guest, ptr_field)?,
                shims::read_u32(&guest, len_field)?,
            )
        };

        let result = if len > MAX_OUTPUT {
            Err(ClientError::Adi(format!(
                "guest output length {len} exceeds {MAX_OUTPUT}"
            )))
        } else if len == 0 {
            Ok(Vec::new())
        } else if ptr == 0 {
            Err(ClientError::Adi(
                "guest returned null output pointer".into(),
            ))
        } else {
            self.engine.guest().mem_read(ptr, len as usize)
        };

        if ptr != 0 {
            let dispose = self.entry.dispose;
            let _ = self.invoke_i32(dispose, &[ptr]);
        }

        result
    }

    fn flush_vfs(&self) -> Result<(), ClientError> {
        let shims = self
            .shims
            .lock()
            .map_err(|_| ClientError::Adi("ADI shim state is poisoned".into()))?;
        shims.vfs.flush_to_disk(&self.state_dir)
    }
}

impl AmdProvider for Machine {
    fn headers(&self) -> Result<Option<AmdHeaders>, ClientError> {
        use base64::Engine as _;

        let mut inner = self.lock()?;

        let get_login_code = inner.entry.get_login_code;
        let status = inner.invoke_i32(get_login_code, &[STORE_DSID as u64])?;
        match status {
            0 => {}
            ERR_NOT_PROVISIONED => return Ok(None),
            other => check_adi("check Store provisioning state", other)?,
        }

        let (otp, mid) = inner.with_scratch(|inner| {
            let mid_ptr = inner.scratch(None, 8)?;
            let mid_len = inner.scratch(None, 4)?;
            let otp_ptr = inner.scratch(None, 8)?;
            let otp_len = inner.scratch(None, 4)?;

            let otp_fn = inner.entry.otp_request;
            let rc = inner.invoke_i32(
                otp_fn,
                &[STORE_DSID as u64, mid_ptr, mid_len, otp_ptr, otp_len],
            )?;
            if rc == ERR_NOT_PROVISIONED {
                return Ok((Vec::new(), Vec::new()));
            }
            check_adi("request Store OTP", rc)?;

            let mid = inner.consume_u32_buffer(mid_ptr, mid_len)?;
            let otp = inner.consume_u32_buffer(otp_ptr, otp_len)?;
            Ok((otp, mid))
        })?;

        if otp.is_empty() || mid.is_empty() {
            return Ok(None);
        }

        let b64 = base64::engine::general_purpose::STANDARD;
        Ok(Some(AmdHeaders {
            amd: b64.encode(&otp),
            amd_m: b64.encode(&mid),
        }))
    }

    fn start_provisioning(&self, spim: &[u8]) -> Result<(Vec<u8>, u32), ClientError> {
        if spim.is_empty() {
            return Err(ClientError::Adi(
                "server provisioning challenge is empty".into(),
            ));
        }

        let mut inner = self.lock()?;
        inner.with_scratch(|inner| {
            let spim_ptr = inner.scratch(Some(spim), spim.len() as u64)?;
            let cpim_ptr = inner.scratch(None, 8)?;
            let cpim_len = inner.scratch(None, 4)?;
            let session_ptr = inner.scratch(None, 4)?;

            let start_fn = inner.entry.provisioning_start;
            let rc = inner.invoke_i32(
                start_fn,
                &[
                    STORE_DSID as u64,
                    spim_ptr,
                    spim.len() as u64,
                    cpim_ptr,
                    cpim_len,
                    session_ptr,
                ],
            )?;
            check_adi("start Store provisioning", rc)?;

            let session = shims::read_u32(&inner.engine.guest(), session_ptr)?;
            let cpim = inner.consume_u32_buffer(cpim_ptr, cpim_len)?;
            if cpim.is_empty() {
                let destroy = inner.entry.provisioning_destroy;
                let _ = inner.invoke_i32(destroy, &[u64::from(session)]);
                return Err(ClientError::Adi(
                    "CoreADI produced empty client provisioning data".into(),
                ));
            }

            Ok((cpim, session))
        })
    }

    fn end_provisioning(&self, session: u32, ptm: &[u8], tk: &[u8]) -> Result<(), ClientError> {
        let mut inner = self.lock()?;
        inner.with_scratch(|inner| {
            let ptm_ptr = inner.scratch(Some(ptm), ptm.len() as u64)?;
            let tk_ptr = inner.scratch(Some(tk), tk.len() as u64)?;
            let end_fn = inner.entry.provisioning_end;
            let rc = inner.invoke_i32(
                end_fn,
                &[
                    u64::from(session),
                    ptm_ptr,
                    ptm.len() as u64,
                    tk_ptr,
                    tk.len() as u64,
                ],
            )?;
            check_adi("end Store provisioning", rc)?;
            inner.flush_vfs()
        })
    }

    fn destroy_provisioning(&self, session: u32) -> Result<(), ClientError> {
        let mut inner = self.lock()?;
        let destroy_fn = inner.entry.provisioning_destroy;
        let rc = inner.invoke_i32(destroy_fn, &[u64::from(session)])?;
        check_adi("destroy Store provisioning session", rc)
    }

    fn synchronize(&self, sim: &[u8]) -> Result<(Vec<u8>, Vec<u8>), ClientError> {
        let mut inner = self.lock()?;
        inner.with_scratch(|inner| {
            let sim_ptr = inner.scratch(Some(sim), sim.len() as u64)?;
            let mid_ptr = inner.scratch(None, 8)?;
            let mid_len = inner.scratch(None, 4)?;
            let srm_ptr = inner.scratch(None, 8)?;
            let srm_len = inner.scratch(None, 4)?;

            let sync_fn = inner.entry.synchronize;
            let rc = inner.invoke_i32(
                sync_fn,
                &[
                    STORE_DSID as u64,
                    sim_ptr,
                    sim.len() as u64,
                    mid_ptr,
                    mid_len,
                    srm_ptr,
                    srm_len,
                ],
            )?;
            check_adi("synchronize Store provisioning", rc)?;

            let mid = inner.consume_u32_buffer(mid_ptr, mid_len)?;
            let srm = inner.consume_u32_buffer(srm_ptr, srm_len)?;
            inner.flush_vfs()?;
            Ok((mid, srm))
        })
    }

    fn erase_provisioning(&self) -> Result<(), ClientError> {
        let mut inner = self.lock()?;
        let erase_fn = inner.entry.provisioning_erase;
        let rc = inner.invoke_i32(erase_fn, &[STORE_DSID as u64])?;
        if rc != 0 && rc != ERR_ERASE_NOT_PROVISIONED && rc != ERR_NOT_PROVISIONED {
            check_adi("erase Store provisioning", rc)?;
        }
        {
            let mut shims = inner
                .shims
                .lock()
                .map_err(|_| ClientError::Adi("ADI shim state is poisoned".into()))?;
            shims.vfs = Vfs::load_from_disk(Path::new(""))?;
        }
        inner.flush_vfs()
    }
}

fn load_or_create_device_id(state_dir: &Path) -> Result<String, ClientError> {
    let path = state_dir.join("device_id");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim();
        if trimmed.len() == 16 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(trimmed.to_ascii_lowercase());
        }
        return Err(ClientError::Adi(format!(
            "stored ADI device_id in {} is invalid; refusing to overwrite",
            path.display()
        )));
    }

    let mut random = [0u8; 8];
    getrandom::fill(&mut random)
        .map_err(|e| ClientError::Adi(format!("generate ADI device_id: {e}")))?;
    let hex_id: String = random.iter().map(|b| format!("{b:02x}")).collect();

    std::fs::create_dir_all(state_dir)
        .map_err(|e| ClientError::Adi(format!("create {}: {e}", state_dir.display())))?;
    let temp = path.with_extension("partial");
    std::fs::write(&temp, &hex_id)
        .map_err(|e| ClientError::Adi(format!("write {}: {e}", temp.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&temp, &path)
        .map_err(|e| ClientError::Adi(format!("install {}: {e}", path.display())))?;

    Ok(hex_id)
}

fn check_adi(context: &str, code: i32) -> Result<(), ClientError> {
    if code == 0 {
        return Ok(());
    }

    let description = match code {
        -45001 => "invalid parameters or missing initialization",
        -45002 => "decipher failure",
        -45003 => "invalid trust key",
        -45006 => "ptm/tk mismatch with cpim",
        -45018 => "invalid input header",
        -45019 => "unknown ADI function",
        -45020 => "invalid input data",
        -45025 => "unknown provisioning session",
        -45026 => "empty provisioning session",
        -45033..=-45031 => "malformed provisioning payload",
        -45036 => "clock skew error",
        -45046 => "empty hardware identifier",
        -45054 => "filesystem or libc error",
        -45061 => "machine is not provisioned",
        -45062 => "not provisioned (cannot erase)",
        -45063 => "provisioning session already pending",
        -45066 => "provisioning session already consumed",
        -45075 => "CoreADI library loading error",
        _ => "unexpected CoreADI error",
    };

    Err(ClientError::Adi(format!(
        "{context}: {description} ({code})"
    )))
}
