//! Runtime-loaded `libpulse` / `libpulse-simple` backend for Linux audio device enumeration
//! and device-targeted playback/recording (PipeWire-Pulse & PulseAudio).
//!
//! Uses POSIX `dlopen` (`libpulse.so.0` / `libpulse-simple.so.0`, guaranteed present in
//! `org.gnome.Platform` and standard Linux desktops) so Deskphone requires no extra Cargo
//! crates or `libpulse-dev` build headers, avoids shelling out to `pactl`/`paplay`/`pw-play`,
//! and honors user-selected headset/microphone/ringtone devices inside Flatpak sandboxes.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use super::audio_device::AudioDeviceInfo;

const PA_SAMPLE_S16LE: c_int = 3;
const PA_STREAM_PLAYBACK: c_int = 1;
const PA_STREAM_RECORD: c_int = 2;

const PA_CONTEXT_READY: c_int = 4;
const PA_CONTEXT_FAILED: c_int = 5;
const PA_CONTEXT_TERMINATED: c_int = 6;

const PA_OPERATION_RUNNING: c_int = 0;

#[repr(C)]
struct PaSampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct PaBufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

/// Prefix of `pa_sink_info` and `pa_source_info` (ABI-stable across all PulseAudio releases).
#[repr(C)]
struct PaDeviceInfoPrefix {
    name: *const c_char,
    index: u32,
    description: *const c_char,
}

type PaMainloop = c_void;
type PaMainloopApi = c_void;
type PaContext = c_void;
type PaOperation = c_void;
type PaSimple = c_void;

type PaInfoListCb = unsafe extern "C" fn(
    c: *mut PaContext,
    info: *const PaDeviceInfoPrefix,
    eol: c_int,
    userdata: *mut c_void,
);

type FnMainloopNew = unsafe extern "C" fn() -> *mut PaMainloop;
type FnMainloopFree = unsafe extern "C" fn(m: *mut PaMainloop);
type FnMainloopGetApi = unsafe extern "C" fn(m: *mut PaMainloop) -> *mut PaMainloopApi;
type FnMainloopIterate =
    unsafe extern "C" fn(m: *mut PaMainloop, block: c_int, retval: *mut c_int) -> c_int;
type FnContextNew =
    unsafe extern "C" fn(mainloop: *mut PaMainloopApi, name: *const c_char) -> *mut PaContext;
type FnContextConnect = unsafe extern "C" fn(
    c: *mut PaContext,
    server: *const c_char,
    flags: c_int,
    api: *const c_void,
) -> c_int;
type FnContextDisconnect = unsafe extern "C" fn(c: *mut PaContext);
type FnContextUnref = unsafe extern "C" fn(c: *mut PaContext);
type FnContextGetState = unsafe extern "C" fn(c: *const PaContext) -> c_int;
type FnContextGetInfoList = unsafe extern "C" fn(
    c: *mut PaContext,
    cb: PaInfoListCb,
    userdata: *mut c_void,
) -> *mut PaOperation;
type FnOperationGetState = unsafe extern "C" fn(o: *const PaOperation) -> c_int;
type FnOperationUnref = unsafe extern "C" fn(o: *mut PaOperation);

struct PulseIntrospectApi {
    _handle: usize,
    mainloop_new: FnMainloopNew,
    mainloop_free: FnMainloopFree,
    mainloop_get_api: FnMainloopGetApi,
    mainloop_iterate: FnMainloopIterate,
    context_new: FnContextNew,
    context_connect: FnContextConnect,
    context_disconnect: FnContextDisconnect,
    context_unref: FnContextUnref,
    context_get_state: FnContextGetState,
    context_get_sink_info_list: FnContextGetInfoList,
    context_get_source_info_list: FnContextGetInfoList,
    operation_get_state: FnOperationGetState,
    operation_unref: FnOperationUnref,
}

type FnSimpleNew = unsafe extern "C" fn(
    server: *const c_char,
    name: *const c_char,
    dir: c_int,
    dev: *const c_char,
    stream_name: *const c_char,
    ss: *const PaSampleSpec,
    map: *const c_void,
    attr: *const PaBufferAttr,
    error: *mut c_int,
) -> *mut PaSimple;
type FnSimpleFree = unsafe extern "C" fn(s: *mut PaSimple);
type FnSimpleWrite =
    unsafe extern "C" fn(s: *mut PaSimple, data: *const c_void, bytes: usize, error: *mut c_int) -> c_int;
