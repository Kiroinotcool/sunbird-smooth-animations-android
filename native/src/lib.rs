//! Android ARM64 Sunbird native plugin that remakes Discord Phoenix's motion
//! animations using Smooth v0.5.0 spring and easing physics.
//!
//! Hooks the three exported JNI motion entrypoints in `liblibdiscord_wasm_host.so`
//! (`MotionNative.nativeApply`, `MotionNative.nativeExitBegin`, and
//! `MotionInputNative.nativeViewMotion`), which dispatch to both the built-in
//! motion engine and `libapp.so`'s `ld_motion_jni` vtable.

#![cfg_attr(not(target_os = "android"), allow(dead_code))]

mod motion;
mod rewrite;

use std::{
    ffi::c_void,
    slice,
    sync::atomic::{
        AtomicBool,
        AtomicU32,
        AtomicU64,
        Ordering,
    },
};

use motion::{
    Config,
    Speed,
    Style,
};
use serde::Deserialize;

const ABI_VERSION: u32 = 1;
const HOOK_APPLY: u32 = 1 << 0;
const HOOK_EXIT_BEGIN: u32 = 1 << 1;
const HOOK_VIEW_MOTION: u32 = 1 << 2;

pub type Reply = unsafe extern "C" fn(slot: *mut c_void, bytes: *const u8, len: usize);

/// Prefix of Sunbird's `native::Api` (`ABI_VERSION = 1`).
#[repr(C)]
pub struct Api {
    pub version: u32,
    pub context: usize,
    pub log: unsafe extern "C" fn(context: usize, level: u32, text: *const u8, len: usize),
    pub hook: unsafe extern "C" fn(
        context: usize,
        target: *mut c_void,
        detour: *mut c_void,
        original: *mut *mut c_void,
    ) -> i32,
}

static CONFIG_BITS: AtomicU32 = AtomicU32::new(Config::DEFAULT.pack());
static PASSTHROUGH: AtomicBool = AtomicBool::new(false);
static HOOKED_MASK: AtomicU32 = AtomicU32::new(0);
static REWRITTEN_BATCHES: AtomicU64 = AtomicU64::new(0);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigUpdate {
    style: Option<String>,
    speed: Option<String>,
    smooth_springs: Option<bool>,
    springify_timed: Option<bool>,
    smooth_curves: Option<bool>,
}

fn apply_config_json(bytes: &[u8]) -> Result<(), String> {
    let update: ConfigUpdate =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid json: {e}"))?;
    let mut cfg = Config::unpack(CONFIG_BITS.load(Ordering::Relaxed));

    if let Some(style) = update.style.as_deref() {
        cfg.style = match style.to_ascii_lowercase().as_str() {
            "calm" => Style::Calm,
            "springy" => Style::Springy,
            other => return Err(format!("unknown style: {other}")),
        };
    }
    if let Some(speed) = update.speed.as_deref() {
        cfg.speed = match speed.to_ascii_lowercase().as_str() {
            "relaxed" => Speed::Relaxed,
            "normal" => Speed::Normal,
            "snappy" => Speed::Snappy,
            other => return Err(format!("unknown speed: {other}")),
        };
    }
    if let Some(v) = update.smooth_springs {
        cfg.smooth_springs = v;
    }
    if let Some(v) = update.springify_timed {
        cfg.springify_timed = v;
    }
    if let Some(v) = update.smooth_curves {
        cfg.smooth_curves = v;
    }

    CONFIG_BITS.store(cfg.pack(), Ordering::Relaxed);
    Ok(())
}

