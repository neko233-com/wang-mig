//! COFF reader + PE32+ writer for the in-tree Windows x86-64 self-link slice.
//!
//! The linker accepts an arbitrary list of COFF objects (generated code first,
//! precompiled runtime objects after), merges mapped sections, resolves
//! symbols, applies the supported relocation set, groups imports by source
//! DLL, and writes a PE32+ executable. Unsupported input surfaces as a
//! deterministic [`AotError`] carrying the symbol / section / object name; the
//! linker never panics and never emits a partial broken binary.

use std::collections::HashMap;
use std::path::Path;

use crate::AotError;

mod reach;
mod relocations;
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
pub(super) mod module_partition;

fn put16(buf: &mut [u8], at: usize, v: u16) {
    buf[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn put32(buf: &mut [u8], at: usize, v: u32) {
    buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn put64(buf: &mut [u8], at: usize, v: u64) {
    buf[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

const IMAGE_REL_AMD64_ADDR64: u16 = 1;
const IMAGE_REL_AMD64_ADDR32: u16 = 2;
const IMAGE_REL_AMD64_ADDR32NB: u16 = 3;
const IMAGE_REL_AMD64_REL32: u16 = 4;
const IMAGE_REL_AMD64_REL32_1: u16 = 5;
const IMAGE_REL_AMD64_REL32_2: u16 = 6;
const IMAGE_REL_AMD64_REL32_3: u16 = 7;
const IMAGE_REL_AMD64_REL32_4: u16 = 8;
const IMAGE_REL_AMD64_REL32_5: u16 = 9;
const IMAGE_REL_AMD64_SECTION: u16 = 10;
const IMAGE_REL_AMD64_SECREL: u16 = 11;

const IMAGE_FILE_EXECUTABLE_IMAGE: u16 = 0x0002;
const IMAGE_FILE_LINE_NUMS_STRIPPED: u16 = 0x0200;
const IMAGE_FILE_LOCAL_SYMS_STRIPPED: u16 = 0x0008;
const IMAGE_FILE_RELOCS_STRIPPED: u16 = 0x0001;
const IMAGE_FILE_LARGE_ADDRESS_AWARE: u16 = 0x0020;

const IDATA_RESERVE: u32 = 0x2000;
// Keep the late-built relocation table last. Its size depends on how address
// fixups are spread across pages, not just on the number of input objects.
const SECTION_ORDER: [&str; 7] = [".text", ".rdata", ".data", ".pdata", ".xdata", ".idata", ".reloc"];
const IMAGE_SCN_CNT_CODE: u32 = 0x0000_0020;
const IMAGE_SCN_CNT_INITIALIZED_DATA: u32 = 0x4000_0040;
const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;
const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;

const IMAGE_SUBSYSTEM_WINDOWS_GUI: u16 = 2;
const IMAGE_SUBSYSTEM_WINDOWS_CUI: u16 = 3;
const IMAGE_DIRECTORY_IMPORT: usize = 1;
const IMAGE_DIRECTORY_EXCEPTION: usize = 3;
const IMAGE_DIRECTORY_BASE_RELOC: usize = 5;
const IMAGE_DIRECTORY_IAT: usize = 12;

const IMAGE_REL_BASED_DIR64: u16 = 10;

/// Hand-assembled x86-64 libcalls (Windows x64 ABI: rcx/rdx/r8 in, rax out,
/// rdi/rsi callee-saved). Every stub must uphold four invariants; the original
/// table violated all four, and each is regression-tested in
/// `mod builtin_stub_test`:
///
/// 1. **Width matches the count.** memcpy/memset/memcmp take a *byte* count in
///    r8, so they must use the `rep movsb`/`stosb`/`cmpsb` byte forms. The
///    original memset used `rep stosd`, which stored four bytes per count unit
///    -- a 4x overrun that smashed the arena free lists and crashed every AOT
///    image that called memset.
/// 2. **Only the defined input bytes are consumed.** memset takes the fill in
///    `dl`; `stosb` reads `al`, so `mov al, dl` is right, but the upper three
///    bytes of `eax` must never be stored -- which is exactly what `stosd` did,
///    writing whatever happened to be in `eax` alongside the fill byte.
/// 3. **Branch targets land on instruction boundaries.** The original memcmp
///    (`jne +5` / `jmp +1`) and strcpy (`jne -8`) jumped into the middle of
///    `mov eax, 1` / `mov rsi, rdx`.
/// 4. **The return value is the destination pointer**, not `dst + n` left in
///    `rdi` after the string instruction ran, and not a clobbered `rcx`.
///
/// memmove additionally has to be overlap-safe: `rep movsb` only copies
/// forwards, so a `dst > src` overlap needs a backwards `std`/`rep movsb` pass;
/// DF is restored with `cld` before returning, as the ABI requires.
fn builtin_stub(name: &str) -> Option<&'static [u8]> {
    match name {
        // memcpy/memmove(dst=rcx, src=rdx, n=r8) -> rax=dst
        "memcpy" | "memmove" => Some(&[
            0x57, 0x56, //                      push rdi / push rsi
            0x49, 0x89, 0xca, //                mov r10, rcx        ; r10 = dst
            0x49, 0x89, 0xcb, //                mov r11, rcx        ; r11 = dst
            0x49, 0x29, 0xd3, //                sub r11, rdx        ; r11 = dst - src
            0x4d, 0x39, 0xc3, //                cmp r11, r8
            0x72, 0x0d, //                      jb  .backwards      ; dst<src wraps -> fwd
            0x48, 0x89, 0xcf, //                mov rdi, rcx
            0x48, 0x89, 0xd6, //                mov rsi, rdx
            0x4c, 0x89, 0xc1, //                mov rcx, r8
            0xf3, 0xa4, //                      rep movsb
            0xeb, 0x11, //                      jmp .done           ; -> mov rax, r10
            // .backwards:
            0x4a, 0x8d, 0x7c, 0x01, 0xff, //    lea rdi, [rcx + r8 - 1]
            0x4a, 0x8d, 0x74, 0x02, 0xff, //    lea rsi, [rdx + r8 - 1]
            0x4c, 0x89, 0xc1, //                mov rcx, r8
            0xfd, //                            std
            0xf3, 0xa4, //                      rep movsb
            0xfc, //                            cld                 ; ABI needs DF=0 on return
            // .done:
            0x4c, 0x89, 0xd0, //                mov rax, r10
            0x5e, 0x5f, 0xc3, //                pop rsi / pop rdi / ret
        ]),
        // memset(dst=rcx, val=dl, n=r8) -> rax=dst
        // `rep stosb` (F3 AA), never `rep stosd` (F3 AB): the count is bytes.
        "memset" => Some(&[
            0x57, //                            push rdi
            0x49, 0x89, 0xca, //                mov r10, rcx        ; r10 = dst
            0x48, 0x89, 0xcf, //                mov rdi, rcx
            0x88, 0xd0, //                      mov al, dl          ; stosb fills with AL only
            0x4c, 0x89, 0xc1, //                mov rcx, r8
            0xf3, 0xaa, //                      rep stosb
            0x4c, 0x89, 0xd0, //                mov rax, r10
            0x5f, 0xc3, //                      pop rdi / ret
        ]),
        // memcmp(a=rcx, b=rdx, n=r8) -> rax 0 equal / 1 differ
        "memcmp" => Some(&[
            0x57, 0x56, 0x48, 0x89, 0xcf, 0x48, 0x89, 0xd6, 0x4c, 0x89, 0xc1, 0xf3,
            0xa6, //                            repe cmpsb
            0x75, 0x04, //                      jne  .differ        ; -> mov eax, 1
            0x31, 0xc0, //                      xor  eax, eax
            0xeb, 0x05, //                      jmp  .done          ; skip mov eax, 1
            0xb8, 0x01, 0x00, 0x00, 0x00, //    mov  eax, 1         ; .differ
            0x5e, 0x5f, 0xc3, //                pop rsi / pop rdi / ret  ; .done
        ]),
        // strlen(s=rcx) -> rax
        "strlen" => Some(&[
            0x57, 0x48, 0x89, 0xcf, 0x31, 0xc0, 0x48, 0xc7, 0xc1, 0xff, 0xff, 0xff,
            0xff, 0xf2, 0xae, 0x48, 0xf7, 0xd1, 0x48, 0xff, 0xc9, 0x48, 0x89, 0xc8,
            0x5f, 0xc3,
        ]),
        // strcpy(dst=rcx, src=rdx) -> rax=dst
        // `jne -6` targets the `lodsb` at +8; the old `jne -8` landed inside
        // `mov rsi, rdx` and re-truncated src to 32 bits every iteration.
        "strcpy" => Some(&[
            0x57, 0x56, 0x48, 0x89, 0xcf, 0x48, 0x89, 0xd6, // push rdi/rsi; rdi=dst; rsi=src
            0xac, 0xaa, 0x84, 0xc0, //          lodsb / stosb / test al, al
            0x75, 0xfa, //                      jne  .loop          ; -> lodsb
            0x5e, 0x5f, //                      pop rsi / pop rdi
            0x48, 0x89, 0xc8, 0xc3, //          mov rax, rcx / ret
        ]),
        // Compiler-emitted ISA availability probe. It is not a Win32 export;
        // the only references live in unreferenced COMDATs, so a constant-zero
        // local stub keeps the image loadable without pulling a phantom import.
        "__isa_available" => Some(&[0x31, 0xc0, 0xc3]),
        // MSVC's floating-point marker. Like `__isa_available` it is a compiler
        // bookkeeping symbol with no body; a zero local stub avoids a phantom
        // kernel32 import that the loader cannot resolve.
        "_fltused" => Some(&[0x31, 0xc0, 0xc3]),
        _ => None,
    }
}

// Classic EXE base. It must stay below 4 GiB: MSVC lowers dense `switch`
// statements to a .rdata jump table of IMAGE_REL_AMD64_ADDR32 entries, and a
// 32-bit absolute fixup cannot encode a base of 0x1_4000_0000. With the old
// high base every switch table entry truncated to 0x4000_0000+ and the first
// indirect jump died with an access violation.
const IMAGE_BASE: u64 = 0x0040_0000;
const SECTION_ALIGN: u32 = 0x1000;
const FILE_ALIGN: u32 = 0x200;

/// Map an undefined external symbol to the Win32 DLL that exports it.
///
/// This is a best-effort hint table: a few well-known names pin their DLL
/// (ws2_32 / user32 / advapi32 / bcrypt / ntdll). Anything else falls back
/// to `kernel32.dll`, which exports the bulk of the process/process/handle
/// helpers and the structured-exception helpers (e.g.
/// `AddVectoredExceptionHandler`). The in-tree linker does not have a full
/// PE export database, so it cannot prove at link time that a default-mapped
/// symbol actually exists; that deferral matches how a minimal PE linker
/// works. A genuinely malformed object still fails deterministically in
/// parsing / relocation.
fn dll_for(symbol: &str) -> &'static str {
    match symbol {
        "WSAStartup" | "WSACleanup" | "socket" | "closesocket" | "connect" | "bind" | "listen"
        | "shutdown" | "ioctlsocket"
        | "accept" | "send" | "recv" | "sendto" | "recvfrom" | "setsockopt" | "getsockname"
        | "getpeername" | "inet_ntop" | "getaddrinfo" | "freeaddrinfo" | "htons" | "htonl"
        | "ntohs" | "WSAGetLastError" | "WSAPoll" => "ws2_32.dll",
        "MessageBoxA" | "MessageBoxW" | "GetDesktopWindow" | "GetForegroundWindow"
        | "PostMessageA" | "PostMessageW" | "SendMessageA" | "SendMessageW" => "user32.dll",
        "RegOpenKeyExA" | "RegOpenKeyExW" | "RegQueryValueExA" | "RegQueryValueExW"
        | "RegCloseKey" | "RegEnumValueA" | "RegEnumValueW" | "OpenProcessToken"
        | "AdjustTokenPrivileges" | "LookupPrivilegeValueA" | "LookupPrivilegeValueW" => "advapi32.dll",
        "BCryptOpenAlgorithmProvider" | "BCryptCloseAlgorithmProvider" | "BCryptHashData"
        | "BCryptGenerateSymmetricKey" | "BCryptDecrypt" | "BCryptEncrypt" => "bcrypt.dll",
        "NtCreateFile" | "NtReadFile" | "NtWriteFile" | "NtClose" | "NtQueryInformationProcess" => "ntdll.dll",
        // msvcrt.dll math entry points referenced by the AOT runtime wrappers.
        "sqrt" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "atan2"
        | "exp" | "log" | "floor" | "ceil" | "fabs" | "pow" | "hypot"
        | "strtol" | "strtoll" => "msvcrt.dll",
        // kernel32.dll covers the default fallback: stdio/process/handle/thread/
        // timing, virtual memory, SEH helpers (AddVectoredExceptionHandler, ...),
        // and the api-ms-win-crt-* CRT forwarders resolve through the system
        // loader regardless of the recorded DLL name.
        _ => "kernel32.dll",
    }
}

struct RelIn {
    offset: u32,
    sym: u32,
    typ: u16,
}

struct SectionIn {
    name: String,
    chars: u32,
    /// Parent input section for IMAGE_COMDAT_SELECT_ASSOCIATIVE (zero-based).
    parent: Option<usize>,
    data: Vec<u8>,
    relocs: Vec<RelIn>,
    /// Virtual size from the COFF section header. For BSS sections this is
    /// the uninitialized area the loader reserves; raw data is empty.
    vsize: u32,
    /// Authoritative length of the input section, in bytes.
    ///
    /// MSVC writes the real size to whichever field the section kind uses and
    /// leaves the others at 0, so no single header field is trustworthy:
    ///
    /// * a section symbol's first auxiliary record holds `Length` (the
    ///   spec's "actual size of section") -- this is the only source that
    ///   knows `runtime-fs`'s `.bss` is 0x80 bytes, because its header
    ///   VirtualSize and SizeOfRawData are both 0;
    /// * an uninitialized section carries its size in `SizeOfRawData` with
    ///   `PointerToRawData == 0` (runtime-types' 0x600-byte `.bss`);
    /// * otherwise the header VirtualSize.
    ///
    /// Reserving from `span` alone (symbol offset + a guessed 8 bytes)
    /// silently under-sizes arrays and drops whole BSS sections: `fs_buf_list`
    /// is 5 pointers at 0x58, and `t_mock`'s 0x600-byte table has a single
    /// symbol at 0x0.
    declared: u32,
    /// Highest symbol offset + 8 observed in this section. MSVC can emit a
    /// `.bss` whose header VirtualSize is 0 while statics still span to a
    /// non-zero offset; the reservation must be derived from the symbols
    /// instead of trusting the header. This is a fallback for objects that
    /// carry no section symbol, never the primary size source.
    span: u32,
    /// Power-of-two alignment declared in the section characteristics
    /// (`IMAGE_SCN_ALIGN_*`, bits 20..24). The merged image must honour it or
    /// MSVC-compiled `.text$mn` / `.rdata` contributions land misaligned and
    /// fault on 16-byte SIMD accesses.
    align: u32,
}

struct SymIn {
    name: String,
    typ: u16,
    section: i16,
    value: u32,
    class: u8,
}

struct ObjIn {
    label: String,
    sections: Vec<SectionIn>,
    symbols: Vec<Option<SymIn>>,
}

struct Chunk {
    obj: usize,
    sec: usize,
    out_off: u32,
}

struct OutSec {
    chunks: Vec<Chunk>,
    data: Vec<u8>,
    vaddr: u32,
    vsize: u32,
    chars: u32,
    bss: bool,
    desc_rva: u32,
    iat_rva: u32,
    /// End of the laid-out chunk region, including alignment padding and any
    /// trailing uninitialized (BSS) reservations. `data.len()` only covers the
    /// initialized bytes, so the section's virtual size must come from here.
    span_end: u32,
}

#[derive(Debug)]
enum Resolved {
    Defined(u32),
    Import(usize),
}

struct Import {
    name: String,
    dll: &'static str,
    iat_rva: u32,
    thunk_rva: u32,
}

fn align_up(v: u32, a: u32) -> u32 {
    (v + a - 1) & !(a - 1)
}

fn map_section(input: &str) -> Option<&'static str> {
    match input.split_once('$').map_or(input, |(base, _)| base) {
        ".text" => Some(".text"),
        ".rdata" => Some(".rdata"),
        ".data" => Some(".data"),
        ".pdata" => Some(".pdata"),
        ".xdata" => Some(".xdata"),
        // Fold BSS into .data: a separate uninitialized section trips the
        // loader on this slice; MSVC does the same coalescing.
        ".bss" => Some(".data"),
        // Debug, directive and checksum sections carry no runtime state.
        _ => None,
    }
}

fn parse_coff(data: &[u8], label: &str) -> Result<ObjIn, String> {
    if data.len() < 20 {
        return Err(format!("object `{label}` too small to be COFF"));
    }
    let machine = u16::from_le_bytes([data[0], data[1]]);
    if machine != 0x8664 {
        return Err(format!(
            "object `{label}`: unsupported COFF machine 0x{machine:x} (want x86-64 0x8664)"
        ));
    }
    let nsec = u16::from_le_bytes([data[2], data[3]]) as usize;
    let sym_ptr = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
    let nsym = u32::from_le_bytes([data[12], data[13], data[14], data[15]]) as usize;
    let opt_size = u16::from_le_bytes([data[16], data[17]]) as usize;
    let str_base = sym_ptr + nsym * 18;
    if str_base > data.len() {
        return Err(format!("object `{label}`: string table out of bounds"));
    }

    let sec_table = 20 + opt_size;
    let mut sections = Vec::with_capacity(nsec);
    for i in 0..nsec {
        let off = sec_table + i * 40;
        if off + 40 > data.len() {
            return Err(format!("object `{label}`: section table out of bounds"));
        }
        let raw_name = &data[off..off + 8];
        let name = String::from_utf8_lossy(raw_name.split(|b| *b == 0).next().unwrap())
            .into_owned();
        // COFF long section names use a decimal string-table offset.
        let name = if let Some(index) = name.strip_prefix('/') {
            let offset = index.parse::<u32>().map_err(|_| format!("object `{label}`: invalid long section name"))?;
            let tail = data.get(str_base + offset as usize..)
                .ok_or_else(|| format!("object `{label}`: long section name out of bounds"))?;
            let end = tail.iter().position(|b| *b == 0)
                .ok_or_else(|| format!("object `{label}`: unterminated section name"))?;
            String::from_utf8_lossy(&tail[..end]).into_owned()
        } else { name };
        let rawsize = u32::from_le_bytes(data[off + 16..off + 20].try_into().unwrap());
        let rawptr = u32::from_le_bytes(data[off + 20..off + 24].try_into().unwrap());
        let relptr = u32::from_le_bytes(data[off + 24..off + 28].try_into().unwrap());
        let nrel = u16::from_le_bytes([data[off + 32], data[off + 33]]) as usize;
        let sec_vsize = u32::from_le_bytes(data[off + 8..off + 12].try_into().unwrap());
        // Characteristics live in the last dword of the 40-byte header; bits
        // 20..24 carry IMAGE_SCN_ALIGN_1BYTES (1) .. IMAGE_SCN_ALIGN_8192BYTES
        // (14). 0 means "no preference": default to the strictest alignment
        // this slice relies on so packed contributions cannot go unaligned.
        let sec_chars = u32::from_le_bytes(data[off + 36..off + 40].try_into().unwrap());
        let align_code = (sec_chars >> 20) & 0x0F;
        let sec_align = if (1..=14).contains(&align_code) {
            1u32 << (align_code - 1)
        } else {
            1
        };

        // A BSS section carries a virtual size but no raw data: its raw
        // pointer is 0 even though rawsize describes the uninitialized area.
        let sec_data = if rawsize > 0 && rawptr > 0 {
            let start = rawptr as usize;
            let end = start + rawsize as usize;
            if end > data.len() {
                return Err(format!(
                    "object `{label}` section `{name}` raw data out of bounds"
                ));
            }
            data[start..end].to_vec()
        } else {
            Vec::new()
        };

        let relocs = relocations::read(data, relptr as usize, nrel, sec_chars)
            .map_err(|why| format!("object `{label}` section `{name}` {why}"))?;
        // Length from the section header. An uninitialized section has no
        // file bytes, so its size lives in SizeOfRawData while
        // PointerToRawData is 0; a section symbol's auxiliary record (read
        // below) can still override this when both header fields are 0.
        let mut declared = sec_vsize;
        if rawptr == 0 && rawsize > 0 {
            declared = declared.max(rawsize);
        }
        sections.push(SectionIn {
            name,
            chars: sec_chars,
            parent: None,
            data: sec_data,
            relocs,
            vsize: sec_vsize,
            declared,
            span: 0,
            align: sec_align,
        });
    }

    let mut symbols: Vec<Option<SymIn>> = Vec::with_capacity(nsym);
    let mut i = 0usize;
    while i < nsym {
        let off = sym_ptr + i * 18;
        if off + 18 > data.len() {
            return Err(format!("object `{label}`: symbol table out of bounds"));
        }
        let raw = &data[off..off + 8];
        let n0 = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        let value = u32::from_le_bytes(data[off + 8..off + 12].try_into().unwrap());
        let section = i16::from_le_bytes([data[off + 12], data[off + 13]]);
        let class = data[off + 16];
        let aux = data[off + 17] as usize;
        if i + aux >= nsym {
            return Err(format!("object `{label}`: truncated auxiliary symbol records"));
        }

        let name = if n0 == 0 {
            let str_off = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize;
            let start = str_base + str_off;
            if start > data.len() {
                return Err(format!("object `{label}`: long symbol name out of bounds"));
            }
            let end = data[start..]
                .iter()
                .position(|b| *b == 0)
                .map(|p| start + p)
                .unwrap_or(data.len());
            String::from_utf8_lossy(&data[start..end]).into_owned()
        } else {
            String::from_utf8_lossy(raw.split(|b| *b == 0).next().unwrap()).into_owned()
        };
        // A section symbol (static, named after its section, with at least
        // one auxiliary record) carries the section's true length in the
        // first four bytes of that record. This is the authoritative size
        // for sections whose header fields are all zero.
        if class == 3 && aux >= 1 && section > 0 {
            let idx = section as usize - 1;
            if let Some(sec) = sections.get_mut(idx) {
                if sec.name == name {
                    let aux_off = off + 18;
                    if aux_off + 4 <= data.len() {
                        let len = u32::from_le_bytes(
                            data[aux_off..aux_off + 4].try_into().unwrap(),
                        );
                        sec.declared = sec.declared.max(len);
                        if data[aux_off + 14] == 5 {
                            let parent = u16::from_le_bytes(
                                data[aux_off + 12..aux_off + 14].try_into().unwrap()
                            ) as usize;
                            if parent == 0 || parent > nsec || parent == idx + 1 {
                                return Err(format!("object `{label}`: invalid associative parent {parent} for section {}", idx + 1));
                            }
                            sec.parent = Some(parent - 1);
                        }
                    }
                }
            }
        }
        symbols.push(Some(SymIn {
            name,
            typ: u16::from_le_bytes([data[off + 14], data[off + 15]]),
            section,
            value,
            class,
        }));
        for _ in 0..aux {
            symbols.push(None);
        }
        i += 1 + aux;
    }

    // Derive each section's reserved span from its defined symbols. The COFF
    // header VirtualSize can be 0 for a BSS section that still holds statics;
    // trusting the header alone leaves those globals in an unreserved gap.
    for sym in symbols.iter().flatten() {
        if sym.section > 0 && !sym.name.is_empty() {
            let idx = sym.section as usize - 1;
            if let Some(sec) = sections.get_mut(idx) {
                sec.span = sec.span.max(sym.value.saturating_add(8));
            }
        }
    }

    Ok(ObjIn {
        label: label.to_string(),
        sections,
        symbols,
    })
}


#[cfg(all(any(all(test, feature = "private-win64-deadline-fixture"), feature = "win64-stock-deadline-native"), target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod deadline_fixture {
    use super::*;
    use crate::typed_deadline_fixture_emit::{AuthoredCoff, ObjectRole, PRINT};
    use sha2::{Digest, Sha256};

    fn authored_names(role: ObjectRole) -> [&'static str; 3] {
        let s = role.symbols();
        ["main", s.pc0, s.pc1]
    }

    fn runtime_names(role: ObjectRole) -> [&'static str; 6] {
        let s = role.symbols();
        [s.start, s.enter, s.submit, s.observe, s.fail, PRINT]
    }

    fn unique_definition<'a>(obj: &'a ObjIn, name: &str) -> Result<&'a SymIn, String> {
        let mut symbols = obj.symbols.iter().flatten().filter(|sym| sym.name == name);
        let sym = symbols.next().ok_or_else(|| format!("{}: missing {name}", obj.label))?;
        let defined = sym.class == 2 && sym.section > 0
            && obj.sections.get(sym.section as usize - 1).is_some_and(|sec| {
                map_section(&sec.name) == Some(".text") && (sym.value as usize) < sec.data.len()
            });
        if !defined || symbols.next().is_some() {
            return Err(format!("{}: expected a unique strong code definition for {name}", obj.label));
        }
        Ok(sym)
    }

    fn imports_from_text<'a>(
        obj: &'a ObjIn, section: &'a SectionIn, begin: u32,
    ) -> Result<Vec<&'a str>, String> {
        section.relocs.iter().filter(|rel| rel.offset >= begin).map(|rel| {
            let target = obj.symbols.get(rel.sym as usize).and_then(Option::as_ref)
                .ok_or_else(|| format!("{}: invalid code relocation", obj.label))?;
            if (rel.offset as usize).checked_add(4).is_none_or(|end| end > section.data.len())
                || !(4..=9).contains(&rel.typ) || target.section != 0 || target.class != 2
            {
                return Err(format!("{}: expected an actual rel32 import for {}", obj.label, target.name));
            }
            Ok(target.name.as_str())
        }).collect()
    }

    fn require_authored(obj: &ObjIn, role: ObjectRole) -> Result<(), String> {
        let names = role.symbols();
        let pc0 = unique_definition(obj, names.pc0)?;
        let pc1 = unique_definition(obj, names.pc1)?;
        let main = unique_definition(obj, "main")?;
        let section = &obj.sections[main.section as usize - 1];
        let outward_text_definitions = obj.symbols.iter().flatten().filter(|sym| {
            sym.class == 2 && sym.section > 0
                && obj.sections.get(sym.section as usize - 1)
                    .is_some_and(|sec| map_section(&sec.name) == Some(".text"))
        }).count();
        if outward_text_definitions != authored_names(role).len()
            || pc0.section != main.section || pc1.section != main.section
            || !(pc0.value < pc1.value && pc1.value < main.value)
            || section.relocs.iter().any(|rel| rel.offset < main.value)
            || obj.sections.iter().enumerate().any(|(index, sec)| {
                index != main.section as usize - 1 && map_section(&sec.name) == Some(".text")
                    && !sec.relocs.is_empty()
            })
        {
            return Err("expected two pure authored turns preceding exactly one relocated main".into());
        }
        let mut edges = imports_from_text(obj, section, main.value)?;
        edges.sort_unstable();
        let mut expected = [names.enter, names.submit, names.observe, names.fail, PRINT];
        expected.sort_unstable();
        if edges != expected {
            return Err(format!("expected exactly the private main relocation edges; got {edges:?}"));
        }
        Ok(())
    }

    #[cfg(all(test, feature = "private-win64-deadline-fixture"))]
    pub(in crate::linker) fn validate(authored: &AuthoredCoff) -> Result<(), String> {
        validate_role(authored, ObjectRole::Fixture)
    }

    pub(in crate::linker) fn validate_role(
        authored: &AuthoredCoff, role: ObjectRole,
    ) -> Result<(), String> {
        if authored.role() != role {
            return Err("authored deadline COFF is sealed for a different object role".into());
        }
        require_authored(&parse_coff(authored.bytes(), "authored deadline")?, role)
    }

    fn exact_bytes(bytes: &[u8], sha: &[u8; 32], role: &str) -> Result<(), String> {
        let actual: [u8; 32] = Sha256::digest(bytes).into();
        if &actual != sha {
            return Err(format!("measured private {role} did not match its exact SHA-256"));
        }
        Ok(())
    }

    fn has_text_import(obj: &ObjIn, name: &str) -> bool {
        obj.sections.iter().filter(|sec| map_section(&sec.name) == Some(".text")).any(|sec| {
            sec.relocs.iter().any(|rel| {
                (4..=9).contains(&rel.typ)
                    && (rel.offset as usize).checked_add(4).is_some_and(|end| end <= sec.data.len())
                    && obj.symbols.get(rel.sym as usize).and_then(Option::as_ref).is_some_and(|sym| {
                        sym.section == 0 && sym.class == 2 && sym.name == name
                    })
            })
        })
    }

    fn require_runtime(runtime: &ObjIn, role: ObjectRole) -> Result<(), String> {
        for name in runtime_names(role) { unique_definition(runtime, name)?; }
        for name in authored_names(role) {
            if !has_text_import(runtime, name) {
                return Err(format!("deadline runtime did not call authored {name}"));
            }
        }
        if role.strictly_bound_runtime() {
            // The full FS also contains ordinary entry stubs. Their references
            // cannot substitute for the chosen production startup's own call.
            let startup = unique_definition(runtime, role.symbols().start)?;
            let sec = &runtime.sections[startup.section as usize - 1];
            let end = runtime.symbols.iter().flatten().filter(|s| {
                s.class == 2 && s.section == startup.section && s.value > startup.value
            }).map(|s| s.value as usize).min().unwrap_or(sec.data.len()).min(sec.data.len());
            let selected_calls_main = sec.relocs.iter().any(|rel| {
                rel.offset >= startup.value && (4..=9).contains(&rel.typ)
                    && (rel.offset as usize).checked_add(4).is_some_and(|n| n <= end)
                    && runtime.symbols.get(rel.sym as usize).and_then(Option::as_ref)
                        .is_some_and(|s| s.section == 0 && s.class == 2 && s.name == "main")
            });
            if !selected_calls_main {
                return Err("selected production deadline startup does not call authored main".into());
            }
        }
        Ok(())
    }

    pub(in crate::linker) fn validate_roles(
        authored: &AuthoredCoff, fs: &[u8], fs_sha: &[u8; 32],
        stack: &[u8], stack_sha: &[u8; 32], role: ObjectRole,
    ) -> Result<(), String> {
        validate_role(authored, role)?;
        exact_bytes(fs, fs_sha, "runtime")?;
        exact_bytes(stack, stack_sha, "stack companion")?;
        if fs == stack || fs == authored.bytes() || stack == authored.bytes() {
            return Err("private verifier requires three distinct object roles".into());
        }
        let user = parse_coff(authored.bytes(), "authored deadline")?;
        let runtime = parse_coff(fs, "qualified deadline FS")?;
        let stack = parse_coff(stack, "qualified private stack")?;

        // A sealed authored Production object must not allow private probe
        // names elsewhere. Check all three inputs before validating the
        // chosen runtime shape, so a mistyped runtime never hides the
        // foreign-symbol refusal behind a missing production definition.
        for object in [&user, &runtime, &stack] {
            for symbol in object.symbols.iter().flatten() {
                if role.foreign_namespaces().iter().any(|prefix| symbol.name.starts_with(*prefix)) {
                    return Err(format!("foreign authored deadline role symbol: {}", symbol.name));
                }
            }
        }

        require_runtime(&runtime, role)?;
        unique_definition(&stack, "__chkstk")?;
        let defined_here = |obj: &ObjIn, name: &str| {
            obj.symbols.iter().flatten().any(|sym| sym.section > 0 && sym.name == name)
        };
        if runtime_names(role).iter().any(|name| defined_here(&user, name) || defined_here(&stack, name))
            || authored_names(role).iter().any(|name| defined_here(&runtime, name) || defined_here(&stack, name))
            || defined_here(&user, "__chkstk") || defined_here(&runtime, "__chkstk")
        {
            return Err("private deadline symbol appeared outside its sole approved object role".into());
        }
        if role.strictly_bound_runtime() {
            unique_definition(&stack, "_chkstk")?;
            if defined_here(&user, "_chkstk") || defined_here(&runtime, "_chkstk") {
                return Err("deadline stack companion is not the sole stack owner".into());
            }
        }
        Ok(())
    }

    #[cfg(all(test, feature = "private-win64-deadline-fixture"))]
    pub(in crate::linker) fn link_expiry(
        authored: &AuthoredCoff, fs: &[u8], fs_sha: &[u8; 32],
        stack: &[u8], stack_sha: &[u8; 32], exe: &Path,
    ) -> Result<(crate::PeRuntimeSections, super::super::DeadlineLinkedEvidence), AotError> {
        link_with_evidence(authored, fs, fs_sha, stack, stack_sha, ObjectRole::ExpiryFixture,
            |image| write_pe_output(exe, &image, false))
    }

    #[cfg(all(test, feature = "private-win64-deadline-fixture"))]
    pub(in crate::linker) fn link(
        authored: &AuthoredCoff, fs: &[u8], fs_sha: &[u8; 32],
        stack: &[u8], stack_sha: &[u8; 32], exe: &Path,
    ) -> Result<crate::PeRuntimeSections, AotError> {
        let role = ObjectRole::Fixture;
        validate_roles(authored, fs, fs_sha, stack, stack_sha, role).map_err(AotError::linker_internal)?;
        link_image(&[authored.bytes(), fs, stack], exe, crate::WindowsSubsystem::Console, role.symbols().start)
    }


    fn mapped_address(
        objs: &[ObjIn], owner: usize, name: &str, globals: &HashMap<String, u32>,
        chunk_base: &HashMap<(usize, usize), u32>,
    ) -> Result<u32, String> {
        let sym = unique_definition(&objs[owner], name)?;
        let base = chunk_base.get(&(owner, sym.section as usize - 1))
            .ok_or_else(|| format!("live code did not map object role {owner} symbol {name}"))?;
        let addr = base.checked_add(sym.value).ok_or("mapped symbol RVA overflow")?;
        if globals.get(name).copied() != Some(addr) {
            return Err(format!("global {name} does not bind the live object role {owner}"));
        }
        Ok(addr)
    }

    fn final_text(text: &OutSec, rva: u32, len: usize) -> Option<&[u8]> {
        let off = rva.checked_sub(text.vaddr)? as usize;
        text.data.get(off..off.checked_add(len)?)
    }

    fn actual_runtime_call(
        runtime: &ObjIn, chunk_base: &HashMap<(usize, usize), u32>,
        text: &OutSec, destination: &str, target_rva: u32, selected_entry: Option<&SymIn>,
    ) -> Result<u32, String> {
        let mut proven = None;
        for (idx, sec) in runtime.sections.iter().enumerate() {
            let Some(&base) = chunk_base.get(&(1, idx)) else { continue };
            if map_section(&sec.name) != Some(".text") {
                continue;
            }
            let (start, end) = if let Some(entry) = selected_entry {
                if entry.section as usize - 1 != idx {
                    continue;
                }
                let end = runtime.symbols.iter().flatten().filter(|s| {
                    s.class == 2 && s.section == entry.section && s.value > entry.value
                }).map(|s| s.value as usize).min().unwrap_or(sec.data.len()).min(sec.data.len());
                (entry.value as usize, end)
            } else {
                (0, sec.data.len())
            };
            for relocation in &sec.relocs {
                let Some(symbol) = runtime.symbols.get(relocation.sym as usize).and_then(Option::as_ref)
                    else { continue };
                if symbol.name != destination || symbol.section != 0 || symbol.class != 2 {
                    continue;
                }
                let off = relocation.offset as usize;
                let tail = off.checked_add(4).ok_or("runtime call field overflow")?;
                let Some(opcode) = off.checked_sub(1) else { continue };
                if opcode < start || tail > end {
                    continue; // not inside the actual requested live code contribution
                }
                if relocation.typ != IMAGE_REL_AMD64_REL32
                    || sec.data.get(opcode) != Some(&0xE8)
                    || sec.data.get(off..tail) != Some(&[0, 0, 0, 0][..])
                {
                    return Err(format!("live FS edge to {destination} is not a zero-addend E8 REL32 call"));
                }
                let field = base.checked_add(relocation.offset).ok_or("runtime call RVA overflow")?;
                let linked = final_text(text, field.checked_sub(1).ok_or("missing call opcode")?, 5)
                    .ok_or_else(|| format!("linked call to {destination} is outside final .text"))?;
                let disp = i32::from_le_bytes(linked[1..].try_into().unwrap());
                if linked[0] != 0xE8 || i64::from(field) + 4 + i64::from(disp) != i64::from(target_rva)
                    || proven.replace(field).is_some()
                {
                    return Err(format!("final live FS call to {destination} is misbound or ambiguous"));
                }
            }
        }
        proven.ok_or_else(|| format!("no relocated live FS call to authored {destination}"))
    }

    pub(super) fn linked_evidence(
        objs: &[ObjIn], chunk_base: &HashMap<(usize, usize), u32>,
        text: &OutSec, globals: &HashMap<String, u32>, entry: u32, role: ObjectRole,
    ) -> Result<super::super::DeadlineLinkedEvidence, String> {
        let names = role.symbols();
        let user = objs.first().ok_or("missing authored role")?;
        let runtime = objs.get(1).ok_or("missing checked FS role")?;
        let startup = unique_definition(runtime, names.start)?;
        if mapped_address(objs, 1, names.start, globals, chunk_base)? != entry {
            return Err("PE entry does not map the selected authored deadline startup".into());
        }
        let main = mapped_address(objs, 0, "main", globals, chunk_base)?;
        let pc0 = mapped_address(objs, 0, names.pc0, globals, chunk_base)?;
        let pc1 = mapped_address(objs, 0, names.pc1, globals, chunk_base)?;
        let authored = [
            unique_definition(user, names.pc0)?,
            unique_definition(user, names.pc1)?,
            unique_definition(user, "main")?,
        ];
        if !(pc0 < pc1 && pc1 < main) || authored.iter().any(|s| s.section != authored[0].section) {
            return Err("authored turns did not map to ordered disjoint code spans".into());
        }
        let source = &user.sections[authored[0].section as usize - 1].data;
        let turn = |index: usize, rva: u32| {
            let begin = authored[index].value as usize;
            let end = authored[index + 1].value as usize;
            let original = source.get(begin..end).filter(|s| !s.is_empty())
                .ok_or("authored turn has no original byte range")?;
            if final_text(text, rva, original.len()) != Some(original) {
                return Err("authored turn bytes were not preserved in linked .text");
            }
            Ok((rva, original.to_vec()))
        };
        let turns = [turn(0, pc0)?, turn(1, pc1)?];
        let calls = [
            (actual_runtime_call(runtime, chunk_base, text, "main", main, Some(startup))?, main),
            (actual_runtime_call(runtime, chunk_base, text, names.pc0, pc0, None)?, pc0),
            (actual_runtime_call(runtime, chunk_base, text, names.pc1, pc1, None)?, pc1),
        ];
        Ok(super::super::DeadlineLinkedEvidence { entry, turns, calls })
    }

    // Path writers remain test-only; production returns an image buffer to
    // the external no-replace publisher only after the same joined proof.
    #[cfg(all(test, feature = "private-win64-deadline-fixture"))]
    pub(in crate::linker) fn link_production(
        authored: &AuthoredCoff, fs: &[u8], fs_sha: &[u8; 32],
        stack: &[u8], stack_sha: &[u8; 32], exe: &Path,
    ) -> Result<(crate::PeRuntimeSections, super::super::DeadlineLinkedEvidence), AotError> {
        link_with_evidence(authored, fs, fs_sha, stack, stack_sha, ObjectRole::Production,
            |image| write_pe_output(exe, &image, true))
    }

    #[cfg(all(feature = "win64-stock-deadline-native", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(in crate::linker) fn link_production_bytes(
        authored: &AuthoredCoff, fs: &[u8], fs_sha: &[u8; 32],
        stack: &[u8], stack_sha: &[u8; 32],
    ) -> Result<(Vec<u8>, crate::PeRuntimeSections, super::super::DeadlineLinkedEvidence), AotError> {
        let mut pe = None;
        let (stats, evidence) = link_with_evidence(
            authored, fs, fs_sha, stack, stack_sha, ObjectRole::Production,
            |image| { pe = Some(image); Ok(()) },
        )?;
        let pe = pe.ok_or_else(|| AotError::linker_internal("missing joined deadline PE image"))?;
        Ok((pe, stats, evidence))
    }

    fn link_with_evidence(
        authored: &AuthoredCoff, fs: &[u8], fs_sha: &[u8; 32],
        stack: &[u8], stack_sha: &[u8; 32], role: ObjectRole,
        output: impl FnOnce(Vec<u8>) -> Result<(), AotError>,
    ) -> Result<(crate::PeRuntimeSections, super::super::DeadlineLinkedEvidence), AotError> {
        validate_roles(authored, fs, fs_sha, stack, stack_sha, role).map_err(AotError::linker_internal)?;
        let mut evidence = None;
        let stats = link_image_inner(
            &[authored.bytes(), fs, stack], crate::WindowsSubsystem::Console,
            role.symbols().start, false, Some((role, &mut evidence)), output,
        )?;
        let evidence = evidence.ok_or_else(|| AotError::linker_internal("missing linked deadline evidence"))?;
        Ok((stats, evidence))
    }

}

