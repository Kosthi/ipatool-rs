//! FairPlay macOS `.pkg` decrypter backed by OS X 10.9 `storeagent` + `CoreFP`.
//!
//! Mac App Store `.pkg` files fetched from Apple's CDN are FairPlay-encrypted
//! streams whose per-download key material arrives in `songList[0].sinfs[*].dpInfo`
//! bound to the `guid` / `hardware_id` sent in the download request.
//!
//! Driving `storeagent` (already present in the same OS X 10.9 update range as
//! `CommerceKit` and `CoreFP`) inside Unicorn decrypts the stream in 32 KiB
//! (`0x8000`) chunks into a standard signed macOS XAR `.pkg` installer.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use super::shims::{self, Shim, Shims};
use super::{
    CORE_EXPORTS, CORE_FP_BASE, HLT, PAGE_SIZE, RETURN_ADDRESS, SCRATCH_BASE, SCRATCH_SIZE,
    STACK_BASE, STACK_END, STACK_SIZE, hardware_block,
};
use crate::client::AppleClient;
use crate::error::ClientError;
use crate::sap::assets::StoreAgentBundle;
use crate::sap::macho::Image;
use crate::sap::unicorn::{Engine, reg};

const STORE_AGENT_BASE: u64 = 0x0000_1000_C000_0000;

// Verified entry point offsets in OS X 10.9 `storeagent` (relative to `__TEXT` at `0x100000000`).
const STORE_AGENT_GLOBAL_INIT: u64 = STORE_AGENT_BASE + 0x000C_5FC0;
const STORE_AGENT_SESSION_INIT: u64 = STORE_AGENT_BASE + 0x000D_EBD0;
const STORE_AGENT_DECRYPT: u64 = STORE_AGENT_BASE + 0x000E_E700;
const STORE_AGENT_SESSION_CLOSE: u64 = STORE_AGENT_BASE + 0x0012_12D0;

const STORE_AGENT_CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// `0` lets Unicorn chain translated blocks at full JIT speed while still
/// enforcing `STORE_AGENT_CALL_TIMEOUT` against guest hangs.
const STORE_AGENT_INSTRUCTION_LIMIT: usize = 0;

pub const STORE_AGENT_CHUNK_SIZE: usize = 0x8000;
const STORE_AGENT_SC_INFO_PATH: &[u8] = b"/Users/Shared/SC Info\0";

const STORE_AGENT_ZERO_RETURN_ALIASES: &[&str] = &[
    "_pthread_rwlock_rdlock",
    "_pthread_rwlock_rdlock$UNIX2003",
    "_pthread_mutex_init",
    "_pthread_mutex_destroy",
    "_pthread_rwlock_destroy",
    "_dlclose",
];

const STORE_AGENT_MINUS_ONE_ALIASES: &[&str] = &["_stat", "_stat$INODE64"];

struct SendEngine(Engine);

impl SendEngine {
    fn into_inner(self) -> Engine {
        self.0
    }
}

// SAFETY: `Engine` owns a single Unicorn handle; moving it into `spawn_blocking`
// transfers unique ownership without sharing across threads.
unsafe impl Send for SendEngine {}

struct Inner {
    engine: Engine,
    session: u64,
    scratch_cursor: u64,
}

// SAFETY: Unicorn is not thread-safe; `Inner` owns the only handle to this
// engine and every access is serialized by `StoreAgent`'s mutex.
unsafe impl Send for Inner {}

/// Holds the loaded Unicorn engine and verified OS X 10.9 binaries before
/// running the CPU-bound FairPlay global/session initialization.
pub struct PreparedStoreAgent {
    engine: SendEngine,
    bundle: StoreAgentBundle,
    hardware_id: Vec<u8>,
    dp_info: Vec<u8>,
}

