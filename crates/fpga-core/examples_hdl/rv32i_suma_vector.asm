# Suma de un vector (RISC-V RV32I)
# Escribe 8 números en dmem desde 0x40, llama a una función que los suma, guarda el total
# justo detrás del vector (0x60) y lo muestra. Total = 1234 = 0x04D2.

        li   s0, 0x40             # base del vector
        addi s1, s0, 32           # fin del vector (8 palabras)

        li   t0, 100              # v = {100, 250, -50, 7, 400, 13, 514, 0}
        sw   t0, 0(s0)
        li   t0, 250
        sw   t0, 4(s0)
        li   t0, -50
        sw   t0, 8(s0)
        li   t0, 7
        sw   t0, 12(s0)
        li   t0, 400
        sw   t0, 16(s0)
        li   t0, 13
        sw   t0, 20(s0)
        li   t0, 514
        sw   t0, 24(s0)
        sw   zero, 28(s0)

        mv   a0, s0               # argumentos: a0 = base, a1 = fin
        mv   a1, s1
        jal  ra, suma             # ra = dirección de la instrucción siguiente
        sw   a0, 0(s1)            # guarda el total
        sw   a0, 0xFC(zero)       # y lo muestra
fin:    j    fin

suma:   li   t1, 0                # total = 0
bucle:  lw   t2, 0(a0)
        add  t1, t1, t2           # total += *puntero
        addi a0, a0, 4
        slt  t3, a0, a1           # ¿puntero < fin?
        bnez t3, bucle
        mv   a0, t1               # el resultado se devuelve en a0
        ret
