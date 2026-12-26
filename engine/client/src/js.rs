//! The JavaScript engine (QuickJS) behind the engine's own C door, client/js/hom3js.c: a
//! runtime per game, scripts run in it, named functions called with a string, its console
//! output taken. Only plain C types cross the door. One call comes back through it: a script's
//! __h3_host(words, bytes), answered by the closure given to `set_host` (the page's sound).

use std::ffi::{c_void, CStr, CString};
use std::os::raw::{c_char, c_int};

use crate::sound::Reply;

type HostFn = unsafe extern "C" fn(*mut c_void, *const c_char, usize, *const u8, usize, *mut usize, *mut c_int) -> *const c_char;

/// The engine's side of __h3_host, and its last answer (kept until the next call).
struct HostBox {
    f: Box<dyn FnMut(&str, &[u8]) -> Reply>,
    keep: Vec<u8>,
}

/// QuickJS calls here for a script's __h3_host: the words and the bytes are lent for the call;
/// the answer is lent back until the next one. A panic stays on this side of the door.
unsafe extern "C" fn host_call(op: *mut c_void, cmd: *const c_char, n: usize, data: *const u8, dn: usize, out_len: *mut usize, kind: *mut c_int) -> *const c_char {
    if op.is_null() || cmd.is_null() || out_len.is_null() || kind.is_null() {
        return std::ptr::null();
    }
    let b = &mut *(op as *mut HostBox);
    let words = String::from_utf8_lossy(std::slice::from_raw_parts(cmd as *const u8, n)).into_owned();
    let bytes: &[u8] = if data.is_null() || dn == 0 { &[] } else { std::slice::from_raw_parts(data, dn) };
    let f = &mut b.f;
    let said = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&words, bytes)));
    match said {
        Ok(Reply::Text(t)) => {
            b.keep = t.into_bytes();
            *kind = 0;
        }
        Ok(Reply::Bytes(v)) => {
            b.keep = v;
            *kind = 1;
        }
        _ => return std::ptr::null(),
    }
    *out_len = b.keep.len();
    b.keep.as_ptr() as *const c_char
}

#[repr(C)]
pub struct H3 {
    _private: [u8; 0],
}

extern "C" {
    fn hom3js_new(mem_limit: usize) -> *mut H3;
    fn hom3js_eval(h: *mut H3, src: *const c_char, len: usize, name: *const c_char) -> c_int;
    fn hom3js_call(h: *mut H3, fname: *const c_char, arg: *const c_char, len: usize) -> *const c_char;
    fn hom3js_take_out(h: *mut H3) -> *const c_char;
    fn hom3js_free(h: *mut H3);
    fn hom3js_set_host(h: *mut H3, f: Option<HostFn>, opaque: *mut c_void);
}

pub struct Js {
    h: *mut H3,
    host: Option<Box<HostBox>>,
}

// one runtime, used by one thread at a time (the engine's drawing thread)
unsafe impl Send for Js {}

impl Js {
    pub fn new(mem_limit: usize) -> Option<Js> {
        let h = unsafe { hom3js_new(mem_limit) };
        if h.is_null() {
            None
        } else {
            Some(Js { h, host: None })
        }
    }

    /// What answers the scripts' __h3_host(words, bytes) from here on (set before they run).
    pub fn set_host(&mut self, f: Box<dyn FnMut(&str, &[u8]) -> Reply>) {
        let mut b = Box::new(HostBox { f, keep: Vec::new() });
        let op = &mut *b as *mut HostBox as *mut c_void;
        unsafe { hom3js_set_host(self.h, Some(host_call), op) };
        self.host = Some(b);
    }

    /// Runs a script (QuickJS wants it zero-terminated); false when it threw.
    pub fn eval(&mut self, src: &str, name: &str) -> bool {
        let code = CString::new(src.replace('\0', " ")).unwrap_or_default();
        let nm = CString::new(name.replace('\0', " ")).unwrap_or_default();
        let len = code.as_bytes().len();
        unsafe { hom3js_eval(self.h, code.as_ptr(), len, nm.as_ptr()) == 0 }
    }

    /// Calls a global function with one string; its result, or None when it threw.
    pub fn call(&mut self, f: &str, arg: &str) -> Option<String> {
        let fname = CString::new(f).ok()?;
        let r = unsafe { hom3js_call(self.h, fname.as_ptr(), arg.as_ptr() as *const c_char, arg.len()) };
        if r.is_null() {
            None
        } else {
            Some(unsafe { CStr::from_ptr(r) }.to_string_lossy().into_owned())
        }
    }

    /// What the scripts logged since last asked (console.log, errors).
    pub fn take_log(&mut self) -> String {
        let r = unsafe { hom3js_take_out(self.h) };
        if r.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(r) }.to_string_lossy().into_owned()
        }
    }
}

impl Drop for Js {
    fn drop(&mut self) {
        // the runtime goes first: nothing calls the host after it
        unsafe { hom3js_free(self.h) }
        self.host = None;
    }
}