impl PreparedStoreAgent {
    /// Runs the CPU-bound `storeagent` + `CoreFP` initialization on a blocking
    /// thread without borrowing `AppleClient`.
    pub async fn initialize(self) -> Result<StoreAgent, ClientError> {
        let block = hardware_block(&self.hardware_id)?;
        let engine = self.engine;
        let bundle = self.bundle;
        let dp_info_owned = self.dp_info;

        let inner = tokio::task::spawn_blocking(move || -> Result<Inner, ClientError> {
            let mut core_fp = Image::open("CoreFP", &bundle.core_fp)?;
            let mut store_agent = Image::open("storeagent", &bundle.store_agent)?;

            let mut exports = HashMap::new();
            let mut core_exports = HashMap::new();

            for name in CORE_EXPORTS {
                let address = core_fp.export(name, CORE_FP_BASE)?;
                exports.insert((*name).to_string(), address);
                core_exports.insert((*name).to_string(), address);
            }

            let mut engine = engine.into_inner();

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

            let mut shims = Shims::new(&engine.guest(), core_exports, bundle.core_fp_icxs)?;
            {
                let guest = engine.guest();
                shims.add_aliases(STORE_AGENT_ZERO_RETURN_ALIASES, Shim::ReturnZero, &guest)?;
                shims.add_aliases(STORE_AGENT_MINUS_ONE_ALIASES, Shim::ReturnMinusOne, &guest)?;

                for (image, base) in [
                    (&mut core_fp, CORE_FP_BASE),
                    (&mut store_agent, STORE_AGENT_BASE),
                ] {
                    image.relocate(base, |name| match exports.get(name) {
                        Some(address) => Ok(*address),
                        None => shims.resolve(name, &guest),
                    })?;

                    image.load(&guest)?;
                }
            }

            let hook_shims = Arc::new(Mutex::new(shims));
            engine.add_code_hook(
                shims::SHIM_BASE,
                shims::SHIM_BASE + shims::SHIM_CODE_SIZE - 1,
                move |guest, address, _| {
                    let mut shims = hook_shims.lock().map_err(|_| {
                        ClientError::Sap("StoreAgent shim state is poisoned".into())
                    })?;

                    shims::dispatch(&mut shims, guest, address)
                },
            )?;

            let mut inner = Inner {
                engine,
                session: 0,
                scratch_cursor: 0,
            };

            let t0 = Instant::now();
            let global_ctx = inner.init_global(&block)?;
            tracing::debug!(
                elapsed_ms = t0.elapsed().as_millis(),
                global_ctx,
                "StoreAgent global context initialized"
            );
            let t1 = Instant::now();
            let session = inner.init_session(global_ctx, &dp_info_owned)?;
            tracing::debug!(
                elapsed_ms = t1.elapsed().as_millis(),
                session,
                "StoreAgent decryption session initialized"
            );
            inner.session = session;
            Ok(inner)
        })
        .await
        .map_err(|e| ClientError::Sap(format!("StoreAgent init worker panicked: {e}")))??;

        Ok(StoreAgent {
            inner: Mutex::new(inner),
        })
    }
}

/// A live FairPlay decryption session for a single macOS `.pkg` download.
pub struct StoreAgent {
    inner: Mutex<Inner>,
}

impl StoreAgent {
    /// Loads the Unicorn library and prepares a decryption runtime without yet
    /// running the CPU-bound FairPlay initialization.
    pub async fn prepare(
        client: &AppleClient,
        cache_dir: &Path,
        bundle: StoreAgentBundle,
        hardware_id: &[u8],
        dp_info: &[u8],
    ) -> Result<PreparedStoreAgent, ClientError> {
        if dp_info.is_empty() {
            return Err(ClientError::Sap("StoreAgent dpInfo is empty".into()));
        }
        let _ = hardware_block(hardware_id)?;
        let engine = SendEngine(Engine::open(client, cache_dir).await?);
        Ok(PreparedStoreAgent {
            engine,
            bundle,
            hardware_id: hardware_id.to_vec(),
            dp_info: dp_info.to_vec(),
        })
    }

    /// Opens a `storeagent` + `CoreFP` Unicorn runtime and initializes a FairPlay
    /// decryption session bound to `hardware_id` and `dp_info`.
    pub async fn open(
        client: &AppleClient,
        cache_dir: &Path,
        bundle: &StoreAgentBundle,
        hardware_id: &[u8],
        dp_info: &[u8],
    ) -> Result<Self, ClientError> {
        Self::prepare(client, cache_dir, bundle.clone(), hardware_id, dp_info)
            .await?
            .initialize()
            .await
    }

    /// Decrypts a single chunk (up to [`STORE_AGENT_CHUNK_SIZE`] bytes) in place.
    pub fn decrypt_chunk(&self, data: &mut [u8]) -> Result<(), ClientError> {
        if data.is_empty() {
            return Ok(());
        }
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| ClientError::Sap("StoreAgent is poisoned".into()))?;
        inner.decrypt_chunk(data)
    }

    /// Streams encrypted bytes from `src`, decrypting in 32 KiB chunks into `dst`.
    pub fn decrypt_stream<R: Read, W: Write>(
        &self,
        src: &mut R,
        dst: &mut W,
        cancel: Option<&CancellationToken>,
        on_progress: impl FnMut(u64),
    ) -> Result<u64, ClientError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| ClientError::Sap("StoreAgent is poisoned".into()))?;
        decrypt_stream_with(
            src,
            dst,
            cancel,
            |chunk| inner.decrypt_chunk(chunk),
            on_progress,
        )
    }
}

impl Drop for StoreAgent {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.inner.lock() {
            if inner.session != 0 {
                let session = inner.session;
                inner.session = 0;
                if let Err(e) = inner.invoke(STORE_AGENT_SESSION_CLOSE, &[session]) {
                    tracing::warn!("failed to close StoreAgent session: {e}");
                }
            }
            inner.clear_scratch();
        }
    }
}

