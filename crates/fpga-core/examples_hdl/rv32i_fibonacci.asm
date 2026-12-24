# Sucesión de Fibonacci (RISC-V RV32I)
# Guarda F(0)..F(20) en dmem[0..20] y muestra cada término en LED y visualizador.
# Al terminar queda F(20) = 6765 = 0x1A6D.

        li   t0, 0                # a = F(0)
        li   t1, 1                # b = F(1)
        li   t2, 0                # dirección de escritura
        li   t3, 21               # términos que faltan
bucle:  sw   t0, 0(t2)            # dmem[i] = a
        sw   t0, 0xFC(zero)       # muestra a
        add  t4, t0, t1           # siguiente = a + b
        mv   t0, t1               # a = b
        mv   t1, t4               # b = siguiente
        addi t2, t2, 4
        addi t3, t3, -1
        bnez t3, bucle
fin:    j    fin                  # programa terminado
