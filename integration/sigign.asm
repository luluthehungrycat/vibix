;==============================================================================
; sigign.asm — acceptance probe: an ignored SIGINT is dropped, not deferred
;
; Flat binary loaded at 0x2000000, installed as /bin/sigign in the acceptance
; image only. VISH ignores SIGINT between fork and handing the terminal to the
; new job, then restores the default. That is only safe if a SIGINT raised
; while ignored is discarded rather than left pending until the default
; action is back.
;
;   1. sigaction(SIGINT, SIG_IGN)
;   2. kill(getpid(), SIGINT)     — discarded at this syscall's return
;   3. sigaction(SIGINT, SIG_DFL)
;   4. write "sigign: survived\n" and exit 0
; If the signal were kept pending, step 3's return would kill the probe with
; status 130 and nothing would be printed.
;==============================================================================

bits 64
org 0x2000000

SYS_EXIT      equ 0
SYS_WRITE     equ 1
SYS_GETPID    equ 3
SYS_KILL      equ 28
SYS_SIGACTION equ 29
SIGINT        equ 2

_start:
    mov rax, SYS_SIGACTION
    mov rdi, SIGINT
    lea rsi, [rel act_ignore]
    xor edx, edx
    syscall

    mov rax, SYS_GETPID
    syscall
    mov rdi, rax
    mov rax, SYS_KILL
    mov rsi, SIGINT
    syscall

    mov rax, SYS_SIGACTION
    mov rdi, SIGINT
    lea rsi, [rel act_default]
    xor edx, edx
    syscall

    mov rax, SYS_WRITE
    mov rdi, 1
    lea rsi, [rel msg]
    mov rdx, msg_len
    syscall
    mov rax, SYS_EXIT
    xor edi, edi
    syscall

act_ignore:  dq 1, 0, 0     ; handler SIG_IGN, mask, flags
act_default: dq 0, 0, 0     ; handler SIG_DFL
msg:     db "sigign: survived", 10
msg_len  equ $ - msg
