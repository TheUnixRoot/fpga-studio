; Suma de un vector (ARM A32)
; Escribe 8 números en dmem desde 0x40, los suma con un bucle, guarda el total justo
; detrás del vector (0x60) y lo muestra. Total = 1234 = 0x04D2.

        MOV  r8, #0x40            ; base del vector
        ADD  r9, r8, #32          ; fin del vector (8 palabras)

        MOV  r0, #100             ; v = {100, 250, -50, 7, 400, 13, 514, 0}
        STR  r0, [r8]
        MOV  r0, #250
        STR  r0, [r8, #4]
        MOV  r1, #0               ; los inmediatos son de 0 a 255: -50 = 0 - 50
        SUB  r0, r1, #50
        STR  r0, [r8, #8]
        MOV  r0, #7
        STR  r0, [r8, #12]
        MOV  r0, #200             ; 400 = 200 + 200
        ADD  r0, r0, r0
        STR  r0, [r8, #16]
        MOV  r0, #13
        STR  r0, [r8, #20]
        MOV  r0, #255             ; 514 = 255 + 255 + 4
        ADD  r0, r0, r0
        ADD  r0, r0, #4
        STR  r0, [r8, #24]
        STR  r1, [r8, #28]

        MOV  r2, #0               ; total = 0
        MOV  r3, r8               ; puntero = base
bucle:  LDR  r4, [r3]
        ADD  r2, r2, r4           ; total += *puntero
        ADD  r3, r3, #4
        CMP  r3, r9               ; ¿puntero - fin < 0?
        BMI  bucle

        STR  r2, [r9]             ; guarda el total
        MOV  r5, #0xFC
        STR  r2, [r5]             ; y lo muestra
fin:    B    fin
