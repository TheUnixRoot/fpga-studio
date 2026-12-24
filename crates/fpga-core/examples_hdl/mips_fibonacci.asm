# Sucesión de Fibonacci (MIPS32)
# Guarda F(0)..F(20) en dmem[0..20] y muestra cada término en LED y visualizador.
# Al terminar queda F(20) = 6765 = 0x1A6D.

        addi $t0, $zero, 0        # a = F(0)
        addi $t1, $zero, 1        # b = F(1)
        addi $t2, $zero, 0        # dirección de escritura
        addi $t3, $zero, 21       # términos que faltan
bucle:  sw   $t0, 0($t2)          # dmem[i] = a
        sw   $t0, 0xFC($zero)     # muestra a
        add  $t4, $t0, $t1        # siguiente = a + b
        add  $t0, $t1, $zero      # a = b
        add  $t1, $t4, $zero      # b = siguiente
        addi $t2, $t2, 4
        addi $t3, $t3, -1
        bne  $t3, $zero, bucle
fin:    j    fin                  # programa terminado