fn status_json() -> String {
    let cfg = Config::unpack(CONFIG_BITS.load(Ordering::Relaxed));
    let mask = HOOKED_MASK.load(Ordering::Relaxed);
    let style = match cfg.style {
        Style::Springy => "springy",
        Style::Calm => "calm",
    };
    let speed = match cfg.speed {
        Speed::Relaxed => "relaxed",
        Speed::Normal => "normal",
        Speed::Snappy => "snappy",
    };
    format!(
        "{{\"version\":\"0.1.0\",\"platform\":\"android-arm64\",\"hooks\":{{\"apply\":{},\"exitBegin\":{},\"viewMotion\":{}}},\"rewrittenBatches\":{},\"config\":{{\"style\":\"{}\",\"speed\":\"{}\",\"smoothSprings\":{},\"springifyTimed\":{},\"smoothCurves\":{}}}}}",
        (mask & HOOK_APPLY) != 0,
        (mask & HOOK_EXIT_BEGIN) != 0,
        (mask & HOOK_VIEW_MOTION) != 0,
        REWRITTEN_BATCHES.load(Ordering::Relaxed),
        style,
        speed,
        cfg.smooth_springs,
        cfg.springify_timed,
        cfg.smooth_curves,
    )
}

unsafe fn send_reply(reply: Reply, slot: *mut c_void, text: &str) {
    if !slot.is_null() {
        // SAFETY: Sunbird's `call` passes a valid `reply` and `slot`.
        unsafe { reply(slot, text.as_ptr(), text.len()) };
    }
}

/// # Safety
/// Called by Sunbird when loading the library with a valid `Api` pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sunbird_native_init(api: *const Api) -> i32 {
    if api.is_null() {
        return -1;
    }
    // SAFETY: Caller guarantees `api` points to a valid `Api` for the duration of init.
    let api = unsafe { &*api };
    if api.version != ABI_VERSION {
        return -2;
    }
    PASSTHROUGH.store(false, Ordering::Release);
    HOOKED_MASK.store(0, Ordering::Release);
    REWRITTEN_BATCHES.store(0, Ordering::Relaxed);

    #[cfg(target_os = "android")]
    {
        hooks::install(api)
    }
    #[cfg(not(target_os = "android"))]
    {
        let msg = "smooth-animations-android requires Android";
        // SAFETY: `api.log` accepts a valid UTF-8 byte slice.
        unsafe { (api.log)(api.context, 0, msg.as_ptr(), msg.len()) };
        -3
    }
}

/// # Safety
/// Called by Sunbird before detaching hooks on plugin unload or reload.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sunbird_native_unload() {
    PASSTHROUGH.store(true, Ordering::Release);
    HOOKED_MASK.store(0, Ordering::Release);
}

/// # Safety
/// Sunbird `Call` entrypoint invoked from JS (`phoenix.native.call(id, "configure", json)`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn configure(
    arg: *const u8,
    len: usize,
    reply: Reply,
    slot: *mut c_void,
) {
    let bytes = if arg.is_null() || len == 0 {
        &[][..]
    } else {
        // SAFETY: Sunbird guarantees `arg` is readable for `len` bytes.
        unsafe { slice::from_raw_parts(arg, len) }
    };
    let resp = match apply_config_json(bytes) {
        Ok(()) => "ok".to_owned(),
        Err(err) => err,
    };
    // SAFETY: Forwarded from Sunbird's `Call` contract.
    unsafe { send_reply(reply, slot, &resp) };
}

/// # Safety
/// Sunbird `Call` entrypoint invoked from JS (`phoenix.native.call(id, "status")`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn status(
    _arg: *const u8,
    _len: usize,
    reply: Reply,
    slot: *mut c_void,
) {
    let resp = status_json();
    // SAFETY: Forwarded from Sunbird's `Call` contract.
    unsafe { send_reply(reply, slot, &resp) };
}

#[cfg(target_os = "android")]
mod hooks {
    use std::{
        ffi::{
            CStr,
            c_char,
            c_int,
            c_void,
        },
        mem,
        ptr,
        sync::atomic::{
            AtomicPtr,
            Ordering,
        },
    };

    use jni_sys::{
        JNIEnv,
        jclass,
        jint,
        jintArray,
        jlong,
        jsize,
    };

    use super::{
        Api,
        CONFIG_BITS,
        HOOK_APPLY,
        HOOK_EXIT_BEGIN,
        HOOK_VIEW_MOTION,
        HOOKED_MASK,
        PASSTHROUGH,
        REWRITTEN_BATCHES,
    };
    use crate::{
        motion::Config,
        rewrite,
    };

    const MAX_BATCH_WORDS: jsize = 65_536;
    const WASM_HOST_LIB: &[u8] = b"liblibdiscord_wasm_host.so";
    const WASM_HOST_LIB_C: &CStr = c"liblibdiscord_wasm_host.so";

