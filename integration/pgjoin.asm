;==============================================================================
; pgjoin.asm — acceptance probe: joining a group whose leader has exited
;
; Flat binary loaded at 0x2000000, installed as /bin/pgjoin in the acceptance
; image only. A shell puts every stage of a pipeline into the first stage's
; group. If the first stage has already exited (a zombie the shell has not
; reaped yet), later stages must still be able to join, or they stay in the
; shell's group and Ctrl-C cannot reach them.
;
;   1. pipe; fork A; A exits at once (its exit closes the pipe's write end)
;   2. setpgid(A, A)          — done before A can run, so A is alive
;   3. read the pipe to EOF   — blocks until A has exited: A is now a zombie
;   4. fork B; B spins in user mode for a moment and exits
;   5. setpgid(B, A), then getpgid(B)
;   6. fork C; C moves itself: setpgid(0, A) and getpgid(0) == A, exit 0
;      (1 if either fails). A and B are its siblings, not its children.
;   7. reap all; print "pgjoin: leader <r> join <r> group <same|other>
;      self <r>" where <r> is "ok" or "err", and exit 0
;
; Every register but rcx/r11 is clobbered by a syscall (SYSCALL.md,
; "Preserved registers"), so live values sit on the stack.
;==============================================================================

bits 64
org 0x2000000

SYS_EXIT      equ 0
SYS_WRITE     equ 1
SYS_READ      equ 2
SYS_FORK      equ 8
SYS_WAITPID   equ 10
SYS_CLOSE     equ 13
SYS_PIPE      equ 20
SYS_SETPGID   equ 36
SYS_GETPGID   equ 37
EAGAIN        equ 11

FDS    equ 0        ; [rsp + FDS]    two i32: read end, write end
A      equ 8        ; [rsp + A]      leader PID
B      equ 16       ; [rsp + B]      second child PID
LEAD   equ 24       ; [rsp + LEAD]   setpgid(A, A) result
JOIN   equ 32       ; [rsp + JOIN]   setpgid(B, A) result
GROUP  equ 40       ; [rsp + GROUP]  getpgid(B)
BUF    equ 48       ; [rsp + BUF]    read buffer / waitpid status
SELF   equ 56       ; [rsp + SELF]   exit status of C
FRAME  equ 64

_start:
    sub rsp, FRAME

    mov rax, SYS_PIPE
    lea rdi, [rsp + FDS]
    syscall
    test rax, rax
    jnz fail

    mov rax, SYS_FORK
    syscall
    test rax, rax
    js fail
    jz child_exit_now           ; A
    mov [rsp + A], rax

    mov rax, SYS_CLOSE          ; our write end: EOF comes when A exits
    movsxd rdi, dword [rsp + FDS + 4]
    syscall

    mov rax, SYS_SETPGID
    mov rdi, [rsp + A]
    mov rsi, [rsp + A]
    syscall
    mov [rsp + LEAD], rax

.drain:
    mov rax, SYS_READ
    movsxd rdi, dword [rsp + FDS]
    lea rsi, [rsp + BUF]
    mov rdx, 1
    syscall
    cmp rax, -EAGAIN
    je .drain
    test rax, rax
    jg .drain                   ; (A writes nothing; just in case)

    mov rax, SYS_FORK
    syscall
    test rax, rax
    js fail
    jz child_sleep              ; B
    mov [rsp + B], rax

    mov rax, SYS_SETPGID
    mov rdi, [rsp + B]
    mov rsi, [rsp + A]
    syscall
    mov [rsp + JOIN], rax

    mov rax, SYS_GETPGID
    mov rdi, [rsp + B]
    syscall
    mov [rsp + GROUP], rax

    mov rax, SYS_FORK
    syscall
    test rax, rax
    js fail
    jz child_self               ; C
    mov [rsp + SELF], rax
.wait_c:                        ; 0 = blocked until C exited: ask again
    mov rax, SYS_WAITPID
    mov rdi, [rsp + SELF]
    lea rsi, [rsp + BUF]
    xor edx, edx
    syscall
    cmp rax, [rsp + SELF]
    jne .wait_c
    movzx eax, byte [rsp + BUF]
    mov [rsp + SELF], rax

.reap:                          ; until no child is left (-1)
    mov rax, SYS_WAITPID
    mov rdi, -1
    lea rsi, [rsp + BUF]
    xor edx, edx
    syscall
    cmp rax, -1
    jne .reap

    ; "pgjoin: leader ok|err join ok|err group same|other\n"
    lea rsi, [rel msg_head]
    mov rdx, msg_head_len
    call write_out
    cmp qword [rsp + LEAD], 0
    call ok_or_err
    lea rsi, [rel msg_join]
    mov rdx, msg_join_len
    call write_out
    cmp qword [rsp + JOIN], 0
    call ok_or_err
    lea rsi, [rel msg_group]
    mov rdx, msg_group_len
    call write_out
    mov rax, [rsp + GROUP]
    cmp rax, [rsp + A]
    lea rsi, [rel msg_same]
    mov rdx, msg_same_len
    je .same
    lea rsi, [rel msg_other]
    mov rdx, msg_other_len
.same:
    call write_out
    lea rsi, [rel msg_self]
    mov rdx, msg_self_len
    call write_out
    cmp qword [rsp + SELF], 0
    call ok_or_err
    lea rsi, [rel msg_nl]
    mov rdx, 1
    call write_out
    mov rax, SYS_EXIT
    xor edi, edi
    syscall

; Flags from a `cmp [result], 0` made by the caller: print "ok" or "err".
; (The cmp runs before this call, so the flags survive the call itself.)
ok_or_err:
    lea rsi, [rel msg_ok]
    mov rdx, msg_ok_len
    je write_out
    lea rsi, [rel msg_err]
    mov rdx, msg_err_len
    ; fall through
; write(1, rsi, rdx), retrying a full pipe
write_out:
    push rsi
    push rdx
.again:
    mov rax, SYS_WRITE
    mov rdi, 1
    mov rsi, [rsp + 8]
    mov rdx, [rsp]
    syscall
    cmp rax, -EAGAIN
    je .again
    add rsp, 16
    ret

child_exit_now:
    mov rax, SYS_EXIT
    xor edi, edi
    syscall

child_self:
    ; The forked stack holds A at [rsp + A].
    mov rax, SYS_SETPGID
    xor edi, edi
    mov rsi, [rsp + A]
    syscall
    test rax, rax
    jnz .bad
    mov rax, SYS_GETPGID
    xor edi, edi
    syscall
    cmp rax, [rsp + A]
    jne .bad
    mov rax, SYS_EXIT
    xor edi, edi
    syscall
.bad:
    mov rax, SYS_EXIT
    mov rdi, 1
    syscall

child_sleep:
    ; Spin in user mode (preemptible) long enough for the parent's setpgid.
    ; Not nanosleep: it busy-waits for timer ticks inside a syscall, where
    ; interrupts are masked, and never returns (ROADMAP, known bugs).
    mov ecx, 50000000
.spin:
    dec ecx
    jnz .spin
    mov rax, SYS_EXIT
    xor edi, edi
    syscall

fail:
    mov rax, SYS_WRITE
    mov rdi, 2
    lea rsi, [rel msg_fail]
    mov rdx, msg_fail_len
    syscall
    mov rax, SYS_EXIT
    mov rdi, 1
    syscall
hang:
    jmp hang

msg_head:  db "pgjoin: leader "
msg_head_len equ $ - msg_head
msg_join:  db " join "
msg_join_len equ $ - msg_join
msg_group: db " group "
msg_group_len equ $ - msg_group
msg_ok:    db "ok"
msg_ok_len equ $ - msg_ok
msg_err:   db "err"
msg_err_len equ $ - msg_err
msg_same:  db "same"
msg_same_len equ $ - msg_same
msg_other: db "other"
msg_other_len equ $ - msg_other
msg_self:  db " self "
msg_self_len equ $ - msg_self
msg_nl:    db 10
msg_fail:  db "pgjoin: pipe or fork failed", 10
msg_fail_len equ $ - msg_fail
