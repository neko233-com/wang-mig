# GNU/LLVM-integrated-assembler form of chkstk.asm, used by the macOS/Linux
# cross runtime build (clang --target=x86_64-pc-windows-msvc). The MSVC build
# keeps assembling chkstk.asm with ml64. Contract and symbol names match.
        .intel_syntax noprefix
        .text
        .globl __chkstk
        .globl _chkstk
        .def __chkstk
        .scl 2
        .type 32
        .endef
        .def _chkstk
        .scl 2
        .type 32
        .endef
__chkstk:
        push    rcx
        push    rdx
        mov     rcx, rsp
        mov     rdx, rcx
        sub     rdx, rax
.Lchkstk_probe:
        sub     rcx, 0x1000
        test    qword ptr [rcx], 0
        cmp     rcx, rdx
        ja      .Lchkstk_probe
        pop     rdx
        pop     rcx
        ret
_chkstk:
        jmp     __chkstk