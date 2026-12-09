;==============================================================================
; fault.asm — acceptance probe that raises one CPU exception in ring 3
;
; Flat binary loaded at 0x2000000, installed as /bin/fault in the acceptance
; image only. Usage: fault MODE, where MODE is
;   null    read address 0 (no user mapping)   -> #PF, SIGSEGV, status 139
;   kernel  read kernel memory at 0x100000     -> #PF, SIGSEGV, status 139
;   priv    execute hlt in ring 3              -> #GP, SIGSEGV, status 139
;   ud      execute ud2                        -> #UD, SIGILL,  status 132
;   div     divide by zero                     -> #DE, SIGFPE,  status 136
; Any other argument prints a usage line and exits with status 2. If a mode
; returns instead of faulting, the probe prints "fault: no exception" and
; exits with status 1, so a missing protection fails the acceptance check.
;
; Entry (SYSCALL.md, process startup contract): rdi = argc, rsi = argv.
;==============================================================================

bits 64
org 0x2000000

SYS_EXIT  equ 0
SYS_WRITE equ 1

_start:
    cmp rdi, 2
    jne usage
    mov rbx, [rsi + 8]          ; argv[1]

    lea rdi, [rel m_null]
    call streq
    je do_null
    lea rdi, [rel m_kernel]
    call streq
    je do_kernel
    lea rdi, [rel m_priv]
    call streq
    je do_priv
    lea rdi, [rel m_ud]
    call streq
    je do_ud
    lea rdi, [rel m_div]
    call streq
    je do_div
    jmp usage

do_null:
    mov rax, [0]
    jmp survived
do_kernel:
    mov al, [0x100000]
    jmp survived
do_priv:
    hlt
    jmp survived
do_ud:
    ud2
do_div:
    xor ecx, ecx
    mov eax, 1
    xor edx, edx
    div ecx
    jmp survived

survived:
    lea rsi, [rel msg_survived]
    mov rdx, msg_survived_len
    mov rbx, 1
    jmp print_exit

usage:
    lea rsi, [rel msg_usage]
    mov rdx, msg_usage_len
    mov rbx, 2

; write(2, rsi, rdx); exit(rbx). A syscall clobbers every register but
; rcx/r11 (SYSCALL.md), so the status is kept on the stack across the write.
print_exit:
    push rbx
    mov rax, SYS_WRITE
    mov rdi, 2
    syscall
    pop rdi
    mov rax, SYS_EXIT
    syscall
.hang:
    jmp .hang

; streq: compare NUL-terminated strings at rbx and rdi; ZF=1 when equal.
streq:
    mov rsi, rbx
.loop:
    mov al, [rsi]
    cmp al, [rdi]
    jne .done
    test al, al
    je .done
    inc rsi
    inc rdi
    jmp .loop
.done:
    ret

m_null:   db "null", 0
m_kernel: db "kernel", 0
m_priv:   db "priv", 0
m_ud:     db "ud", 0
m_div:    db "div", 0
msg_survived: db "fault: no exception", 10
msg_survived_len equ $ - msg_survived
msg_usage: db "usage: fault null|kernel|priv|ud|div", 10
msg_usage_len equ $ - msg_usage
