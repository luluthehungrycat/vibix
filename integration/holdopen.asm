;==============================================================================
; holdopen.asm — acceptance probe for the open-unlink lifetime
;
; Flat binary loaded at 0x2000000, installed as /bin/holdopen in the
; acceptance image only. Usage: holdopen PATH
;   1. open PATH read-only
;   2. unlink PATH while it is open
;   3. read the descriptor to the end and copy everything to stdout
;   4. close it and exit 0
; The file's name is gone after step 2, but its data must stay readable
; through the descriptor; the kernel frees its blocks at the close in step 4.
; Errors print one line on stderr and exit 1 (open, unlink, read, write);
; a wrong argument count prints a usage line and exits 2.
;
; Entry (SYSCALL.md, process startup contract): rdi = argc, rsi = argv.
;==============================================================================

bits 64
org 0x2000000

SYS_EXIT   equ 0
SYS_WRITE  equ 1
SYS_READ   equ 2
SYS_OPEN   equ 12
SYS_CLOSE  equ 13
SYS_UNLINK equ 31
EAGAIN     equ 11
BUF        equ 512
; Every register but rcx/r11 is clobbered by a syscall (SYSCALL.md,
; "Preserved registers"), so live values sit on the stack above the buffer.
FD         equ BUF             ; [rsp + FD]    descriptor
PATH       equ BUF + 8         ; [rsp + PATH]  argv[1]
NEXT       equ BUF + 16        ; [rsp + NEXT]  next byte to write
LEFT       equ BUF + 24        ; [rsp + LEFT]  bytes left to write
CODE       equ BUF + 32        ; [rsp + CODE]  exit status of print_exit
FRAME      equ BUF + 48

_start:
    sub rsp, FRAME
    cmp rdi, 2
    jne usage
    mov rax, [rsi + 8]
    mov [rsp + PATH], rax

    mov rax, SYS_OPEN
    mov rdi, [rsp + PATH]
    xor esi, esi                ; O_RDONLY
    xor edx, edx
    syscall
    test rax, rax
    js open_failed
    mov [rsp + FD], rax

    mov rax, SYS_UNLINK
    mov rdi, [rsp + PATH]
    syscall
    test rax, rax
    jnz unlink_failed

.read:
    mov rax, SYS_READ
    mov rdi, [rsp + FD]
    mov rsi, rsp
    mov rdx, BUF
    syscall
    cmp rax, -EAGAIN
    je .read
    test rax, rax
    js read_failed
    jz .eof
    mov [rsp + NEXT], rsp
    mov [rsp + LEFT], rax
.write:
    mov rax, SYS_WRITE
    mov rdi, 1
    mov rsi, [rsp + NEXT]
    mov rdx, [rsp + LEFT]
    syscall
    cmp rax, -EAGAIN            ; a full pipe blocked us; retry
    je .write
    test rax, rax
    jle write_failed
    add [rsp + NEXT], rax
    sub [rsp + LEFT], rax
    jnz .write
    jmp .read
.eof:
    mov rax, SYS_CLOSE
    mov rdi, [rsp + FD]
    syscall
    mov rax, SYS_EXIT
    xor edi, edi
    syscall
    jmp hang

open_failed:
    lea rsi, [rel msg_open]
    mov rdx, msg_open_len
    jmp fail
unlink_failed:
    lea rsi, [rel msg_unlink]
    mov rdx, msg_unlink_len
    jmp fail
read_failed:
    lea rsi, [rel msg_read]
    mov rdx, msg_read_len
    jmp fail
write_failed:
    lea rsi, [rel msg_write]
    mov rdx, msg_write_len
fail:
    mov qword [rsp + CODE], 1
    jmp print_exit
usage:
    lea rsi, [rel msg_usage]
    mov rdx, msg_usage_len
    mov qword [rsp + CODE], 2

; write(2, rsi, rdx); exit([rsp + CODE])
print_exit:
    mov rax, SYS_WRITE
    mov rdi, 2
    syscall
    mov rax, SYS_EXIT
    mov rdi, [rsp + CODE]
    syscall
hang:
    jmp hang

msg_open:   db "holdopen: open failed", 10
msg_open_len equ $ - msg_open
msg_unlink: db "holdopen: unlink failed", 10
msg_unlink_len equ $ - msg_unlink
msg_read:   db "holdopen: read failed", 10
msg_read_len equ $ - msg_read
msg_write:  db "holdopen: write failed", 10
msg_write_len equ $ - msg_write
msg_usage:  db "usage: holdopen PATH", 10
msg_usage_len equ $ - msg_usage
