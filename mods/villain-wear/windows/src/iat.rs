//! Import-table patching of the host exe (shared by the DXGI hooks and the input hooks). Never called under
//! the loader lock: the worker thread does it after the game is found.

use std::sync::atomic::{AtomicBool, Ordering::*};

use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};

fn read_cstr(base: usize, rva: usize, size_of_image: usize) -> Option<String> {
    if rva == 0 || rva >= size_of_image {
        return None;
    }
    let max_len = (size_of_image - rva).min(256);
    let mut out = Vec::with_capacity(max_len.min(64));
    let mut off = 0usize;
    while off < max_len {
        let step = (max_len - off).min(32);
        let mut chunk = [0u8; 32];
        let addr = base.checked_add(rva + off)?;
        if crate::mem::bytes(addr, &mut chunk[..step]) {
            if let Some(nul) = chunk[..step].iter().position(|&b| b == 0) {
                out.extend_from_slice(&chunk[..nul]);
                return Some(String::from_utf8_lossy(&out).into_owned());
            }
            out.extend_from_slice(&chunk[..step]);
            off += step;
        } else {
            let b = crate::mem::u8(addr)?;
            if b == 0 {
                return Some(String::from_utf8_lossy(&out).into_owned());
            }
            out.push(b);
            off += 1;
        }
    }
    None
}

/// The address of the import-table entry of `dll!name` in the module at `base`; `None` if the module has no
/// such import or its PE headers fail validation.
pub fn import_slot(base: usize, dll: &str, name: &str) -> Option<usize> {
    if base < 0x1_0000 {
        return None;
    }
    crate::guard::guarded(|| {
        // Validate DOS header ("MZ") and bounded `e_lfanew`.
        if crate::mem::u16(base)? != 0x5A4D {
            return None;
        }
        let lfanew = crate::mem::u32(base.checked_add(0x3c)?)? as usize;
        if !(0x40..=0x1_0000).contains(&lfanew) {
            return None;
        }
        let pe = base.checked_add(lfanew)?;
        // Validate PE signature ("PE\0\0") and PE32+ optional header (0x020B).
        if crate::mem::u32(pe)? != 0x0000_4550 {
            return None;
        }
        let opt_size = crate::mem::u16(pe.checked_add(20)?)? as usize;
        if opt_size < 128 {
            return None;
        }
        let opt = pe.checked_add(24)?;
        if crate::mem::u16(opt)? != 0x020B {
            return None;
        }
        let size_of_image = crate::mem::u32(opt.checked_add(56)?)? as usize;
        if !(0x1000..=0x4000_0000).contains(&size_of_image) || lfanew.saturating_add(24 + opt_size) > size_of_image {
            return None;
        }
        let num_dirs = crate::mem::u32(opt.checked_add(108)?)?;
        if num_dirs < 2 {
            return None;
        }
        let imports = crate::mem::u32(opt.checked_add(112 + 8)?)? as usize;
        if imports == 0 || imports >= size_of_image {
            return None;
        }
        for desc_idx in 0..4096usize {
            let desc_rva = imports.checked_add(desc_idx * 20)?;
            if desc_rva.checked_add(20)? > size_of_image {
                return None;
            }
            let d = base.checked_add(desc_rva)?;
            let names = crate::mem::u32(d)? as usize;
            let dll_name = crate::mem::u32(d + 12)? as usize;
            let iat = crate::mem::u32(d + 16)? as usize;
            if dll_name == 0 {
                return None;
            }
            if read_cstr(base, dll_name, size_of_image)?.eq_ignore_ascii_case(dll) {
                // Without OriginalFirstThunk (`names == 0`), the IAT already contains resolved function
                // pointers rather than RVAs to IMAGE_IMPORT_BY_NAME; never dereference resolved IAT entries.
                if names == 0 || names >= size_of_image || iat == 0 || iat >= size_of_image {
                    return None;
                }
                for i in 0..16384usize {
                    let name_rva = names.checked_add(i * 8)?;
                    let iat_rva = iat.checked_add(i * 8)?;
                    if name_rva.checked_add(8)? > size_of_image || iat_rva.checked_add(8)? > size_of_image {
                        break;
                    }
                    let entry = crate::mem::u64(base.checked_add(name_rva)?)?;
                    if entry == 0 {
                        break;
                    }
                    if entry >> 63 == 0 {
                        let hint_rva = entry as usize;
                        if hint_rva.checked_add(2).is_some_and(|r| r < size_of_image)
                            && read_cstr(base, hint_rva + 2, size_of_image).as_deref() == Some(name)
                        {
                            return base.checked_add(iat_rva);
                        }
                    }
                }
            }
        }
        None
    })
    .ok()
    .flatten()
}

/// The base address of the module that draws and reads the input: the host exe, or the engine's library when the exe is
/// the title itself.
pub fn host_base() -> usize {
    let engine: Vec<u16> = "hustler_game.dll\0".encode_utf16().collect();
    // SAFETY: a NUL-terminated name; a null one asks for the calling process's exe.
    unsafe {
        let library = GetModuleHandleW(engine.as_ptr());
        (if library.is_null() { GetModuleHandleW(std::ptr::null()) } else { library }) as usize
    }
}

/// Points the host's import of `dll!name` at `ours` and returns what it pointed at before (the function to
/// chain to). Refuses (returns `None`) if the import is missing or already points at `ours`.
pub fn patch(base: usize, dll: &str, name: &str, ours: usize) -> Option<usize> {
    let slot = import_slot(base, dll, name)?;
    // SAFETY: `slot` is inside the exe's own import table.
    let old = unsafe { std::ptr::read_volatile(slot as *const usize) };
    if old == ours || old == 0 {
        return None;
    }
    let mut prot = 0;
    // SAFETY: changing protection of one pointer-sized entry and writing it back.
    unsafe {
        if VirtualProtect(slot as _, 8, PAGE_READWRITE, &mut prot) == 0 {
            return None;
        }
        std::ptr::write_volatile(slot as *mut usize, ours);
        VirtualProtect(slot as _, 8, prot, &mut prot);
    }
    Some(old)
}

/// A one-shot guard for installers.
pub struct Once(AtomicBool);
impl Once {
    pub const fn new() -> Once {
        Once(AtomicBool::new(false))
    }
    /// True the first time only.
    pub fn first(&self) -> bool {
        !self.0.swap(true, AcqRel)
    }
}