type FnSimpleRead =
    unsafe extern "C" fn(s: *mut PaSimple, data: *mut c_void, bytes: usize, error: *mut c_int) -> c_int;
type FnSimpleDrain = unsafe extern "C" fn(s: *mut PaSimple, error: *mut c_int) -> c_int;

struct PulseSimpleApi {
    _handle: usize,
    simple_new: FnSimpleNew,
    simple_free: FnSimpleFree,
    simple_write: FnSimpleWrite,
    simple_read: FnSimpleRead,
    simple_drain: FnSimpleDrain,
}

#[cfg(unix)]
mod dl {
    use std::ffi::{c_char, c_int, c_void};

    pub const RTLD_LAZY: c_int = 1;
    #[cfg(target_os = "linux")]
    pub const RTLD_LOCAL: c_int = 0;
    #[cfg(not(target_os = "linux"))]
    pub const RTLD_LOCAL: c_int = 4;

    extern "C" {
        pub fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        pub fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }
}

static PULSE_API: OnceLock<Option<PulseIntrospectApi>> = OnceLock::new();
static PULSE_SIMPLE_API: OnceLock<Option<PulseSimpleApi>> = OnceLock::new();

#[cfg(unix)]
unsafe fn load_sym<T>(handle: *mut c_void, name: &CStr) -> Option<T> {
    let p = dl::dlsym(handle, name.as_ptr());
    if p.is_null() {
        None
    } else {
        Some(std::mem::transmute_copy(&p))
    }
}

fn pulse_api() -> Option<&'static PulseIntrospectApi> {
    PULSE_API
        .get_or_init(|| {
            #[cfg(unix)]
            {
                let candidates: &[&CStr] = &[c"libpulse.so.0", c"libpulse.so"];
                let mut handle = ptr::null_mut();
                for name in candidates {
                    let h = unsafe { dl::dlopen(name.as_ptr(), dl::RTLD_LAZY | dl::RTLD_LOCAL) };
                    if !h.is_null() {
                        handle = h;
                        break;
                    }
                }
                if handle.is_null() {
                    return None;
                }
                unsafe {
                    Some(PulseIntrospectApi {
                        _handle: handle as usize,
                        mainloop_new: load_sym(handle, c"pa_mainloop_new")?,
                        mainloop_free: load_sym(handle, c"pa_mainloop_free")?,
                        mainloop_get_api: load_sym(handle, c"pa_mainloop_get_api")?,
                        mainloop_iterate: load_sym(handle, c"pa_mainloop_iterate")?,
                        context_new: load_sym(handle, c"pa_context_new")?,
                        context_connect: load_sym(handle, c"pa_context_connect")?,
                        context_disconnect: load_sym(handle, c"pa_context_disconnect")?,
                        context_unref: load_sym(handle, c"pa_context_unref")?,
                        context_get_state: load_sym(handle, c"pa_context_get_state")?,
                        context_get_sink_info_list: load_sym(handle, c"pa_context_get_sink_info_list")?,
                        context_get_source_info_list: load_sym(handle, c"pa_context_get_source_info_list")?,
                        operation_get_state: load_sym(handle, c"pa_operation_get_state")?,
                        operation_unref: load_sym(handle, c"pa_operation_unref")?,
                    })
                }
            }
            #[cfg(not(unix))]
            {
                None
            }
        })
        .as_ref()
}

fn pulse_simple_api() -> Option<&'static PulseSimpleApi> {
    PULSE_SIMPLE_API
        .get_or_init(|| {
            #[cfg(unix)]
            {
                let candidates: &[&CStr] = &[c"libpulse-simple.so.0", c"libpulse-simple.so"];
                let mut handle = ptr::null_mut();
                for name in candidates {
                    let h = unsafe { dl::dlopen(name.as_ptr(), dl::RTLD_LAZY | dl::RTLD_LOCAL) };
                    if !h.is_null() {
                        handle = h;
                        break;
                    }
                }
                if handle.is_null() {
                    return None;
                }
                unsafe {
                    Some(PulseSimpleApi {
                        _handle: handle as usize,
                        simple_new: load_sym(handle, c"pa_simple_new")?,
                        simple_free: load_sym(handle, c"pa_simple_free")?,
                        simple_write: load_sym(handle, c"pa_simple_write")?,
                        simple_read: load_sym(handle, c"pa_simple_read")?,
                        simple_drain: load_sym(handle, c"pa_simple_drain")?,
                    })
                }
            }
            #[cfg(not(unix))]
            {
                None
            }
        })
        .as_ref()
}

