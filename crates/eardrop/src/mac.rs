//! macOS, straight on Core Audio (no Swift, no extra crates).
//!
//! - A meeting is another app recording from an input: Core Audio's process objects (macOS 14.4+).
//! - The microphone is the default input device, read with an IOProc.
//! - The call is a process tap on everything playing (macOS 14.2+), read through a private
//!   aggregate device. macOS files it under Privacy & Security → "Screen & System Audio
//!   Recording" → System Audio Recording Only: no screen is ever captured.
//!
//! Each stream's IOProc runs on Core Audio's real-time thread and only hands the samples, made
//! mono, to a writer thread (see `capture::WavWriter`).

#![allow(non_upper_case_globals)]

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, anyhow, bail};

use crate::capture::WavWriter;

type OSStatus = i32;
type ObjectId = u32;
type CfRef = *const c_void;
type Id = *mut c_void;

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

#[repr(C)]
struct AudioBuffer {
    channels: u32,
    bytes: u32,
    data: *mut c_void,
}

#[repr(C)]
struct AudioBufferList {
    count: u32,
    buffers: [AudioBuffer; 1],
}

#[repr(C)]
#[derive(Default)]
struct StreamFormat {
    rate: f64,
    format_id: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

const fn code(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

const SYSTEM: ObjectId = 1;
const UNKNOWN: ObjectId = 0;
const GLOBAL: u32 = code(b"glob");
const PROCESS_LIST: u32 = code(b"prs#");
const PROCESS_RUNNING_INPUT: u32 = code(b"piri");
const PROCESS_PID: u32 = code(b"ppid");
const DEFAULT_INPUT: u32 = code(b"dIn ");
const DEFAULT_SYSTEM_OUTPUT: u32 = code(b"sOut");
const DEVICE_UID: u32 = code(b"uid ");
const NOMINAL_RATE: u32 = code(b"nsrt");
const TAP_UID: u32 = code(b"tuid");
const TAP_FORMAT: u32 = code(b"tfmt");
const RUN_LOOP: u32 = code(b"rnlp");
const LINEAR_PCM: u32 = code(b"lpcm");
const FLAG_FLOAT: u32 = 1;
const UTF8: u32 = 0x0800_0100;

type IoProc = unsafe extern "C" fn(ObjectId, *const c_void, *const AudioBufferList, *const c_void, *mut AudioBufferList, *const c_void, *mut c_void) -> OSStatus;
type CreateTap = unsafe extern "C" fn(Id, *mut ObjectId) -> OSStatus;
type DestroyTap = unsafe extern "C" fn(ObjectId) -> OSStatus;

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyDataSize(obj: ObjectId, addr: *const Address, qsize: u32, q: *const c_void, size: *mut u32) -> OSStatus;
    fn AudioObjectGetPropertyData(obj: ObjectId, addr: *const Address, qsize: u32, q: *const c_void, size: *mut u32, data: *mut c_void) -> OSStatus;
    fn AudioObjectSetPropertyData(obj: ObjectId, addr: *const Address, qsize: u32, q: *const c_void, size: u32, data: *const c_void) -> OSStatus;
    fn AudioHardwareCreateAggregateDevice(desc: CfRef, out: *mut ObjectId) -> OSStatus;
    fn AudioHardwareDestroyAggregateDevice(dev: ObjectId) -> OSStatus;
    fn AudioDeviceCreateIOProcID(dev: ObjectId, proc_: IoProc, client: *mut c_void, out: *mut *mut c_void) -> OSStatus;
    fn AudioDeviceDestroyIOProcID(dev: ObjectId, id: *mut c_void) -> OSStatus;
    fn AudioDeviceStart(dev: ObjectId, id: *mut c_void) -> OSStatus;
    fn AudioDeviceStop(dev: ObjectId, id: *mut c_void) -> OSStatus;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: CfRef;
    static kCFBooleanFalse: CfRef;
    static kCFTypeDictionaryKeyCallBacks: [u8; 0];
    static kCFTypeDictionaryValueCallBacks: [u8; 0];
    static kCFTypeArrayCallBacks: [u8; 0];
    fn CFStringCreateWithCString(alloc: CfRef, s: *const c_char, encoding: u32) -> CfRef;
    fn CFStringGetCString(s: CfRef, buf: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFDictionaryCreate(alloc: CfRef, keys: *const CfRef, values: *const CfRef, n: isize, kcb: *const c_void, vcb: *const c_void) -> CfRef;
    fn CFArrayCreate(alloc: CfRef, values: *const CfRef, n: isize, cb: *const c_void) -> CfRef;
    fn CFRelease(cf: CfRef);
}

// CATapDescription and NSArray: Objective-C classes in CoreAudio and Foundation.
#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend();
    fn objc_release(obj: Id);
}

/// `[obj sel]` returning an object.
unsafe fn send(obj: Id, sel: &CStr) -> Id {
    let f: unsafe extern "C" fn(Id, *const c_void) -> Id = unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
    unsafe { f(obj, sel_registerName(sel.as_ptr())) }
}

/// `[obj sel:arg]` returning an object.
unsafe fn send_obj(obj: Id, sel: &CStr, arg: Id) -> Id {
    let f: unsafe extern "C" fn(Id, *const c_void, Id) -> Id = unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
    unsafe { f(obj, sel_registerName(sel.as_ptr()), arg) }
}

/// `[obj sel:YES/NO]`.
unsafe fn send_bool(obj: Id, sel: &CStr, arg: bool) {
    let f: unsafe extern "C" fn(Id, *const c_void, bool) = unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
    unsafe { f(obj, sel_registerName(sel.as_ptr()), arg) }
}

/// A Core Foundation object we own.
struct Cf(CfRef);

impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

fn cf_str(s: &str) -> Cf {
    let c = CString::new(s).unwrap_or_default();
    Cf(unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) })
}