#[cfg(all(test, feature = "private-win64-deadline-fixture", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) use deadline_fixture::{
    link as link_authored_deadline, link_production as link_production_authored_deadline,
    link_expiry as link_authored_deadline_expiry, validate as validate_authored_deadline,
};
#[cfg(all(test, feature = "private-win64-deadline-fixture", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) use deadline_fixture::validate_roles as validate_authored_deadline_roles;
#[cfg(all(feature = "win64-stock-deadline-native", target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) use deadline_fixture::link_production_bytes as link_production_deadline_bytes;

const TYPED_START: &str = "wang_typed_mainCRTStartup";
const TYPED_DEFS: [&str; 5] = [
    TYPED_START, "wang_task_i32_root_enter", "wang_task_i32_submit",
    "wang_task_i32_observe", "wang_task_i32_fail",
];

/// Reject stale, undefined, ambiguous or non-code FS hooks before output.
pub(super) fn verify_typed_runtime(bytes: &[u8]) -> Result<(), String> {
    verify_typed_defs(bytes, &TYPED_DEFS)
}

#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
mod typed_frame_role;

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
pub(super) fn verify_typed_frame_runtime(bytes: &[u8]) -> Result<(), String> {
    typed_frame_role::verify(bytes)
}

fn verify_typed_defs(bytes: &[u8], definitions: &[&str]) -> Result<(), String> {
    let obj = parse_coff(bytes, "typed FS runtime")?;
    for &name in definitions {
        let mut symbols = obj.symbols.iter().flatten().filter(|s| s.name == name);
        let valid = symbols.next().is_some_and(|s| {
            s.class == 2 && s.section > 0
                && obj.sections.get(s.section as usize - 1).is_some_and(|sec| {
                    map_section(&sec.name) == Some(".text") && (s.value as usize) < sec.data.len()
                })
        });
        if !valid || symbols.next().is_some() {
            return Err(format!("E_TYPED_TASK_EXECUTOR: missing or inconsistent FS definition: {name}"));
        }
    }
    Ok(())
}