impl Inner {
    fn init_global(&mut self, hardware: &[u8; 24]) -> Result<u32, ClientError> {
        self.begin_call();
        let res = (|| {
            let hw_addr = self.scratch(Some(hardware), hardware.len() as u64)?;
            let path_addr = self.scratch(
                Some(STORE_AGENT_SC_INFO_PATH),
                STORE_AGENT_SC_INFO_PATH.len() as u64,
            )?;
            let ctx_field = self.scratch(None, 4)?;

            let status =
                self.invoke(STORE_AGENT_GLOBAL_INIT, &[0, hw_addr, path_addr, ctx_field])?;
            if status as i32 != 0 {
                return Err(ClientError::Sap(format!(
                    "StoreAgent global initialization returned {}",
                    status as i32
                )));
            }

            let ctx = shims::read_u32(&self.engine.guest(), ctx_field)?;
            if ctx == 0 {
                return Err(ClientError::Sap(
                    "StoreAgent global initialization returned a null context".into(),
                ));
            }
            Ok(ctx)
        })();
        self.clear_scratch();
        res
    }

    fn init_session(&mut self, global_ctx: u32, dp_info: &[u8]) -> Result<u64, ClientError> {
        self.begin_call();
        let res = (|| {
            let dp_addr = self.scratch(Some(dp_info), dp_info.len() as u64)?;
            let session_field = self.scratch(None, 8)?;

            let status = self.invoke(
                STORE_AGENT_SESSION_INIT,
                &[
                    u64::from(global_ctx),
                    dp_addr,
                    dp_info.len() as u64,
                    session_field,
                ],
            )?;
            if status as i32 != 0 {
                return Err(ClientError::Sap(format!(
                    "StoreAgent session initialization returned {}",
                    status as i32
                )));
            }

            let session = shims::read_u64(&self.engine.guest(), session_field)?;
            if session == 0 {
                return Err(ClientError::Sap(
                    "StoreAgent session initialization returned a null session".into(),
                ));
            }
            Ok(session)
        })();
        self.clear_scratch();
        res
    }

    fn decrypt_chunk(&mut self, data: &mut [u8]) -> Result<(), ClientError> {
        if data.is_empty() {
            return Ok(());
        }
        if data.len() as u64 > SCRATCH_SIZE {
            return Err(ClientError::Sap(format!(
                "StoreAgent chunk size {} exceeds scratch space",
                data.len()
            )));
        }

        // Reuse the fixed base of scratch across chunks to avoid re-zeroing 32 KiB
        // on every single chunk; `Drop` scrubs scratch when the session ends.
        self.scratch_cursor = (data.len() as u64).next_multiple_of(16);
        self.engine.guest().mem_write(SCRATCH_BASE, data)?;

        let status = self.invoke(
            STORE_AGENT_DECRYPT,
            &[
                self.session,
                SCRATCH_BASE,
                data.len() as u64,
                SCRATCH_BASE,
                0,
            ],
        )?;
        if status as i32 != 0 {
            return Err(ClientError::Sap(format!(
                "StoreAgent decryption returned {}",
                status as i32
            )));
        }

        self.engine.guest().mem_read_into(SCRATCH_BASE, data)?;
        Ok(())
    }

    fn invoke(&mut self, function: u64, arguments: &[u64]) -> Result<u64, ClientError> {
        if function == 0 {
            return Err(ClientError::Sap("guest entry point is unavailable".into()));
        }

        const REGISTERS: [i32; 6] = [reg::RDI, reg::RSI, reg::RDX, reg::RCX, reg::R8, reg::R9];

        {
            let guest = self.engine.guest();

            for (index, register) in REGISTERS.iter().enumerate() {
                guest.reg_write(*register, arguments.get(index).copied().unwrap_or(0))?;
            }

            let spilled = arguments.len().saturating_sub(REGISTERS.len());
            let mut stack = STACK_END - (spilled as u64 + 1) * 8;
            if stack % 16 != 8 {
                stack -= 8;
            }

            shims::write_u64(&guest, stack, RETURN_ADDRESS)?;
            for index in 0..spilled {
                shims::write_u64(
                    &guest,
                    stack + 8 + index as u64 * 8,
                    arguments[REGISTERS.len() + index],
                )?;
            }

            guest.reg_write(reg::RSP, stack)?;
        }

        self.engine.start(
            function,
            RETURN_ADDRESS,
            STORE_AGENT_CALL_TIMEOUT,
            STORE_AGENT_INSTRUCTION_LIMIT,
        )?;

        let guest = self.engine.guest();
        let instruction = guest.reg_read(reg::RIP)?;
        if instruction != RETURN_ADDRESS {
            return Err(ClientError::Sap(format!(
                "StoreAgent guest stopped unexpectedly at {instruction:#x}"
            )));
        }

        guest.reg_read(reg::RAX)
    }

