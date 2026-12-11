;==============================================================================
; fds.asm — acceptance probe for descriptor ownership
;
; Flat binary loaded at 0x2000000, installed as /bin/fds in the acceptance
; image only. Prints the numbers of its open descriptors (0..15, MAX_FDS) on
; one line, e.g. "0 1 2", and exits 0. A shell that leaks a pipe end or a
; redirection file into its children shows up here as an extra number.
; exec closes every descriptor above 2 (process.rs), so this guards that
; rule: with it disabled, `fds | cat` prints "0 1 2 3 4".
;
; A descriptor counts as open when dup() accepts it; the copy is closed at
; once. dup works for every kind of descriptor (fstat has no answer for a
; pipe end, which has no vnode).
;==============================================================================

bits 64
org 0x2000000

SYS_EXIT   equ 0
SYS_WRITE  equ 1
SYS_CLOSE  equ 13
SYS_DUP    equ 18
EAGAIN     equ 11
MAX_FDS    equ 16
BUF        equ 64
; Every register but rcx/r11 is clobbered by a syscall (SYSCALL.md,
; "Preserved registers"), so live values sit on the stack above the buffer.
FD         equ BUF             ; [rsp + FD]   descriptor being tested
LEN        equ BUF + 8         ; [rsp + LEN]  bytes in the buffer
FRAME      equ BUF + 16

_start:
    sub rsp, FRAME
    mov qword [rsp + FD], 0
    mov qword [rsp + LEN], 0

.next:
    mov rax, SYS_DUP
    mov rdi, [rsp + FD]
    syscall
    test rax, rax
    js .skip
    mov rdi, rax
    mov rax, SYS_CLOSE
    syscall
    ; Append " N" (the separator is dropped for the first number).
    mov rdi, [rsp + LEN]
    test rdi, rdi
    jz .digits
    mov byte [rsp + rdi], ' '
    inc rdi
.digits:
    mov rax, [rsp + FD]
    cmp rax, 10
    jb .one
    mov byte [rsp + rdi], '1'
    inc rdi
    sub rax, 10
.one:
    add al, '0'
    mov [rsp + rdi], al
    inc rdi
    mov [rsp + LEN], rdi
.skip:
    inc qword [rsp + FD]
    cmp qword [rsp + FD], MAX_FDS
    jb .next

    mov rdi, [rsp + LEN]
    mov byte [rsp + rdi], 10
    inc qword [rsp + LEN]
.write:
    mov rax, SYS_WRITE
    mov rdi, 1
    mov rsi, rsp
    mov rdx, [rsp + LEN]
    syscall
    cmp rax, -EAGAIN            ; a full pipe blocked us; retry
    je .write
    mov rax, SYS_EXIT
    xor edi, edi
    syscall
hang:
    jmp hang