fn cf_dict(pairs: &[(&str, CfRef)]) -> Cf {
    let keys: Vec<Cf> = pairs.iter().map(|(k, _)| cf_str(k)).collect();
    let key_refs: Vec<CfRef> = keys.iter().map(|k| k.0).collect();
    let values: Vec<CfRef> = pairs.iter().map(|(_, v)| *v).collect();
    Cf(unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            key_refs.as_ptr(),
            values.as_ptr(),
            pairs.len() as isize,
            (&raw const kCFTypeDictionaryKeyCallBacks).cast(),
            (&raw const kCFTypeDictionaryValueCallBacks).cast(),
        )
    })
}

fn cf_array(items: &[CfRef]) -> Cf {
    Cf(unsafe { CFArrayCreate(std::ptr::null(), items.as_ptr(), items.len() as isize, (&raw const kCFTypeArrayCallBacks).cast()) })
}

fn string_of(s: CfRef) -> String {
    let mut buf = [0 as c_char; 512];
    if s.is_null() || unsafe { CFStringGetCString(s, buf.as_mut_ptr(), buf.len() as isize, UTF8) } == 0 {
        return String::new();
    }
    unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned()
}

fn addr(selector: u32) -> Address {
    Address { selector, scope: GLOBAL, element: 0 }
}

fn check(status: OSStatus, what: &str) -> Result<()> {
    if status == 0 { Ok(()) } else { bail!("{what}: OSStatus {status} ({})", fourcc(status)) }
}

/// Core Audio's errors are mostly four letters ('!dev', 'who?').
fn fourcc(status: OSStatus) -> String {
    let b = status.to_be_bytes();
    if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') { String::from_utf8_lossy(&b).into_owned() } else { status.to_string() }
}

fn get<T: Default>(obj: ObjectId, selector: u32) -> Result<T> {
    let mut value = T::default();
    let mut size = size_of::<T>() as u32;
    let status = unsafe { AudioObjectGetPropertyData(obj, &addr(selector), 0, std::ptr::null(), &mut size, (&raw mut value).cast()) };
    check(status, "reading an audio property").map(|()| value)
}

