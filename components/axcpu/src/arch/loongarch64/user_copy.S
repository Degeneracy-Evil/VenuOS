// Forward copy of normal memory. Return the number of bytes not copied.
// Every faultable access uses the ordinary exception table: the OS may first
// resolve a demand/COW fault and retry it before taking the recovery exit.
.section .text
.global user_copy
.type user_copy, @function
user_copy:
    beqz    $a2, .Luser_copy_return
    sltui   $t1, $a2, 8
    bnez    $t1, .Luser_copy_bytes

    // A byte prefix can align both pointers only when their residues match.
    // Keep unequal residues bytewise rather than requiring unaligned access.
    xor     $t1, $a0, $a1
    andi    $t1, $t1, 7
    bnez    $t1, .Luser_copy_bytes
    andi    $t1, $a0, 7
    beqz    $t1, .Luser_copy_words_check

.Luser_copy_align:
1:  ld.b    $t0, $a1, 0
2:  st.b    $t0, $a0, 0
    addi.d  $a0, $a0, 1
    addi.d  $a1, $a1, 1
    addi.d  $a2, $a2, -1
    beqz    $a2, .Luser_copy_return
    andi    $t1, $a0, 7
    bnez    $t1, .Luser_copy_align

.Luser_copy_words_check:
    sltui   $t1, $a2, 8
    bnez    $t1, .Luser_copy_bytes_check
.Luser_copy_words:
    // Both addresses are aligned, so a word cannot cross a page boundary.
    // Commit progress only after the store succeeds: either fault returns
    // the entire current word plus the untouched suffix in a2.
3:  ld.d    $t0, $a1, 0
4:  st.d    $t0, $a0, 0
    addi.d  $a0, $a0, 8
    addi.d  $a1, $a1, 8
    addi.d  $a2, $a2, -8
    sltui   $t1, $a2, 8
    beqz    $t1, .Luser_copy_words

.Luser_copy_bytes_check:
    beqz    $a2, .Luser_copy_return
.Luser_copy_bytes:
5:  ld.b    $t0, $a1, 0
6:  st.b    $t0, $a0, 0
    addi.d  $a0, $a0, 1
    addi.d  $a1, $a1, 1
    addi.d  $a2, $a2, -1
    bgtz    $a2, .Luser_copy_bytes

.Luser_copy_return:
    move    $a0, $a2
    jr      $ra
.size user_copy, . - user_copy

    _asm_extable 1b, .Luser_copy_return
    _asm_extable 2b, .Luser_copy_return
    _asm_extable 3b, .Luser_copy_return
    _asm_extable 4b, .Luser_copy_return
    _asm_extable 5b, .Luser_copy_return
    _asm_extable 6b, .Luser_copy_return
