//! Compiles the shaders with the compiler that is part of Windows, so RePlay does not need it when it runs.

use std::ffi::{CString, c_char, c_void};
use std::ptr::null;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
}

type Compile = unsafe extern "system" fn(
    *const c_void,
    usize,
    *const c_char,
    *const c_void,
    *const c_void,
    *const c_char,
    *const c_char,
    u32,
    u32,
    *mut *mut Blob,
    *mut *mut Blob,
) -> i32;

#[repr(C)]
struct Blob {
    table: *const Table,
}

#[repr(C)]
struct Table {
    unknown: [*const c_void; 3],
    pointer: unsafe extern "system" fn(*mut Blob) -> *const u8,
    size: unsafe extern "system" fn(*mut Blob) -> usize,
}

unsafe fn bytes(b: *mut Blob) -> Vec<u8> {
    unsafe { std::slice::from_raw_parts(((*(*b).table).pointer)(b), ((*(*b).table).size)(b)).to_vec() }
}

fn main() {
    println!("cargo:rerun-if-changed=shaders/convert.hlsl");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=shaders/edit.hlsl");
    let edit = std::fs::read("shaders/edit.hlsl").unwrap();
    let source = std::fs::read("shaders/convert.hlsl").unwrap();
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    unsafe {
        let module = LoadLibraryA(c"d3dcompiler_47.dll".as_ptr());
        assert!(!module.is_null(), "d3dcompiler_47.dll is part of Windows");
        let compile: Compile = std::mem::transmute(GetProcAddress(module, c"D3DCompile".as_ptr()));
        for (entry, target) in [
            ("corner", "vs_5_0"),
            ("luma", "ps_5_0"),
            ("chroma", "ps_5_0"),
            ("plain", "ps_5_0"),
            ("edit_y", "ps_5_0"),
            ("edit_uv", "ps_5_0"),
            ("edit_back", "ps_5_0"),
            ("edit_tiles", "ps_5_0"),
            ("edit_tiles_y", "ps_5_0"),
            ("edit_tiles_uv", "ps_5_0"),
            ("stamp_y", "ps_5_0"),
            ("stamp_uv", "ps_5_0"),
        ] {
            let source = if entry.starts_with("edit_") || entry.starts_with("stamp_") { &edit } else { &source };
            let (name, kind) = (CString::new(entry).unwrap(), CString::new(target).unwrap());
            let (mut code, mut errors) = (std::ptr::null_mut(), std::ptr::null_mut());
            const OPTIMIZE: u32 = 1 << 15;
            let result = compile(
                source.as_ptr() as _,
                source.len(),
                c"convert.hlsl".as_ptr(),
                null(),
                null(),
                name.as_ptr(),
                kind.as_ptr(),
                OPTIMIZE,
                0,
                &mut code,
                &mut errors,
            );
            if result < 0 {
                panic!("{entry}: {}", String::from_utf8_lossy(&bytes(errors)));
            }
            std::fs::write(out.join(format!("{entry}.cso")), bytes(code)).unwrap();
        }
    }
}