/// A property holding a CFString (a UID): ours to release.
fn get_string(obj: ObjectId, selector: u32) -> Result<String> {
    let mut s: CfRef = std::ptr::null();
    let mut size = size_of::<CfRef>() as u32;
    let status = unsafe { AudioObjectGetPropertyData(obj, &addr(selector), 0, std::ptr::null(), &mut size, (&raw mut s).cast()) };
    check(status, "reading an audio property")?;
    let s = Cf(s);
    Ok(string_of(s.0))
}

fn get_ids(obj: ObjectId, selector: u32) -> Result<Vec<ObjectId>> {
    let a = addr(selector);
    let mut size = 0u32;
    check(unsafe { AudioObjectGetPropertyDataSize(obj, &a, 0, std::ptr::null(), &mut size) }, "listing audio objects")?;
    let mut ids = vec![0 as ObjectId; size as usize / size_of::<ObjectId>()];
    check(unsafe { AudioObjectGetPropertyData(obj, &a, 0, std::ptr::null(), &mut size, ids.as_mut_ptr().cast()) }, "listing audio objects")?;
    ids.truncate(size as usize / size_of::<ObjectId>());
    Ok(ids)
}

/// Core Audio runs its own notification thread instead of wanting a run loop we don't have.
fn no_run_loop() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let none: CfRef = std::ptr::null();
        unsafe { AudioObjectSetPropertyData(SYSTEM, &addr(RUN_LOOP), 0, std::ptr::null(), size_of::<CfRef>() as u32, (&raw const none).cast()) };
    });
}

/// The processes recording from an input now, as (pid, executable path), leaving out this one.
/// `None` when Core Audio can't say (before macOS 14.4).
pub fn mic_processes() -> Option<Vec<(i32, String)>> {
    no_run_loop();
    let me = std::process::id() as i32;
    let mut out = Vec::new();
    for p in get_ids(SYSTEM, PROCESS_LIST).ok()? {
        if get::<u32>(p, PROCESS_RUNNING_INPUT).unwrap_or(0) == 0 {
            continue;
        }
        let pid: i32 = get(p, PROCESS_PID).unwrap_or(0);
        if pid > 0 && pid != me {
            out.push((pid, pid_path(pid)));
        }
    }
    Some(out)
}

fn pid_path(pid: i32) -> String {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return String::new();
    }
    buf.truncate(n as usize);
    String::from_utf8_lossy(&buf).into_owned()
}

/// What an IOProc writes to: which buffer holds our audio, and the writer.
struct Sink {
    name: &'static str,
    /// The aggregate device lists its sub-device's inputs (a headset's microphone) before the
    /// tap: take the last buffer.
    last: bool,
    writer: WavWriter,
    logged: AtomicBool,
}

impl Sink {
    fn new(name: &'static str, last: bool, writer: WavWriter) -> Sink {
        Sink { name, last, writer, logged: AtomicBool::new(false) }
    }
}

unsafe extern "C" fn io_proc(
    _dev: ObjectId,
    _now: *const c_void,
    input: *const AudioBufferList,
    _input_time: *const c_void,
    _output: *mut AudioBufferList,
    _output_time: *const c_void,
    client: *mut c_void,
) -> OSStatus {
    if input.is_null() || client.is_null() {
        return 0;
    }
    let sink = unsafe { &*(client as *const Sink) };
    let list = unsafe { &*input };
    let n = list.count as usize;
    if n == 0 {
        return 0;
    }
    let buffers = unsafe { std::slice::from_raw_parts(list.buffers.as_ptr(), n) };
    if !sink.logged.swap(true, Ordering::Relaxed) {
        let layout: Vec<u32> = buffers.iter().map(|b| b.channels).collect();
        eprintln!("{}: first audio, buffers of {layout:?} channels", sink.name);
    }
    let b = if sink.last { &buffers[n - 1] } else { &buffers[0] };
    if b.data.is_null() || b.channels == 0 {
        return 0;
    }
    // A HAL IOProc always gets 32-bit float.
    let samples = unsafe { std::slice::from_raw_parts(b.data as *const f32, b.bytes as usize / 4) };
    sink.writer.push_interleaved(samples, b.channels as usize);
    0
}