struct EnumState {
    devices: Vec<AudioDeviceInfo>,
    is_input: bool,
    done: bool,
}

unsafe extern "C" fn device_info_cb(
    _c: *mut PaContext,
    info: *const PaDeviceInfoPrefix,
    eol: c_int,
    userdata: *mut c_void,
) {
    if userdata.is_null() {
        return;
    }
    let state = &mut *(userdata as *mut EnumState);
    if eol != 0 || info.is_null() {
        state.done = true;
        return;
    }
    let rec = &*info;
    if rec.name.is_null() {
        return;
    }
    let name = CStr::from_ptr(rec.name).to_string_lossy().trim().to_string();
    if name.is_empty() || name.starts_with("raop_sink.") {
        return;
    }
    if state.is_input && name.ends_with(".monitor") {
        return;
    }
    let description = if !rec.description.is_null() {
        let d = CStr::from_ptr(rec.description).to_string_lossy().trim().to_string();
        if d.is_empty() {
            name.clone()
        } else {
            d
        }
    } else {
        name.clone()
    };
    state.devices.push(AudioDeviceInfo {
        id: name,
        description,
    });
}

fn enumerate_devices(is_input: bool) -> Option<Vec<AudioDeviceInfo>> {
    let api = pulse_api()?;
    unsafe {
        let ml = (api.mainloop_new)();
        if ml.is_null() {
            return None;
        }
        let ml_api = (api.mainloop_get_api)(ml);
        let ctx = (api.context_new)(ml_api, c"Deskphone".as_ptr());
        if ctx.is_null() {
            (api.mainloop_free)(ml);
            return None;
        }

        if (api.context_connect)(ctx, ptr::null(), 0, ptr::null()) < 0 {
            (api.context_unref)(ctx);
            (api.mainloop_free)(ml);
            return None;
        }

        let deadline = Instant::now() + Duration::from_millis(1200);
        let mut ready = false;
        while Instant::now() < deadline {
            (api.mainloop_iterate)(ml, 0, ptr::null_mut());
            let st = (api.context_get_state)(ctx);
            if st == PA_CONTEXT_READY {
                ready = true;
                break;
            }
            if st == PA_CONTEXT_FAILED || st == PA_CONTEXT_TERMINATED {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        let mut result = None;
        if ready {
            let mut state = EnumState {
                devices: Vec::new(),
                is_input,
                done: false,
            };
            let op = if is_input {
                (api.context_get_source_info_list)(
                    ctx,
                    device_info_cb,
                    &mut state as *mut EnumState as *mut c_void,
                )
            } else {
                (api.context_get_sink_info_list)(
                    ctx,
                    device_info_cb,
                    &mut state as *mut EnumState as *mut c_void,
                )
            };

            if !op.is_null() {
                while !state.done && Instant::now() < deadline {
                    (api.mainloop_iterate)(ml, 0, ptr::null_mut());
                    if (api.operation_get_state)(op) != PA_OPERATION_RUNNING {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                (api.operation_unref)(op);
                if state.done {
                    result = Some(state.devices);
                }
            }
        }

        (api.context_disconnect)(ctx);
        (api.context_unref)(ctx);
        (api.mainloop_free)(ml);
        result
    }
}

/// Lists PulseAudio / PipeWire-Pulse output sinks directly via `libpulse.so.0`.
pub fn list_sinks() -> Option<Vec<AudioDeviceInfo>> {
    enumerate_devices(false)
}

/// Lists PulseAudio / PipeWire-Pulse input sources directly via `libpulse.so.0`.
pub fn list_sources() -> Option<Vec<AudioDeviceInfo>> {
    enumerate_devices(true)
}

/// Owned synchronous mono `S16LE` PulseAudio / PipeWire-Pulse stream targeting a specific device.
pub struct PulseSimpleStream {
    api: &'static PulseSimpleApi,
    raw: *mut PaSimple,
}

// SAFETY: `pa_simple*` is exclusively owned by `PulseSimpleStream` and moved to one worker thread.
unsafe impl Send for PulseSimpleStream {}

impl PulseSimpleStream {
    pub fn open_playback(
        device: Option<&str>,
        stream_name: &str,
        sample_rate: u32,
        low_latency: bool,
    ) -> Option<Self> {
        let api = pulse_simple_api()?;
        let dev_c = device
            .map(str::trim)
            .filter(|d| !d.is_empty() && *d != "default")
            .and_then(|d| CString::new(d).ok());
        let stream_c = CString::new(stream_name).ok()?;
        let ss = PaSampleSpec {
            format: PA_SAMPLE_S16LE,
            rate: sample_rate,
            channels: 1,
        };
        // 20 ms frame in bytes for mono S16LE
        let frame_bytes = ((sample_rate / 50).max(160) * 2) as u32;
        let attr = PaBufferAttr {
            maxlength: u32::MAX,
            tlength: frame_bytes * 2,
            prebuf: u32::MAX,
            minreq: frame_bytes,
            fragsize: u32::MAX,
        };
        let attr_ptr = if low_latency { &attr as *const PaBufferAttr } else { ptr::null() };
        let mut err: c_int = 0;
        let raw = unsafe {
            (api.simple_new)(
                ptr::null(),
                c"Deskphone".as_ptr(),
                PA_STREAM_PLAYBACK,
                dev_c.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                stream_c.as_ptr(),
                &ss,
                ptr::null(),
                attr_ptr,
                &mut err,
            )
        };
        if raw.is_null() {
            None
        } else {
            Some(Self { api, raw })
        }
    }

    pub fn open_record(
        device: Option<&str>,
        stream_name: &str,
        sample_rate: u32,
    ) -> Option<Self> {
        let api = pulse_simple_api()?;
        let dev_c = device
            .map(str::trim)
            .filter(|d| !d.is_empty() && *d != "default")
            .and_then(|d| CString::new(d).ok());
        let stream_c = CString::new(stream_name).ok()?;
        let ss = PaSampleSpec {
            format: PA_SAMPLE_S16LE,
            rate: sample_rate,
            channels: 1,
        };
        let frag_bytes = ((sample_rate / 50).max(160) * 2) as u32;
        let attr = PaBufferAttr {
            maxlength: u32::MAX,
            tlength: u32::MAX,
            prebuf: u32::MAX,
            minreq: u32::MAX,
            fragsize: frag_bytes,
        };
        let mut err: c_int = 0;
        let raw = unsafe {
            (api.simple_new)(
                ptr::null(),
                c"Deskphone".as_ptr(),
                PA_STREAM_RECORD,
                dev_c.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                stream_c.as_ptr(),
                &ss,
                ptr::null(),
                &attr,
                &mut err,
            )
        };
        if raw.is_null() {
            None
        } else {
            Some(Self { api, raw })
        }
    }

    pub fn write_i16(&self, samples: &[i16]) -> bool {
        if samples.is_empty() {
            return true;
        }
        let mut err: c_int = 0;
        let rc = unsafe {
            (self.api.simple_write)(
                self.raw,
                samples.as_ptr() as *const c_void,
                std::mem::size_of_val(samples),
                &mut err,
            )
        };
        rc >= 0
    }

    pub fn read_i16(&self, samples: &mut [i16]) -> bool {
        if samples.is_empty() {
            return true;
        }
        let mut err: c_int = 0;
        let rc = unsafe {
            (self.api.simple_read)(
                self.raw,
                samples.as_mut_ptr() as *mut c_void,
                std::mem::size_of_val(samples),
                &mut err,
            )
        };
        rc >= 0
    }

    pub fn drain(&self) {
        let mut err: c_int = 0;
        unsafe {
            let _ = (self.api.simple_drain)(self.raw, &mut err);
        }
    }
}

impl Drop for PulseSimpleStream {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                (self.api.simple_free)(self.raw);
            }
            self.raw = ptr::null_mut();
        }
    }
}