    type NativeApplyFn = unsafe extern "system" fn(*mut JNIEnv, jclass, jlong, jintArray);
    type NativeExitBeginFn =
        unsafe extern "system" fn(*mut JNIEnv, jclass, jlong, jint, jintArray) -> u8;
    type NativeViewMotionFn =
        unsafe extern "system" fn(*mut JNIEnv, jclass, jlong, jint, jintArray);

    static ORIG_APPLY: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
    static ORIG_EXIT_BEGIN: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
    static ORIG_VIEW_MOTION: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

    fn api_log(api: &Api, level: u32, msg: &str) {
        // SAFETY: `api.log` accepts a valid UTF-8 byte slice for the call duration.
        unsafe { (api.log)(api.context, level, msg.as_ptr(), msg.len()) };
    }

    pub fn install(api: &Api) -> i32 {
        let [apply_target, exit_target, view_target] = find_motion_symbols([
            (
                c"Java_com_discord_nativeapp_leyline_motion_MotionNative_nativeApply",
                c"Java_com_discord_nativeapp_motion_MotionNative_nativeApply",
            ),
            (
                c"Java_com_discord_nativeapp_leyline_motion_MotionNative_nativeExitBegin",
                c"Java_com_discord_nativeapp_motion_MotionNative_nativeExitBegin",
            ),
            (
                c"Java_com_discord_nativeapp_leyline_motion_MotionInputNative_nativeViewMotion",
                c"Java_com_discord_nativeapp_motion_MotionInputNative_nativeViewMotion",
            ),
        ]);
        if apply_target.is_null() {
            api_log(
                api,
                0,
                "smooth-animations-android: MotionNative.nativeApply not found in liblibdiscord_wasm_host.so",
            );
            return -10;
        }

        // SAFETY: `apply_target` is the exported JNI function matching `detour_apply`'s ABI,
        // and `ORIG_APPLY` is an aligned `AtomicPtr<c_void>` with `*mut c_void` layout.
        let rc = unsafe {
            (api.hook)(
                api.context,
                apply_target,
                detour_apply as *const () as *mut c_void,
                ORIG_APPLY.as_ptr(),
            )
        };
        if rc != 0 {
            api_log(
                api,
                0,
                "smooth-animations-android: failed to hook MotionNative.nativeApply",
            );
            return -11;
        }

        let mut mask = HOOK_APPLY;
        let mut count = 1u32;

        if !exit_target.is_null() {
            // SAFETY: Matches `MotionNative.nativeExitBegin(JI[I)Z` ABI.
            let rc = unsafe {
                (api.hook)(
                    api.context,
                    exit_target,
                    detour_exit_begin as *const () as *mut c_void,
                    ORIG_EXIT_BEGIN.as_ptr(),
                )
            };
            if rc == 0 {
                mask |= HOOK_EXIT_BEGIN;
                count += 1;
            } else {
                api_log(
                    api,
                    1,
                    "smooth-animations-android: failed to hook MotionNative.nativeExitBegin (continuing)",
                );
            }
        }

        if !view_target.is_null() {
            // SAFETY: Matches `MotionInputNative.nativeViewMotion(JI[I)V` ABI.
            let rc = unsafe {
                (api.hook)(
                    api.context,
                    view_target,
                    detour_view_motion as *const () as *mut c_void,
                    ORIG_VIEW_MOTION.as_ptr(),
                )
            };
            if rc == 0 {
                mask |= HOOK_VIEW_MOTION;
                count += 1;
            } else {
                api_log(
                    api,
                    1,
                    "smooth-animations-android: failed to hook MotionInputNative.nativeViewMotion (continuing)",
                );
            }
        }

        HOOKED_MASK.store(mask, Ordering::Release);
        api_log(
            api,
            2,
            &format!("smooth-animations-android: hooked {count}/3 motion entrypoints"),
        );
        0
    }