/// One stream being captured: an IOProc on a device, and what to tear down after.
struct Stream {
    device: ObjectId,
    proc_id: *mut c_void,
    sink: *mut Sink,
    aggregate: ObjectId,
    tap: ObjectId,
}

// Only touched from the daemon's task, and the pointers only on stop.
unsafe impl Send for Stream {}

impl Stream {
    fn run(device: ObjectId, sink: Sink) -> Result<Stream> {
        let sink = Box::into_raw(Box::new(sink));
        let mut stream = Stream { device, proc_id: std::ptr::null_mut(), sink, aggregate: UNKNOWN, tap: UNKNOWN };
        check(unsafe { AudioDeviceCreateIOProcID(device, io_proc, sink.cast(), &mut stream.proc_id) }, "adding the audio callback")?;
        check(unsafe { AudioDeviceStart(device, stream.proc_id) }, "starting the audio device")?;
        Ok(stream)
    }

    fn stop(mut self) -> u64 {
        self.teardown()
    }

    fn teardown(&mut self) -> u64 {
        unsafe {
            if !self.proc_id.is_null() {
                AudioDeviceStop(self.device, self.proc_id);
                AudioDeviceDestroyIOProcID(self.device, self.proc_id);
                self.proc_id = std::ptr::null_mut();
            }
            if self.aggregate != UNKNOWN {
                AudioHardwareDestroyAggregateDevice(self.aggregate);
                self.aggregate = UNKNOWN;
            }
            if self.tap != UNKNOWN {
                if let Some(destroy) = tap_fn::<DestroyTap>(c"AudioHardwareDestroyProcessTap") {
                    destroy(self.tap);
                }
                self.tap = UNKNOWN;
            }
        }
        if self.sink.is_null() {
            return 0;
        }
        let sink = unsafe { Box::from_raw(self.sink) };
        self.sink = std::ptr::null_mut();
        sink.writer.finish()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.teardown();
    }
}

/// The tap functions are looked up at run time: they don't exist before macOS 14.2.
fn tap_fn<T: Copy>(name: &CStr) -> Option<T> {
    let p = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!p.is_null()).then(|| unsafe { std::mem::transmute_copy::<*mut c_void, T>(&p) })
}

fn mic(path: &Path) -> Result<Stream> {
    let device: ObjectId = get(SYSTEM, DEFAULT_INPUT).context("finding the microphone")?;
    if device == UNKNOWN {
        bail!("no microphone (no default input device)");
    }
    let rate: f64 = get(device, NOMINAL_RATE).context("reading the microphone's sample rate")?;
    Stream::run(device, Sink::new("microphone", false, WavWriter::create(path, rate as u32)?))
}