/// Identity of the selected FS contribution before section reachability/layout.
struct OrdinaryFsStartup {
    section: usize,
    offset: u32,
    raw_len: u32,
}

const ORDINARY_FS_OBJECT: usize = 1;

fn verify_ordinary_fs_startup(objs: &[ObjIn], startup: &str) -> Result<OrdinaryFsStartup, AotError> {
    let mut providers = objs.iter().enumerate().flat_map(|(index, obj)| {
        obj.symbols.iter().flatten().filter(move |sym| {
            sym.name == startup && sym.class == 2 && sym.section > 0
        }).map(move |sym| (index, obj, sym))
    });
    if let Some((ORDINARY_FS_OBJECT, obj, sym)) = providers.next() {
        let section = sym.section as usize - 1;
        if let Some(sec) = obj.sections.get(section) {
            if providers.next().is_none() && sym.typ == 0x20
                && map_section(&sec.name) == Some(".text")
                && sec.chars & IMAGE_SCN_MEM_EXECUTE != 0
                && (sym.value as usize) < sec.data.len()
            {
                return Ok(OrdinaryFsStartup {
                    section, offset: sym.value, raw_len: sec.data.len() as u32,
                });
            }
        }
    }
    Err(AotError::linker_internal(format!(
        "ordinary Win64 startup {startup} must be unique executable code in the selected FS runtime"
    )))
}

