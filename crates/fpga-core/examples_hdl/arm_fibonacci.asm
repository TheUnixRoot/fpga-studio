; Sucesión de Fibonacci (ARM A32)
; Guarda F(0)..F(20) en dmem[0..20] y muestra cada término en LED y visualizador.
; Al terminar queda F(20) = 6765 = 0x1A6D.

        MOV  r0, #0               ; a = F(0)
        MOV  r1, #1               ; b = F(1)
        MOV  r2, #0               ; dirección de escritura
        MOV  r3, #21              ; términos que faltan
        MOV  r6, #0xFC            ; registro de salida
bucle:  STR  r0, [r2]             ; dmem[i] = a
        STR  r0, [r6]             ; muestra a
        ADD  r4, r0, r1           ; siguiente = a + b
        MOV  r0, r1               ; a = b
        MOV  r1, r4               ; b = siguiente
        ADD  r2, r2, #4
        SUBS r3, r3, #1           ; actualiza el indicador Z
        BNE  bucle
fin:    B    fin                  ; programa terminado
