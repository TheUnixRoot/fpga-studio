# Suma de un vector (MIPS32)
# Escribe 8 números en dmem desde 0x40, los suma con un bucle, guarda el total justo
# detrás del vector (0x60) y lo muestra. Total = 1234 = 0x04D2.

        addi $s0, $zero, 0x40     # base del vector
        addi $s1, $s0, 32         # fin del vector (8 palabras)

        addi $t0, $zero, 100      # v = {100, 250, -50, 7, 400, 13, 514, 0}
        sw   $t0, 0($s0)
        addi $t0, $zero, 250
        sw   $t0, 4($s0)
        addi $t0, $zero, -50
        sw   $t0, 8($s0)
        addi $t0, $zero, 7
        sw   $t0, 12($s0)
        addi $t0, $zero, 400
        sw   $t0, 16($s0)
        addi $t0, $zero, 13
        sw   $t0, 20($s0)
        addi $t0, $zero, 514
        sw   $t0, 24($s0)
        sw   $zero, 28($s0)

        add  $t1, $zero, $zero    # total = 0
        add  $t2, $s0, $zero      # puntero = base
bucle:  lw   $t3, 0($t2)
        add  $t1, $t1, $t3        # total += *puntero
        addi $t2, $t2, 4
        slt  $t4, $t2, $s1        # ¿puntero < fin?
        bne  $t4, $zero, bucle

        sw   $t1, 0($s1)          # guarda el total
        sw   $t1, 0xFC($zero)     # y lo muestra
fin:    j    fin