    unsafe fn with_rewritten_words<R>(
        env: *mut JNIEnv,
        words: jintArray,
        allow_springify: bool,
        call_orig: impl FnOnce(jintArray) -> R,
    ) -> R {
        if PASSTHROUGH.load(Ordering::Acquire) || env.is_null() || words.is_null() {
            return call_orig(words);
        }
        let cfg = Config::unpack(CONFIG_BITS.load(Ordering::Relaxed));
        if !cfg.any_enabled() {
            return call_orig(words);
        }

        // SAFETY: `env` is the current thread's `JNIEnv` passed by ART, and `words` is a live `int[]`.
        unsafe {
            let v1_6 = &(**env).v1_6;
            if (v1_6.ExceptionCheck)(env) {
                return call_orig(words);
            }
            let len = (v1_6.GetArrayLength)(env, words);
            if len <= 0 || len > MAX_BATCH_WORDS {
                return call_orig(words);
            }
            let mut buf = vec![0i32; len as usize];
            (v1_6.GetIntArrayRegion)(env, words, 0, len, buf.as_mut_ptr());
            if (v1_6.ExceptionCheck)(env) {
                (v1_6.ExceptionClear)(env);
                return call_orig(words);
            }

            let Some(rewritten) = rewrite::rewrite_stream(&buf, cfg, allow_springify) else {
                return call_orig(words);
            };
            let Ok(new_len) = jsize::try_from(rewritten.len()) else {
                return call_orig(words);
            };
            let replaced = (v1_6.NewIntArray)(env, new_len);
            if replaced.is_null() {
                (v1_6.ExceptionClear)(env);
                return call_orig(words);
            }
            (v1_6.SetIntArrayRegion)(env, replaced, 0, new_len, rewritten.as_ptr());
            if (v1_6.ExceptionCheck)(env) {
                (v1_6.ExceptionClear)(env);
                (v1_6.DeleteLocalRef)(env, replaced);
                return call_orig(words);
            }

            REWRITTEN_BATCHES.fetch_add(1, Ordering::Relaxed);
            let result = call_orig(replaced);
            (v1_6.DeleteLocalRef)(env, replaced);
            result
        }
    }

    unsafe extern "system" fn detour_apply(
        env: *mut JNIEnv,
        cls: jclass,
        engine: jlong,
        words: jintArray,
    ) {
        let orig_ptr = ORIG_APPLY.load(Ordering::Acquire);
        if orig_ptr.is_null() {
            return;
        }
        // SAFETY: `ORIG_APPLY` was populated by Sunbird's `Api::hook` with the trampoline.
        let orig: NativeApplyFn = unsafe { mem::transmute(orig_ptr) };
        unsafe {
            with_rewritten_words(env, words, true, |arr| orig(env, cls, engine, arr));
        }
    }

    unsafe extern "system" fn detour_exit_begin(
        env: *mut JNIEnv,
        cls: jclass,
        engine: jlong,
        view_id: jint,
        words: jintArray,
    ) -> u8 {
        let orig_ptr = ORIG_EXIT_BEGIN.load(Ordering::Acquire);
        if orig_ptr.is_null() {
            return 0;
        }
        // SAFETY: `ORIG_EXIT_BEGIN` was populated by Sunbird's `Api::hook` with the trampoline.
        let orig: NativeExitBeginFn = unsafe { mem::transmute(orig_ptr) };
        unsafe {
            with_rewritten_words(env, words, false, |arr| {
                orig(env, cls, engine, view_id, arr)
            })
        }
    }

    unsafe extern "system" fn detour_view_motion(
        env: *mut JNIEnv,
        cls: jclass,
        engine: jlong,
        view_id: jint,
        words: jintArray,
    ) {
        let orig_ptr = ORIG_VIEW_MOTION.load(Ordering::Acquire);
        if orig_ptr.is_null() {
            return;
        }
        // SAFETY: `ORIG_VIEW_MOTION` was populated by Sunbird's `Api::hook` with the trampoline.
        let orig: NativeViewMotionFn = unsafe { mem::transmute(orig_ptr) };
        unsafe {
            with_rewritten_words(env, words, true, |arr| {
                orig(env, cls, engine, view_id, arr)
            });
        }
    }

