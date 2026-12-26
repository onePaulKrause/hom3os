//! HOM3's mesh link isn't in this source yet: its protocol gets published
//! later. This file keeps its place. The rest of the kernel calls it as before
//! and hears that there is no mesh here, so a radio on USB stays what it is to
//! programs, /dev/hom3/radio.

const ENODEV: i64 = 19;

/// serial.rs: no port is ever the mesh's.
pub fn on_serial() -> bool {
    false
}

/// serial.rs: these bytes aren't the mesh's.
pub fn sniff(_data: &[u8]) -> bool {
    false
}

/// serial.rs: the radio unplugged.
pub fn carrier_gone() {}

/// From the main loop.
pub fn tick(_now_ms: u64) {}

/// `mesh` in the terminal.
pub fn report() {
    crate::puts("mesh: HOM3's own mesh link isn't in this source yet\n");
    if crate::serial::raw_held() {
        crate::puts("  a program is using the radio on USB (/dev/hom3/radio)\n");
    }
}

/// `mesh send <text>` in the terminal.
pub fn send_text(_text: &[u8]) {
    crate::puts("mesh send: not sent: HOM3's own mesh link isn't in this source yet\n");
}

// /dev/hom3/mesh: there, and with nothing behind it
pub fn pending() -> bool {
    false
}

pub fn read(_buf: &mut [u8], _nonblock: bool) -> i64 {
    -ENODEV
}

pub fn write(_buf: &[u8]) -> i64 {
    -ENODEV
}

pub fn ioctl(_req: u64, _arg: u64) -> i64 {
    -ENODEV
}