/// Everything playing (the call), through a mono tap in a private aggregate device.
fn system(path: &Path) -> Result<Stream> {
    let create = tap_fn::<CreateTap>(c"AudioHardwareCreateProcessTap").ok_or_else(|| anyhow!("recording the call needs macOS 14.2 or later"))?;
    let class = unsafe { objc_getClass(c"CATapDescription".as_ptr()) };
    let array = unsafe { objc_getClass(c"NSArray".as_ptr()) };
    if class.is_null() || array.is_null() {
        bail!("recording the call needs macOS 14.2 or later");
    }
    let mut stream = Stream { device: UNKNOWN, proc_id: std::ptr::null_mut(), sink: std::ptr::null_mut(), aggregate: UNKNOWN, tap: UNKNOWN };
    unsafe {
        // Every process (none excluded: eardrop plays nothing), mixed to mono, kept private to us.
        let none = send(send(array, c"alloc"), c"init");
        let desc = send_obj(send(class, c"alloc"), c"initMonoGlobalTapButExcludeProcesses:", none);
        objc_release(none);
        if desc.is_null() {
            bail!("could not describe the system audio tap");
        }
        send_bool(desc, c"setPrivate:", true);
        eprintln!("call audio: creating the tap");
        let status = create(desc, &mut stream.tap);
        objc_release(desc);
        check(status, "creating the system audio tap (allow Agentum Meet Recorder under Privacy & Security → System Audio Recording)")?;
    }
    let format: StreamFormat = get(stream.tap, TAP_FORMAT).context("reading the system audio format")?;
    if format.format_id != LINEAR_PCM || format.flags & FLAG_FLOAT == 0 || format.bits != 32 {
        bail!("the system audio tap isn't 32-bit float (format {:#x}, flags {:#x}, {} bits)", format.format_id, format.flags, format.bits);
    }
    let tap_uid = get_string(stream.tap, TAP_UID).context("reading the tap's id")?;
    let output: ObjectId = get(SYSTEM, DEFAULT_SYSTEM_OUTPUT).context("finding the speakers")?;
    let output_uid = get_string(output, DEVICE_UID).context("reading the speakers' id")?;

    let (t, f) = unsafe { (kCFBooleanTrue, kCFBooleanFalse) };
    let (name, uid, out_uid, tap_uid) = (cf_str(crate::APP_NAME), cf_str(&uuid::Uuid::new_v4().to_string()), cf_str(&output_uid), cf_str(&tap_uid));
    let sub = cf_dict(&[("uid", out_uid.0)]);
    let subs = cf_array(&[sub.0]);
    let tap = cf_dict(&[("uid", tap_uid.0), ("drift", t)]);
    let taps = cf_array(&[tap.0]);
    let desc = cf_dict(&[
        ("name", name.0),
        ("uid", uid.0),
        ("master", out_uid.0),
        ("private", t),
        ("stacked", f),
        ("tapautostart", t),
        ("subdevices", subs.0),
        ("taps", taps.0),
    ]);
    eprintln!("call audio: tap at {} Hz; creating its device", format.rate);
    check(unsafe { AudioHardwareCreateAggregateDevice(desc.0, &mut stream.aggregate) }, "creating the system audio device")?;
    eprintln!("call audio: starting");

    let sink = Box::into_raw(Box::new(Sink::new("call audio", true, WavWriter::create(path, format.rate as u32)?)));
    stream.sink = sink;
    stream.device = stream.aggregate;
    check(unsafe { AudioDeviceCreateIOProcID(stream.aggregate, io_proc, sink.cast(), &mut stream.proc_id) }, "adding the system audio callback")?;
    check(unsafe { AudioDeviceStart(stream.aggregate, stream.proc_id) }, "starting the system audio")?;
    Ok(stream)
}

/// How long a stream may take to start. Core Audio can block while macOS waits on a permission
/// (or forever, where it can't ask): the recording goes on without that stream, and one that
/// starts late is stopped again.
const OPEN_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

async fn open(name: &'static str, f: impl FnOnce() -> Result<Stream> + Send + 'static) -> Result<Stream> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        if let Err(Ok(late)) = tx.send(f()) {
            eprintln!("{name}: started too late; stopped");
            late.stop();
        }
    });
    match tokio::time::timeout(OPEN_WITHIN, rx).await {
        Ok(Ok(res)) => res,
        Ok(Err(_)) => bail!("its thread died"),
        Err(_) => bail!("didn't start within {} s (is macOS waiting for a permission?)", OPEN_WITHIN.as_secs()),
    }
}

pub struct Recording {
    streams: Vec<Stream>,
}

impl Recording {
    /// `mic.wav` and `sys.wav` in `dir`. Fails only when neither can start.
    pub async fn start(dir: &Path) -> Result<Recording> {
        no_run_loop();
        let mut streams = Vec::new();
        let mut errors = Vec::new();
        let (mic_wav, sys_wav) = (dir.join("mic.wav"), dir.join("sys.wav"));
        let opened = [open("microphone", move || mic(&mic_wav)).await, open("call audio", move || system(&sys_wav)).await];
        for (name, res) in ["microphone", "call audio"].into_iter().zip(opened) {
            match res {
                Ok(s) => streams.push(s),
                Err(e) => {
                    eprintln!("{name}: {e:#}");
                    errors.push(format!("{name}: {e:#}"));
                }
            }
        }
        if streams.is_empty() {
            bail!("could record neither the microphone nor the call ({})", errors.join("; "));
        }
        Ok(Recording { streams })
    }

    pub async fn stop(self) {
        for s in self.streams {
            s.stop();
        }
    }
}