    /// Resolves all motion exports in `liblibdiscord_wasm_host.so` in one pass, first
    /// via `RTLD_NOLOAD` and falling back to a single `dl_iterate_phdr` ELF hash scan.
    fn find_motion_symbols<const N: usize>(pairs: [(&CStr, &CStr); N]) -> [*mut c_void; N] {
        let mut found = [ptr::null_mut(); N];
        // SAFETY: `RTLD_NOLOAD` inspects already-loaded libraries without loading new ones.
        unsafe {
            let handle = libc::dlopen(
                WASM_HOST_LIB_C.as_ptr(),
                libc::RTLD_NOW | libc::RTLD_NOLOAD,
            );
            if !handle.is_null() {
                for (slot, (primary, fallback)) in found.iter_mut().zip(pairs) {
                    let sym = libc::dlsym(handle, primary.as_ptr());
                    *slot = if sym.is_null() {
                        libc::dlsym(handle, fallback.as_ptr())
                    } else {
                        sym
                    };
                }
                libc::dlclose(handle);
            }
        }
        if found.iter().all(|p| !p.is_null()) {
            return found;
        }

        struct Search<'a, const N: usize> {
            pairs: [(&'a CStr, &'a CStr); N],
            found: [*mut c_void; N],
        }

        unsafe extern "C" fn visit<const N: usize>(
            info: *mut libc::dl_phdr_info,
            _size: usize,
            out: *mut c_void,
        ) -> c_int {
            // SAFETY: Loader passes a valid `dl_phdr_info`, and `out` is `Search` below.
            let (info, search) = unsafe { (&*info, &mut *out.cast::<Search<'_, N>>()) };
            if info.dlpi_name.is_null() {
                return 0;
            }
            // SAFETY: `dlpi_name` is NUL-terminated when non-null.
            let path = unsafe { CStr::from_ptr(info.dlpi_name) }.to_bytes();
            let matched = path == WASM_HOST_LIB
                || path
                    .strip_suffix(WASM_HOST_LIB)
                    .is_some_and(|prefix| prefix.ends_with(b"/"));
            if !matched {
                return 0;
            }
            // SAFETY: Matched library is mapped for the process lifetime.
            unsafe { resolve_dynamic_symbols(info, &search.pairs, &mut search.found) };
            c_int::from(search.found.iter().all(|p| !p.is_null()))
        }

        let mut search = Search { pairs, found };
        // SAFETY: `visit` only writes to `search`.
        unsafe { libc::dl_iterate_phdr(Some(visit::<N>), (&raw mut search).cast()) };
        search.found
    }

    #[repr(C)]
    struct ElfSym {
        name: u32,
        _info: u8,
        _other: u8,
        shndx: u16,
        value: usize,
        _size: u64,
    }

    unsafe fn resolve_dynamic_symbols(
        info: &libc::dl_phdr_info,
        pairs: &[(&CStr, &CStr)],
        found: &mut [*mut c_void],
    ) {
        const DT_NULL: isize = 0;
        const DT_HASH: isize = 4;
        const DT_STRTAB: isize = 5;
        const DT_SYMTAB: isize = 6;
        const DT_GNU_HASH: isize = 0x6FFF_FEF5;

        let Ok(bias) = usize::try_from(info.dlpi_addr) else {
            return;
        };
        if info.dlpi_phdr.is_null() {
            return;
        }
        // SAFETY: Loader guarantees `dlpi_phnum` headers at `dlpi_phdr`.
        let headers =
            unsafe { std::slice::from_raw_parts(info.dlpi_phdr, usize::from(info.dlpi_phnum)) };
        let Some(dynamic) = headers.iter().find(|h| h.p_type == libc::PT_DYNAMIC) else {
            return;
        };
        let Ok(dyn_vaddr) = usize::try_from(dynamic.p_vaddr) else {
            return;
        };
        let Some(dyn_addr) = bias.checked_add(dyn_vaddr) else {
            return;
        };

        let (mut sysv, mut gnu, mut strings, mut symbols) = (0usize, 0usize, 0usize, 0usize);
        let mut entry = dyn_addr as *const [usize; 2];
        loop {
            // SAFETY: `PT_DYNAMIC` is mapped and terminated by `DT_NULL`.
            let [tag, value] = unsafe { entry.read() };
            match tag.cast_signed() {
                DT_NULL => break,
                DT_HASH => sysv = bias.wrapping_add(value),
                DT_GNU_HASH => gnu = bias.wrapping_add(value),
                DT_STRTAB => strings = bias.wrapping_add(value),
                DT_SYMTAB => symbols = bias.wrapping_add(value),
                _ => {}
            }
            // SAFETY: Another entry follows a non-`DT_NULL` entry.
            entry = unsafe { entry.add(1) };
        }
        if strings == 0 || symbols == 0 {
            return;
        }

        let lookup = |name: &[u8]| -> Option<usize> {
            let defined = |index: u32| {
                // SAFETY: Hash table indices point into the module's mapped symbol and string tables.
                let (sym, sym_name) = unsafe {
                    let sym = &*(symbols as *const ElfSym).add(index as usize);
                    (
                        sym,
                        CStr::from_ptr((strings + sym.name as usize) as *const c_char),
                    )
                };
                (sym.shndx != 0 && sym.value != 0 && sym_name.to_bytes() == name)
                    .then(|| bias.wrapping_add(sym.value))
            };

            if gnu != 0 {
                let hash = name
                    .iter()
                    .fold(5381u32, |h, &b| h.wrapping_mul(33).wrapping_add(u32::from(b)));
                let table = gnu as *const u32;
                // SAFETY: Standard GNU hash header followed by bloom words, buckets, and chains.
                unsafe {
                    let (nbuckets, symoffset, bloom_size) = (*table, *table.add(1), *table.add(2));
                    if nbuckets != 0 {
                        let buckets = table.add(4 + bloom_size as usize * (size_of::<usize>() / 4));
                        let chains = buckets.add(nbuckets as usize);
                        let mut index = *buckets.add((hash % nbuckets) as usize);
                        if index >= symoffset {
                            loop {
                                let chain = *chains.add((index - symoffset) as usize);
                                if (chain | 1) == (hash | 1)
                                    && let Some(addr) = defined(index)
                                {
                                    return Some(addr);
                                }
                                if (chain & 1) != 0 {
                                    break;
                                }
                                index += 1;
                            }
                        }
                    }
                }
            }

            if sysv != 0 {
                let hash = name.iter().fold(0u32, |h, &b| {
                    let h = (h << 4).wrapping_add(u32::from(b));
                    (h ^ ((h & 0xF000_0000) >> 24)) & 0x0FFF_FFFF
                });
                let table = sysv as *const u32;
                // SAFETY: Standard SysV hash table: nbuckets, nchains, buckets, chains.
                unsafe {
                    let (nbuckets, nchains) = (*table, *table.add(1));
                    if nbuckets != 0 {
                        let chains = table.add(2 + nbuckets as usize);
                        let mut index = *table.add(2 + (hash % nbuckets) as usize);
                        while index != 0 && index < nchains {
                            if let Some(addr) = defined(index) {
                                return Some(addr);
                            }
                            index = *chains.add(index as usize);
                        }
                    }
                }
            }
            None
        };

        for (slot, (primary, fallback)) in found.iter_mut().zip(pairs) {
            if slot.is_null()
                && let Some(addr) = lookup(primary.to_bytes()).or_else(|| lookup(fallback.to_bytes()))
            {
                *slot = addr as *mut c_void;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configure_parses_partial_and_rejects_bad_input() {
        CONFIG_BITS.store(Config::default().pack(), Ordering::Relaxed);
        apply_config_json(br#"{"style":"calm","speed":"Snappy","springifyTimed":false}"#).unwrap();
        let cfg = Config::unpack(CONFIG_BITS.load(Ordering::Relaxed));
        assert_eq!(cfg.style, Style::Calm);
        assert_eq!(cfg.speed, Speed::Snappy);
        assert!(!cfg.springify_timed);
        assert!(cfg.smooth_springs && cfg.smooth_curves);

        assert!(apply_config_json(br#"{"style":"bouncy"}"#).is_err());
        assert!(apply_config_json(b"not json").is_err());
        assert!(status_json().contains("\"platform\":\"android-arm64\""));
    }
}
