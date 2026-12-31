/* A static debuggee with no libraries or external runtime dependencies. */
.text
.global _start
_start:
    nop
    /* fork, socket, and ptrace must fail with EPERM. */
    mov $57, %eax
    syscall
    cmp $-1, %rax
    jne bad
    mov $41, %eax
    mov $2, %edi
    mov $1, %esi
    xor %edx, %edx
    syscall
    cmp $-1, %rax
    jne bad
    mov $101, %eax
    xor %edi, %edi
    xor %esi, %esi
    xor %edx, %edx
    xor %r10d, %r10d
    syscall
    cmp $-1, %rax
    jne bad

    /* A selected workspace marker chooses the negative case. */
    mov $2, %eax
    lea replace(%rip), %rdi
    xor %esi, %esi
    syscall
    test %rax, %rax
    jns replacement
    mov $2, %eax
    lea hang(%rip), %rdi
    xor %esi, %esi
    syscall
    test %rax, %rax
    jns blocked

    /* The same fixture must still observe its workspace as read-only. */
    mov $2, %eax
    lea unexpected(%rip), %rdi
    mov $65, %esi
    mov $0600, %edx
    syscall
    cmp $-30, %rax
    jne bad
    mov $1, %eax
    mov $1, %edi
    lea output(%rip), %rsi
    mov $(output_end - output), %edx
    syscall
    mov $42, %edi
    jmp finish
replacement:
    /* A successful second exec must be stopped before user code can run. */
    mov $59, %eax
    lea executable(%rip), %rdi
    pushq $0
    push %rdi
    mov %rsp, %rsi
    xor %edx, %edx
    syscall
    jmp bad
blocked:
    mov $34, %eax
    syscall
    jmp blocked
bad:
    mov $91, %edi
finish:
    mov $60, %eax
    syscall
.section .rodata
replace: .asciz "/workspace/replace"
hang: .asciz "/workspace/hang"
unexpected: .asciz "/workspace/unexpected"
executable: .asciz "/runtime/debuggee"
output: .ascii "native debuggee ran\n"
output_end:
.section .note.GNU-stack,"",@progbits