    fn begin_call(&mut self) {
        self.scratch_cursor = 0;
    }

    fn scratch(&mut self, data: Option<&[u8]>, size: u64) -> Result<u64, ClientError> {
        let reserved = size.max(1).next_multiple_of(16);
        if self.scratch_cursor > SCRATCH_SIZE || reserved > SCRATCH_SIZE - self.scratch_cursor {
            return Err(ClientError::Sap("guest scratch space exhausted".into()));
        }

        let address = SCRATCH_BASE + self.scratch_cursor;
        self.scratch_cursor += reserved;

        let guest = self.engine.guest();
        match data {
            Some(data) if !data.is_empty() => {
                if data.len() as u64 > size {
                    return Err(ClientError::Sap("scratch data exceeds reservation".into()));
                }
                guest.mem_write(address, data)?;
            }
            _ if size != 0 => guest.mem_write(address, &vec![0u8; size as usize])?,
            _ => {}
        }

        Ok(address)
    }

    fn clear_scratch(&mut self) {
        if self.scratch_cursor != 0 {
            let _ = self
                .engine
                .guest()
                .mem_write(SCRATCH_BASE, &vec![0u8; self.scratch_cursor as usize]);
        }
        self.scratch_cursor = 0;
    }
}

fn decrypt_stream_with<R: Read, W: Write>(
    src: &mut R,
    dst: &mut W,
    cancel: Option<&CancellationToken>,
    mut decrypt: impl FnMut(&mut [u8]) -> Result<(), ClientError>,
    mut on_progress: impl FnMut(u64),
) -> Result<u64, ClientError> {
    let mut buffer = vec![0u8; STORE_AGENT_CHUNK_SIZE];
    let mut written = 0u64;

    loop {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(ClientError::Sap(
                "macOS package decryption cancelled".into(),
            ));
        }

        let mut filled = 0usize;
        while filled < buffer.len() {
            match src.read(&mut buffer[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    return Err(ClientError::Sap(format!(
                        "read encrypted macOS package: {e}"
                    )));
                }
            }
        }

        if filled == 0 {
            return Ok(written);
        }

        let chunk = &mut buffer[..filled];
        decrypt(chunk)?;
        dst.write_all(chunk)
            .map_err(|e| ClientError::Sap(format!("write decrypted macOS package: {e}")))?;

        written += filled as u64;
        on_progress(written);

        if filled < buffer.len() {
            return Ok(written);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn decrypt_stream_uses_32k_chunks_and_partial_tail() {
        let input = vec![0x3Cu8; 2 * STORE_AGENT_CHUNK_SIZE + 17];
        let mut src = Cursor::new(input.clone());
        let mut dst = Vec::new();
        let mut sizes = Vec::new();
        let mut progress = Vec::new();

        let written = decrypt_stream_with(
            &mut src,
            &mut dst,
            None,
            |chunk| {
                sizes.push(chunk.len());
                for b in chunk.iter_mut() {
                    *b ^= 0xFF;
                }
                Ok(())
            },
            |n| progress.push(n),
        )
        .unwrap();

        assert_eq!(written, input.len() as u64);
        assert_eq!(
            sizes,
            vec![STORE_AGENT_CHUNK_SIZE, STORE_AGENT_CHUNK_SIZE, 17]
        );
        assert_eq!(
            progress,
            vec![
                STORE_AGENT_CHUNK_SIZE as u64,
                (2 * STORE_AGENT_CHUNK_SIZE) as u64,
                input.len() as u64
            ]
        );
        assert_eq!(dst, vec![0xC3u8; input.len()]);
    }

    #[test]
    fn decrypt_stream_handles_empty_input() {
        let mut src = Cursor::new(Vec::<u8>::new());
        let mut dst = Vec::new();
        let mut called = false;

        let written = decrypt_stream_with(
            &mut src,
            &mut dst,
            None,
            |_| {
                called = true;
                Ok(())
            },
            |_| {},
        )
        .unwrap();

        assert_eq!(written, 0);
        assert!(!called);
        assert!(dst.is_empty());
    }

    #[test]
    fn decrypt_stream_honors_cancellation() {
        let input = vec![1u8; 2 * STORE_AGENT_CHUNK_SIZE];
        let mut src = Cursor::new(input);
        let mut dst = Vec::new();
        let cancel = CancellationToken::new();
        let mut calls = 0usize;

        let err = decrypt_stream_with(
            &mut src,
            &mut dst,
            Some(&cancel),
            |_| {
                calls += 1;
                cancel.cancel();
                Ok(())
            },
            |_| {},
        )
        .unwrap_err();

        assert!(err.to_string().contains("cancelled"));
        assert_eq!(calls, 1);
    }
}