impl OrdinaryFsStartup {
    fn mapped_rva(&self, text: &OutSec, entry: u32) -> Option<u32> {
        let chunk = text.chunks.iter().find(|chunk| {
            chunk.obj == ORDINARY_FS_OBJECT && chunk.sec == self.section
        })?;
        let start = text.vaddr.checked_add(chunk.out_off)?;
        let end = start.checked_add(self.raw_len)?;
        let expected = start.checked_add(self.offset)?;
        let raw_end = chunk.out_off.checked_add(self.raw_len)?;
        if entry != expected || expected >= end || raw_end as usize > text.data.len()
            || raw_end > text.vsize || text.chars & IMAGE_SCN_MEM_EXECUTE == 0
        {
            return None;
        }
        Some(expected)
    }
}

fn verify_ordinary_pe_entry(image: &[u8], expected: u32, text_rva: u32) -> Result<(), AotError> {
    use object::{LittleEndian, Object, ObjectSection, SectionFlags};

    let invalid = || AotError::linker_internal("final Win64 PE did not map its selected FS startup");
    let pe = object::read::pe::PeFile64::parse(image).map_err(|_| invalid())?;
    let header = &pe.nt_headers().optional_header;
    let text = pe.section_by_name(".text").ok_or_else(invalid)?;
    let entry = pe.entry().checked_sub(pe.relative_address_base()).ok_or_else(invalid)?;
    let actual_text = text.address().checked_sub(pe.relative_address_base()).ok_or_else(invalid)?;
    let offset = expected.checked_sub(text_rva).ok_or_else(invalid)?;
    let raw = text.data().map_err(|_| invalid())?;
    if entry != u64::from(expected) || actual_text != u64::from(text_rva)
        || expected >= header.size_of_image.get(LittleEndian)
        || u64::from(offset) >= text.size() || offset as usize >= raw.len()
        || !matches!(text.flags(), SectionFlags::Coff { characteristics }
            if characteristics.contains(object::pe::IMAGE_SCN_MEM_EXECUTE))
    {
        return Err(invalid());
    }
    Ok(())
}

/// Link a list of COFF objects into a PE32+ executable.
///
/// `objects[0]` is the generated code object; remaining entries are
/// precompiled freestanding runtime objects. The list is generic — callers may
/// pass any number of runtime objects (e.g. a future `runtime_types` object).
pub(super) fn build_pe32plus(
    objects: &[&[u8]], subsystem: crate::WindowsSubsystem,
) -> Result<(Vec<u8>, crate::PeRuntimeSections), AotError> {
    prepare_image(objects, subsystem, "mainCRTStartup", true)
}

fn prepare_image(
    objects: &[&[u8]], subsystem: crate::WindowsSubsystem, startup: &str, require_ordinary_fs_entry: bool,
) -> Result<(Vec<u8>, crate::PeRuntimeSections), AotError> {
    let mut bytes = None;
    let stats = link_image_inner(objects, subsystem, startup, require_ordinary_fs_entry,
        #[cfg(all(any(all(test, feature = "private-win64-deadline-fixture"), feature = "win64-stock-deadline-native"), target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        None,
        |image| { bytes = Some(image); Ok(()) },
    )?;
    let bytes = bytes.ok_or_else(|| AotError::linker_internal("COFF link completed without a PE image"))?;
    Ok((bytes, stats))
}

#[cfg(test)]
pub fn link_pe32plus(
    objects: &[&[u8]], exe: &Path, subsystem: crate::WindowsSubsystem,
) -> Result<crate::PeRuntimeSections, AotError> {
    link_image(objects, exe, subsystem, "mainCRTStartup")
}

pub(super) fn build_typed_pe32plus(
    objects: &[&[u8]],
) -> Result<(Vec<u8>, crate::PeRuntimeSections), AotError> {
    let fs = objects.get(1).ok_or_else(|| AotError::linker_internal("missing typed FS object"))?;
    verify_typed_runtime(fs).map_err(AotError::linker_internal)?;
    prepare_image(objects, crate::WindowsSubsystem::Console, TYPED_START, false)
}

#[cfg(test)]
pub(super) fn link_typed_pe32plus(
    objects: &[&[u8]], exe: &Path,
) -> Result<crate::PeRuntimeSections, AotError> {
    let (bytes, sections) = build_typed_pe32plus(objects)?;
    write_pe_output(exe, &bytes, false)?;
    Ok(sections)
}

fn link_image(
    objects: &[&[u8]], exe: &Path, subsystem: crate::WindowsSubsystem, startup: &str,
) -> Result<crate::PeRuntimeSections, AotError> {
    link_image_inner(objects, subsystem, startup, false,
        #[cfg(all(any(all(test, feature = "private-win64-deadline-fixture"), feature = "win64-stock-deadline-native"), target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        None,
        |image| write_pe_output(exe, &image, false),
    )
}

