#![no_std]

use core::ffi::{c_char, c_int};
use core::mem::{align_of, offset_of, size_of};

// This consumer does not import the generated C header.
#[repr(C)]
struct Parcel {
    #[cfg(layout = "2")]
    tag: i32,
    #[cfg(layout = "1")]
    y: i32,
    x: i32,
    #[cfg(any(layout = "0", layout = "2"))]
    y: i32,
}

const _: () = {
    assert!(align_of::<Parcel>() == 4);
    #[cfg(layout = "0")]
    let expected = (8, 0, 4);
    #[cfg(layout = "1")]
    let expected = (8, 4, 0);
    #[cfg(layout = "2")]
    let expected = (12, 4, 8);
    #[cfg(layout = "2")]
    assert!(offset_of!(Parcel, tag) == 0);
    assert!(size_of::<Parcel>() == expected.0);
    assert!(offset_of!(Parcel, x) == expected.1);
    assert!(offset_of!(Parcel, y) == expected.2);
};

extern "C" {
    fn quoted_price() -> i32;
    fn zone_code() -> u8;
    fn schema_width() -> i32;
    fn layout_probe(parcel: *mut Parcel) -> i32;
    fn printf(format: *const c_char, ...) -> c_int;
}

#[no_mangle]
pub extern "C" fn main() -> c_int {
    let mut parcel = Parcel {
        #[cfg(layout = "2")]
        tag: 19,
        x: 7,
        y: 13,
    };
    // The archive uses the selected C layout and reads the parcel synchronously.
    unsafe {
        printf(
            c"%d %d %d %d\n".as_ptr(),
            quoted_price(),
            schema_width(),
            layout_probe(&mut parcel),
            c_int::from(zone_code()),
        );
    }
    0
}