fn link_image_inner(
    objects: &[&[u8]], subsystem: crate::WindowsSubsystem, startup: &str, require_ordinary_fs_entry: bool,
    #[cfg(all(any(all(test, feature = "private-win64-deadline-fixture"), feature = "win64-stock-deadline-native"), target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    deadline_evidence: Option<(
        crate::typed_deadline_fixture_emit::ObjectRole,
        &mut Option<super::DeadlineLinkedEvidence>,
    )>,
    output: impl FnOnce(Vec<u8>) -> Result<(), AotError>,
) -> Result<crate::PeRuntimeSections, AotError> {
    if objects.is_empty() {
        return Err(AotError::linker_internal(
            "self-link: no COFF objects provided",
        ));
    }
    let mut objs: Vec<ObjIn> = objects
        .iter()
        .enumerate()
        .map(|(i, bytes)| {
            parse_coff(bytes, &format!("object#{i}")).map_err(AotError::linker_internal)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let ordinary_startup = if require_ordinary_fs_entry {
        Some(verify_ordinary_fs_startup(&objs, startup)?)
    } else {
        None
    };
    if startup == TYPED_START && objs.iter().enumerate().any(|(i, obj)| {
        i != 1 && obj.symbols.iter().flatten().any(|s| {
            s.class == 2 && s.section > 0 && TYPED_DEFS.contains(&s.name.as_str())
        })
    }) {
        return Err(AotError::linker_internal("typed startup or task hook outside FS object"));
    }
    let plan = reach::plan_for(&mut objs, startup).map_err(AotError::linker_internal)?;

    let order = SECTION_ORDER;
    let mut out: HashMap<&str, OutSec> = HashMap::new();
    for &name in &order {
        let chars = if name == ".text" {
            IMAGE_SCN_CNT_CODE | IMAGE_SCN_MEM_EXECUTE | IMAGE_SCN_MEM_READ
        } else if name == ".data" {
            IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_WRITE
        } else {
            IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ
        };
        out.insert(
            name,
            OutSec {
                chunks: Vec::new(),
                data: Vec::new(),
                vaddr: 0,
                vsize: 0,
                chars,
                bss: false,
                desc_rva: 0,
                iat_rva: 0,
                span_end: 0,
            },
        );
    }

    // Collect chunks first (input section order is arbitrary; BSS may sit
    // before initialized data), then lay non-empty chunks out in order so an
    // empty chunk records the trailing offset instead of offset 0.
    for (oi, obj) in objs.iter().enumerate() {
        for (si, sec) in obj.sections.iter().enumerate() {
            let Some(oname) = map_section(&sec.name) else {
                continue;
            };
            if !plan.live.contains(&(oi, si)) { continue; }
            out.get_mut(oname).unwrap().chunks.push(Chunk {
                obj: oi,
                sec: si,
                out_off: 0,
            });
        }
    }

    // Base RVA of each input chunk, so symbol resolution never borrows `out`.
    let mut chunk_base: HashMap<(usize, usize), u32> = HashMap::new();

    let mut globals: HashMap<String, u32> = HashMap::new();

    // Lay out only retained contributions, preserving original input order.
    for &name in &order {
        let out_sec = out.get_mut(name).unwrap();
        let mut chunks: Vec<Chunk> = std::mem::take(&mut out_sec.chunks);
        let mut off: u32 = 0;
        let mut kept: Vec<Chunk> = Vec::new();
        let mut empty: Vec<Chunk> = Vec::new();
        for chunk in chunks.drain(..) {
            let sec = &objs[chunk.obj].sections[chunk.sec];
            let dlen = sec.data.len() as u32;
            if dlen == 0 {
                empty.push(chunk);
                continue;
            }
            // Honour the input section's declared alignment: MSVC relies on
            // it for `.text$mn` function entries and `.rdata` SIMD constants,
            // so packing contributions byte-to-byte faults at runtime.
            // RUNTIME_FUNCTION is an array of three DWORDs. A gap between
            // two records would itself be interpreted as part of a record.
            let alignment = if name == ".pdata" { 4 } else { sec.align.max(1) };
            off = align_up(off, alignment);
            let pad = off.saturating_sub(out_sec.data.len() as u32);
            if pad > 0 {
                out_sec.data.extend(std::iter::repeat(0u8).take(pad as usize));
            }
            // A section can declare more than its raw bytes (trailing
            // zero-fill the compiler folded into the header); reserve the
            // declared length rather than truncating it, or symbols past the
            // raw bytes alias the next contribution.
            let take = dlen.max(sec.declared);
            let mut chunk = chunk;
            chunk.out_off = off;
            off += take;
            out_sec.data.extend_from_slice(&sec.data);
            if take > dlen {
                out_sec.data
                    .extend(std::iter::repeat(0u8).take((take - dlen) as usize));
            }
            kept.push(chunk);
        }
        for mut chunk in empty {
            let sec = &objs[chunk.obj].sections[chunk.sec];
            if name == ".data" {
                // Uninitialized contributions (folded `.bss`) each reserve their
                // own span. Giving them all the same trailing offset made every
                // BSS object share one storage region. The size comes from the
                // section symbol's auxiliary `Length` / the uninitialized
                // `SizeOfRawData` first (`declared`), with the symbol-derived
                // `span` only as a fallback for objects that emit no section
                // symbol.
                let span = sec.declared.max(sec.span);
                off = align_up(off, sec.align.max(1));
                chunk.out_off = off;
                off += span;
            } else {
                chunk.out_off = off;
            }
            kept.push(chunk);
        }
        out_sec.span_end = off;
        out_sec.chunks = kept;
    }

    // Collect undefined externals *before* the RVA pass, so the final `.text`
    // length (input code + local builtin stubs + 6-byte import jump thunks) is
    // known before any section base is assigned. Assigning RVAs first and then
    // growing `.text` past its reserved page let the appended stub/thunk bytes
    // spill onto the next section's RVA, corrupting large images.
    let mut imports = Vec::new();
    let mut import_index = HashMap::new();
    let mut builtins = Vec::new();
    for name in plan.externals {
        if builtin_stub(&name).is_some() {
            builtins.push(name);
        } else {
            let dll = external_dll(&name).map_err(AotError::linker_internal)?;
            import_index.insert(name.clone(), imports.len());
            imports.push(Import { name, dll, iat_rva: 0, thunk_rva: 0 });
        }
    }

    // Final `.text` byte count before alignment: input code, one local stub per
    // distinct builtin, one 6-byte `jmp [iat]` thunk per import.
    let text_code_bytes = out[".text"].data.len() as u32;
    let stub_bytes: u32 = builtins
        .iter()
        .map(|n| builtin_stub(n).unwrap().len() as u32)
        .sum();
    let thunk_bytes: u32 = imports.len() as u32 * 6;
    let text_final = align_up(text_code_bytes + stub_bytes + thunk_bytes, 16);

    // Lay out section RVA bases. `.idata` is filled after this pass, so reserve
    // a fixed upper bound up front; the runtime data lives in that reservation.
    let mut cur: u32 = SECTION_ALIGN;
    let mut prev_end: u32 = 0;
    for &name in &order {
        let sec = out.get_mut(name).unwrap();
        sec.vaddr = cur;
        let size = if name == ".text" {
            text_final
        } else if name == ".data" {
            // The layout pass already reserved the folded `.bss` spans and the
            // alignment padding between contributions; `span_end` is the true
            // end of the section. The loader zero-fills past SizeOfRawData.
            sec.span_end.max(sec.data.len() as u32)
        } else if name == ".idata" {
            IDATA_RESERVE
        } else {
            sec.data.len() as u32
        };
        sec.vsize = align_up(size, 16);
        if sec.vaddr < prev_end {
            return Err(AotError::linker_internal(format!(
                "section `{name}` overlaps the previous section (RVA 0x{:x})",
                sec.vaddr
            )));
        }
        prev_end = sec.vaddr + sec.vsize;
        cur = align_up(cur + sec.vsize, SECTION_ALIGN);
    }

    for section in out.values() {
        for chunk in &section.chunks {
            chunk_base.insert((chunk.obj, chunk.sec), section.vaddr + chunk.out_off);
        }
    }

    // Resolve defined globals now that chunk RVAs are known.
    for (oi, obj) in objs.iter().enumerate() {
        for sym in obj.symbols.iter().flatten() {
            if sym.section > 0 && sym.class == 2 && !sym.name.is_empty() {
                if let Some(base) = chunk_base.get(&(oi, sym.section as usize - 1)) {
                    globals
                        .entry(sym.name.clone())
                        .or_insert(base + sym.value);
                }
            }
        }
    }

    build_import_data(&mut out, &mut imports)?;

    // Emit local stub bodies for compiler builtin libcalls, then register their
    // RVAs in the global map so relocations resolve internally.
    {
        let text = out.get_mut(".text").unwrap();
        for name in builtins {
            let rva = text.vaddr + text.data.len() as u32;
            globals.insert(name.clone(), rva);
            text.data.extend_from_slice(builtin_stub(&name).unwrap());
        }
        text.vsize = align_up(text.data.len() as u32, 16);
    }

    // Append import jump thunks to .text: FF 25 <disp32> jmp [iat].
    {
        let text = out.get_mut(".text").unwrap();
        for imp in imports.iter_mut() {
            imp.thunk_rva = text.vaddr + text.data.len() as u32;
            let disp = (imp.iat_rva as i64) - (imp.thunk_rva as i64 + 6);
            text.data.extend_from_slice(&[0xFF, 0x25]);
            text.data.extend_from_slice(&(disp as i32).to_le_bytes());
        }
        text.vsize = align_up(text.data.len() as u32, 16);
    }

    // Apply relocations into merged section data; record 64-bit absolute
    // fixups for the base-relocation directory.
    let mut reloc_rvas: Vec<u32> = Vec::new();
    for (oi, obj) in objs.iter().enumerate() {
        for (si, sec) in obj.sections.iter().enumerate() {
            let Some(oname) = map_section(&sec.name) else {
                continue;
            };
            let Some(&base) = chunk_base.get(&(oi, si)) else { continue };
            let chunk_off = base - out[oname].vaddr;
            let out_sec = out.get_mut(oname).unwrap();
            for reloc in &sec.relocs {
                let target = resolve_sym(
                    &objs,
                    &globals,
                    &import_index,
                    &chunk_base,
                    oi,
                    reloc.sym,
                )
                .map_err(|e| AotError::linker_internal(format!("{} (object `{}`)", e, obj.label)))?;
                let field_rva = out_sec.vaddr + chunk_off + reloc.offset;
                let in_pdata = oname == ".pdata";
                apply_reloc(
                    &mut out_sec.data,
                    chunk_off + reloc.offset,
                    field_rva,
                    reloc.typ,
                    target,
                    &imports,
                    in_pdata,
                    oname,
                )
                .map_err(|e| {
                    let symbol = obj.symbols.get(reloc.sym as usize).and_then(Option::as_ref)
                        .map_or("<missing>", |sym| sym.name.as_str());
                    AotError::linker_internal(format!(
                        "{} (object `{}`, section `{}`, target `{}`, chunk_off={}, reloc_off={}, sec_len={})",
                        e, obj.label, sec.name, symbol, chunk_off, reloc.offset, sec.data.len()
                    ))
                })?;
                if reloc.typ == IMAGE_REL_AMD64_ADDR64 {
                    reloc_rvas.push(field_rva);
                }
            }
        }
    }

    let relocatable = std::env::var("WANG_AOT_RELOC").map(|v| v != "off").unwrap_or(true)
        && !reloc_rvas.is_empty();
    if relocatable {
        build_reloc_section(&mut out, &reloc_rvas)?;
    }

    sort_pdata_by_begin_address(&mut out);

    assert_sections_non_overlapping(&out, relocatable)?;

    let entry = globals
        .get(startup)
        .copied()
        .ok_or_else(|| AotError::linker_internal(format!("runtime entry `{startup}` not found")))?;

    #[cfg(all(any(all(test, feature = "private-win64-deadline-fixture"), feature = "win64-stock-deadline-native"), target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    if let Some((role, capture)) = deadline_evidence {
        *capture = Some(deadline_fixture::linked_evidence(
            &objs, &chunk_base, &out[".text"], &globals, entry, role,
        ).map_err(AotError::linker_internal)?);
    }
    let mapped_startup = ordinary_startup.as_ref().map(|startup| {
        startup.mapped_rva(&out[".text"], entry)
            .ok_or_else(|| AotError::linker_internal("ordinary Win64 startup does not map its selected FS contribution"))
    }).transpose()?;
    let image = encode_pe(&out, &imports, entry, relocatable, subsystem)?;
    if let Some(expected) = mapped_startup {
        verify_ordinary_pe_entry(&image, expected, out[".text"].vaddr)?;
    }
    output(image)?;
    Ok(plan.stats)
}

#[allow(clippy::too_many_arguments)]
fn resolve_sym(
    objs: &[ObjIn],
    globals: &HashMap<String, u32>,
    import_index: &HashMap<String, usize>,
    chunk_base: &HashMap<(usize, usize), u32>,
    oi: usize,
    sym_idx: u32,
) -> Result<Resolved, String> {
    let obj = &objs[oi];
    let sym = obj
        .symbols
        .get(sym_idx as usize)
        .and_then(|s| s.as_ref())
        .ok_or_else(|| format!("relocation symbol index {sym_idx} out of range"))?;
    // `__ImageBase` is an anchor, not the C char defined in runtime.c. MSVC
    // emits `lea reg, [rip+__ImageBase]` and then addresses statics as
    // `reg + RVA` (ADDR32NB), so the symbol must resolve to RVA 0. Binding it
    // to the .data variable instead made `t_sys_handles[id-1]` compute
    // 0x413044 + 0x13B08 and die with an access violation.
    if sym.name == "__ImageBase" {
        return Ok(Resolved::Defined(0));
    }
    // A reference to a non-winning external definition uses the same
    // canonical contribution as the reachability walk. Local names never do.
    if sym.class == 2 {
        if let Some(&rva) = globals.get(&sym.name) {
            return Ok(Resolved::Defined(rva));
        }
    }
    if sym.section > 0 {
        let base = chunk_base
            .get(&(oi, sym.section as usize - 1))
            .ok_or_else(|| format!("symbol `{}` references unmapped section", sym.name))?;
        Ok(Resolved::Defined(base + sym.value))
    } else if sym.section == 0 {
        if let Some(rva) = globals.get(&sym.name) {
            Ok(Resolved::Defined(*rva))
        } else if let Some(&ii) = import_index.get(&sym.name) {
            Ok(Resolved::Import(ii))
        } else {
            Err(format!("unresolved external symbol `{}`", sym.name))
        }
    } else {
        Err(format!(
            "symbol `{}` has special section {}",
            sym.name, sym.section
        ))
    }
}

fn relocation_width(typ: u16) -> Result<usize, String> {
    Ok(match typ {
        IMAGE_REL_AMD64_ADDR64 => 8,
        IMAGE_REL_AMD64_ADDR32
        | IMAGE_REL_AMD64_ADDR32NB
        | IMAGE_REL_AMD64_REL32
        | IMAGE_REL_AMD64_REL32_1
        | IMAGE_REL_AMD64_REL32_2
        | IMAGE_REL_AMD64_REL32_3
        | IMAGE_REL_AMD64_REL32_4
        | IMAGE_REL_AMD64_REL32_5
        | IMAGE_REL_AMD64_SECREL => 4,
        IMAGE_REL_AMD64_SECTION => 2,
        other => return Err(format!("unsupported relocation type {other}")),
    })
}

fn checked_rel32(target_rva: i64, field_rva: u32, trailing: u16) -> Result<i32, String> {
    let next_rva = i64::from(field_rva) + 4 + i64::from(trailing);
    target_rva.checked_sub(next_rva)
        .and_then(|disp| i32::try_from(disp).ok())
        .ok_or_else(|| format!(
            "AMD64 REL32 displacement exceeds signed 32-bit range (adjusted target RVA {target_rva}, \
             next instruction RVA {next_rva}, {trailing} trailing bytes)"
        ))
}

#[allow(clippy::too_many_arguments)]
fn apply_reloc(
    data: &mut [u8],
    field_off: u32,
    field_rva: u32,
    typ: u16,
    target: Resolved,
    imports: &[Import],
    in_pdata: bool,
    out_sec: &str,
) -> Result<(), String> {
    let off = field_off as usize;
    let width = relocation_width(typ)?;
    if off + width > data.len() {
        return Err(format!(
            "relocation field at offset {field_off} overruns section `{out_sec}` \
             (field {width} bytes, section {} bytes)",
            data.len()
        ));
    }
    let def_rva = match target {
        Resolved::Defined(rva) => rva,
        Resolved::Import(ii) => imports[ii].iat_rva,
    };
    // COFF stores the addend inside the field being relocated. MSVC leans on
    // it heavily: .pdata records EndAddress as func + size, and static arrays
    // are addressed as sym + element_index * stride. Overwriting the field
    // without folding the addend in silently retargets every one of those to
    // the symbol itself.
    let addend = match width {
        8 => i64::from_le_bytes(data[off..off + 8].try_into().unwrap()),
        4 => i32::from_le_bytes(data[off..off + 4].try_into().unwrap()) as i64,
        _ => 0,
    };
    let adj_rva = def_rva as i64 + addend;
    match typ {
        IMAGE_REL_AMD64_ADDR64 => {
            let va = (IMAGE_BASE as i64 + adj_rva) as u64;
            data[off..off + 8].copy_from_slice(&va.to_le_bytes());
        }
        IMAGE_REL_AMD64_ADDR32NB => {
            data[off..off + 4].copy_from_slice(&(adj_rva as u32).to_le_bytes());
        }
        IMAGE_REL_AMD64_ADDR32 => {
            let va = (IMAGE_BASE as i64 + adj_rva) as u32;
            data[off..off + 4].copy_from_slice(&va.to_le_bytes());
        }
        IMAGE_REL_AMD64_REL32
        | IMAGE_REL_AMD64_REL32_1
        | IMAGE_REL_AMD64_REL32_2
        | IMAGE_REL_AMD64_REL32_3
        | IMAGE_REL_AMD64_REL32_4
        | IMAGE_REL_AMD64_REL32_5 => {
            if in_pdata {
                data[off..off + 4].copy_from_slice(&(adj_rva as u32).to_le_bytes());
            } else {
                let target_rva = match target {
                    Resolved::Defined(_) => adj_rva,
                    Resolved::Import(ii) => imports[ii].thunk_rva as i64 + addend,
                };
                // IMAGE_REL_AMD64_REL32_N measures from N bytes past the end of
                // the 4-byte field, because the instruction continues after it:
                // cmp byte ptr [rip+d], imm8 ends at P+5 (REL32_1) and
                // mov qword ptr [rip+d], imm32 ends at P+8 (REL32_4).
                let past = typ - IMAGE_REL_AMD64_REL32;
                let disp = checked_rel32(target_rva, field_rva, past)?;
                data[off..off + 4].copy_from_slice(&disp.to_le_bytes());
            }
        }
        IMAGE_REL_AMD64_SECREL => {
            data[off..off + 4].copy_from_slice(&(adj_rva as u32).to_le_bytes());
        }
        IMAGE_REL_AMD64_SECTION => {
            // Section index is recorded per input section; keep as a no-op
            // placeholder because the slice does not emit section-relative
            // index references.
            put16(data, off, 0);
        }
        other => return Err(format!("unsupported relocation type {other}")),
    }
    Ok(())
}

fn build_import_data(
    out: &mut HashMap<&str, OutSec>,
    imports: &mut [Import],
) -> Result<(), AotError> {
    let idata = out.get_mut(".idata").unwrap();
    let base = idata.vaddr;
    let mut buf: Vec<u8> = Vec::new();

    // Hint/name strings, 2-byte aligned.
    let mut name_rva: Vec<u32> = Vec::with_capacity(imports.len());
    for imp in imports.iter() {
        if buf.len() % 2 == 1 {
            buf.push(0);
        }
        name_rva.push(base + buf.len() as u32);
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(imp.name.as_bytes());
        buf.push(0);
    }

    // Group by DLL, in first-appearance order.
    let mut dll_order: Vec<&'static str> = Vec::new();
    let mut dll_members: HashMap<&str, Vec<usize>> = HashMap::new();
    for (ii, imp) in imports.iter().enumerate() {
        if !dll_members.contains_key(imp.dll) {
            dll_order.push(imp.dll);
        }
        dll_members.entry(imp.dll).or_default().push(ii);
    }

    // Per-DLL import lookup table (read-only name thunks) followed by per-DLL
    // IAT (the slots the loader patches). The loader walks each array until a
    // null entry, so every DLL needs its own terminated block: a single shared
    // array that interleaves libraries hands kernel32 the name of a ws2_32
    // export and the process dies with STATUS_ENTRYPOINT_NOT_FOUND.
    let mut dll_ilt: Vec<u32> = Vec::with_capacity(dll_order.len());
    for dll in &dll_order {
        while buf.len() % 8 != 0 {
            buf.push(0);
        }
        dll_ilt.push(base + buf.len() as u32);
        for &ii in dll_members.get(*dll).unwrap() {
            buf.extend_from_slice(&(name_rva[ii] as u64).to_le_bytes());
        }
        buf.extend_from_slice(&0u64.to_le_bytes());
    }

    let mut dll_iat: Vec<u32> = Vec::with_capacity(dll_order.len());
    for dll in &dll_order {
        while buf.len() % 8 != 0 {
            buf.push(0);
        }
        dll_iat.push(base + buf.len() as u32);
        for &ii in dll_members.get(*dll).unwrap() {
            imports[ii].iat_rva = base + buf.len() as u32;
            buf.extend_from_slice(&(name_rva[ii] as u64).to_le_bytes());
        }
        buf.extend_from_slice(&0u64.to_le_bytes());
    }
    idata.iat_rva = dll_iat.first().copied().unwrap_or(0);

    let mut desc_rva: Vec<u32> = Vec::new();
    // DLL names must be laid out *before* the descriptor array: the loader
    // walks descriptors with a fixed 20-byte stride from the import directory
    // RVA, so interleaving a name between two descriptors shifts every later
    // entry and its imports are never resolved. With one DLL the misparse was
    // invisible; the second DLL (ws2_32) then kept its link-time name RVAs in
    // the IAT and the first `call WSAStartup` jumped into the import table.
    let mut dll_rva: Vec<u32> = Vec::with_capacity(dll_order.len());
    for dll in dll_order.iter() {
        while buf.len() % 2 == 1 {
            buf.push(0);
        }
        dll_rva.push(base + buf.len() as u32);
        buf.extend_from_slice(dll.as_bytes());
        buf.push(0);
    }
    for (di, _dll) in dll_order.iter().enumerate() {
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
        desc_rva.push(base + buf.len() as u32);
        buf.extend_from_slice(&dll_ilt[di].to_le_bytes()); // OriginalFirstThunk
        buf.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
        buf.extend_from_slice(&0u32.to_le_bytes()); // ForwarderChain
        buf.extend_from_slice(&dll_rva[di].to_le_bytes()); // Name
        buf.extend_from_slice(&dll_iat[di].to_le_bytes()); // FirstThunk
    }
    // Null terminator descriptor.
    buf.extend_from_slice(&[0u8; 20]);

    idata.data = buf;
    // The section RVA was reserved before the table contents were known; a
    // larger import set must fail loudly instead of silently running past the
    // reservation into unmapped space (the loader then reports
    // STATUS_ENTRYPOINT_NOT_FOUND on a garbage name).
    if idata.data.len() as u32 > IDATA_RESERVE {
        return Err(AotError::linker_internal(format!(
            "import table needs {} bytes but only {} are reserved",
            idata.data.len(),
            IDATA_RESERVE
        )));
    }
    idata.desc_rva = desc_rva.first().copied().unwrap_or(0);
    Ok(())
}

/// Sort `.pdata` runtime-function records by `BeginAddress`.
///
/// The OS resolves unwind info with a binary search over this table
/// (`RtlLookupFunctionEntry`), so out-of-order entries make it miss. Chunks are
/// laid out in object order, which does not imply address order once the
/// matching `.text` contributions interleave.
fn sort_pdata_by_begin_address(out: &mut HashMap<&str, OutSec>) {
    let Some(pdata) = out.get_mut(".pdata") else {
        return;
    };
    let records = pdata.data.len() / 12;
    let mut entries: Vec<[u8; 12]> = (0..records)
        .map(|i| pdata.data[i * 12..i * 12 + 12].try_into().unwrap())
        .collect();
    entries.sort_by_key(|e| u32::from_le_bytes([e[0], e[1], e[2], e[3]]));
    for (i, entry) in entries.iter().enumerate() {
        pdata.data[i * 12..i * 12 + 12].copy_from_slice(entry);
    }
}

/// Build the `.reloc` section: one block per 4 KiB page, DIR64 entries.
fn build_reloc_section(
    out: &mut HashMap<&str, OutSec>,
    reloc_rvas: &[u32],
) -> Result<(), AotError> {
    let mut by_page: HashMap<u32, Vec<u16>> = HashMap::new();
    for &rva in reloc_rvas {
        let page = rva & !0xFFF;
        let off = (rva & 0xFFF) as u16;
        by_page.entry(page).or_default().push((IMAGE_REL_BASED_DIR64 << 12) | off);
    }
    let mut buf: Vec<u8> = Vec::new();
    let mut pages: Vec<u32> = by_page.keys().copied().collect();
    pages.sort_unstable();
    for page in pages {
        let entries = by_page.get(&page).unwrap();
        // SizeOfBlock must include the trailing pad: the loader advances by
        // SizeOfBlock, so recording the unpadded 8 + 2n while the stream is
        // padded to 4 bytes desynchronises every later block and silently
        // drops the remaining base relocations.
        let block_size = align_up(8 + entries.len() as u32 * 2, 4);
        buf.extend_from_slice(&page.to_le_bytes());
        buf.extend_from_slice(&block_size.to_le_bytes());
        for entry in entries {
            buf.extend_from_slice(&entry.to_le_bytes());
        }
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
    }
    let reloc = out.get_mut(".reloc").unwrap();
    let size = u32::try_from(buf.len())
        .map_err(|_| AotError::linker_internal("relocation table exceeds PE32+ size"))?;
    reloc.vaddr.checked_add(size).and_then(|end| end.checked_add(SECTION_ALIGN - 1))
        .ok_or_else(|| AotError::linker_internal("relocation table exceeds image RVA range"))?;
    reloc.vsize = align_up(size, 16);
    reloc.data = buf;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn encode_pe(
    out: &HashMap<&str, OutSec>,
    imports: &[Import],
    entry: u32,
    relocatable: bool,
    subsystem: crate::WindowsSubsystem,
) -> Result<Vec<u8>, AotError> {
    // Emit `.reloc` only when it carries entries; skip the empty section
    // otherwise so the stripped-preferred-base layout stays valid.
    let mut order = SECTION_ORDER.to_vec();
    if !relocatable {
        order.retain(|name| *name != ".reloc");
    }
    // Drop sections that carry neither raw bytes nor reserved virtual space:
    // an empty section still occupying a slot shares its RVA/raw pointer with
    // the following section, which the image loader rejects as a bad image.
    order.retain(|name| {
        let sec = &out[*name];
        !sec.data.is_empty() || sec.vsize > 0 || *name == ".idata"
    });
    let nsec = order.len();

    let opt_hdr_size: u16 = 240;
    let headers_size = align_up(
        0x40 + 20 + opt_hdr_size as u32 + nsec as u32 * 40,
        FILE_ALIGN,
    );

    let mut image = vec![0u8; headers_size as usize];

    image[0] = b'M';
    image[1] = b'Z';
    image[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());

    image[0x40..0x44].copy_from_slice(b"PE\0\0");
    let fh = 0x44;
    image[fh..fh + 2].copy_from_slice(&0x8664u16.to_le_bytes());
    image[fh + 2..fh + 4].copy_from_slice(&(nsec as u16).to_le_bytes());
    image[fh + 4..fh + 8].copy_from_slice(&0u32.to_le_bytes());
    image[fh + 8..fh + 12].copy_from_slice(&0u32.to_le_bytes());
    image[fh + 12..fh + 16].copy_from_slice(&0u32.to_le_bytes());
    image[fh + 16..fh + 18].copy_from_slice(&opt_hdr_size.to_le_bytes());

    // File characteristics. The generated code embeds many absolute 32-bit
    // addresses (switch-free if-chains still take ADDR32 references to statics,
    // string literals and data), but .reloc only carries ADDR64 entries. A
    // DYNAMIC_BASE image that the loader actually rebases therefore leaves every
    // ADDR32 value pointing at the old base, which silently corrupts data
    // pointers (observed as writes into unmapped pages). Pin the image instead:
    // mark relocations stripped so the loader maps it at IMAGE_BASE.
    let mut chars = IMAGE_FILE_EXECUTABLE_IMAGE
        | IMAGE_FILE_LARGE_ADDRESS_AWARE
        | IMAGE_FILE_LINE_NUMS_STRIPPED
        | IMAGE_FILE_LOCAL_SYMS_STRIPPED
        | IMAGE_FILE_RELOCS_STRIPPED;
    let _ = relocatable;
    image[fh + 18..fh + 20].copy_from_slice(&chars.to_le_bytes());

    let oh = 0x58;
    put16(&mut image, oh, 0x20B);
    image[oh + 2] = 14;
    put32(&mut image, oh + 16, entry);
    put32(&mut image, oh + 20, out[".text"].vaddr);
    put64(&mut image, oh + 24, IMAGE_BASE);
    put32(&mut image, oh + 32, SECTION_ALIGN);
    put32(&mut image, oh + 36, FILE_ALIGN);
    put16(&mut image, oh + 40, 6); // MajorOSVersion
    put16(&mut image, oh + 48, 6); // MajorSubsystemVersion
    put32(&mut image, oh + 56, image_size(out, &order)); // SizeOfImage
    put32(&mut image, oh + 60, headers_size); // SizeOfHeaders
    let subsystem = match subsystem {
        crate::WindowsSubsystem::Console => IMAGE_SUBSYSTEM_WINDOWS_CUI,
        crate::WindowsSubsystem::Gui => IMAGE_SUBSYSTEM_WINDOWS_GUI,
    };
    put16(&mut image, oh + 68, subsystem); // Subsystem
    // NX compat only: never advertise DYNAMIC_BASE (see the characteristics
    // note above — ADDR32 references are not covered by the reloc directory).
    let dll_chars: u16 = 0x100;
    put16(&mut image, oh + 70, dll_chars);
    put64(&mut image, oh + 72, 0x100000); // StackReserve
    put64(&mut image, oh + 80, 0x1000); // StackCommit
    put64(&mut image, oh + 88, 0x100000); // HeapReserve
    put64(&mut image, oh + 96, 0x1000); // HeapCommit
    put32(&mut image, oh + 108, 16); // NumberOfRvaAndSizes

    let idata = &out[".idata"];
    let dir = oh + 112;
    let pdata = &out[".pdata"];
    if !pdata.data.is_empty() {
        if pdata.data.len() % 12 != 0 {
            return Err(AotError::linker_internal("incomplete .pdata runtime-function record"));
        }
        put32(&mut image, dir + IMAGE_DIRECTORY_EXCEPTION * 8, pdata.vaddr);
        put32(&mut image, dir + IMAGE_DIRECTORY_EXCEPTION * 8 + 4, pdata.data.len() as u32);
    }
    if !imports.is_empty() {
        put32(&mut image, dir + IMAGE_DIRECTORY_IMPORT * 8, idata.desc_rva);
        put32(&mut image, dir + IMAGE_DIRECTORY_IMPORT * 8 + 4, (20 * (dll_count(imports) + 1)) as u32);
        put32(&mut image, dir + IMAGE_DIRECTORY_IAT * 8, idata.iat_rva);
        put32(
            &mut image,
            dir + IMAGE_DIRECTORY_IAT * 8 + 4,
            ((imports.len() + dll_count(imports)) * 8) as u32,
        );
    }

    let reloc_sec = out.get(".reloc").unwrap();
    if relocatable && !reloc_sec.data.is_empty() {
        put32(&mut image, dir + IMAGE_DIRECTORY_BASE_RELOC * 8, reloc_sec.vaddr);
        put32(
            &mut image,
            dir + IMAGE_DIRECTORY_BASE_RELOC * 8 + 4,
            reloc_sec.data.len() as u32,
        );
    }

    let mut raw_cur = headers_size;
    let mut sec_table = oh + opt_hdr_size as usize;
    for &name in &order {
        let sec = &out[name];
        let sh = sec_table;
        let padded = name.as_bytes();
        image[sh..sh + 8]
            .iter_mut()
            .zip(padded.iter())
            .for_each(|(d, s)| *d = *s);
        put32(&mut image, sh + 8, sec.vsize);
        put32(&mut image, sh + 12, sec.vaddr);
        let raw_size = if sec.bss { 0 } else { align_up(sec.data.len() as u32, FILE_ALIGN) };
        let raw_ptr = if raw_size == 0 { 0 } else { raw_cur };
        put32(&mut image, sh + 16, raw_size);
        put32(&mut image, sh + 20, raw_ptr);
        put32(&mut image, sh + 24, 0);
        put32(&mut image, sh + 28, 0);
        put16(&mut image, sh + 32, 0);
        put16(&mut image, sh + 34, 0);
        put32(&mut image, sh + 36, sec.chars);

        if !sec.bss && !sec.data.is_empty() {
            let start = raw_cur as usize;
            image.extend_from_slice(&sec.data);
            image.resize(start + raw_size as usize, 0);
            raw_cur += raw_size;
        }
        sec_table += 40;
    }

    Ok(image)
}

fn write_pe_output(exe: &Path, image: &[u8], new_only: bool) -> Result<(), AotError> {
    let result = if new_only {
        use std::io::Write;
        std::fs::File::create_new(exe).and_then(|mut f| f.write_all(image))
    } else {
        std::fs::write(exe, image)
    };
    result.map_err(|e| AotError::config(format!("cannot write PE executable {}: {}", exe.display(), e)))?;
    Ok(())
}

fn dll_count(imports: &[Import]) -> usize {
    let mut seen: Vec<&str> = Vec::new();
    for imp in imports {
        if !seen.contains(&imp.dll) {
            seen.push(imp.dll);
        }
    }
    seen.len()
}

fn image_size(out: &HashMap<&str, OutSec>, order: &[&str]) -> u32 {
    let mut last = 0u32;
    for name in order {
        let sec = &out[*name];
        last = last.max(sec.vaddr + sec.vsize);
    }
    align_up(last, SECTION_ALIGN)
}

/// Hard invariant: every retained section's virtual interval
/// `[RVA, RVA + max(VirtualSize, SizeOfRawData))` must be disjoint. A layout
/// that grows a section after its RVA was assigned silently overlaps the next
/// section; failing here deterministically beats emitting a corrupt PE.
fn assert_sections_non_overlapping(
    out: &HashMap<&str, OutSec>,
    relocatable: bool,
) -> Result<(), AotError> {
    let mut order = SECTION_ORDER.to_vec();
    if !relocatable {
        order.retain(|name| *name != ".reloc");
    }
    order.retain(|name| {
        let sec = &out[*name];
        !sec.data.is_empty() || sec.vsize > 0 || *name == ".idata"
    });

    let mut intervals: Vec<(&str, u32, u32)> = Vec::with_capacity(order.len());
    for name in order {
        let sec = &out[name];
        let raw_size = if sec.bss {
            0
        } else {
            align_up(sec.data.len() as u32, FILE_ALIGN)
        };
        let end = sec.vaddr + sec.vsize.max(raw_size);
        intervals.push((name, sec.vaddr, end));
    }
    for i in 0..intervals.len() {
        for j in i + 1..intervals.len() {
            let (na, a0, a1) = intervals[i];
            let (nb, b0, b1) = intervals[j];
            if a0 < b1 && b0 < a1 {
                return Err(AotError::linker_internal(format!(
                    "section `{na}` [0x{a0:x}, 0x{a1:x}) overlaps section `{nb}` \
                     [0x{b0:x}, 0x{b1:x})"
                )));
            }
        }
    }
    Ok(())
}

fn external_dll(symbol: &str) -> Result<&'static str, String> {
    if symbol.starts_with("wang_") {
        return Err(format!(
            "unresolved internal runtime symbol `{symbol}`; run pwsh -NoProfile -File scripts/build-aot-runtime.ps1 and rebuild wang-cli"
        ));
    }
    Ok(dll_for(symbol))
}

#[cfg(test)]
mod dll_classify_test {
    use super::dll_for;

    #[test]
    fn missing_runtime_is_not_a_windows_import() {
        let message = super::external_dll("wang_map_clear").unwrap_err();
        assert!(message.contains("wang_map_clear") && message.contains("build-aot-runtime.ps1"));
        assert_eq!(super::external_dll("GetStdHandle").unwrap(), "kernel32.dll");
    }

    #[test]
    fn known_names_pin_their_dll() {
        assert_eq!(dll_for("WSAStartup"), "ws2_32.dll");
        assert_eq!(dll_for("WSAPoll"), "ws2_32.dll");
        assert_eq!(dll_for("send"), "ws2_32.dll");
        assert_eq!(dll_for("MessageBoxA"), "user32.dll");
        assert_eq!(dll_for("RegOpenKeyExA"), "advapi32.dll");
        assert_eq!(dll_for("BCryptOpenAlgorithmProvider"), "bcrypt.dll");
        assert_eq!(dll_for("NtCreateFile"), "ntdll.dll");
        assert_eq!(dll_for("sqrt"), "msvcrt.dll");
        assert_eq!(dll_for("floor"), "msvcrt.dll");
        assert_eq!(dll_for("atan2"), "msvcrt.dll");
        assert_eq!(dll_for("strtol"), "msvcrt.dll");
    }

    #[test]
    fn kernel32_including_seh_helper_fallback() {
        // A non-whitelisted kernel32 export (structured exception handling)
        // must resolve to kernel32 rather than being rejected.
        assert_eq!(dll_for("AddVectoredExceptionHandler"), "kernel32.dll");
        assert_eq!(dll_for("GetStdHandle"), "kernel32.dll");
        // Unknown symbols fall back to kernel32; the linker does not invent a
        // hard failure for them (export existence is deferred to the loader).
        assert_eq!(dll_for("NotARealExport_xyz"), "kernel32.dll");
    }
}

#[cfg(test)]
mod reloc_fixup_test {
    use super::*;

    #[test]
    fn ordinary_pe_entry_must_be_unique_file_backed_code_in_selected_fs() {
        use object::write::{Object, Symbol, SymbolSection};
        use object::{Architecture, BinaryFormat, Endianness, Object as _, ObjectSection, SectionKind, SymbolFlags, SymbolKind, SymbolScope};

        fn object_with_symbol(name: &str, section: &str, value: u64, bytes: &[u8], is_function: bool, no_execute: bool) -> Vec<u8> {
            let mut obj = Object::new(BinaryFormat::Coff, Architecture::X86_64, Endianness::Little);
            let is_text = section.starts_with(".text");
            let id = obj.add_section(Vec::new(), section.as_bytes().to_vec(), if is_text {
                SectionKind::Text
            } else {
                SectionKind::ReadOnlyData
            });
            obj.append_section_data(id, bytes, 4);
            if no_execute {
                obj.section_mut(id).flags = object::SectionFlags::Coff {
                    characteristics: object::pe::IMAGE_SCN_CNT_INITIALIZED_DATA,
                };
            }
            obj.add_symbol(Symbol {
                name: name.as_bytes().to_vec(), value, size: 0,
                kind: if is_function { SymbolKind::Text } else { SymbolKind::Data },
                scope: SymbolScope::Linkage, weak: false, section: SymbolSection::Section(id),
                flags: SymbolFlags::None,
            });
            obj.write().unwrap()
        }

        let code = object_with_symbol("main", ".text", 0, &[0x90, 0xc3], true, false);
        let fs = object_with_symbol("mainCRTStartup", ".text$entry", 0, &[0xcc, 0xc3], true, false);
        let shadow = object_with_symbol("mainCRTStartup", ".text", 0, &[0xc3], true, false);
        let data = object_with_symbol("mainCRTStartup", ".rdata", 0, &[0xc3], true, false);
        let outside = object_with_symbol("mainCRTStartup", ".text", 8, &[0xc3], true, false);
        let no_execute = object_with_symbol("mainCRTStartup", ".text", 0, &[0xc3], true, true);
        let not_function = object_with_symbol("mainCRTStartup", ".text", 0, &[0xc3], false, false);

        let console = crate::WindowsSubsystem::Console;
        let (linked, _) = build_pe32plus(&[&code, &fs], console).unwrap();
        let pe = object::read::pe::PeFile64::parse(linked.as_slice()).unwrap();
        let text = pe.section_by_name(".text").unwrap();
        let entry = usize::try_from(pe.entry().checked_sub(text.address()).unwrap()).unwrap();
        assert_eq!(text.data().unwrap()[entry..entry + 2], [0xcc, 0xc3]);

        let rva = u32::try_from(pe.entry() - pe.relative_address_base()).unwrap();
        let text_rva = u32::try_from(text.address() - pe.relative_address_base()).unwrap();
        assert!(verify_ordinary_pe_entry(&linked, rva + 1, text_rva).is_err());
        let mut bad_size = linked.clone();
        put32(&mut bad_size, 0x58 + 56, rva);
        assert!(verify_ordinary_pe_entry(&bad_size, rva, text_rva).is_err());

        for objects in [
            &[code.as_slice(), data.as_slice()][..],
            &[code.as_slice(), outside.as_slice()][..],
            &[code.as_slice(), no_execute.as_slice()][..],
            &[code.as_slice(), not_function.as_slice()][..],
            &[shadow.as_slice(), fs.as_slice()][..],
            &[code.as_slice(), fs.as_slice(), shadow.as_slice()][..],
            &[code.as_slice(), code.as_slice(), fs.as_slice()][..],
        ] {
            let error = build_pe32plus(objects, console).err().expect("must reject invalid startup");
            assert!(error.to_string().contains("must be unique executable code in the selected FS runtime"));
        }
    }

    #[test]
    fn rel32_variants_measure_from_past_the_field() {
        let imports: Vec<Import> = Vec::new();
        // IMAGE_REL_AMD64_REL32_N measures from N bytes past the end of the
        // 4-byte field: "cmp byte ptr [rip+d], imm8" ends at P+5 (REL32_1)
        // and "mov qword ptr [rip+d], imm32" ends at P+8 (REL32_4). Treating
        // them all as plain REL32 lands the branch one byte late.
        for (typ, extra) in [
            (IMAGE_REL_AMD64_REL32, 0i64),
            (IMAGE_REL_AMD64_REL32_1, 1),
            (IMAGE_REL_AMD64_REL32_2, 2),
            (IMAGE_REL_AMD64_REL32_3, 3),
            (IMAGE_REL_AMD64_REL32_4, 4),
            (IMAGE_REL_AMD64_REL32_5, 5),
        ] {
            let mut buf = vec![0u8; 32];
            apply_reloc(
                &mut buf,
                8,
                0x1_0000,
                typ,
                Resolved::Defined(0x1_2000),
                &imports,
                false,
                ".text",
            )
            .expect("apply rel32");
            let disp = i32::from_le_bytes(buf[8..12].try_into().unwrap()) as i64;
            assert_eq!(
                disp,
                0x1_2000 - (0x1_0000 + 4 + extra),
                "relocation type {typ}"
            );
        }
    }

    #[test]
    fn rel32_boundaries_fail_closed_without_rewriting_slot() {
        // Fixed four-byte input; only the logical field/symbol RVAs vary.
        // A signed addend brings each valid case exactly onto its limit.
        for typ in IMAGE_REL_AMD64_REL32..=IMAGE_REL_AMD64_REL32_5 {
            let bias = 4 + u32::from(typ - IMAGE_REL_AMD64_REL32);
            let high = (0x100, 0x100 + bias + 0x8000_0000, -1i32, i32::MAX);
            let low = (0x8000_0100, 0x100 + bias - 1, 1i32, i32::MIN);
            for (field, target, addend, expected) in [high, low] {
                let mut slot = addend.to_le_bytes();
                apply_reloc(&mut slot, 0, field, typ, Resolved::Defined(target), &[], false, ".text")
                    .expect("signed endpoint must be represented exactly");
                assert_eq!(i32::from_le_bytes(slot), expected, "relocation type {typ}");

                // Preserve a nonzero addend and move the target one byte
                // farther out rather than relying on an all-zero field.
                let past_limit = if expected == i32::MAX { target + 1 } else { target - 1 };
                let mut slot = addend.to_le_bytes();
                let error = apply_reloc(
                    &mut slot, 0, field, typ, Resolved::Defined(past_limit), &[], false, ".text",
                ).unwrap_err();
                assert!(error.contains("AMD64 REL32 displacement exceeds signed 32-bit range"), "{error}");
                assert_eq!(slot, addend.to_le_bytes(), "rejected relocation type {typ} changed its slot");
            }
        }
    }

    #[test]
    fn addends_are_folded_into_the_symbol_value() {
        let imports: Vec<Import> = Vec::new();
        // COFF keeps the addend inside the field. MSVC uses it for static
        // array elements (sym + index * stride) and for .pdata EndAddress
        // (func + size); dropping it retargets every such fixup to sym.
        let mut buf = vec![0u8; 32];
        buf[8..12].copy_from_slice(&16i32.to_le_bytes());
        apply_reloc(
            &mut buf,
            8,
            0x1_0000,
            IMAGE_REL_AMD64_REL32,
            Resolved::Defined(0x2_0000),
            &imports,
            false,
            ".text",
        )
        .expect("apply rel32");
        let disp = i32::from_le_bytes(buf[8..12].try_into().unwrap()) as i64;
        assert_eq!(disp, (0x2_0000 + 16) - (0x1_0000 + 4));

        let mut buf = vec![0u8; 32];
        buf[4..8].copy_from_slice(&362i32.to_le_bytes());
        apply_reloc(
            &mut buf,
            4,
            0x1_0000,
            IMAGE_REL_AMD64_ADDR32NB,
            Resolved::Defined(0x1_1000),
            &imports,
            false,
            ".pdata",
        )
        .expect("apply addr32nb");
        assert_eq!(
            u32::from_le_bytes(buf[4..8].try_into().unwrap()),
            0x1_1000 + 362
        );
    }

    #[test]
    fn large_renderer_fixups_grow_the_last_section_and_image() {
        let mut out = HashMap::new();
        let mut next = SECTION_ALIGN;
        for name in SECTION_ORDER {
            let span = if name == ".idata" { IDATA_RESERVE } else { SECTION_ALIGN };
            out.insert(name, OutSec {
                chunks: vec![], data: vec![], vaddr: next, vsize: span,
                chars: 0, bss: false, desc_rva: 0, iat_rva: 0, span_end: 0,
            });
            next += span;
        }
        let rvas: Vec<_> = (0..9000).map(|n| 0x1000 + n * 8).collect();
        build_reloc_section(&mut out, &rvas).unwrap();
        let table = &out[".reloc"];
        let end = table.vaddr + table.data.len() as u32;
        assert!(table.data.len() > 0x4000);
        assert!(table.vsize >= table.data.len() as u32);
        assert!(table.vaddr >= out[".idata"].vaddr + IDATA_RESERVE);
        assert_eq!(image_size(&out, &SECTION_ORDER), align_up(end, SECTION_ALIGN));
        assert_sections_non_overlapping(&out, true).unwrap();
    }

    #[test]
    fn base_reloc_blocks_account_for_their_padding() {
        let mut out: std::collections::HashMap<&str, OutSec> =
            std::collections::HashMap::new();
        out.insert(
            ".reloc",
            OutSec {
                chunks: Vec::new(),
                data: Vec::new(),
                vaddr: 0xE000,
                vsize: 0,
                chars: 0,
                bss: false,
                desc_rva: 0,
                iat_rva: 0,
                span_end: 0,
            },
        );
        // Two pages: the second one has a single entry, so its block has to be
        // padded to 4 bytes. The loader advances by SizeOfBlock, so recording
        // the unpadded length desynchronises every later block and silently
        // drops the remaining base relocations under ASLR.
        build_reloc_section(&mut out, &[0x1_0000, 0x1_0008, 0x2_0000])
            .expect("build .reloc");
        let buf = &out.get(".reloc").unwrap().data;
        let mut pos = 0usize;
        let mut blocks = 0usize;
        while pos + 8 <= buf.len() {
            let size =
                u32::from_le_bytes(buf[pos + 4..pos + 8].try_into().unwrap()) as usize;
            assert!(size >= 8 && size % 4 == 0, "bad SizeOfBlock {size}");
            assert!(pos + size <= buf.len(), "block overruns the section");
            pos += size;
            blocks += 1;
        }
        assert_eq!(blocks, 2, "one block per 4 KiB page");
        assert_eq!(pos, buf.len(), "blocks must consume the section exactly");
    }

    #[test]
    fn pdata_records_are_ordered_by_begin_address() {
        let rec = |begin: u32, end: u32| {
            let mut r = [0u8; 12];
            r[0..4].copy_from_slice(&begin.to_le_bytes());
            r[4..8].copy_from_slice(&end.to_le_bytes());
            r
        };
        // Object order is not address order: the second object's function can
        // land below the first one's once .text chunks interleave.
        let mut data = Vec::new();
        for r in [rec(0x3000, 0x3100), rec(0x1000, 0x1200), rec(0x2000, 0x2800)] {
            data.extend_from_slice(&r);
        }
        let mut out: std::collections::HashMap<&str, OutSec> =
            std::collections::HashMap::new();
        out.insert(
            ".pdata",
            OutSec {
                chunks: Vec::new(),
                data,
                vaddr: 0xC000,
                vsize: 0,
                chars: 0,
                bss: false,
                desc_rva: 0,
                iat_rva: 0,
                span_end: 0,
            },
        );
        sort_pdata_by_begin_address(&mut out);
        let data = &out.get(".pdata").unwrap().data;
        let begins: Vec<u32> = data
            .chunks_exact(12)
            .map(|c| u32::from_le_bytes(c[0..4].try_into().unwrap()))
            .collect();
        assert_eq!(begins, vec![0x1000, 0x2000, 0x3000]);
        // Contents other than the sort key must survive untouched.
        let ends: Vec<u32> = data
            .chunks_exact(12)
            .map(|c| u32::from_le_bytes(c[4..8].try_into().unwrap()))
            .collect();
        assert_eq!(ends, vec![0x1200, 0x2800, 0x3100]);
    }
}
#[cfg(test)]
mod builtin_stub_test {
    use super::*;

    /// Index of the first occurrence of the given byte pattern, or None.
    fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    /// Decode a 2-byte short jump at offset `at` and return its target.
    fn jump_target(stub: &[u8], at: usize) -> usize {
        assert!(
            stub[at] == 0xeb || (stub[at] & 0xf0) == 0x70,
            "expected a short jump at {at:#x}, found {:#04x}",
            stub[at]
        );
        let rel = stub[at + 1] as i8;
        (at as isize + 2 + rel as isize) as usize
    }

    /// Length of the instruction starting at `i`, for the opcodes these
    /// stubs actually use: push/pop/mov/lea/sub/cmp/xor/test/jmp/jcc, the
    /// rep-prefixed string forms, std/cld, ret and mov eax,imm32.
    fn insn_len(b: &[u8], i: usize) -> usize {
        let op = b[i];
        match op {
            0x57 | 0x56 | 0x5f | 0x5e | 0xfd | 0xfc | 0xc3 | 0xac | 0xaa => 1,
            0xeb | 0x88 | 0x89 | 0x8d | 0x84 | 0x31 | 0x39 | 0x29 => {
                let modrm = b[i + 1];
                let md = modrm >> 6;
                let rm = modrm & 7;
                let mut len = 2;
                if md != 3 && rm == 4 {
                    len += 1; // SIB byte
                }
                if md == 1 {
                    len += 1; // disp8
                }
                if md == 2 {
                    len += 4; // disp32
                }
                len
            }
            0x70..=0x7f => 2, // short jcc
            0x48..=0x4f => {
                let op2 = b[i + 1];
                let modrm = b[i + 2];
                let md = modrm >> 6;
                let rm = modrm & 7;
                let mut len = 3;
                if md != 3 && rm == 4 {
                    len += 1; // SIB byte
                }
                if md == 1 {
                    len += 1; // disp8
                }
                if md == 2 {
                    len += 4; // disp32
                }
                match op2 {
                    // mov/lea/sub/cmp and the unary F7/FF groups take no
                    // immediate when the operand is a register.
                    0x89 | 0x8d | 0x29 | 0x39 | 0xf7 | 0xff => len,
                    // mov r/m64, imm32
                    0xc7 => len + 4,
                    _ => 0,
                }
            }
            0xf2 | 0xf3 => {
                let op2 = b[i + 1];
                match op2 {
                    0xa4 | 0xa6 | 0xaa | 0xae => 2,
                    _ => 0,
                }
            }
            0xb8 => 5, // mov eax, imm32
            _ => 0,
        }
    }

    /// Walk the stub and assert every branch target is an instruction
    /// boundary. The original memcmp and strcpy stubs jumped into the middle
    /// of `mov eax, 1` / `mov rsi, rdx`, which is exactly what this catches.
    fn assert_targets_are_boundaries(stub: &[u8], jumps: &[usize]) {
        let mut bounds = vec![0usize];
        let mut i = 0usize;
        while i < stub.len() {
            let len = insn_len(stub, i);
            assert!(len > 0, "undecodable byte {:#04x} at {:#x}", stub[i], i);
            i += len;
            bounds.push(i);
        }
        assert_eq!(i, stub.len(), "stub does not decode to its full length");
        for &j in jumps {
            let tgt = jump_target(stub, j);
            assert!(
                bounds.contains(&tgt),
                "branch at {j:#x} targets {tgt:#x}, which is not an instruction boundary"
            );
        }
    }

    #[test]
    fn memset_stub_fills_bytes_not_dwords() {
        let s = builtin_stub("memset").unwrap();
        // The count arrives in r8 as a *byte* count, so rep stosb (F3 AA) is
        // required. rep stosd (F3 AB) stored four bytes per count unit and
        // overran by 4x, corrupting the allocator free lists in every
        // self-linked image that called memset.
        assert!(
            find(s, &[0xf3, 0xaa]).is_some(),
            "memset must use rep stosb"
        );
        assert!(
            find(s, &[0xf3, 0xab]).is_none(),
            "memset must not use rep stosd"
        );
        // mov al, dl so only the defined fill byte reaches the store.
        assert!(
            find(s, &[0x88, 0xd0]).is_some(),
            "memset must load AL from DL"
        );
        // Returns the saved destination, not dst+n left in rdi.
        assert!(
            find(s, &[0x4c, 0x89, 0xd0]).is_some(),
            "memset must return r10 (the saved dst)"
        );
        assert_targets_are_boundaries(s, &[]);
    }

    #[test]
    fn memcpy_stub_returns_dst_and_is_overlap_safe() {
        let s = builtin_stub("memcpy").unwrap();
        // One forward pass and one backward pass.
        assert_eq!(
            s.windows(2).filter(|w| *w == [0xf3, 0xa4]).count(),
            2,
            "memcpy needs both a forward and a backward copy pass"
        );
        // The backward pass is bracketed by std/cld so DF is clear on return,
        // which the Windows x64 ABI requires.
        let std_at = find(s, &[0xfd]).expect("memcpy needs std for the backwards pass");
        let cld_at = find(s, &[0xfc]).expect("memcpy must restore DF with cld");
        assert!(std_at < cld_at, "std must precede cld");
        // Returns the saved destination.
        let ret_at = find(s, &[0x4c, 0x89, 0xd0])
            .expect("memcpy must return r10 (the saved dst)");
        // The forward path jumps straight onto that move, not past it.
        let jmp_at = find(s, &[0xf3, 0xa4]).unwrap() + 2;
        assert_eq!(
            jump_target(s, jmp_at),
            ret_at,
            "forward path must land on the return-value move"
        );
        assert_targets_are_boundaries(s, &[jmp_at]);
    }

    #[test]
    fn memcmp_stub_branches_land_on_instruction_boundaries() {
        let s = builtin_stub("memcmp").unwrap();
        let repe_at = find(s, &[0xf3, 0xa6]).expect("memcmp needs repe cmpsb");
        let jne_at = repe_at + 2;
        let mov_at = find(s, &[0xb8, 0x01, 0x00, 0x00, 0x00])
            .expect("memcmp needs mov eax, 1");
        let jmp_at = jne_at + 4;
        assert_eq!(jump_target(s, jne_at), mov_at, "jne must reach mov eax, 1");
        assert_eq!(
            jump_target(s, jmp_at),
            mov_at + 5,
            "jmp must skip mov eax, 1 and reach the epilogue"
        );
        assert_targets_are_boundaries(s, &[jne_at, jmp_at]);
    }

    #[test]
    fn strcpy_stub_loop_targets_the_lodsb() {
        let s = builtin_stub("strcpy").unwrap();
        let lodsb_at = find(s, &[0xac]).expect("strcpy needs lodsb");
        let test_at = find(s, &[0x84, 0xc0]).expect("strcpy needs test al, al");
        let jne_at = test_at + 2;
        assert_eq!(
            jump_target(s, jne_at),
            lodsb_at,
            "strcpy loop must return to lodsb, not into mov rsi, rdx"
        );
        // Returns dst via mov rax, rcx.
        assert!(
            find(s, &[0x48, 0x89, 0xc8]).is_some(),
            "strcpy must return rcx (the saved dst)"
        );
        assert_targets_are_boundaries(s, &[jne_at]);
    }

    #[test]
    fn strlen_and_isa_stubs_are_correct() {
        let s = builtin_stub("strlen").unwrap();
        assert_eq!(s.len(), 26);
        assert!(find(s, &[0xf2, 0xae]).is_some(), "strlen needs repne scasb");
        assert!(
            find(s, &[0x48, 0x89, 0xc8]).is_some(),
            "strlen must return rcx"
        );
        assert_targets_are_boundaries(s, &[]);

        let s = builtin_stub("__isa_available").unwrap();
        assert_eq!(s, &[0x31, 0xc0, 0xc3]);
        assert!(builtin_stub("no_such_libcall").is_none());
    }

    #[test]
    fn every_stub_decodes_to_its_full_length() {
        for name in ["memcpy", "memmove", "memset", "memcmp", "strlen", "strcpy"] {
            let s = builtin_stub(name).unwrap();
            let mut i = 0usize;
            while i < s.len() {
                let len = insn_len(s, i);
                assert!(
                    len > 0,
                    "{name}: undecodable byte {:#04x} at offset {i:#x}",
                    s[i]
                );
                i += len;
            }
            assert_eq!(i, s.len(), "{name}: instructions overrun the stub");
        }
    }
}

/// Where an input section's real length comes from.
///
/// MSVC zeroes a different header field depending on the section kind, so the
/// linker has to read every source. Missing one under-reserves the merged
/// `.data`: `fs_buf_list` (5 pointers at 0x58) then runs past the section's
/// VirtualSize, and a 0x600-byte BSS table collapses onto the next
/// contribution.
#[cfg(test)]
mod bss_sizing_test {
    use super::*;

    const AUX: usize = 18;

    fn symbol(name: &[u8], value: u32, section: i16, class: u8, aux: &[u8]) -> Vec<u8> {
        assert_eq!(name.len(), 8, "symbol names are pre-encoded to 8 bytes");
        assert_eq!(aux.len() % AUX, 0, "auxiliary records are 18 bytes");
        let mut s = Vec::with_capacity(AUX + aux.len());
        s.extend_from_slice(name);
        s.extend_from_slice(&value.to_le_bytes());
        s.extend_from_slice(&section.to_le_bytes());
        s.extend_from_slice(&0u16.to_le_bytes()); // Type
        s.push(class);
        s.push((aux.len() / AUX) as u8);
        s.extend_from_slice(aux);
        s
    }

    /// Auxiliary record of a section symbol: its first dword is the section's
    /// actual length.
    fn aux_len(len: u32) -> Vec<u8> {
        let mut a = vec![0u8; AUX];
        a[0..4].copy_from_slice(&len.to_le_bytes());
        a
    }

    fn section_header(name: &[u8], rawsize: u32, rawptr: u32, chars: u32) -> Vec<u8> {
        let mut n = [0u8; 8];
        n[..name.len()].copy_from_slice(name);
        let mut h = Vec::with_capacity(40);
        h.extend_from_slice(&n);
        h.extend_from_slice(&0u32.to_le_bytes()); // VirtualSize
        h.extend_from_slice(&0u32.to_le_bytes()); // VirtualAddress
        h.extend_from_slice(&rawsize.to_le_bytes());
        h.extend_from_slice(&rawptr.to_le_bytes());
        h.extend_from_slice(&0u32.to_le_bytes()); // PointerToRelocations
        h.extend_from_slice(&0u32.to_le_bytes()); // PointerToLinenumbers
        h.extend_from_slice(&0u16.to_le_bytes()); // NumberOfRelocations
        h.extend_from_slice(&0u16.to_le_bytes()); // NumberOfLinenumbers
        h.extend_from_slice(&chars.to_le_bytes());
        h
    }

    /// A two-section object: `.text` (`ret`, exported as `mainCRTStartup`)
    /// plus a `.bss` whose length is reported either by the section symbol's
    /// auxiliary record (`bss_len`) or by `SizeOfRawData` with
    /// `PointerToRawData == 0` (`bss_rawsize`).
    fn build(bss_rawsize: u32, bss_len: Option<u32>) -> Vec<u8> {
        const CODE: &[u8] = &[0xC3]; // ret
        const TEXT_CHARS: u32 = 0x60500020; // code | exec | read | align 16
        const BSS_CHARS: u32 = 0xC0400080; // uninit | read | write | align 8

        let mut strs = Vec::new();
        strs.extend_from_slice(&19u32.to_le_bytes()); // size of this table
        strs.extend_from_slice(b"mainCRTStartup\0");
        // Long names are 0,0,0,0 followed by an offset from the table start.
        let mut long = 0u32.to_le_bytes().to_vec();
        long.extend_from_slice(&4u32.to_le_bytes());

        let mut syms = Vec::new();
        syms.push(symbol(b".text\0\0\0", 0, 1, 3, &aux_len(CODE.len() as u32)));
        syms.push(symbol(&long, 0, 1, 2, &[]));
        match bss_len {
            Some(l) => {
                syms.push(symbol(b".bss\0\0\0\0", 0, 2, 3, &aux_len(l)));
                syms.push(symbol(b"buf_list", 0x58, 2, 3, &[]));
            }
            None => syms.push(symbol(b"buf_list", 0x58, 2, 3, &[])),
        }

        let sym_ptr = 20 + 2 * 40;
        let sym_bytes: Vec<u8> = syms.concat();
        // NumberOfSymbols counts auxiliary records as entries.
        let nsym: usize = syms.iter().map(|s| 1 + s[17] as usize).sum();
        let str_ptr = sym_ptr + sym_bytes.len();
        let code_ptr = str_ptr + strs.len();

        let mut d = Vec::new();
        d.extend_from_slice(&0x8664u16.to_le_bytes()); // Machine
        d.extend_from_slice(&2u16.to_le_bytes()); // NumberOfSections
        d.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
        d.extend_from_slice(&(sym_ptr as u32).to_le_bytes());
        d.extend_from_slice(&(nsym as u32).to_le_bytes());
        d.extend_from_slice(&0u16.to_le_bytes()); // SizeOfOptionalHeader
        d.extend_from_slice(&0u16.to_le_bytes()); // Characteristics
        d.extend_from_slice(&section_header(
            b".text",
            CODE.len() as u32,
            code_ptr as u32,
            TEXT_CHARS,
        ));
        d.extend_from_slice(&section_header(b".bss", bss_rawsize, 0, BSS_CHARS));
        assert_eq!(d.len(), sym_ptr, "section table must end at the symbols");
        d.extend_from_slice(&sym_bytes);
        assert_eq!(d.len(), str_ptr, "symbols must end at the string table");
        d.extend_from_slice(&strs);
        assert_eq!(d.len(), code_ptr, "string table must end at the code");
        d.extend_from_slice(CODE);
        d
    }

    /// VirtualSize of one section, read back out of a PE32+ image.
    fn pe_section_vsize(exe: &[u8], want: &str) -> u32 {
        let pe = u32::from_le_bytes(exe[0x3c..0x40].try_into().unwrap()) as usize;
        let nsec = u16::from_le_bytes(exe[pe + 6..pe + 8].try_into().unwrap()) as usize;
        let optsz = u16::from_le_bytes(exe[pe + 20..pe + 22].try_into().unwrap()) as usize;
        for i in 0..nsec {
            let off = pe + 24 + optsz + i * 40;
            let name =
                String::from_utf8_lossy(&exe[off..off + 8].split(|b| *b == 0).next().unwrap());
            if name == want {
                return u32::from_le_bytes(exe[off + 8..off + 12].try_into().unwrap());
            }
        }
        panic!("section {want} missing from image");
    }

    #[test]
    fn section_symbol_aux_length_is_the_declared_size() {
        let o = build(0, Some(0x80));
        let obj = parse_coff(&o, "synth").unwrap();
        assert_eq!(obj.sections[1].name, ".bss");
        // Both header fields are 0 here: only the section symbol's
        // auxiliary record knows the section is 0x80 long.
        assert_eq!(obj.sections[1].vsize, 0);
        assert_eq!(obj.sections[1].declared, 0x80);
        // The symbol-derived fallback still under-estimates the array
        // (buf_list at 0x58 + a guessed 8 bytes).
        assert_eq!(obj.sections[1].span, 0x60);
    }

    #[test]
    fn uninitialized_section_size_comes_from_size_of_raw_data() {
        let o = build(0x600, None);
        let obj = parse_coff(&o, "synth").unwrap();
        assert_eq!(obj.sections[1].declared, 0x600);
        assert!(obj.sections[1].data.is_empty());
        // No section symbol means no auxiliary length to fall back on.
        assert_eq!(obj.sections[1].span, 0x60);
    }

    #[test]
    fn image_virtual_size_covers_the_whole_bss() {
        // One case per size source, and in both the furthest symbol
        // (buf_list at 0x58, five pointers) must sit inside the mapped range.
        for (rawsize, len, want) in [(0u32, Some(0x80u32), 0x80u32), (0x600, None, 0x600u32)] {
            let o = build(rawsize, len);
            let tmp = std::env::temp_dir().join(format!("wang-aot-bss-{want:x}"));
            let _ = std::fs::remove_dir_all(&tmp);
            std::fs::create_dir_all(&tmp).unwrap();
            let exe = tmp.join("bss.exe");
            link_pe32plus(std::slice::from_ref(&o.as_slice()), &exe, crate::WindowsSubsystem::Console)
                .expect("synthetic object must link");
            let img = std::fs::read(&exe).unwrap();
            let vsize = pe_section_vsize(&img, ".data");
            assert_eq!(vsize, want, ".data VirtualSize must cover the BSS");
            assert!(
                0x58 + 5 * 8 <= vsize as usize,
                "buf_list[4] falls outside .data (vsize={vsize:#x})"
            );
        }
    }
}

